import { useLocation } from "@tanstack/react-router";
import { Code } from "lucide-react";

import { SeasonMotionSwitch } from "~/components/app/SeasonMotionSwitch";
import { SocialLinks } from "~/components/domain/brand/BrandIcons";
import { SmartLink } from "~/components/domain/navigation/SmartLink";
import { AiSearch } from "~/components/features/ai-search/AiSearch";
import { SideNav, SideNavFooter, SideNavGroup, SideNavItem } from "~/components/patterns/navigation/SideNav";
import {
  SideNavBrand,
  SideNavDrawer,
  SideNavHeader,
  SideNavShell,
} from "~/components/patterns/navigation/SideNavShell";
import { SeasonOnly } from "~/components/patterns/page/SeasonScene";
import { Stack } from "~/components/ui/stack";
import { useRecapOpen } from "~/hooks/useRecapOpen";
import { TRACKER_DEMO_PATH, useTrackerHome } from "~/hooks/useTrackerHome";
import { API_ORIGIN } from "~/lib/constants";
import { SEASONAL_THEMES } from "~/lib/season";
import { bottomNavLinks, type NavLink, navGroups, topLinks, yearRecapLink } from "~/lib/site-nav";

function isActive(pathname: string, to: string) {
  if (to === "/") return pathname === "/";
  // Tracker profiles belong to the tracker hub's navigation entry.
  if (/^\/tracker\/players\/\d+/.test(pathname)) return to === TRACKER_DEMO_PATH;
  // The entry's own page or one beneath it: `/analytics/players` is not active on a `/analytics/playersX`.
  return pathname === to || pathname.startsWith(`${to}/`);
}

/** `href` is where the entry leads when that differs from the section it stands for (the tracker's own profile). */
function NavItem({ link, href = link.to }: { link: NavLink; href?: string }) {
  const active = useLocation({ select: (location) => isActive(location.pathname, link.to) });
  const exact = useLocation({ select: (location) => (location.pathname.replace(/\/$/, "") || "/") === href });
  const Icon = link.icon;
  return (
    // The entry of the section a page is in is current, but only the page's own entry is that page.
    <SideNavItem
      asChild
      active={active}
      aria-current={active ? (exact ? "page" : "true") : undefined}
      variant={link.special ? "highlight" : "default"}
    >
      <SmartLink href={href}>
        <Icon />
        <span className="truncate">{link.label}</span>
      </SmartLink>
    </SideNavItem>
  );
}

function SidebarContent() {
  const trackerHome = useTrackerHome();
  const recapOpen = useRecapOpen();
  return (
    <>
      <SideNavHeader>
        <SideNavBrand asChild>
          <SmartLink href="/">
            {/* Both marks are in the markup and the theme shows one (season.css), so a season set by the visitor's own
                date never re-renders the sidebar. The seasonal ones are lazy: a hidden one is never fetched. */}
            <img
              data-slot="brand-logo"
              src="https://deadlock-api.com/favicon.webp"
              alt="Deadlock API Logo"
              width={32}
              height={32}
              className="aspect-square object-contain"
            />
            {SEASONAL_THEMES.map((theme) => (
              <img
                key={theme.id}
                data-slot="brand-logo-season"
                data-season={theme.id}
                src={theme.logo}
                alt="Deadlock API Logo"
                width={32}
                height={32}
                loading="lazy"
                className="aspect-square object-contain"
              />
            ))}
            <span className="truncate">Deadlock API</span>
          </SmartLink>
        </SideNavBrand>
      </SideNavHeader>

      <AiSearch size="sm" className="px-3 pt-3" />

      <SideNav aria-label="Main" className="flex-1 overflow-y-auto px-3 pt-3 pb-1">
        <SideNavGroup>
          {topLinks.map((link) => (
            <NavItem key={link.to} link={link} />
          ))}
          {recapOpen && <NavItem link={yearRecapLink} />}
        </SideNavGroup>
        {navGroups.map((group) => (
          <SideNavGroup key={group.label} label={group.label}>
            {group.links.map((link) => (
              <NavItem key={link.to} link={link} href={link.to === TRACKER_DEMO_PATH ? trackerHome : link.to} />
            ))}
          </SideNavGroup>
        ))}
        {/* The API, its live traffic, the ingest tool and the privacy page: entries like every other, not a stack of footer buttons. */}
        <SideNavGroup label="Resources">
          <SideNavItem asChild>
            <a href={`${API_ORIGIN}/docs`} target="_blank" rel="noopener noreferrer">
              <Code />
              <span className="truncate">API Documentation</span>
            </a>
          </SideNavItem>
          {bottomNavLinks.map((link) => (
            <NavItem key={link.to} link={link} />
          ))}
        </SideNavGroup>
      </SideNav>

      <SideNavFooter>
        <Stack gap={2}>
          {/* Shown only in a seasonal theme, from the first paint; stops its motion (WCAG 2.2.2). */}
          <SeasonOnly className="px-2 pt-1">
            <SeasonMotionSwitch />
          </SeasonOnly>
          <SocialLinks />
        </Stack>
      </SideNavFooter>
    </>
  );
}

export function MobileMenuButton() {
  return (
    <SideNavDrawer>
      <SidebarContent />
    </SideNavDrawer>
  );
}

export function AppSidebar() {
  return (
    <SideNavShell>
      <SidebarContent />
    </SideNavShell>
  );
}
