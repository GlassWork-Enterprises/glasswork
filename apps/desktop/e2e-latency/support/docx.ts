import { expect, type Page } from '@playwright/test';
import { getTauriCalls } from '../../e2e/support/tauri-mock';
import { docxCoreHandlers, startDocxCoreBridge } from '../../e2e/support/docx-core-bridge';
import { latencyDocument } from './documents';
import { installLatencyProbe, probeMeasure, probeQuiet, probeReport, probeStart, type ProbeReport } from './probe';
import { gotoWorkbench } from './workbench';

/**
 * The real reader on a generated memo, with the real GlassDocx core behind
 * the IPC mock (`e2e/support/docx-core-bridge.ts`). The bridge spawns the
 * CLI per command, so a wall time that includes a command overstates the
 * app; frame gaps, per-key costs and the viewer's own render time are
 * webview work and do not depend on it.
 */
export interface MemoRun {
  memo: string;
  /** Page sections the document itself renders to. */
  sections: number;
  /** Sidebar thumbnails mounted, each a copy of one section. */
  thumbnails: number;
  elements: number;
  open: ProbeReport;
  typing?: ProbeReport;
  autosave?: ProbeReport;
  bold: ProbeReport;
  /** Thumbnail copies drawn again while the Bold was applied and shown. */
  boldThumbnailRefreshes: number;
}

/** Nothing has run long for this long: an interaction's work is over,
 *  docx-preview's deferred tab-stop pass (500 ms after a render) included. */
const QUIET_MS = 700;
const TIMEOUT_MS = 300_000;

const THUMBNAILS = '[data-testid="document-thumbnail"]';

/**
 * Where the Bold lands. A body paragraph is redrawn alone; a table cell is
 * drawn by a full render, as every edit the patch refuses is.
 */
export type BoldPlace = 'body' | 'table';

/** A caret, or with `length` a selection, at the start of the `index`th
 *  long body paragraph, or of the `index`th cell paragraph. */
async function selectIn(page: Page, place: BoldPlace, index: number, offset: number, length: number): Promise<void> {
  await page.evaluate(({ place, index, offset, length }) => {
    const paragraph = Array.from(document.querySelectorAll<HTMLElement>(place === 'body' ? 'article > p[data-docx-editable]' : 'article td p[data-docx-editable]'))
      .filter((candidate) => (candidate.textContent ?? '').length > (place === 'body' ? 80 : length))[index];
    paragraph.scrollIntoView({ block: 'center' });
    const text = document.createTreeWalker(paragraph, NodeFilter.SHOW_TEXT).nextNode()!;
    const range = document.createRange();
    range.setStart(text, offset);
    range.setEnd(text, offset + length);
    const selection = window.getSelection()!;
    selection.removeAllRanges();
    selection.addRange(range);
    document.querySelector<HTMLElement>('[data-testid="glass-docx-render-root"]')!.focus();
  }, { place, index, offset, length });
  // The reader follows the selection on `selectionchange`.
  await page.waitForTimeout(400);
}

async function calls(page: Page, command: string): Promise<number> {
  return (await getTauriCalls(page)).filter((call) => call.cmd === command).length;
}

/**
 * Open `memo` and Bold one word in it, measuring each. With `typing`, also
 * type six keys and wait out the autosave they start. `boldIn` is where
 * that word is (the body unless named). `origin` names
 * another served bundle than the config's; `timeoutMs` bounds each step.
 */
export async function runMemo(
  page: Page,
  memo: string,
  options: { typing: boolean; boldIn?: BoldPlace; origin?: string; timeoutMs?: number },
): Promise<MemoRun> {
  const timeout = options.timeoutMs ?? TIMEOUT_MS;
  // Playwright's own steps wait without limit otherwise: a bundle that
  // never draws the app would hold a bounded run until the test's timeout.
  if (options.timeoutMs !== undefined) page.setDefaultTimeout(options.timeoutMs);
  await page.setViewportSize({ width: 1440, height: 900 });
  const bridge = await startDocxCoreBridge(latencyDocument(memo));
  try {
    await installLatencyProbe(page);
    await page.addInitScript((url) => {
      (window as unknown as { __DOCX_CORE_BRIDGE__: string }).__DOCX_CORE_BRIDGE__ = url;
    }, bridge.url);
    const tile = await gotoWorkbench(page, {
      kind: 'word',
      title: 'Latency memo',
      sourcePath: bridge.sourcePath,
      importModel: { format: 'docx', summary: 'Retained DOCX', textPreview: '', spreadsheet: null, slides: null, document: { paragraphs: [] } },
    }, docxCoreHandlers, options.origin);

    await probeStart(page);
    await tile.click();
    await probeMeasure(page, 'glasswork:docx:open', timeout);
    await probeQuiet(page, QUIET_MS, timeout);
    const open = await probeReport(page);
    await expect(page.getByTestId('glass-docx-reader').locator('p[data-docx-editable]').first()).toBeVisible();
    const dom = await page.evaluate((thumbnails) => ({
      sections: document.querySelectorAll('[data-testid="glass-docx-render-root"] > section.glass-docx-page').length,
      thumbnails: document.querySelectorAll(`${thumbnails} section.glass-docx-page`).length,
      elements: document.querySelectorAll('*').length,
    }), THUMBNAILS);

    let typing: ProbeReport | undefined;
    let autosave: ProbeReport | undefined;
    if (options.typing) {
      await selectIn(page, 'body', 0, 6, 0);
      const saves = await calls(page, 'workbench_upsert_session');
      await probeStart(page);
      // Six keys inside the two seconds before the autosave, so no save
      // lands among them.
      await page.keyboard.type('qwerty', { delay: 220 });
      typing = await probeReport(page);
      await probeStart(page);
      await expect.poll(() => calls(page, 'workbench_upsert_session'), { timeout }).toBeGreaterThan(saves);
      await probeQuiet(page, QUIET_MS, timeout);
      autosave = await probeReport(page);
    }

    await selectIn(page, options.boldIn ?? 'body', 2, 0, options.boldIn === 'table' ? 3 : 8);
    // Each refresh of a thumbnail replaces its host's one child.
    await page.evaluate((thumbnails) => {
      const scope = window as unknown as { __thumbnailRefreshes: number };
      scope.__thumbnailRefreshes = 0;
      new MutationObserver((records) => {
        scope.__thumbnailRefreshes += records.filter((record) => record.addedNodes.length > 0
          && (record.target as Element).parentElement?.matches(thumbnails)).length;
      }).observe(document.querySelector('aside[aria-label="Page navigation"]')!, { subtree: true, childList: true });
    }, THUMBNAILS);
    await probeStart(page);
    await page.keyboard.press('ControlOrMeta+b');
    await probeMeasure(page, 'glasswork:docx:edit', timeout);
    await probeQuiet(page, QUIET_MS, timeout);
    const bold = await probeReport(page);
    const boldThumbnailRefreshes = await page.evaluate(() => (window as unknown as { __thumbnailRefreshes: number }).__thumbnailRefreshes);

    return { memo, ...dom, open, typing, autosave, bold, boldThumbnailRefreshes };
  } finally {
    await bridge.close();
  }
}
