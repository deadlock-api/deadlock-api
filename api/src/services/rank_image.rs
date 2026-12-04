//! Rank badge images, served from the game's own artwork on the assets bucket. Each division
//! (`badge_lg_subrank1`..`6` under `panorama/images/ranked/badges/rankN/`) ships with its I-VI
//! numeral already on it.

use core::time::Duration;

use axum::body::Bytes;
use axum::http::StatusCode;
use cached::macros::cached;
use serde::Deserialize;
use utoipa::ToSchema;

use crate::context::AppState;
use crate::error::{APIError, APIResult};

/// There are only 67 badges per format and they change only when a new asset build lands.
pub(crate) const CACHE_TTL: Duration = Duration::from_hours(24);

#[derive(Debug, Default, Clone, Copy, PartialEq, Eq, Hash, Deserialize, ToSchema)]
#[serde(rename_all = "lowercase")]
pub(crate) enum RankImageFormat {
    #[default]
    Png,
    Webp,
}

impl RankImageFormat {
    pub(crate) const fn content_type(self) -> &'static str {
        match self {
            Self::Png => "image/png",
            Self::Webp => "image/webp",
        }
    }
}

#[derive(Debug, Default, Clone, Copy, PartialEq, Eq, Hash, Deserialize, utoipa::IntoParams)]
pub(crate) struct RankImageQuery {
    /// Image format. Defaults to `png`. Supported: `png`, `webp`.
    #[serde(default)]
    #[param(inline)]
    pub(crate) format: RankImageFormat,
}

/// The full-size badge for `badge` (`tier * 10 + division`): the division's badge, or the plain
/// tier badge for division 0 (Obscurus and players still in placement).
pub(crate) async fn fetch_badge_image(
    state: &AppState,
    badge: u32,
    format: RankImageFormat,
) -> APIResult<Bytes> {
    let image_url = badge_image_url(state, badge, format).await?;
    download_badge_image(&state.http_client, &image_url).await
}

/// The assets bucket URL of the full-size badge for `badge`, see [`fetch_badge_image`].
pub(crate) async fn badge_image_url(
    state: &AppState,
    badge: u32,
    format: RankImageFormat,
) -> APIResult<String> {
    let (tier, division) = (badge / 10, badge % 10);

    let ranks = state
        .assets_client
        .ranks()
        .await
        .map_err(|e| APIError::internal(format!("Failed to fetch ranks: {e}")))?;
    ranks
        .iter()
        .find(|r| r.tier == tier)
        .and_then(|r| {
            r.images
                .large_division(division, format == RankImageFormat::Webp)
        })
        .map(str::to_owned)
        .ok_or_else(|| {
            APIError::status_msg(StatusCode::NOT_FOUND, "No image available for the rank.")
        })
}

/// Badge artwork only changes with a new asset build, and the URL changes with it.
#[cached(
    ttl_secs = 86400,
    key = "String",
    convert = "{ image_url.to_owned() }",
    result_fallback = true
)]
async fn download_badge_image(
    http_client: &reqwest::Client,
    image_url: &str,
) -> Result<Bytes, APIError> {
    let response = http_client
        .get(image_url)
        .send()
        .await
        .map_err(|e| APIError::internal(format!("Failed to fetch rank image: {e}")))?;

    if !response.status().is_success() {
        return Err(APIError::internal(format!(
            "Rank image request failed with status {}",
            response.status()
        )));
    }

    response
        .bytes()
        .await
        .map_err(|e| APIError::internal(format!("Failed to read rank image bytes: {e}")))
}
