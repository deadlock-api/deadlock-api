use core::convert::Infallible;
use core::future::ready;
use core::time::Duration;
use std::collections::HashSet;

use axum::Json;
use axum::extract::{FromRequestParts, Path, State};
use axum::http::request::Parts;
use axum::http::{HeaderMap, StatusCode, header};
use axum::response::IntoResponse;
use axum_extra::extract::Query;
use cached::macros::cached;
use clickhouse::Row;
use clickhouse_utils::{BatchQuery, ClickhouseBatcher, in_clause};
use itertools::Itertools as _;
use serde::{Deserialize, Serialize};
use steam_proxy::{SteamProxyOptions, SteamProxyReply};
use tracing::{debug, warn};
use url::Url;
use utoipa::{IntoParams, ToSchema};
use valveprotos::deadlock::c_msg_client_to_gc_get_match_meta_data_response::EResult;
use valveprotos::deadlock::{
    CMsgClientToGcGetMatchMetaData, CMsgClientToGcGetMatchMetaDataResponse,
    EgcCitadelClientMessages,
};

use crate::context::AppState;
use crate::error::{APIError, APIResult};
use crate::routes::v1::matches::types::ClickhouseSalts;
use crate::services::feature_flags::STEAM_SALTS_FALLBACK;
use crate::services::pending_matches::{queue_requested_match, resolve_invalid_match};
use crate::services::rate_limiter::extractor::RateLimitKey;
use crate::services::rate_limiter::{DOCUMENTED_DEFAULT, Quota, RateLimit, Scope, describe};
use crate::utils::request::header_str;
use crate::utils::sql::POINT_LOOKUP_MAX_THREADS;
use crate::utils::types::MatchIdQuery;
use crate::utils::valve_replay::replay_file_url;

/// Fetching salts from Steam.
///
/// Sized to the bots' `GetMatchMetaData` quota at Valve, not to the bots' cooldown. On
/// 2026-12-11..14 Valve answered ~280 calls/h on average: ~1000/h for about 8 h after its quota
/// reset (~19-20 UTC), then ~120/h with ~80% of calls `KEResultRateLimited`. With 1500/h global
/// and 300/h per key, three keys took the quota within hours, and everyone else got 404s for the
/// rest of the day. The global limit keeps the calls within what Valve answers, so an admitted
/// request gets its salts. The small per-client limits spread that budget: replaying two of those
/// days, the in-game clients served went from ~2.1k to ~3.7k IPs and from ~74 to ~210 salts/h.
/// A rejected request queues its match for the to-fetch workers.
pub(crate) const RATE_LIMIT: RateLimit = RateLimit::new(
    "salts",
    &[
        Quota::new(Scope::Ip, 2, Duration::from_hours(1)),
        Quota::new(Scope::Key, 20, Duration::from_hours(1)),
        Quota::new(Scope::Global, 300, Duration::from_hours(1)),
    ],
);

/// Bot cooldown after a `GetMatchMetaData` job, i.e. 50 of them per bot per day.
const SALTS_JOB_COOLDOWN: Duration = Duration::from_secs(24 * 60 * 60 / 50);

/// `Cache-Control` of a response whose salts can no longer change: one week, as for metadata.
const SETTLED_CACHE_CONTROL: &str = "public, max-age=604800";

/// Sites whose visitors may not make the API fetch salts from Steam. On 2026-11-26..28
/// locktv.org's pages made ~15k `GetMatchMetaData` calls in 48 h, 40% of the bots' budget,
/// each for a different 2024 match.
const STEAM_BLOCKED_SITES: [&str; 1] = ["locktv.org"];

/// Whether a request may fetch salts missing from `ClickHouse` from Steam.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum SteamFallback {
    Allowed,
    /// The caller asked for no Steam call (`disable_steam=true`): a match without metadata is
    /// queued for the to-fetch workers instead.
    Disabled,
    /// The request came from a site in [`STEAM_BLOCKED_SITES`]: stored salts only, no Steam
    /// call and no queueing.
    Blocked,
}

impl SteamFallback {
    /// Blocked when `Origin` or `Referer` names a blocked site or one of its subdomains.
    /// Browsers send `Origin` on every cross-origin `fetch`, so a page can't drop it the way
    /// it can drop `Referer`.
    fn from_headers(headers: &HeaderMap) -> Self {
        let blocked = [header::ORIGIN, header::REFERER]
            .into_iter()
            .filter_map(|name| header_str(headers, name))
            .any(is_steam_blocked_site);
        if blocked {
            Self::Blocked
        } else {
            Self::Allowed
        }
    }

    /// Applies the caller's `disable_steam` query parameter, which can't lift a block.
    pub(super) const fn or_disabled(self, disable_steam: bool) -> Self {
        match self {
            Self::Allowed if disable_steam => Self::Disabled,
            other => other,
        }
    }
}

fn is_steam_blocked_site(url: &str) -> bool {
    let Some(host) = Url::parse(url)
        .ok()
        .and_then(|u| u.host_str().map(str::to_owned))
    else {
        return false;
    };
    STEAM_BLOCKED_SITES.iter().any(|site| {
        host == *site
            || host
                .strip_suffix(site)
                .is_some_and(|rest| rest.ends_with('.'))
    })
}

impl<S> FromRequestParts<S> for SteamFallback
where
    S: Send + Sync,
{
    type Rejection = Infallible;

    fn from_request_parts(
        parts: &mut Parts,
        _state: &S,
    ) -> impl Future<Output = Result<Self, Self::Rejection>> + Send {
        ready(Ok(Self::from_headers(&parts.headers)))
    }
}

/// `match_salts.username` prefix of salts this route fetched from Steam.
const API_FETCH_USERNAME_PREFIX: &str = "api-fetch:";

/// Username prefixes that mark salts as answered by Steam: this route's and the salt scraper's.
/// The salt scraper reads them to tell GC answers from uploads, so `POST /v1/matches/salts`
/// rejects them.
pub(super) const RESERVED_USERNAME_PREFIXES: [&str; 2] =
    [API_FETCH_USERNAME_PREFIX, "salt-scraper:"];

#[derive(Debug, Clone, Row, Deserialize)]
pub(crate) struct StoredSaltsRow {
    pub(crate) match_id: u64,
    pub(crate) cluster_id: Option<u32>,
    pub(crate) metadata_salt: Option<u32>,
    pub(crate) replay_salt: Option<u32>,
    pub(crate) verified: bool,
}

pub(crate) struct MatchSaltsReadQuery;

impl BatchQuery for MatchSaltsReadQuery {
    type Key = u64;
    type Value = StoredSaltsRow;

    fn build_query(keys: &[u64]) -> String {
        // Coalescing is done by hand instead of with FINAL, which was ~6x the rows and ~7x the
        // latency for these point lookups. An unmerged verification stamp carries only the
        // sorting key, so each key group is folded to what a merge would produce: the last
        // inserted non-NULL value per column. Insert order is the part's max block number
        // (third field of `_part`; inserts coalesce within their own part). `max()` stands in
        // where the value never conflicts within a group (replay salt) or only its presence
        // matters (the verdict stamps).
        //
        // A written-off candidate (`failed_at` set) is still served, but only when nothing
        // better exists. The downloader gives up on a match after about four days, and its
        // verdict is permanent: a later re-insert of the same salts coalesces onto the stamped
        // row. Valve does publish some metadata later than that, so hiding the candidate
        // would send every request for such a match to Steam, which only returns the same
        // salts again (or 503s when no bot is free) even though the file is there by now.
        format!(
            "SELECT ?fields FROM ( \
                 SELECT match_id, cluster_id, metadata_salt, \
                     max(replay_salt) AS replay_salt, \
                     argMax(created_at, block) AS created_at, \
                     max(verified_at) AS verified_at, \
                     max(failed_at) AS failed_at, \
                     verified_at IS NOT NULL AS verified \
                 FROM ( \
                     SELECT match_id, cluster_id, metadata_salt, replay_salt, \
                         created_at, verified_at, failed_at, \
                         toUInt64(splitByChar('_', _part)[3]) AS block \
                     FROM match_salts \
                     WHERE match_id IN ({}) AND metadata_salt > 0 AND cluster_id > 0 \
                 ) \
                 GROUP BY match_id, cluster_id, metadata_salt \
             ) \
             ORDER BY failed_at IS NULL DESC, verified_at IS NOT NULL DESC, created_at DESC \
             LIMIT 1 BY match_id \
             SETTINGS log_comment = 'salts_read', max_threads = {POINT_LOOKUP_MAX_THREADS}",
            in_clause(keys)
        )
    }

    fn key_of(value: &StoredSaltsRow) -> u64 {
        value.match_id
    }
}

pub(crate) type MatchSaltsReadBatcher = ClickhouseBatcher<MatchSaltsReadQuery>;

/// Salts cost a bot job or a contributor's upload, so they are written before the caller is
/// answered rather than through an insert batcher, whose buffer dies with the process.
pub(super) async fn insert_salts(
    ch_client: &clickhouse::Client,
    salts: &[ClickhouseSalts],
) -> clickhouse::error::Result<()> {
    let mut inserter = ch_client.insert::<ClickhouseSalts>("match_salts").await?;
    for salt in salts {
        inserter.write(salt).await?;
    }
    inserter.end().await
}

#[derive(Debug, Clone, Row, Deserialize)]
pub(crate) struct MatchSaltsExistsRow {
    pub(crate) match_id: u64,
    pub(crate) has_metadata: Option<u8>,
    pub(crate) has_replay: Option<u8>,
}

pub(crate) struct MatchSaltsExistsQuery;

impl BatchQuery for MatchSaltsExistsQuery {
    type Key = u64;
    type Value = MatchSaltsExistsRow;

    fn build_query(keys: &[u64]) -> String {
        // Replay salts are never exercised by the downloader, so they can only be gated on the
        // absence of a recorded failure rather than on proof.
        format!(
            "SELECT match_id, \
                maxIf(metadata_salt, verified_at IS NOT NULL) > 0 AS has_metadata, \
                maxIf(replay_salt, failed_at IS NULL) > 0 AS has_replay \
             FROM match_salts \
             WHERE match_id IN ({}) \
             GROUP BY match_id \
             SETTINGS log_comment = 'salts_exists', max_threads = {POINT_LOOKUP_MAX_THREADS}",
            in_clause(keys)
        )
    }

    fn key_of(value: &MatchSaltsExistsRow) -> u64 {
        value.match_id
    }
}

pub(crate) type MatchSaltsExistsBatcher = ClickhouseBatcher<MatchSaltsExistsQuery>;

#[derive(Debug, Clone, Row, Deserialize)]
pub(crate) struct MatchInfoExistsRow {
    pub(crate) match_id: u64,
}

pub(crate) struct MatchInfoExistsQuery;

impl BatchQuery for MatchInfoExistsQuery {
    type Key = u64;
    type Value = MatchInfoExistsRow;

    fn build_query(keys: &[u64]) -> String {
        format!(
            "SELECT DISTINCT match_id FROM match_player WHERE match_id IN ({}) \
             SETTINGS log_comment = 'salts_match_info_exists', apply_patch_parts = 0, \
                 max_threads = {POINT_LOOKUP_MAX_THREADS}",
            in_clause(keys)
        )
    }

    fn key_of(value: &MatchInfoExistsRow) -> u64 {
        value.match_id
    }
}

pub(crate) type MatchInfoExistsBatcher = ClickhouseBatcher<MatchInfoExistsQuery>;

#[derive(Serialize, ToSchema)]
struct MatchSaltsResponse {
    match_id: u64,
    cluster_id: Option<u32>,
    metadata_salt: Option<u32>,
    replay_salt: Option<u32>,
    metadata_url: Option<String>,
    demo_url: Option<String>,
}

impl From<(u64, CMsgClientToGcGetMatchMetaDataResponse)> for MatchSaltsResponse {
    fn from((match_id, salts): (u64, CMsgClientToGcGetMatchMetaDataResponse)) -> Self {
        Self {
            match_id,
            cluster_id: salts.replay_group_id,
            metadata_salt: salts.metadata_salt,
            replay_salt: salts.replay_salt,
            metadata_url: salts
                .replay_group_id
                .zip(salts.metadata_salt)
                .map(|(cluster_id, salt)| replay_file_url(cluster_id, match_id, salt, "meta")),
            demo_url: salts
                .replay_group_id
                .zip(salts.replay_salt)
                .map(|(cluster_id, salt)| replay_file_url(cluster_id, match_id, salt, "dem")),
        }
    }
}

/// Salts for a match, and whether they are known to be its real ones.
#[derive(Debug, Clone)]
pub(crate) struct MatchSalts {
    pub(crate) salts: CMsgClientToGcGetMatchMetaDataResponse,
    /// Answered by Steam, or verified by the downloader fetching the metadata file with them.
    /// `POST /v1/matches/salts` takes unverified uploads, and a later candidate can replace an
    /// unproven one once the downloader writes it off.
    pub(crate) proven: bool,
}

impl MatchSalts {
    /// Proven salts for both files never change.
    fn is_settled(&self) -> bool {
        self.proven
            && self.salts.replay_group_id.is_some_and(|c| c > 0)
            && self.salts.metadata_salt.is_some_and(|s| s > 0)
            && self.salts.replay_salt.is_some_and(|s| s > 0)
    }
}

impl From<StoredSaltsRow> for MatchSalts {
    fn from(row: StoredSaltsRow) -> Self {
        Self {
            salts: CMsgClientToGcGetMatchMetaDataResponse {
                result: None,
                metadata_salt: row.metadata_salt,
                replay_salt: row.replay_salt,
                replay_group_id: row.cluster_id,
                replay_valid_through: None,
                replay_processing_through: None,
            },
            proven: row.verified,
        }
    }
}

fn not_found(match_id: u64) -> APIError {
    APIError::status_msg(
        StatusCode::NOT_FOUND,
        format!("Match salts for match {match_id} not found"),
    )
}

/// The match's stored salts, else (as `steam` allows) its salts fetched from Steam.
pub(super) async fn fetch_match_salts(
    state: &AppState,
    rate_limit_key: &RateLimitKey,
    match_id: u64,
    is_custom: bool,
    steam: SteamFallback,
) -> Result<MatchSalts, APIError> {
    match steam {
        SteamFallback::Allowed | SteamFallback::Disabled => {
            fetch_match_salts_cached(
                state,
                rate_limit_key,
                match_id,
                is_custom,
                steam == SteamFallback::Disabled,
            )
            .await
        }
        // Not through the cache, which is keyed by match id alone: this refusal must not reach
        // other callers.
        SteamFallback::Blocked => state
            .batchers
            .match_salts_read
            .load(match_id)
            .await
            .map(Into::into)
            .map_err(|e| {
                debug!("No stored salts for a request blocked from Steam: {e:?}");
                APIError::status_msg(
                    StatusCode::FORBIDDEN,
                    format!(
                        "Match salts for match {match_id} are not stored, and requests from this \
                         site may not fetch them from Steam"
                    ),
                )
            }),
    }
}

#[cached(
    max_size = 10_000,
    ttl_secs = 60,
    convert = "{ match_id }",
    key = "u64"
)]
async fn fetch_match_salts_cached(
    state: &AppState,
    rate_limit_key: &RateLimitKey,
    match_id: u64,
    is_custom: bool,
    disable_steam: bool,
) -> Result<MatchSalts, APIError> {
    // Try fetch from Clickhouse via batcher
    if let Ok(salts) = state.batchers.match_salts_read.load(match_id).await {
        debug!("Match salts found in Clickhouse");
        return Ok(salts.into());
    }

    let has_metadata = state
        .batchers
        .match_info_exists
        .load(match_id)
        .await
        .is_ok();

    if disable_steam || !state.feature_flags.is_enabled(&STEAM_SALTS_FALLBACK) {
        // Nobody fetches the match now: queue it so the to-fetch workers pick it up instead.
        if !has_metadata {
            queue_requested_match(state, match_id);
        }
        return Err(APIError::status_msg(
            StatusCode::NOT_FOUND,
            "Match salts not found in Clickhouse and Steam fallback is disabled",
        ));
    }

    if has_metadata {
        warn!("Blocking request for match salts for match {match_id} with metadata");
        return Err(APIError::status_msg(
            StatusCode::BAD_REQUEST,
            format!(
                "Match salts for match {match_id} won't be fetched, as it has metadata already"
            ),
        ));
    }

    // Rate limited: queue the match so the to-fetch workers pick it up instead.
    state
        .rate_limit_client
        .check(rate_limit_key, RATE_LIMIT)
        .await
        .inspect_err(|_| queue_requested_match(state, match_id))?;

    match fetch_steam_salts(state, match_id, is_custom).await {
        Ok(salts) => Ok(salts),
        Err(SteamLookupError::InvalidMatch) => {
            // Steam doesn't know the match: stop handing it out to the to-fetch workers.
            resolve_invalid_match(state, match_id).await;
            Err(not_found(match_id))
        }
        // No bot to spare, Valve throttling our bots, a timeout, or no salts in the answer:
        // queue the match so the to-fetch workers pick it up instead.
        Err(SteamLookupError::Failed(e)) => {
            queue_requested_match(state, match_id);
            Err(e)
        }
    }
}

/// Why a Steam lookup returned no salts.
enum SteamLookupError {
    /// Steam doesn't know the match.
    InvalidMatch,
    /// Anything else: the match may well exist, so the to-fetch workers should try it.
    Failed(APIError),
}

impl<E: Into<APIError>> From<E> for SteamLookupError {
    fn from(e: E) -> Self {
        Self::Failed(e.into())
    }
}

/// The match's salts from Steam, stored once fetched.
async fn fetch_steam_salts(
    state: &AppState,
    match_id: u64,
    is_custom: bool,
) -> Result<MatchSalts, SteamLookupError> {
    let msg = CMsgClientToGcGetMatchMetaData {
        match_id: Some(match_id),
        metadata_salt: None,
        target_account_id: None,
    };
    let result = state
        .steam_client
        .call_steam_proxy_raw(
            EgcCitadelClientMessages::KEMsgClientToGcGetMatchMetaData,
            &msg,
            SteamProxyOptions {
                in_all_groups: Some(&["GetMatchMetaData"]),
                in_any_groups: None,
                cooldown: SALTS_JOB_COOLDOWN,
                // The salt scraper claims a full soft cooldown for prioritized matches, so an
                // on-demand lookup takes none and 503s rather than borrowing a bot that is still
                // cooling down. Custom matches keep half a window, as their salts have no other
                // source. `None` is not the strict choice here: the client substitutes
                // `cooldown / 2`.
                soft_cooldown: Some(if is_custom {
                    Duration::from_secs(SALTS_JOB_COOLDOWN.as_secs() / 2)
                } else {
                    Duration::ZERO
                }),
                request_timeout: Duration::from_secs(2),
                username: None,
            },
        )
        .await?;
    let username = format!("{API_FETCH_USERNAME_PREFIX}{}", result.username);
    let salts: SteamProxyReply<CMsgClientToGcGetMatchMetaDataResponse> = result.try_into()?;
    let salts = salts.msg;
    if salts.result == Some(EResult::KEResultInvalidMatch as i32) {
        return Err(SteamLookupError::InvalidMatch);
    }
    if salts
        .result
        .is_none_or(|r| r != EResult::KEResultSuccess as i32)
    {
        return Err(APIError::status_msg(
            StatusCode::NOT_FOUND,
            format!("Failed to fetch match salts for match {match_id}"),
        )
        .into());
    }
    if salts.replay_group_id.is_some() && salts.metadata_salt.unwrap_or_default() != 0 {
        insert_salts(&state.ch_client, &[(match_id, salts, username).into()]).await?;
        debug!("Match salts fetched from Steam");
        return Ok(MatchSalts {
            salts,
            proven: true,
        });
    }
    Err(not_found(match_id).into())
}

#[derive(Deserialize, IntoParams)]
pub(super) struct SaltsQuery {
    /// If `true`, skip the Steam fallback when the salts are not available in Clickhouse
    /// and return an error instead.
    disable_steam: Option<bool>,
}

#[utoipa::path(
    get,
    path = "/{match_id}/salts",
    params(MatchIdQuery, SaltsQuery),
    responses(
        (status = OK, body = MatchSaltsResponse),
        (status = BAD_REQUEST, description = "Provided parameters are invalid."),
        (status = TOO_MANY_REQUESTS, description = "Rate limit exceeded"),
        (status = INTERNAL_SERVER_ERROR, description = "Fetching match salts failed")
    ),
    tags = ["Matches"],
    summary = "Salts",
    description = describe(
        "
This endpoints returns salts that can be used to fetch metadata and demofile for a match.

**Note:** We currently fetch many matches without salts, so for these matches we do not have salts stored.

    ",
        [
            ("From DB", DOCUMENTED_DEFAULT),
            ("From Steam", RATE_LIMIT.quotas),
        ],
    )
)]
pub(super) async fn salts(
    Path(MatchIdQuery { match_id }): Path<MatchIdQuery>,
    Query(SaltsQuery { disable_steam }): Query<SaltsQuery>,
    rate_limit_key: RateLimitKey,
    steam: SteamFallback,
    State(state): State<AppState>,
) -> APIResult<impl IntoResponse> {
    fetch_match_salts(
        &state,
        &rate_limit_key,
        match_id,
        false,
        steam.or_disabled(disable_steam.unwrap_or_default()),
    )
    .await
    .map(|salts| {
        // Unsettled salts keep the global default max-age.
        (
            salts
                .is_settled()
                .then_some([(header::CACHE_CONTROL, SETTLED_CACHE_CONTROL)]),
            Json(MatchSaltsResponse::from((match_id, salts.salts))),
        )
    })
}

/// Most match ids one stored-salts check takes.
const MAX_STORED_CHECK_IDS: usize = 1000;

#[derive(Deserialize)]
pub(super) struct StoredSaltsQuery {
    /// Comma separated match ids, at most [`MAX_STORED_CHECK_IDS`].
    #[serde(deserialize_with = "crate::utils::parse::comma_separated_deserialize")]
    match_ids: Vec<u64>,
}

/// Of the given match ids, the ones whose salts are stored, in request order: the batch form
/// of `/v1/matches/{match_id}/salts?disable_steam=true`. Never asks Steam and doesn't queue the
/// missing matches for fetching, so tools that fetch salts from Steam themselves (Mod Manager's
/// match sync) can skip matches already stored. Not in the `OpenAPI` docs.
pub(super) async fn stored_salts(
    Query(StoredSaltsQuery { match_ids }): Query<StoredSaltsQuery>,
    State(state): State<AppState>,
) -> APIResult<Json<Vec<u64>>> {
    if match_ids.len() > MAX_STORED_CHECK_IDS {
        return Err(APIError::status_msg(
            StatusCode::BAD_REQUEST,
            format!(
                "Too many match ids (max {MAX_STORED_CHECK_IDS}, got {})",
                match_ids.len()
            ),
        ));
    }
    let match_ids: Vec<u64> = match_ids.into_iter().unique().collect();
    if match_ids.is_empty() {
        return Ok(Json(match_ids));
    }
    let stored: HashSet<u64> = state
        .batchers
        .match_salts_read
        .load_many(&match_ids)
        .await?
        .into_iter()
        .map(|row| row.match_id)
        .collect();
    Ok(Json(
        match_ids
            .into_iter()
            .filter(|id| stored.contains(id))
            .collect(),
    ))
}

#[cfg(test)]
mod tests {
    use axum::http::HeaderValue;
    use rstest::rstest;

    use super::*;

    #[rstest]
    #[case(Some("https://locktv.org"), None, SteamFallback::Blocked)]
    #[case(
        None,
        Some("https://locktv.org/match/17431585"),
        SteamFallback::Blocked
    )]
    #[case(Some("https://www.locktv.org"), None, SteamFallback::Blocked)]
    #[case(
        Some("https://deadlock-api.com"),
        Some("https://locktv.org/"),
        SteamFallback::Blocked
    )]
    #[case(Some("https://notlocktv.org"), None, SteamFallback::Allowed)]
    #[case(Some("https://locktv.org.example.com"), None, SteamFallback::Allowed)]
    #[case(Some("https://deadlock-api.com"), None, SteamFallback::Allowed)]
    #[case(Some("null"), Some("not a url"), SteamFallback::Allowed)]
    #[case(None, None, SteamFallback::Allowed)]
    fn test_steam_fallback_from_headers(
        #[case] origin: Option<&'static str>,
        #[case] referer: Option<&'static str>,
        #[case] expected: SteamFallback,
    ) {
        let mut headers = HeaderMap::new();
        if let Some(origin) = origin {
            headers.insert(header::ORIGIN, HeaderValue::from_static(origin));
        }
        if let Some(referer) = referer {
            headers.insert(header::REFERER, HeaderValue::from_static(referer));
        }
        assert_eq!(SteamFallback::from_headers(&headers), expected);
    }

    #[rstest]
    #[case(SteamFallback::Allowed, false, SteamFallback::Allowed)]
    #[case(SteamFallback::Allowed, true, SteamFallback::Disabled)]
    #[case(SteamFallback::Blocked, false, SteamFallback::Blocked)]
    #[case(SteamFallback::Blocked, true, SteamFallback::Blocked)]
    fn test_or_disabled(
        #[case] steam: SteamFallback,
        #[case] disable_steam: bool,
        #[case] expected: SteamFallback,
    ) {
        assert_eq!(steam.or_disabled(disable_steam), expected);
    }
}
