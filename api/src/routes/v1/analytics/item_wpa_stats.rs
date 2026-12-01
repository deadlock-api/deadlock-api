//! Win probability added (WPA) of items.
//!
//! How much more often the buyer's team won than with the other items bought in the same
//! situation. Computed by the `wpa_c` view over the counters the
//! live WPA pipeline keeps in `ClickHouse` (`wpa_*` objects, `workers/wpa-tool`).

use std::sync::Arc;

use axum::Json;
use axum::extract::State;
use axum::http::StatusCode;
use axum::response::IntoResponse;
use axum_extra::extract::Query;
use chrono::{DateTime, NaiveDate, Utc};
use clickhouse::Row;
use itertools::Itertools as _;
use serde::{Deserialize, Serialize};
use tracing::{debug, warn};
use utoipa::{IntoParams, ToSchema};

use crate::context::AppState;
use crate::error::{APIError, APIResult};
use crate::utils::parse::{comma_separated_deserialize_option, default_last_month_timestamp};
use crate::utils::sql::cached_ch_query;

/// The longest time range one request may cover, in days (the counters keep 127).
const MAX_WINDOW_DAYS: i64 = 62;
/// Half-life when `wpa_params` holds no calibrated one.
const DEFAULT_HALF_LIFE_DAYS: f64 = 7.0;
/// A calibrated half-life is used within these bounds.
const CALIBRATED_HALF_LIFE_RANGE: (f64, f64) = (1.0, 60.0);
const MAX_HALF_LIFE_DAYS: f64 = 365.0;
/// The highest average badge (Eternus 6).
const MAX_BADGE: u8 = 116;
const MAX_HERO_IDS: usize = 64;

#[derive(Debug, Clone, Deserialize, IntoParams, PartialEq, Default)]
#[cfg_attr(test, derive(proptest_derive::Arbitrary))]
pub(super) struct ItemWpaStatsQuery {
    /// Bucket allows you to group the stats by a specific field. See [`WpaBucket`].
    #[serde(default)]
    #[param(inline)]
    bucket: WpaBucket,
    /// Filter matches based on their start time (Unix timestamp). Counted in whole UTC days: the day
    /// of this timestamp is the first one. **Default:** 30 days ago.
    #[serde(default = "default_last_month_timestamp")]
    #[param(default = default_last_month_timestamp)]
    min_unix_timestamp: Option<i64>,
    /// Filter matches based on their start time (Unix timestamp). Counted in whole UTC days: the day
    /// of this timestamp is the last one. **Default:** now. At most 62 days after `min_unix_timestamp`.
    max_unix_timestamp: Option<i64>,
    /// Age decay: a day's purchases weigh `2^(-days before the last day / half_life_days)`, so the
    /// numbers follow balance changes without a hard cut. `0` weighs every day equally.
    /// **Default:** the half-life calibrated from how fast item values drift (see the description).
    #[param(minimum = 0, maximum = 365)]
    half_life_days: Option<f64>,
    /// Filter matches based on the average badge level (tier = first digits, subtier = last digit) of
    /// *both* teams involved, at tier resolution (the subtier is ignored). Setting a badge filter leaves
    /// out unranked matches, which have no badge. See more: <https://api.deadlock-api.com/v1/assets/ranks>
    #[param(minimum = 0, maximum = 116)]
    min_average_badge: Option<u8>,
    /// See `min_average_badge`.
    #[param(minimum = 0, maximum = 116)]
    max_average_badge: Option<u8>,
    /// Only purchases by these heroes, comma separated. Without `bucket=hero` this is the item's
    /// WPA among these heroes (compared with other purchases by these heroes). See more:
    /// <https://api.deadlock-api.com/v1/assets/heroes>
    #[param(value_type = Option<String>)]
    #[serde(default, deserialize_with = "comma_separated_deserialize_option")]
    #[cfg_attr(
        test,
        proptest(strategy = "crate::utils::proptest_utils::arb_small_u32_list()")
    )]
    hero_ids: Option<Vec<u32>>,
    /// Only purchases at or after this game time (seconds). Purchase times are kept in 5-minute
    /// buckets: a bucket counts when it starts within `[min_bought_at_s, max_bought_at_s)`.
    min_bought_at_s: Option<u32>,
    /// Only purchases before this game time (seconds). See `min_bought_at_s`.
    max_bought_at_s: Option<u32>,
    /// Only return these items, comma separated. Does not change any value: every item is still
    /// compared with all other purchases. See more: <https://api.deadlock-api.com/v1/assets/items>
    #[param(value_type = Option<String>)]
    #[serde(default, deserialize_with = "comma_separated_deserialize_option")]
    #[cfg_attr(
        test,
        proptest(strategy = "crate::utils::proptest_utils::arb_small_u32_list()")
    )]
    item_ids: Option<Vec<u32>>,
    /// Only purchases by buyers who already hold this item when they buy (an item id): which items
    /// help most **given you already have it**. Every purchase is then compared with the other items
    /// bought by holders of it, and `wpa` is shrunk toward the item's WPA over all buyers
    /// (`wpa_overall`); `wpa - wpa_overall` is the two items' synergy. Not with `bucket=hero`.
    /// See more: <https://api.deadlock-api.com/v1/assets/items>
    owned_item_id: Option<u32>,
    /// Only return rows with at least this many purchases. Rows with few purchases have wide intervals
    /// and extreme values. **Default:** 20.
    #[serde(default = "default_min_purchases")]
    #[param(default = default_min_purchases)]
    min_purchases: Option<u64>,
}

/// How the rows are grouped.
///
/// Time periods and rank tiers are compared within themselves (each gets its own baselines, as with a filter); hero,
/// game time and win probability group the purchases of the same comparison.
#[derive(Debug, Clone, Copy, Deserialize, ToSchema, Default, PartialEq, Eq, Hash)]
#[cfg_attr(test, derive(proptest_derive::Arbitrary))]
#[serde(rename_all = "snake_case")]
pub enum WpaBucket {
    /// No bucketing: one row per item.
    #[default]
    NoBucket,
    /// By hero (`bucket` = hero id): one row per hero × item, shrunk toward the item's WPA (see `hero_weight`).
    Hero,
    /// By rank tier of the match's average badge (`bucket` = tier × 10, e.g. 80 for tier 8; unranked matches are 0).
    AvgBadge,
    /// By start day (`bucket` = Unix timestamp of the UTC day). No age decay within a period.
    StartTimeDay,
    /// By start week (`bucket` = Unix timestamp of the week's Sunday, UTC). No age decay within a period.
    StartTimeWeek,
    /// By start month (`bucket` = Unix timestamp of the month's first day, UTC). No age decay within a period.
    StartTimeMonth,
    /// By game time of the purchase in 10-minute steps (`bucket` = first minute: 0, 10, 20, …).
    GameTimeMin,
    /// By the win probability of the buyer's team when it bought the item, in deciles (`bucket` = 0, 10, …, 90 %):
    /// does the item help more when ahead or when behind?
    WinProbability,
}

impl WpaBucket {
    /// The `bucket` argument of `wpa_c` (`BUCKETS` in the generator).
    const fn code(self) -> u8 {
        match self {
            Self::NoBucket => 0,
            Self::Hero => 1,
            Self::AvgBadge => 2,
            Self::StartTimeDay => 3,
            Self::StartTimeWeek => 4,
            Self::StartTimeMonth => 5,
            Self::GameTimeMin => 6,
            Self::WinProbability => 7,
        }
    }
}

/// How clearly an item helps or hurts, from its interval.
///
/// `clearly_better` / `clearly_worse` when
/// the whole interval is beyond ±u (the working uncertainty, 0.35 pp), `better` / `worse` when it
/// is above / below 0, otherwise `unclear`.
#[derive(Debug, Clone, Copy, Serialize, ToSchema, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum WpaGrade {
    ClearlyBetter,
    Better,
    Unclear,
    Worse,
    ClearlyWorse,
}

impl WpaGrade {
    fn from_sql(grade: &str) -> Option<Self> {
        match grade {
            "clearly better" => Some(Self::ClearlyBetter),
            "better" => Some(Self::Better),
            "unclear" => Some(Self::Unclear),
            "worse" => Some(Self::Worse),
            "clearly worse" => Some(Self::ClearlyWorse),
            _ => None,
        }
    }
}

#[derive(Debug, Clone, Serialize, ToSchema)]
pub struct ItemWpaStats {
    /// See more: <https://api.deadlock-api.com/v1/assets/items>
    pub item_id: u32,
    /// The bucket value (depends on the bucket query parameter; 0 without one).
    pub bucket: u32,
    /// Win probability added, in percentage points: how much more often the buyer's team won than
    /// with the other items bought at the same tier, by the same hero, at the same game time and win
    /// probability. `+1.5` means the buyer's team won 1.5 percentage points more often.
    pub wpa: f64,
    /// Low end of the interval of `wpa`: the 95% sampling interval widened for one undetected
    /// confounder (u = 0.35 pp).
    pub wpa_low: f64,
    /// High end of the interval of `wpa`.
    pub wpa_high: f64,
    /// Standard error of `wpa` from sampling alone, in percentage points.
    pub standard_error: f64,
    pub grade: WpaGrade,
    /// Purchases in the filter.
    pub purchases: u64,
    /// Purchases after the age decay: the sample size the standard error comes from.
    pub effective_purchases: f64,
    /// With `bucket=hero`: this hero's own WPA for the item, before it is shrunk toward the item's.
    pub hero_wpa_raw: Option<f64>,
    /// With `bucket=hero`: the share of `wpa` that is this hero's own data (the rest is the item's
    /// WPA over all heroes). Near 0 for rare hero × item pairs, near 1 for common ones.
    pub hero_weight: Option<f64>,
    /// With `owned_item_id`: the item's WPA over all buyers, compared the same way (the same filter
    /// and comparison cells). `wpa - wpa_overall` is how much more (or less) the item adds when the
    /// buyer already holds the owned item.
    pub wpa_overall: Option<f64>,
    /// With `owned_item_id`: the share of `wpa` that comes from the holders' own purchases (the rest
    /// is `wpa_overall`). Near 0 for rare pairs, near 1 for common ones.
    pub owned_weight: Option<f64>,
}

#[derive(Debug, Clone, Row, Serialize, Deserialize)]
pub(super) struct WpaRow {
    item_id: u32,
    bucket: u32,
    purchases: u64,
    effective_purchases: f64,
    wpa: f64,
    wpa_raw: f64,
    own_weight: f64,
    standard_error: f64,
    wpa_low: f64,
    wpa_high: f64,
    grade: String,
    /// The item's WPA over all buyers (`wpa_c_owned` only; 0 from `wpa_c`).
    wpa_overall: f64,
}

#[derive(Debug, Clone, Row, Serialize, Deserialize)]
pub(super) struct HalfLife {
    value: f64,
}

/// The arguments of `wpa_c`, validated.
#[derive(Debug, Clone, PartialEq)]
struct WpaParams {
    bucket: WpaBucket,
    d_from: NaiveDate,
    d_to: NaiveDate,
    half_life: f64,
    rank_lo: i8,
    rank_hi: i8,
    heroes: Vec<u8>,
    min_from: u16,
    min_to: u16,
    owned: Option<u32>,
}

#[expect(
    clippy::unnecessary_wraps,
    reason = "serde defaults of Option fields return Option"
)]
const fn default_min_purchases() -> Option<u64> {
    Some(20)
}

fn bad_request(msg: impl Into<String>) -> APIError {
    APIError::status_msg(StatusCode::BAD_REQUEST, msg.into())
}

fn day_of(ts: i64) -> APIResult<NaiveDate> {
    DateTime::<Utc>::from_timestamp(ts, 0)
        .map(|d| d.date_naive())
        .ok_or_else(|| bad_request(format!("Invalid timestamp: {ts}")))
}

/// Maps the query onto the arguments of `wpa_c`: days, rank tiers (badge / 10, -1 = unranked)
/// and game minutes of the 5-minute buckets.
fn params(
    query: &ItemWpaStatsQuery,
    default_half_life: f64,
    today: NaiveDate,
) -> APIResult<WpaParams> {
    let d_to = query
        .max_unix_timestamp
        .map(day_of)
        .transpose()?
        .map_or(today, |d| d.min(today));
    let d_from = match query.min_unix_timestamp {
        Some(ts) => day_of(ts)?,
        None => d_to
            .checked_sub_days(chrono::Days::new(30))
            .ok_or_else(|| bad_request("Invalid max_unix_timestamp"))?,
    };
    if d_from > d_to {
        return Err(bad_request(
            "min_unix_timestamp is after max_unix_timestamp",
        ));
    }
    if d_to.signed_duration_since(d_from).num_days() >= MAX_WINDOW_DAYS {
        return Err(bad_request(format!(
            "The time range covers at most {MAX_WINDOW_DAYS} days"
        )));
    }
    let half_life = query.half_life_days.unwrap_or(default_half_life);
    if !(half_life.is_finite() && (0.0..=MAX_HALF_LIFE_DAYS).contains(&half_life)) {
        return Err(bad_request(format!(
            "half_life_days must be between 0 and {MAX_HALF_LIFE_DAYS}"
        )));
    }
    let (rank_lo, rank_hi) = match (query.min_average_badge, query.max_average_badge) {
        (None, None) => (-1, i8::MAX),
        (lo, hi) => {
            let (lo, hi) = (lo.unwrap_or(0), hi.unwrap_or(MAX_BADGE));
            if lo > hi || hi > MAX_BADGE {
                return Err(bad_request(format!(
                    "Badges must satisfy min_average_badge <= max_average_badge <= {MAX_BADGE}"
                )));
            }
            let tier = |b: u8| {
                i8::try_from(b / 10).map_err(|e| bad_request(format!("Invalid badge {b}: {e}")))
            };
            (tier(lo)?, tier(hi)?)
        }
    };
    let ids = query.hero_ids.as_deref().unwrap_or_default();
    if ids.len() > MAX_HERO_IDS {
        return Err(bad_request(format!("At most {MAX_HERO_IDS} hero_ids")));
    }
    let heroes = ids
        .iter()
        .map(|&id| u8::try_from(id).map_err(|e| bad_request(format!("Invalid hero_id {id}: {e}"))))
        .collect::<APIResult<Vec<u8>>>()?
        .into_iter()
        .sorted_unstable()
        .dedup()
        .collect();
    let minutes = |s: u32, ceil: bool| {
        let m = if ceil { s.div_ceil(60) } else { s / 60 };
        u16::try_from(m)
            .map_err(|e| bad_request(format!("Purchase times must be below 65535 minutes: {e}")))
    };
    let min_from = query.min_bought_at_s.map_or(Ok(0), |s| minutes(s, true))?;
    let min_to = query
        .max_bought_at_s
        .map_or(Ok(u16::MAX), |s| minutes(s, false))?;
    if min_from > min_to {
        return Err(bad_request("min_bought_at_s is after max_bought_at_s"));
    }
    if query.owned_item_id.is_some() && query.bucket == WpaBucket::Hero {
        return Err(bad_request(
            "owned_item_id cannot be combined with bucket=hero",
        ));
    }
    Ok(WpaParams {
        bucket: query.bucket,
        d_from,
        d_to,
        half_life,
        rank_lo,
        rank_hi,
        heroes,
        min_from,
        min_to,
        owned: query.owned_item_id,
    })
}

/// The query over `wpa_c`, or with an owned item over `wpa_c_owned` (the same arguments and `owned`),
/// whose `C_all` is the item's WPA over all buyers.
fn build_query(p: &WpaParams) -> String {
    let (view, owned, overall) = p.owned.map_or_else(
        || ("wpa_c", String::new(), "toFloat64(0)"),
        |id| {
            (
                "wpa_c_owned",
                format!(", owned = {id}"),
                "toFloat64(assumeNotNull(C_all))",
            )
        },
    );
    format!(
        "
    SELECT toUInt32(item_id) AS item_id, toUInt32(bucket) AS bucket, toUInt64(assumeNotNull(purchases)) AS purchases,
           toFloat64(assumeNotNull(n_eff)) AS effective_purchases, toFloat64(assumeNotNull(C)) AS wpa,
           toFloat64(assumeNotNull(C_raw)) AS wpa_raw, toFloat64(assumeNotNull(own_weight)) AS own_weight,
           toFloat64(assumeNotNull(se)) AS standard_error, toFloat64(assumeNotNull(I_lo)) AS wpa_low,
           toFloat64(assumeNotNull(I_hi)) AS wpa_high, toString(grade) AS grade, {overall} AS wpa_overall
    FROM {view}(bucket = {bucket}, d_from = '{d_from}', d_to = '{d_to}', half_life = {half_life},
               rank_lo = {rank_lo}, rank_hi = {rank_hi}, heroes = [{heroes}], min_from = {min_from}, min_to = {min_to}{owned})
    WHERE isFinite(wpa) AND isFinite(wpa_low) AND isFinite(wpa_high)
    SETTINGS log_comment = 'item_wpa_stats'
    ",
        bucket = p.bucket.code(),
        d_from = p.d_from.format("%Y-%m-%d"),
        d_to = p.d_to.format("%Y-%m-%d"),
        half_life = p.half_life,
        rank_lo = p.rank_lo,
        rank_hi = p.rank_hi,
        heroes = p.heroes.iter().join(", "),
        min_from = p.min_from,
        min_to = p.min_to,
    )
}

cached_ch_query! {
    fn run_query(3600) -> Vec<WpaRow>;
}

cached_ch_query! {
    fn run_half_life_query(3600) -> Vec<HalfLife>;
}

/// The calibrated half-life (`wpa-tool calibrate-constants`), within bounds; the default without one.
async fn default_half_life(ch_client: &clickhouse::Client) -> f64 {
    let sql = format!(
        "SELECT dictGetOrDefault('default.wpa_params_dict', 'value', 'half_life_days', toFloat64({DEFAULT_HALF_LIFE_DAYS})) AS value \
         SETTINGS log_comment = 'item_wpa_stats_half_life'"
    );
    match run_half_life_query(ch_client, &sql).await {
        Ok(rows) => rows
            .first()
            .map(|r| r.value)
            .filter(|v| v.is_finite())
            .map_or(DEFAULT_HALF_LIFE_DAYS, |v| {
                v.clamp(CALIBRATED_HALF_LIFE_RANGE.0, CALIBRATED_HALF_LIFE_RANGE.1)
            }),
        Err(e) => {
            warn!(
                "Reading the calibrated WPA half-life failed, using {DEFAULT_HALF_LIFE_DAYS}: {e}"
            );
            DEFAULT_HALF_LIFE_DAYS
        }
    }
}

/// The response rows: `item_ids` and `min_purchases` select rows of the cached result, so they
/// cost no query of their own.
fn to_stats(
    rows: &[WpaRow],
    query: &ItemWpaStatsQuery,
    bucket: WpaBucket,
) -> APIResult<Vec<ItemWpaStats>> {
    let owned = query.owned_item_id.is_some();
    let items = query.item_ids.as_deref().filter(|ids| !ids.is_empty());
    rows.iter()
        .filter(|r| items.is_none_or(|ids| ids.contains(&r.item_id)))
        .filter(|r| query.min_purchases.is_none_or(|n| r.purchases >= n))
        .map(|r| {
            let grade = WpaGrade::from_sql(&r.grade)
                .ok_or_else(|| APIError::internal(format!("Unknown WPA grade: {}", r.grade)))?;
            Ok(ItemWpaStats {
                item_id: r.item_id,
                bucket: r.bucket,
                wpa: r.wpa,
                wpa_low: r.wpa_low,
                wpa_high: r.wpa_high,
                standard_error: r.standard_error,
                grade,
                purchases: r.purchases,
                effective_purchases: r.effective_purchases,
                hero_wpa_raw: (bucket == WpaBucket::Hero).then_some(r.wpa_raw),
                hero_weight: (bucket == WpaBucket::Hero).then_some(r.own_weight),
                wpa_overall: owned.then_some(r.wpa_overall),
                owned_weight: owned.then_some(r.own_weight),
            })
        })
        .collect()
}

async fn get_item_wpa_stats(
    ch_client: &clickhouse::Client,
    query: &ItemWpaStatsQuery,
) -> APIResult<Vec<ItemWpaStats>> {
    let half_life = match query.half_life_days {
        Some(h) => h,
        None => default_half_life(ch_client).await,
    };
    let p = params(query, half_life, Utc::now().date_naive())?;
    let query_str = build_query(&p);
    debug!(?query_str);
    let rows: Arc<Vec<WpaRow>> = run_query(ch_client, &query_str).await?;
    to_stats(&rows, query, p.bucket)
}

#[utoipa::path(
    get,
    path = "/item-wpa-stats",
    params(ItemWpaStatsQuery),
    responses(
        (status = OK, description = "Item WPA stats", body = [ItemWpaStats]),
        (status = BAD_REQUEST, description = "Provided parameters are invalid."),
        (status = INTERNAL_SERVER_ERROR, description = "Failed to fetch item WPA stats")
    ),
    tags = ["Analytics"],
    summary = "Item WPA Stats",
    // Scalar shows both: the stability flag and a badge beside the operation's name.
    extensions(
        ("x-scalar-stability" = json!("experimental")),
        ("x-badges" = json!([{ "name": "Experimental", "color": "orange" }]))
    ),
    description = super::describe("
> **Experimental:** the method, the parameters and the response may still change without notice.

How much each item helps its buyer's team win: **win probability added (WPA)**, in percentage points.

A purchase is compared with the other items bought in the same situation: the same item tier, hero, game time (10
minutes) and win probability of the buyer's team when it was bought (estimated from the match state: minute, net-worth
lead, item-value lead, objectives, dead players). Raw win rates mix up the item with when and by whom it is bought; WPA
compares like with like. Unlike win rates it says nothing about the buyer's skill beyond that situation.

**How to read a row:** `wpa = 1.5` means the buyer's team won 1.5 percentage points more often than with the other
items bought in the same situations. `wpa_low`..`wpa_high` is the interval and `grade` summarises it.

**Filters:** time range (whole UTC days, at most 62), age decay, rank range, heroes and game time of the purchase. The
comparison always stays within the filter: with a rank filter, buyers are compared with other buyers of that rank range.
`item_ids` and `min_purchases` only select rows.

**Buckets:** `bucket` groups the rows by hero, rank tier, start day / week / month, game time or the buyer's win
probability (see the parameter). Time periods and rank tiers are compared within themselves; with `bucket=hero` a
hero × item value is shrunk toward the item's, so rare pairs are not noise.

**Items already held:** `owned_item_id` answers *what to buy next when I already have this item*: it
compares only purchases by buyers who hold that item, in coarser cells (item tier, hero, 10 minutes, win probability),
and reports the item's WPA over all buyers beside it (`wpa_overall`); the difference is the two items' synergy.

**Age decay:** by default a day's purchases weigh less the older they are, with a half-life calibrated daily from how
fast item values drift, so changes from a patch show up within days. `half_life_days=0` turns it off.

Data is live: a match counts once it is ingested. Only Normal-mode ranked and unranked matches count.

Results are cached for **1 hour** based on the combination of query parameters provided.
    ")
)]
pub(super) async fn item_wpa_stats(
    Query(query): Query<ItemWpaStatsQuery>,
    State(state): State<AppState>,
) -> APIResult<impl IntoResponse> {
    get_item_wpa_stats(&state.ch_client_ro, &query)
        .await
        .map(Json)
}

#[cfg(test)]
mod tests {
    use proptest::prelude::*;

    use super::*;
    use crate::utils::proptest_utils::assert_valid_sql;

    fn today() -> NaiveDate {
        NaiveDate::from_ymd_opt(2026, 12, 1).unwrap()
    }

    fn ts(y: i32, m: u32, d: u32, h: u32) -> i64 {
        NaiveDate::from_ymd_opt(y, m, d)
            .unwrap()
            .and_hms_opt(h, 0, 0)
            .unwrap()
            .and_utc()
            .timestamp()
    }

    #[test]
    fn defaults_cover_the_last_30_days_of_every_rank() {
        let p = params(&ItemWpaStatsQuery::default(), 7.0, today()).unwrap();
        assert_eq!(
            (p.d_from, p.d_to),
            (NaiveDate::from_ymd_opt(2026, 11, 1).unwrap(), today())
        );
        assert_eq!(
            (p.rank_lo, p.rank_hi, p.min_from, p.min_to),
            (-1, 127, 0, u16::MAX)
        );
        assert_eq!(p.half_life, 7.0);
    }

    #[test]
    fn filters_map_onto_the_view() {
        let q = ItemWpaStatsQuery {
            bucket: WpaBucket::Hero,
            min_unix_timestamp: Some(ts(2026, 11, 10, 15)),
            max_unix_timestamp: Some(ts(2026, 11, 20, 2)),
            half_life_days: Some(0.0),
            min_average_badge: Some(85),
            max_average_badge: Some(116),
            hero_ids: Some(vec![13, 6, 13]),
            min_bought_at_s: Some(600),
            max_bought_at_s: Some(1800),
            ..ItemWpaStatsQuery::default()
        };
        let p = params(&q, 7.0, today()).unwrap();
        assert_eq!(p.d_from, NaiveDate::from_ymd_opt(2026, 11, 10).unwrap());
        assert_eq!(p.d_to, NaiveDate::from_ymd_opt(2026, 11, 20).unwrap());
        assert_eq!((p.rank_lo, p.rank_hi), (8, 11));
        assert_eq!(p.heroes, vec![6, 13]);
        assert_eq!((p.min_from, p.min_to), (10, 30));
        let sql = build_query(&p);
        assert!(sql.contains(
            "wpa_c(bucket = 1, d_from = '2026-11-10', d_to = '2026-11-20', half_life = 0,\n               rank_lo = 8, rank_hi = 11, heroes = [6, 13], min_from = 10, min_to = 30)"
        ), "{sql}");
        assert_valid_sql(&sql);
    }

    #[test]
    fn an_owned_item_queries_the_owned_view() {
        let q = ItemWpaStatsQuery {
            owned_item_id: Some(805_079_544),
            ..ItemWpaStatsQuery::default()
        };
        let p = params(&q, 7.0, today()).unwrap();
        let sql = build_query(&p);
        assert!(sql.contains("FROM wpa_c_owned("), "{sql}");
        assert!(sql.contains("min_to = 65535, owned = 805079544)"), "{sql}");
        assert!(sql.contains("assumeNotNull(C_all)"), "{sql}");
        assert_valid_sql(&sql);
        let hero = ItemWpaStatsQuery {
            bucket: WpaBucket::Hero,
            ..q
        };
        params(&hero, 7.0, today()).unwrap_err();
    }

    #[test]
    fn invalid_ranges_are_rejected() {
        let bad = [
            ItemWpaStatsQuery {
                min_unix_timestamp: Some(ts(2026, 9, 1, 0)),
                ..Default::default()
            },
            ItemWpaStatsQuery {
                min_average_badge: Some(100),
                max_average_badge: Some(90),
                ..Default::default()
            },
            ItemWpaStatsQuery {
                half_life_days: Some(-1.0),
                ..Default::default()
            },
            ItemWpaStatsQuery {
                half_life_days: Some(f64::NAN),
                ..Default::default()
            },
            ItemWpaStatsQuery {
                hero_ids: Some(vec![300]),
                ..Default::default()
            },
            ItemWpaStatsQuery {
                min_bought_at_s: Some(1200),
                max_bought_at_s: Some(600),
                ..Default::default()
            },
        ];
        for q in bad {
            assert!(params(&q, 7.0, today()).is_err(), "{q:?}");
        }
    }

    #[test]
    fn the_operation_is_marked_experimental() {
        use utoipa_axum::router::OpenApiRouter;
        use utoipa_axum::routes;

        let (_, api) = OpenApiRouter::<AppState>::new()
            .routes(routes!(item_wpa_stats))
            .split_for_parts();
        let spec = serde_json::to_value(&api).unwrap();
        let op = &spec["paths"]["/item-wpa-stats"]["get"];
        assert_eq!(op["x-scalar-stability"], "experimental");
        assert_eq!(op["x-badges"][0]["name"], "Experimental");
        assert!(
            op["description"]
                .as_str()
                .unwrap()
                .contains("**Experimental:**")
        );
    }

    #[test]
    fn rows_are_selected_without_a_query() {
        let row = |item_id, purchases| WpaRow {
            item_id,
            bucket: 0,
            purchases,
            effective_purchases: 1.0,
            wpa: 1.0,
            wpa_raw: 1.0,
            own_weight: 1.0,
            standard_error: 0.1,
            wpa_low: 0.5,
            wpa_high: 1.5,
            grade: "clearly better".to_owned(),
            wpa_overall: 0.0,
        };
        let rows = [row(1, 10), row(2, 500), row(3, 900)];
        let q = ItemWpaStatsQuery {
            item_ids: Some(vec![2, 3]),
            min_purchases: Some(600),
            ..Default::default()
        };
        let out = to_stats(&rows, &q, WpaBucket::NoBucket).unwrap();
        assert_eq!(out.iter().map(|r| r.item_id).collect::<Vec<_>>(), vec![3]);
        assert_eq!(
            (out[0].bucket, out[0].hero_weight, out[0].grade),
            (0, None, WpaGrade::ClearlyBetter)
        );
        assert_eq!((out[0].wpa_overall, out[0].owned_weight), (None, None));
    }

    proptest! {
        #![proptest_config(ProptestConfig { cases: 64, max_shrink_iters: 16, failure_persistence: None, .. ProptestConfig::default() })]

        #[test]
        fn item_wpa_stats_build_query_is_valid_sql(query: ItemWpaStatsQuery) {
            if let Ok(p) = params(&query, 7.0, today()) {
                assert_valid_sql(&build_query(&p));
            }
        }
    }
}
