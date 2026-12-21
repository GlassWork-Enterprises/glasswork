import { expect, test, type Locator, type Page } from '@playwright/test';
import { getTauriCalls, seededSpreadsheetCellValue } from '../e2e/support/tauri-mock';
import { baseBundleUrl, PAIR_ALLOWANCE } from './support/bundles';
import { installLatencyProbe, keep, ms, probeReport, probeStart, type Spread } from './support/probe';
import { gotoWorkbench, SHEET_SESSION } from './support/workbench';

// The spreadsheet grid in the webview, by how many cells the window shows.
// The Tauri mock answers at once, so every number is frontend work; IPC and
// Rust time come on top. `@probe` prints the table; `@gate` is the
// pull-request check. See docs/latency.md.

/** A window that shows about 320 cells, and a maximized one of about 850. */
const SMALL = { width: 1440, height: 900 };
const LARGE = { width: 2560, height: 1400 };
/** Between inputs, so each one's work is over before the next begins. */
const SETTLE_MS = 260;

async function openGrid(page: Page, viewport: { width: number; height: number }, origin = ''): Promise<Locator> {
  await installLatencyProbe(page);
  await page.setViewportSize(viewport);
  const tile = await gotoWorkbench(page, SHEET_SESSION, {}, origin);
  const main = page.locator('main');
  await expect(tile.or(cell(main, 'A1'))).toBeVisible();
  if (await tile.isVisible()) await tile.click();
  await expect(cell(main, 'A1')).toHaveText(seededSpreadsheetCellValue(1, 1));
  return main;
}

function cell(main: Locator, ref: string): Locator {
  return main.locator(`[data-spreadsheet-cell="${ref}"]`).first();
}

/** Arrow keys around a square from B2, each given time to finish. */
async function pressArrows(page: Page, main: Locator, count: number): Promise<void> {
  await cell(main, 'B2').click();
  for (let index = 0; index < count; index += 1) {
    await page.keyboard.press(['ArrowDown', 'ArrowRight', 'ArrowUp', 'ArrowLeft'][index % 4]);
    await page.waitForTimeout(SETTLE_MS);
  }
}

test.describe('grid', () => {
  test.beforeAll(() => {
    // eslint-disable-next-line no-console
    console.log(
      '| Cells | Engine | Click: dispatch p50 / p95 | Arrow: dispatch p50 / p95 | Arrow: per-key work p50 | Typing: `input` dispatch p50 | Edit start or commit: `keydown` dispatch p95 / max | Scroll: work per event p50 / p95 | Scroll: frames over 33 / 50 ms of all | Scroll: frame gap p95 / worst |\n'
      + '|---:|---|---:|---:|---:|---:|---:|---:|---:|---:|',
    );
  });

  for (const viewport of [SMALL, LARGE]) {
    test(`${viewport.width}x${viewport.height} @probe: click, arrow keys, edit, scroll`, async ({ page, browserName }, testInfo) => {
      const main = await openGrid(page, viewport);
      const cells = await main.locator('[data-spreadsheet-cell]').count();

      await probeStart(page);
      for (const ref of ['B2', 'C4', 'D6', 'E3', 'B8', 'F5', 'C9', 'D2', 'E7', 'B5', 'C3', 'D8', 'E5', 'F2', 'B7', 'C6', 'D4', 'E9', 'F7', 'B3']) {
        await cell(main, ref).click();
        await page.waitForTimeout(SETTLE_MS);
      }
      const click = await probeReport(page);
      await cell(main, 'B2').click();
      await probeStart(page);
      await pressArrows(page, main, 32);
      const arrow = await probeReport(page);

      await cell(main, 'C3').click();
      const applies = async () => (await getTauriCalls(page)).filter((call) => call.cmd === 'spreadsheet_apply_operations').length;
      const appliedBefore = await applies();
      await probeStart(page);
      for (let index = 0; index < 8; index += 1) {
        await page.keyboard.type(String(1000 + index), { delay: SETTLE_MS });
        await page.keyboard.press('Enter');
        await page.waitForTimeout(SETTLE_MS);
      }
      const edit = await probeReport(page);
      expect(await applies()).toBe(appliedBefore + 8);

      // A million logical rows, then wheel through them.
      await page.evaluate(() => {
        // eslint-disable-next-line @typescript-eslint/no-explicit-any
        const mock = window as any;
        const state = mock.__TAURI_MOCK_SPREADSHEET_STATE__();
        state.sheets[0].declaredTotalRows = 1_000_000;
        state.sheets[0].declaredTotalCols = 16_384;
        state.sequence += 1;
        mock.__TAURI_MOCK_EMIT__('spreadsheet_model:cells_updated', {
          modelId: 'e2e-spreadsheet-model', actor: 'latency-probe', sequence: state.sequence,
          refetch: true, sheets: [], sheetNames: ['Sheet1'], columnWidths: [], rowHeights: [],
        });
      });
      await page.waitForTimeout(500);
      await main.getByTestId('spreadsheet-model-scroll').hover();
      await probeStart(page);
      for (let index = 0; index < 24; index += 1) {
        await page.mouse.wheel(0, 480);
        await page.waitForTimeout(SETTLE_MS);
      }
      const scroll = await probeReport(page);

      keep(testInfo, { browserName, viewport, cells, click, arrow, edit, scroll });
      // eslint-disable-next-line no-console
      console.log(
        `| ${cells} | ${browserName} `
        + `| ${ms(click.events.mousedown?.dispatch?.p50)} / ${ms(click.events.mousedown?.dispatch?.p95)} ms `
        + `| ${ms(arrow.events.keydown?.dispatch?.p50)} / ${ms(arrow.events.keydown?.dispatch?.p95)} ms `
        + `| ${ms(arrow.events.keydown?.work.p50)} ms `
        + `| ${ms(edit.events.input?.dispatch?.p50)} ms `
        + `| ${ms(edit.events.keydown?.dispatch?.p95)} / ${ms(edit.events.keydown?.dispatch?.max)} ms `
        + `| ${ms(scroll.events.scroll?.work.p50)} / ${ms(scroll.events.scroll?.work.p95)} ms `
        + `| ${scroll.framesOver33} / ${scroll.framesOver50} of ${scroll.frames?.n ?? 0} `
        + `| ${ms(scroll.frames?.p95)} / ${ms(scroll.worstFrameGapMs)} ms |`,
      );
    });
  }
});

/**
 * How much more an arrow key may cost in a window showing about 2.6 times
 * the cells.
 *
 * An arrow key rebuilds every visible cell today, so its cost follows the
 * cell count: 851 cells cost 1.4 to 1.7 times what 322 do in Chromium and
 * 1.2 to 1.6 times in WebKit, whose clock ticks in whole milliseconds
 * (docs/latency.md). Work that followed only the selection would give 1.
 * Each bound sits between its engine's largest growth and what a seeded
 * regression measured there, so a change that makes a large window twice as
 * slow again, relative to a small one, fails. Lower a bound when a change
 * lowers its engine's growth.
 *
 * A ratio cannot see a slowdown that hits both sizes alike: the paired gate
 * below compares this bundle with its base for that.
 */
const ARROW_GROWTH_ALLOWANCE: Record<string, number> = { chromium: 2.0, webkit: 1.8 };
/** Absorbs jitter when both sides are a few milliseconds. */
const ARROW_GROWTH_FLOOR_MS = 0.5;
const ARROW_ROUNDS = 4;
const ARROWS_PER_ROUND = 12;

/** How long the base bundle has to open the grid before its comparison is skipped. */
const BASE_OPEN_TIMEOUT_MS = 30_000;

/** A gate's figure with its sample count and spread. */
function sampled(spread: Spread): string {
  return `${spread.mid.toFixed(2)} ms (n ${spread.n}, p50 ${ms(spread.p50)}, p95 ${ms(spread.p95)})`;
}

test('grid @gate: an arrow key costs no more in a large window than its cells explain', async ({ page, browserName, context }, testInfo) => {
  const smallMain = await openGrid(page, SMALL);
  const largePage = await context.newPage();
  const largeMain = await openGrid(largePage, LARGE);
  const smallCells = await smallMain.locator('[data-spreadsheet-cell]').count();
  const largeCells = await largeMain.locator('[data-spreadsheet-cell]').count();
  // Alternating rounds: the machine's speed drifts over seconds, and each
  // side must see the same drift.
  await probeStart(page);
  await probeStart(largePage);
  for (let round = 0; round < ARROW_ROUNDS; round += 1) {
    await pressArrows(page, smallMain, ARROWS_PER_ROUND);
    await pressArrows(largePage, largeMain, ARROWS_PER_ROUND);
  }
  const small = await probeReport(page);
  const large = await probeReport(largePage);
  keep(testInfo, { browserName, smallCells, largeCells, small, large });

  const smallMs = small.events.keydown.dispatch!.mid;
  const largeMs = large.events.keydown.dispatch!.mid;
  const allowance = ARROW_GROWTH_ALLOWANCE[browserName];
  // eslint-disable-next-line no-console
  console.log(
    `grid arrow key, dispatch (${browserName}): ${sampled(small.events.keydown.dispatch!)} over ${smallCells} cells vs `
    + `${sampled(large.events.keydown.dispatch!)} over ${largeCells} cells, ${(largeMs / smallMs).toFixed(2)}x `
    + `(allowance ${allowance}x + ${ARROW_GROWTH_FLOOR_MS} ms)`,
  );

  // The comparison means something only if the windows differ as they claim to.
  expect(largeCells).toBeGreaterThan(smallCells * 2);
  expect(smallCells).toBeGreaterThan(200);
  expect(largeMs).toBeLessThan(smallMs * allowance + ARROW_GROWTH_FLOOR_MS);
});

test('grid @gate: an arrow key costs no more than on the base bundle', async ({ page, browserName, context }, testInfo) => {
  test.skip(!baseBundleUrl, 'needs GLASSWORK_LATENCY_BASE_DIST: a build of the base commit');
  const candidateMain = await openGrid(page, LARGE);
  const basePage = await context.newPage();
  // The mock is this checkout's. A base that speaks another IPC contract may
  // not open under it, and then there is nothing to compare.
  basePage.setDefaultTimeout(BASE_OPEN_TIMEOUT_MS);
  const baseMain = await openGrid(basePage, LARGE, baseBundleUrl!).catch(() => null);
  if (!baseMain) return test.skip(true, 'the base bundle does not open the grid under this checkout\'s mock');
  await probeStart(basePage);
  await probeStart(page);
  for (let round = 0; round < ARROW_ROUNDS; round += 1) {
    await pressArrows(basePage, baseMain, ARROWS_PER_ROUND);
    await pressArrows(page, candidateMain, ARROWS_PER_ROUND);
  }
  const base = await probeReport(basePage);
  const candidate = await probeReport(page);
  keep(testInfo, { browserName, base, candidate });

  const baseMs = base.events.keydown.dispatch!.mid;
  const candidateMs = candidate.events.keydown.dispatch!.mid;
  // eslint-disable-next-line no-console
  console.log(
    `grid arrow key, dispatch (${browserName}): base ${sampled(base.events.keydown.dispatch!)} vs `
    + `candidate ${sampled(candidate.events.keydown.dispatch!)}, ${(candidateMs / baseMs).toFixed(2)}x `
    + `(allowance ${PAIR_ALLOWANCE}x + ${ARROW_GROWTH_FLOOR_MS} ms)`,
  );
  expect(candidateMs).toBeLessThan(baseMs * PAIR_ALLOWANCE + ARROW_GROWTH_FLOOR_MS);
});
