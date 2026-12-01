import { createFileRoute } from "@tanstack/react-router";
import type { Ability } from "deadlock_api_client";
import { motion } from "framer-motion";
import { Volume2, VolumeX } from "lucide-react";
import { type RefObject, useCallback, useEffect, useId, useMemo, useRef, useState } from "react";

import { PlayButton } from "~/components/domain/minigames/PlayButton";
import { RevealCaption } from "~/components/domain/minigames/RevealCaption";
import { AnswerStatsLink } from "~/components/features/deadlockdle/AnswerStatsLink";
import { GameShell, GameShellError, GameShellLoading } from "~/components/features/deadlockdle/GameShell";
import { GuessFeedback, wrongGuessMessage } from "~/components/features/deadlockdle/GuessFeedback";
import { GuessInput } from "~/components/features/deadlockdle/GuessInput";
import { HintReveal } from "~/components/features/deadlockdle/HintReveal";
import { PreviousGuesses } from "~/components/features/deadlockdle/PreviousGuesses";
import { ResultModal } from "~/components/features/deadlockdle/ResultModal";
import { useGuessFeedback } from "~/components/features/deadlockdle/use-guess-feedback";
import { Button } from "~/components/ui/button";
import { Field } from "~/components/ui/field";
import { ProgressBar } from "~/components/ui/progress-bar";
import { Slider } from "~/components/ui/slider";
import { Stack } from "~/components/ui/stack";
import { Text } from "~/components/ui/text";
import { useAbilities, useHeroes, useSounds, puzzleLoadError } from "~/lib/deadlockdle/queries";
import { FULL_KITS_DATE, heroPoolOn } from "~/lib/deadlockdle/roster";
import { getModeSeed, seededPick, seededRandom, validatePuzzleDateSearch } from "~/lib/deadlockdle/seed";
import { hasDisplayName } from "~/lib/deadlockdle/trivia-questions";
import { useDailyGame } from "~/lib/deadlockdle/use-daily-game";
import { capitalize } from "~/lib/format";
import { heroCodename } from "~/lib/hero-roster";
import { pageTitle, seo } from "~/lib/seo";
import { useStoredState } from "~/lib/use-stored-state";

export const Route = createFileRoute("/games_/deadlockdle/guess-sound")({
  component: GuessSound,
  validateSearch: validatePuzzleDateSearch,
  head: () =>
    seo({
      title: pageTitle("Guess the Sound - Deadlockdle"),
      description: "Can you identify the Deadlock ability from its sound? Listen and guess.",
      path: "/games/deadlockdle/guess-sound",
    }),
});

const MAX_ATTEMPTS = 4;

const VALID_ABILITY_TYPES = new Set(["signature", "ultimate", "innate"]);

interface PlayableSound {
  abilityName: string;
  url: string;
  heroCodename: string;
  heroName: string;
  heroId: number;
}

/** Every URL leaf of the sound tree with its slash-joined path, collected into one array as it recurses. */
function flattenUrls(obj: unknown, prefix = "", results: [string, string][] = []): [string, string][] {
  if (typeof obj === "string" && obj.startsWith("https://")) {
    results.push([prefix, obj]);
  } else if (obj && typeof obj === "object" && !Array.isArray(obj)) {
    for (const [k, v] of Object.entries(obj)) flattenUrls(v, prefix ? `${prefix}/${k}` : k, results);
  }
  return results;
}

const CAST_FILE = /^(.+?)_cast(_01)?$/;
const PARTIAL_CAST = /lyr|layer|pre_?cast|delay|global|distant|loop|_lp$/;

/** Sound folders of a hero filed under another name than its codename, by the codename. */
const FOLDER_CODENAMES: Readonly<Record<string, string>> = { geist: "ghost", mokrill: "krill" };

function compact(value: string): string {
  return value.replaceAll(/[^a-z0-9]/g, "");
}

function matchAbility(slug: string, heroAbilities: Ability[]): string | null {
  if (slug.length < 3 || /^a\d+$/.test(slug)) return null;

  for (const ability of heroAbilities) {
    if (compact(ability.class_name.toLowerCase()).includes(compact(slug))) return ability.name;
    if (compact(ability.name.toLowerCase()) === compact(slug)) return ability.name;
  }

  return null;
}

/**
 * Sound folders keep stale ability slots (Pocket's barrage sounds live under `a1_plasma_flux`,
 * Mirage's `a1_beetles` holds `mirage_a2_beetle_*`), so the file name is trusted over its folder. A file name starts
 * with the folder's codename (`gigawatt_storm_cloud_cast`) or, from `FULL_KITS_DATE`, also the hero's name
 * (`paradox_time_wall_cast` in `chrono`); `heroName` is null for days before it.
 */
function resolveAbilityName(
  path: string,
  heroCodename: string,
  heroName: string | null,
  heroAbilities: Ability[],
): string | null {
  const segments = path.toLowerCase().split("/");
  const fileMatch = segments.at(-1)?.match(CAST_FILE);
  if (!fileMatch) return null;

  const prefix = fileMatch[1];
  const stripPrefix = (name: string) => (prefix.startsWith(`${name}_`) ? prefix.slice(name.length + 1) : undefined);
  const fileSlugs = [
    prefix.match(/(?:^|_)a\d+_(.+)$/)?.[1],
    stripPrefix(heroCodename),
    heroName === null ? undefined : stripPrefix(compact(heroName.toLowerCase())),
    prefix,
  ];
  for (const slug of fileSlugs) {
    const name = slug ? matchAbility(slug, heroAbilities) : null;
    if (name) return name;
  }

  for (const segment of segments.slice(0, -1).reverse()) {
    const folderSlug = segment.match(/^a\d+_(.+)$/)?.[1];
    const name = folderSlug ? matchAbility(folderSlug, heroAbilities) : null;
    if (name) return name;
  }

  return null;
}

function extractPlayableSounds(
  soundsData: Record<string, unknown>,
  codenameMap: Map<string, { id: number; name: string }>,
  abilitiesByHero: Map<number, Ability[]>,
  date: string,
): PlayableSound[] {
  const fullKits = date >= FULL_KITS_DATE;
  const sounds: PlayableSound[] = [];
  const seen = new Set<string>();

  const abilities = soundsData.abilities;
  if (!abilities || typeof abilities !== "object") return sounds;

  for (const [heroCodename, heroAbilities] of Object.entries(abilities as Record<string, unknown>)) {
    if (heroCodename === "shared") continue;
    const heroInfo = codenameMap.get((fullKits ? FOLDER_CODENAMES[heroCodename] : undefined) ?? heroCodename);
    if (!heroInfo) continue;

    const heroAbilityList = abilitiesByHero.get(heroInfo.id);
    if (!heroAbilityList || heroAbilityList.length === 0) continue;

    const urls = flattenUrls(heroAbilities);
    for (const [path, url] of urls) {
      // Unprefixed `cast.mp3` files are shared leftovers — Abrams' `a2_charge/cast.mp3` sits next to
      // step sounds byte-identical to Dynamo's retired charged tackle. Only named files are trusted.
      const file = path.toLowerCase().split("/").at(-1) ?? "";
      if (PARTIAL_CAST.test(file)) continue;

      const abilityName = resolveAbilityName(path, heroCodename, fullKits ? heroInfo.name : null, heroAbilityList);
      if (!abilityName) continue;

      // Keyed on the hero id, not the codename: Pocket ships the same files under `pocket` and `synth`.
      const key = `${heroInfo.id}:${abilityName}`;
      if (seen.has(key)) continue;
      seen.add(key);

      sounds.push({
        abilityName,
        url,
        heroCodename,
        heroName: heroInfo.name,
        heroId: heroInfo.id,
      });
    }
  }

  return sounds;
}

function buildCodenameMap(
  heroes: { id: number; name: string; class_name: string }[],
): Map<string, { id: number; name: string }> {
  const map = new Map<string, { id: number; name: string }>();
  for (const hero of heroes) {
    const codename = heroCodename(hero.class_name);
    map.set(codename, { id: hero.id, name: hero.name });
  }
  for (const hero of heroes) {
    const nameLower = hero.name.toLowerCase().replaceAll(/\s+/g, "");
    if (!map.has(nameLower)) {
      map.set(nameLower, { id: hero.id, name: hero.name });
    }
  }
  return map;
}

function buildAbilitiesByHero(abilities: Ability[], date: string): Map<number, Ability[]> {
  const map = new Map<number, Ability[]>();
  for (const ability of abilities) {
    if (!ability.hero || !ability.ability_type || !VALID_ABILITY_TYPES.has(ability.ability_type)) continue;
    if (!hasDisplayName(ability, date)) continue;
    const list = map.get(ability.hero) ?? [];
    list.push(ability);
    map.set(ability.hero, list);
  }
  return map;
}

function startProgressLoop(
  audioRef: RefObject<HTMLAudioElement | null>,
  animRef: RefObject<number>,
  setProgress: (progress: number) => void,
) {
  const tick = () => {
    const audio = audioRef.current;
    if (audio?.duration) {
      setProgress(audio.currentTime / audio.duration);
    }
    if (audio && !audio.paused) {
      animRef.current = requestAnimationFrame(tick);
    }
  };
  animRef.current = requestAnimationFrame(tick);
}

const DEFAULT_VOLUME = 0.7;

/**
 * The clip is fetched whole and handed to the audio element as a blob URL. Streamed straight from the bucket, iOS
 * Safari could leave `play()` pending forever on its ranged requests: no sound, no `ended`, no error, and the button
 * stuck on "playing". A failed fetch falls back to the bucket URL, so the element can still try on its own.
 */
function useClipSource(url: string | null): string | undefined {
  const [clip, setClip] = useState<{ url: string; src: string } | null>(null);

  useEffect(() => {
    if (!url) return;
    const controller = new AbortController();
    let objectUrl: string | null = null;
    const load = async () => {
      const res = await fetch(url, { signal: controller.signal });
      if (!res.ok) throw new Error(`HTTP ${res.status}`);
      const blob = await res.blob();
      if (controller.signal.aborted) return;
      objectUrl = URL.createObjectURL(blob);
      setClip({ url, src: objectUrl });
    };
    load().catch(() => {
      if (!controller.signal.aborted) setClip({ url, src: url });
    });
    return () => {
      controller.abort();
      if (objectUrl) URL.revokeObjectURL(objectUrl);
    };
  }, [url]);

  return clip && clip.url === url ? clip.src : undefined;
}

function useAudioPlayer(url: string | null) {
  const audioRef = useRef<HTMLAudioElement | null>(null);
  const src = useClipSource(url);
  const [isPlaying, setIsPlaying] = useState(false);
  const [playFailed, setPlayFailed] = useState(false);
  const [progress, setProgress] = useState(0);
  const [duration, setDuration] = useState(0);
  // The saved level loads after hydration: read during the first render, it differed from the server's default.
  const [level, saveLevel] = useStoredState<number>("deadlockdle:sound-volume", () => DEFAULT_VOLUME, {
    // A saved 0 is an old mute (Mute used to store it): the next visit then played every clip in silence, and the
    // play button collected rage clicks. Mute is no longer saved, so a 0 starts over at the default.
    accept: (saved) => typeof saved === "number" && saved > 0 && saved <= 1,
  });
  // Muting keeps the level, so unmuting returns to it instead of to the default.
  const [muted, setMuted] = useState(false);
  const volume = muted ? 0 : level;
  const animRef = useRef<number>(0);
  const [prevUrl, setPrevUrl] = useState(url);

  if (prevUrl !== url) {
    setPrevUrl(url);
    setIsPlaying(false);
    setPlayFailed(false);
    setProgress(0);
    setDuration(0);
  }

  useEffect(() => {
    if (audioRef.current) {
      audioRef.current.volume = volume;
    }
  }, [volume]);

  const changeVolume = useCallback(
    (newVolume: number) => {
      setMuted(false);
      saveLevel(Math.max(0, Math.min(1, newVolume)));
    },
    [saveLevel],
  );

  const toggleMute = useCallback(() => {
    if (!muted && level > 0) {
      setMuted(true);
      return;
    }
    setMuted(false);
    // A level of 0 (saved by an older mute, or dragged there) has nothing to return to.
    if (level === 0) saveLevel(DEFAULT_VOLUME);
  }, [muted, level, saveLevel]);

  const stopProgressLoop = useCallback(() => {
    cancelAnimationFrame(animRef.current);
  }, []);

  // The clips last a second or two, so every press plays from the start: a press while playing means "again".
  // The button follows the element's own events rather than the press, so a clip that never starts cannot leave it
  // on "playing".
  const play = useCallback(() => {
    const audio = audioRef.current;
    if (!audio) return;

    setPlayFailed(false);
    audio.volume = volume;
    if (audio.readyState > HTMLMediaElement.HAVE_NOTHING) audio.currentTime = 0;
    audio.play().catch((error: unknown) => {
      // A press during a replay aborts the previous play() call; that is not a failure.
      if (error instanceof DOMException && error.name === "AbortError") return;
      setPlayFailed(true);
    });
  }, [volume]);

  const handlePlaying = useCallback(() => {
    setIsPlaying(true);
    setPlayFailed(false);
    stopProgressLoop();
    startProgressLoop(audioRef, animRef, setProgress);
  }, [stopProgressLoop]);

  const handleStopped = useCallback(() => {
    setIsPlaying(false);
    stopProgressLoop();
  }, [stopProgressLoop]);

  const handleEnded = useCallback(() => {
    handleStopped();
    setProgress(0);
  }, [handleStopped]);

  const handleError = useCallback(() => {
    handleStopped();
    setPlayFailed(true);
  }, [handleStopped]);

  const handleLoadedMetadata = useCallback(() => {
    if (audioRef.current) {
      setDuration(audioRef.current.duration);
      audioRef.current.volume = volume;
    }
  }, [volume]);

  useEffect(() => {
    return stopProgressLoop;
  }, [stopProgressLoop]);

  return {
    audioRef,
    src,
    isPlaying,
    playFailed,
    progress,
    duration,
    volume,
    changeVolume,
    toggleMute,
    play,
    audioEvents: {
      onPlaying: handlePlaying,
      onPause: handleStopped,
      onEnded: handleEnded,
      onError: handleError,
      onLoadedMetadata: handleLoadedMetadata,
    },
  };
}

function GuessSound() {
  const heroesQuery = useHeroes();
  const { data: heroes, isLoading: heroesLoading } = heroesQuery;
  const soundsQuery = useSounds();
  const { data: soundsData, isLoading: soundsLoading } = soundsQuery;
  const abilitiesQuery = useAbilities();
  const { data: rawAbilities, isLoading: abilitiesLoading } = abilitiesQuery;
  const { date: dateParam } = Route.useSearch();
  const { gameState, streakState, isFinished, submitGuess, date, isArchive } = useDailyGame(
    "guess-sound",
    MAX_ATTEMPTS,
    dateParam,
  );

  const [shakeKey, setShakeKey] = useState(0);
  const playErrorId = useId();
  const [feedbackType, showFeedback] = useGuessFeedback();

  const playableHeroes = useMemo(() => (heroes ? heroPoolOn(heroes, date) : []), [heroes, date]);

  const codenameMap = useMemo(() => buildCodenameMap(playableHeroes), [playableHeroes]);

  const abilitiesByHero = useMemo(
    () => (rawAbilities ? buildAbilitiesByHero(rawAbilities, date) : new Map<number, Ability[]>()),
    [rawAbilities, date],
  );

  const allSounds = useMemo(() => {
    if (!soundsData) return [];
    return extractPlayableSounds(soundsData, codenameMap, abilitiesByHero, date);
  }, [soundsData, codenameMap, abilitiesByHero, date]);

  const dailySound = useMemo(() => {
    if (allSounds.length === 0) return null;
    const seed = getModeSeed(date, "guess-sound");
    const rng = seededRandom(seed);
    return seededPick(allSounds, rng);
  }, [allSounds, date]);

  const {
    audioRef,
    src: clipSrc,
    isPlaying,
    playFailed,
    progress,
    duration,
    volume,
    changeVolume,
    toggleMute,
    play,
    audioEvents,
  } = useAudioPlayer(dailySound?.url ?? null);

  const hints = useMemo(() => {
    if (!dailySound) return [];

    const heroData = playableHeroes.find((h) => h.id === dailySound.heroId);
    const heroType = heroData?.hero_type ? capitalize(heroData.hero_type) : "Unknown";

    return [
      { label: "HERO TYPE", value: `${heroType} hero` },
      { label: "HERO", value: dailySound.heroName },
      { label: "INITIAL", value: `Ability name starts with "${dailySound.abilityName.charAt(0)}"` },
    ];
  }, [dailySound, playableHeroes]);

  const allAbilityNames = useMemo(() => {
    const names: { id: number; name: string }[] = [];
    const seen = new Set<string>();
    for (const sound of allSounds) {
      const lower = sound.abilityName.toLowerCase();
      if (seen.has(lower)) continue;
      seen.add(lower);
      names.push({ id: names.length, name: sound.abilityName });
    }
    if (rawAbilities) {
      const playableHeroIds = new Set(playableHeroes.map((h) => h.id));
      for (const ability of rawAbilities) {
        if (!ability.ability_type || !VALID_ABILITY_TYPES.has(ability.ability_type)) continue;
        if (!hasDisplayName(ability, date) || !ability.hero || !playableHeroIds.has(ability.hero)) continue;
        const lower = ability.name.toLowerCase();
        if (seen.has(lower)) continue;
        seen.add(lower);
        names.push({ id: ability.id, name: ability.name });
      }
    }
    return names;
  }, [allSounds, rawAbilities, playableHeroes, date]);

  const guessOptions = useMemo(() => {
    const guessedSet = new Set(gameState.guesses.map((g) => g.toLowerCase()));
    return allAbilityNames.filter((a) => !guessedSet.has(a.name.toLowerCase()));
  }, [allAbilityNames, gameState.guesses]);

  function handleGuess(_id: string | number, name: string) {
    if (!dailySound || isFinished) return;
    const correct = name.toLowerCase() === dailySound.abilityName.toLowerCase();
    submitGuess(name, correct);
    showFeedback(correct ? "correct" : "wrong");
    if (!correct) {
      setShakeKey((k) => k + 1);
    }
  }

  const isLoading = heroesLoading || soundsLoading || abilitiesLoading;

  // A failed query leaves no puzzle to build, so without this the loader would spin forever.
  const loadError = puzzleLoadError(heroesQuery, soundsQuery, abilitiesQuery);
  if (loadError.isError) {
    return (
      <GameShellError
        title="Guess the Sound"
        subtitle="Listen to the sound and name the ability"
        date={date}
        onRetry={loadError.retry}
        retrying={loadError.retrying}
      />
    );
  }

  if (isLoading || !dailySound) {
    return <GameShellLoading title="Guess the Sound" subtitle="Listen to the sound and name the ability" date={date} />;
  }

  const formattedDuration = duration > 0 ? `${duration.toFixed(1)}s` : "--";
  const isMuted = volume === 0;

  return (
    <GameShell
      title="Guess the Sound"
      subtitle="Listen to the sound and name the ability"
      totalAttempts={MAX_ATTEMPTS}
      usedAttempts={gameState.guesses.length}
      status={gameState.status}
      date={date}
    >
      <GuessFeedback
        type={feedbackType}
        triggerKey={shakeKey}
        message={
          feedbackType === "wrong"
            ? wrongGuessMessage(MAX_ATTEMPTS - gameState.guesses.length, hints[gameState.hintsRevealed - 1])
            : undefined
        }
      />

      {/* Outside the shaking wrapper: its key changes on every wrong guess, which would swap in a new, paused
          element while the old one keeps playing and the progress bar freezes. */}
      {/* eslint-disable-next-line jsx-a11y/media-has-caption -- Game sound effect used as puzzle content */}
      <audio ref={audioRef} src={clipSrc} preload="auto" aria-label="Ability sound clip" {...audioEvents}>
        <track kind="captions" />
      </audio>

      <motion.div
        key={shakeKey}
        animate={shakeKey > 0 ? { x: [-8, 8, -4, 4, 0] } : undefined}
        transition={{ duration: 0.35, ease: "easeInOut" }}
        className="flex flex-col items-center gap-4"
      >
        <PlayButton
          state={isPlaying ? "playing" : "idle"}
          label="sound"
          playingAction="replay"
          onClick={play}
          // Until the clip is fetched there is nothing to play; the fetch is a few kilobytes.
          disabled={!clipSrc}
          aria-busy={!clipSrc}
          aria-describedby={playFailed ? playErrorId : undefined}
          className="cursor-target size-16 sm:size-20 md:size-24"
        />

        {playFailed && (
          <Text as="p" id={playErrorId} variant="caption" tone="negative" align="center">
            The sound didn&apos;t play. Check that your device isn&apos;t muted and tap play again.
          </Text>
        )}

        <Stack gap={1.5} className="w-full max-w-xs">
          <ProgressBar value={progress} />
          <div className="flex justify-end font-mono text-xs text-muted-foreground tabular-nums">
            {formattedDuration}
          </div>
        </Stack>

        <Field label="Volume" labelDisplay="hidden" orientation="horizontal" className="w-full max-w-xs">
          <Button
            variant="ghost"
            size="icon-xs"
            onClick={toggleMute}
            aria-label={isMuted ? "Unmute" : "Mute"}
            className="cursor-target text-muted-foreground"
          >
            {isMuted ? <VolumeX className="size-4" /> : <Volume2 className="size-4" />}
          </Button>
          <Slider
            aria-label="Volume"
            // In percent, so assistive technology reads "70" like the label beside it, not 0.699999988.
            min={0}
            max={100}
            step={1}
            value={[Math.round(volume * 100)]}
            onValueChange={([next]) => changeVolume(next / 100)}
            className="cursor-target flex-1"
          />
          <span className="w-7 text-end font-mono text-xs text-muted-foreground tabular-nums">
            {Math.round(volume * 100)}
          </span>
        </Field>

        <RevealCaption revealed={isFinished}>
          <Text as="p" variant="label">
            {dailySound.abilityName}
          </Text>
          <Text as="p" variant="caption" tone="muted">
            {dailySound.heroName}
          </Text>
        </RevealCaption>
      </motion.div>

      {hints.length > 0 && <HintReveal hints={hints} revealedCount={gameState.hintsRevealed} />}

      <div className="flex justify-center">
        <GuessInput options={guessOptions} onSubmit={handleGuess} disabled={isFinished} label="Guess the ability" />
      </div>

      <PreviousGuesses guesses={gameState.guesses} answer={dailySound.abilityName} />

      <ResultModal
        open={isFinished}
        status={gameState.status}
        answer={dailySound.abilityName}
        mode="guess-sound"
        date={date}
        guesses={gameState.guesses}
        maxAttempts={MAX_ATTEMPTS}
        streakState={streakState}
        isArchive={isArchive}
      >
        <AnswerStatsLink mode="guess-sound" date={date} isArchive={isArchive} hero={dailySound.heroName} />
      </ResultModal>
    </GameShell>
  );
}
