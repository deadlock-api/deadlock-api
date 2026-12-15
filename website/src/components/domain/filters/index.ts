import { AccountFilter } from "~/components/domain/filters/AccountFilter";
import { BuildGeneratedFilter } from "~/components/domain/filters/BuildGeneratedFilter";
import { BuildLanguageFilter } from "~/components/domain/filters/BuildLanguageFilter";
import { BuildNotesFilter } from "~/components/domain/filters/BuildNotesFilter";
import { BuildTagFilter } from "~/components/domain/filters/BuildTagFilter";
import { BuildUpdatedFilter } from "~/components/domain/filters/BuildUpdatedFilter";
import { MatchDurationFilter } from "~/components/domain/filters/MatchDurationFilter";
import { MinMatchesFilter } from "~/components/domain/filters/MinMatchesFilter";
import { ModeWithRankFilter } from "~/components/domain/filters/ModeWithRankFilter";
import { HeroSelector } from "~/components/domain/selectors/HeroSelector";
import { ItemSelector } from "~/components/domain/selectors/ItemSelector";
import { MatchTimeRangeSelector } from "~/components/domain/selectors/MatchTimeRangeSelector";
import { SeasonPatchDatePicker } from "~/components/domain/selectors/SeasonPatchDatePicker";
import { FilterBar } from "~/components/patterns/filter-bar/FilterBar";

export const Filter = {
  Root: FilterBar,
  Account: AccountFilter,
  Hero: HeroSelector,
  ModeWithRank: ModeWithRankFilter,
  MinMatches: MinMatchesFilter,
  Item: ItemSelector,
  SeasonPatchDate: SeasonPatchDatePicker,
  MatchDuration: MatchDurationFilter,
  TimeRange: MatchTimeRangeSelector,
  BuildTags: BuildTagFilter,
  BuildLanguage: BuildLanguageFilter,
  BuildUpdated: BuildUpdatedFilter,
  BuildNotes: BuildNotesFilter,
  BuildGenerated: BuildGeneratedFilter,
};
