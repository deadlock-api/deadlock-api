//! Public `/v1/assets/items` JSON types. Field order matches the legacy
//! `/v2/items` output so existing clients keep working.

#![expect(
    clippy::large_enum_variant,
    clippy::struct_field_names,
    reason = "item variants and field names mirror the public `/v2/items` schema"
)]
#![cfg_attr(
    all(feature = "graphql", feature = "utoipa"),
    expect(
        clippy::same_name_method,
        reason = "`SimpleObject` derives resolvers named like fields that `ToSchema` also defines"
    )
)]

use indexmap::IndexMap;
use serde::{Deserialize, Serialize};
use strum::{Display, EnumString};

#[cfg(feature = "graphql")]
use crate::graphql::UInt32;
#[cfg(feature = "utoipa")]
use crate::versions::items::raw::BonusValue;
use crate::versions::items::raw::{
    DependantAbilities, RawAbilityUpgrade, RawAbilityUpgradePropertyUpgrade,
    RawCustomCrosshairSettings, RawItemPropertyScaleFunctionSubclass,
    RawItemWeaponInfoBulletSpeedCurve, RawItemWeaponInfoInner, RawWeaponInfoHorizontalRecoil,
    RawWeaponInfoVerticalRecoil,
};

#[derive(Debug, Clone, Copy, Serialize, EnumString, PartialEq, Eq)]
#[cfg_attr(feature = "utoipa", derive(utoipa::ToSchema))]
#[cfg_attr(feature = "graphql", derive(async_graphql::Enum))]
#[serde(rename_all = "snake_case")]
pub(crate) enum AbilityType {
    #[strum(serialize = "EAbilityType_Innate")]
    Innate,
    #[strum(serialize = "EAbilityType_Item")]
    Item,
    #[strum(serialize = "EAbilityType_Signature")]
    Signature,
    #[strum(serialize = "EAbilityType_Ultimate")]
    Ultimate,
    #[strum(serialize = "EAbilityType_Weapon")]
    Weapon,
    #[strum(serialize = "EAbilityType_Melee")]
    Melee,
    #[strum(serialize = "EAbilityType_Cosmetic")]
    Cosmetic,
    #[strum(serialize = "EAbilityType_Held")]
    Held,
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize, EnumString, PartialEq, Eq)]
#[cfg_attr(feature = "utoipa", derive(utoipa::ToSchema))]
#[cfg_attr(feature = "graphql", derive(async_graphql::Enum))]
#[serde(rename_all = "snake_case")]
pub enum ItemSlotType {
    #[strum(serialize = "EItemSlotType_WeaponMod")]
    Weapon,
    #[strum(serialize = "EItemSlotType_Tech")]
    #[serde(rename = "spirit")]
    Spirit,
    #[strum(serialize = "EItemSlotType_Armor")]
    #[serde(rename = "vitality")]
    Vitality,
}

#[derive(Debug, Clone, Copy, Serialize, EnumString, PartialEq, Eq)]
#[cfg_attr(feature = "utoipa", derive(utoipa::ToSchema))]
#[cfg_attr(feature = "graphql", derive(async_graphql::Enum))]
#[serde(rename_all = "snake_case")]
pub(crate) enum AbilityActivation {
    #[strum(serialize = "CITADEL_ABILITY_ACTIVATION_HOLD_TOGGLE")]
    HoldToggle,
    #[strum(serialize = "CITADEL_ABILITY_ACTIVATION_INSTANT_CAST")]
    InstantCast,
    #[strum(serialize = "CITADEL_ABILITY_ACTIVATION_ON_BUTTON_IS_DOWN")]
    OnButtonIsDown,
    #[strum(serialize = "CITADEL_ABILITY_ACTIVATION_PASSIVE")]
    Passive,
    #[strum(serialize = "CITADEL_ABILITY_ACTIVATION_PRESS")]
    Press,
    #[strum(serialize = "CITADEL_ABILITY_ACTIVATION_PRESS_TOGGLE")]
    PressToggle,
    #[strum(serialize = "CITADEL_ABILITY_ACTIVATION_INSTANT_CAST_TOGGLE")]
    InstantCastToggle,
}

#[derive(Debug, Clone, Copy, Serialize, EnumString, PartialEq, Eq)]
#[cfg_attr(feature = "utoipa", derive(utoipa::ToSchema))]
#[cfg_attr(feature = "graphql", derive(async_graphql::Enum))]
pub(crate) enum AbilityImbue {
    #[strum(serialize = "CITADEL_TARGET_ABILITY_BEHAVIOR_IMBUE_ACTIVE")]
    #[serde(rename = "imbue_active")]
    Active,
    #[strum(serialize = "CITADEL_TARGET_ABILITY_BEHAVIOR_IMBUE_ACTIVE_NON_ULT")]
    #[serde(rename = "imbue_active_non_ult")]
    ActiveNonUlt,
    #[strum(serialize = "CITADEL_TARGET_ABILITY_BEHAVIOR_IMBUE_MODIFIER_VALUE")]
    #[serde(rename = "imbue_modifier_value")]
    ModifierValue,
}

#[derive(Debug, Clone, Copy, Serialize, EnumString)]
#[cfg_attr(feature = "utoipa", derive(utoipa::ToSchema))]
#[serde(rename_all = "snake_case")]
pub(crate) enum AbilitySectionType {
    #[strum(serialize = "EArea_Innate")]
    Innate,
    #[strum(serialize = "EArea_Active")]
    Active,
    #[strum(serialize = "EArea_Passive")]
    Passive,
}

#[derive(Debug, Clone, Copy, Serialize, EnumString)]
#[cfg_attr(feature = "utoipa", derive(utoipa::ToSchema))]
pub(crate) enum StatsUsageFlag {
    ConditionallyApplied,
    ConditionallyEnemyApplied,
    IntrinsicallyProvidedInAbility,
    IntrinsicallyProvidedInModifier,
}

/// Discriminator for the `type` field on every item variant.
#[derive(Debug, Clone, Copy, Serialize, Deserialize, Display, PartialEq, Eq)]
#[cfg_attr(feature = "utoipa", derive(utoipa::ToSchema))]
#[cfg_attr(feature = "graphql", derive(async_graphql::Enum))]
#[cfg_attr(feature = "schemars", derive(schemars::JsonSchema))]
#[serde(rename_all = "lowercase")]
#[strum(serialize_all = "lowercase")]
#[cfg_attr(feature = "schemars", schemars(inline))]
pub enum ItemType {
    Ability,
    Weapon,
    Upgrade,
}

#[derive(Debug, Clone, Serialize)]
#[cfg_attr(feature = "utoipa", derive(utoipa::ToSchema))]
pub(crate) struct ItemProperty {
    /// Raw JSON value preserves the source distinction between numeric and
    /// stringly-typed bonuses (`"14.5"` vs `14.5`).
    #[serde(skip_serializing_if = "Option::is_none")]
    #[cfg_attr(feature = "utoipa", schema(value_type = Option<BonusValue>))]
    pub(crate) value: Option<serde_json::Value>,
    #[serde(skip_serializing_if = "Option::is_none")]
    #[cfg_attr(feature = "utoipa", schema(value_type = Option<BonusValue>))]
    pub(crate) street_brawl_value: Option<serde_json::Value>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(crate) can_set_token_override: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(crate) provided_property_type: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(crate) css_class: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(crate) usage_flags: Option<Vec<StatsUsageFlag>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(crate) negative_attribute: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(crate) disable_value: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(crate) loc_token_override: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(crate) display_units: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(crate) scale_function: Option<RawItemPropertyScaleFunctionSubclass>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(crate) prefix: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(crate) label: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(crate) postfix: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(crate) postvalue_label: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(crate) conditional: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(crate) icon: Option<String>,
    /// Raw `ABILITY_UPGRADE_BIT_*` flags the ability needs for this property
    /// to apply (e.g. `ABILITY_UPGRADE_BIT_TRAINED`, `ABILITY_UPGRADE_BIT_4`).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(crate) required_upgrade_bits: Option<Vec<String>>,
}

/// Broker ("City Never Sleeps", build 6711+) corruption data of an upgrade.
#[derive(Debug, Clone, Serialize)]
#[cfg_attr(feature = "utoipa", derive(utoipa::ToSchema))]
pub(crate) struct CorruptedItemInfo {
    /// Property bonuses the corrupted variant gains.
    pub(crate) property_upgrades: Vec<RawAbilityUpgradePropertyUpgrade>,
    /// Names of corrupted penalty definitions (`generic_data`) that can never
    /// roll on this item.
    pub(crate) excluded_penalties: Vec<String>,
}

#[derive(Debug, Clone, Serialize)]
#[cfg_attr(feature = "utoipa", derive(utoipa::ToSchema))]
pub(crate) struct UpgradeProperty {
    #[serde(flatten)]
    pub(crate) property: ItemProperty,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(crate) tooltip_section: Option<AbilitySectionType>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(crate) tooltip_is_elevated: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(crate) tooltip_is_important: Option<bool>,
}

#[derive(Debug, Clone, Serialize, Default)]
#[cfg_attr(feature = "utoipa", derive(utoipa::ToSchema))]
#[cfg_attr(feature = "graphql", derive(async_graphql::SimpleObject))]
#[cfg_attr(feature = "graphql", graphql(rename_fields = "snake_case"))]
pub(crate) struct AbilityDescription {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(crate) desc: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(crate) quip: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(crate) t1_desc: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(crate) t2_desc: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(crate) t3_desc: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(crate) active: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(crate) passive: Option<String>,
}

#[derive(Debug, Clone, Serialize, Default)]
#[cfg_attr(feature = "utoipa", derive(utoipa::ToSchema))]
#[cfg_attr(feature = "graphql", derive(async_graphql::SimpleObject))]
#[cfg_attr(feature = "graphql", graphql(rename_fields = "snake_case"))]
pub(crate) struct UpgradeDescription {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(crate) desc: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(crate) desc2: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(crate) active: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(crate) passive: Option<String>,
}

#[derive(Debug, Clone, Serialize)]
#[cfg_attr(feature = "utoipa", derive(utoipa::ToSchema))]
#[cfg_attr(feature = "graphql", derive(async_graphql::SimpleObject))]
#[cfg_attr(feature = "graphql", graphql(rename_fields = "snake_case"))]
pub(crate) struct AbilityVideos {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(crate) webm: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(crate) mp4: Option<String>,
}

#[derive(Debug, Clone, Serialize)]
#[cfg_attr(feature = "utoipa", derive(utoipa::ToSchema))]
pub(crate) struct TooltipDetailsBlockProperty {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(crate) requires_ability_upgrade: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(crate) show_property_value: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(crate) important_property: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(crate) status_effect_value: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(crate) status_effect_name: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(crate) important_property_icon: Option<String>,
}

#[derive(Debug, Clone, Serialize)]
#[cfg_attr(feature = "utoipa", derive(utoipa::ToSchema))]
pub(crate) struct TooltipDetailsBlock {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(crate) loc_string: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(crate) properties: Option<Vec<TooltipDetailsBlockProperty>>,
}

#[derive(Debug, Clone, Serialize)]
#[cfg_attr(feature = "utoipa", derive(utoipa::ToSchema))]
pub(crate) struct TooltipDetailsInfoSection {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(crate) loc_string: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(crate) property_upgrade_required: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(crate) properties_block: Option<Vec<TooltipDetailsBlock>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(crate) basic_properties: Option<Vec<String>>,
}

#[derive(Debug, Clone, Serialize)]
#[cfg_attr(feature = "utoipa", derive(utoipa::ToSchema))]
pub(crate) struct AbilityTooltipDetails {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(crate) info_sections: Option<Vec<TooltipDetailsInfoSection>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(crate) additional_header_properties: Option<Vec<String>>,
}

#[derive(Debug, Clone, Serialize)]
#[cfg_attr(feature = "utoipa", derive(utoipa::ToSchema))]
pub(crate) struct UpgradeTooltipImportantPropertyWithIcon {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(crate) name: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(crate) icon: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(crate) localized_name: Option<String>,
}

#[derive(Debug, Clone, Serialize)]
#[cfg_attr(feature = "utoipa", derive(utoipa::ToSchema))]
pub(crate) struct UpgradeTooltipSectionAttribute {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(crate) loc_string: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(crate) properties: Option<Vec<String>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(crate) elevated_properties: Option<Vec<String>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(crate) important_properties: Option<Vec<String>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(crate) important_properties_with_icon: Option<Vec<UpgradeTooltipImportantPropertyWithIcon>>,
}

#[derive(Debug, Clone, Serialize)]
#[cfg_attr(feature = "utoipa", derive(utoipa::ToSchema))]
pub(crate) struct UpgradeTooltipSection {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(crate) section_type: Option<AbilitySectionType>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(crate) section_attributes: Option<Vec<UpgradeTooltipSectionAttribute>>,
}

#[derive(Debug, Clone, Serialize)]
#[cfg_attr(feature = "utoipa", derive(utoipa::ToSchema))]
pub(crate) struct WeaponInfo {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(crate) can_zoom: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(crate) bullet_damage: Option<f64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(crate) bullet_gravity_scale: Option<f64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(crate) bullet_inherit_shooter_velocity_scale: Option<f64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(crate) bullet_lifetime: Option<f64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(crate) bullet_radius: Option<f64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(crate) bullet_radius_vs_world: Option<f64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(crate) bullet_reflect_amount: Option<f64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(crate) bullet_reflect_scale: Option<f64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(crate) bullet_whiz_distance: Option<f64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(crate) burst_shot_cooldown: Option<f64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(crate) crit_bonus_against_npcs: Option<f64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(crate) crit_bonus_end: Option<f64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(crate) crit_bonus_end_range: Option<f64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(crate) crit_bonus_start: Option<f64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(crate) crit_bonus_start_range: Option<f64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(crate) cycle_time: Option<f64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(crate) spins_up: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(crate) is_semi_auto: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(crate) semi_auto_cycle_rate: Option<f64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(crate) max_spin_cycle_time: Option<f64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(crate) spin_increase_rate: Option<f64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(crate) spin_decay_rate: Option<f64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(crate) build_up_rate: Option<f64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(crate) intra_burst_cycle_time: Option<f64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(crate) damage_falloff_bias: Option<f64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(crate) damage_falloff_end_range: Option<f64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(crate) damage_falloff_end_scale: Option<f64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(crate) damage_falloff_start_range: Option<f64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(crate) damage_falloff_start_scale: Option<f64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(crate) horizontal_punch: Option<f64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(crate) range: Option<f64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(crate) recoil_recovery_delay_factor: Option<f64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(crate) bullet_speed: Option<f64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(crate) recoil_recovery_speed: Option<f64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(crate) recoil_shot_index_recovery_time_factor: Option<f64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(crate) recoil_speed: Option<f64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(crate) reload_move_speed: Option<f64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(crate) scatter_yaw_scale: Option<f64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(crate) aiming_shot_spread_penalty: Option<serde_json::Value>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(crate) standing_shot_spread_penalty: Option<serde_json::Value>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(crate) shoot_move_speed_percent: Option<f64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(crate) shoot_spread_penalty_decay: Option<f64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(crate) shoot_spread_penalty_decay_delay: Option<f64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(crate) shoot_spread_penalty_per_shot: Option<f64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(crate) shooting_up_spread_penalty: Option<f64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(crate) vertical_punch: Option<f64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(crate) zoom_fov: Option<f64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(crate) zoom_move_speed_percent: Option<f64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(crate) bullets: Option<u32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(crate) reload_single_bullets_initial_delay: Option<f64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(crate) reload_single_bullets: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(crate) reload_single_bullets_allow_cancel: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(crate) burst_shot_count: Option<u32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(crate) clip_size: Option<u32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(crate) spread: Option<f64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(crate) standing_spread: Option<f64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(crate) low_ammo_indicator_threshold: Option<f64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(crate) recoil_seed: Option<f64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(crate) reload_duration: Option<f64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(crate) bullet_speed_curve: Option<RawItemWeaponInfoBulletSpeedCurve>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(crate) horizontal_recoil: Option<RawWeaponInfoHorizontalRecoil>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(crate) vertical_recoil: Option<RawWeaponInfoVerticalRecoil>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(crate) recycle_time: Option<f64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(crate) bullet_handler_type: Option<String>,
    // Computed fields, declared last to match the original serialization order.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(crate) shots_per_second: Option<f64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(crate) shots_per_second_with_reload: Option<f64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(crate) bullets_per_second: Option<f64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(crate) bullets_per_second_with_reload: Option<f64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(crate) damage_per_second: Option<f64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(crate) damage_per_second_with_reload: Option<f64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(crate) damage_per_shot: Option<f64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(crate) damage_per_magazine: Option<f64>,
}

#[derive(Debug, Clone, Serialize)]
#[cfg_attr(feature = "utoipa", derive(utoipa::ToSchema))]
#[cfg_attr(feature = "graphql", derive(async_graphql::SimpleObject))]
#[cfg_attr(feature = "graphql", graphql(complex, rename_fields = "snake_case"))]
pub struct Ability {
    #[cfg_attr(feature = "graphql", graphql(skip))]
    pub(crate) id: u32,
    pub(crate) class_name: String,
    pub name: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(crate) start_trained: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(crate) image: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(crate) image_webp: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(crate) hero: Option<u32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(crate) heroes: Option<Vec<u32>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(crate) update_time: Option<i64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    #[cfg_attr(feature = "utoipa", schema(value_type = Option<std::collections::HashMap<String, ItemProperty>>))]
    #[cfg_attr(feature = "graphql", graphql(skip))]
    pub(crate) properties: Option<IndexMap<String, ItemProperty>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    #[cfg_attr(feature = "graphql", graphql(skip))]
    pub(crate) weapon_info: Option<RawItemWeaponInfoInner>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(crate) grant_ammo_on_cast: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(crate) behaviours: Option<Vec<String>>,
    pub(crate) description: AbilityDescription,
    #[serde(skip_serializing_if = "Option::is_none")]
    #[cfg_attr(feature = "graphql", graphql(skip))]
    pub(crate) tooltip_details: Option<AbilityTooltipDetails>,
    #[serde(skip_serializing_if = "Option::is_none")]
    #[cfg_attr(feature = "graphql", graphql(skip))]
    pub(crate) upgrades: Option<Vec<RawAbilityUpgrade>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(crate) ability_type: Option<AbilityType>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(crate) boss_damage_scale: Option<f64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(crate) dependant_abilities: Option<Vec<String>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(crate) videos: Option<AbilityVideos>,
    /// Abilities this one depends on. Entries whose ability has no data are left out.
    #[serde(skip_serializing_if = "Option::is_none")]
    #[cfg_attr(feature = "utoipa", schema(value_type = Option<std::collections::HashMap<String, DependantAbilities>>))]
    #[cfg_attr(feature = "graphql", graphql(skip))]
    pub(crate) dependent_abilities: Option<IndexMap<String, DependantAbilities>>,
}

#[cfg(feature = "graphql")]
#[async_graphql::ComplexObject(rename_fields = "snake_case")]
impl Ability {
    async fn id(&self) -> UInt32 {
        UInt32(self.id)
    }
    #[graphql(name = "type")]
    async fn item_type(&self) -> ItemType {
        ItemType::Ability
    }
    async fn properties(&self) -> async_graphql::Json<Option<IndexMap<String, ItemProperty>>> {
        async_graphql::Json(self.properties.clone())
    }
    async fn weapon_info(&self) -> async_graphql::Json<Option<RawItemWeaponInfoInner>> {
        async_graphql::Json(self.weapon_info.clone())
    }
    async fn tooltip_details(&self) -> async_graphql::Json<Option<AbilityTooltipDetails>> {
        async_graphql::Json(self.tooltip_details.clone())
    }
    async fn upgrades(&self) -> async_graphql::Json<Option<Vec<RawAbilityUpgrade>>> {
        async_graphql::Json(self.upgrades.clone())
    }
    async fn dependent_abilities(
        &self,
    ) -> async_graphql::Json<Option<IndexMap<String, DependantAbilities>>> {
        async_graphql::Json(self.dependent_abilities.clone())
    }
}

#[derive(Debug, Clone, Serialize)]
#[cfg_attr(feature = "utoipa", derive(utoipa::ToSchema))]
#[cfg_attr(feature = "graphql", derive(async_graphql::SimpleObject))]
#[cfg_attr(feature = "graphql", graphql(complex, rename_fields = "snake_case"))]
pub struct Weapon {
    #[cfg_attr(feature = "graphql", graphql(skip))]
    pub(crate) id: u32,
    pub(crate) class_name: String,
    pub name: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(crate) start_trained: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(crate) image: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(crate) image_webp: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(crate) hero: Option<u32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(crate) heroes: Option<Vec<u32>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(crate) update_time: Option<i64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    #[cfg_attr(feature = "utoipa", schema(value_type = Option<std::collections::HashMap<String, ItemProperty>>))]
    #[cfg_attr(feature = "graphql", graphql(skip))]
    pub(crate) properties: Option<IndexMap<String, ItemProperty>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    #[cfg_attr(feature = "graphql", graphql(skip))]
    pub(crate) weapon_info: Option<WeaponInfo>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(crate) crosshair_css_class: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(crate) use_custom_crosshair_settings: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    #[cfg_attr(feature = "graphql", graphql(skip))]
    pub(crate) custom_crosshair_settings: Option<RawCustomCrosshairSettings>,
}

#[cfg(feature = "graphql")]
#[async_graphql::ComplexObject(rename_fields = "snake_case")]
impl Weapon {
    async fn id(&self) -> UInt32 {
        UInt32(self.id)
    }
    #[graphql(name = "type")]
    async fn item_type(&self) -> ItemType {
        ItemType::Weapon
    }
    async fn properties(&self) -> async_graphql::Json<Option<IndexMap<String, ItemProperty>>> {
        async_graphql::Json(self.properties.clone())
    }
    async fn weapon_info(&self) -> async_graphql::Json<Option<WeaponInfo>> {
        async_graphql::Json(self.weapon_info.clone())
    }
    async fn custom_crosshair_settings(
        &self,
    ) -> async_graphql::Json<Option<RawCustomCrosshairSettings>> {
        async_graphql::Json(self.custom_crosshair_settings.clone())
    }
}

#[derive(Debug, Clone, Serialize)]
#[cfg_attr(feature = "utoipa", derive(utoipa::ToSchema))]
#[cfg_attr(feature = "graphql", derive(async_graphql::SimpleObject))]
#[cfg_attr(feature = "graphql", graphql(complex, rename_fields = "snake_case"))]
pub struct Upgrade {
    #[cfg_attr(feature = "graphql", graphql(skip))]
    pub(crate) id: u32,
    pub(crate) class_name: String,
    pub name: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(crate) start_trained: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(crate) image: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(crate) image_webp: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(crate) hero: Option<u32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(crate) heroes: Option<Vec<u32>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(crate) update_time: Option<i64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    #[cfg_attr(feature = "graphql", graphql(skip))]
    pub(crate) weapon_info: Option<RawItemWeaponInfoInner>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(crate) shop_image: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(crate) shop_image_webp: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(crate) shop_image_small: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(crate) shop_image_small_webp: Option<String>,
    pub item_slot_type: ItemSlotType,
    pub item_tier: u8,
    #[serde(skip_serializing_if = "Option::is_none")]
    #[cfg_attr(feature = "utoipa", schema(value_type = Option<std::collections::HashMap<String, UpgradeProperty>>))]
    #[cfg_attr(feature = "graphql", graphql(skip))]
    pub(crate) properties: Option<IndexMap<String, UpgradeProperty>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(crate) disabled: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(crate) description: Option<UpgradeDescription>,
    pub(crate) activation: AbilityActivation,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(crate) imbue: Option<AbilityImbue>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(crate) component_items: Option<Vec<String>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    #[cfg_attr(feature = "graphql", graphql(skip))]
    pub(crate) tooltip_sections: Option<Vec<UpgradeTooltipSection>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    #[cfg_attr(feature = "graphql", graphql(skip))]
    pub(crate) upgrades: Option<Vec<RawAbilityUpgrade>>,
    pub(crate) is_active_item: bool,
    pub shopable: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub cost: Option<u32>,
    /// Present on upgrades the Broker can corrupt (build 6711+).
    #[serde(skip_serializing_if = "Option::is_none")]
    #[cfg_attr(feature = "graphql", graphql(skip))]
    pub(crate) corrupted_info: Option<CorruptedItemInfo>,
    /// Extra shop filters (`snake_case` `EShopFilter*` names, e.g. `status_grounded`)
    /// this item shows up under, beyond those derived from its stats.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(crate) shop_filters: Option<Vec<String>>,
    /// Shop filters (`snake_case` `EShopFilter*` names) this item is hidden from
    /// even though its stats would match them.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(crate) disabled_shop_filters: Option<Vec<String>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(crate) shop_version: Option<i64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(crate) disable_item_target: Option<String>,
}

#[cfg(feature = "graphql")]
#[async_graphql::ComplexObject(rename_fields = "snake_case")]
impl Upgrade {
    async fn id(&self) -> UInt32 {
        UInt32(self.id)
    }
    #[graphql(name = "type")]
    async fn item_type(&self) -> ItemType {
        ItemType::Upgrade
    }
    async fn weapon_info(&self) -> async_graphql::Json<Option<RawItemWeaponInfoInner>> {
        async_graphql::Json(self.weapon_info.clone())
    }
    async fn properties(&self) -> async_graphql::Json<Option<IndexMap<String, UpgradeProperty>>> {
        async_graphql::Json(self.properties.clone())
    }
    async fn tooltip_sections(&self) -> async_graphql::Json<Option<Vec<UpgradeTooltipSection>>> {
        async_graphql::Json(self.tooltip_sections.clone())
    }
    async fn upgrades(&self) -> async_graphql::Json<Option<Vec<RawAbilityUpgrade>>> {
        async_graphql::Json(self.upgrades.clone())
    }
    async fn corrupted_info(&self) -> async_graphql::Json<Option<CorruptedItemInfo>> {
        async_graphql::Json(self.corrupted_info.clone())
    }
}

impl Upgrade {
    /// Class names of the items this upgrade is built from (empty if none).
    #[must_use]
    pub fn component_class_names(&self) -> &[String] {
        self.component_items.as_deref().unwrap_or_default()
    }
}

#[derive(Debug, Clone, Serialize)]
#[cfg_attr(feature = "utoipa", derive(utoipa::ToSchema))]
#[cfg_attr(feature = "graphql", derive(async_graphql::Union))]
#[cfg_attr(feature = "graphql", graphql(name = "AssetItem"))]
#[serde(tag = "type", rename_all = "lowercase")]
pub enum Item {
    Ability(Ability),
    Weapon(Weapon),
    Upgrade(Upgrade),
}

impl Item {
    #[must_use]
    pub const fn id(&self) -> u32 {
        match self {
            Self::Ability(a) => a.id,
            Self::Weapon(w) => w.id,
            Self::Upgrade(u) => u.id,
        }
    }
    #[must_use]
    pub fn class_name(&self) -> &str {
        match self {
            Self::Ability(a) => &a.class_name,
            Self::Weapon(w) => &w.class_name,
            Self::Upgrade(u) => &u.class_name,
        }
    }
    #[must_use]
    pub fn heroes(&self) -> Option<&[u32]> {
        match self {
            Self::Ability(a) => a.heroes.as_deref(),
            Self::Weapon(w) => w.heroes.as_deref(),
            Self::Upgrade(u) => u.heroes.as_deref(),
        }
    }
    #[must_use]
    pub const fn item_type(&self) -> ItemType {
        match self {
            Self::Ability(_) => ItemType::Ability,
            Self::Weapon(_) => ItemType::Weapon,
            Self::Upgrade(_) => ItemType::Upgrade,
        }
    }
}
