import type { Locator } from '@playwright/test';

/**
 * Locate an element by its tooltip text, tolerating the app moving `title`.
 *
 * `InstantTitleTooltip` replaces the browser's native tooltip with its own:
 * while an element is hovered it REMOVES the `title` attribute and stashes the
 * text in `data-instant-tooltip-title`, restoring it on unhover
 * (`src/components/layout/InstantTitleTooltip.tsx`).
 *
 * So `page.getByTitle(...)` stops matching an element the test has just
 * clicked, because the pointer is still over it. That is not a flake: it cost
 * four consecutive red CI runs on one assertion that re-checked a chip after
 * clicking it, while the same spec passed locally — including under 10x CPU
 * throttling — because the pointer state differed.
 *
 * This mirrors the two places the tooltip's own `tooltipText` looks, so a
 * locator built here matches in both states.
 */
export function byTooltip(scope: Locator, text: string): Locator {
  const escaped = text.replace(/"/g, '\\"');
  return scope.locator(
    `[title="${escaped}"], [data-instant-tooltip-title="${escaped}"]`
  );
}
