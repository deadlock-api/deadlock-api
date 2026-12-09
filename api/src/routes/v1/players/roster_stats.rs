//! Shared query of the enemy and mate stats endpoints: per other player, how often and with
//! which result the account played against or with them, from `player_match_roster`.

use crate::utils::match_modes::{GameMode, MatchMode};
use crate::utils::sql::{
    DURATION_COLUMN, MatchInfoFilters, ROSTER_DURATION_COLUMN, having_clause, id_list,
};

/// Which of the roster's player arrays to count.
#[derive(Debug, Clone, Copy)]
pub(super) enum RosterSide {
    Enemy,
    Mate,
}

impl RosterSide {
    const fn id_column(self) -> &'static str {
        match self {
            Self::Enemy => "enemy_id",
            Self::Mate => "mate_id",
        }
    }

    const fn array_column(self) -> &'static str {
        match self {
            Self::Enemy => "enemy_ids",
            Self::Mate => "mate_ids",
        }
    }

    const fn log_comment(self) -> &'static str {
        match self {
            Self::Enemy => "enemy_stats",
            Self::Mate => "mate_stats",
        }
    }
}

pub(super) struct RosterStatsQuery<'a> {
    pub side: RosterSide,
    pub account_id: u32,
    pub game_mode: Option<&'a [GameMode]>,
    pub match_mode: Option<&'a [MatchMode]>,
    pub match_info: MatchInfoFilters,
    pub min_matches_played: Option<u64>,
    pub max_matches_played: Option<u64>,
    /// Restricts the other players to these accounts.
    pub other_ids: Option<&'a [u32]>,
}

impl RosterStatsQuery<'_> {
    /// `won` is the queried account's own result, so `wins` counts the matches the account won:
    /// against an enemy that is the enemy losing, with a mate it is winning together.
    pub(super) fn build(&self) -> String {
        if !MatchMode::is_agg_servable(self.match_mode)
            || MatchMode::agg_sql_filter(self.match_mode).is_some()
        {
            return self.build_filtered_roster();
        }
        let mut filters = vec![
            format!("account_id = {}", self.account_id),
            GameMode::sql_filter(self.game_mode),
        ];
        filters.extend(self.match_info.predicates("", ROSTER_DURATION_COLUMN));
        // PREWHERE: under FINAL, ClickHouse only moves sorting-key conditions there itself, so
        // the other filters would run after reading every column. Duplicate versions of a row
        // never differ in the filtered columns (checked 2026-10-04), so filtering before FINAL
        // keeps the same rows.
        let prewhere_clause = format!("PREWHERE {}", filters.join(" AND "));
        self.aggregate("player_match_roster FINAL", &prewhere_clause)
    }

    fn build_filtered_roster(&self) -> String {
        let account_id = self.account_id;
        // The stored roster has no match_mode column and only covers ranked and unranked.
        // Find the account's matches first so match_player can use its match_id sorting key.
        let mut filters = vec![
            format!("account_id = {account_id}"),
            GameMode::sql_filter(self.game_mode),
            MatchMode::sql_filter(self.match_mode),
        ];
        filters.extend(self.match_info.predicates("", DURATION_COLUMN));
        let filters = filters.join(" AND ");
        let array = self.side.array_column();
        let team_operator = match self.side {
            RosterSide::Mate => "=",
            RosterSide::Enemy => "!=",
        };
        let source = format!(
            "(
        SELECT match_id,
               groupArray((account_id, team, mp.won)) AS roster,
               arrayFirst(p -> p.1 = {account_id}, roster) AS player,
               player.3 AS won,
               arrayMap(p -> p.1, arrayFilter(p -> p.1 != {account_id} AND p.2 {team_operator} player.2, roster)) AS {array}
        FROM match_player AS mp FINAL
        PREWHERE match_id IN (
            SELECT match_id FROM player_match_stats FINAL
            PREWHERE {filters}
        )
        WHERE team IN ('Team0', 'Team1')
        GROUP BY match_id
        HAVING arrayExists(p -> p.1 = {account_id}, roster)
    )"
        );
        self.aggregate(&source, "")
    }

    fn aggregate(&self, source: &str, prewhere_clause: &str) -> String {
        let id = self.side.id_column();
        let array = self.side.array_column();
        let log_comment = self.side.log_comment();
        // The other player's id comes from the ARRAY JOIN, so its filter stays in WHERE.
        let where_clause = self.other_ids.map_or_else(String::new, |ids| {
            format!("WHERE {id} IN ({})", id_list(ids))
        });
        let mut having_filters = vec![];
        if let Some(min_matches_played) = self.min_matches_played {
            having_filters.push(format!("matches_played >= {min_matches_played}"));
        }
        if let Some(max_matches_played) = self.max_matches_played {
            having_filters.push(format!("matches_played <= {max_matches_played}"));
        }
        let having_clause = having_clause(&having_filters);
        format!(
            "
    SELECT
        {id},
        countIf(won) as wins,
        count() as matches_played,
        groupArray(match_id) as matches
    FROM {source}
    ARRAY JOIN {array} AS {id}
    {prewhere_clause}
    {where_clause}
    GROUP BY {id}
    {having_clause}
    ORDER BY matches_played DESC
    SETTINGS log_comment = '{log_comment}'
    "
        )
    }
}
