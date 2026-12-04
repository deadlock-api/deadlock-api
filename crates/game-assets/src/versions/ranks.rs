//! `/v1/assets/ranks` data layer — build per-version rank metadata.

#![cfg_attr(
    all(feature = "graphql", feature = "utoipa"),
    expect(
        clippy::same_name_method,
        reason = "`SimpleObject` derives resolvers named like fields that `ToSchema` also defines"
    )
)]

use std::collections::HashMap;
use std::sync::Arc;

use cached::macros::cached;
use object_store::aws::AmazonS3;
use serde::Serialize;

use crate::versions::common::IMAGE_BASE_URL;
use crate::versions::error::AssetsError;
use crate::versions::localization;

const NUM_TIERS: u32 = 12;

const RANK_COLORS: [&str; NUM_TIERS as usize] = [
    "#333333", "#6A3E1E", "#882355", "#5C6DAB", "#719C47", "#DDA326", "#EE4F57", "#B47FEB",
    "#955138", "#7C7C7C", "#C39751", "#5CE9A9",
];

/// Image URLs for a single rank tier, all of them the game's own artwork on the assets bucket.
///
/// Field declaration order is load-bearing: it sets the JSON key order, which is stable across
/// versions of this API.
#[derive(Debug, Serialize, Clone, Default)]
#[cfg_attr(feature = "utoipa", derive(utoipa::ToSchema))]
#[cfg_attr(feature = "graphql", derive(async_graphql::SimpleObject))]
#[cfg_attr(feature = "graphql", graphql(rename_fields = "snake_case"))]
pub struct RankImages {
    /// The tier badge without a division numeral.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub large: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub large_webp: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub chalk: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub chalk_webp: Option<String>,
    /// The game's own badge for each division, with its I-VI numeral, at full size.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub large_subrank1: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub large_subrank1_webp: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub large_subrank2: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub large_subrank2_webp: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub large_subrank3: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub large_subrank3_webp: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub large_subrank4: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub large_subrank4_webp: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub large_subrank5: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub large_subrank5_webp: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub large_subrank6: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub large_subrank6_webp: Option<String>,
    /// The tier badge without a division numeral, at the size the game shows in lists.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub small: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub small_webp: Option<String>,
    /// The game's own badge for each division, at the size the game shows in lists (150x113).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub small_subrank1: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub small_subrank1_webp: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub small_subrank2: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub small_subrank2_webp: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub small_subrank3: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub small_subrank3_webp: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub small_subrank4: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub small_subrank4_webp: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub small_subrank5: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub small_subrank5_webp: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub small_subrank6: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub small_subrank6_webp: Option<String>,
    /// Same as the `large_subrank*` fields.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub subrank1: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub subrank1_webp: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub subrank2: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub subrank2_webp: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub subrank3: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub subrank3_webp: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub subrank4: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub subrank4_webp: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub subrank5: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub subrank5_webp: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub subrank6: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub subrank6_webp: Option<String>,
}

impl RankImages {
    fn from_tier(tier: u32) -> Self {
        // `panorama/images/ranked/badges/rankNN_{lg,sm,chalk}`
        let badge = |size: &str, ext: &str| {
            Some(format!("{IMAGE_BASE_URL}/ranks/rank{tier:02}_{size}.{ext}"))
        };
        // Tier 0 has neither a chalk variant nor divisions, only a plain badge.
        if tier == 0 {
            return Self {
                large: badge("lg", "png"),
                large_webp: badge("lg", "webp"),
                small: badge("sm", "png"),
                small_webp: badge("sm", "webp"),
                ..Self::default()
            };
        }

        // `panorama/images/ranked/badges/rankN/badge_{lg,sm}_subrankM`: the badge with the
        // division numeral already on it.
        let division = |size: &str, n: u32, ext: &str| {
            Some(format!(
                "{IMAGE_BASE_URL}/ranks/rank{tier}/badge_{size}_subrank{n}.{ext}"
            ))
        };
        Self {
            large: badge("lg", "png"),
            large_webp: badge("lg", "webp"),
            chalk: badge("chalk", "png"),
            chalk_webp: badge("chalk", "webp"),
            large_subrank1: division("lg", 1, "png"),
            large_subrank1_webp: division("lg", 1, "webp"),
            large_subrank2: division("lg", 2, "png"),
            large_subrank2_webp: division("lg", 2, "webp"),
            large_subrank3: division("lg", 3, "png"),
            large_subrank3_webp: division("lg", 3, "webp"),
            large_subrank4: division("lg", 4, "png"),
            large_subrank4_webp: division("lg", 4, "webp"),
            large_subrank5: division("lg", 5, "png"),
            large_subrank5_webp: division("lg", 5, "webp"),
            large_subrank6: division("lg", 6, "png"),
            large_subrank6_webp: division("lg", 6, "webp"),
            small: badge("sm", "png"),
            small_webp: badge("sm", "webp"),
            small_subrank1: division("sm", 1, "png"),
            small_subrank1_webp: division("sm", 1, "webp"),
            small_subrank2: division("sm", 2, "png"),
            small_subrank2_webp: division("sm", 2, "webp"),
            small_subrank3: division("sm", 3, "png"),
            small_subrank3_webp: division("sm", 3, "webp"),
            small_subrank4: division("sm", 4, "png"),
            small_subrank4_webp: division("sm", 4, "webp"),
            small_subrank5: division("sm", 5, "png"),
            small_subrank5_webp: division("sm", 5, "webp"),
            small_subrank6: division("sm", 6, "png"),
            small_subrank6_webp: division("sm", 6, "webp"),
            subrank1: division("lg", 1, "png"),
            subrank1_webp: division("lg", 1, "webp"),
            subrank2: division("lg", 2, "png"),
            subrank2_webp: division("lg", 2, "webp"),
            subrank3: division("lg", 3, "png"),
            subrank3_webp: division("lg", 3, "webp"),
            subrank4: division("lg", 4, "png"),
            subrank4_webp: division("lg", 4, "webp"),
            subrank5: division("lg", 5, "png"),
            subrank5_webp: division("lg", 5, "webp"),
            subrank6: division("lg", 6, "png"),
            subrank6_webp: division("lg", 6, "webp"),
        }
    }

    /// The full-size badge for a division (1-6), or the plain tier badge for division 0.
    #[must_use]
    pub fn large_division(&self, division: u32, webp: bool) -> Option<&str> {
        let (png, webp_url) = match division {
            0 => (&self.large, &self.large_webp),
            1 => (&self.large_subrank1, &self.large_subrank1_webp),
            2 => (&self.large_subrank2, &self.large_subrank2_webp),
            3 => (&self.large_subrank3, &self.large_subrank3_webp),
            4 => (&self.large_subrank4, &self.large_subrank4_webp),
            5 => (&self.large_subrank5, &self.large_subrank5_webp),
            6 => (&self.large_subrank6, &self.large_subrank6_webp),
            _ => return None,
        };
        if webp { webp_url } else { png }.as_deref()
    }
}

#[derive(Debug, Serialize, Clone)]
#[cfg_attr(feature = "utoipa", derive(utoipa::ToSchema))]
#[cfg_attr(feature = "graphql", derive(async_graphql::SimpleObject))]
#[cfg_attr(feature = "graphql", graphql(complex, rename_fields = "snake_case"))]
pub struct Rank {
    pub tier: u32,
    pub name: String,
    pub images: RankImages,
    #[cfg_attr(feature = "graphql", graphql(skip))]
    pub color: &'static str,
}

#[cfg(feature = "graphql")]
#[async_graphql::ComplexObject(rename_fields = "snake_case")]
impl Rank {
    async fn color(&self) -> &'static str {
        self.color
    }
}

/// Rank names moved from `Citadel_ranks_rank{tier}` to `Citadel_ranks_{tier}`,
/// and the renaming shifted tiers (Ritualist 5 -> 6, Emissary 6 -> 7), so the
/// old key is only a valid answer once the new key is absent for every
/// language — i.e. on builds from before the rename. Non-english files
/// translate only tiers 0 and 9-11 under the new key, hence the english step.
fn rank_name(
    loc: &HashMap<String, String>,
    english: &HashMap<String, String>,
    tier: u32,
) -> String {
    let new_key = format!("Citadel_ranks_{tier}");
    loc.get(&new_key)
        .or_else(|| english.get(&new_key))
        .or_else(|| loc.get(&format!("Citadel_ranks_rank{tier}")))
        .map_or_default(|s| s.trim().to_owned())
}

pub(crate) fn build_ranks(
    loc: &HashMap<String, String>,
    english: &HashMap<String, String>,
) -> Vec<Rank> {
    RANK_COLORS
        .into_iter()
        .zip(0..NUM_TIERS)
        .map(|(color, tier)| Rank {
            tier,
            name: rank_name(loc, english, tier),
            images: RankImages::from_tier(tier),
            color,
        })
        .collect()
}

#[cached(
    max_size = 64,
    ttl_secs = 86400,
    convert = r#"{ (version, language.to_owned()) }"#,
    key = "(u32, String)"
)]
pub async fn fetch_ranks(
    r2: &AmazonS3,
    version: u32,
    language: &str,
) -> Result<Arc<Vec<Rank>>, AssetsError> {
    let loc = localization::fetch_localization(r2, version, language).await?;
    let english = if language == "english" {
        Arc::clone(&loc)
    } else {
        localization::fetch_localization(r2, version, "english").await?
    };
    Ok(Arc::new(build_ranks(&loc, &english)))
}

#[cfg(test)]
mod tests {
    use super::*;
    use keyvalues::localization as kv1;

    fn loc_from_fixture(file: &str) -> HashMap<String, String> {
        let manifest = env!("CARGO_MANIFEST_DIR");
        let src = std::fs::read_to_string(format!(
            "{manifest}/../keyvalues/src/localization_fixtures/{file}"
        ))
        .expect("loc fixture");
        kv1::parse(&src)
            .expect("loc parses")
            .tokens
            .into_iter()
            .map(|(k, v)| (k.into_owned(), v.into_owned()))
            .collect()
    }

    fn english_loc() -> HashMap<String, String> {
        loc_from_fixture("citadel_main_english.txt")
    }

    #[test]
    fn snapshot_ranks_english() {
        let english = english_loc();
        let ranks = build_ranks(&english, &english);
        insta::with_settings!(
            { snapshot_path => "ranks_snapshots", prepend_module_to_snapshot => false },
            { insta::assert_json_snapshot!("ranks_english", ranks); }
        );
    }

    #[test]
    fn snapshot_ranks_russian() {
        let ranks = build_ranks(
            &loc_from_fixture("citadel_main_russian.txt"),
            &english_loc(),
        );
        insta::with_settings!(
            { snapshot_path => "ranks_snapshots", prepend_module_to_snapshot => false },
            { insta::assert_json_snapshot!("ranks_russian", ranks); }
        );
    }

    #[test]
    fn untranslated_tier_falls_back_to_english_not_to_the_old_key() {
        let ranks = build_ranks(
            &loc_from_fixture("citadel_main_russian.txt"),
            &english_loc(),
        );
        assert_eq!(ranks[3].name, "Acolyte");
        assert_eq!(ranks[9].name, "Фантом");
    }

    #[test]
    fn pre_rename_build_uses_the_old_key() {
        let old: HashMap<String, String> = (0..NUM_TIERS)
            .map(|tier| (format!("Citadel_ranks_rank{tier}"), format!("tier{tier}")))
            .collect();
        let ranks = build_ranks(&old, &old);
        assert_eq!(ranks[3].name, "tier3");
    }

    #[test]
    fn tier_zero_omits_chalk() {
        let ranks = build_ranks(&english_loc(), &english_loc());
        let r0 = &ranks[0];
        assert!(r0.images.large.is_some() && r0.images.large_webp.is_some());
        assert!(r0.images.chalk.is_none() && r0.images.chalk_webp.is_none());
    }

    #[test]
    fn divisions_point_at_the_game_badges() {
        let ranks = build_ranks(&english_loc(), &english_loc());
        let r11 = &ranks[11];
        assert!(
            r11.images
                .small_subrank3_webp
                .as_ref()
                .unwrap()
                .ends_with("/ranks/rank11/badge_sm_subrank3.webp")
        );
        assert_eq!(
            r11.images.large_division(2, false),
            Some(
                "https://assets-bucket.deadlock-api.com/assets-api-res/images/ranks/rank11/badge_lg_subrank2.png"
            )
        );
        assert_eq!(r11.images.large_division(7, false), None);
        assert_eq!(ranks[0].images.large_division(1, false), None);
    }

    #[test]
    fn non_zero_tier_is_zero_padded_and_has_chalk() {
        let ranks = build_ranks(&english_loc(), &english_loc());
        let r3 = &ranks[3];
        assert!(
            r3.images
                .large
                .as_ref()
                .unwrap()
                .ends_with("/ranks/rank03_lg.png")
        );
        assert!(
            r3.images
                .chalk_webp
                .as_ref()
                .unwrap()
                .ends_with("/ranks/rank03_chalk.webp")
        );
    }
}
