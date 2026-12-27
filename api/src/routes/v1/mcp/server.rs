use core::time::Duration;
use std::sync::{Arc, LazyLock};

use axum::extract::FromRequestParts as _;
use game_assets::client::AssetsClient;
use game_assets::versions::items::Item;
use game_assets::versions::items::types::{ItemSlotType, ItemType};
use redis::aio::ConnectionManager;
use rmcp::handler::server::router::tool::ToolRouter;
use rmcp::handler::server::tool::ToolCallContext;
use rmcp::handler::server::wrapper::Parameters;
use rmcp::model::{
    CallToolRequestParams, CallToolResponse, CallToolResult, ContentBlock, ErrorData,
    Implementation, ServerCapabilities, ServerConfig, ToolAnnotations, object,
};
use rmcp::service::{RequestContext, RoleServer};
use rmcp::{ServerHandler, tool, tool_handler, tool_router};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use tracing::{Instrument as _, debug, info_span, warn};

use super::format::format_query_output;
use crate::error::APIError;
use crate::services::data_lake::{DATABASE, MAX_ROWS, QueryError, SCHEMA, SnapshotCatalog};
use crate::services::rate_limiter::extractor::RateLimitKey;
use crate::services::rate_limiter::{Quota, RateLimit, RateLimitClient, Scope};
use crate::services::sql_timeout_bans;
use crate::services::steam::client::SteamClient;
use crate::services::steam::types::FeedItem;

const INSTRUCTIONS: &str = "\
Read-only SQL access to hourly Vortex snapshots of the Deadlock API database (https://deadlock-api.com).

- Database `deadlock`, schema `main`; unqualified table names resolve there.
- Engine: DuckDB (DuckDB SQL dialect). The database is attached read-only: CREATE, INSERT, UPDATE, DELETE, DROP, SET and extension loading fail.
- Results are capped at 1,024 rows and 50 KB per query; queries time out after 45 seconds.
- Meant for coding agents and short scripts, not for polling or bulk export: `execute_query` is limited to 30 calls per minute, 300 per hour and 400 per day per client, and a client whose queries (here or on the REST endpoint `/v1/sql`) time out 5 times within an hour can't run queries for an hour. For recurring or bulk access download the Vortex dumps directly (https://deadlock-api.com/data-dumps) or use the REST API (https://api.deadlock-api.com/docs).
- Column comments carry the original ClickHouse type and, for many columns, what the values mean and their pitfalls; check them with `list_columns` before relying on a column. Table comments say how the table is exported.
- Only read queries run: SELECT, WITH, FROM, DESCRIBE, SHOW, SUMMARIZE.
- `match_player` holds hundreds of gigabytes in Vortex files. Filters on `match_id` or `start_time` are fast because the Vortex reader skips data by its zone maps; a filter on `account_id` alone has to scan everything and is slow, so combine it with a `start_time` range. Select only needed columns and use LIMIT.
- Always add a `start_time` range (e.g. the last 7 days) to queries over `match_player` or `match_player_latest`, also when they filter on other columns (`match_mode`, `game_mode`, `hero_id`, ...) and even for a plain `min`/`max`.
- `match_player` is exported incrementally, so up to ~2% of rows can appear twice with different `created_at`. `match_player_latest` keeps only the newest row per (`match_id`, `account_id`), which costs extra work; prefer it when counts matter, and `match_player` for ranges and rough aggregates.
- Nested ClickHouse columns are flattened into parallel arrays with a dot in their name (`items.item_id`, `items.game_time_s`, `stats.*`, ...). Quote the name, as in `\"items.item_id\"`, or DuckDB reads `items` as a table. Arrays of one group unnested in the same SELECT stay aligned: `SELECT unnest(\"items.item_id\"), unnest(\"items.game_time_s\") FROM match_player ...`.
- Schema exploration: `SHOW TABLES`, `DESCRIBE match_player`, `SUMMARIZE match_salts`, `duckdb_columns()`.
- DuckDB extras: `SELECT * EXCLUDE (col)`, `GROUP BY ALL`, `QUALIFY`, `arg_max(x, y)`, list/struct literals, `strftime`/`date_trunc`. Lambdas use `lambda x: x + 1`; the arrow form `x -> x + 1` fails.
- Heroes and items (abilities, weapons, shop upgrades) are stored as numeric ids. `list_heroes` and `list_items` map them to names; pass an `id` to get the full details of one hero or item.
- `list_ranked_seasons` lists the ranked seasons with their intervals (unix seconds) and rules. The `rank_interval` column of the match tables is an interval's `interval`; rank badges are `tier * 10 + subrank`.
- Players are stored by numeric `account_id`. To find one by name, search `steam_profiles` (Steam name and profile URL) or `steam_profile_observed_names` (in-game names).
- Server regions: `player_cluster_matches` counts each player's matches per `month` and server `cluster_id`; join `server_clusters` on `cluster_id` for the `region` and `datacenter` (`match_salts.cluster_id` gives one match's cluster).
- `list_patches` lists the patch notes of the official forum changelog and the Steam news feed (the REST `/v2/patches` feed). Pass a patch `link` to get its full notes.";

pub(super) struct McpServer {
    pub(super) catalog: Arc<SnapshotCatalog>,
    pub(super) assets: AssetsClient,
    pub(super) rate_limit: RateLimitClient,
    pub(super) steam: SteamClient,
    pub(super) redis: ConnectionManager,
}

/// The MCP server is for agents running a handful of queries, not for jobs that poll it around
/// the clock. Sized from two weeks of traffic (2026-10): the busiest agent session or short
/// script peaked at 22 queries a minute and 281 a day, while the permanent pollers ran 768 to
/// 10,800 a day. The daily quota is what turns a poller away; the shorter ones stop bursts from
/// filling the query slots. An API key gets its own bucket and can be given custom quotas.
const QUERY_RATE_LIMIT: RateLimit = RateLimit::new(
    "mcp_query",
    &[
        Quota::new(Scope::Ip, 30, Duration::from_mins(1)),
        Quota::new(Scope::Ip, 300, Duration::from_hours(1)),
        Quota::new(Scope::Ip, 400, Duration::from_hours(24)),
    ],
);

/// Built once: the server is created per request, and every tool shares the same output schema
/// and annotations.
static TOOL_ROUTER: LazyLock<ToolRouter<McpServer>> = LazyLock::new(|| {
    let output_schema = Arc::new(object(json!({
        "properties": { "result": { "type": "string" } },
        "required": ["result"],
        "type": "object"
    })));
    let read_only = ToolAnnotations::default()
        .read_only(true)
        .destructive(false)
        .open_world(false);
    let mut router = McpServer::tool_router();
    for route in router.map.values_mut() {
        route.attr.output_schema = Some(Arc::clone(&output_schema));
        route.attr.annotations = Some(read_only.clone());
    }
    router
});

#[expect(
    clippy::unused_async_trait_impl,
    reason = "fires on the async fns `tool_handler` generates"
)]
#[tool_handler(router = TOOL_ROUTER)]
impl ServerHandler for McpServer {
    fn get_info(&self) -> ServerConfig {
        ServerConfig::new(ServerCapabilities::builder().enable_tools().build())
            .with_server_info(
                Implementation::new("deadlock-api", env!("CARGO_PKG_VERSION"))
                    .with_title("Deadlock API")
                    .with_website_url("https://deadlock-api.com"),
            )
            .with_instructions(INSTRUCTIONS)
    }

    async fn call_tool(
        &self,
        request: CallToolRequestParams,
        context: RequestContext<RoleServer>,
    ) -> Result<CallToolResponse, ErrorData> {
        // Child span of the HTTP request span: the tool name is the only thing that
        // distinguishes one `POST /v1/mcp` from another, since the JSON-RPC body never
        // reaches the HTTP layer.
        let span = info_span!("mcp.call_tool", mcp.tool.name = %request.name);
        TOOL_ROUTER
            .call(ToolCallContext::new(self, request, context))
            .instrument(span)
            .await
    }
}

#[derive(Deserialize, JsonSchema)]
#[schemars(deny_unknown_fields)]
struct ExecuteQueryArgs {
    /// SQL query to execute (`DuckDB` SQL dialect)
    sql: String,
}

#[derive(Deserialize, JsonSchema)]
#[schemars(deny_unknown_fields)]
struct ListTablesArgs {
    /// Database name to list tables from (defaults to current database)
    database: Option<String>,
    /// Optional schema name to filter by
    schema: Option<String>,
}

#[derive(Deserialize, JsonSchema)]
#[schemars(deny_unknown_fields)]
struct ListColumnsArgs {
    /// Table or view name
    table: String,
    /// Database name (defaults to current database)
    database: Option<String>,
    /// Schema name (defaults to current schema)
    schema: Option<String>,
}

#[derive(Deserialize, JsonSchema)]
#[schemars(deny_unknown_fields)]
struct ListHeroesArgs {
    /// Hero id; returns the full details of that hero
    id: Option<u32>,
}

#[derive(Deserialize, JsonSchema)]
#[schemars(deny_unknown_fields)]
struct ListItemsArgs {
    /// Item type to list: `upgrade` for shop items, `ability` for hero abilities, `weapon` for hero weapons. Required unless `id` is set.
    r#type: Option<ItemType>,
    /// Item id; returns the full details of that item
    id: Option<u32>,
}

#[derive(Deserialize, JsonSchema)]
#[schemars(deny_unknown_fields)]
struct ListPatchesArgs {
    /// Only list patches from this source
    source: Option<PatchSource>,
    /// Patch link; returns that patch with its full notes
    link: Option<String>,
}

#[derive(Clone, Copy, PartialEq, Eq, Deserialize, JsonSchema)]
#[serde(rename_all = "lowercase")]
#[schemars(inline)]
enum PatchSource {
    Forum,
    Steam,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct ToolError {
    success: bool,
    error: String,
    error_type: String,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct NotFound {
    success: bool,
    database: String,
    schema: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    table: Option<String>,
    error: String,
    error_type: &'static str,
}

#[derive(Clone, Copy)]
enum Missing {
    Database,
    Schema,
    Table,
}

#[tool_router]
impl McpServer {
    /// Returns the tool error to answer with when the caller is over a query quota. The quota is
    /// reported as a tool result rather than an HTTP 429 so the agent reads why it was stopped.
    async fn check_rate_limit(&self, key: &RateLimitKey) -> Option<CallToolResult> {
        match self.rate_limit.check(key, QUERY_RATE_LIMIT).await {
            Ok(_) => None,
            Err(APIError::RateLimitExceeded(status)) => Some(query_error(
                format!(
                    "Rate limit exceeded: {} queries per {} seconds. Next query allowed in {} \
                     seconds. This server is meant for coding agents running a few queries, not \
                     for polling or bulk export; for that, download the Vortex dumps \
                     (https://deadlock-api.com/data-dumps) or use the REST API \
                     (https://api.deadlock-api.com/docs).",
                    status.quota.limit,
                    status.quota.period.as_secs(),
                    status.retry_after_secs(),
                ),
                "RateLimitError".to_owned(),
            )),
            Err(e) => Some(query_error(e.to_string(), "PermissionError".to_owned())),
        }
    }

    #[tool(
        title = "Execute Query",
        description = "Execute a read-only SQL query on the Deadlock database (hourly Vortex snapshots of the ClickHouse tables). Unqualified table names resolve to the `deadlock` database and `main` schema automatically. Results are limited to 1,024 rows and 50 KB."
    )]
    async fn execute_query(
        &self,
        Parameters(ExecuteQueryArgs { sql }): Parameters<ExecuteQueryArgs>,
        context: RequestContext<RoleServer>,
    ) -> CallToolResult {
        let key = rate_limit_key(&context).await;
        if let Some(key) = &key {
            if let Some(remaining) =
                sql_timeout_bans::ban_remaining(&self.redis, &key.client_id()).await
            {
                return query_error(
                    sql_timeout_bans::banned_message(remaining),
                    "TimeoutBanError".to_owned(),
                );
            }
            if let Some(limited) = self.check_rate_limit(key).await {
                return limited;
            }
        }
        debug!("MCP QUERY: {sql}");
        match self.catalog.query(sql, MAX_ROWS, context.ct.clone()).await {
            Ok(output) => match format_query_output(&output) {
                Ok(result) => success(&result),
                Err(e) => query_error(
                    format!(
                        "{e}. Cast the column to a supported type, e.g. `col::VARCHAR` or `col::JSON`"
                    ),
                    "SerializationError".to_owned(),
                ),
            },
            Err(e) => {
                // A client that disconnects or cancels is routine, not a failure.
                if matches!(e, QueryError::Cancelled) {
                    debug!("MCP query cancelled");
                } else {
                    warn!("MCP query failed: {e}");
                }
                if matches!(e, QueryError::Timeout)
                    && let Some(key) = &key
                {
                    sql_timeout_bans::record_timeout(&self.redis, &key.client_id()).await;
                }
                let (error, error_type) = describe_query_error(&e);
                query_error(error, error_type)
            }
        }
    }

    #[tool(
        title = "List Databases",
        description = "List all databases available in the connection."
    )]
    #[expect(clippy::unused_self, reason = "#[tool] needs a method")]
    fn list_databases(&self) -> CallToolResult {
        success(&json!({
            "success": true,
            "databases": [{ "name": DATABASE, "type": "duckdb" }],
            "databaseCount": 1,
        }))
    }

    #[tool(
        title = "List Tables",
        description = "List all tables and views in a database with their comments. If database is not specified, uses the current database."
    )]
    fn list_tables(&self, Parameters(args): Parameters<ListTablesArgs>) -> CallToolResult {
        let database = args.database.unwrap_or_else(|| DATABASE.to_owned());
        let schema = args.schema.unwrap_or_else(|| "all".to_owned());
        if let Some(missing) = missing_scope(&database, &schema, true) {
            return not_found(missing, database, schema, None);
        }
        let Some(snapshot) = self.catalog.snapshot() else {
            return not_ready();
        };
        let tables: Vec<_> = snapshot
            .tables
            .iter()
            .map(|(name, info)| {
                json!({ "schema": SCHEMA, "name": name, "type": "view", "comment": info.comment })
            })
            .collect();
        success(&json!({
            "success": true,
            "database": database,
            "schema": schema,
            "tables": tables,
            "tableCount": 0,
            "viewCount": snapshot.tables.len(),
        }))
    }

    #[tool(
        title = "List Columns",
        description = "List all columns of a table or view with their types and comments. If database/schema are not specified, uses the current database/schema."
    )]
    fn list_columns(&self, Parameters(args): Parameters<ListColumnsArgs>) -> CallToolResult {
        let database = args.database.unwrap_or_else(|| DATABASE.to_owned());
        let schema = args.schema.unwrap_or_else(|| SCHEMA.to_owned());
        if let Some(missing) = missing_scope(&database, &schema, false) {
            return not_found(missing, database, schema, Some(args.table));
        }
        let Some(snapshot) = self.catalog.snapshot() else {
            return not_ready();
        };
        let Some(info) = snapshot.tables.get(&args.table) else {
            return not_found(Missing::Table, database, schema, Some(args.table));
        };
        let columns: Vec<_> = info
            .columns
            .iter()
            .map(|column| {
                json!({
                    "name": column.name,
                    "type": column.data_type,
                    "nullable": column.nullable,
                    "comment": column.comment,
                })
            })
            .collect();
        success(&json!({
            "success": true,
            "database": database,
            "schema": schema,
            "table": args.table,
            "objectType": "view",
            "columns": columns,
            "columnCount": info.columns.len(),
        }))
    }

    #[tool(
        title = "List Heroes",
        description = "List the heroes of the current game version with their `id` (the hero id in the tables), `name` and `className`. Pass `id` to get the full details of one hero instead: description, stats, abilities, images. Its `popular_items` come from the game files (Valve's item popularity) and state no time window, rank or sample size; they are not deadlock-api statistics."
    )]
    async fn list_heroes(&self, Parameters(args): Parameters<ListHeroesArgs>) -> CallToolResult {
        let heroes = match self.assets.heroes().await {
            Ok(heroes) => heroes,
            Err(e) => return assets_error("list_heroes", &e),
        };
        if let Some(id) = args.id {
            return heroes.iter().find(|h| h.id == id).map_or_else(
                || lookup_not_found(format!("Hero not found: {id}")),
                success,
            );
        }
        let heroes: Vec<_> = heroes
            .iter()
            .map(|h| {
                json!({
                    "id": h.id,
                    "name": h.name,
                    "className": h.class_name,
                    "playerSelectable": h.player_selectable,
                    "developmentState": h.development_state,
                    "disabled": h.disabled,
                })
            })
            .collect();
        success(&json!({ "success": true, "heroCount": heroes.len(), "heroes": heroes }))
    }

    #[tool(
        title = "List Items",
        description = "List the items of one type in the current game version with their `id` (the item id in the tables), `name` (null for internal items) and `className`; upgrades also list their `slot`, `tier`, `cost` and whether they are still `shopable`. Pass `id` to get the full details of one item instead: description, properties, heroes, upgrades, images. Some abilities have no `description.desc`; their text is in `tooltip_details.info_sections[].loc_string`. A hero's own abilities and weapon are listed by class name in `list_heroes` for that hero's `id`."
    )]
    async fn list_items(&self, Parameters(args): Parameters<ListItemsArgs>) -> CallToolResult {
        let items = match self.assets.items().await {
            Ok(items) => items,
            Err(e) => return assets_error("list_items", &e),
        };
        if let Some(id) = args.id {
            return items.iter().find(|i| i.id() == id).map_or_else(
                || lookup_not_found(format!("Item not found: {id}")),
                success,
            );
        }
        let Some(item_type) = args.r#type else {
            return lookup_not_found(
                "Pass `type` (ability, weapon or upgrade) to list items, or `id` for one item"
                    .to_owned(),
            );
        };
        let items: Vec<_> = items
            .iter()
            .filter(|i| i.item_type() == item_type)
            .map(item_summary)
            .collect();
        success(&json!({ "success": true, "itemCount": items.len(), "items": items }))
    }

    #[tool(
        title = "List Ranked Seasons",
        description = "List the ranked seasons of the current game version, as the REST `/v1/assets/ranked-seasons` returns them: `class_name`, `name`, eligibility rules (`min_wins`, `min_hero_unlocks` with `min_hero_wins` or `min_hero_unlock_points`), `calibration_matches`, `calibration_max_rank`, `base_win_loss_point_grant`, `valid_party_sizes`, the `intervals` the season runs for (`interval` as in the `rank_interval` column, `start_timestamp`/`end_timestamp` in unix seconds, `leaderboard_id`) and `rank_info` (rank point steps and rank loss protection shields). Rank badges are `tier * 10 + subrank`."
    )]
    async fn list_ranked_seasons(&self) -> CallToolResult {
        match self.assets.ranked_seasons().await {
            Ok(seasons) => success(&json!({
                "success": true,
                "seasonCount": seasons.len(),
                "seasons": seasons.as_slice(),
            })),
            Err(e) => assets_error("list_ranked_seasons", &e),
        }
    }

    #[tool(
        title = "List Patches",
        description = "List the game patches, newest first, from the official forum changelog (`forum`) and the Steam news feed (`steam`), with `title`, `link` and `pubDate` (when the post was published; a forum thread's is when it was last edited). Pass `link` to get the full notes of one patch instead."
    )]
    async fn list_patches(&self, Parameters(args): Parameters<ListPatchesArgs>) -> CallToolResult {
        let feed = match self.steam.fetch_combined_patch_feed().await {
            Ok(feed) => feed,
            Err(e) => return patches_error(&e),
        };
        let patches = patch_summaries(&feed);
        if let Some(link) = args.link {
            return match feed.iter().zip(patches).find(|(_, p)| p["link"] == link) {
                Some((item, mut patch)) => {
                    if let Some(patch) = patch.as_object_mut() {
                        patch.insert(
                            "content".to_owned(),
                            json!(match item {
                                FeedItem::Forum(p) => &p.content,
                                FeedItem::Steam(p) => &p.content,
                            }),
                        );
                    }
                    success(&patch)
                }
                None => lookup_not_found(format!("Patch not found: {link}")),
            };
        }
        let patches: Vec<_> = feed
            .iter()
            .zip(patches)
            .filter(|(item, _)| args.source.is_none_or(|s| s == patch_source(item)))
            .map(|(_, patch)| patch)
            .collect();
        success(&json!({ "success": true, "patchCount": patches.len(), "patches": patches }))
    }
}

/// Who sent the HTTP request a tool call came in.
async fn rate_limit_key(context: &RequestContext<RoleServer>) -> Option<RateLimitKey> {
    let mut parts = context
        .extensions
        .get::<axum::http::request::Parts>()?
        .clone();
    RateLimitKey::from_request_parts(&mut parts, &()).await.ok()
}

const fn patch_source(item: &FeedItem) -> PatchSource {
    match item {
        FeedItem::Forum(_) => PatchSource::Forum,
        FeedItem::Steam(_) => PatchSource::Steam,
    }
}

/// One summary per feed item, without the notes.
fn patch_summaries(feed: &[FeedItem]) -> Vec<Value> {
    feed.iter()
        .map(|item| {
            let (source, title, link) = match item {
                FeedItem::Forum(p) => ("forum", &p.title, &p.link),
                FeedItem::Steam(p) => ("steam", &p.title, &p.link),
            };
            json!({
                "source": source,
                "title": title.trim(),
                "pubDate": item.pub_date().to_utc(),
                "link": link,
            })
        })
        .collect()
}

fn patches_error(error: &impl core::fmt::Display) -> CallToolResult {
    warn!("MCP list_patches failed: {error}");
    CallToolResult::error(vec![ContentBlock::text(format!(
        "Error calling tool 'list_patches': failed to load the patch feed: {error}"
    ))])
}

/// One row of the `list_items` table. Every field is always written, so all summaries of a type
/// have the same primitive fields and TOON writes the list as a header plus one line per item.
#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct ItemSummary<'a> {
    id: u32,
    /// `None` for internal items, which have no localized name.
    name: Option<&'a str>,
    class_name: &'a str,
    #[serde(flatten)]
    upgrade: Option<UpgradeSummary>,
}

#[derive(Serialize)]
struct UpgradeSummary {
    slot: ItemSlotType,
    tier: u8,
    cost: Option<u32>,
    shopable: bool,
}

fn item_summary(item: &Item) -> ItemSummary<'_> {
    let (name, upgrade) = match item {
        Item::Ability(a) => (&a.name, None),
        Item::Weapon(w) => (&w.name, None),
        Item::Upgrade(u) => (
            &u.name,
            Some(UpgradeSummary {
                slot: u.item_slot_type,
                tier: u.item_tier,
                cost: u.cost,
                shopable: u.shopable,
            }),
        ),
    };
    ItemSummary {
        id: item.id(),
        // Internal items have no localized name; it falls back to the class name.
        name: (name != item.class_name()).then_some(name.as_str()),
        class_name: item.class_name(),
        upgrade,
    }
}

fn assets_error(tool: &str, error: &impl core::fmt::Display) -> CallToolResult {
    warn!("MCP {tool} failed: {error}");
    CallToolResult::error(vec![ContentBlock::text(format!(
        "Error calling tool '{tool}': failed to load game assets: {error}"
    ))])
}

fn lookup_not_found(error: String) -> CallToolResult {
    success(&ToolError {
        success: false,
        error,
        error_type: "NotFoundError".to_owned(),
    })
}

fn missing_scope(database: &str, schema: &str, allow_all_schemas: bool) -> Option<Missing> {
    if database != DATABASE {
        Some(Missing::Database)
    } else if schema != SCHEMA && !(allow_all_schemas && schema == "all") {
        Some(Missing::Schema)
    } else {
        None
    }
}

/// Every tool result is TOON (<https://toonformat.dev>): the same data model as JSON, with
/// arrays of uniform objects written as one header plus CSV-like rows, which costs clients
/// far fewer tokens than JSON.
pub(super) fn toon(value: &impl Serialize) -> String {
    toon_format::encode_default(value).unwrap_or_default()
}

fn success(value: &impl Serialize) -> CallToolResult {
    let text = toon(value);
    let mut result = CallToolResult::success(vec![ContentBlock::text(text.clone())]);
    result.structured_content = Some(json!({ "result": text }));
    result
}

fn query_error(error: String, error_type: String) -> CallToolResult {
    let text = toon(&ToolError {
        success: false,
        error,
        error_type,
    });
    CallToolResult::error(vec![ContentBlock::text(format!(
        "Error calling tool 'execute_query': {text}"
    ))])
}

fn not_ready() -> CallToolResult {
    success(&ToolError {
        success: false,
        error: QueryError::NotReady.to_string(),
        error_type: "NotReadyError".to_owned(),
    })
}

fn not_found(
    missing: Missing,
    database: String,
    schema: String,
    table: Option<String>,
) -> CallToolResult {
    let error = match missing {
        Missing::Database => format!("Database not found: {database}"),
        Missing::Schema => format!("Schema not found: {database}.{schema}"),
        Missing::Table => format!(
            "Table or view not found: {database}.{schema}.{}",
            table.as_deref().unwrap_or_default()
        ),
    };
    success(&NotFound {
        success: false,
        database,
        schema,
        table,
        error,
        error_type: "NotFoundError",
    })
}

/// `DuckDB` prefixes messages with their exception class ("Catalog Error: ..."), which the
/// previous server exposed as `errorType` (`CatalogException`).
fn describe_query_error(error: &QueryError) -> (String, String) {
    let QueryError::DuckDb(duckdb::Error::DuckDBFailure(_, Some(message))) = error else {
        let error_type = match error {
            QueryError::NotReady => "NotReadyError",
            QueryError::Timeout => "TimeoutError",
            QueryError::Busy => "BusyError",
            QueryError::Cancelled => "CancelledError",
            QueryError::Internal(_) => "InternalError",
            QueryError::NotReadOnly => "PermissionError",
            QueryError::MultipleStatements => "InvalidInputException",
            QueryError::DuckDb(_) => "DuckDBError",
        };
        return (error.to_string(), error_type.to_owned());
    };
    let error_type = message
        .split_once(':')
        .map(|(prefix, _)| prefix.trim())
        .filter(|prefix| prefix.len() < 40 && prefix.ends_with(" Error"))
        .map_or_else(
            || "DuckDBError".to_owned(),
            |prefix| {
                let class = prefix.trim_end_matches(" Error").replace(' ', "");
                format!("{class}Exception")
            },
        );
    (message.clone(), error_type)
}

#[cfg(test)]
mod tests {
    use chrono::DateTime;

    use super::*;
    use crate::services::steam::types::{ForumPatch, PatchCategory, PatchGuid, SteamNews};

    fn guid() -> PatchGuid {
        PatchGuid {
            is_perma_link: false,
            text: String::new(),
        }
    }

    fn forum(ts: i64) -> FeedItem {
        FeedItem::Forum(ForumPatch {
            title: "forum".into(),
            pub_date: DateTime::from_timestamp(ts, 0).unwrap().fixed_offset(),
            link: format!("forum/{ts}"),
            guid: guid(),
            category: PatchCategory {
                domain: String::new(),
                text: "Changelog".into(),
            },
            content: String::new(),
        })
    }

    fn steam(ts: i64) -> FeedItem {
        FeedItem::Steam(SteamNews {
            title: " steam ".into(),
            pub_date: DateTime::from_timestamp(ts, 0).unwrap().fixed_offset(),
            link: format!("steam/{ts}"),
            guid: guid(),
            content: String::new(),
        })
    }

    #[test]
    fn every_tool_is_read_only_with_a_toon_result() {
        let tools = TOOL_ROUTER.list_all();
        let names: Vec<_> = tools.iter().map(|t| t.name.as_ref()).collect();
        assert_eq!(
            names,
            [
                "execute_query",
                "list_columns",
                "list_databases",
                "list_heroes",
                "list_items",
                "list_patches",
                "list_ranked_seasons",
                "list_tables",
            ]
        );
        for tool in &tools {
            assert!(tool.title.is_some(), "{} has no title", tool.name);
            assert_eq!(
                tool.annotations.as_ref().unwrap().read_only_hint,
                Some(true)
            );
            assert_eq!(
                tool.output_schema.as_deref().unwrap()["required"],
                json!(["result"])
            );
        }
    }

    #[test]
    fn items_without_a_name_keep_the_table_form() {
        let upgrade = |name| ItemSummary {
            id: 1,
            name,
            class_name: "upgrade_x",
            upgrade: Some(UpgradeSummary {
                slot: ItemSlotType::Spirit,
                tier: 1,
                cost: None,
                shopable: true,
            }),
        };
        let text = toon(&json!({ "items": [upgrade(Some("X")), upgrade(None)] }));
        assert!(
            text.contains("items[2]{id,name,className,slot,tier,cost,shopable}:"),
            "{text}"
        );
    }

    #[test]
    fn patch_summaries_list_the_feed_as_published() {
        let summaries = patch_summaries(&[steam(400), forum(100)]);
        assert_eq!(
            summaries[0],
            json!({
                "source": "steam",
                "title": "steam",
                "pubDate": "1970-01-01T00:06:40Z",
                "link": "steam/400",
            })
        );
        assert_eq!(summaries[1]["pubDate"], "1970-01-01T00:01:40Z");
    }
}
