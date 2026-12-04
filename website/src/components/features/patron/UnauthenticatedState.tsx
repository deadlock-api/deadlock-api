import { Link } from "@tanstack/react-router";
import { ArrowRight, LogIn } from "lucide-react";

import { LogoutButton } from "~/components/features/patron/LogoutButton";
import { CalloutCard } from "~/components/patterns/content/CalloutCard";
import { Disclosure } from "~/components/patterns/content/Disclosure";
import { Step, Steps } from "~/components/patterns/content/Steps";
import {
  ComparisonCell,
  ComparisonColumn,
  ComparisonHeader,
  ComparisonRow,
  ComparisonTable,
} from "~/components/patterns/data-table/ComparisonTable";
import { Hero, HeroActions } from "~/components/patterns/page/Hero";
import { PageHeader } from "~/components/patterns/page/PageHeader";
import { PageShell } from "~/components/patterns/page/PageShell";
import { Section } from "~/components/patterns/page/Section";
import { Button } from "~/components/ui/button";
import { IconTile } from "~/components/ui/icon-tile";
import { Stack } from "~/components/ui/stack";
import { TableBody } from "~/components/ui/table";
import { Text } from "~/components/ui/text";
import { TextLink } from "~/components/ui/text-link";

const PATREON_URL = "https://www.patreon.com/c/manuelhexe";

/** One feature the free tier also has. A patron-only feature is a `ComparisonRow` with an empty free cell. */
function FreeAndPatronRow({ label }: { label: string }) {
  return (
    <ComparisonRow label={label}>
      <ComparisonCell included />
      <ComparisonCell included />
    </ComparisonRow>
  );
}

function PatronOnlyRow({ label }: { label: string }) {
  return (
    <ComparisonRow label={label}>
      <ComparisonCell />
      <ComparisonCell included />
    </ComparisonRow>
  );
}

export function UnauthenticatedState({ onLogin }: { onLogin: () => void }) {
  return (
    <PageShell density="content">
      <Hero>
        <PageHeader
          size="lg"
          title={
            <>
              Your matches. Updated <span className="text-primary">faster</span>.
            </>
          }
        />
        <HeroActions>
          <Button size="lg" onClick={onLogin}>
            <LogIn />
            Sign in with Patreon
          </Button>
          <Button size="lg" variant="outline" asChild>
            <a href={PATREON_URL} target="_blank" rel="noopener noreferrer">
              Become a Patron
              <ArrowRight />
            </a>
          </Button>
        </HeroActions>
        <Text as="p" variant="caption" tone="muted" className="text-center">
          Starting at $1.50/month for one prioritized account, every cent goes to infrastructure
        </Text>
      </Hero>

      <ComparisonTable
        highlightedColumn={1}
        label="Free and patron fetching compared"
        className="mx-auto w-full max-w-2xl"
      >
        <ComparisonHeader>
          <ComparisonColumn>Free</ComparisonColumn>
          <ComparisonColumn>Patron</ComparisonColumn>
        </ComparisonHeader>
        <TableBody>
          <FreeAndPatronRow label="Full API access" />
          <FreeAndPatronRow label="Match history & stats" />
          <PatronOnlyRow label="Dedicated queue with reserved resources" />
          <PatronOnlyRow label="Faster data updates" />
          <PatronOnlyRow label="Full match history from first to last game" />
          <PatronOnlyRow label="Player Tracker for your prioritized accounts" />
          <PatronOnlyRow label="1 prioritized account per $1.50/month, up to 100" />
          <PatronOnlyRow label="Swap accounts (a freed slot reopens after 24h)" />
          <PatronOnlyRow label="Accurate rank data from Steam" />
        </TableBody>
      </ComparisonTable>

      <Section title="How it works" className="mx-auto w-full max-w-2xl">
        <Steps>
          <Step title="Subscribe on Patreon at any tier.">
            <TextLink href={PATREON_URL} external className="self-start">
              Deadlock API on Patreon
            </TextLink>
          </Step>
          <Step title="Come back here and sign in with Patreon, so we can see your pledge." />
          <Step title="Add your Steam account. Its matches are fetched in the patron queue from then on, and you can open its Player Tracker.">
            <TextLink asChild className="self-start">
              <Link to="/tracker/demo">See a demo tracker profile</Link>
            </TextLink>
          </Step>
        </Steps>
      </Section>

      <Section title="Questions" className="mx-auto w-full max-w-2xl">
        <Stack gap={2}>
          <Disclosure variant="bordered" title="How many accounts do I get?" name="patron-faq">
            <Text as="p" tone="muted">
              One for every $1.50 of your monthly pledge, rounded to the nearest whole account: $1.50 gets 1, $3 gets 2,
              $15 gets 10. It tops out at 100 accounts, which is $150/month. Any pledge gets at least one.
            </Text>
          </Disclosure>
          <Disclosure variant="bordered" title="What is the Player Tracker?" name="patron-faq">
            <Text as="p" tone="muted">
              A profile for each of your prioritized accounts: full match history, rank progression, hero breakdowns,
              and the players you queue with and against. The demo profile linked above shows what it looks like.
            </Text>
          </Disclosure>
          <Disclosure variant="bordered" title="Can I change which accounts are prioritized?" name="patron-faq">
            <Text as="p" tone="muted">
              Yes. Remove an account on this page and add another. The removed account&apos;s slot opens again after 24
              hours.
            </Text>
          </Disclosure>
          <Disclosure variant="bordered" title="Where does the money go?" name="patron-faq">
            <Text as="p" tone="muted">
              Every cent goes to infrastructure: the servers behind the API and this site.
            </Text>
          </Disclosure>
        </Stack>
      </Section>
    </PageShell>
  );
}

export function NotSubscribedState() {
  return (
    <PageShell density="content">
      <PageHeader
        title="Welcome, Patron!"
        description="You're signed in but don't have an active subscription yet."
        actions={<LogoutButton />}
      />

      <CalloutCard
        media={
          <IconTile tone="primary" shape="circle" size="lg">
            <ArrowRight />
          </IconTile>
        }
        title="Get prioritized fetching"
        description="Subscribe on Patreon to unlock dedicated queue access with reserved resources. Your match data and stats will be fetched faster and more reliably, and upstreamed to Statlocker, Tracklock, Lockblaze, or your favorite stat tracking site."
        action={
          <Button size="lg" asChild>
            <a href={PATREON_URL} target="_blank" rel="noopener noreferrer">
              Subscribe on Patreon
              <ArrowRight />
            </a>
          </Button>
        }
        footer="Starting at $1.50/month, every cent goes to infrastructure"
      />

      <Text as="p" variant="caption" tone="muted" className="text-center">
        Pledged with another Patreon account? Log out here, then sign out on patreon.com too, or Patreon signs you back
        in with this one.
      </Text>
    </PageShell>
  );
}
