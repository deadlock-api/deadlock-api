use std::path::PathBuf;

use serde::Deserialize;

use crate::utils::parse::default_true;

#[derive(Deserialize, Debug, Clone)]
pub(super) struct SteamConfig {
    pub(super) api_key: String,
    pub(super) proxy_url: String,
    pub(super) proxy_api_key: String,
}

#[derive(Deserialize, Debug, Clone)]
pub(crate) struct PatreonConfig {
    pub(crate) client_id: String,
    pub(crate) client_secret: String,
    pub(crate) redirect_uri: String,
    pub(crate) frontend_redirect_url: String,
    pub(crate) campaign_id: String,
    pub(crate) webhook_secret: String,
    #[serde(default = "default_cookie_domains")]
    pub(crate) cookie_domains: Vec<String>,
}

fn default_cookie_domains() -> Vec<String> {
    vec![".deadlock-api.com".to_owned()]
}

fn default_redis_url() -> String {
    "redis://localhost:6379".to_owned()
}

#[derive(Deserialize, Debug, Clone)]
pub(super) struct RedisConfig {
    #[serde(default = "default_redis_url")]
    pub(super) url: String,
}

#[derive(Deserialize, Debug, Clone)]
pub(super) struct S3Config {
    #[serde(default)]
    pub(super) region: String,
    pub(super) bucket: String,
    pub(super) access_key_id: String,
    pub(super) secret_access_key: String,
    pub(super) endpoint: String,
    /// The bucket of the match metadata packs (`S3_ARCHIVE_BUCKET`), same credentials as
    /// `bucket`, which holds the files not packed yet.
    #[serde(default)]
    pub(super) archive_bucket: Option<String>,
    /// Defaults to `endpoint`.
    #[serde(default)]
    pub(super) archive_endpoint: Option<String>,
    /// Defaults to `region`.
    #[serde(default)]
    pub(super) archive_region: Option<String>,
}

fn default_r2_region() -> String {
    "auto".to_owned()
}

#[derive(Deserialize, Debug, Clone)]
pub(super) struct R2Config {
    pub(super) account_id: String,
    pub(super) bucket: String,
    pub(super) access_key_id: String,
    pub(super) secret_access_key: String,
    #[serde(default = "default_r2_region")]
    pub(super) region: String,
    #[serde(default)]
    pub(super) endpoint: Option<String>,
}

impl R2Config {
    pub(super) fn endpoint(&self) -> String {
        self.endpoint
            .clone()
            .unwrap_or_else(|| format!("https://{}.r2.cloudflarestorage.com", self.account_id))
    }
}

fn default_demo_extracts_bucket() -> String {
    "demo-extracts".to_owned()
}

fn default_demo_extracts_public_url() -> String {
    "https://demo-extracts.deadlock-api.com".to_owned()
}

fn default_clickhouse_host() -> String {
    "localhost".to_owned()
}

const fn default_clickhouse_native_port() -> u16 {
    9000
}

fn default_clickhouse_username() -> String {
    "default".to_owned()
}

fn default_clickhouse_dbname() -> String {
    "default".to_owned()
}

#[derive(Deserialize, Debug, Clone)]
pub(crate) struct ClickhouseConfig {
    #[serde(default = "default_clickhouse_host")]
    pub(super) host: String,
    #[serde(default = "default_clickhouse_native_port")]
    pub(super) native_port: u16,
    #[serde(default = "default_clickhouse_username")]
    pub(super) username: String,
    pub(super) password: String,
    #[serde(default = "default_clickhouse_dbname")]
    pub(super) dbname: String,
    #[serde(default = "default_true")]
    pub(crate) allow_custom_queries: bool,
}

impl ClickhouseConfig {
    /// Native protocol (TCP) URL of the `ClickHouse` server.
    pub(super) fn url(&self) -> String {
        format!("tcp://{}:{}", self.host, self.native_port)
    }
}

fn default_postgres_host() -> String {
    "localhost".to_owned()
}

const fn default_postgres_port() -> u16 {
    5432
}

fn default_postgres_username() -> String {
    "postgres".to_owned()
}

fn default_postgres_dbname() -> String {
    "postgres".to_owned()
}

const fn default_postgres_pool_size() -> u32 {
    10
}

#[derive(Deserialize, Debug, Clone)]
pub(super) struct PostgresConfig {
    #[serde(default = "default_postgres_host")]
    pub(super) host: String,
    #[serde(default = "default_postgres_port")]
    pub(super) port: u16,
    #[serde(default = "default_postgres_username")]
    pub(super) username: String,
    pub(super) password: String,
    #[serde(default = "default_postgres_dbname")]
    pub(super) dbname: String,
    #[serde(default = "default_postgres_pool_size")]
    pub(super) pool_size: u32,
}

/// Public data lake the MCP server queries: the `manifest.json` written by
/// `services::data_dump` lists every data file per table (`MCP_SNAPSHOT_MANIFEST_URL`; the
/// Vortex lake's is `https://data.deadlock-api.com/v2/manifest.json`).
#[derive(Deserialize, Debug, Clone)]
#[serde(default)]
pub(crate) struct McpSnapshotConfig {
    pub(crate) manifest_url: String,
}

impl Default for McpSnapshotConfig {
    fn default() -> Self {
        Self {
            manifest_url: "https://data.deadlock-api.com/v1/manifest.json".to_owned(),
        }
    }
}

/// Limits of the live demo query stream (`/v1/matches/demo/live/query`): `LIVE_QUERY_STREAMS_PER_CLIENT`,
/// `LIVE_QUERY_STREAMS_PER_REPLICA`, `LIVE_QUERY_QUEUE_LIMIT_MIB`.
#[derive(Deserialize, Debug, Clone)]
#[serde(default)]
pub(crate) struct LiveQueryConfig {
    /// Live queries one client (API key, Cloudflare Worker or IP) may stream at once; a new one
    /// past it ends the client's oldest. Every stream runs its own broadcast fetch and parse, and
    /// behind Cloudflare a client's disconnect often never reaches the server, so without it a
    /// client that keeps reconnecting stacks hundreds of parses (host OOM kills, Oct 2026). Sites
    /// behind one key or Worker serve many viewers: one client opens 7 streams per match.
    pub(crate) streams_per_client: usize,
    /// Live queries one replica streams at once; past it new ones get a 429. Times
    /// `queue_limit_mib` this bounds the memory of all-unread streams, so keep the product under
    /// the API container's memory limit (32 GiB).
    pub(crate) streams_per_replica: usize,
    /// Unread result rows (MiB) one live query may queue before it is stopped with an error.
    pub(crate) queue_limit_mib: usize,
}

impl Default for LiveQueryConfig {
    fn default() -> Self {
        Self {
            streams_per_client: 16,
            streams_per_replica: 192,
            queue_limit_mib: 128,
        }
    }
}

/// Hourly dump of the public tables to the R2 data lake (`services::data_dump`).
/// Env prefix `DATA_DUMP_`; disabled unless `DATA_DUMP_ENABLED=true`.
#[derive(Deserialize, Debug, Clone)]
#[serde(default)]
pub(crate) struct DataDumpConfig {
    pub(crate) enabled: bool,
    /// R2 bucket the lake lives in and the R2 token that may write to it (the `R2_*` token
    /// is scoped to other buckets).
    pub(crate) bucket: String,
    pub(crate) access_key_id: String,
    pub(crate) secret_access_key: String,
    /// Public base URL of the bucket (custom domain), no trailing slash.
    pub(crate) public_url: String,
    /// Key prefix of the Parquet lake inside the bucket; bump it for an incompatible layout
    /// change.
    pub(crate) prefix: String,
    /// Export the Parquet lake under `prefix` (`DATA_DUMP_PARQUET_ENABLED`). Turned off once the
    /// Vortex lake has replaced it.
    pub(crate) parquet_enabled: bool,
    /// Also export the lake as Vortex files with a plain `DuckDB` catalog under `vortex_prefix`
    /// (`DATA_DUMP_VORTEX_ENABLED`). Needs `ClickHouse` 26.12+ (its Vortex compression and
    /// parallel encoding settings); ticks are skipped until then.
    pub(crate) vortex_enabled: bool,
    pub(crate) vortex_prefix: String,
    /// `ClickHouse` named collection holding the same R2 credentials for `INSERT INTO FUNCTION s3`.
    pub(crate) named_collection: String,
    /// `ClickHouse` user that reads the `dump.*` views.
    pub(crate) username: String,
    pub(crate) password: String,
    /// Rows younger than this are left for the next tick (inserts still in flight).
    pub(crate) lag_secs: u64,
    /// Partition rebuilds per hourly tick (~5.5 GiB each for `match_player`); one of them goes
    /// to the most overdue base whenever one is past `max_base_age_secs`.
    pub(crate) rebuild_per_tick: usize,
    /// Hourly deltas older than this are folded into one residual per day.
    pub(crate) fold_after_secs: i64,
    /// Every partition is rebuilt at least this often (self-healing rolling refresh). Also
    /// bounds how long a privacy-deleted account stays in the lake: the row policies keep it
    /// out of every rebuild, and it may stay up to two weeks.
    pub(crate) max_base_age_secs: i64,
    pub(crate) lease_ttl_secs: u64,
}

impl Default for DataDumpConfig {
    fn default() -> Self {
        Self {
            enabled: false,
            bucket: "deadlock-data-lake".to_owned(),
            access_key_id: String::new(),
            secret_access_key: String::new(),
            public_url: "https://data.deadlock-api.com".to_owned(),
            prefix: "v1".to_owned(),
            parquet_enabled: true,
            vortex_enabled: false,
            vortex_prefix: "v2".to_owned(),
            named_collection: "r2_dump".to_owned(),
            username: "dump_user".to_owned(),
            password: String::new(),
            lag_secs: 600,
            rebuild_per_tick: 4,
            fold_after_secs: 24 * 3600,
            max_base_age_secs: 13 * 24 * 3600,
            lease_ttl_secs: 15 * 60,
        }
    }
}

#[derive(Deserialize, Debug, Clone)]
pub(crate) struct Config {
    pub(crate) internal_api_key: String,
    pub(super) steam: SteamConfig,
    pub(super) redis: RedisConfig,
    pub(super) s3: S3Config,
    /// Directory of the match metadata file cache that `matchdata-downloader` fills
    /// (`FILE_CACHE_DIR`). Without it, metadata is always read from `s3`.
    #[serde(default)]
    pub(super) file_cache_dir: Option<PathBuf>,
    pub(super) r2: R2Config,
    /// Public R2 bucket for demo query extracts. Reuses the `R2_*` account credentials.
    #[serde(default = "default_demo_extracts_bucket")]
    pub(super) demo_extracts_bucket: String,
    /// Public base URL the `demo_extracts_bucket` is served from (no trailing slash).
    #[serde(default = "default_demo_extracts_public_url")]
    pub(crate) demo_extracts_public_url: String,
    pub(crate) clickhouse: ClickhouseConfig,
    pub(super) postgres: PostgresConfig,
    pub(crate) patreon: PatreonConfig,
    pub(crate) jwt_secret: String,
    /// Encryption key for patron tokens (32-byte hex-encoded for AES-256-GCM)
    pub(crate) patron_encryption_key: String,

    #[serde(default)]
    pub(crate) mcp_snapshot: McpSnapshotConfig,
    #[serde(default)]
    pub(crate) data_dump: DataDumpConfig,
    #[serde(default)]
    pub(crate) live_query: LiveQueryConfig,
    #[serde(default)]
    pub(crate) cloudflare: CloudflareConfig,
}

/// Cloudflare analytics for the live request map's edge traffic (`CLOUDFLARE_ANALYTICS_TOKEN`,
/// `CLOUDFLARE_ZONE_ID`). Without both, the map shows only the requests that reach the API.
#[derive(Deserialize, Debug, Clone, Default)]
pub(crate) struct CloudflareConfig {
    /// API token with Analytics: Read on the zone.
    #[serde(default)]
    pub(crate) analytics_token: Option<String>,
    #[serde(default)]
    pub(crate) zone_id: Option<String>,
}

impl Config {
    pub(super) fn from_env() -> Result<Self, serde_env::Error> {
        serde_env::from_env()
    }

    /// The bucket that holds the loose metadata files not packed yet (`S3_BUCKET`).
    pub(crate) fn s3_bucket(&self) -> &str {
        &self.s3.bucket
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[derive(Deserialize)]
    struct Wrapper {
        #[serde(default)]
        live_query: LiveQueryConfig,
    }

    #[derive(Deserialize)]
    struct S3Wrapper {
        s3: S3Config,
    }

    #[test]
    fn s3_archive_bucket_is_optional() {
        let base = [
            ("S3_BUCKET", "new"),
            ("S3_ACCESS_KEY_ID", "k"),
            ("S3_SECRET_ACCESS_KEY", "s"),
            ("S3_ENDPOINT", "https://new.example"),
        ];
        let without: S3Wrapper = serde_env::from_iter(base).unwrap();
        assert_eq!(without.s3.archive_bucket, None);

        let with: S3Wrapper = serde_env::from_iter(base.into_iter().chain([
            ("S3_ARCHIVE_BUCKET", "old"),
            ("S3_ARCHIVE_ENDPOINT", "https://old.example"),
            ("S3_ARCHIVE_REGION", "eu-old"),
        ]))
        .unwrap();
        assert_eq!(with.s3.bucket, "new");
        assert_eq!(with.s3.archive_bucket.as_deref(), Some("old"));
        assert_eq!(
            with.s3.archive_endpoint.as_deref(),
            Some("https://old.example")
        );
        assert_eq!(with.s3.archive_region.as_deref(), Some("eu-old"));
    }

    #[test]
    fn live_query_limits_come_from_env() {
        let config: Wrapper = serde_env::from_iter([
            ("LIVE_QUERY_STREAMS_PER_CLIENT", "3"),
            ("LIVE_QUERY_STREAMS_PER_REPLICA", "50"),
            ("LIVE_QUERY_QUEUE_LIMIT_MIB", "64"),
        ])
        .unwrap();
        assert_eq!(config.live_query.streams_per_client, 3);
        assert_eq!(config.live_query.streams_per_replica, 50);
        assert_eq!(config.live_query.queue_limit_mib, 64);
    }

    #[test]
    fn live_query_limits_default_when_unset() {
        let config: Wrapper =
            serde_env::from_iter([("LIVE_QUERY_STREAMS_PER_CLIENT", "3")]).unwrap();
        assert_eq!(config.live_query.streams_per_client, 3);
        assert_eq!(config.live_query.streams_per_replica, 192);
        assert_eq!(config.live_query.queue_limit_mib, 128);
    }
}
