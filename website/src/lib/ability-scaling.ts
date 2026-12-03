/**
 * An ability's numbers at a point in a build: the damage values and cooldown of its tooltip at the tier the skill order
 * has reached, grown by the spirit power the build has then. Each damage value is `base + spirit power × coefficient`,
 * as the assets' `scale_function_tech_damage` gives it; each upgrade tier adds to the base or the coefficient, or
 * multiplies one of them. What the values do in a fight (a tick, a stack, a proc) is the ability's own: they are shown
 * as the game names them, not summed.
 */

export interface AbilityValue {
  key: string;
  /** The tooltip's name for it ("Damage", "Damage Per Second"). */
  label: string;
  /** Its unit, as the tooltip prints it after the number ("%"), if any. */
  postfix: string;
  base: number;
  /** Damage per point of spirit power. */
  scale: number;
}

export interface AbilityUpgrade {
  key: string;
  kind: "add" | "addScale" | "multiply" | "multiplyScale";
  bonus: number;
}

export interface AbilityScaling {
  id: number;
  name: string;
  /** Seconds, before cooldown reduction; null for an ability without one. */
  cooldown: number | null;
  values: AbilityValue[];
  /** What each upgrade tier (1 to 3) changes. */
  tiers: AbilityUpgrade[][];
}

const COOLDOWN = "AbilityCooldown";

const numberOf = (value: unknown): number | null => {
  const parsed = typeof value === "number" ? value : typeof value === "string" ? Number.parseFloat(value) : Number.NaN;
  return Number.isFinite(parsed) ? parsed : null;
};
const record = (value: unknown): Record<string, unknown> =>
  typeof value === "object" && value !== null ? (value as Record<string, unknown>) : {};

/** The damage values and cooldown of an ability item of the assets, and what its upgrades change of them. */
export function abilityScalingFrom(ability: unknown): AbilityScaling | null {
  const item = record(ability);
  const id = numberOf(item.id);
  if (id == null) return null;
  const values: AbilityValue[] = [];
  let cooldown: number | null = null;
  for (const [key, raw] of Object.entries(record(item.properties))) {
    const property = record(raw);
    if (key === COOLDOWN) {
      const seconds = numberOf(property.value);
      cooldown = seconds != null && seconds > 0 ? seconds : null;
      continue;
    }
    const scaleFunction = record(property.scale_function);
    if (scaleFunction.class_name !== "scale_function_tech_damage") continue;
    values.push({
      key,
      label: typeof property.label === "string" && property.label ? property.label : key,
      postfix: typeof property.postfix === "string" ? property.postfix : "",
      base: numberOf(property.value) ?? 0,
      scale: numberOf(scaleFunction.stat_scale) ?? 0,
    });
  }
  const known = new Set([COOLDOWN, ...values.map((v) => v.key)]);
  const tiers = (Array.isArray(item.upgrades) ? item.upgrades : []).map((tier): AbilityUpgrade[] => {
    const upgrades = record(tier).property_upgrades;
    return (Array.isArray(upgrades) ? upgrades : []).flatMap((raw): AbilityUpgrade[] => {
      const upgrade = record(raw);
      const key = typeof upgrade.name === "string" ? upgrade.name : "";
      const bonus = numberOf(upgrade.bonus);
      if (!known.has(key) || bonus == null) return [];
      // A scale bound to another stat (weapon damage, range) is not spirit power's: left out.
      const filter = upgrade.scale_stat_filter;
      if (filter != null && filter !== "ETechPower") return [];
      const kind =
        upgrade.upgrade_type === "EAddToScale"
          ? "addScale"
          : upgrade.upgrade_type === "EMultiplyScale"
            ? "multiplyScale"
            : upgrade.upgrade_type === "EMultiplyBase"
              ? "multiply"
              : "add";
      return [{ key, kind, bonus }];
    });
  });
  return { id, name: typeof item.name === "string" ? item.name : "", cooldown, values, tiers };
}

/**
 * The tier each ability has reached at `t` seconds: null while locked, 0 once unlocked, up to 3. The skill order spends
 * a point per entry: an ability's first entry unlocks it, each later one buys its next tier.
 */
export function abilityTiersAt(skills: readonly { abilityId: number; at: number }[], t: number): Map<number, number> {
  const tiers = new Map<number, number>();
  for (const skill of skills) {
    if (skill.at > t) continue;
    const tier = tiers.get(skill.abilityId);
    tiers.set(skill.abilityId, tier == null ? 0 : Math.min(3, tier + 1));
  }
  return tiers;
}

export interface AbilityAt {
  cooldown: number | null;
  values: { key: string; label: string; postfix: string; value: number }[];
}

/**
 * The ability's numbers at `tier` with `spiritPower`; the cooldown less `cooldownReductionPercent`. Values that are 0
 * there (a damage that only an upgrade adds) are left out.
 */
export function abilityAt(
  ability: AbilityScaling,
  tier: number,
  spiritPower: number,
  cooldownReductionPercent: number,
): AbilityAt {
  const upgrades = ability.tiers.slice(0, Math.max(0, tier)).flat();
  const apply = (key: string, base: number, scale: number) => {
    let b = base;
    let s = scale;
    for (const upgrade of upgrades) {
      if (upgrade.key !== key) continue;
      if (upgrade.kind === "add") b += upgrade.bonus;
      else if (upgrade.kind === "addScale") s += upgrade.bonus;
      else if (upgrade.kind === "multiply") b *= upgrade.bonus;
      else s *= upgrade.bonus;
    }
    return { base: b, scale: s };
  };
  const cooldownBase = ability.cooldown == null ? null : apply(COOLDOWN, ability.cooldown, 0).base;
  return {
    cooldown:
      cooldownBase == null || cooldownBase <= 0 ? null : cooldownBase * Math.max(0, 1 - cooldownReductionPercent / 100),
    values: ability.values.flatMap((v) => {
      const { base, scale } = apply(v.key, v.base, v.scale);
      const value = base + spiritPower * scale;
      return value === 0 ? [] : [{ key: v.key, label: v.label, postfix: v.postfix, value }];
    }),
  };
}
