import { useQuery } from "@tanstack/react-query";
import { useState } from "react";

import { SAMPLE_ABILITY_IDS, SAMPLE_ITEM_IDS, UNKNOWN_ID } from "~/components/dev/design-system/samples";
import { Specimen, Variants } from "~/components/dev/design-system/Specimen";
import { AbilityLevelMark, AbilityOrderGrid } from "~/components/domain/assets/AbilityOrderGrid";
import { BadgeImage } from "~/components/domain/assets/BadgeImage";
import { HeroCell } from "~/components/domain/assets/HeroCell";
import { HeroImage } from "~/components/domain/assets/HeroImage";
import { ItemCell } from "~/components/domain/assets/ItemCell";
import {
  RankedEntityList,
  RankedEntityListHead,
  RankedEntityListLabel,
  RankedEntityMetric,
  RankedEntityRow,
} from "~/components/domain/assets/RankedEntityList";
import { WpaDetails } from "~/components/domain/assets/WpaDetails";
import { Inline } from "~/components/ui/stack";
import { Table, TableBody, TableCell, TableHead, TableHeader, TableRow } from "~/components/ui/table";
import { Tooltip, TooltipTarget } from "~/components/ui/tooltip";
import { formatPp } from "~/lib/item-wpa";
import { toneOf } from "~/lib/tone";
import { itemUpgradesQueryOptions } from "~/queries/asset-queries";
import { ranksQueryOptions } from "~/queries/ranks-query";

const HERO_IDS = [1, 2, 3, 4];
const SAMPLE_WPA = {
  item_id: 0,
  bucket: 0,
  wpa: 1.6,
  wpa_low: 0.9,
  wpa_high: 2.3,
  standard_error: 0.3,
  grade: "clearly_better",
  purchases: 48_853,
  effective_purchases: 21_400,
} as const;
const RANKED_HEROES = [
  { heroId: 1, winRate: 0.542, usage: 0.31 },
  { heroId: 2, winRate: 0.531, usage: 0.12 },
  { heroId: 3, winRate: 0.528, usage: 0.44 },
  { heroId: 4, winRate: 0.497, usage: 0.08 },
];

/** The editor of AbilityOrderGrid: a cell press makes that upgrade the cell's ability. */
function AbilityOrderEditorExample() {
  const [order, setOrder] = useState<number[]>(
    [0, 1, 0, 2, 0, 3, 1, 1, 2, 2, 3, 0].map((slot) => SAMPLE_ABILITY_IDS[slot]),
  );
  return (
    <AbilityOrderGrid
      abilityIds={SAMPLE_ABILITY_IDS}
      abilityNames={["First", "Second", "Third", "Ultimate"]}
      steps={order.map((abilityId) => ({ abilityId }))}
      onValueChange={setOrder}
    />
  );
}

export function Round3DomainAssets() {
  const { data: ranks } = useQuery(ranksQueryOptions);
  const { data: items, isLoading: isLoadingItems } = useQuery(itemUpgradesQueryOptions);

  return (
    <>
      <Specimen
        name="HeroCell and ItemCell"
        source="domain/assets/HeroCell · domain/assets/ItemCell"
        note="The identity of a table or list row: image and name on one line, the name truncating to the width the parent leaves. Pass item instead of itemId to render an item the table already holds, so a long table keeps one subscription."
      >
        <Variants label="HeroCell and ItemCell size: default, sm · linkToDetail">
          <HeroCell heroId={HERO_IDS[0]} />
          <HeroCell heroId={HERO_IDS[1]} linkToDetail />
          <HeroCell heroId={HERO_IDS[2]} size="sm" className="text-xs" />
          <ItemCell itemId={SAMPLE_ITEM_IDS[0]} />
          <ItemCell itemId={SAMPLE_ITEM_IDS[1]} linkToDetail />
          <ItemCell itemId={SAMPLE_ITEM_IDS[1]} size="sm" className="text-xs" />
        </Variants>
        <Variants label='ItemCell meta: a second line under the name ("1,234 matches"), truncated at max-w-30'>
          <ItemCell itemId={SAMPLE_ITEM_IDS[0]} linkToDetail meta="19,143 matches" />
          <ItemCell itemId={SAMPLE_ITEM_IDS[1]} linkToDetail meta="100,226 matches" className="max-w-30" />
        </Variants>
        <Variants label='shape="circle", truncation (max-w-24 on the cell), unknown id, loading'>
          <HeroCell heroId={HERO_IDS[3]} shape="circle" />
          <HeroCell heroId={HERO_IDS[1]} linkToDetail className="max-w-24" />
          <ItemCell itemId={SAMPLE_ITEM_IDS[0]} linkToDetail className="max-w-24" />
          <HeroCell heroId={UNKNOWN_ID} />
          <ItemCell itemId={UNKNOWN_ID} />
          <ItemCell item={undefined} loading />
        </Variants>
        <Table density="compact" aria-label="Cells in a table">
          <TableHeader>
            <TableRow>
              <TableHead>Hero</TableHead>
              <TableHead>Item (from asset)</TableHead>
            </TableRow>
          </TableHeader>
          <TableBody>
            {HERO_IDS.slice(0, 3).map((heroId, i) => (
              <TableRow key={heroId}>
                <TableCell>
                  <HeroCell heroId={heroId} linkToDetail />
                </TableCell>
                <TableCell>
                  <ItemCell
                    item={items?.find((item) => item.id === SAMPLE_ITEM_IDS[i])}
                    loading={isLoadingItems}
                    linkToDetail
                  />
                </TableCell>
              </TableRow>
            ))}
          </TableBody>
        </Table>
      </Specimen>

      <Specimen
        name="HeroImage shape and ring"
        source="domain/assets/HeroImage"
        note="shape crops the transparent portrait: circle wherever it sits on a surface of its own (lists, timelines, the team builder), rounded for the framed portrait of a match card. ring frames it; a tone marks a side or a result, and target is the drop target under a dragged portrait. The size stays a className."
      >
        <Variants label="shape: square, rounded, circle">
          <HeroImage heroId={HERO_IDS[0]} className="size-10" />
          <HeroImage heroId={HERO_IDS[0]} shape="rounded" className="size-10" />
          <HeroImage heroId={HERO_IDS[0]} shape="circle" className="size-10" />
        </Variants>
        <Variants label="ring: border, primary, positive, negative">
          <HeroImage heroId={HERO_IDS[1]} shape="rounded" ring="border" className="size-10" />
          <HeroImage heroId={HERO_IDS[1]} shape="circle" ring="primary" className="size-10" />
          <HeroImage heroId={HERO_IDS[1]} shape="circle" ring="positive" className="size-10" />
          <HeroImage heroId={HERO_IDS[1]} shape="circle" ring="negative" className="size-10" />
          <HeroImage heroId={HERO_IDS[1]} shape="circle" ring="target" className="size-10" />
          <HeroImage heroId={UNKNOWN_ID} shape="circle" ring="border" className="size-10" />
        </Variants>
      </Specimen>

      <Specimen
        name="BadgeImage inline"
        source="domain/assets/BadgeImage"
        note='size="inline" puts a rank badge in a table row or a line of text without growing the row. The badge also recovers when the ranks arrive after the first render, as they do here.'
      >
        <Table density="dense" aria-label="Inline rank badges">
          <TableBody>
            {[116, 64, 999].map((badge) => (
              <TableRow key={badge}>
                <TableCell>Badge {badge}</TableCell>
                <TableCell className="text-end">
                  <BadgeImage badge={badge} ranks={ranks ?? []} size="inline" />
                </TableCell>
              </TableRow>
            ))}
          </TableBody>
        </Table>
      </Specimen>

      <Specimen
        name="HeroImage art"
        source="domain/assets/HeroImage"
        note='art="portrait" draws the tall hero-card art (3:4) instead of the round minimap head, for the header of a page about the hero (in a ProfileHeaderMedia). A hero without a card falls back to the icon.'
      >
        <Variants label="art: icon, portrait">
          <HeroImage heroId={HERO_IDS[0]} className="size-10" />
          <HeroImage heroId={HERO_IDS[0]} art="portrait" className="w-20" />
        </Variants>
      </Specimen>

      <Specimen
        name="RankedEntityList"
        source="domain/assets/RankedEntityList"
        note="A short leaderboard of heroes, items or abilities (best items of a hero, best heroes for an item, the abilities an item is imbued into): one RankedEntityRow per place with the rank, the art, the name linked to its page (an ability has none, the last list) and a meta line, and RankedEntityMetric children for the numbers. A metric with share draws a bar under its value; tone colors a value that has a pivot; labelDisplay hidden leaves the label to screen readers; a single-column list then names its metric columns once in a RankedEntityListHead of RankedEntityListLabels (same width as their metric) passed as head (the last list here), so every row keeps one height. density compact (the item list here) draws smaller art and tighter rows. A metric with change draws a signed bar (DivergingBar) under its value: a gain right of the middle, a loss left, with an optional uncertainty interval; width wide makes room for a unit after the value. priority secondary takes a supporting metric out of a list narrower than @sm, so the name keeps its room (the last list, 18rem wide). significant false marks a difference within its noise by weight as well as color: regular, muted, and read as within noise (the third row of the compact list). A metric with details opens a hover card from its value, underlined dashed (reachable by keyboard; the first row of the second list here). The meta line wraps rather than cutting off. One column in a narrow container, two (filled top to bottom) from @3xl; columns single keeps one."
      >
        <RankedEntityList density="compact">
          {RANKED_HEROES.map(({ heroId, winRate, usage }, index) => (
            <RankedEntityRow key={heroId} rank={index + 1} entity={{ heroId }} meta="12,345 matches">
              <RankedEntityMetric
                label="Win rate"
                value={`${(winRate * 100).toFixed(1)}%`}
                tone={toneOf(winRate, 0.5)}
              />
              <RankedEntityMetric label="Bought" value={`${Math.round(usage * 100)}%`} share={usage} />
            </RankedEntityRow>
          ))}
        </RankedEntityList>
        <RankedEntityList density="compact" columns="single" className="max-w-sm">
          {RANKED_HEROES.slice(0, 3).map(({ heroId, winRate }, index) => (
            <RankedEntityRow key={heroId} rank={index + 1} entity={{ heroId }} meta="12,345 matches">
              <RankedEntityMetric
                label="Change"
                width="wide"
                value={`${winRate > 0.5 ? "+" : "−"}${Math.abs((winRate - 0.5) * 100).toFixed(1)} pp`}
                tone={toneOf(winRate, 0.5)}
                // The last row is within its noise: muted and lighter, not only grey.
                significant={index < 2}
                change={{
                  value: (winRate - 0.5) * 100,
                  scale: 6,
                  interval: [(winRate - 0.5) * 100 - 1, (winRate - 0.5) * 100 + 1],
                }}
                details={index === 0 ? "Win rate before 47.8%, after 53.2%" : undefined}
              />
            </RankedEntityRow>
          ))}
        </RankedEntityList>
        <RankedEntityList
          columns="single"
          className="max-w-sm"
          head={
            <RankedEntityListHead>
              <RankedEntityListLabel>Win rate</RankedEntityListLabel>
              <RankedEntityListLabel>Together</RankedEntityListLabel>
            </RankedEntityListHead>
          }
        >
          {SAMPLE_ITEM_IDS.map((itemId, index) => (
            <RankedEntityRow key={itemId} rank={index + 1} entity={{ itemId }}>
              {/* The head labels the columns once; each metric keeps its label for screen readers. */}
              <RankedEntityMetric label="Win rate" labelDisplay="hidden" value="48.0%" tone="negative" />
              <RankedEntityMetric label="Together" labelDisplay="hidden" value="23%" share={0.23} />
            </RankedEntityRow>
          ))}
        </RankedEntityList>
        {/* Under @sm (a phone's panel): the secondary rate gives way to the name and the main number. */}
        <RankedEntityList density="compact" columns="single" className="w-72">
          {SAMPLE_ITEM_IDS.slice(0, 2).map((itemId, index) => (
            <RankedEntityRow key={itemId} rank={index + 1} entity={{ itemId }} meta="18% bought it">
              <RankedEntityMetric
                label="With it"
                labelDisplay={index === 0 ? "visible" : "hidden"}
                priority="secondary"
                value="61.2%"
                tone="muted"
              />
              <RankedEntityMetric
                label="Vs. without"
                labelDisplay={index === 0 ? "visible" : "hidden"}
                width="wide"
                value="+9.3 pp"
                tone="positive"
                significant
                change={{ value: 9.3, scale: 20 }}
              />
            </RankedEntityRow>
          ))}
        </RankedEntityList>
        {/* Abilities: the art and name, no link (an ability has no page of its own). */}
        <RankedEntityList density="compact" columns="single" className="max-w-sm">
          {SAMPLE_ABILITY_IDS.slice(0, 3).map((abilityId, index) => (
            <RankedEntityRow key={abilityId} rank={index + 1} entity={{ abilityId }} meta="1,204 imbues">
              <RankedEntityMetric label="Share" value={`${[62, 30, 8][index]}%`} share={[0.62, 0.3, 0.08][index]} />
              <RankedEntityMetric label="Win rate" value="51.4%" tone="positive" />
            </RankedEntityRow>
          ))}
        </RankedEntityList>
      </Specimen>

      <Specimen
        name="AbilityOrderGrid"
        source="domain/assets/AbilityOrderGrid"
        note="A skill order: a row per ability in slot order, a column per upgrade, the upgrade's number in its slot color where the ability was taken. pickRate on the steps adds the row of how many players took each step, from @lg. Below @md the upgrades fold into bands of eight, so a cell never gets narrower than its number. loading draws the empty grid at its final size (steps.length columns, four rows of skeleton icons) while the abilities load. Screen readers get a numbered list of the upgrades instead of the grid. With onValueChange it is an editor: every cell is a toggle button labelled with its upgrade and ability (abilityNames); pressing a cell of an ability at maxPerAbility (4) points moves its last point there, the left upgrade taking the pressed one's ability."
      >
        <AbilityOrderGrid
          abilityIds={SAMPLE_ABILITY_IDS}
          steps={[0, 1, 0, 2, 0, 3, 1, 1, 2, 2, 3, 0].map((slot, index) => ({
            abilityId: SAMPLE_ABILITY_IDS[slot],
            pickRate: 1 - index * 0.04,
          }))}
        />
        <Variants label="editor (onValueChange): press a cell to give that upgrade to its row's ability; an ability at four points moves its last point to the pressed cell">
          <AbilityOrderEditorExample />
        </Variants>
        <Variants label='size="sm": cells up to 32px, for a dense panel'>
          <AbilityOrderGrid
            size="sm"
            abilityIds={SAMPLE_ABILITY_IDS}
            steps={[0, 1, 0, 2, 0, 3, 1, 1, 2, 2, 3, 0].map((slot) => ({ abilityId: SAMPLE_ABILITY_IDS[slot] }))}
          />
        </Variants>
        <Variants label="loading: the hero's abilities are still loading, so the grid waits at its final size">
          <AbilityOrderGrid
            size="sm"
            loading
            abilityIds={[]}
            steps={Array.from({ length: 16 }, () => ({ abilityId: 0 }))}
          />
        </Variants>
        <Variants label="a container under @md (a phone's panel): the upgrades fold into bands of eight">
          <div className="w-72">
            <AbilityOrderGrid
              size="sm"
              abilityIds={SAMPLE_ABILITY_IDS}
              steps={[0, 1, 0, 2, 0, 3, 1, 1, 2, 2, 3, 0, 3, 1, 2, 0].map((slot) => ({
                abilityId: SAMPLE_ABILITY_IDS[slot],
              }))}
            />
          </div>
        </Variants>
      </Specimen>

      <Specimen
        name="AbilityLevelMark"
        source="domain/assets/AbilityOrderGrid"
        note="One upgrade's number in its ability slot's color (abilitySlot 0 to 3), as the grid's cells show it: for timelines of upgrades outside the grid, such as the Build Designer's skill lanes under the souls chart."
      >
        <Inline gap={1}>
          {[0, 1, 2, 3].map((slot) => (
            <AbilityLevelMark key={slot} level={slot * 4 + 1} abilitySlot={slot} />
          ))}
          <AbilityLevelMark level={12} abilitySlot={0} />
        </Inline>
      </Specimen>

      <Specimen
        name="WpaDetails"
        source="domain/assets/WpaDetails"
        note="What stands behind an item's win probability added, as the body of its tooltip: the grade in words, the range and the purchases. The item table's WPA cells and the hero page's top items open it."
      >
        <Tooltip content={<WpaDetails wpa={SAMPLE_WPA} />}>
          <TooltipTarget underline="dashed">{formatPp(SAMPLE_WPA.wpa)}</TooltipTarget>
        </Tooltip>
      </Specimen>
    </>
  );
}
