use core::time::Duration;
use std::io;
use std::sync::Arc;

use game_assets::client::AssetsClient;
use game_assets::versions::store::VersionStore;
use object_store::aws::{AmazonS3, AmazonS3Builder};
use object_store::local::LocalFileSystem;
use object_store::{BackoffConfig, RetryConfig};
use sqlx::postgres::{PgConnectOptions, PgPoolOptions};
use sqlx::{Pool, Postgres};
use thiserror::Error;
use tracing::{debug, error, warn};

use crate::context::batchers::{Batchers, insert_batcher};
use crate::context::config::Config;
use crate::services::api_watcher::ApiWatcher;
use crate::services::ch_admission;
use crate::services::ch_cache;
use crate::services::data_dump::DataDump;
use crate::services::data_dump::catalog::FooterSource;
use crate::services::data_dump::manifest::LakeFormat;
use crate::services::data_lake::{CatalogError, SnapshotCatalog};
use crate::services::feature_flags::FeatureFlags;
use crate::services::live_requests::LiveRequests;
use crate::services::rate_limiter::RateLimitClient;
use crate::services::request_logger::RequestLogger;
use crate::services::retry_after_blocks::RetryAfterBlocks;
use crate::services::steam::client::SteamClient;
use crate::services::steam_search_index::SteamSearchIndex;
use crate::services::tracker_access::TrackerAccess;

#[derive(Debug, Error)]
pub enum AppStateError {
    #[error("Redis error: {0}")]
    Redis(#[from] redis::RedisError),
    #[error("Object store error: {0}")]
    ObjectStore(#[from] object_store::Error),
    #[error("Clickhouse error: {0}")]
    Clickhouse(#[from] clickhouse::error::Error),
    #[error("PostgreSQL error: {0}")]
    PostgreSQL(#[from] sqlx::Error),
    #[error("Parsing error: {0}")]
    ParsingConfig(#[from] serde_env::Error),
    #[error("Parsing Json error: {0}")]
    ParsingJson(#[from] serde_json::Error),
    #[error("IO error: {0}")]
    Io(#[from] io::Error),
    #[error("HTTP client error: {0}")]
    Http(#[from] reqwest::Error),
    #[error("MCP catalog error: {0}")]
    McpCatalog(#[from] CatalogError),
}

/// Shared application state. Cheap to clone: every `State<AppState>` extraction clones it, so
/// the actual state lives behind a single `Arc`.
#[derive(Clone)]
pub(crate) struct AppState(Arc<AppStateInner>);

impl core::ops::Deref for AppState {
    type Target = AppStateInner;

    fn deref(&self) -> &Self::Target {
        &self.0
    }
}

pub(crate) struct AppStateInner {
    pub(crate) config: Config,
    /// Shared outbound HTTP client with connect and total timeouts. Requests that need a
    /// different deadline override it per request with `RequestBuilder::timeout`.
    pub(crate) http_client: reqwest::Client,
    pub(crate) s3_client: AmazonS3,
    /// Match metadata files packed into the archive bucket, read before the loose objects.
    pub(crate) metadata_packs: Option<metadata_packs::PackReader>,
    pub(crate) file_cache: Option<LocalFileSystem>,
    pub(crate) r2_client: AmazonS3,
    pub(crate) redis_client: redis::aio::ConnectionManager,
    pub(crate) ch_client: clickhouse::Client,
    pub(crate) ch_client_ro: clickhouse::Client,
    pub(crate) pg_client: Pool<Postgres>,
    pub(crate) feature_flags: FeatureFlags,
    pub(crate) steam_client: SteamClient,
    pub(crate) assets_client: AssetsClient,
    pub(crate) rate_limit_client: RateLimitClient,
    pub(crate) retry_after_blocks: RetryAfterBlocks,
    /// Finds and bans swarms of addresses without an API key (`services::api_watcher`).
    pub(crate) api_watcher: ApiWatcher,
    pub(crate) request_logger: Arc<RequestLogger>,
    /// Sampled feed of served requests for the website's live map.
    pub(crate) live_requests: Arc<LiveRequests>,
    pub(crate) batchers: Batchers,
    pub(crate) steam_search_index: SteamSearchIndex,
    pub(crate) version_store: VersionStore,
    pub(crate) demo_query_queue: crate::routes::v1::matches::demo::DemoQueryQueue,
    pub(crate) data_lake: Arc<SnapshotCatalog>,
    pub(crate) tracker_access: Arc<TrackerAccess>,
}

impl AppState {
    #[expect(clippy::too_many_lines, reason = "wires up every service in one place")]
    pub(crate) async fn from_env() -> Result<Self, AppStateError> {
        let config = Config::from_env()?;

        // Create an HTTP client
        debug!("Creating HTTP client");
        let http_client = reqwest::Client::builder()
            .connect_timeout(Duration::from_secs(5))
            .timeout(Duration::from_secs(30))
            .build()?;

        // Create an S3 client
        debug!("Creating S3 client");
        let s3_client = s3_store(
            &config.s3.region,
            &config.s3.bucket,
            &config.s3.access_key_id,
            &config.s3.secret_access_key,
            &config.s3.endpoint,
            retry_config(Duration::from_secs(5)),
        )?;
        let s3_archive_client = config
            .s3
            .archive_bucket
            .as_ref()
            .map(|bucket| {
                s3_store(
                    config
                        .s3
                        .archive_region
                        .as_ref()
                        .unwrap_or(&config.s3.region),
                    bucket,
                    &config.s3.access_key_id,
                    &config.s3.secret_access_key,
                    config
                        .s3
                        .archive_endpoint
                        .as_ref()
                        .unwrap_or(&config.s3.endpoint),
                    retry_config(Duration::from_secs(5)),
                )
            })
            .transpose()?;

        // The metadata file cache is optional: a missing directory (e.g. a lost mount) must not
        // take the API down, the reads only fall back to S3.
        let file_cache = config.file_cache_dir.as_ref().and_then(|dir| {
            LocalFileSystem::new_with_prefix(dir)
                .inspect_err(|e| error!("Metadata file cache disabled, {}: {e}", dir.display()))
                .ok()
        });

        // Create a Cloudflare R2 client (S3-compatible)
        debug!("Creating Cloudflare R2 client");
        let r2_client = s3_store(
            &config.r2.region,
            &config.r2.bucket,
            &config.r2.access_key_id,
            &config.r2.secret_access_key,
            &config.r2.endpoint(),
            retry_config(Duration::from_secs(5)),
        )?;

        // Create the demo-extracts R2 client (public bucket; reuses the R2 account creds).
        debug!("Creating demo-extracts R2 client");
        let demo_extracts_client = s3_store(
            &config.r2.region,
            &config.demo_extracts_bucket,
            &config.r2.access_key_id,
            &config.r2.secret_access_key,
            &config.r2.endpoint(),
            // Counts from the start of the initial attempt, so it must exceed the 30s
            // request timeout: a shorter deadline is already expired when a slow
            // multipart part times out, and no retry is ever attempted.
            retry_config(Duration::from_mins(3)),
        )?;

        // A plain multiplexed connection never reconnects, so a Redis restart would break
        // every command until the API restarts. One retry keeps commands failing fast while
        // Redis is down; the default of six makes each one wait ~9.5 s.
        debug!("Creating Redis client");
        let redis_client = redis::Client::open(config.redis.url.clone())?
            .get_connection_manager_with_config(
                redis::aio::ConnectionManagerConfig::new().set_number_of_retries(1),
            )
            .await?;

        debug!("Creating Clickhouse clients");
        let ClickhouseClients {
            main: ch_client,
            read_only: ch_client_ro,
        } = ClickhouseClients::connect(&config).await?;

        // Create a Postgres connection pool
        debug!("Creating PostgreSQL client");
        let pg_options = PgConnectOptions::new_without_pgpass()
            .host(&config.postgres.host)
            .port(config.postgres.port)
            .username(&config.postgres.username)
            .password(&config.postgres.password)
            .database(&config.postgres.dbname);
        let pg_client = PgPoolOptions::new()
            .max_connections(config.postgres.pool_size)
            .connect_with(pg_options.clone())
            .await?;

        debug!("Loading feature flags");
        let feature_flags = FeatureFlags::load(pg_client.clone()).await;

        // The packs live in the archive bucket (ordinal 0 in the index). Their index lookups get a
        // pool of their own: a metadata read whose loose copy is gone depends on its lookup, which
        // must not queue behind slow queries on the shared pool.
        let packs_pool = PgPoolOptions::new()
            .max_connections(8)
            .acquire_timeout(Duration::from_secs(2))
            .connect_lazy_with(pg_options);
        let metadata_packs = s3_archive_client.as_ref().map(|archive| {
            let store: Arc<dyn object_store::ObjectStore> = Arc::new(archive.clone());
            metadata_packs::PackReader::new(
                metadata_packs::Index::new(packs_pool.clone()),
                vec![store],
                metadata_packs::DEFAULT_PREFIX,
            )
        });

        // Create a Steam client
        debug!("Creating Steam client");
        let steam_client = SteamClient::new(
            http_client.clone(),
            config
                .steam
                .proxy_url
                .split(',')
                .map(str::trim)
                .map(String::from)
                .collect(),
            config.steam.proxy_api_key.clone(),
            config.steam.api_key.clone(),
        );

        // Create a Rate Limit client
        debug!("Creating Rate Limit client");
        let rate_limit_client = RateLimitClient::new(
            redis_client.clone(),
            pg_client.clone(),
            feature_flags.clone(),
        );

        debug!("Loading Retry-After blocks");
        let retry_after_blocks =
            RetryAfterBlocks::load(pg_client.clone(), redis_client.clone()).await;
        let api_watcher = ApiWatcher::start(redis_client.clone());

        // Create a Request Logger
        debug!("Creating Request Logger");
        let request_logger: Arc<RequestLogger> = insert_batcher(&ch_client, "request_logs");
        let live_requests = Arc::new(LiveRequests::default());
        live_requests.spawn_ticker();
        live_requests.spawn_ingest_poller(redis_client.clone());
        if let (Some(token), Some(zone)) = (
            config.cloudflare.analytics_token.clone(),
            config.cloudflare.zone_id.clone(),
        ) {
            live_requests.spawn_edge_poller(http_client.clone(), token, zone);
        }

        // Create batchers
        debug!("Creating batchers");
        let batchers = Batchers::new(&ch_client, &ch_client_ro);

        // Start the steam search index. The on-disk index is loaded
        // synchronously (cheap) so search is live immediately after restart;
        // the refresh loop runs incrementals every INCREMENTAL_INTERVAL_SECS and a
        // full rebuild every FULL_REBUILD_INTERVAL_SECS (see steam_search_index.rs).
        // Path is overridable via the STEAM_SEARCH_INDEX_PATH env var.
        debug!("Starting steam search index");
        let steam_search_index_path: std::path::PathBuf =
            std::env::var_os("STEAM_SEARCH_INDEX_PATH").map_or_else(
                || std::path::PathBuf::from("./data/steam_search_index"),
                std::path::PathBuf::from,
            );
        if let Err(e) = std::fs::create_dir_all(&steam_search_index_path) {
            warn!(
                "could not create steam search index dir {steam_search_index_path:?}: {e} (will retry on first rebuild)"
            );
        }
        let steam_search_index = SteamSearchIndex::new(steam_search_index_path);
        steam_search_index.spawn_refresh_loop(ch_client_ro.clone(), feature_flags.clone());
        ch_admission::spawn_controller(ch_client_ro.clone());
        ch_cache::init();
        telemetry::process_memory::spawn();

        if !cfg!(debug_assertions) {
            debug!("Starting cohort agg refresh");
            crate::services::cohort_agg_refresh::spawn_cohort_agg_refresh(
                ch_client.clone(),
                redis_client.clone(),
                feature_flags.clone(),
            );
        }

        // Build the versioned-assets store (R2-backed). Best-effort initial
        // load so /v2/heroes works on the first request post-boot; the
        // background loop keeps it fresh.
        debug!("Initializing versioned assets store");
        let version_store = VersionStore::new();
        if let Err(e) = version_store.ensure_loaded(&r2_client).await {
            warn!("Initial version listing failed (will retry in background): {e}");
        }
        version_store.spawn_refresh_loop(r2_client.clone());

        // Create an Assets client (loads hero/rank metadata in-process from the
        // versioned R2 assets — no external HTTP call).
        debug!("Creating Assets client");
        let assets_client = AssetsClient::new(r2_client.clone(), version_store.clone());

        // Spawn the in-process demo query worker queue.
        debug!("Starting demo query queue");
        let demo_query_queue = crate::routes::v1::matches::demo::DemoQueryQueue::spawn(
            redis_client.clone(),
            demo_extracts_client,
            rate_limit_client.clone(),
            &config.demo_extracts_public_url,
        );

        debug!("Creating MCP snapshot catalog");
        let data_lake = Arc::new(SnapshotCatalog::try_new(&config.mcp_snapshot)?);
        Arc::clone(&data_lake).spawn_refresh_loop();

        let tracker_access = Arc::new(TrackerAccess::default());
        Arc::clone(&tracker_access).spawn_refresh_loop(ch_client_ro.clone());

        if config.data_dump.enabled {
            debug!("Starting data dump");
            spawn_data_dump(
                &config,
                &ch_client,
                &pg_client,
                &redis_client,
                &feature_flags,
            )?;
        }

        Ok(Self(Arc::new(AppStateInner {
            config,
            http_client,
            s3_client,
            metadata_packs,
            file_cache,
            r2_client,
            redis_client,
            ch_client,
            ch_client_ro,
            pg_client,
            feature_flags,
            steam_client,
            assets_client,
            rate_limit_client,
            retry_after_blocks,
            api_watcher,
            request_logger,
            live_requests,
            batchers,
            steam_search_index,
            version_store,
            demo_query_queue,
            data_lake,
            tracker_access,
        })))
    }
}

const CH_HEALTH_CHECK: &str = "SELECT 1 SETTINGS log_comment = 'startup_health_check'";

/// Idle native protocol connections the API keeps open to `ClickHouse`, shared by its clients
/// (they log in as the same user). The admission limiter's maximum of concurrent queries, so a busy
/// replica reuses a connection for each query instead of closing and reopening them.
const CH_MAX_IDLE_CONNECTIONS: usize = 256;

/// The `ClickHouse` clients of [`AppStateInner`].
struct ClickhouseClients {
    main: clickhouse::Client,
    read_only: clickhouse::Client,
}

impl ClickhouseClients {
    /// Builds the clients and health-checks them concurrently, so a misconfigured client fails
    /// startup.
    async fn connect(config: &Config) -> Result<Self, clickhouse::error::Error> {
        // The main client never uses the query cache: it backs writes and freshness
        // sensitive background/work-queue reads, which must never serve stale results.
        let ch_client = clickhouse::Client::default()
            .with_tcp_pool(
                clickhouse::TcpPoolOptions::default().with_max_idle_connections(CH_MAX_IDLE_CONNECTIONS),
            )
            .with_url(config.clickhouse.url())
            .with_user(&config.clickhouse.username)
            .with_password(&config.clickhouse.password)
            .with_database(&config.clickhouse.dbname)
            .with_compression(clickhouse::Compression::None)
            .with_setting("output_format_json_quote_64bit_integers", "0")
            .with_setting("output_format_json_named_tuples_as_objects", "1")
            .with_setting("enable_json_type", "1")
            .with_setting("allow_experimental_statistics", "1")
            .with_setting("max_threads", "16")
            .with_setting("max_execution_time", "20")
            .with_setting("enable_named_columns_in_function_tuple", "1")
            .with_setting("do_not_merge_across_partitions_select_final", "1")
            // Keep `ifNull(average_badge, 0)` comparisons matchable against the projection key
            // (see `utils::sql::average_badge_filter`).
            .with_setting("allow_key_condition_coalesce_rewrite", "0")
            // Evaluate skip indexes (e.g. idx_start_time) at planning time: when deferred to read
            // time (the default), projection selection sees unpruned parts and a chosen
            // projection reads every part. Measured on 41 production query shapes: identical
            // results, -17% bytes and -15% CPU volume-weighted, up to 66x on projection reads.
            .with_setting("use_skip_indexes_on_data_read", "0")
            // Cap per-query memory below the server profile default (40 GiB) so a single
            // heavy analytics query cannot, when several overlap, push total RSS into the
            // ~85 GiB server ceiling and trigger overcommit kills of unrelated queries.
            // 25 GiB clears the largest legitimate refresh (~19 GiB) with headroom; spilling
            // is already enabled server-side (max_bytes_before_external_group_by/sort = 20 GiB).
            .with_setting("max_memory_usage", "26843545600");

        // Same connection and settings as the main client, plus read-only enforcement.
        let ch_client_ro = ch_client
            .clone()
            .with_setting("readonly", "2")
            .with_setting("allow_ddl", "0")
            .with_setting("allow_introspection_functions", "0")
            // Keep deserialized columns of `match_player` in memory (ClickHouse 26.10, experimental).
            // The analytics endpoints re-read the same window's item arrays on every request, and
            // decompressing them dominates their CPU. Measured on the top production shapes: identical
            // results, -35% to -65% CPU once warm (hero_stats, item_flow_stats, item_stats).
            .with_setting("use_columns_cache", "1")
            // Read MergeTree files with a plain pread in the query thread instead of handing each
            // page-cache miss to the shared reader pool (pread_threadpool). On the saturated host
            // every hand-off waits for a CPU slot twice (pool thread wakes, query thread wakes):
            // player_hero_stats spent 1.4 s per query in SynchronousReadWait for 0.2 s of actual
            // reads. Paired replays of production SQL (2026-11-22): wall -29..-50% on the point
            // lookups and account reads (player hero stats, match history, rank, bulk metadata, account
            // perf curve, p<0.01) with CPU flat or -7..-10%; scans and rollups n.s.
            .with_setting("local_filesystem_read_method", "pread");

        tokio::try_join!(
            ch_health_check(&ch_client, CH_HEALTH_CHECK),
            ch_health_check(&ch_client_ro, CH_HEALTH_CHECK),
        )?;

        Ok(Self {
            main: ch_client,
            read_only: ch_client_ro,
        })
    }
}

/// Spawns the hourly public data-lake dump of every enabled lake (Parquet, Vortex). Only one
/// replica works on a lake at a time (redis lease).
fn spawn_data_dump(
    config: &Config,
    ch_client: &clickhouse::Client,
    pg_client: &Pool<Postgres>,
    redis_client: &redis::aio::ConnectionManager,
    feature_flags: &FeatureFlags,
) -> Result<(), object_store::Error> {
    let lake_store = s3_store(
        "auto",
        &config.data_dump.bucket,
        &config.data_dump.access_key_id,
        &config.data_dump.secret_access_key,
        &config.r2.endpoint(),
        retry_config(Duration::from_mins(3)),
    )?;
    let ch_client_dump = clickhouse::Client::default()
        .with_url(config.clickhouse.url())
        .with_user(&config.data_dump.username)
        .with_password(&config.data_dump.password)
        .with_database("dump")
        .with_compression(clickhouse::Compression::None)
        // Exports run for up to two hours; the native protocol's progress packets keep the
        // connection busy meanwhile.
        .with_setting("wait_end_of_query", "1");
    let store: Arc<dyn object_store::ObjectStore> = Arc::new(lake_store);
    let lakes = [
        (
            config.data_dump.parquet_enabled,
            LakeFormat::Parquet,
            &config.data_dump.prefix,
        ),
        (
            config.data_dump.vortex_enabled,
            LakeFormat::Vortex,
            &config.data_dump.vortex_prefix,
        ),
    ];
    let dumps = lakes
        .into_iter()
        .filter(|(enabled, _, _)| *enabled)
        .map(|(_, format, prefix)| DataDump {
            config: config.data_dump.clone(),
            format,
            prefix: prefix.clone(),
            ch_dump: ch_client_dump.clone(),
            ch_admin: ch_client.clone(),
            pg: pg_client.clone(),
            redis: redis_client.clone(),
            feature_flags: feature_flags.clone(),
            store: Arc::clone(&store),
            footer_source: FooterSource {
                endpoint: config.r2.endpoint(),
                bucket: config.data_dump.bucket.clone(),
                access_key_id: config.data_dump.access_key_id.clone(),
                secret_access_key: config.data_dump.secret_access_key.clone(),
            },
            work_dir: std::env::temp_dir()
                .join("deadlock-data-dump")
                .join(format.extension()),
        })
        .collect();
    DataDump::spawn_all(dumps);
    Ok(())
}

/// Runs a trivial query so a misconfigured `ClickHouse` client fails startup.
async fn ch_health_check(
    client: &clickhouse::Client,
    query: &str,
) -> Result<(), clickhouse::error::Error> {
    client.query(query).fetch_one::<u8>().await.map(drop)
}

/// Exponential backoff (200ms..3s, 3 retries) giving up after `retry_timeout`.
const fn retry_config(retry_timeout: Duration) -> RetryConfig {
    RetryConfig {
        backoff: BackoffConfig {
            init_backoff: Duration::from_millis(200),
            max_backoff: Duration::from_secs(3),
            base: 2.,
        },
        max_retries: 3,
        retry_timeout,
    }
}

/// An S3-compatible object store client (S3, the S3 cache, R2). Plain HTTP endpoints are allowed.
fn s3_store(
    region: &str,
    bucket: &str,
    access_key_id: &str,
    secret_access_key: &str,
    endpoint: &str,
    retry: RetryConfig,
) -> Result<AmazonS3, object_store::Error> {
    AmazonS3Builder::new()
        .with_region(region)
        .with_bucket_name(bucket)
        .with_access_key_id(access_key_id)
        .with_secret_access_key(secret_access_key)
        .with_endpoint(endpoint)
        .with_allow_http(true)
        .with_retry(retry)
        .build()
}
