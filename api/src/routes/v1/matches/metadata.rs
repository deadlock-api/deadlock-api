use core::time::Duration;
use std::collections::HashSet;
use std::sync::LazyLock;

use async_compression::tokio::bufread::{BzDecoder, BzEncoder, ZstdDecoder, ZstdEncoder};
use axum::extract::{Path, State};
use axum::http::StatusCode;
use axum::response::IntoResponse;
use axum::{Extension, Json};
use axum_extra::extract::Query;
use bytes::Bytes;
use clickhouse::Row;
use clickhouse_utils::{BatchQueryMulti, ClickhouseBatcherMulti, in_clause};
use futures::future::join;
use metrics::counter;
use moka::future::Cache;
use object_store::aws::AmazonS3;
use object_store::local::LocalFileSystem;
use object_store::path::Path as S3Path;
use object_store::{ObjectStore, ObjectStoreExt as _};
use prost::Message as _;
use serde::Deserialize;
use tokio::io::AsyncReadExt as _;
use tracing::{debug, error, warn};
use utoipa::IntoParams;
use valveprotos::deadlock::{
    CMsgMatchMetaData, CMsgMatchMetaDataContents, CMsgMatchMetaDataContentsPatched,
};

use crate::Precompressed;
use crate::context::AppState;
use crate::error::{APIError, APIResult};
use crate::routes::v1::matches::salts::{self, SteamFallback, fetch_match_salts};
use crate::services::feature_flags::METADATA_PACKS_READ;
use crate::services::protected_accounts::protected_accounts;
use crate::services::rate_limiter::extractor::RateLimitKey;
use crate::services::rate_limiter::{DOCUMENTED_DEFAULT, Quota, RateLimit, Scope, describe};
use crate::utils::protobuf_mask::zero_ids;
use crate::utils::sql::POINT_LOOKUP_MAX_THREADS;
use crate::utils::types::MatchIdQuery;
use crate::utils::valve_replay::is_zstd;

const S3_RATE_LIMIT: RateLimit = RateLimit::new(
    "match_metadata_s3",
    &[
        Quota::new(Scope::Ip, 100, Duration::from_secs(10)),
        Quota::new(Scope::Key, 100, Duration::from_secs(1)),
        Quota::new(Scope::Global, 700, Duration::from_secs(1)), // This is a limitation by Hetzner Object Store
    ],
);

#[derive(Debug, Clone, Row, Deserialize)]
pub(crate) struct DemoPlayerRow {
    match_id: u64,
    account_id: u32,
    hero_build_id: Option<u64>,
    pregame_hero_id: Option<u32>,
    banned_hero_ids: Vec<u8>,
}

pub(crate) struct DemoPlayerQuery;

impl BatchQueryMulti for DemoPlayerQuery {
    type Key = u64;
    type Value = DemoPlayerRow;

    fn build_query(keys: &[u64]) -> String {
        // use_statistics = 0: since 26.8 loading per-part statistics at plan time costs
        // more than it saves on this query (benchmarked 18ms -> 15ms without).
        format!(
            "SELECT match_id, account_id, hero_build_id, pregame_hero_id, banned_hero_ids \
             FROM match_player WHERE match_id IN ({}) AND demo_processed = 1 \
             SETTINGS log_comment = 'metadata_demo_player', use_statistics = 0, \
             max_threads = {POINT_LOOKUP_MAX_THREADS}",
            in_clause(keys)
        )
    }

    fn key_of(value: &DemoPlayerRow) -> u64 {
        value.match_id
    }
}

pub(crate) type DemoPlayerBatcher = ClickhouseBatcherMulti<DemoPlayerQuery>;

/// Wrapper around `CMsgMatchMetaDataContents` that adds hero build IDs, pre-game hero IDs and
/// banned hero IDs from demo analysis.
#[derive(serde::Serialize)]
struct MatchMetadataResponse {
    #[serde(flatten)]
    metadata: CMsgMatchMetaDataContents,
    /// Map of `account_id` to `hero_build_id`.
    /// The `hero_build_id` is the first build the player had selected when the game started.
    /// It does not reflect any build changes made during the match.
    hero_build_ids: std::collections::HashMap<u32, u64>,
    /// Map of `account_id` to the hero the player had locked before the pre-game swap window.
    /// Only present for players where this is known; a player swapped heroes when it differs
    /// from their `hero_id`.
    pregame_hero_ids: std::collections::HashMap<u32, u32>,
    /// List of hero IDs that were banned in this match.
    banned_hero_ids: Vec<u8>,
}

/// Sets the `account_id` of every protected player to 0. Their stats stay, so the teams and the
/// match totals are complete.
fn anonymize_protected_players(metadata: &mut CMsgMatchMetaDataContents, protected: &HashSet<u32>) {
    let players = metadata
        .match_info
        .iter_mut()
        .flat_map(|info| &mut info.players);
    for player in players {
        if player.account_id.is_some_and(|id| protected.contains(&id)) {
            player.account_id = Some(0);
        }
    }
}

/// Prefix of the loose metadata files in the main bucket that are not packed yet.
const STAGING_PREFIX: &str = "processed/metadata/";

/// The longest the work-queue lookup may take before the loose objects get their GETs anyway.
const STAGED_LOOKUP_TIMEOUT: Duration = Duration::from_millis(500);

/// Negative cache of match IDs whose metadata fetch from Valve's replay CDN recently failed.
/// Lets retry storms short-circuit instead of repeatedly re-hitting S3 and the (often
/// unavailable) CDN for the same match.
static METADATA_FETCH_FAILURES: LazyLock<NegativeCache> =
    LazyLock::new(|| negative_cache(Duration::from_mins(1)));

type NegativeCache = Cache<u64, ()>;

/// A negative cache of match IDs. Concurrent lookups don't contend on a lock, and expired
/// entries are evicted instead of piling up until their key is looked up again.
fn negative_cache(ttl: Duration) -> NegativeCache {
    Cache::builder()
        .time_to_live(ttl)
        .max_capacity(1_000_000)
        .build()
}

fn is_cached(cache: &NegativeCache, match_id: u64) -> bool {
    cache.contains_key(&match_id)
}

async fn remember(cache: &NegativeCache, match_id: u64) {
    cache.insert(match_id, ()).await;
}

fn metadata_not_found() -> APIError {
    APIError::status_msg(StatusCode::NOT_FOUND, "Match metadata not found.")
}

/// Whether `match_id` may have a loose file in staging, so its two GETs are worth sending.
///
/// The work queue lists every loose file once the packer's inventory saw it (every 10 minutes).
/// Files younger than that were written to the file cache by the downloader or hltv-scraper in
/// the same step, and the file cache was checked before. Without an answer from the queue (no
/// packs configured, or a failed or slow lookup) this says `true`.
async fn may_be_staged(state: &AppState, match_id: u64) -> bool {
    let Some(packs) = state.metadata_packs.as_ref() else {
        return true;
    };
    let keys = [
        format!("{STAGING_PREFIX}{match_id}.meta.bz2"),
        format!("{STAGING_PREFIX}{match_id}.meta_hltv.bz2"),
    ];
    let lookup = packs.index().staged(state.config.s3_bucket(), &keys);
    let (staged, result) = match tokio::time::timeout(STAGED_LOOKUP_TIMEOUT, lookup).await {
        Ok(Ok(true)) => (true, "staged"),
        Ok(Ok(false)) => (false, "absent"),
        Ok(Err(e)) => {
            warn!(match_id, "Looking up staged metadata failed: {e}");
            (true, "error")
        }
        Err(_) => (true, "timeout"),
    };
    counter!("metadata.staged_lookup", "result" => result).increment(1);
    staged
}

#[derive(Deserialize, IntoParams)]
pub(super) struct MetadataQuery {
    /// If `true`, skip the Steam fallback when the metadata is not available in S3
    /// and return an error instead.
    disable_steam: Option<bool>,
}

async fn fetch_from_s3<T: Into<S3Path>>(
    s3: &impl ObjectStore,
    key: T,
) -> object_store::Result<Bytes> {
    s3.get(&key.into()).await?.bytes().await
}

/// Fetches the salt-based `{prefix}{match_id}.meta.bz2`, else its `.meta_hltv.bz2` counterpart (both
/// are requested concurrently), counting the hit under `store`. `None` when neither exists.
async fn fetch_salt_or_hltv<T, F: Future<Output = object_store::Result<T>>>(
    match_id: u64,
    prefix: &str,
    store: &'static str,
    fetch: impl Fn(String) -> F,
) -> Option<T> {
    let (source, data) = match join(
        fetch(format!("{prefix}{match_id}.meta.bz2")),
        fetch(format!("{prefix}{match_id}.meta_hltv.bz2")),
    )
    .await
    {
        (Ok(data), _) => ("salt", data),
        (_, Ok(data)) => ("hltv", data),
        (Err(salt_err), Err(hltv_err)) => {
            debug!(
                match_id,
                store,
                salt_err = %salt_err,
                hltv_err = %hltv_err,
                "Match metadata not found"
            );
            return None;
        }
    };
    debug!(match_id, store, source, "Match metadata found");
    counter!("metadata.fetch", "s3" => store, "source" => source).increment(1);
    Some(data)
}

async fn fetch_match_metadata_raw(
    state: &AppState,
    rate_limit_key: &RateLimitKey,
    s3: &AmazonS3,
    file_cache: Option<&LocalFileSystem>,
    match_id: u64,
    steam: SteamFallback,
) -> APIResult<Bytes> {
    if is_cached(&METADATA_FETCH_FAILURES, match_id) {
        return Err(APIError::status_msg(
            StatusCode::SERVICE_UNAVAILABLE,
            "Match metadata recently failed to fetch from upstream. Retry later.",
        ));
    }

    // Try to fetch from the cache first, for any match id: old matches are downloaded too, and
    // `may_be_staged` relies on every fresh file being found here. The `s3-cache` metric label
    // predates the file cache and is kept so dashboards keep their history.
    if let Some(file_cache) = file_cache
        && let Some(data) = fetch_salt_or_hltv(match_id, "", "s3-cache", |key| {
            fetch_from_s3(file_cache, key)
        })
        .await
    {
        return Ok(data);
    }

    state
        .rate_limit_client
        .check(rate_limit_key, S3_RATE_LIMIT)
        .await?;

    // If not in cache, fetch from the packs, then the loose objects in S3. With the packs first,
    // the loose objects are only asked for when the work queue lists one (most misses here are
    // matches nobody stored, which would cost two GETs each).
    let packs_first = state.feature_flags.is_enabled(&METADATA_PACKS_READ);
    if packs_first && let Some(data) = fetch_from_packs(state, match_id).await {
        return Ok(data);
    }
    if (!packs_first || may_be_staged(state, match_id).await)
        && let Some(data) = fetch_salt_or_hltv(match_id, STAGING_PREFIX, "hetzner", |key| {
            fetch_from_s3(s3, key)
        })
        .await
    {
        return Ok(data);
    }
    if !packs_first && let Some(data) = fetch_from_packs(state, match_id).await {
        return Ok(data);
    }

    // If not in S3, fetch from Steam
    let salts = fetch_match_salts(state, rate_limit_key, match_id, steam)
        .await?
        .salts;
    match state
        .steam_client
        .fetch_metadata_file(match_id, salts)
        .await
    {
        Ok(metadata) => Ok(metadata.into()),
        Err(e) if e.status() == Some(StatusCode::NOT_FOUND) => Err(metadata_not_found()),
        Err(e) => {
            remember(&METADATA_FETCH_FAILURES, match_id).await;
            Err(e.into())
        }
    }
}

/// The packed salt file of `match_id`, else its hltv file. Errors (index or bucket) are logged and
/// read as a miss, so the loose objects and Steam still get their turn.
async fn fetch_from_packs(state: &AppState, match_id: u64) -> Option<Bytes> {
    let packs = state.metadata_packs.as_ref()?;
    match packs.get(match_id, metadata_packs::Kind::SERVED).await {
        Ok(Some((data, kind))) => {
            counter!("metadata.fetch", "s3" => "packs", "source" => kind.label()).increment(1);
            Some(data)
        }
        Ok(None) => None,
        Err(e) => {
            warn!(
                match_id,
                "Reading match metadata from the packs failed: {e}"
            );
            None
        }
    }
}

/// Decompress a `.meta.bz2` payload, sniffing the container from its magic bytes.
///
/// Valve kept the `.meta.bz2` name but switched the actual compression to zstd for newer
/// matches, so the file extension is not a reliable signal.
async fn decompress_metadata(raw_data: &[u8]) -> APIResult<Vec<u8>> {
    let mut buf = Vec::with_capacity(raw_data.len());
    if is_zstd(raw_data) {
        ZstdDecoder::new(raw_data).read_to_end(&mut buf).await?;
    } else {
        BzDecoder::new(raw_data).read_to_end(&mut buf).await?;
    }
    Ok(buf)
}

/// Where a metadata file holds the players' account ids: `match_details`, `match_info`, `players`,
/// `account_id`.
const ACCOUNT_ID_PATH: &[u64] = &[2, 2, 4, 1];
/// The same in a file that holds the contents without the `CMsgMatchMetaData` around them.
const BARE_ACCOUNT_ID_PATH: &[u64] = &[2, 4, 1];

/// The metadata file with 0 in place of the protected players' account ids, in the compression it
/// came in. A file without protected players is passed on as it is.
async fn anonymize_metadata_file(raw_data: Bytes, protected: &HashSet<u32>) -> APIResult<Bytes> {
    let mut buf = decompress_metadata(&raw_data).await?;
    let wrapped = zero_ids(&mut buf, ACCOUNT_ID_PATH, protected);
    let bare = zero_ids(&mut buf, BARE_ACCOUNT_ID_PATH, protected);
    // Passing on a file that could not be read to its end could give a protected player away.
    let is_bare = || {
        CMsgMatchMetaDataContentsPatched::decode(buf.as_slice())
            .is_ok_and(|contents| contents.match_info.is_some_and(|i| !i.players.is_empty()))
    };
    if wrapped.is_none() && (bare.is_none() || !is_bare()) {
        return Err(APIError::internal("Failed to parse match metadata"));
    }
    let masked = wrapped.unwrap_or(0).saturating_add(bare.unwrap_or(0));
    if masked == 0 {
        return Ok(raw_data);
    }
    let mut out = Vec::with_capacity(raw_data.len());
    if is_zstd(&raw_data) {
        ZstdEncoder::new(buf.as_slice())
            .read_to_end(&mut out)
            .await?;
    } else {
        BzEncoder::new(buf.as_slice()).read_to_end(&mut out).await?;
    }
    Ok(out.into())
}

async fn parse_match_metadata_raw(raw_data: &[u8]) -> APIResult<CMsgMatchMetaDataContents> {
    let buf = decompress_metadata(raw_data).await?;
    let match_data = CMsgMatchMetaData::decode(buf.as_slice())?
        .match_details
        .ok_or_else(|| APIError::internal("Failed to parse match metadata: No data"))?;
    if let Ok(data) = CMsgMatchMetaDataContents::decode(match_data.as_slice()) {
        return Ok(data);
    }

    let patched = CMsgMatchMetaDataContentsPatched::decode(match_data.as_slice())
        .or_else(|_| CMsgMatchMetaDataContentsPatched::decode(buf.as_slice()))
        .inspect_err(|e| debug!("Failed to decode patched metadata: {e}"))?;
    CMsgMatchMetaDataContents::decode(patched.encode_to_vec().as_slice())
        .inspect_err(|e| error!("Failed to decode metadata after patch: {e}"))
        .map_err(Into::into)
}

#[utoipa::path(
    get,
    path = "/{match_id}/metadata/raw",
    params(MatchIdQuery, MetadataQuery),
    responses(
        (status = OK, body = [u8]),
        (status = BAD_REQUEST, description = "Provided parameters are invalid."),
        (status = TOO_MANY_REQUESTS, description = "Rate limit exceeded"),
        (status = NOT_FOUND, description = "Match metadata not found"),
        (status = INTERNAL_SERVER_ERROR, description = "Fetching match metadata failed")
    ),
    tags = ["Matches"],
    summary = "Metadata as Protobuf",
    description = describe(
        "
This endpoints returns the raw .meta.bz2 file for the given `match_id`.

Players who opted out of tracking have an `account_id` of 0. A match can have several of them: tell them apart by `player_slot`.

You have to decompress it and decode the protobuf message. Despite the name, newer files are
zstd-compressed: tell them apart by their magic bytes (`BZh` for bzip2, `28 b5 2f fd` for zstd).

Protobuf definitions can be found here: [https://github.com/SteamDatabase/Protobufs](https://github.com/SteamDatabase/Protobufs)

Relevant Protobuf Messages:
- CMsgMatchMetaData
- CMsgMatchMetaDataContents

    ",
        [
            ("From cache", DOCUMENTED_DEFAULT),
            ("From S3", S3_RATE_LIMIT.quotas),
            ("From Steam", salts::RATE_LIMIT.quotas),
        ],
    )
)]
pub(super) async fn metadata_raw(
    Path(MatchIdQuery { match_id }): Path<MatchIdQuery>,
    Query(MetadataQuery { disable_steam }): Query<MetadataQuery>,
    rate_limit_key: RateLimitKey,
    steam: SteamFallback,
    State(state): State<AppState>,
) -> APIResult<impl IntoResponse> {
    let raw_data = fetch_match_metadata_raw(
        &state,
        &rate_limit_key,
        &state.s3_client,
        state.file_cache.as_ref(),
        match_id,
        steam.or_disabled(disable_steam.unwrap_or_default()),
    )
    .await?;
    let protected = protected_accounts(&state.pg_client).await?;
    let file = anonymize_metadata_file(raw_data, &protected).await?;
    Ok((Extension(Precompressed), file))
}

#[utoipa::path(
    get,
    path = "/{match_id}/metadata",
    params(MatchIdQuery, MetadataQuery),
    responses(
        (status = OK, body = Object, description = "Match metadata, see protobuf type: CMsgMatchMetaDataContents"),
        (status = BAD_REQUEST, description = "Provided parameters are invalid."),
        (status = TOO_MANY_REQUESTS, description = "Rate limit exceeded"),
        (status = NOT_FOUND, description = "Match metadata not found"),
        (status = INTERNAL_SERVER_ERROR, description = "Fetching or parsing match metadata failed")
    ),
    tags = ["Matches"],
    summary = "Metadata",
    description = describe(
        "
This endpoint returns the match metadata for the given `match_id` parsed into JSON.

The response adds three top-level fields from demo analysis (empty when not available):

`hero_build_ids` maps `account_id` to the player's `hero_build_id`.

> **Note:** The `hero_build_id` represents the first build the player had selected when the game started. It does not reflect any build changes made during the match.

`pregame_hero_ids` maps `account_id` to the hero the player had locked before the pre-game swap window (if available from demo analysis). A player swapped heroes when it differs from their `hero_id`.

`banned_hero_ids` lists the hero IDs that were banned in the match.

Players who opted out of tracking have an `account_id` of 0 and are left out of `hero_build_ids` and `pregame_hero_ids`. A match can have several of them: tell them apart by `player_slot`.

### Reading the data

- `damage_matrix`: each entry of `damage_dealers[].damage_sources[]` has a `source_details_index` into `source_details`, which gives its `stat_type` and `source_name`. Damage (`stat_type` 0) is recorded twice, once under a group name (`Bullet`, `Ability`, `Melee`, `Misc`, `UnknownAbility`) and once under the specific source (the class name of an ability, weapon or item). Use one of the two, and leave out the other stat types, such as healing and crowd control. Slot 0 is not a player: it stands for every unit that is not a hero, as dealer and as target (troopers, neutrals, guardians, walkers, base guardians, the patron, shrines, the mid boss, heroes' summons and props). A player's damage to slot 0 is about their `creep_damage` + `neutral_damage` + `boss_damage` (the mid boss counts as neutral) plus what they dealt to summons and other units. Counting only entries whose `dealer_player_slot` and `target_player_slot` are both players, the `damage` values of a dealer's entries at a sample time add up to that player's `players[].stats[].player_damage` at the same `time_stamp_s`, and the values a target receives add up to its `player_damage_taken`.
- `damage_matrix` crowd control (`stat_type` 6) is in milliseconds of the effect its `source_name` names (`Citadel_Graph_CrowdControl_Stun`, `_Slow`, `_Root`, `_Tether`, `_Sleep`, `_Silence`). Lethal damage (`stat_type` 4) is the damage a target took before each moment its health reached 0, Rejuvenator revives included. It reaches back further than `players[].death_details[].time_to_kill_s` (the exact window is not documented; about 40 s reproduces it within 5% for most players), so it can exceed the target's `max_health` at the time of death.
- Each `damage` array in `damage_matrix` is cumulative and right-aligned: its last element belongs to the last time in `damage_matrix.sample_time_s`. With `N` the length of `sample_time_s`, element `j` (counting from 0) of an array of length `len` belongs to `sample_time_s[N - len + j]`.
- `match_paths`: each path belongs to the player with the same `player_slot`. A sample's world position is `x_min + x_pos / x_resolution × (x_max − x_min)`, and the same for y; 39.37 world units make a meter. At samples where `health` is 0, `x_pos` and `y_pos` are 0. Samples carry no timestamps and are nominally `interval_s` apart, but sample `i` is not always second `i` of the match, because a path can start late, stop early or run at a different pace. Each of the player's deaths (`players[].death_details[].game_time_s`) lines up with a drop of `health` from above 0 to 0, usually one sample after it. Some drops have no death and some deaths have no drop, so match deaths to drops by the shift (in samples) that lines up the most of them rather than in order. The drops without a death that were checked are Rejuvenator revives: while a team holds the Rejuvenator it claimed (`mid_boss[].team_claimed`), a player of that team whose health reaches 0 comes back at full health a few seconds later instead of dying. The buff lasts `rejuv_params.rejuvinator_buff_duration` seconds of `/v1/assets/generic-data`. A path stops when its player disconnects. `players[].abandon_match_time_s` is set when the reconnect window of about 300 s runs out, so a leaver's path usually ends about 300 s before it, or at it when they left on purpose. A player flagged for standing idle (about 180 s) keeps a path to the end of the match if they come back.
- `objectives`: a `destroyed_time_s` of 0 means the objective was not destroyed. The lane number in a `team_objective_id` name (`Tier1Lane3`, `Tier2Lane3`) is the `n` in the keys `team<T>_tier1_<n>` and `team<T>_tier2_<n>` of `objective_positions` in `/v1/assets/map`, where `T` is the objective's `team` (0 or 1).
- `players[].items`: an ability's entries (an `item_id` whose `type` is `ability` in `/v1/assets/items`) record one step each: `upgrade_info >> 16` is 1 when the ability is unlocked, then 3, 7 and 15 for its first, second and third upgrade.

Protobuf definitions can be found here: [https://github.com/SteamDatabase/Protobufs](https://github.com/SteamDatabase/Protobufs)

Relevant Protobuf Messages:
- CMsgMatchMetaData
- CMsgMatchMetaDataContents

    ",
        [
            ("From cache", DOCUMENTED_DEFAULT),
            ("From S3", S3_RATE_LIMIT.quotas),
            ("From Steam", salts::RATE_LIMIT.quotas),
        ],
    )
)]
pub(super) async fn metadata(
    Path(MatchIdQuery { match_id }): Path<MatchIdQuery>,
    Query(MetadataQuery { disable_steam }): Query<MetadataQuery>,
    rate_limit_key: RateLimitKey,
    steam: SteamFallback,
    State(state): State<AppState>,
) -> APIResult<impl IntoResponse> {
    let raw_data = fetch_match_metadata_raw(
        &state,
        &rate_limit_key,
        &state.s3_client,
        state.file_cache.as_ref(),
        match_id,
        steam.or_disabled(disable_steam.unwrap_or_default()),
    )
    .await?;
    let (metadata, demo_rows, protected) = tokio::join!(
        parse_match_metadata_raw(&raw_data),
        async {
            state
                .batchers
                .demo_player
                .load(match_id)
                .await
                .unwrap_or_default()
        },
        protected_accounts(&state.pg_client)
    );
    let mut metadata = metadata?;
    let protected = protected?;
    anonymize_protected_players(&mut metadata, &protected);

    let pregame_hero_ids = demo_rows
        .iter()
        .filter(|r| !protected.contains(&r.account_id))
        .filter_map(|r| r.pregame_hero_id.map(|h| (r.account_id, h)))
        .collect();
    let hero_build_ids = demo_rows
        .iter()
        .filter(|r| !protected.contains(&r.account_id))
        .filter_map(|r| r.hero_build_id.map(|b| (r.account_id, b)))
        .collect();
    let banned_hero_ids = demo_rows
        .into_iter()
        .next()
        .map_or_default(|r| r.banned_hero_ids);

    Ok(Json(MatchMetadataResponse {
        metadata,
        hero_build_ids,
        pregame_hero_ids,
        banned_hero_ids,
    }))
}

#[cfg(test)]
mod tests {
    use valveprotos::deadlock::c_msg_match_meta_data_contents::{MatchInfo, Players};

    use super::*;

    #[test]
    fn protected_players_keep_their_stats_without_their_account_id() {
        let player = |account_id, kills| Players {
            account_id: Some(account_id),
            kills: Some(kills),
            ..Players::default()
        };
        let mut metadata = CMsgMatchMetaDataContents {
            match_info: Some(MatchInfo {
                players: vec![player(7, 3), player(8, 5)],
                ..MatchInfo::default()
            }),
        };
        anonymize_protected_players(&mut metadata, &HashSet::from([7]));
        let players = metadata.match_info.unwrap().players;
        assert_eq!(players, [player(0, 3), player(8, 5)]);
    }

    #[tokio::test]
    async fn metadata_files_lose_protected_ids_and_keep_their_compression() {
        let contents = CMsgMatchMetaDataContents {
            match_info: Some(MatchInfo {
                players: [415_263_606, 8]
                    .map(|id| Players {
                        account_id: Some(id),
                        kills: Some(3),
                        ..Players::default()
                    })
                    .to_vec(),
                ..MatchInfo::default()
            }),
        };
        let message = CMsgMatchMetaData {
            match_details: Some(contents.encode_to_vec()),
            ..CMsgMatchMetaData::default()
        }
        .encode_to_vec();
        let (mut zstd, mut bz) = (Vec::new(), Vec::new());
        ZstdEncoder::new(message.as_slice())
            .read_to_end(&mut zstd)
            .await
            .unwrap();
        BzEncoder::new(message.as_slice())
            .read_to_end(&mut bz)
            .await
            .unwrap();
        for file in [Bytes::from(zstd), Bytes::from(bz)] {
            let untouched = anonymize_metadata_file(file.clone(), &HashSet::from([9]))
                .await
                .unwrap();
            assert_eq!(untouched, file);
            let masked = anonymize_metadata_file(file.clone(), &HashSet::from([415_263_606]))
                .await
                .unwrap();
            assert_eq!(is_zstd(&masked), is_zstd(&file));
            let players = parse_match_metadata_raw(&masked)
                .await
                .unwrap()
                .match_info
                .unwrap()
                .players;
            let ids: Vec<_> = players.iter().map(|p| (p.account_id, p.kills)).collect();
            assert_eq!(ids, [(Some(0), Some(3)), (Some(8), Some(3))]);
        }
        // The outer message is whole, but its contents are cut off.
        let mut cut_off = contents.encode_to_vec();
        cut_off.truncate(cut_off.len() - 3);
        let message = CMsgMatchMetaData {
            match_details: Some(cut_off),
            ..CMsgMatchMetaData::default()
        }
        .encode_to_vec();
        let mut file = Vec::new();
        ZstdEncoder::new(message.as_slice())
            .read_to_end(&mut file)
            .await
            .unwrap();
        anonymize_metadata_file(file.into(), &HashSet::from([415_263_606]))
            .await
            .unwrap_err();
    }
}
