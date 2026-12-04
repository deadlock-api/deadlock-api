import { cva, type VariantProps } from "class-variance-authority";
import type { ReactNode } from "react";

import { Disclosure } from "~/components/patterns/content/Disclosure";
import { cn } from "~/lib/utils";

// Page titles are condensed capitals: the broadcast voice of the site, one size per kind of page.
const titleVariants = cva("font-display font-bold tracking-wide text-balance uppercase", {
  variants: {
    size: {
      /** Data pages: the heading stays out of the way of filters and tables. */
      default: "text-3xl leading-none",
      /** Content pages: docs, tools, landing sections. */
      lg: "text-4xl leading-none",
      /** Hubs and marketing. */
      display: "text-5xl leading-none sm:text-6xl lg:text-7xl",
    },
  },
  defaultVariants: { size: "default" },
});

interface PageHeaderProps extends Omit<React.ComponentProps<"header">, "title">, VariantProps<typeof titleVariants> {
  title: ReactNode;
  description?: ReactNode;
  /** A display figure above the title, for a page that is about one number: the "404" of a missing page. */
  figure?: ReactNode;
  /** A small line above the title: a section name, a back link. */
  eyebrow?: ReactNode;
  /** A portrait, icon or avatar beside the title. Implies start alignment. */
  media?: ReactNode;
  /** Buttons and menus, on the trailing edge. */
  actions?: ReactNode;
  /** `start` on every page; `center` only for a short message page (not found, an error) that sits mid-screen. */
  align?: "center" | "start";
  /**
   * `h2` for a header under the page's own `<h1>` (a sample profile below the page that names it); `div` only for
   * previews that show a header inside another page.
   */
  as?: "h1" | "h2" | "div";
  /** Longer context, kept behind an "About this data" disclosure so the data stays above the fold. */
  children?: ReactNode;
}

/** The one `<h1>` of a page, unless `as` says otherwise. */
export function PageHeader({
  title,
  description,
  figure,
  eyebrow,
  media,
  actions,
  size,
  align = "start",
  as: Title = "h1",
  className,
  children,
  ...props
}: PageHeaderProps) {
  const centered = align === "center";
  return (
    <header
      data-slot="page-header"
      className={cn("flex shrink-0 flex-col gap-1", centered && "items-center text-center", className)}
      {...props}
    >
      <div className={cn("flex min-w-0 flex-wrap items-center gap-x-4 gap-y-2", centered && "justify-center")}>
        {media}
        {/* Beside actions and no media, the title keeps at least 16rem, so on a narrow page the actions wrap below it
            instead of squeezing it into a column of single words. */}
        <div
          className={cn(
            "flex min-w-0 flex-col gap-1",
            actions && !media ? "grow basis-3xs" : "flex-1",
            centered && "items-center",
          )}
        >
          {figure && (
            <p data-slot="page-header-figure" className="text-7xl font-bold tracking-tight text-primary tabular-nums">
              {figure}
            </p>
          )}
          {eyebrow && (
            <div data-slot="page-header-eyebrow" className="text-xs text-muted-foreground">
              {eyebrow}
            </div>
          )}
          <Title data-slot="page-header-title" data-size={size ?? "default"} className={titleVariants({ size })}>
            {/* An inline box starts at the first glyph however the title is aligned or wraps (a seasonal title cap). */}
            <span data-slot="page-header-title-text">{title}</span>
          </Title>
          {description && (
            <p
              className={cn("text-sm text-muted-foreground", size && size !== "default" && "max-w-2xl leading-relaxed")}
            >
              {description}
            </p>
          )}
        </div>
        {actions && <div className="flex max-w-full shrink-0 flex-wrap items-center gap-2">{actions}</div>}
      </div>
      {children && (
        <Disclosure
          variant="inline"
          size="sm"
          title="About this data"
          className={cn("max-w-3xl", centered && "[&>summary]:mx-auto")}
        >
          {children}
        </Disclosure>
      )}
    </header>
  );
}
