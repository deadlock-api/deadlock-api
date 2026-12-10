mod cost;
mod download;
mod format;
mod job;
mod live_query;
mod schema;
mod status;
mod submit;
mod worker;

use core::time::Duration;

use md5::{Digest as _, Md5};
use serde::{Deserialize, Serialize};
use strum::IntoStaticStr;
use utoipa::{OpenApi, ToSchema};
use utoipa_axum::router::OpenApiRouter;
use utoipa_axum::routes;

pub(crate) use worker::DemoQueryQueue;

use crate::context::AppState;
use crate::middleware::cache::CacheControlLayer;

#[derive(
    Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize, ToSchema, IntoStaticStr,
)]
#[serde(rename_all = "lowercase")]
#[strum(serialize_all = "lowercase")]
pub(crate) enum OutputFormat {
    /// Apache Parquet. Handles the full Arrow type set; recommended.
    #[default]
    Parquet,
    /// Newline-delimited JSON. Convenient, but cannot represent every column type.
    Ndjson,
}

impl OutputFormat {
    pub(crate) fn extension(self) -> &'static str {
        self.into()
    }

    /// Suffix of the uploaded object. NDJSON is zstd-compressed on upload; Parquet
    /// already compresses internally and is stored as-is.
    pub(crate) const fn object_extension(self) -> &'static str {
        match self {
            Self::Parquet => "parquet",
            Self::Ndjson => "ndjson.zst",
        }
    }
}

/// Stable id for a `(match_id, queries, format)` job. Doubles as the R2 object key prefix, so
/// identical submissions coalesce and reuse a cached result. A single query keeps the id it had
/// before jobs could run several, so those results stay cached.
fn job_id(match_id: u64, queries: &[String], format: OutputFormat) -> String {
    let mut hasher = Md5::new();
    hasher.update(match_id.to_le_bytes());
    hasher.update([0]);
    if let [query] = queries {
        hasher.update(query.as_bytes());
    } else {
        // Length-prefixed, so no split of the same text into queries hashes alike.
        hasher.update(b"multi");
        for query in queries {
            hasher.update((query.len() as u64).to_le_bytes());
            hasher.update(query.as_bytes());
        }
    }
    hasher.update([0]);
    hasher.update(format.extension().as_bytes());
    hex::encode(hasher.finalize())
}

#[derive(OpenApi)]
#[openapi(tags((name = "Demo", description = "
Query and inspect match demo files: discover the queryable schema and run SQL extractions
over a demo's entity and event tables.
")))]
struct ApiDoc;

pub(super) fn router() -> OpenApiRouter<AppState> {
    OpenApiRouter::with_openapi(ApiDoc::openapi())
        .merge(
            OpenApiRouter::new()
                .routes(routes!(schema::schema))
                .layer(CacheControlLayer::new(Duration::from_hours(24))),
        )
        .routes(routes!(submit::submit))
        .routes(routes!(status::status))
        .routes(routes!(live_query::live_query))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn queries(qs: &[&str]) -> Vec<String> {
        qs.iter().map(|&q| q.to_owned()).collect()
    }

    #[test]
    fn single_query_job_id_is_unchanged() {
        // md5(match_id LE ‖ 0 ‖ query ‖ 0 ‖ format), the id single-query jobs always had.
        let mut hasher = Md5::new();
        hasher.update(1_u64.to_le_bytes());
        hasher.update(b"\0SELECT 1\0parquet");
        assert_eq!(
            job_id(1, &queries(&["SELECT 1"]), OutputFormat::Parquet),
            hex::encode(hasher.finalize())
        );
    }

    #[test]
    fn multi_query_job_ids_are_distinct() {
        let a = job_id(
            1,
            &queries(&["SELECT 1", "SELECT 2"]),
            OutputFormat::Parquet,
        );
        assert_ne!(
            a,
            job_id(
                1,
                &queries(&["SELECT 2", "SELECT 1"]),
                OutputFormat::Parquet
            )
        );
        assert_ne!(
            a,
            job_id(1, &queries(&["SELECT 1SELECT 2"]), OutputFormat::Parquet)
        );
        assert_ne!(
            a,
            job_id(1, &queries(&["SELECT 1", "SELECT 2"]), OutputFormat::Ndjson)
        );
        assert_ne!(
            a,
            job_id(
                2,
                &queries(&["SELECT 1", "SELECT 2"]),
                OutputFormat::Parquet
            )
        );
    }
}
