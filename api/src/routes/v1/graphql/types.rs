//! GraphQL output types: matches and their `match_player` rows, `player_match_history`
//! entries and stored Steam profiles.
//!
//! Every supported column is exposed as an `Option<T>` field. The resolver
//! projects only the GraphQL-requested fields into the underlying SQL SELECT,
//! so absent fields deserialize to `None` and are omitted from the response.
//!
//! The `items`, `upgrades` and `stats` Nested columns are typed objects (`Item`,
//! `UpgradePurchase`, `Stat`); the other Nested, `Map(...)` and array columns are
//! surfaced as a JSON scalar passthrough, so clients still get column-level
//! projection without each nested `ClickHouse` type being modelled as a GraphQL object.

use async_graphql::SimpleObject;
use serde::{Deserialize, Serialize};

use crate::routes::v1::players::steam::route::SteamProfileRow;

/// Generic JSON scalar used for `ClickHouse` Nested / Map / Array columns that
/// would otherwise need bespoke GraphQL types.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub(super) struct JsonScalar(pub serde_json::Value);

async_graphql::scalar!(JsonScalar);

#[expect(
    clippy::struct_field_names,
    reason = "field names are the public GraphQL fields and ClickHouse columns"
)]
#[derive(Clone, Debug, Default, Deserialize, SimpleObject)]
/// Field weights are row units per match (see `cost.rs`): `players` are a match's ~12 adjacent
/// rows, read and JSON-encoded in one `groupArray`.
#[graphql(complex, rename_fields = "snake_case")]
pub(super) struct Match {
    // Identity / schedule
    pub(super) match_id: Option<u64>,
    pub(super) start_time: Option<i64>,
    pub(super) duration_s: Option<u32>,

    // Match classification
    pub(super) match_mode: Option<String>,
    pub(super) game_mode: Option<String>,
    pub(super) game_mode_version: Option<u32>,
    pub(super) bot_difficulty: Option<String>,

    // Outcome
    pub(super) winning_team: Option<String>,
    pub(super) match_outcome: Option<String>,

    // Badge / matchmaking
    #[graphql(
        deprecation = "Valve stopped sending per-team averages on 2026-07-30; use average_badge"
    )]
    pub(super) average_badge_team_0: Option<u32>,
    #[graphql(
        deprecation = "Valve stopped sending per-team averages on 2026-07-30; use average_badge"
    )]
    pub(super) average_badge_team_1: Option<u32>,
    pub(super) average_badge: Option<u32>,
    pub(super) is_high_skill_range_parties: Option<bool>,
    pub(super) low_pri_pool: Option<bool>,
    pub(super) new_player_pool: Option<bool>,
    pub(super) not_scored: Option<bool>,
    pub(super) ranked_type: Option<String>,
    pub(super) rank_interval: Option<u32>,
    /// Seed the Broker's random corrupted-item penalties were rolled from.
    pub(super) corrupted_penalty_seed: Option<u32>,

    // Misc match flags / stats
    pub(super) rewards_eligible: Option<bool>,
    pub(super) earned_holiday_award_2025: Option<bool>,
    pub(super) objectives_mask_team_0: Option<u32>,
    pub(super) objectives_mask_team_1: Option<u32>,

    // JSON passthrough for complex columns
    #[graphql(complexity = 2)]
    pub(super) team_score: Option<JsonScalar>,
    #[graphql(complexity = 2)]
    pub(super) match_tracked_stats: Option<JsonScalar>,
    #[graphql(complexity = 2)]
    pub(super) team_0_tracked_stats: Option<JsonScalar>,
    #[graphql(complexity = 2)]
    pub(super) team_1_tracked_stats: Option<JsonScalar>,
    #[graphql(complexity = 30)]
    pub(super) objectives: Option<JsonScalar>,
    #[graphql(complexity = 4)]
    pub(super) mid_boss: Option<JsonScalar>,
    #[graphql(complexity = 1)]
    pub(super) street_brawl_rounds: Option<JsonScalar>,
    #[graphql(complexity = 2)]
    pub(super) banned_hero_ids: Option<JsonScalar>,
    /// Hero id of every player slot of the match, indexed by slot (index 0 is slot 0, which is
    /// no player): resolves the slots of `players.damage_matrix`. 0 where no player has the slot.
    #[graphql(complexity = 1)]
    pub(super) slot_hero_ids: Option<JsonScalar>,
    pub(super) first_mid_boss_time_s: Option<u32>,
    pub(super) first_objective_destroyed_time_s: Option<u32>,

    #[graphql(complexity = "4 * child_complexity")]
    pub(super) players: Option<Vec<MatchPlayer>>,
}

impl Match {
    /// Sets the `account_id` of the players in `protected` (sorted) to 0, drops their build id and
    /// moves them to the end: the players come in `account_id` order, so their place would narrow it down.
    pub(super) fn anonymize_players(&mut self, protected: &[u32]) {
        let players = self.players.as_deref_mut().unwrap_or_default();
        for player in &mut *players {
            if player
                .account_id
                .is_some_and(|id| protected.binary_search(&id).is_ok())
            {
                player.account_id = Some(0);
                // Players often play a build they published, which names its author.
                player.hero_build_id = None;
            }
        }
        players.sort_by_key(|player| player.account_id == Some(0));
    }
}

#[derive(Clone, Debug, Default, Deserialize, SimpleObject)]
/// Field weights are row units (see `cost.rs`), measured per row with each row in its own
/// granule; `items` / `upgrades` / `stats` weigh per selected subfield.
#[graphql(complex, rename_fields = "snake_case")]
pub(super) struct MatchPlayer {
    // Identity
    pub(super) match_id: Option<u64>,
    /// 0 for a player who opted out of tracking. A match can have several: tell them apart by
    /// `player_slot`.
    pub(super) account_id: Option<u32>,
    pub(super) player_slot: Option<u32>,
    pub(super) team: Option<String>,
    pub(super) hero_id: Option<u32>,
    pub(super) party: Option<u32>,
    pub(super) assigned_lane: Option<u32>,

    // Match-level (denormalized on match_player)
    pub(super) start_time: Option<i64>,
    pub(super) duration_s: Option<u32>,
    pub(super) match_mode: Option<String>,
    pub(super) game_mode: Option<String>,
    pub(super) winning_team: Option<String>,
    pub(super) match_outcome: Option<String>,
    #[graphql(
        deprecation = "Valve stopped sending per-team averages on 2026-07-30; use average_badge"
    )]
    pub(super) average_badge_team_0: Option<u32>,
    #[graphql(
        deprecation = "Valve stopped sending per-team averages on 2026-07-30; use average_badge"
    )]
    pub(super) average_badge_team_1: Option<u32>,
    pub(super) average_badge: Option<u32>,

    // Core combat stats
    pub(super) kills: Option<u32>,
    pub(super) deaths: Option<u32>,
    pub(super) assists: Option<u32>,
    pub(super) net_worth: Option<u32>,
    pub(super) last_hits: Option<u32>,
    pub(super) denies: Option<u32>,
    pub(super) ability_points: Option<u32>,
    pub(super) player_level: Option<u32>,
    pub(super) abandon_match_time_s: Option<u32>,
    pub(super) mvp_rank: Option<u32>,
    pub(super) won: Option<bool>,
    pub(super) hero_xp: Option<u32>,
    pub(super) hero_equips: Option<Vec<u64>>,
    /// The `items.item_id` entries that are abilities.
    #[graphql(skip)]
    pub(super) abilities: Option<Vec<u32>>,
    /// When the row was ingested, as a unix timestamp.
    pub(super) created_at: Option<i64>,

    // Materialized maxima
    pub(super) max_level: Option<u32>,
    pub(super) max_player_damage: Option<u32>,
    pub(super) max_player_damage_taken: Option<u32>,
    pub(super) max_boss_damage: Option<u32>,
    pub(super) max_creep_damage: Option<u32>,
    pub(super) max_creep_kills: Option<u32>,
    pub(super) max_neutral_kills: Option<u32>,
    pub(super) max_neutral_damage: Option<u32>,
    pub(super) max_max_health: Option<u32>,
    pub(super) max_hero_bullets_hit: Option<u32>,
    pub(super) max_hero_bullets_hit_crit: Option<u32>,
    pub(super) max_shots_hit: Option<u32>,
    pub(super) max_shots_missed: Option<u32>,
    pub(super) max_self_healing: Option<u32>,
    pub(super) max_player_healing: Option<u32>,
    pub(super) max_gold_player: Option<u32>,
    pub(super) max_gold_player_orbs: Option<u32>,
    pub(super) max_gold_lane_creep: Option<u32>,
    pub(super) max_gold_lane_creep_orbs: Option<u32>,
    pub(super) max_gold_neutral_creep: Option<u32>,
    pub(super) max_gold_neutral_creep_orbs: Option<u32>,
    pub(super) max_gold_boss: Option<u32>,
    pub(super) max_gold_boss_orb: Option<u32>,
    pub(super) max_gold_treasure: Option<u32>,
    pub(super) max_gold_denied: Option<u32>,
    pub(super) max_gold_death_loss: Option<u32>,
    pub(super) max_gold_assists: Option<u32>,
    pub(super) max_gold_team_bonus: Option<u32>,
    pub(super) max_gold_breakable: Option<u32>,
    pub(super) max_gold_ability_assassinate: Option<u32>,
    pub(super) max_gold_item_trophy_collector: Option<u32>,
    pub(super) max_gold_item_cultist_sacrifice: Option<u32>,
    pub(super) max_gold_item_goose_egg: Option<u32>,
    pub(super) max_gold_item_scrooges_ledger: Option<u32>,
    pub(super) max_gold_item_charity_kettle: Option<u32>,
    pub(super) max_gold_item_six_geese_a_laying: Option<u32>,
    pub(super) max_gold_item_naughty_list: Option<u32>,
    pub(super) max_damage_mitigated: Option<u32>,
    pub(super) max_absorption_provided: Option<u32>,
    pub(super) max_heal_prevented: Option<u32>,
    pub(super) max_possible_creeps: Option<u32>,
    pub(super) max_weapon_power: Option<u32>,
    pub(super) max_tech_power: Option<u32>,
    pub(super) max_teammate_healing: Option<u32>,
    pub(super) max_teammate_barriering: Option<u32>,
    /// The last `stats` snapshot of the match.
    #[graphql(complexity = "8_usize.saturating_mul(child_complexity).min(400)")]
    pub(super) final_stats: Option<Stat>,

    // Player-level flags
    pub(super) rewards_eligible: Option<bool>,
    pub(super) earned_holiday_award_2025: Option<bool>,

    // Ranked
    pub(super) player_match_outcome: Option<String>,
    pub(super) player_rank_initial_display_rank: Option<u32>,
    pub(super) player_rank_initial_flat_progress: Option<u32>,
    pub(super) player_rank_final_flat_progress: Option<u32>,
    pub(super) player_rank_desired_progress_change: Option<i32>,
    pub(super) player_rank_initial_calibration_games: Option<u32>,
    pub(super) player_rank_initial_demotion_protection_games: Option<u32>,
    pub(super) player_rank_consumed_demotion_protection: Option<bool>,
    pub(super) player_rank_initial_win_streak: Option<u32>,

    // Demo-derived
    pub(super) hero_build_id: Option<u32>,
    /// Hero locked before the pre-game swap window; null when unknown. Differs from `hero_id` when the player swapped.
    pub(super) pregame_hero_id: Option<u32>,

    #[graphql(complexity = "6 * child_complexity")]
    pub(super) items: Option<Vec<Item>>,
    /// The `items` entries that are purchased upgrade items (no abilities, no
    /// starting items, no corrupted items: those keep the normal item's id and are
    /// only in `items`, with bit 23 (`0x800000`) set in `upgrade_info`).
    #[graphql(complexity = "7 * child_complexity")]
    pub(super) upgrades: Option<Vec<UpgradePurchase>>,
    #[graphql(complexity = "4 * child_complexity")]
    pub(super) stats: Option<Vec<Stat>>,
    #[graphql(complexity = 50)]
    pub(super) death_details: Option<JsonScalar>,
    /// End-of-match totals of the player's damage matrix, one object per (`stat_type`, `source`,
    /// `dealer_slot`, `target_slot`): `stat_type` is `damage`, `healing`, `heal_prevented`,
    /// `regen`, `crowd_control` (milliseconds) or `mitigated_by_source`; `source` is the ability,
    /// item or weapon class name, a category (`Bullet`, `Ability`, `Melee`, `Misc`,
    /// `UnknownAbility`, not always the sum of the specific sources) or the crowd control /
    /// mitigation kind. `damage` entries also carry `mitigated` and `lethal`. Slot 0 is every
    /// non-hero unit; `slot_hero_ids` gives the hero of each slot. For `mitigated_by_source` the
    /// dealer is the defender and the target the attacker.
    #[graphql(complexity = 60)]
    pub(super) damage_matrix: Option<JsonScalar>,
    /// Hero id of every player slot of the match, indexed by slot (index 0 is slot 0, which is
    /// no player): resolves the slots of `players.damage_matrix`. 0 where no player has the slot.
    #[graphql(complexity = 1)]
    pub(super) slot_hero_ids: Option<JsonScalar>,
    #[graphql(complexity = 15)]
    pub(super) accolades: Option<JsonScalar>,
    #[graphql(complexity = 2)]
    pub(super) book_reward: Option<JsonScalar>,
    #[graphql(complexity = 30)]
    pub(super) power_up_buffs: Option<JsonScalar>,
    #[graphql(complexity = 5)]
    pub(super) ability_stats: Option<JsonScalar>,
    #[graphql(complexity = 5)]
    pub(super) player_tracked_stats: Option<JsonScalar>,
    #[graphql(complexity = 15)]
    pub(super) stats_type_stat: Option<JsonScalar>,
    #[graphql(complexity = 6)]
    pub(super) hero_xp_rewards: Option<JsonScalar>,
    #[graphql(complexity = 2)]
    pub(super) hero_release_votes: Option<JsonScalar>,
}

/// One `player_match_history` row per (`account_id`, `match_id`) — the same
/// data as the REST `/v1/players/{account_id}/match-history` endpoint, minus
/// the on-demand Steam fetch (only what `ClickHouse` has stored).
#[derive(Clone, Debug, Default, Deserialize, SimpleObject)]
#[graphql(complex, rename_fields = "snake_case")]
pub(super) struct MatchHistoryEntry {
    pub(super) account_id: Option<u32>,
    pub(super) match_id: Option<u64>,
    /// See more: <https://api.deadlock-api.com/v1/assets/heroes>
    pub(super) hero_id: Option<u32>,
    pub(super) hero_level: Option<u32>,
    pub(super) start_time: Option<i64>,
    pub(super) game_mode: Option<String>,
    pub(super) match_mode: Option<String>,
    pub(super) player_team: Option<String>,
    pub(super) player_kills: Option<u32>,
    pub(super) player_deaths: Option<u32>,
    pub(super) player_assists: Option<u32>,
    pub(super) denies: Option<u32>,
    pub(super) net_worth: Option<u32>,
    pub(super) last_hits: Option<u32>,
    pub(super) abandoned_time_s: Option<u32>,
    pub(super) match_duration_s: Option<u32>,
    /// The winning team id.
    pub(super) match_result: Option<u32>,
    pub(super) objectives_mask_team_0: Option<u32>,
    pub(super) objectives_mask_team_1: Option<u32>,
    pub(super) brawl_score_team_0: Option<u32>,
    pub(super) brawl_score_team_1: Option<u32>,
    pub(super) brawl_avg_round_time_s: Option<u32>,
    pub(super) won: Option<bool>,
    /// How the match was scored for the player.
    pub(super) player_match_outcome: Option<String>,
    /// The ranked badge shown for the player after the match (tier = first digits, subtier = last digit), capped at Eternus 6. See more: <https://api.deadlock-api.com/v1/assets/ranks>
    pub(super) ranked_display_badge: Option<u32>,
    /// The ranked progress change the player got from this match.
    pub(super) ranked_delta: Option<i32>,
    /// Non-zero if this match counted towards the player's ranked calibration.
    pub(super) ranked_calibration_match: Option<u32>,
    /// Whether the player's demotion protection absorbed a loss in this match.
    pub(super) ranked_used_demotion_protection: Option<bool>,
    /// Whether the match was played in the low priority pool. Null for entries stored before this was recorded.
    pub(super) low_pri_pool: Option<bool>,
}

/// Stored Steam profile of a player, from the `steam_profiles` table (no live
/// Steam Web API fetch). Same data as the REST `/v1/players/steam` endpoint.
#[derive(Clone, Debug, SimpleObject)]
#[graphql(rename_fields = "snake_case")]
pub(super) struct SteamProfile {
    pub(super) account_id: u32,
    pub(super) personaname: String,
    pub(super) profileurl: String,
    pub(super) avatar: String,
    pub(super) avatarmedium: String,
    pub(super) avatarfull: String,
    pub(super) realname: Option<String>,
    pub(super) countrycode: Option<String>,
    pub(super) last_updated: chrono::DateTime<chrono::Utc>,
}

impl From<SteamProfileRow> for SteamProfile {
    fn from(row: SteamProfileRow) -> Self {
        Self {
            account_id: row.account_id,
            personaname: row.personaname,
            profileurl: row.profileurl,
            avatar: row.avatar,
            avatarmedium: row.avatarmedium,
            avatarfull: row.avatarfull,
            realname: row.realname,
            countrycode: row.countrycode,
            last_updated: row.last_updated,
        }
    }
}

#[expect(
    clippy::struct_field_names,
    reason = "field names are the public GraphQL fields and ClickHouse columns"
)]
#[derive(Clone, Debug, Default, Deserialize, SimpleObject)]
#[graphql(complex, rename_fields = "snake_case")]
pub(super) struct Item {
    pub(super) game_time_s: Option<u32>,
    #[graphql(skip)]
    pub(super) item_id: Option<u32>,
    #[graphql(skip)]
    pub(super) upgrade_id: Option<u32>,
    pub(super) sold_time_s: Option<u32>,
    pub(super) flags: Option<u32>,
    #[graphql(skip)]
    pub(super) imbued_ability_id: Option<u32>,
    pub(super) upgrade_info: Option<u32>,
    /// The player's net worth in the last `stats` snapshot before the purchase.
    pub(super) net_worth_at_buy: Option<u32>,
}

#[derive(Clone, Debug, Default, Deserialize, SimpleObject)]
#[graphql(complex, rename_fields = "snake_case")]
pub(super) struct UpgradePurchase {
    #[graphql(skip)]
    pub(super) item_id: Option<u32>,
    pub(super) game_time_s: Option<u32>,
    pub(super) sold_time_s: Option<u32>,
    pub(super) net_worth_at_buy: Option<u32>,
}

#[derive(Clone, Debug, Default, Deserialize, SimpleObject)]
#[graphql(rename_fields = "snake_case")]
pub(super) struct Stat {
    pub(super) time_stamp_s: Option<u32>,
    pub(super) net_worth: Option<u32>,
    pub(super) gold_player: Option<u32>,
    pub(super) gold_player_orbs: Option<u32>,
    pub(super) gold_lane_creep_orbs: Option<u32>,
    pub(super) gold_neutral_creep_orbs: Option<u32>,
    pub(super) gold_boss: Option<u32>,
    pub(super) gold_boss_orb: Option<u32>,
    pub(super) gold_treasure: Option<u32>,
    pub(super) gold_denied: Option<u32>,
    pub(super) gold_death_loss: Option<u32>,
    pub(super) gold_lane_creep: Option<u32>,
    pub(super) gold_neutral_creep: Option<u32>,
    pub(super) kills: Option<u32>,
    pub(super) deaths: Option<u32>,
    pub(super) assists: Option<u32>,
    pub(super) creep_kills: Option<u32>,
    pub(super) neutral_kills: Option<u32>,
    pub(super) possible_creeps: Option<u32>,
    pub(super) creep_damage: Option<u32>,
    pub(super) player_damage: Option<u32>,
    pub(super) neutral_damage: Option<u32>,
    pub(super) boss_damage: Option<u32>,
    pub(super) denies: Option<u32>,
    pub(super) player_healing: Option<u32>,
    pub(super) ability_points: Option<u32>,
    pub(super) self_healing: Option<u32>,
    pub(super) player_damage_taken: Option<u32>,
    pub(super) max_health: Option<u32>,
    pub(super) weapon_power: Option<u32>,
    pub(super) tech_power: Option<u32>,
    pub(super) shots_hit: Option<u32>,
    pub(super) shots_missed: Option<u32>,
    pub(super) damage_absorbed: Option<u32>,
    pub(super) absorption_provided: Option<u32>,
    pub(super) hero_bullets_hit: Option<u32>,
    pub(super) hero_bullets_hit_crit: Option<u32>,
    pub(super) heal_prevented: Option<u32>,
    pub(super) heal_lost: Option<u32>,
    pub(super) damage_mitigated: Option<u32>,
    pub(super) level: Option<u32>,
    pub(super) player_barriering: Option<u32>,
    pub(super) teammate_healing: Option<u32>,
    pub(super) teammate_barriering: Option<u32>,
    pub(super) self_damage: Option<u32>,
    pub(super) bullet_kills: Option<u32>,
    pub(super) melee_kills: Option<u32>,
    pub(super) ability_kills: Option<u32>,
    pub(super) headshot_kills: Option<u32>,
    /// Rebuilt from the delta-encoded `custom_user_stats_keys`/`_values` columns, one cumulative
    /// sum per time stamp: measured 1.7-5 ms per row, ~40x a plain subfield.
    #[graphql(complexity = 40)]
    pub(super) custom_user_stats: Option<JsonScalar>,
    pub(super) gold_source_players_kills: Option<u32>,
    pub(super) gold_source_players_damage: Option<u32>,
    pub(super) gold_source_players_gold: Option<u32>,
    pub(super) gold_source_players_gold_orbs: Option<u32>,
    pub(super) gold_source_lane_creeps_kills: Option<u32>,
    pub(super) gold_source_lane_creeps_damage: Option<u32>,
    pub(super) gold_source_lane_creeps_gold: Option<u32>,
    pub(super) gold_source_lane_creeps_gold_orbs: Option<u32>,
    pub(super) gold_source_neutrals_kills: Option<u32>,
    pub(super) gold_source_neutrals_damage: Option<u32>,
    pub(super) gold_source_neutrals_gold: Option<u32>,
    pub(super) gold_source_neutrals_gold_orbs: Option<u32>,
    pub(super) gold_source_bosses_kills: Option<u32>,
    pub(super) gold_source_bosses_damage: Option<u32>,
    pub(super) gold_source_bosses_gold: Option<u32>,
    pub(super) gold_source_bosses_gold_orbs: Option<u32>,
    pub(super) gold_source_treasure_kills: Option<u32>,
    pub(super) gold_source_treasure_damage: Option<u32>,
    pub(super) gold_source_treasure_gold: Option<u32>,
    pub(super) gold_source_treasure_gold_orbs: Option<u32>,
    pub(super) gold_source_assists_kills: Option<u32>,
    pub(super) gold_source_assists_damage: Option<u32>,
    pub(super) gold_source_assists_gold: Option<u32>,
    pub(super) gold_source_assists_gold_orbs: Option<u32>,
    pub(super) gold_source_denies_kills: Option<u32>,
    pub(super) gold_source_denies_damage: Option<u32>,
    pub(super) gold_source_denies_gold: Option<u32>,
    pub(super) gold_source_denies_gold_orbs: Option<u32>,
    pub(super) gold_source_team_bonus_kills: Option<u32>,
    pub(super) gold_source_team_bonus_damage: Option<u32>,
    pub(super) gold_source_team_bonus_gold: Option<u32>,
    pub(super) gold_source_team_bonus_gold_orbs: Option<u32>,
    pub(super) gold_source_ability_assassinate_kills: Option<u32>,
    pub(super) gold_source_ability_assassinate_damage: Option<u32>,
    pub(super) gold_source_ability_assassinate_gold: Option<u32>,
    pub(super) gold_source_ability_assassinate_gold_orbs: Option<u32>,
    pub(super) gold_source_item_trophy_collector_kills: Option<u32>,
    pub(super) gold_source_item_trophy_collector_damage: Option<u32>,
    pub(super) gold_source_item_trophy_collector_gold: Option<u32>,
    pub(super) gold_source_item_trophy_collector_gold_orbs: Option<u32>,
    pub(super) gold_source_item_cultist_sacrifice_kills: Option<u32>,
    pub(super) gold_source_item_cultist_sacrifice_damage: Option<u32>,
    pub(super) gold_source_item_cultist_sacrifice_gold: Option<u32>,
    pub(super) gold_source_item_cultist_sacrifice_gold_orbs: Option<u32>,
    pub(super) gold_source_breakable_kills: Option<u32>,
    pub(super) gold_source_breakable_damage: Option<u32>,
    pub(super) gold_source_breakable_gold: Option<u32>,
    pub(super) gold_source_breakable_gold_orbs: Option<u32>,
    pub(super) gold_source_item_goose_egg_kills: Option<u32>,
    pub(super) gold_source_item_goose_egg_damage: Option<u32>,
    pub(super) gold_source_item_goose_egg_gold: Option<u32>,
    pub(super) gold_source_item_goose_egg_gold_orbs: Option<u32>,
    pub(super) gold_source_item_scrooges_ledger_kills: Option<u32>,
    pub(super) gold_source_item_scrooges_ledger_damage: Option<u32>,
    pub(super) gold_source_item_scrooges_ledger_gold: Option<u32>,
    pub(super) gold_source_item_scrooges_ledger_gold_orbs: Option<u32>,
    pub(super) gold_source_item_charity_kettle_kills: Option<u32>,
    pub(super) gold_source_item_charity_kettle_damage: Option<u32>,
    pub(super) gold_source_item_charity_kettle_gold: Option<u32>,
    pub(super) gold_source_item_charity_kettle_gold_orbs: Option<u32>,
    pub(super) gold_source_item_six_geese_a_laying_kills: Option<u32>,
    pub(super) gold_source_item_six_geese_a_laying_damage: Option<u32>,
    pub(super) gold_source_item_six_geese_a_laying_gold: Option<u32>,
    pub(super) gold_source_item_six_geese_a_laying_gold_orbs: Option<u32>,
    pub(super) gold_source_item_naughty_list_kills: Option<u32>,
    pub(super) gold_source_item_naughty_list_damage: Option<u32>,
    pub(super) gold_source_item_naughty_list_gold: Option<u32>,
    pub(super) gold_source_item_naughty_list_gold_orbs: Option<u32>,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn protected_players_lose_their_account_id_and_their_place() {
        let player = |account_id, kills| MatchPlayer {
            account_id: Some(account_id),
            kills: Some(kills),
            ..MatchPlayer::default()
        };
        let mut row = Match {
            players: Some(vec![player(5, 1), player(7, 2), player(8, 3)]),
            ..Match::default()
        };
        row.anonymize_players(&[7, 9]);
        let players: Vec<_> = row
            .players
            .unwrap()
            .iter()
            .map(|p| (p.account_id, p.kills))
            .collect();
        assert_eq!(
            players,
            [(Some(5), Some(1)), (Some(8), Some(3)), (Some(0), Some(2))]
        );
    }
}
