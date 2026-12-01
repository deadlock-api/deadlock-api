//! GraphQL input types for filtering matches, `match_player` rows and match history entries.
//!
//! Each scalar `*Filter` exposes the standard set of operators and compiles
//! into a SQL fragment. Values are inlined as literals (integers / quoted
//! strings) — the filter values come from async-graphql's parser so they're
//! constrained to safe primitives, and string values get single-quote escaped.
//!
//! Multiple field filters on a `MatchPlayerWhere` / `MatchHistoryWhere` are AND-ed.

use async_graphql::InputObject;
use itertools::Itertools as _;

use crate::routes::v1::graphql::projection::{
    MATCH_HISTORY_COLUMNS, SQL_AVG_BADGE, SQL_AVG_BADGE_T0, SQL_AVG_BADGE_T1, SQL_START_TIME_UNIX,
};
use crate::routes::v1::graphql::sql::match_history_merge_expr;

fn escape_sql_string(s: &str) -> String {
    s.replace('\\', "\\\\").replace('\'', "\\'")
}

fn quoted(s: &str) -> String {
    format!("'{}'", escape_sql_string(s))
}

fn and_join(mut parts: Vec<String>) -> Option<String> {
    match parts.len() {
        0 => None,
        1 => Some(parts.swap_remove(0)),
        _ => Some(format!("({})", parts.join(" AND "))),
    }
}

fn null_predicate(col: &str, is_null: bool) -> String {
    if is_null {
        format!("{col} IS NULL")
    } else {
        format!("{col} IS NOT NULL")
    }
}

macro_rules! numeric_filter {
    ($name:ident, $ty:ty) => {
        #[derive(Clone, Debug, Default, InputObject)]
        #[graphql(rename_fields = "snake_case")]
        pub(super) struct $name {
            pub(super) eq: Option<$ty>,
            pub(super) r#in: Option<Vec<$ty>>,
            pub(super) gt: Option<$ty>,
            pub(super) gte: Option<$ty>,
            pub(super) lt: Option<$ty>,
            pub(super) lte: Option<$ty>,
            pub(super) is_null: Option<bool>,
        }

        impl $name {
            pub(super) fn to_sql(&self, col: &str) -> Option<String> {
                self.to_sql_with(col, |v| v.to_string())
            }

            /// Like [`Self::to_sql`], rendering each value literal with `lit`.
            fn to_sql_with(&self, col: &str, lit: impl Fn($ty) -> String) -> Option<String> {
                let mut parts = Vec::new();
                if let Some(v) = self.eq {
                    parts.push(format!("{col} = {}", lit(v)));
                }
                if let Some(vs) = &self.r#in
                    && !vs.is_empty()
                {
                    parts.push(format!(
                        "{col} IN ({})",
                        vs.iter().map(|v| lit(*v)).join(",")
                    ));
                }
                if let Some(v) = self.gt {
                    parts.push(format!("{col} > {}", lit(v)));
                }
                if let Some(v) = self.gte {
                    parts.push(format!("{col} >= {}", lit(v)));
                }
                if let Some(v) = self.lt {
                    parts.push(format!("{col} < {}", lit(v)));
                }
                if let Some(v) = self.lte {
                    parts.push(format!("{col} <= {}", lit(v)));
                }
                if let Some(b) = self.is_null {
                    parts.push(null_predicate(col, b));
                }
                and_join(parts)
            }
        }
    };
}

numeric_filter!(U64Filter, u64);
numeric_filter!(U32Filter, u32);
numeric_filter!(I64Filter, i64);
numeric_filter!(I32Filter, i32);

impl I64Filter {
    /// Unix-timestamp filter on the `DateTime` `start_time` column.
    ///
    /// Compares the raw column against `toDateTime(N)` instead of
    /// `toUnixTimestamp(start_time)` against `N`: the minmax skip index
    /// `idx_start_time` evaluates a wrapped column per granule through the
    /// function, which cost ~30 CPU-s per `match_player` query over 1500
    /// accounts (benchmarked 1181ms -> 248ms wall, -83% CPU, same rows). Values
    /// outside `DateTime`'s range keep the wrapped form, where an `Int64`
    /// comparison stays exact.
    ///
    /// A SELECT alias `toUnixTimestamp(start_time) AS start_time` would shadow
    /// the column, so queries projecting it need `prefer_column_name_to_alias = 1`.
    pub(super) fn to_start_time_sql(&self) -> Option<String> {
        let in_range = [self.eq, self.gt, self.gte, self.lt, self.lte]
            .into_iter()
            .flatten()
            .chain(self.r#in.iter().flatten().copied())
            .all(|v| u32::try_from(v).is_ok());
        if in_range {
            self.to_sql_with("start_time", |v| format!("toDateTime({v})"))
        } else {
            self.to_sql(SQL_START_TIME_UNIX)
        }
    }
}

#[derive(Clone, Debug, Default, InputObject)]
#[graphql(rename_fields = "snake_case")]
pub(super) struct StringFilter {
    pub(super) eq: Option<String>,
    pub(super) r#in: Option<Vec<String>>,
    pub(super) is_null: Option<bool>,
}

impl StringFilter {
    pub(super) fn to_sql(&self, col: &str) -> Option<String> {
        let mut parts = Vec::new();
        if let Some(v) = &self.eq {
            parts.push(format!("{col} = {}", quoted(v)));
        }
        if let Some(vs) = &self.r#in
            && !vs.is_empty()
        {
            parts.push(format!(
                "{col} IN ({})",
                vs.iter().map(|s| quoted(s)).join(",")
            ));
        }
        if let Some(b) = self.is_null {
            parts.push(null_predicate(col, b));
        }
        and_join(parts)
    }
}

#[derive(Clone, Debug, Default, InputObject)]
#[graphql(rename_fields = "snake_case")]
pub(super) struct BoolFilter {
    pub(super) eq: Option<bool>,
    pub(super) is_null: Option<bool>,
}

impl BoolFilter {
    pub(super) fn to_sql(&self, col: &str) -> Option<String> {
        let mut parts = Vec::new();
        if let Some(v) = self.eq {
            parts.push(format!("{col} = {v}"));
        }
        if let Some(b) = self.is_null {
            parts.push(null_predicate(col, b));
        }
        and_join(parts)
    }
}

/// Filter input for the `matches` and (transitively) `match_players` queries.
/// All listed columns are filterable. Operations across fields are AND-ed.
#[derive(Clone, Debug, Default, InputObject)]
#[graphql(rename_fields = "snake_case")]
pub(super) struct MatchPlayerWhere {
    pub(super) match_id: Option<U64Filter>,
    pub(super) account_id: Option<U32Filter>,
    pub(super) hero_id: Option<U32Filter>,
    pub(super) player_slot: Option<U32Filter>,
    pub(super) team: Option<StringFilter>,
    pub(super) start_time: Option<I64Filter>,
    pub(super) duration_s: Option<U32Filter>,
    pub(super) match_mode: Option<StringFilter>,
    pub(super) game_mode: Option<StringFilter>,
    pub(super) winning_team: Option<StringFilter>,
    pub(super) match_outcome: Option<StringFilter>,
    #[graphql(
        deprecation = "Valve stopped sending per-team averages on 2026-07-30; use average_badge"
    )]
    pub(super) average_badge_team_0: Option<U32Filter>,
    #[graphql(
        deprecation = "Valve stopped sending per-team averages on 2026-07-30; use average_badge"
    )]
    pub(super) average_badge_team_1: Option<U32Filter>,
    pub(super) average_badge: Option<U32Filter>,
    pub(super) is_high_skill_range_parties: Option<BoolFilter>,
    pub(super) low_pri_pool: Option<BoolFilter>,
    pub(super) new_player_pool: Option<BoolFilter>,
    pub(super) not_scored: Option<BoolFilter>,
    pub(super) rewards_eligible: Option<BoolFilter>,
    pub(super) kills: Option<U32Filter>,
    pub(super) deaths: Option<U32Filter>,
    pub(super) assists: Option<U32Filter>,
    pub(super) net_worth: Option<U32Filter>,
    pub(super) player_level: Option<U32Filter>,
    pub(super) assigned_lane: Option<U32Filter>,
    pub(super) last_hits: Option<U32Filter>,
    pub(super) denies: Option<U32Filter>,
    pub(super) mvp_rank: Option<U32Filter>,
    pub(super) player_rank_initial_display_rank: Option<U32Filter>,
    pub(super) player_rank_initial_flat_progress: Option<U32Filter>,
    pub(super) player_rank_final_flat_progress: Option<U32Filter>,
    pub(super) player_rank_desired_progress_change: Option<I32Filter>,
    pub(super) player_rank_initial_calibration_games: Option<U32Filter>,
    pub(super) player_rank_initial_demotion_protection_games: Option<U32Filter>,
    pub(super) player_rank_consumed_demotion_protection: Option<BoolFilter>,
    pub(super) player_rank_initial_win_streak: Option<U32Filter>,
}

impl MatchPlayerWhere {
    pub(super) fn to_sql_filters(&self) -> Vec<String> {
        let mut out: Vec<String> = Vec::new();
        macro_rules! push {
            ($field:ident) => {
                push!($field, stringify!($field))
            };
            ($field:ident, $col:expr) => {
                if let Some(f) = &self.$field
                    && let Some(s) = f.to_sql($col)
                {
                    out.push(s);
                }
            };
        }
        // Match-level (identifying)
        push!(match_id);
        if let Some(s) = self
            .start_time
            .as_ref()
            .and_then(I64Filter::to_start_time_sql)
        {
            out.push(s);
        }
        push!(duration_s);
        push!(match_mode);
        push!(game_mode);
        push!(winning_team);
        push!(match_outcome);
        push!(average_badge_team_0, SQL_AVG_BADGE_T0);
        push!(average_badge_team_1, SQL_AVG_BADGE_T1);
        push!(average_badge, SQL_AVG_BADGE);
        push!(is_high_skill_range_parties);
        push!(low_pri_pool);
        push!(new_player_pool);
        push!(not_scored);
        push!(rewards_eligible);
        // Player-level
        push!(account_id);
        push!(hero_id);
        push!(player_slot);
        push!(team);
        push!(kills);
        push!(deaths);
        push!(assists);
        push!(net_worth);
        push!(player_level);
        push!(assigned_lane);
        push!(last_hits);
        push!(denies);
        push!(mvp_rank);
        push!(player_rank_initial_display_rank);
        push!(player_rank_initial_flat_progress);
        push!(player_rank_final_flat_progress);
        push!(player_rank_desired_progress_change);
        push!(player_rank_initial_calibration_games);
        push!(player_rank_initial_demotion_protection_games);
        push!(player_rank_consumed_demotion_protection);
        push!(player_rank_initial_win_streak);
        out
    }

    /// Account ids pinned by `account_id` `eq` / `in`, if every set filter is on
    /// a column `player_match_stats` also has.
    #[expect(
        clippy::unneeded_field_pattern,
        reason = "listing every field makes a new filter a compile error until it is classified here"
    )]
    pub(super) fn player_match_stats_accounts(&self) -> Option<Vec<u32>> {
        let Self {
            match_id: _,
            account_id,
            hero_id: _,
            player_slot,
            team,
            start_time: _,
            duration_s: _,
            match_mode: _,
            game_mode: _,
            winning_team,
            match_outcome,
            average_badge_team_0,
            average_badge_team_1,
            average_badge: _,
            is_high_skill_range_parties,
            low_pri_pool,
            new_player_pool,
            not_scored,
            rewards_eligible,
            kills: _,
            deaths: _,
            assists: _,
            net_worth: _,
            player_level: _,
            assigned_lane,
            last_hits: _,
            denies: _,
            mvp_rank: _,
            player_rank_initial_display_rank: _,
            player_rank_initial_flat_progress: _,
            player_rank_final_flat_progress: _,
            player_rank_desired_progress_change: _,
            player_rank_initial_calibration_games: _,
            player_rank_initial_demotion_protection_games: _,
            player_rank_consumed_demotion_protection: _,
            player_rank_initial_win_streak: _,
        } = self;
        let only_shared_columns = player_slot.is_none()
            && team.is_none()
            && winning_team.is_none()
            && match_outcome.is_none()
            && average_badge_team_0.is_none()
            && average_badge_team_1.is_none()
            && is_high_skill_range_parties.is_none()
            && low_pri_pool.is_none()
            && new_player_pool.is_none()
            && not_scored.is_none()
            && rewards_eligible.is_none()
            && assigned_lane.is_none();
        let account_id = account_id.as_ref().filter(|_| only_shared_columns)?;
        let ids: Vec<u32> = account_id
            .eq
            .into_iter()
            .chain(account_id.r#in.iter().flatten().copied())
            .collect();
        (!ids.is_empty()).then_some(ids)
    }
}

/// Filter input for the `match_history` query. Operations across fields are AND-ed.
#[derive(Clone, Debug, Default, InputObject)]
#[graphql(rename_fields = "snake_case")]
pub(super) struct MatchHistoryWhere {
    pub(super) account_id: Option<U32Filter>,
    pub(super) match_id: Option<U64Filter>,
    pub(super) hero_id: Option<U32Filter>,
    pub(super) hero_level: Option<U32Filter>,
    pub(super) start_time: Option<I64Filter>,
    pub(super) game_mode: Option<StringFilter>,
    pub(super) match_mode: Option<StringFilter>,
    pub(super) player_team: Option<StringFilter>,
    pub(super) player_kills: Option<U32Filter>,
    pub(super) player_deaths: Option<U32Filter>,
    pub(super) player_assists: Option<U32Filter>,
    pub(super) denies: Option<U32Filter>,
    pub(super) net_worth: Option<U32Filter>,
    pub(super) last_hits: Option<U32Filter>,
    pub(super) match_duration_s: Option<U32Filter>,
    pub(super) match_result: Option<U32Filter>,
    pub(super) won: Option<BoolFilter>,
    pub(super) player_match_outcome: Option<StringFilter>,
    pub(super) ranked_display_badge: Option<U32Filter>,
    pub(super) ranked_delta: Option<I32Filter>,
    pub(super) ranked_calibration_match: Option<U32Filter>,
    pub(super) ranked_used_demotion_protection: Option<BoolFilter>,
    pub(super) low_pri_pool: Option<BoolFilter>,
}

/// Compiled `match_history` filters. `player_match_history` is a
/// `CoalescingMergeTree` the query merges via `GROUP BY (account_id, match_id)`,
/// so filters on the coalesced columns (`ranked_*`, `low_pri_pool`) must run post-merge: they land
/// in `having` (compiled against the merged aggregate expression), while every
/// other column is identical across duplicate rows and filters pre-merge in
/// `where_`.
#[derive(Debug, Default)]
pub(super) struct MatchHistorySqlFilters {
    pub(super) where_: Vec<String>,
    pub(super) having: Vec<String>,
}

impl MatchHistoryWhere {
    pub(super) fn to_sql_filters(&self) -> MatchHistorySqlFilters {
        let mut out = MatchHistorySqlFilters::default();
        macro_rules! push {
            ($field:ident) => {
                push!($field, stringify!($field))
            };
            ($field:ident, $col:expr) => {
                if let Some(f) = &self.$field
                    && let Some(s) = f.to_sql($col)
                {
                    out.where_.push(s);
                }
            };
        }
        macro_rules! push_having {
            ($field:ident) => {
                if let Some(f) = &self.$field
                    && let Some(col) = MATCH_HISTORY_COLUMNS
                        .iter()
                        .find(|c| c.gql == stringify!($field))
                    && let Some(s) = f.to_sql(&match_history_merge_expr(col))
                {
                    out.having.push(s);
                }
            };
        }
        push!(account_id);
        push!(match_id);
        push!(hero_id);
        push!(hero_level);
        if let Some(s) = self
            .start_time
            .as_ref()
            .and_then(I64Filter::to_start_time_sql)
        {
            out.where_.push(s);
        }
        push!(game_mode);
        push!(match_mode);
        push!(player_team);
        push!(player_kills);
        push!(player_deaths);
        push!(player_assists);
        push!(denies);
        push!(net_worth);
        push!(last_hits);
        push!(match_duration_s);
        push!(match_result);
        push!(won);
        push!(player_match_outcome);
        push_having!(ranked_display_badge);
        push_having!(ranked_delta);
        push_having!(ranked_calibration_match);
        push_having!(ranked_used_demotion_protection);
        push_having!(low_pri_pool);
        out
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn empty_filter_produces_no_sql() {
        let f = U64Filter::default();
        assert_eq!(f.to_sql("match_id"), None);
    }

    #[test]
    fn eq_filter_produces_eq_sql() {
        let f = U64Filter {
            eq: Some(123),
            ..Default::default()
        };
        assert_eq!(f.to_sql("match_id"), Some("match_id = 123".into()));
    }

    #[test]
    fn combined_operators_are_anded() {
        let f = U64Filter {
            gte: Some(10),
            lt: Some(20),
            ..Default::default()
        };
        let sql = f.to_sql("match_id").unwrap();
        assert!(sql.contains("match_id >= 10"));
        assert!(sql.contains("match_id < 20"));
        assert!(sql.starts_with('('));
    }

    #[test]
    fn start_time_filter_compares_raw_column() {
        let f = I64Filter {
            gte: Some(1_790_757_612),
            r#in: Some(vec![1, 2]),
            ..Default::default()
        };
        assert_eq!(
            f.to_start_time_sql().unwrap(),
            "(start_time IN (toDateTime(1),toDateTime(2)) AND start_time >= toDateTime(1790757612))"
        );
    }

    #[test]
    fn start_time_filter_out_of_datetime_range_keeps_unix_comparison() {
        for v in [-1, i64::from(u32::MAX) + 1] {
            let f = I64Filter {
                gte: Some(100),
                lt: Some(v),
                ..Default::default()
            };
            assert_eq!(
                f.to_start_time_sql().unwrap(),
                format!(
                    "(toUnixTimestamp(start_time) >= 100 AND toUnixTimestamp(start_time) < {v})"
                )
            );
        }
    }

    #[test]
    fn string_filter_escapes_quotes() {
        let f = StringFilter {
            eq: Some("Ran'ked".into()),
            ..Default::default()
        };
        assert_eq!(f.to_sql("match_mode").unwrap(), "match_mode = 'Ran\\'ked'");
    }

    #[test]
    fn match_history_where_splits_coalesced_columns_into_having() {
        let w = MatchHistoryWhere {
            account_id: Some(U32Filter {
                eq: Some(123),
                ..Default::default()
            }),
            ranked_delta: Some(I32Filter {
                gt: Some(0),
                ..Default::default()
            }),
            ..Default::default()
        };
        let f = w.to_sql_filters();
        assert_eq!(f.where_, vec!["account_id = 123".to_owned()]);
        assert_eq!(
            f.having,
            vec!["argMaxIf(ranked_delta, created_at, ranked_delta IS NOT NULL) > 0".to_owned()]
        );
    }

    #[test]
    fn player_match_stats_accounts_needs_pinned_accounts_and_shared_columns() {
        let accounts = MatchPlayerWhere {
            account_id: Some(U32Filter {
                r#in: Some(vec![1, 2]),
                ..Default::default()
            }),
            hero_id: Some(U32Filter {
                eq: Some(7),
                ..Default::default()
            }),
            ..Default::default()
        };
        assert_eq!(accounts.player_match_stats_accounts(), Some(vec![1, 2]));

        let with_team = MatchPlayerWhere {
            team: Some(StringFilter {
                eq: Some("Team0".into()),
                ..Default::default()
            }),
            ..accounts
        };
        assert_eq!(with_team.player_match_stats_accounts(), None);

        let account_range = MatchPlayerWhere {
            account_id: Some(U32Filter {
                gt: Some(1),
                ..Default::default()
            }),
            ..Default::default()
        };
        assert_eq!(account_range.player_match_stats_accounts(), None);
    }

    #[test]
    fn in_filter_with_empty_vec_yields_no_predicate() {
        let f = U32Filter {
            r#in: Some(vec![]),
            ..Default::default()
        };
        assert_eq!(f.to_sql("hero_id"), None);
    }
}
