use std::collections::HashMap;

use axum::Json;
use axum::extract::State;
use axum::response::IntoResponse;
use cached::macros::cached;
use clickhouse::Row;
use futures::future::join;
use serde::{Deserialize, Serialize};
use tracing::warn;
use utoipa::ToSchema;

use crate::context::AppState;
use crate::services::ch_cost::TrackedQuery as _;
use crate::services::rate_limiter::{DOCUMENTED_DEFAULT, describe};

const TABLE_SIZES_QUERY: &str = "
SELECT
    name                     AS table,
    toBool(parts IS NULL)    AS is_view,
    total_rows               AS rows,
    total_bytes              AS data_compressed_bytes,
    total_bytes_uncompressed AS data_uncompressed_bytes
FROM system.tables
WHERE database = 'default'
    AND name NOT LIKE 'system.%'
    AND name NOT LIKE '%inner%'
    AND total_rows IS NOT NULL
    AND total_bytes IS NOT NULL
    AND total_bytes_uncompressed IS NOT NULL
ORDER BY table
SETTINGS log_comment = 'info_table_sizes'
";

const FETCHED_MATCHES_LAST_24H_QUERY: &str = "
WITH fetched_matches AS (
    SELECT match_id
    FROM match_player
    WHERE created_at > now() - INTERVAL 1 DAY
    UNION
    ALL
    SELECT match_id
    FROM match_salts
    WHERE created_at > now() - INTERVAL 1 DAY
)
SELECT uniq(match_id) FROM fetched_matches
SETTINGS log_comment = 'info_fetched_matches_24h', apply_patch_parts = 0
";

#[derive(Deserialize, Row)]
struct TableSizeRow {
    /// Name of the table.
    table: String,
    /// Whether the table is a view.
    is_view: bool,
    /// Number of rows in the table.
    rows: Option<u64>,
    /// Compressed size of the table in bytes.
    data_compressed_bytes: Option<u64>,
    /// Uncompressed size of the table in bytes.
    data_uncompressed_bytes: Option<u64>,
}

#[derive(Debug, Clone, Serialize, Deserialize, ToSchema, Default)]
pub struct TableSize {
    /// Whether the table is a view.
    is_view: bool,
    /// Number of rows in the table.
    pub rows: Option<u64>,
    /// Compressed size of the table in bytes.
    data_compressed_bytes: Option<u64>,
    /// Uncompressed size of the table in bytes.
    data_uncompressed_bytes: Option<u64>,
}

impl TableSizeRow {
    fn into_entry(self) -> (String, TableSize) {
        let size = TableSize {
            is_view: self.is_view,
            rows: self.rows,
            data_compressed_bytes: self.data_compressed_bytes,
            data_uncompressed_bytes: self.data_uncompressed_bytes,
        };
        (self.table, size)
    }
}

#[derive(Clone, Debug, Serialize, Deserialize, ToSchema)]
pub struct APIInfo {
    /// The number of matches fetched in the last 24 hours.
    fetched_matches_per_day: Option<u64>,
    /// The sizes of all tables in the database.
    pub table_sizes: Option<HashMap<String, TableSize>>,
    /// The number of matches ingested in the last 24 hours.
    #[deprecated(since = "0.1.0", note = "Use `fetched_matches_per_day` instead.")]
    user_ingested_matches_last24h: Option<u64>,
}

/// Counting a day of fetched matches scans ~29M rows; a 10 minute old count is as good as live.
#[cached(ttl_secs = 600, convert = "{}", key = "()")]
async fn fetch_fetched_matches_last_24h(
    ch_client: &clickhouse::Client,
) -> clickhouse::error::Result<u64> {
    ch_client
        .query(FETCHED_MATCHES_LAST_24H_QUERY)
        .fetch_one_tracked::<u64>()
        .await
}

async fn fetch_ch_info(ch_client: &clickhouse::Client) -> APIInfo {
    let (table_sizes, fetched_matches_per_day) = join(
        ch_client
            .query(TABLE_SIZES_QUERY)
            .fetch_all_tracked::<TableSizeRow>(),
        fetch_fetched_matches_last_24h(ch_client),
    )
    .await;
    let fetched_matches_per_day = fetched_matches_per_day
        .inspect_err(|e| warn!("Failed to fetch matches per day from ClickHouse: {e}"))
        .ok();
    let table_sizes = table_sizes
        .inspect_err(|e| warn!("Failed to fetch table sizes from ClickHouse: {e}"))
        .ok()
        .map(|v| v.into_iter().map(TableSizeRow::into_entry).collect());
    #[expect(
        deprecated,
        reason = "still fills the deprecated `user_ingested_matches_last24h` response field"
    )]
    APIInfo {
        fetched_matches_per_day,
        table_sizes,
        user_ingested_matches_last24h: fetched_matches_per_day,
    }
}

#[utoipa::path(
    get,
    path = "/",
    responses(
        (status = OK, body = APIInfo),
    ),
    tags = ["Info"],
    summary = "API Info",
    description = describe(
        "
Returns information about the API.

    ",
        DOCUMENTED_DEFAULT,
    )
)]
pub(super) async fn info(State(state): State<AppState>) -> impl IntoResponse {
    Json(fetch_ch_info(&state.ch_client_ro).await)
}
