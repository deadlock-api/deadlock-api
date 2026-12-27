#![expect(
    clippy::unused_async_trait_impl,
    reason = "fires on the async fns the `async_graphql::Enum` derive generates"
)]

use serde::Deserialize;
use sqlx::QueryBuilder;
use strum::Display;
use utoipa::{IntoParams, ToSchema};

use crate::utils::types::SortDirectionDesc;

fn default_limit() -> Option<u32> {
    100.into()
}

#[derive(
    Debug, Clone, Copy, Deserialize, ToSchema, Default, Display, PartialEq, Eq, async_graphql::Enum,
)]
#[serde(rename_all = "snake_case")]
#[strum(serialize_all = "snake_case")]
#[graphql(name = "OrderByHeroBuild")]
pub enum BuildsSearchQuerySortBy {
    /// Sort by the number of weekly favorites.
    WeeklyFavorites,
    /// Sort by the number of all-time favorites.
    #[default]
    Favorites,
    /// Sort by the number of weekly ignores. (currently always 0)
    Ignores,
    /// Sort by the number of weekly reports. (currently always 0)
    Reports,
    /// Sort by the last time the build was updated.
    UpdatedAt,
    /// Sort by the time the build was published.
    PublishedAt,
    /// Sort by the build version.
    Version,
}

#[derive(
    Debug, Clone, Copy, Deserialize, ToSchema, Default, Display, PartialEq, Eq, async_graphql::Enum,
)]
pub enum BuildLanguage {
    #[default]
    English = 0,
    German = 1,
    French = 2,
    Italian = 3,
    Korean = 4,
    SpanishSpain = 5,
    ChineseSimplified = 6,
    Russian = 8,
    Thai = 9,
    Japanese = 10,
    PortuguesePortugal = 11,
    Polish = 12,
    Czech = 19,
    Turkish = 21,
    PortugueseBrazil = 22,
    Ukrainian = 25,
    SpanishLatinAmerica = 26,
    Vietnamese = 27,
}

#[derive(Debug, Clone, Deserialize, IntoParams)]
#[into_params(style = Form, parameter_in = Query)]
#[serde(rename_all = "snake_case")]
pub(crate) struct BuildsSearchQuery {
    /// Filter builds based on their `last_updated` time (Unix timestamp).
    pub(crate) min_unix_timestamp: Option<i64>,
    /// Filter builds based on their `last_updated` time (Unix timestamp).
    pub(crate) max_unix_timestamp: Option<i64>,
    /// Filter builds based on their published time (Unix timestamp).
    pub(crate) min_published_unix_timestamp: Option<i64>,
    /// Filter builds based on their published time (Unix timestamp).
    pub(crate) max_published_unix_timestamp: Option<i64>,
    /// The field to sort the builds by.
    #[serde(default)]
    #[param(inline)]
    pub(crate) sort_by: BuildsSearchQuerySortBy,
    /// The index of the first build to return.
    pub(crate) start: Option<u32>,
    /// The maximum number of builds to return.
    #[serde(default = "default_limit")]
    #[param(inline, default = 100)]
    pub(crate) limit: Option<u32>,
    /// The direction to sort the builds in.
    #[serde(default)]
    #[param(inline)]
    pub(crate) sort_direction: SortDirectionDesc,
    /// Search for builds with a name containing this string.
    pub(crate) search_name: Option<String>,
    /// Search for builds with a description containing this string.
    pub(crate) search_description: Option<String>,
    /// Only return the latest version of each build. The filters do not pick the version: a build
    /// whose latest version fails them is left out.
    pub(crate) only_latest: Option<bool>,
    /// Filter builds by language.
    #[deprecated(since = "0.1.0")]
    pub(crate) language: Option<u32>,
    /// Filter builds by language.
    #[serde(default)]
    #[param(inline)]
    pub(crate) build_language: Option<BuildLanguage>,
    /// Filter builds by ID.
    pub(crate) build_id: Option<u32>,
    /// Filter builds by version.
    pub(crate) version: Option<u32>,
    /// Filter builds by hero ID. See more: <https://api.deadlock-api.com/v1/assets/heroes>
    pub(crate) hero_id: Option<u32>,
    /// Filter builds by tag.
    pub(crate) tag: Option<u32>,
    /// Filter builds by rollup category.
    pub(crate) rollup_category: Option<u32>,
    /// The author's `SteamID3`
    #[serde(default, deserialize_with = "steam_id::de::account_id_option")]
    pub(crate) author_id: Option<u32>,
}

impl Default for BuildsSearchQuery {
    fn default() -> Self {
        Self {
            start: None,
            limit: Some(100),
            sort_by: BuildsSearchQuerySortBy::Favorites,
            sort_direction: SortDirectionDesc::Desc,
            search_name: None,
            search_description: None,
            only_latest: None,
            #[expect(deprecated, reason = "reads the deprecated legacy query parameters")]
            language: None,
            build_language: None,
            build_id: None,
            version: None,
            hero_id: None,
            rollup_category: None,
            author_id: None,
            min_unix_timestamp: None,
            max_unix_timestamp: None,
            min_published_unix_timestamp: None,
            max_published_unix_timestamp: None,
            tag: None,
        }
    }
}

/// A case-insensitive "contains" `LIKE` pattern for `text`, matching `%` and `_` literally.
/// The `Query` extractor has already percent-decoded `text`; `\` is Postgres' default `LIKE`
/// escape character.
fn like_contains(text: &str) -> String {
    let mut pattern = String::with_capacity(text.len().saturating_add(2));
    pattern.push('%');
    for c in text.to_lowercase().chars() {
        if matches!(c, '\\' | '%' | '_') {
            pattern.push('\\');
        }
        pattern.push(c);
    }
    pattern.push('%');
    pattern
}

/// The search query. The free-text searches are bound as parameters; everything
/// else is a number or a fixed keyword.
pub(crate) fn search_query(params: &BuildsSearchQuery) -> QueryBuilder<sqlx::Postgres> {
    let mut query_builder: QueryBuilder<sqlx::Postgres> = QueryBuilder::default();
    // With `only_latest`, the latest-version check sits between the sort and the `LIMIT`, so
    // Postgres sorts every matching row, `data` included (~870 B each), before dropping the
    // older versions: 1.2 s and 190 MB of temp files for 80 rows of a 60-day window. Picking the
    // page by key first sorts only the keys; `data` is read for the page alone (0.7 s, 6.5 MB).
    let keys_first = params.only_latest.unwrap_or_default() && params.limit.is_some();
    query_builder.push(if keys_first {
        " SELECT data AS builds FROM hero_builds WHERE (hero, build_id, version) IN \
         (SELECT hero, build_id, version FROM hero_builds WHERE TRUE"
    } else {
        " SELECT data AS builds FROM hero_builds WHERE TRUE"
    });
    if let Some(tag) = params.tag {
        query_builder.push(format_args!(" AND data->'hero_build'->'tags' @> '{tag}'"));
    }
    if let Some(search_name) = &params.search_name {
        query_builder.push(" AND lower(data->'hero_build'->>'name') LIKE ");
        query_builder.push_bind(like_contains(search_name));
    }
    if let Some(search_description) = &params.search_description {
        query_builder.push(" AND lower(data->'hero_build'->>'description') LIKE ");
        query_builder.push_bind(like_contains(search_description));
    }
    #[expect(deprecated, reason = "reads the deprecated legacy query parameters")]
    let language = params.language;
    for (condition, value) in [
        (" AND language = ", language),
        (" AND language = ", params.build_language.map(|l| l as u32)),
        (" AND build_id = ", params.build_id),
        (" AND version = ", params.version),
        (" AND hero = ", params.hero_id),
        (" AND author_id = ", params.author_id),
        (" AND rollup_category = ", params.rollup_category),
    ] {
        if let Some(value) = value {
            query_builder.push(condition).push(value);
        }
    }
    for (condition, timestamp) in [
        (" AND updated_at >= ", params.min_unix_timestamp),
        (" AND updated_at <= ", params.max_unix_timestamp),
        (" AND published_at >= ", params.min_published_unix_timestamp),
        (" AND published_at <= ", params.max_published_unix_timestamp),
    ] {
        if let Some(timestamp) = timestamp {
            query_builder
                .push(condition)
                .push(format_args!("to_timestamp({timestamp})"));
        }
    }
    if params.only_latest.unwrap_or_default() {
        // Latest among all versions of the build, not among those the filters above kept.
        query_builder.push(
            " AND NOT EXISTS (SELECT 1 FROM hero_builds newer WHERE newer.hero = hero_builds.hero \
             AND newer.build_id = hero_builds.build_id AND newer.version > hero_builds.version)",
        );
    }
    push_order_by(&mut query_builder, params);
    if let Some(limit) = params.limit {
        query_builder.push(" LIMIT ").push(limit);
    }
    if let Some(start) = params.start {
        query_builder.push(" OFFSET ").push(start);
    }
    if keys_first {
        query_builder.push(")");
        push_order_by(&mut query_builder, params);
    }
    query_builder
}

fn push_order_by(query_builder: &mut QueryBuilder<sqlx::Postgres>, params: &BuildsSearchQuery) {
    query_builder.push(" ORDER BY ");
    query_builder.push(params.sort_by.to_string().to_lowercase());
    query_builder.push(" ");
    query_builder.push(params.sort_direction.to_string().to_lowercase());
    query_builder.push(" NULLS ");
    query_builder.push(if params.sort_direction == SortDirectionDesc::Desc {
        "LAST"
    } else {
        "FIRST"
    });
}
#[cfg(test)]
mod tests {
    use super::*;

    fn sql_query(params: &BuildsSearchQuery) -> String {
        search_query(params).into_string()
    }

    #[test]
    fn test_default_values() {
        let query = BuildsSearchQuery::default();

        assert_eq!(query.start, None);
        assert_eq!(query.limit, Some(100));
        assert_eq!(query.sort_by.to_string(), "favorites");
        assert_eq!(query.sort_direction.to_string(), "desc");
        assert_eq!(query.search_name, None);
        assert_eq!(query.search_description, None);
        assert_eq!(query.only_latest, None);
        assert_eq!(query.build_language, None);
        assert_eq!(query.build_id, None);
        assert_eq!(query.version, None);
        assert_eq!(query.hero_id, None);
        assert_eq!(query.author_id, None);
        assert_eq!(query.tag, None);

        let sql = sql_query(&query);
        assert_eq!(
            sql,
            " SELECT data AS builds FROM hero_builds WHERE TRUE ORDER BY favorites desc NULLS \
             LAST LIMIT 100"
        );
    }

    #[test]
    fn test_search_name() {
        let query = BuildsSearchQuery {
            search_name: Some("Tank Build".to_owned()),
            ..Default::default()
        };

        let sql = sql_query(&query);
        assert_eq!(
            sql,
            " SELECT data AS builds FROM hero_builds WHERE TRUE AND \
             lower(data->'hero_build'->>'name') LIKE $1 ORDER BY favorites desc NULLS LAST LIMIT \
             100"
        );
    }

    #[test]
    fn test_only_latest_ignores_filters_when_picking_the_version() {
        let query = BuildsSearchQuery {
            search_name: Some("10k".to_owned()),
            only_latest: Some(true),
            ..Default::default()
        };

        let sql = sql_query(&query);
        assert_eq!(
            sql,
            " SELECT data AS builds FROM hero_builds WHERE (hero, build_id, version) IN (SELECT \
             hero, build_id, version FROM hero_builds WHERE TRUE AND \
             lower(data->'hero_build'->>'name') LIKE $1 AND NOT EXISTS (SELECT 1 FROM hero_builds \
             newer WHERE newer.hero = hero_builds.hero AND newer.build_id = hero_builds.build_id \
             AND newer.version > hero_builds.version) ORDER BY favorites desc NULLS LAST LIMIT \
             100) ORDER BY favorites desc NULLS LAST"
        );
    }

    #[test]
    fn test_only_latest_page_offset_stays_inside() {
        let query = BuildsSearchQuery {
            only_latest: Some(true),
            limit: Some(80),
            start: Some(160),
            ..Default::default()
        };

        let sql = sql_query(&query);
        assert!(sql.ends_with(
            "ORDER BY favorites desc NULLS LAST LIMIT 80 OFFSET 160) ORDER BY favorites desc \
             NULLS LAST"
        ));
    }

    #[test]
    fn test_only_latest_without_limit_keeps_the_plain_query() {
        let query = BuildsSearchQuery {
            only_latest: Some(true),
            limit: None,
            ..Default::default()
        };

        let sql = sql_query(&query);
        assert!(
            sql.starts_with(" SELECT data AS builds FROM hero_builds WHERE TRUE AND NOT EXISTS")
        );
        assert!(sql.ends_with("ORDER BY favorites desc NULLS LAST"));
    }

    #[test]
    fn test_search_text_is_bound_not_inlined() {
        let query = BuildsSearchQuery {
            search_name: Some("x' OR '1'='1".to_owned()),
            search_description: Some("y'; --".to_owned()),
            ..Default::default()
        };

        let sql = sql_query(&query);
        assert!(!sql.contains("OR '1'"));
        assert!(!sql.contains("--"));
    }

    #[test]
    fn test_like_contains_escapes_wildcards() {
        assert_eq!(like_contains("Tank Build"), "%tank build%");
        assert_eq!(like_contains("100%_\\x"), "%100\\%\\_\\\\x%");
        // Already decoded by the extractor: a literal `%41` stays `%41`.
        assert_eq!(like_contains("%41"), "%\\%41%");
    }

    #[test]
    fn test_tag() {
        let query = BuildsSearchQuery {
            tag: Some(1),
            ..Default::default()
        };

        let sql = sql_query(&query);
        assert_eq!(
            sql,
            " SELECT data AS builds FROM hero_builds WHERE TRUE AND data->'hero_build'->'tags' @> \
             '1' ORDER BY favorites desc NULLS LAST LIMIT 100"
        );
    }

    #[test]
    fn test_search_name_case_insensitive() {
        let query = BuildsSearchQuery {
            search_name: Some("TANK BUILD".to_owned()),
            ..Default::default()
        };

        let sql = sql_query(&query);
        assert_eq!(
            sql,
            " SELECT data AS builds FROM hero_builds WHERE TRUE AND \
             lower(data->'hero_build'->>'name') LIKE $1 ORDER BY favorites desc NULLS LAST LIMIT \
             100"
        );
    }

    #[test]
    fn test_search_description() {
        let query = BuildsSearchQuery {
            search_description: Some("strength items".to_owned()),
            ..Default::default()
        };

        let sql = sql_query(&query);
        assert_eq!(
            sql,
            " SELECT data AS builds FROM hero_builds WHERE TRUE AND \
             lower(data->'hero_build'->>'description') LIKE $1 ORDER BY favorites desc NULLS LAST \
             LIMIT 100"
        );
    }

    #[test]
    fn test_language_filter() {
        let query = BuildsSearchQuery {
            build_language: Some(BuildLanguage::German),
            ..Default::default()
        };

        let sql = sql_query(&query);
        assert_eq!(
            sql,
            " SELECT data AS builds FROM hero_builds WHERE TRUE AND language = 1 ORDER BY \
             favorites desc NULLS LAST LIMIT 100"
        );
    }

    #[test]
    fn test_build_id_filter() {
        let query = BuildsSearchQuery {
            build_id: Some(12345),
            ..Default::default()
        };

        let sql = sql_query(&query);
        assert_eq!(
            sql,
            " SELECT data AS builds FROM hero_builds WHERE TRUE AND build_id = 12345 ORDER BY \
             favorites desc NULLS LAST LIMIT 100"
        );
    }

    #[test]
    fn test_version_filter() {
        let query = BuildsSearchQuery {
            version: Some(2),
            ..Default::default()
        };

        let sql = sql_query(&query);
        assert_eq!(
            sql,
            " SELECT data AS builds FROM hero_builds WHERE TRUE AND version = 2 ORDER BY \
             favorites desc NULLS LAST LIMIT 100"
        );
    }

    #[test]
    fn test_hero_id_filter() {
        let query = BuildsSearchQuery {
            hero_id: Some(23),
            ..Default::default()
        };

        let sql = sql_query(&query);
        assert_eq!(
            sql,
            " SELECT data AS builds FROM hero_builds WHERE TRUE AND hero = 23 ORDER BY favorites \
             desc NULLS LAST LIMIT 100"
        );
    }

    #[test]
    fn test_author_id_filter() {
        let query = BuildsSearchQuery {
            author_id: Some(74963221),
            ..Default::default()
        };

        let sql = sql_query(&query);
        assert_eq!(
            sql,
            " SELECT data AS builds FROM hero_builds WHERE TRUE AND author_id = 74963221 ORDER BY \
             favorites desc NULLS LAST LIMIT 100"
        );
    }

    #[test]
    fn test_sort_by_favorites() {
        let query = BuildsSearchQuery {
            sort_by: BuildsSearchQuerySortBy::Favorites,
            ..Default::default()
        };

        let sql = sql_query(&query);
        assert_eq!(
            sql,
            " SELECT data AS builds FROM hero_builds WHERE TRUE ORDER BY favorites desc NULLS \
             LAST LIMIT 100"
        );
    }

    #[test]
    fn test_sort_by_ignores() {
        let query = BuildsSearchQuery {
            sort_by: BuildsSearchQuerySortBy::Ignores,
            ..Default::default()
        };

        let sql = sql_query(&query);
        assert_eq!(
            sql,
            " SELECT data AS builds FROM hero_builds WHERE TRUE ORDER BY ignores desc NULLS LAST \
             LIMIT 100"
        );
    }

    #[test]
    fn test_sort_by_reports() {
        let query = BuildsSearchQuery {
            sort_by: BuildsSearchQuerySortBy::Reports,
            ..Default::default()
        };

        let sql = sql_query(&query);
        assert_eq!(
            sql,
            " SELECT data AS builds FROM hero_builds WHERE TRUE ORDER BY reports desc NULLS LAST \
             LIMIT 100"
        );
    }

    #[test]
    fn test_sort_by_updated_at() {
        let query = BuildsSearchQuery {
            sort_by: BuildsSearchQuerySortBy::UpdatedAt,
            ..Default::default()
        };

        let sql = sql_query(&query);
        assert_eq!(
            sql,
            " SELECT data AS builds FROM hero_builds WHERE TRUE ORDER BY updated_at desc NULLS \
             LAST LIMIT 100"
        );
    }

    #[test]
    fn test_sort_by_published_at() {
        let query = BuildsSearchQuery {
            sort_by: BuildsSearchQuerySortBy::PublishedAt,
            ..Default::default()
        };

        let sql = sql_query(&query);
        assert_eq!(
            sql,
            " SELECT data AS builds FROM hero_builds WHERE TRUE ORDER BY published_at desc NULLS \
             LAST LIMIT 100"
        );
    }

    #[test]
    fn test_sort_by_version() {
        let query = BuildsSearchQuery {
            sort_by: BuildsSearchQuerySortBy::Version,
            ..Default::default()
        };

        let sql = sql_query(&query);
        assert_eq!(
            sql,
            " SELECT data AS builds FROM hero_builds WHERE TRUE ORDER BY version desc NULLS LAST \
             LIMIT 100"
        );
    }

    #[test]
    fn test_sort_direction_desc() {
        let query = BuildsSearchQuery {
            sort_direction: SortDirectionDesc::Desc,
            ..Default::default()
        };

        let sql = sql_query(&query);
        assert_eq!(
            sql,
            " SELECT data AS builds FROM hero_builds WHERE TRUE ORDER BY favorites desc NULLS \
             LAST LIMIT 100"
        );
    }

    #[test]
    fn test_sort_direction_asc() {
        let query = BuildsSearchQuery {
            sort_direction: SortDirectionDesc::Asc,
            ..Default::default()
        };

        let sql = sql_query(&query);
        assert_eq!(
            sql,
            " SELECT data AS builds FROM hero_builds WHERE TRUE ORDER BY favorites asc NULLS \
             FIRST LIMIT 100"
        );
    }

    #[test]
    fn test_custom_limit() {
        let query = BuildsSearchQuery {
            limit: Some(50),
            ..Default::default()
        };

        let sql = sql_query(&query);
        assert_eq!(
            sql,
            " SELECT data AS builds FROM hero_builds WHERE TRUE ORDER BY favorites desc NULLS \
             LAST LIMIT 50"
        );
    }

    #[test]
    fn test_start_offset() {
        let query = BuildsSearchQuery {
            start: Some(10),
            ..Default::default()
        };

        let sql = sql_query(&query);
        assert_eq!(
            sql,
            " SELECT data AS builds FROM hero_builds WHERE TRUE ORDER BY favorites desc NULLS \
             LAST LIMIT 100 OFFSET 10"
        );
    }

    #[test]
    fn test_combined_filters() {
        let query = BuildsSearchQuery {
            search_name: Some("Tank".to_owned()),
            hero_id: Some(42),
            sort_by: BuildsSearchQuerySortBy::UpdatedAt,
            sort_direction: SortDirectionDesc::Asc,
            limit: Some(25),
            start: Some(5),
            ..Default::default()
        };

        let sql = sql_query(&query);
        assert_eq!(
            sql,
            " SELECT data AS builds FROM hero_builds WHERE TRUE AND \
             lower(data->'hero_build'->>'name') LIKE $1 AND hero = 42 ORDER BY updated_at asc \
             NULLS FIRST LIMIT 25 OFFSET 5"
        );
    }

    #[test]
    fn test_multiple_search_conditions() {
        let query = BuildsSearchQuery {
            search_name: Some("Tank".to_owned()),
            search_description: Some("Strength".to_owned()),
            ..Default::default()
        };

        let sql = sql_query(&query);
        assert_eq!(
            sql,
            " SELECT data AS builds FROM hero_builds WHERE TRUE AND \
             lower(data->'hero_build'->>'name') LIKE $1 AND \
             lower(data->'hero_build'->>'description') LIKE $2 ORDER BY favorites desc NULLS LAST \
             LIMIT 100"
        );
    }

    #[test]
    fn test_no_limit_specified() {
        let query = BuildsSearchQuery {
            limit: None,
            ..Default::default()
        };

        let sql = sql_query(&query);
        assert_eq!(
            sql,
            " SELECT data AS builds FROM hero_builds WHERE TRUE ORDER BY favorites desc NULLS \
             LAST"
        );
    }

    #[test]
    fn test_min_unix_timestamp() {
        let query = BuildsSearchQuery {
            min_unix_timestamp: Some(1672531200),
            ..Default::default()
        };

        let sql = sql_query(&query);
        assert_eq!(
            sql,
            " SELECT data AS builds FROM hero_builds WHERE TRUE AND updated_at >= \
             to_timestamp(1672531200) ORDER BY favorites desc NULLS LAST LIMIT 100"
        );
    }

    #[test]
    fn test_max_unix_timestamp() {
        let query = BuildsSearchQuery {
            max_unix_timestamp: Some(1675209599),
            ..Default::default()
        };

        let sql = sql_query(&query);
        assert_eq!(
            sql,
            " SELECT data AS builds FROM hero_builds WHERE TRUE AND updated_at <= \
             to_timestamp(1675209599) ORDER BY favorites desc NULLS LAST LIMIT 100"
        );
    }

    #[test]
    fn test_min_published_unix_timestamp() {
        let query = BuildsSearchQuery {
            min_published_unix_timestamp: Some(1672531200),
            ..Default::default()
        };

        let sql = sql_query(&query);
        assert_eq!(
            sql,
            " SELECT data AS builds FROM hero_builds WHERE TRUE AND published_at >= \
             to_timestamp(1672531200) ORDER BY favorites desc NULLS LAST LIMIT 100"
        );
    }

    #[test]
    fn test_max_published_unix_timestamp() {
        let query = BuildsSearchQuery {
            max_published_unix_timestamp: Some(1675209599),
            ..Default::default()
        };

        let sql = sql_query(&query);
        assert_eq!(
            sql,
            " SELECT data AS builds FROM hero_builds WHERE TRUE AND published_at <= \
             to_timestamp(1675209599) ORDER BY favorites desc NULLS LAST LIMIT 100"
        );
    }
}
