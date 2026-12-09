use axum::http::StatusCode;
use itertools::Itertools as _;
use serde::{Deserialize, Serialize};
use strum::{Display, EnumString, IntoStaticStr, VariantArray};
use utoipa::ToSchema;

use super::common_filters::{LaneDuoFilters, MatchInfoFilters, id_list, range_filters};
use crate::error::{APIError, APIResult};
use crate::utils::match_modes::{GameMode, MatchMode};
use crate::utils::sql::having_clause;

/// Every 180s up to 900, every 300s after. A match's final tick lands off that grid and is dropped:
/// it is not comparable across matches.
pub(super) const SAMPLE_GRID_FILTER: &str = "((time_stamp_s <= 900 AND time_stamp_s % 180 = 0) OR (time_stamp_s > 900 AND time_stamp_s % 300 = 0))";

/// Whether `time_s` is a sample [`SAMPLE_GRID_FILTER`] keeps, i.e. one `lane_matchups` stores.
pub(super) const fn is_grid_sample(time_s: u32) -> bool {
    time_s > 0
        && ((time_s <= 900 && time_s.is_multiple_of(180))
            || (time_s > 900 && time_s.is_multiple_of(300)))
}

const MAX_STATS: usize = 8;

/// The `lane_matchups` stat columns other than net worth (added 2026-11-01) were backfilled for
/// matches from here on only: older windows were not requested with `stats` (7 days to
/// 2026-11-01), and the backfill re-aggregates `match_player`'s per-tick arrays at ~900 CPU-s per
/// million match ids.
const LANE_STATS_SINCE_MATCH_ID: u64 = 84_000_000;
/// No match below [`LANE_STATS_SINCE_MATCH_ID`] started after 2026-05-31 15:00 UTC.
const LANE_STATS_SINCE_UNIX_TIMESTAMP: i64 = 1_780_272_000;

/// Per-tick columns of `match_player.stats`. Every variant's `snake_case` name *is* its column name.
#[derive(
    Debug,
    Clone,
    Copy,
    PartialEq,
    Eq,
    Hash,
    PartialOrd,
    Ord,
    Serialize,
    Deserialize,
    Display,
    EnumString,
    ToSchema,
)]
#[cfg_attr(test, derive(proptest_derive::Arbitrary))]
#[strum(serialize_all = "snake_case")]
#[serde(rename_all = "snake_case")]
pub enum LaneStat {
    NetWorth,
    Kills,
    Deaths,
    Assists,
    Denies,
    CreepKills,
    NeutralKills,
    PossibleCreeps,
    CreepDamage,
    NeutralDamage,
    BossDamage,
    PlayerDamage,
    PlayerDamageTaken,
    PlayerHealing,
    SelfHealing,
    SelfDamage,
    TeammateHealing,
    TeammateBarriering,
    PlayerBarriering,
    DamageMitigated,
    DamageAbsorbed,
    AbsorptionProvided,
    HealPrevented,
    HealLost,
    Level,
    AbilityPoints,
    MaxHealth,
    WeaponPower,
    TechPower,
    ShotsHit,
    ShotsMissed,
    HeroBulletsHit,
    HeroBulletsHitCrit,
    BulletKills,
    MeleeKills,
    AbilityKills,
    HeadshotKills,
    GoldPlayer,
    GoldPlayerOrbs,
    GoldLaneCreep,
    GoldLaneCreepOrbs,
    GoldNeutralCreep,
    GoldNeutralCreepOrbs,
    GoldBoss,
    GoldBossOrb,
    GoldTreasure,
    GoldDenied,
    GoldDeathLoss,
}

impl LaneStat {
    /// Whether `lane_matchups` stores the stat, as `<stat>_team0` / `<stat>_team1` arrays aligned
    /// with `sample_times_s`. These cover ~99% of the `stats` requests (7 days to 2026-11-01).
    const fn in_lane_table(self) -> bool {
        matches!(
            self,
            Self::NetWorth
                | Self::Kills
                | Self::Deaths
                | Self::Assists
                | Self::Denies
                | Self::CreepKills
                | Self::PlayerDamage
                | Self::Level
        )
    }
}

pub(super) struct LaneStats {
    pub requested: Vec<LaneStat>,
    /// `requested` prefixed with `net_worth`, which both endpoints report unconditionally.
    pub computed: Vec<LaneStat>,
}

impl LaneStats {
    pub(super) fn new(requested: Option<&[LaneStat]>) -> APIResult<Self> {
        let requested = requested.map_or_default(<[LaneStat]>::to_vec);
        if requested.len() > MAX_STATS {
            return Err(APIError::status_msg(
                StatusCode::BAD_REQUEST,
                format!("At most {MAX_STATS} stats can be requested at once"),
            ));
        }
        let computed = core::iter::once(LaneStat::NetWorth)
            .chain(requested.iter().copied())
            .unique()
            .collect();
        Ok(Self {
            requested,
            computed,
        })
    }

    /// `WITH` bindings reading every stat at the first tick from `at_time_s` on. The index is
    /// resolved once rather than per stat, and `has_sample` is derived from it rather than from a
    /// value, because `0` kills is a real reading. Out-of-range indexing yields `0`, so players
    /// whose match ended earlier read as unsampled.
    pub(super) fn sample_bindings(&self, at_time_s: u32) -> String {
        core::iter::once(format!(
            "arrayFirstIndex(t -> t >= {at_time_s}, stats.time_stamp_s) AS sample_index"
        ))
        .chain(
            self.computed
                .iter()
                .map(|stat| format!("stats.{stat}[sample_index] AS {stat}_sample")),
        )
        .chain(core::iter::once(
            "sample_index > 0 AS has_sample".to_owned(),
        ))
        .join(",\n        ")
    }

    pub(super) fn side_totals(&self) -> String {
        self.computed
            .iter()
            .format_with("", |stat, f| {
                f(&format_args!(
                    ",\n        toFloat64(sumIf({stat}_sample, team = 'Team0')) AS {stat}_t0,\n        toFloat64(sumIf({stat}_sample, team = 'Team1')) AS {stat}_t1"
                ))
            })
            .to_string()
    }

    /// Whether `lane_matchups` can serve every computed stat for a window starting at
    /// `min_unix_timestamp` / `min_match_id`. Net worth is stored for every lane; the other stats
    /// only from [`LANE_STATS_SINCE_MATCH_ID`] on (see [`LANE_STATS_SINCE_UNIX_TIMESTAMP`]).
    pub(super) fn in_lane_table(
        &self,
        min_unix_timestamp: Option<i64>,
        min_match_id: Option<u64>,
    ) -> bool {
        let backfilled = min_unix_timestamp.is_some_and(|ts| ts >= LANE_STATS_SINCE_UNIX_TIMESTAMP)
            || min_match_id.is_some_and(|id| id >= LANE_STATS_SINCE_MATCH_ID);
        self.computed.iter().all(|stat| stat.in_lane_table())
            && (backfilled || self.computed.iter().all(|stat| *stat == LaneStat::NetWorth))
    }

    /// ` AND ...` keeping only the `lane_matchups` rows that carry the requested stats. The
    /// non-net-worth columns were added on 2026-11-01 and backfilled from `match_player`; a row the
    /// backfill did not rewrite keeps empty stat arrays and must not read as zeros. All stat
    /// columns are written together, so checking one of them is enough. Empty when only net worth
    /// is read.
    pub(super) fn lane_table_filter(&self) -> String {
        self.requested
            .iter()
            .find(|stat| **stat != LaneStat::NetWorth)
            .map_or_else(String::new, |stat| {
                format!(" AND length({stat}_team0) = length(sample_times_s)")
            })
    }

    pub(super) fn side_swap(&self) -> String {
        self.computed
            .iter()
            .format_with("", |stat, f| {
                f(&format_args!(
                    ",\n    [{stat}_t0, {stat}_t1] AS x_{stat}_value,\n    [{stat}_t0 - {stat}_t1, {stat}_t1 - {stat}_t0] AS x_{stat}_diff"
                ))
            })
            .to_string()
    }
}

#[derive(
    Debug,
    Clone,
    Copy,
    PartialEq,
    Eq,
    Hash,
    PartialOrd,
    Ord,
    Serialize,
    Deserialize,
    EnumString,
    IntoStaticStr,
    VariantArray,
    ToSchema,
)]
#[cfg_attr(test, derive(proptest_derive::Arbitrary))]
#[strum(serialize_all = "snake_case")]
#[serde(rename_all = "snake_case")]
pub(super) enum LaneGroupBy {
    AssignedLane,
    HeroIds,
    EnemyHeroIds,
}

impl LaneGroupBy {
    fn column_name(self) -> &'static str {
        self.into()
    }

    const fn definition(self) -> &'static str {
        match self {
            Self::AssignedLane => "assigned_lane",
            Self::HeroIds => "arrayMap(h -> toUInt32(h), duo) AS hero_ids",
            Self::EnemyHeroIds => "arrayMap(h -> toUInt32(h), enemy_duo) AS enemy_hero_ids",
        }
    }

    /// Grouping column on `lane_matchups`, whose `UInt8` hero ids pack a sorted duo into one
    /// `UInt16`. Grouping the per-sample pass on the duo arrays instead cost ~4x the CPU over a
    /// season (`lane_soul_curve`, 2026-10-13); wider integer keys were as slow as the arrays.
    const fn packed_definition(self) -> &'static str {
        match self {
            Self::AssignedLane => "assigned_lane",
            Self::HeroIds => "toUInt16(duo[1] * 256 + duo[2]) AS hero_key",
            Self::EnemyHeroIds => "toUInt16(enemy_duo[1] * 256 + enemy_duo[2]) AS enemy_hero_key",
        }
    }

    const fn packed_name(self) -> &'static str {
        match self {
            Self::AssignedLane => "assigned_lane",
            Self::HeroIds => "hero_key",
            Self::EnemyHeroIds => "enemy_hero_key",
        }
    }

    /// The output column of [`Self::packed_definition`].
    const fn unpacked(self) -> &'static str {
        match self {
            Self::AssignedLane => "assigned_lane",
            Self::HeroIds => {
                "[toUInt32(intDiv(hero_key, 256)), toUInt32(hero_key % 256)] AS hero_ids"
            }
            Self::EnemyHeroIds => {
                "[toUInt32(intDiv(enemy_hero_key, 256)), toUInt32(enemy_hero_key % 256)] AS enemy_hero_ids"
            }
        }
    }

    /// Stand-in for a folded dimension. `0` is free for `assigned_lane`: unassigned players are
    /// filtered out before grouping.
    const fn folded(self) -> &'static str {
        match self {
            Self::AssignedLane => "toUInt32(0) AS assigned_lane",
            Self::HeroIds => "CAST([], 'Array(UInt32)') AS hero_ids",
            Self::EnemyHeroIds => "CAST([], 'Array(UInt32)') AS enemy_hero_ids",
        }
    }
}

pub(super) struct LaneGrouping(Vec<LaneGroupBy>);

impl LaneGrouping {
    pub(super) fn new(group_by: Option<&[LaneGroupBy]>) -> Self {
        let requested = group_by.unwrap_or(LaneGroupBy::VARIANTS);
        Self(
            // Declaration order, so column order never depends on the order the caller asked for.
            LaneGroupBy::VARIANTS
                .iter()
                .copied()
                .filter(|dim| requested.contains(dim))
                .collect(),
        )
    }

    pub(super) fn dims(&self) -> &[LaneGroupBy] {
        &self.0
    }

    /// Folded dimensions are omitted so nothing downstream can group on them.
    pub(super) fn select_grouped(&self) -> String {
        self.0
            .iter()
            .map(|dim| format!("{},", dim.definition()))
            .join("\n    ")
    }

    /// [`Self::select_grouped`] with [`LaneGroupBy::packed_definition`].
    pub(super) fn select_grouped_packed(&self) -> String {
        self.0
            .iter()
            .map(|dim| format!("{},", dim.packed_definition()))
            .join("\n    ")
    }

    /// Comma-separated packed grouping columns, for `GROUP BY` and `IN`.
    pub(super) fn packed_names(&self) -> String {
        self.0.iter().map(|dim| dim.packed_name()).join(", ")
    }

    pub(super) fn select_all_defined(&self) -> String {
        self.select_all(LaneGroupBy::definition)
    }

    pub(super) fn select_all_by_name(&self) -> String {
        self.select_all(LaneGroupBy::column_name)
    }

    pub(super) fn select_all_unpacked(&self) -> String {
        self.select_all(LaneGroupBy::unpacked)
    }

    fn select_all(&self, grouped: impl Fn(LaneGroupBy) -> &'static str) -> String {
        LaneGroupBy::VARIANTS
            .iter()
            .map(|&dim| {
                if self.0.contains(&dim) {
                    grouped(dim)
                } else {
                    dim.folded()
                }
            })
            .join(",\n    ")
    }

    /// Empty when nothing is grouped, collapsing the query to a single row.
    pub(super) fn group_by_clause(&self, extra: &[&str]) -> String {
        self.group_by_names(LaneGroupBy::column_name, extra)
    }

    pub(super) fn packed_group_by_clause(&self, extra: &[&str]) -> String {
        self.group_by_names(LaneGroupBy::packed_name, extra)
    }

    fn group_by_names(&self, name: impl Fn(LaneGroupBy) -> &'static str, extra: &[&str]) -> String {
        let cols = self
            .0
            .iter()
            .map(|dim| name(*dim))
            .chain(extra.iter().copied())
            .join(", ");
        if cols.is_empty() {
            String::new()
        } else {
            format!("GROUP BY {cols}")
        }
    }
}

pub(super) fn matches_having_clause(min_matches: Option<u64>, max_matches: Option<u64>) -> String {
    having_clause(&range_filters("matches_played", min_matches, max_matches))
}

/// ` AND assigned_lane IN (...)`, or empty without a lane filter.
fn lanes_filter(assigned_lanes: Option<&[u32]>) -> String {
    assigned_lanes
        .filter(|lanes| !lanes.is_empty())
        .map_or_else(String::new, |lanes| {
            format!(" AND assigned_lane IN ({})", id_list(lanes))
        })
}

/// One element per requested stat, in request order — the ordering the response mapping relies on.
/// `CAST` rather than a bare `[]` so the empty case still carries `empty_type`.
pub(super) fn stat_array(
    stats: &LaneStats,
    empty_type: &str,
    expr: impl Fn(LaneStat) -> String,
) -> String {
    if stats.requested.is_empty() {
        return format!("CAST([], '{empty_type}')");
    }
    format!("[{}]", stats.requested.iter().map(|s| expr(*s)).join(", "))
}

/// The predicate every pass over `match_player` scans a lane query with.
pub(super) struct LaneScanFilters<'a> {
    pub game_mode: Option<&'a [GameMode]>,
    pub match_mode: Option<&'a [MatchMode]>,
    pub info: MatchInfoFilters,
    pub assigned_lanes: Option<&'a [u32]>,
    /// ` AND ...` fragments from [`super::common_filters::LaneDuoFilters`].
    pub accounts: &'a str,
    pub heroes: &'a str,
    /// Heroes every surviving matchup must contain, from the same source.
    pub required_heroes: &'a [u32],
}

impl LaneScanFilters<'_> {
    pub(super) fn build(&self) -> String {
        let lanes = lanes_filter(self.assigned_lanes);
        let match_mode = MatchMode::sql_filter(self.match_mode);
        let game_mode = GameMode::sql_filter(self.game_mode);
        let info = self.info.build();
        // The duo filters run after the per-lane GROUP BY, so without this every match in the
        // window is aggregated and then thrown away. Restricting the scan to matches that
        // contain all requested heroes is a superset of what those filters keep and lets the
        // primary key skip the rest (measured 280 M -> 28 M rows for a two-hero duo).
        let matches = if self.required_heroes.is_empty() {
            String::new()
        } else {
            format!(
                " AND match_id IN (SELECT match_id FROM match_player WHERE {match_mode} AND \
                 {game_mode}{info} AND hero_id IN ({}) GROUP BY match_id HAVING uniqExact(hero_id) \
                 = {})",
                id_list(self.required_heroes),
                self.required_heroes.len()
            )
        };
        // `account_id = 0` players are excluded, as in `lane_matchups`: they share a sorting key, so
        // merges keep only one of them per match and their lanes can't be rebuilt.
        format!(
            "{match_mode} AND {game_mode}{info} AND team IN ('Team0', 'Team1') AND assigned_lane > \
             0 AND account_id != 0{lanes}{}{}{matches}",
            self.accounts, self.heroes,
        )
    }
}

/// The predicate a `lane_matchups` read (migration 51) is scanned with. The table only holds lanes
/// that were two a side, so the team and lane checks of [`LaneScanFilters`] are built in.
pub(super) struct LaneTableFilters<'a> {
    pub game_mode: Option<&'a [GameMode]>,
    pub match_mode: Option<&'a [MatchMode]>,
    pub info: MatchInfoFilters,
    pub assigned_lanes: Option<&'a [u32]>,
    pub duos: &'a LaneDuoFilters<'a>,
}

impl LaneTableFilters<'_> {
    pub(super) fn build(&self) -> String {
        let lanes = lanes_filter(self.assigned_lanes);
        let match_mode = MatchMode::sql_filter(self.match_mode);
        let game_mode = GameMode::sql_filter(self.game_mode);
        let info = self.info.build();
        // Either side of the lane may turn out to be the requested duo; the per-side `ARRAY JOIN`
        // settles which. Dropping lanes neither side can match first keeps that unroll small.
        let sides = self.duos.side_filters("team0", "team1");
        let duos = if sides.is_empty() {
            String::new()
        } else {
            let swapped = self.duos.side_filters("team1", "team0");
            format!(" AND ((true{sides}) OR (true{swapped}))")
        };
        format!("{match_mode} AND {game_mode}{info}{lanes}{duos}")
    }
}
