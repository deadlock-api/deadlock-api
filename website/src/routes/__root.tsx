import interWoff2 from "@fontsource-variable/inter/files/inter-latin-wght-normal.woff2?url";
/// <reference types="vite/client" />
import barlowCondensedBoldWoff2 from "@fontsource/barlow-condensed/files/barlow-condensed-latin-700-normal.woff2?url";
import { QueryErrorResetBoundary } from "@tanstack/react-query";
import { HeadContent, Outlet, Scripts, createRootRouteWithContext, useRouterState } from "@tanstack/react-router";
import { Agentation } from "agentation";
import { throttle } from "nuqs";
import { NuqsAdapter } from "nuqs/adapters/tanstack-router";
import * as React from "react";
import { Component, type ErrorInfo, type ReactNode } from "react";

import { ApiErrorFallback } from "~/components/app/ApiErrorFallback";
import { AppSidebar, MobileMenuButton } from "~/components/app/AppSidebar";
import { Breadcrumbs } from "~/components/app/Breadcrumbs";
import { FindOnPage } from "~/components/app/FindOnPage";
import { LiveSeasonFlock } from "~/components/app/LiveSeasonFlock";
import { LiveSeasonSky } from "~/components/app/LiveSeasonSky";
import { PendingNavigation } from "~/components/app/PendingNavigation";
import { ThemeProvider } from "~/components/app/ThemeProvider";
import { FeedbackWidget } from "~/components/features/annotate/FeedbackWidget";
import { AppBody, AppFrame } from "~/components/patterns/page/AppFrame";
import { SeasonGarland } from "~/components/patterns/page/SeasonScene";
import { SkipLink } from "~/components/ui/skip-link";
import { Toaster } from "~/components/ui/sonner";
import { Stack } from "~/components/ui/stack";
import { TooltipProvider } from "~/components/ui/tooltip";
import { getAnalytics } from "~/lib/analytics";
import { ANALYTICS_TABS } from "~/lib/analytics-tabs";
import { installChunkReloadHandlers, isChunkLoadError, reloadOnceForStaleChunk } from "~/lib/chunk-reload";
import { runWhenIdle } from "~/lib/idle";
import { readPreferences } from "~/lib/preferences.isomorphic";
import { catchPrefetch, ensureCached } from "~/lib/prefetch-safe";
import { seasonScript } from "~/lib/season";
import { seo } from "~/lib/seo";
import type { RouterContext } from "~/router";

import appCss from "~/styles/tailwind.css?url";

const defaultSeo = seo({
  title: "Deadlock API",
  description: "Deadlock analytics, builds, and developer APIs powered by live match data.",
  path: "/",
});

export const Route = createRootRouteWithContext<RouterContext>()({
  beforeLoad: () => ({ preferences: readPreferences() }),
  loader: async ({ context: { queryClient }, location }) => {
    // Only serialize catalogs used by the current page. In particular, game
    // hubs need none and Deadlockdle uses separate, full-detail queries.
    const pathname = location.pathname.replace(/\/$/, "") || "/";
    const isAnalytics = pathname.startsWith("/analytics/");
    const isGameAnalytics = /^\/analytics\/games(?:\/|$)/.test(pathname);
    const isPlayerTracker = pathname.startsWith("/tracker/players/");
    // Each catalog is caught on its own: an assets API outage leaves the pages to their loading and error states
    // instead of failing every route. A chunk that fails to import still fails the loader.
    const preloads: Promise<unknown>[] = [];

    if (
      (isAnalytics && !isGameAnalytics) ||
      isPlayerTracker ||
      pathname === "/community/heatmap" ||
      pathname === "/community/leaderboard" ||
      /^\/patches(\/|$)/.test(pathname) ||
      pathname === "/games/flashcards/heroes" ||
      pathname.startsWith("/streamkit/widgets/")
    ) {
      preloads.push(
        import("~/queries/asset-queries").then(({ heroesQueryOptions }) =>
          catchPrefetch(ensureCached(queryClient, heroesQueryOptions)),
        ),
      );
    }
    // The heatmap's rank filter renders nothing until the ranks arrive, so without them its filter bar reflows.
    if (
      isAnalytics ||
      isPlayerTracker ||
      pathname === "/community/badge-distribution" ||
      pathname === "/community/heatmap"
    ) {
      preloads.push(
        import("~/queries/ranks-query").then(({ ranksQueryOptions }) =>
          catchPrefetch(ensureCached(queryClient, ranksQueryOptions)),
        ),
      );
    }
    // The patches and seasons every date filter resolves its period against (`usePeriodLists`), so the server and the
    // browser resolve the same bounds. The page's own loader often needs them too; the two share one request.
    if (
      pathname === "/" ||
      isAnalytics ||
      isPlayerTracker ||
      pathname === "/tracker/demo" ||
      pathname === "/community/heatmap" ||
      pathname === "/community/badge-distribution"
    ) {
      preloads.push(import("~/queries/asset-queries").then(({ loadPeriodLists }) => loadPeriodLists(queryClient)));
    }
    // Not the hero stat views: they show no items, and the list embedded 200 KB into each of their pages. A hero's
    // own page (its best items) and the item and ability pages still get it.
    const heroSegment = /^\/analytics\/heroes(?:\/([^/]+))?\/?$/.exec(pathname)?.[1] ?? null;
    const isHeroStatView =
      /^\/analytics\/heroes(?:\/|$)/.test(pathname) &&
      (heroSegment === null || (Object.values(ANALYTICS_TABS.heroes) as string[]).includes(heroSegment));
    if (
      (/^\/analytics\/(heroes|items|abilities)(?:\/|$)/.test(pathname) && !isHeroStatView) ||
      pathname === "/games/flashcards/items" ||
      pathname === "/games/flashcards/item-upgrades"
    ) {
      preloads.push(
        import("~/queries/asset-queries").then(({ itemUpgradesQueryOptions }) =>
          catchPrefetch(ensureCached(queryClient, itemUpgradesQueryOptions)),
        ),
      );
    }
    await Promise.all(preloads);
  },
  head: () => {
    // No site-wide title or robots tag: every page's head names itself, and a 404 or error page renders its own title
    // and "noindex". A default here came first in the server HTML and contradicted them ("index, follow" is what no
    // robots tag means anyway).
    return {
      meta: [
        { charSet: "utf-8" },
        { name: "viewport", content: "width=device-width, initial-scale=1" },
        {
          name: "keywords",
          content:
            "Deadlock, API, Game, Data, Images, Stats, Heroes, Items, Weapons, Abilities, Leaderboard, Analytics",
        },
        // ds-allow color-literal: a meta tag cannot read CSS variables; mirrors --primary
        { name: "theme-color", content: "#fa4454" },
        { property: "og:site_name", content: "Deadlock API" },
        { property: "twitter:domain", content: "deadlock-api.com" },
        // No image size here: a page cannot remove a parent's tag, and a hero page's card art is not 1200x630.
        ...defaultSeo.meta.filter(
          (tag) => !("title" in tag) && !("property" in tag && tag.property.startsWith("og:image:")),
        ),
      ],
      links: [
        { rel: "stylesheet", href: appCss, fetchPriority: "high" },
        { rel: "icon", type: "image/ico", href: "/favicon.ico" },
        { rel: "icon", type: "image/webp", href: "https://deadlock-api.com/favicon.webp" },
        { rel: "icon", type: "image/png", href: "https://deadlock-api.com/favicon.png" },
        { rel: "manifest", href: "/manifest.webmanifest" },
        { rel: "api-catalog", href: "/.well-known/api-catalog" },
        // `font-display: optional` keeps a face only if it arrives in the first render's block window, so the body
        // (one variable file for every weight) and the condensed titles are fetched ahead of the CSS that names them.
        ...[interWoff2, barlowCondensedBoldWoff2].map((href) => ({
          rel: "preload",
          href,
          as: "font",
          type: "font/woff2",
          crossOrigin: "anonymous" as const,
        })),
      ],
    };
  },
  component: RootComponent,
});

interface QueryErrorBoundaryProps {
  onReset: () => void;
  fallbackRender: (props: { resetErrorBoundary: () => void }) => ReactNode;
  children: ReactNode;
}

interface QueryErrorBoundaryState {
  hasError: boolean;
}

class QueryErrorBoundary extends Component<QueryErrorBoundaryProps, QueryErrorBoundaryState> {
  state: QueryErrorBoundaryState = { hasError: false };

  static getDerivedStateFromError(): QueryErrorBoundaryState {
    return { hasError: true };
  }

  componentDidCatch(error: Error, info: ErrorInfo) {
    if (isChunkLoadError(error)) {
      reloadOnceForStaleChunk();
      return;
    }
    console.error("QueryErrorBoundary caught:", error, info);
  }

  resetErrorBoundary = () => {
    this.props.onReset();
    this.setState({ hasError: false });
  };

  render() {
    if (this.state.hasError) {
      return this.props.fallbackRender({ resetErrorBoundary: this.resetErrorBoundary });
    }
    return this.props.children;
  }
}

if (typeof window !== "undefined") {
  installChunkReloadHandlers();
}

function RootComponent() {
  const pathname = useRouterState({ select: (s) => s.location.pathname });
  const isWidgetEmbed = pathname.startsWith("/streamkit/widgets/");

  React.useEffect(() => {
    if (isWidgetEmbed) return;
    // PostHog is ~90 KB gzip; started right after hydration it competed with the route's chunks and API calls. Idle
    // time, at most 2s later, still records a quick visit. An experiment that needs its flags starts it at once.
    return runWhenIdle(() => void getAnalytics(), 2000, 1000);
  }, [isWidgetEmbed]);

  const { queryClient } = Route.useRouteContext();
  React.useEffect(() => {
    if (isWidgetEmbed) return;
    // The catalogs every analytics loader waits on, warmed in idle time on any page (the home page included), so the
    // first click into analytics does not stall on them.
    const warm = () =>
      void Promise.all([import("~/queries/asset-queries"), import("~/queries/ranks-query")]).then(
        ([{ heroesQueryOptions, rankedSeasonsQueryOptions }, { ranksQueryOptions }]) =>
          Promise.all([
            catchPrefetch(ensureCached(queryClient, rankedSeasonsQueryOptions)),
            catchPrefetch(ensureCached(queryClient, heroesQueryOptions)),
            catchPrefetch(ensureCached(queryClient, ranksQueryOptions)),
          ]),
      );
    return runWhenIdle(warm, 3000, 1500);
  }, [isWidgetEmbed, queryClient]);

  if (isWidgetEmbed) {
    return (
      <RootDocument bare>
        <Outlet />
      </RootDocument>
    );
  }

  return (
    <RootDocument>
      <ThemeProvider>
        {/* Not debounce: a debounced key reads its old value for a frame when the URL update lands. Fields that
            update per keystroke or drag pass history "replace" so they do not add a history entry each time. */}
        <NuqsAdapter defaultOptions={{ history: "push", limitUrlUpdates: throttle(50) }}>
          <TooltipProvider>
            <SkipLink />
            <div className="flex min-h-screen">
              <AppSidebar />
              <main id="main-content" className="min-w-0 flex-1 overflow-x-clip md:ps-64">
                <MobileMenuButton />
                <LiveSeasonSky />
                <AppFrame>
                  <SeasonGarland />
                  <Stack gap={4} className="flex-1">
                    <Breadcrumbs />
                    <PendingNavigation className="flex flex-1 flex-col">
                      <Stack gap={0} className="flex-1">
                        <QueryErrorResetBoundary>
                          {({ reset }) => (
                            <QueryErrorBoundary
                              onReset={reset}
                              fallbackRender={({ resetErrorBoundary }) => (
                                <ApiErrorFallback resetErrorBoundary={resetErrorBoundary} />
                              )}
                            >
                              <Outlet />
                            </QueryErrorBoundary>
                          )}
                        </QueryErrorResetBoundary>
                      </Stack>
                    </PendingNavigation>
                  </Stack>
                </AppFrame>
                <LiveSeasonFlock />
              </main>
            </div>
            {/* Keep notification actions clear of the fixed feedback launcher. */}
            <Toaster offset={{ bottom: 80 }} mobileOffset={{ bottom: 80 }} />
            <FindOnPage />
            {import.meta.env.DEV ? <Agentation /> : <FeedbackWidget />}
          </TooltipProvider>
        </NuqsAdapter>
      </ThemeProvider>
    </RootDocument>
  );
}

function RootDocument({ children, bare = false }: { children: React.ReactNode; bare?: boolean }) {
  return (
    <html lang="en" suppressHydrationWarning>
      <head>
        <HeadContent />
        {/* The seasonal theme, by the visitor's own date, before the body paints. A stream overlay keeps its viewer's
            look in every season. */}
        {!bare && <script dangerouslySetInnerHTML={{ __html: seasonScript() }} />}
      </head>
      <AppBody variant={bare ? "bare" : "page"}>
        {children}
        <Scripts />
      </AppBody>
    </html>
  );
}
