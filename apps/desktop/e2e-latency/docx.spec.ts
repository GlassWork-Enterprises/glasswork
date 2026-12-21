import { expect, test, type BrowserContext } from '@playwright/test';
import { baseBundleUrl, PAIR_ALLOWANCE } from './support/bundles';
import { runMemo, type MemoRun } from './support/docx';
import { keep, ms } from './support/probe';

// GlassDocx in the webview, by document length. `@probe` prints the table;
// `@gate` is the pull-request check. See docs/latency.md.

test.describe('docx', () => {
  test.beforeAll(() => {
    // eslint-disable-next-line no-console
    console.log(
      '| Document | Sections / thumbnails | Engine | Open: blocked (longest gap) | Bold: blocked (longest gap) | Bold: thumbnail refreshes | Bold: viewer render | Autosave: longest gap | Typing: per key (p50) |\n'
      + '|---|---:|---|---:|---:|---:|---:|---:|---:|',
    );
  });

  for (const memo of ['memo-10p', 'memo-100p', 'memo-300p', 'memo-10p-paged', 'memo-100p-paged', 'memo-300p-paged']) {
    test(`${memo} @probe: open, type, autosave, Bold`, async ({ page, browserName }, testInfo) => {
      test.setTimeout(900_000);
      const run = await runMemo(page, `${memo}.docx`, { typing: true });
      keep(testInfo, { browserName, ...run });
      const render = run.bold.measures.find((measure) => measure.name === 'glasswork:docx:edit')?.stages.renderMs;
      // eslint-disable-next-line no-console
      console.log(
        `| ${memo} | ${run.sections} / ${run.thumbnails} | ${browserName} `
        + `| ${ms(run.open.blockedMs)} (${ms(run.open.worstFrameGapMs)}) ms `
        + `| ${ms(run.bold.blockedMs)} (${ms(run.bold.worstFrameGapMs)}) ms `
        + `| ${run.boldThumbnailRefreshes} | ${ms(render)} ms `
        + `| ${ms(run.autosave?.worstFrameGapMs)} ms | ${ms(run.typing?.events.input?.work.p50)} ms |`,
      );
    });
  }
});

/**
 * How much more a Bold may freeze a document four times as long: 201 page
 * sections against 52.
 *
 * The cost of showing a ribbon edit grows with the whole document today,
 * and faster than its length: every page is laid out again, every
 * thumbnail is copied again, and each geometry read lays out what is above
 * it. The bound is the repo's linear class, the geometric midpoint of
 * linear growth (4x) and quadratic (16x). It sits above what both engines
 * measure and under twice that (docs/latency.md), so a change that makes a
 * long document twice as slow again, relative to a short one, fails. Work
 * proportional to the edit would give 1.
 *
 * The short side is 75 pages on purpose. A Bold in a 30-page memo is a
 * burst of under 100 ms, whose cost moves by a third with the machine's
 * state, and the ratio moves with it.
 *
 * A ratio cannot see a slowdown that hits both lengths alike: the paired
 * gate below compares this bundle with its base for that.
 */
const BOLD_GROWTH_BOUND = 8;
/**
 * Rounds the growth gate may take. Each side keeps its fastest round and the
 * gate stops at the first round that fits, as the repo's Rust guards do. A
 * machine busy with other work stretched the long document's freeze more
 * than the short one's: up to 7.4x in one round, against 5.6x to 6.0x on a
 * quiet machine (docs/latency.md). A real regression is there in every
 * round.
 */
const GROWTH_ROUNDS = 3;

/** `runMemo` on a page of its own, closed afterwards: a 300-page document
 *  is heavy to keep open. */
async function runOnce(
  context: BrowserContext,
  memo: string,
  options: { origin?: string; timeoutMs?: number } = {},
): Promise<MemoRun> {
  const page = await context.newPage();
  try {
    return await runMemo(page, memo, { typing: false, ...options });
  } finally {
    await page.close();
  }
}

test('docx @gate: a Bold freezes a 300-page document no more than its length explains', async ({ browserName, context }, testInfo) => {
  test.setTimeout(900_000);
  let small = await runOnce(context, 'memo-75p-paged.docx');
  let large = await runOnce(context, 'memo-300p-paged.docx');
  const rounds = [{ small: small.bold.droppedMs, large: large.bold.droppedMs }];
  while (rounds.length < GROWTH_ROUNDS && large.bold.droppedMs >= small.bold.droppedMs * BOLD_GROWTH_BOUND) {
    const nextSmall = await runOnce(context, 'memo-75p-paged.docx');
    const nextLarge = await runOnce(context, 'memo-300p-paged.docx');
    rounds.push({ small: nextSmall.bold.droppedMs, large: nextLarge.bold.droppedMs });
    if (nextSmall.bold.droppedMs < small.bold.droppedMs) small = nextSmall;
    if (nextLarge.bold.droppedMs < large.bold.droppedMs) large = nextLarge;
  }
  keep(testInfo, { browserName, rounds, small, large });

  // eslint-disable-next-line no-console
  console.log(
    `docx Bold, dropped-frame time (${browserName}): ${ms(small.bold.droppedMs)} ms over ${small.sections} sections vs `
    + `${ms(large.bold.droppedMs)} ms over ${large.sections} sections, `
    + `${(large.bold.droppedMs / small.bold.droppedMs).toFixed(2)}x `
    + `(bound ${BOLD_GROWTH_BOUND}x, round ${rounds.length} of ${GROWTH_ROUNDS})`,
  );

  // The comparison means something only if the two differ as they claim to.
  expect(large.sections).toBeGreaterThan(small.sections * 3.5);
  expect(small.sections).toBeGreaterThan(40);
  expect(large.bold.droppedMs).toBeLessThan(small.bold.droppedMs * BOLD_GROWTH_BOUND);
});

/** Each side keeps its faster round: a Bold is one sample of a second or more. */
const PAIR_ROUNDS = 2;

test('docx @gate: a Bold freezes a 300-page document no longer than on the base bundle', async ({ browserName, context }, testInfo) => {
  test.skip(!baseBundleUrl, 'needs GLASSWORK_LATENCY_BASE_DIST: a build of the base commit');
  test.setTimeout(900_000);
  // `runMemo` drives this checkout's mock and waits on the reader's own
  // measures. A base that does not open under that mock, or was built
  // before the reader recorded its measures, cannot be timed.
  const timed = await runOnce(context, 'memo-10p.docx', { origin: baseBundleUrl!, timeoutMs: 30_000 })
    .then(() => true, () => false);
  test.skip(!timed, 'the base bundle cannot be timed by this checkout\'s probe');

  const rounds: Array<{ base: number; candidate: number }> = [];
  for (let round = 0; round < PAIR_ROUNDS; round += 1) {
    rounds.push({
      base: (await runOnce(context, 'memo-300p-paged.docx', { origin: baseBundleUrl! })).bold.droppedMs,
      candidate: (await runOnce(context, 'memo-300p-paged.docx')).bold.droppedMs,
    });
  }
  keep(testInfo, { browserName, rounds });
  const base = Math.min(...rounds.map((round) => round.base));
  const candidate = Math.min(...rounds.map((round) => round.candidate));
  // eslint-disable-next-line no-console
  console.log(
    `docx Bold, dropped-frame time (${browserName}): base ${rounds.map((round) => ms(round.base)).join(' / ')} ms vs `
    + `candidate ${rounds.map((round) => ms(round.candidate)).join(' / ')} ms, ${(candidate / base).toFixed(2)}x `
    + `(allowance ${PAIR_ALLOWANCE}x)`,
  );
  expect(candidate).toBeLessThan(base * PAIR_ALLOWANCE);
});
