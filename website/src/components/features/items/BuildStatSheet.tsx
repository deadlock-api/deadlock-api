import { useQuery } from "@tanstack/react-query";
import { ChevronLeft, ChevronRight, Gauge } from "lucide-react";
import { useMemo } from "react";
import { CartesianGrid, Line, LineChart, XAxis, YAxis } from "recharts";

import { AbilityImage } from "~/components/domain/assets/AbilityImage";
import { ItemCell } from "~/components/domain/assets/ItemCell";
import { ChartLegend, ChartLegendItem } from "~/components/patterns/charts/ChartLegend";
import { ChartSurface } from "~/components/patterns/charts/ChartSurface";
import { CHART_COLOR, CHART_GRID, CHART_X_AXIS, CHART_Y_AXIS } from "~/components/patterns/charts/theme";
import { Panel, PanelBody, PanelHeader } from "~/components/patterns/panel/Panel";
import { EmptyState } from "~/components/patterns/states/EmptyState";
import { ErrorState } from "~/components/patterns/states/ErrorState";
import { LoadingState } from "~/components/patterns/states/LoadingState";
import { Button } from "~/components/ui/button";
import { Delta } from "~/components/ui/delta";
import { Heading } from "~/components/ui/heading";
import { KeyValue, KeyValueList } from "~/components/ui/key-value";
import { NoValue } from "~/components/ui/no-value";
import { abilityAt, abilityTiersAt } from "~/lib/ability-scaling";
import {
  damageOverTime,
  heldAt,
  type HeroStatBase,
  type ItemEffects,
  type Purchase,
  type ShopSlot,
  type StatSheet,
  statSheet,
} from "~/lib/hero-stat-sheet";
import { formatClock } from "~/lib/stat-format";
import type { Polarity } from "~/lib/tone";
import {
  heroAbilityScalingQueryOptions,
  heroStatBaseQueryOptions,
  itemEffectsQueryOptions,
  itemUpgradesQueryOptions,
} from "~/queries/asset-queries";

import { type BuildEconomyData, compactSouls } from "./BuildEconomy";

/** The gun chart's span, in seconds: long enough to show a reload for nearly every gun. */
const FIRE_SECONDS = 15;
const FIRE_TICKS = [0, 3, 6, 9, 12, 15];
const NO_EFFECTS: ItemEffects = {};
const NO_SKILLS: readonly { abilityId: number; at: number }[] = [];
const TIER_NAMES = ["Unlocked", "Tier 1", "Tier 2", "Tier 3"] as const;

const NUMBER_FORMATS = new Map<number, Intl.NumberFormat>();
/** A fixed locale, so the server and the browser print the same digits. */
function formatNumber(value: number, digits = 0): string {
  let format = NUMBER_FORMATS.get(digits);
  if (!format) {
    format = new Intl.NumberFormat("en-US", { minimumFractionDigits: digits, maximumFractionDigits: digits });
    NUMBER_FORMATS.set(digits, format);
  }
  return format.format(value);
}

interface Row {
  label: string;
  value: (sheet: StatSheet) => number | null;
  /** Decimals shown. */
  digits?: number;
  /** `percent`: the value is a fraction (0.3 is 30%); `points`: a value already in percent (+23%). */
  kind?: "number" | "percent" | "points";
  unit?: string;
  /** Whether a rise is good: a longer reload is not. */
  polarity?: Polarity;
}

const WEAPON_ROWS: Row[] = [
  { label: "Bullet damage", value: (s) => s.weapon?.bulletDamage ?? null, digits: 1 },
  { label: "Weapon damage", value: (s) => s.weapon?.weaponDamagePercent ?? null, kind: "points" },
  { label: "Fire rate", value: (s) => s.weapon?.fireRatePercent ?? null, kind: "points" },
  { label: "Ammo", value: (s) => s.weapon?.clip ?? null },
  {
    label: "Reload time",
    value: (s) => s.weapon?.reloadTime ?? null,
    digits: 2,
    unit: "s",
    polarity: "lower-is-better",
  },
  { label: "DPS", value: (s) => s.weapon?.dps ?? null },
  { label: "DPS with reloads", value: (s) => s.weapon?.sustainedDps ?? null },
  { label: "Bullet lifesteal", value: (s) => s.bulletLifesteal, kind: "percent" },
];
const VITALITY_ROWS: Row[] = [
  { label: "Max health", value: (s) => s.maxHealth },
  { label: "Health regen", value: (s) => s.healthRegen, digits: 1, unit: "/s" },
  { label: "Bullet resist", value: (s) => s.bulletResist, kind: "percent" },
  { label: "Spirit resist", value: (s) => s.spiritResist, kind: "percent" },
  { label: "Move speed", value: (s) => s.moveSpeed, digits: 2, unit: " m/s" },
  { label: "Sprint speed", value: (s) => s.sprintSpeed, digits: 2, unit: " m/s" },
];
const SPIRIT_ROWS: Row[] = [
  { label: "Spirit power", value: (s) => s.spiritPower, digits: 1 },
  { label: "Spirit lifesteal", value: (s) => s.spiritLifesteal, kind: "percent" },
  { label: "Cooldown reduction", value: (s) => s.cooldownReductionPercent, kind: "points" },
  { label: "Spirit range", value: (s) => s.spiritRangePercent, kind: "points" },
  { label: "Ability duration", value: (s) => s.abilityDurationPercent, kind: "points" },
];
const GROUPS: { slot: ShopSlot; title: string; bonus: string; rows: Row[] }[] = [
  { slot: "weapon", title: "Weapon", bonus: "Investment: weapon damage", rows: WEAPON_ROWS },
  { slot: "vitality", title: "Vitality", bonus: "Investment: base health", rows: VITALITY_ROWS },
  { slot: "spirit", title: "Spirit", bonus: "Investment: spirit power", rows: SPIRIT_ROWS },
];

function formatRow(row: Row, value: number): string {
  if (row.kind === "percent") return `${formatNumber(value * 100, row.digits ?? 0)}%`;
  if (row.kind === "points") return `${value > 0 ? "+" : ""}${formatNumber(value, row.digits ?? 0)}%`;
  return `${formatNumber(value, row.digits ?? 0)}${row.unit ?? ""}`;
}

type StatItem = { class_name: string; component_items?: string[] | null; item_slot_type: string; cost?: number | null };

/** The stat sheet with the build's purchases held at `t` and the net worth `netWorth`, leaving out `without`. */
function sheetAt(
  base: HeroStatBase,
  purchases: readonly Purchase[],
  t: number,
  netWorth: number,
  items: ReadonlyMap<number, StatItem>,
  effects: Record<number, ItemEffects>,
  without?: string,
): StatSheet {
  const held = heldAt(
    purchases.filter((p) => p.key !== without),
    t,
    items,
  );
  return statSheet(
    base,
    netWorth,
    held.map((p) => {
      const item = items.get(p.itemId);
      const slot = item?.item_slot_type;
      return {
        slot: slot === "weapon" || slot === "vitality" || slot === "spirit" ? slot : null,
        price: item?.cost ?? 0,
        effects: effects[p.itemId] ?? NO_EFFECTS,
      };
    }),
  );
}

interface BuildStatSheetProps extends Omit<React.ComponentProps<typeof Panel>, "title"> {
  heroId: number;
  economy: BuildEconomyData;
  /** The purchase the sheet is at (its key in the buy order); null is the last one, the whole build. */
  value: string | null;
  onValueChange: (key: string | null) => void;
  /** The skill order's points and when they are spent (seconds): which tier each ability has at the purchase. */
  skills?: readonly { abilityId: number; at: number }[];
}

/**
 * The hero's stats just after one purchase of the build: the boon its average net worth has reached by then, the shop's
 * investment bonuses and the always-on stats of the items held, each with what the purchase changed; and the gun's
 * damage over the first seconds of firing, with the reloads, with and without the item.
 */
export function BuildStatSheet({
  heroId,
  economy,
  value,
  onValueChange,
  skills = NO_SKILLS,
  ...props
}: BuildStatSheetProps) {
  const base = useQuery(heroStatBaseQueryOptions(heroId));
  const { data: abilities } = useQuery(heroAbilityScalingQueryOptions(heroId));
  const effects = useQuery(itemEffectsQueryOptions);
  const { data: upgrades } = useQuery(itemUpgradesQueryOptions);
  const items = useMemo(() => new Map((upgrades ?? []).map((item) => [item.id, item])), [upgrades]);

  const placed = useMemo(
    () => (economy.plot?.placed ?? []).filter((p) => p.boughtAt != null && p.netWorthAtBuy != null),
    [economy.plot],
  );
  const purchases = useMemo(
    (): Purchase[] =>
      placed.map((p) => ({ key: p.key, itemId: p.itemId, boughtAt: p.boughtAt, soldAt: p.sold?.at ?? null })),
    [placed],
  );
  const found = placed.findIndex((p) => p.key === value);
  const index = found >= 0 ? found : placed.length - 1;
  const point = placed[index];

  const sheets = useMemo(() => {
    if (!base.data || !effects.data || !point || point.boughtAt == null || point.netWorthAtBuy == null) return null;
    const args = [base.data, purchases, point.boughtAt, point.netWorthAtBuy, items, effects.data] as const;
    return { after: sheetAt(...args), before: sheetAt(...args, point.key) };
  }, [base.data, effects.data, point, purchases, items]);

  // Each ability at the tier the skill order has reached by the purchase, with the spirit power of the build then and
  // without the item, so the item's share shows as a change.
  const abilityRows = useMemo(() => {
    if (!abilities || !sheets || point?.boughtAt == null) return [];
    const tiers = abilityTiersAt(skills, point.boughtAt);
    return abilities.map((ability) => {
      const tier = tiers.get(ability.id) ?? null;
      const at = (sheet: StatSheet) => abilityAt(ability, tier ?? 0, sheet.spiritPower, sheet.cooldownReductionPercent);
      return { ability, tier, after: at(sheets.after), before: at(sheets.before) };
    });
  }, [abilities, sheets, point, skills]);

  const fire = useMemo(() => {
    if (!sheets?.after.weapon || !sheets.before.weapon) return null;
    return {
      after: damageOverTime(sheets.after.weapon, FIRE_SECONDS),
      before: damageOverTime(sheets.before.weapon, FIRE_SECONDS),
    };
  }, [sheets]);

  const step = (by: number) => {
    const next = placed[index + by];
    if (next) onValueChange(next.key);
  };

  return (
    <Panel {...props}>
      <PanelHeader title="Stats at a purchase" icon={Gauge} size="sm">
        {placed.length > 1 && (
          <div className="flex items-center gap-1">
            <Button
              variant="ghost"
              size="icon-xs"
              aria-label="Previous purchase"
              disabled={index <= 0}
              onClick={() => step(-1)}
            >
              <ChevronLeft />
            </Button>
            <span className="type-caption text-muted-foreground tabular-nums" aria-live="polite">
              {index + 1} of {placed.length}
            </span>
            <Button
              variant="ghost"
              size="icon-xs"
              aria-label="Next purchase"
              disabled={index >= placed.length - 1}
              onClick={() => step(1)}
            >
              <ChevronRight />
            </Button>
          </div>
        )}
      </PanelHeader>
      <PanelBody className="@container flex flex-col gap-4">
        {base.isError || effects.isError ? (
          <ErrorState
            variant="inline"
            title="The hero's stats did not load"
            retrying={base.isFetching || effects.isFetching}
            onRetry={() => {
              if (base.isError) void base.refetch();
              if (effects.isError) void effects.refetch();
            }}
          />
        ) : economy.curve.isPending || base.isPending || effects.isPending ? (
          <LoadingState label="stats" variant="skeleton" />
        ) : !point || !sheets ? (
          <EmptyState variant="inline" title="No purchase to show stats at" />
        ) : (
          <>
            <div className="flex flex-wrap items-center gap-x-3 gap-y-1">
              <ItemCell itemId={point.itemId} className="max-w-64" />
              <span className="type-caption text-muted-foreground tabular-nums">
                {point.boughtAt != null && formatClock(point.boughtAt)} · Boon {sheets.after.boons} ·{" "}
                {compactSouls(sheets.after.netWorth)} souls
              </span>
            </div>
            <div className="grid gap-4 @2xl:grid-cols-3">
              {GROUPS.map((group) => (
                <div key={group.slot} className="flex min-w-0 flex-col gap-1">
                  <Heading as="h4" size="xs">
                    {group.title}
                  </Heading>
                  <KeyValueList>
                    <KeyValue
                      label="Souls invested"
                      value={
                        <StatValue
                          text={formatNumber(sheets.after.invested[group.slot])}
                          change={sheets.after.invested[group.slot] - sheets.before.invested[group.slot]}
                        />
                      }
                    />
                    <KeyValue
                      label={group.bonus}
                      value={
                        <StatValue
                          text={`+${formatNumber(sheets.after.investmentBonus[group.slot])}${group.slot === "spirit" ? "" : "%"}`}
                          change={sheets.after.investmentBonus[group.slot] - sheets.before.investmentBonus[group.slot]}
                        />
                      }
                    />
                    {group.rows.map((row) => {
                      const after = row.value(sheets.after);
                      const before = row.value(sheets.before);
                      if (after == null) return null;
                      return (
                        <KeyValue
                          key={row.label}
                          label={row.label}
                          value={
                            <StatValue
                              text={formatRow(row, after)}
                              change={before == null ? 0 : after - before}
                              percent={row.kind === "percent"}
                              digits={row.digits}
                              polarity={row.polarity}
                            />
                          }
                        />
                      );
                    })}
                  </KeyValueList>
                </div>
              ))}
            </div>
            {abilityRows.length > 0 && (
              <div className="flex flex-col gap-2">
                <Heading as="h4" size="xs">
                  Abilities
                </Heading>
                <div className="grid gap-4 @xl:grid-cols-2 @5xl:grid-cols-4">
                  {abilityRows.map(({ ability, tier, after, before }) => (
                    <div key={ability.id} className="flex min-w-0 flex-col gap-1">
                      <div className="flex min-w-0 items-center gap-2">
                        <AbilityImage abilityId={ability.id} title="" className="size-6 shrink-0" />
                        <span className="min-w-0 truncate type-label">{ability.name}</span>
                        <span className="ms-auto shrink-0 type-caption text-muted-foreground">
                          {tier == null ? "Locked" : TIER_NAMES[tier]}
                        </span>
                      </div>
                      <KeyValueList>
                        {after.values.map((v) => {
                          const was = before.values.find((b) => b.key === v.key)?.value ?? v.value;
                          return (
                            <KeyValue
                              key={v.key}
                              label={v.label}
                              value={
                                <StatValue
                                  text={`${formatNumber(v.value, v.value < 10 ? 1 : 0)}${v.postfix}`}
                                  change={v.value - was}
                                  digits={v.value < 10 ? 1 : 0}
                                />
                              }
                            />
                          );
                        })}
                        {after.cooldown != null && (
                          <KeyValue
                            label="Cooldown"
                            value={
                              <StatValue
                                text={`${formatNumber(after.cooldown, 1)}s`}
                                change={after.cooldown - (before.cooldown ?? after.cooldown)}
                                digits={1}
                                polarity="lower-is-better"
                              />
                            }
                          />
                        )}
                        {after.values.length === 0 && after.cooldown == null && (
                          <KeyValue label="Spirit damage" value={<NoValue />} />
                        )}
                      </KeyValueList>
                    </div>
                  ))}
                </div>
              </div>
            )}
            {fire && (
              <div className="flex flex-col gap-2">
                <Heading as="h4" size="xs">
                  Gun damage over {FIRE_SECONDS} seconds
                </Heading>
                <ChartSurface
                  label={`Gun damage over ${FIRE_SECONDS} seconds of firing from a full magazine: ${formatNumber(fire.after.at(-1)?.damage ?? 0)} with this item, ${formatNumber(fire.before.at(-1)?.damage ?? 0)} without it`}
                  announce="label"
                  variant="flush"
                  size="md"
                >
                  <LineChart accessibilityLayer={false} margin={{ top: 8, right: 16, bottom: 0, left: 0 }}>
                    <CartesianGrid {...CHART_GRID} />
                    <XAxis
                      {...CHART_X_AXIS}
                      dataKey="t"
                      type="number"
                      domain={[0, FIRE_SECONDS]}
                      ticks={FIRE_TICKS}
                      tickFormatter={(s: number) => `${s}s`}
                      allowDuplicatedCategory={false}
                    />
                    <YAxis {...CHART_Y_AXIS} width={40} tickFormatter={compactSouls} />
                    <Line
                      data={fire.before}
                      dataKey="damage"
                      type="stepAfter"
                      stroke={CHART_COLOR.reference}
                      strokeWidth={1.5}
                      strokeDasharray="4 3"
                      dot={false}
                      isAnimationActive={false}
                    />
                    <Line
                      data={fire.after}
                      dataKey="damage"
                      type="stepAfter"
                      stroke={CHART_COLOR.share}
                      strokeWidth={2}
                      dot={false}
                      isAnimationActive={false}
                    />
                  </LineChart>
                </ChartSurface>
                <ChartLegend>
                  <ChartLegendItem color={CHART_COLOR.share} shape="line">
                    With this item
                  </ChartLegendItem>
                  <ChartLegendItem color={CHART_COLOR.reference} shape="dashed">
                    Without it
                  </ChartLegendItem>
                </ChartLegend>
              </div>
            )}
            <p className="type-caption text-muted-foreground">
              At the hero&apos;s average net worth when the build buys the item. Every bullet hits the body of a target
              without resists: no headshots, falloff or procs. Only the items&apos; always-on stats count, not actives
              or conditional effects. Abilities are at the skill order&apos;s tier by then, their spirit damage at the
              build&apos;s spirit power; what a value does in a fight (a tick, a stack) is the ability&apos;s own.
            </p>
          </>
        )}
      </PanelBody>
    </Panel>
  );
}

/** A stat and what the purchase changed; nothing beside it where the purchase changed nothing. */
function StatValue({
  text,
  change,
  percent = false,
  digits = 0,
  polarity,
}: {
  text: string;
  change: number;
  percent?: boolean;
  digits?: number;
  polarity?: Polarity;
}) {
  return (
    <span className="inline-flex items-baseline gap-1.5">
      {text}
      <Delta
        value={percent ? change * 100 : change}
        format="number"
        digits={digits}
        fraction="trim"
        unit={percent ? " pp" : undefined}
        polarity={polarity}
        threshold={0}
      />
    </span>
  );
}
