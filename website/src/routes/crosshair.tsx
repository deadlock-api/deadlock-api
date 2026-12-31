import { useQuery, useQueryClient } from "@tanstack/react-query";
import { createFileRoute } from "@tanstack/react-router";
import { Bookmark, BookmarkX, ClipboardPaste, Dices, Download, Library, Link } from "lucide-react";
import { parseAsString, parseAsStringLiteral, useQueryState } from "nuqs";
import { useEffect, useId, useMemo, useState } from "react";
import { toast } from "sonner";

import { PageHeader } from "~/components/patterns/page/PageHeader";
import { PageShell } from "~/components/patterns/page/PageShell";
import { Section } from "~/components/patterns/page/Section";
import { ErrorState } from "~/components/patterns/states/ErrorState";
import { LoadingState } from "~/components/patterns/states/LoadingState";
import { Button } from "~/components/ui/button";
import { Card, CardContent, CardHeader, CardTitle } from "~/components/ui/card";
import { Code } from "~/components/ui/code";
import { CopyButton } from "~/components/ui/copy-button";
import { CornerBadge } from "~/components/ui/corner-badge";
import { Field } from "~/components/ui/field";
import { Grid } from "~/components/ui/grid";
import { Input } from "~/components/ui/input";
import { OptionRow } from "~/components/ui/option-row";
import { PixelImage, PixelStage } from "~/components/ui/pixel-stage";
import { Popover, PopoverContent, PopoverTrigger } from "~/components/ui/popover";
import { Segmented, SegmentedItem } from "~/components/ui/segmented";
import { SliderField } from "~/components/ui/slider-field";
import { Inline, Stack } from "~/components/ui/stack";
import { SwitchField } from "~/components/ui/switch-field";
import { Text } from "~/components/ui/text";
import { Textarea } from "~/components/ui/textarea";
import { useHydrated } from "~/hooks/useHydrated";
import { API_ORIGIN } from "~/lib/constants";
import {
  CROSSHAIR_CODE_PREFIX,
  DEFAULT_CROSSHAIR_CODE,
  DEFAULT_CROSSHAIR_IMAGE,
  DEFAULT_CROSSHAIR_SETTINGS,
  isCrosshairCode,
  toPngDataUrl,
} from "~/lib/crosshair";
import { CROSSHAIR_CARD_VERSION } from "~/lib/og/card-kit";
import { pageTitle, seo, SITE_URL } from "~/lib/seo";
import { useStoredState } from "~/lib/use-stored-state";
import type { CrosshairCodec, CrosshairSettings } from "~/lib/wasm/crosshair";
import { crosshairCodecQueryOptions } from "~/lib/wasm/load-crosshair";
import { WasmCallError } from "~/lib/wasm/module";

export const Route = createFileRoute("/crosshair")({
  component: CrosshairEditor,
  // The crosshair lives in the URL under nuqs; read it here so a shared link previews that crosshair.
  loaderDeps: ({ search }) => {
    const { code, res } = search as { code?: unknown; res?: unknown };
    return {
      code: typeof code === "string" ? code.trim() : "",
      screenHeight: RESOLUTIONS.find((resolution) => resolution === String(res)) ?? "1080",
    };
  },
  loader: ({ deps }) => deps,
  head: ({ loaderData }) => {
    const code = loaderData?.code ?? "";
    const base = {
      description:
        "Import a Deadlock crosshair share code or design your own with sliders, see it at its true size over a game scene, and copy the code to use in game.",
      path: "/crosshair",
    };
    if (!isCrosshairCode(code)) return seo({ ...base, title: pageTitle("Deadlock Crosshair Codes & Generator") });
    const screenHeight = loaderData?.screenHeight ?? "1080";
    const query = new URLSearchParams({ code, res: screenHeight });
    return seo({
      ...base,
      title: pageTitle("Deadlock Crosshair"),
      description:
        "A Deadlock crosshair: see it at its true size, tweak it with sliders and copy the code to use in game.",
      shareUrl: `${SITE_URL}/crosshair?${query}`,
      // A 1200x630 card of the crosshair over a game scene, the size link previews show large.
      ogImage: `${SITE_URL}/og/crosshair.png?${query}&v=${CROSSHAIR_CARD_VERSION}`,
    });
  },
});

const RESOLUTION_LABELS = { "1080": "1080p", "1440": "1440p", "2160": "4K" } as const;
type Resolution = keyof typeof RESOLUTION_LABELS;
const RESOLUTIONS = Object.keys(RESOLUTION_LABELS) as Resolution[];

const BACKDROP_LABELS = { game: "Game", light: "Light", dark: "Dark" } as const;
type Backdrop = keyof typeof BACKDROP_LABELS;

const ZOOMS = ["2", "4", "8"] as const;

/** Bookmarks live only in this browser. */
const BOOKMARKS_KEY = "crosshair-bookmarks";

interface CrosshairBookmark {
  code: string;
  /** ISO time it was bookmarked. */
  savedAt: string;
}

type NumericSetting = {
  [K in keyof CrosshairSettings]: CrosshairSettings[K] extends number ? K : never;
}[keyof CrosshairSettings];

interface SliderSpec {
  key: NumericSetting;
  label: string;
  min: number;
  max: number;
  step?: number;
  format?: (value: number) => string;
}

const percent = (value: number) => `${Math.round(value * 100)}%`;
const opacity = (key: NumericSetting, label: string): SliderSpec => ({
  key,
  label,
  min: 0,
  max: 1,
  step: 0.05,
  format: percent,
});

const SLIDER_GROUPS: { title: string; sliders: SliderSpec[] }[] = [
  {
    title: "Dot",
    sliders: [
      { key: "dot_size", label: "Size", min: 0, max: 20 },
      opacity("dot_opacity", "Opacity"),
      { key: "dot_outline_border", label: "Outline thickness", min: 0, max: 10 },
      { key: "dot_outline_gap", label: "Outline gap", min: 0, max: 10 },
      opacity("dot_outline_opacity", "Outline opacity"),
    ],
  },
  {
    title: "Pips",
    sliders: [
      { key: "pip_width", label: "Width", min: 0, max: 20 },
      { key: "pip_height", label: "Length", min: 0, max: 50 },
      { key: "pip_gap", label: "Gap", min: -14, max: 50 },
      opacity("pip_opacity", "Opacity"),
      { key: "pip_outline_border", label: "Outline thickness", min: 0, max: 10 },
      { key: "pip_outline_gap", label: "Outline gap", min: 0, max: 10 },
      opacity("pip_outline_opacity", "Outline opacity"),
    ],
  },
];

/** The value of a colour input for three 0-255 channels. */
function toHex(...channels: number[]): string {
  return `#${channels.map((c) => c.toString(16).padStart(2, "0")).join("")}`;
}

function fromHex(hex: string): [number, number, number] {
  const value = Number.parseInt(hex.slice(1), 16);
  return [(value >> 16) & 255, (value >> 8) & 255, value & 255];
}

const randomInt = (min: number, max: number) => min + Math.floor(Math.random() * (max - min + 1));

/**
 * A random crosshair within the sliders' ranges. Fills stay at least half opaque and the dot or the pips always
 * show, so a roll is never an invisible crosshair.
 */
function randomSettings(): CrosshairSettings {
  const settings = { ...DEFAULT_CROSSHAIR_SETTINGS };
  for (const { sliders } of SLIDER_GROUPS) {
    for (const { key, min, max, step = 1 } of sliders) {
      settings[key] = min + randomInt(0, Math.round((max - min) / step)) * step;
    }
  }
  settings.dot_opacity = Math.max(settings.dot_opacity, 0.5);
  settings.pip_opacity = Math.max(settings.pip_opacity, 0.5);
  if (Math.random() < 0.5) settings.dot_size = Math.max(settings.dot_size, 2);
  else settings.pip_height = Math.max(settings.pip_height, 4);
  // Big values of every length at once make a crosshair nobody would use; keep most of them modest.
  settings.pip_gap = Math.min(settings.pip_gap, 16);
  settings.pip_height = Math.min(settings.pip_height, 24);
  settings.dot_outline_gap = Math.min(settings.dot_outline_gap, 3);
  settings.pip_outline_gap = Math.min(settings.pip_outline_gap, 3);
  settings.pip_gap_static = Math.random() < 0.5;
  [settings.color_r, settings.color_g, settings.color_b] = [randomInt(0, 255), randomInt(0, 255), randomInt(0, 255)];
  [settings.outline_color_r, settings.outline_color_g, settings.outline_color_b] = [0, 0, 0];
  return settings;
}

function CrosshairEditor() {
  const [codeParam, setCodeParam] = useQueryState(
    "code",
    parseAsString.withDefault("").withOptions({ history: "replace" }),
  );
  const [resolution, setResolution] = useQueryState(
    "res",
    parseAsStringLiteral(RESOLUTIONS).withDefault("1080").withOptions({ history: "replace" }),
  );
  const [backdrop, setBackdrop] = useState<Backdrop>("game");
  const [zoom, setZoom] = useState<(typeof ZOOMS)[number]>("4");

  const code = codeParam.trim();
  const queryClient = useQueryClient();
  // The crosshair module reads, writes and draws crosshairs with the API's own code. It loads in the browser only;
  // until then, and on the server, the page shows the default crosshair from constants.
  const hydrated = useHydrated();
  const codec = useQuery({ ...crosshairCodecQueryOptions, enabled: hydrated });
  const imported = useMemo(() => codec.data && decodeOrUndefined(codec.data, code), [codec.data, code]);
  // Slider changes apply on top of the imported code; importing another code starts over from it.
  const [edits, setEdits] = useState<CrosshairSettings>();
  const settings = edits ?? imported ?? DEFAULT_CROSSHAIR_SETTINGS;
  const update = (patch: Partial<CrosshairSettings>) => setEdits({ ...settings, ...patch });

  const isDefault = code === "" && edits === undefined;

  // Drawn here on every change, pixel for pixel as the API draws it.
  const image = useMemo(() => {
    if (!codec.data) return isDefault && resolution === "1080" ? DEFAULT_CROSSHAIR_IMAGE : undefined;
    const drawn = codec.data.render(settings, Number(resolution));
    return drawn && toPngDataUrl(drawn);
  }, [codec.data, settings, resolution, isDefault]);
  // The code of what is on screen.
  const currentCode = useMemo(() => codec.data?.encode(settings), [codec.data, settings]);
  const shownCode = currentCode ?? (isDefault ? DEFAULT_CROSSHAIR_CODE : undefined);
  // The API serves the same PNG for the share code, so a link to it shows this crosshair anywhere.
  const imageLink = shownCode
    ? `${API_ORIGIN}/v1/crosshair/code/image?${new URLSearchParams({ code: shownCode, screen_height: resolution })}`
    : undefined;

  // The code of what is on screen becomes the URL's, so the address (and its link preview) always holds a share code,
  // also for console commands or the default crosshair. A code from the link is left alone until the module has read
  // it, and kept when it is invalid.
  const importing = code !== "" && edits === undefined && imported === undefined;
  useEffect(() => {
    if (importing || currentCode === undefined || currentCode === code) return;
    void setCodeParam(currentCode);
  }, [importing, currentCode, code, setCodeParam]);

  const [bookmarks, saveBookmarks] = useStoredState<CrosshairBookmark[]>(BOOKMARKS_KEY, () => []);
  const bookmarked = currentCode !== undefined && bookmarks.some((bookmark) => bookmark.code === currentCode);
  const toggleBookmark = async () => {
    // Before the crosshair module has loaded, the click waits for it.
    let code = currentCode;
    try {
      code ??= (await queryClient.query(crosshairCodecQueryOptions)).encode(settings);
    } catch {
      toast.error("Could not bookmark this crosshair. Please try again.");
      return;
    }
    saveBookmarks(
      bookmarks.some((bookmark) => bookmark.code === code)
        ? bookmarks.filter((bookmark) => bookmark.code !== code)
        : [{ code, savedAt: new Date().toISOString() }, ...bookmarks],
    );
  };

  /** Loads a pasted code into the settings; the error to show when it is not a code the crosshair module reads. */
  const importCode = async (value: string): Promise<string | null> => {
    const next = value.trim();
    if (!isCrosshairCode(next)) {
      return `Paste a code that starts with "${CROSSHAIR_CODE_PREFIX}" or crosshair console commands. Check that you copied all of it.`;
    }
    try {
      (await queryClient.query(crosshairCodecQueryOptions)).decode(next);
    } catch (error) {
      const message = error instanceof Error ? error.message : "Could not import this code.";
      return error instanceof WasmCallError ? `${message}. Check that you copied the whole code.` : message;
    }
    setEdits(undefined);
    await setCodeParam(next);
    return null;
  };

  return (
    <PageShell density="content" width="wide">
      <PageHeader
        size="lg"
        title="Deadlock Crosshair Generator"
        description="Import a crosshair code or design your own with sliders"
      >
        <p>
          In Deadlock, a crosshair is shared as a code that starts with <code>DL.</code>, or as console commands. Paste
          either to see it at its true size over a game scene and tweak it, or start from the game's default and design
          your own. Copy the code into the crosshair settings in game, or the console command into the game's console.
        </p>
      </PageHeader>

      {/* Settings span both rows on the left; the preview takes whatever height the code card leaves. */}
      <Grid columns={{ base: 1, lg: 2 }} gap={6} className="@2xl:grid-rows-[1fr_auto]">
        <Section title="Settings" className="@2xl:row-span-2">
          <Card className="relative flex-1">
            {/* The crosshair's own actions, pinned in the card's corner above the first group. */}
            <Inline gap={1} wrap="nowrap" className="absolute inset-e-3 top-3">
              <Button
                variant="outline"
                size="icon-sm"
                aria-label="Random crosshair"
                title="Random crosshair"
                onClick={() => setEdits(randomSettings())}
              >
                <Dices />
              </Button>
              <Button
                variant="outline"
                size="icon-sm"
                aria-label={bookmarked ? "Remove this crosshair's bookmark" : "Bookmark this crosshair"}
                aria-pressed={bookmarked}
                title={bookmarked ? "Bookmarked on this browser · click to remove" : "Bookmark on this browser"}
                onClick={() => void toggleBookmark()}
              >
                <Bookmark fill={bookmarked ? "currentColor" : "none"} />
              </Button>
              <BookmarksButton
                bookmarks={bookmarks}
                onLoad={importCode}
                onRemove={(code) => saveBookmarks(bookmarks.filter((bookmark) => bookmark.code !== code))}
              />
              <ImportCodeButton onImport={importCode} />
            </Inline>
            <CardContent>
              <Stack gap={6}>
                {SLIDER_GROUPS.map((group) => (
                  <Section key={group.title} as="h3" size="sm" title={group.title}>
                    <Grid columns={{ base: 1, md: 2 }} gap={4}>
                      {group.sliders.map(({ key, label, min, max, ...slider }) => (
                        <SliderField
                          key={key}
                          label={label}
                          // An imported value outside the usual range stays reachable.
                          min={Math.min(min, settings[key])}
                          max={Math.max(max, settings[key])}
                          value={settings[key]}
                          onValueChange={(value) => update({ [key]: value })}
                          {...slider}
                        />
                      ))}
                    </Grid>
                    {group.title === "Pips" && (
                      <SwitchField
                        label="Fixed gap"
                        checked={settings.pip_gap_static}
                        onCheckedChange={(checked) => update({ pip_gap_static: checked })}
                      />
                    )}
                  </Section>
                ))}
                <Section as="h3" size="sm" title="Colour">
                  <Inline gap={6}>
                    <Field label="Colour" orientation="horizontal">
                      <Input
                        type="color"
                        aria-label="Colour"
                        value={toHex(settings.color_r, settings.color_g, settings.color_b)}
                        onChange={(event) => {
                          const [color_r, color_g, color_b] = fromHex(event.target.value);
                          update({ color_r, color_g, color_b });
                        }}
                      />
                    </Field>
                    <Field label="Outline" orientation="horizontal">
                      <Input
                        type="color"
                        aria-label="Outline colour"
                        value={toHex(settings.outline_color_r, settings.outline_color_g, settings.outline_color_b)}
                        onChange={(event) => {
                          const [outline_color_r, outline_color_g, outline_color_b] = fromHex(event.target.value);
                          update({ outline_color_r, outline_color_g, outline_color_b });
                        }}
                      />
                    </Field>
                  </Inline>
                  <SwitchField
                    label="Use the hero's crosshair"
                    checked={settings.themed}
                    onCheckedChange={(checked) => update({ themed: checked })}
                  />
                </Section>
              </Stack>
            </CardContent>
          </Card>
        </Section>

        <Section title="Preview">
          <Card className="flex-1">
            <CardContent>
              <Stack gap={4}>
                <Inline gap={4}>
                  <Field label="Screen" orientation="horizontal">
                    <Segmented
                      value={resolution}
                      onValueChange={(next) => void setResolution(next)}
                      size="sm"
                      width="hug"
                    >
                      {RESOLUTIONS.map((value) => (
                        <SegmentedItem key={value} value={value}>
                          {RESOLUTION_LABELS[value]}
                        </SegmentedItem>
                      ))}
                    </Segmented>
                  </Field>
                  <Field label="Backdrop" orientation="horizontal">
                    <Segmented value={backdrop} onValueChange={setBackdrop} size="sm" width="hug">
                      {Object.entries(BACKDROP_LABELS).map(([value, label]) => (
                        <SegmentedItem key={value} value={value}>
                          {label}
                        </SegmentedItem>
                      ))}
                    </Segmented>
                  </Field>
                </Inline>
                {codec.isError ? (
                  <ErrorState
                    title="The crosshair could not be drawn"
                    description="The crosshair module did not load."
                    onRetry={() => void codec.refetch()}
                    retrying={codec.isFetching}
                  />
                ) : (
                  <Preview
                    image={image}
                    backdrop={backdrop}
                    zoom={Number(zoom)}
                    resolutionLabel={RESOLUTION_LABELS[resolution]}
                    zoomControl={
                      <Segmented value={zoom} onValueChange={setZoom} size="sm" width="hug" aria-label="Zoom">
                        {ZOOMS.map((value) => (
                          <SegmentedItem key={value} value={value}>
                            {value}×
                          </SegmentedItem>
                        ))}
                      </Segmented>
                    }
                  />
                )}
                <Inline gap={2}>
                  <CopyButton variant="outline" icon={Link} text={imageLink ?? ""} disabled={!imageLink}>
                    Copy image link
                  </CopyButton>
                  {typeof image === "string" ? (
                    <Button variant="outline" asChild>
                      <a href={image} download={`crosshair-${resolution}p.png`}>
                        <Download data-icon="inline-start" />
                        Download image
                      </a>
                    </Button>
                  ) : (
                    <Button variant="outline" disabled>
                      <Download data-icon="inline-start" />
                      Download image
                    </Button>
                  )}
                </Inline>
              </Stack>
            </CardContent>
          </Card>
        </Section>
        <Card>
          <CardHeader>
            <CardTitle>Crosshair code</CardTitle>
          </CardHeader>
          <CardContent>
            <Stack gap={3}>
              {shownCode ? (
                <Code size="lg" className="break-all">
                  {shownCode}
                </Code>
              ) : (
                <Text variant="label">{codec.isError ? "The crosshair encoder did not load." : "Encoding…"}</Text>
              )}
              <Inline gap={2}>
                <CopyButton text={shownCode ?? ""} disabled={!shownCode}>
                  Copy code
                </CopyButton>
              </Inline>
            </Stack>
          </CardContent>
        </Card>
      </Grid>
    </PageShell>
  );
}

function Preview({
  image,
  backdrop,
  zoom,
  resolutionLabel,
  zoomControl,
}: {
  /** A data URL; `null` when the crosshair is too large to draw, `undefined` until the page can draw. */
  image: string | null | undefined;
  backdrop: Backdrop;
  zoom: number;
  resolutionLabel: string;
  /** Picks the zoom, beside the enlarged view's label. */
  zoomControl: React.ReactNode;
}) {
  if (image === null) {
    return (
      <ErrorState
        title="This crosshair is too large to draw"
        description="Make the dot, the pips or their gap smaller."
      />
    );
  }
  if (image === undefined) return <LoadingState label="crosshair" />;

  const views = [
    {
      id: "true-size",
      label: "True size",
      scale: 1,
      alt: `The crosshair at its true size on a ${resolutionLabel} screen`,
    },
    {
      id: "enlarged",
      label: "Enlarged",
      control: zoomControl,
      scale: zoom,
      alt: `The crosshair enlarged ${zoom} times, each pixel drawn as a square`,
    },
  ];
  return (
    <Grid columns={{ base: 1, md: 2 }} gap={4}>
      {views.map((view) => (
        <Stack key={view.id} gap={2}>
          {/* Both label rows are as tall as the zoom control, so the two stages start level. */}
          <Inline justify="between" wrap="nowrap" className="min-h-8">
            <Text variant="label">{view.label}</Text>
            {view.control}
          </Inline>
          <PixelStage backdrop={backdrop} className="min-h-56 flex-1">
            <PixelImage src={image} scale={view.scale} alt={view.alt} />
          </PixelStage>
        </Stack>
      ))}
    </Grid>
  );
}

/**
 * A button that imports the crosshair code on the clipboard at once, or else opens a small popover to paste one into,
 * which loads as it changes and closes on a valid code.
 */
function ImportCodeButton({ onImport }: { onImport: (code: string) => Promise<string | null> }) {
  const codeId = useId();
  const [open, setOpen] = useState(false);
  const [draft, setDraft] = useState("");
  const [error, setError] = useState<string | null>(null);

  const load = async (value: string) => {
    setDraft(value);
    if (!value.trim()) return setError(null);
    const failure = await onImport(value);
    setError(failure);
    if (!failure) {
      setOpen(false);
      setDraft("");
    }
  };

  return (
    <Popover
      open={open}
      onOpenChange={(next) => {
        setOpen(next);
        if (next) return;
        setDraft("");
        setError(null);
      }}
    >
      <PopoverTrigger asChild>
        <Button
          variant="outline"
          size="icon-sm"
          aria-label="Import a crosshair code"
          title="Import a crosshair code"
          onClick={(event) => {
            if (open) return;
            // Opening waits for the clipboard: a code on it is imported without showing the popover at all.
            event.preventDefault();
            void (async () => {
              const clipboard = await navigator.clipboard?.readText().catch(() => "");
              if (clipboard && isCrosshairCode(clipboard.trim())) {
                const failure = await onImport(clipboard);
                if (!failure) return;
                setDraft(clipboard);
                setError(failure);
              }
              setOpen(true);
            })();
          }}
        >
          <ClipboardPaste />
        </Button>
      </PopoverTrigger>
      <PopoverContent align="end" aria-label="Import a crosshair code" className="w-80">
        <Field label="Crosshair code" htmlFor={codeId} error={error}>
          <Textarea
            id={codeId}
            value={draft}
            onChange={(event) => void load(event.target.value)}
            placeholder="DL.AQHL887tKLUv_WAF… or citadel_crosshair_dot_size 4; …"
            spellCheck={false}
            autoCapitalize="off"
            autoComplete="off"
            autoCorrect="off"
            rows={3}
            className="font-mono break-all"
          />
        </Field>
      </PopoverContent>
    </Popover>
  );
}

/** A button that opens the crosshairs bookmarked on this browser; picking one loads it. */
function BookmarksButton({
  bookmarks,
  onLoad,
  onRemove,
}: {
  bookmarks: CrosshairBookmark[];
  onLoad: (code: string) => Promise<string | null>;
  onRemove: (code: string) => void;
}) {
  const [open, setOpen] = useState(false);
  const [error, setError] = useState<string | null>(null);
  return (
    <Popover
      open={open}
      onOpenChange={(next) => {
        setOpen(next);
        setError(null);
      }}
    >
      <PopoverTrigger asChild>
        <Button
          variant="outline"
          size="icon-sm"
          aria-label={`Bookmarked crosshairs (${bookmarks.length})`}
          title="Bookmarked crosshairs"
          className="relative"
        >
          <Library />
          {bookmarks.length > 0 && (
            // Pulled in over the icon button, which is small enough that the default corner leaves it floating.
            <CornerBadge tone="primary" aria-hidden="true" className="-inset-e-0.5 -top-0.5">
              {bookmarks.length}
            </CornerBadge>
          )}
        </Button>
      </PopoverTrigger>
      <PopoverContent align="end" aria-label="Bookmarked crosshairs" className="w-80 p-2">
        {bookmarks.length === 0 ? (
          <Text variant="label" className="p-2">
            No bookmarks yet. Bookmark a crosshair to find it here again; bookmarks stay on this browser.
          </Text>
        ) : (
          <Stack gap={1}>
            {bookmarks.map((bookmark) => (
              <BookmarkRow
                key={bookmark.code}
                bookmark={bookmark}
                onLoad={async () => {
                  const failure = await onLoad(bookmark.code);
                  setError(failure);
                  if (!failure) setOpen(false);
                }}
                onRemove={() => onRemove(bookmark.code)}
              />
            ))}
            {error && (
              <Text variant="label" className="p-2">
                {error}
              </Text>
            )}
          </Stack>
        )}
      </PopoverContent>
    </Popover>
  );
}

function BookmarkRow({
  bookmark,
  onLoad,
  onRemove,
}: {
  bookmark: CrosshairBookmark;
  onLoad: () => void;
  onRemove: () => void;
}) {
  const codec = useQuery(crosshairCodecQueryOptions).data;
  const image = useMemo(() => {
    const settings = codec && decodeOrUndefined(codec, bookmark.code);
    const drawn = settings && codec?.render(settings, 1080);
    return drawn ? toPngDataUrl(drawn) : undefined;
  }, [codec, bookmark.code]);
  const saved = new Date(bookmark.savedAt).toLocaleDateString(undefined, { dateStyle: "medium" });
  return (
    <Inline gap={1} wrap="nowrap">
      <OptionRow
        className="min-w-0 flex-1"
        leading={
          <PixelStage size="sm" backdrop="game">
            {image && <PixelImage src={image} alt="" />}
          </PixelStage>
        }
        description={bookmark.code}
        onClick={onLoad}
      >
        Bookmarked {saved}
      </OptionRow>
      <Button variant="ghost" size="icon-sm" aria-label={`Remove the bookmark from ${saved}`} onClick={onRemove}>
        <BookmarkX />
      </Button>
    </Inline>
  );
}

/** The settings of `code`, or `undefined` when it is not a crosshair code. */
function decodeOrUndefined(codec: CrosshairCodec, code: string): CrosshairSettings | undefined {
  if (!isCrosshairCode(code)) return undefined;
  try {
    return codec.decode(code);
  } catch {
    return undefined;
  }
}
