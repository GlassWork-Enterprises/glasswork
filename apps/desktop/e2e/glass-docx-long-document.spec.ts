import { expect, test, type Page } from '@playwright/test';
import { bypassOnboarding, installTauriMock } from './support/tauri-mock';
import { docxCoreHandlers, startDocxCoreBridge, type DocxCoreBridge } from './support/docx-core-bridge';

/**
 * The reader on the corpus's 200-page document, against the REAL retained
 * core: what it does must cost by what the user sees or changes, not by the
 * document's length. Each test asserts the mechanism (what was copied, read
 * or stored), never a duration.
 */
let bridge: DocxCoreBridge;

test.beforeEach(async () => {
  bridge = await startDocxCoreBridge('long.docx');
});
test.afterEach(async () => {
  await bridge.close();
});

async function openReader(page: Page) {
  await bypassOnboarding(page);
  await page.addInitScript(({ url, source }) => {
    Object.assign(window, { __DOCX_CORE_BRIDGE__: url, __DOCX_SOURCE__: source });
  }, { url: bridge.url, source: bridge.sourcePath });
  await installTauriMock(page, { defaults: {
    ...docxCoreHandlers,
    list_projects: () => [{ id: 'long-project', name: 'Long project', workingDirectory: '/tmp/long-project', additionalDirectories: [], pinned: false, sortOrder: 0, collapsed: false, permissionLevel: 'standard', projectType: 'workroom', createdAt: '2026-01-01T00:00:00Z', lastActivityAt: '2026-01-01T00:00:00Z' }],
    workbench_list_sessions: () => [{ id: 'long-doc', projectId: 'long-project', kind: 'word', title: 'Long report', sourcePath: (window as unknown as { __DOCX_SOURCE__: string }).__DOCX_SOURCE__,
      importModel: { format: 'docx', summary: 'Retained DOCX', textPreview: '', spreadsheet: null, slides: null, document: { paragraphs: [] } },
      createdAt: '2026-01-01T00:00:00Z', updatedAt: '2026-01-03T00:00:00Z', currentVersionId: 'long-doc:v1',
      versions: [{ id: 'long-doc:v1', label: 'v1 Current', createdAt: '2026-01-01T00:00:00Z', author: 'user', summary: 'Imported.' }], patches: [], comments: [], links: [], provenance: [], commands: [] }],
  } });
  await page.goto('/');
  await page.locator('aside').first().getByRole('button', { name: /Long project/i }).click();
  await page.locator('header').getByRole('button', { name: /^Workbench$/ }).click();
  await page.getByTestId('workbench-home-session').filter({ hasText: 'Long report' }).click();
  const reader = page.getByTestId('glass-docx-reader');
  await expect(reader.locator('p[data-docx-editable]').first()).toBeVisible({ timeout: 20_000 });
  return reader;
}

// A thumbnail is a copy of its whole page, laid out again. A copy of every
// page took 35% to 44% of each re-render of a 138-page document.
test('the pages sidebar copies only the pages its rows show', async ({ page }) => {
  const reader = await openReader(page);
  const rows = reader.getByTestId('document-thumbnail');
  const copies = rows.locator('section.glassdocx');
  await expect(rows).toHaveCount(200);
  await expect(rows.first().locator('section.glassdocx')).toHaveCount(1);
  await expect(rows.last().locator('section.glassdocx')).toHaveCount(0);
  expect(await copies.count()).toBeLessThan(12);
  // A row that never held a copy has its page's shape: every page here is
  // US Letter, so those rows are one height.
  const height = (index: number) => rows.nth(index).evaluate((row) => row.getBoundingClientRect().height);
  const unseen = await rows.evaluateAll((buttons) => buttons.slice(100).map((button) => button.getBoundingClientRect().height));
  expect(Math.max(...unseen) - Math.min(...unseen)).toBeLessThan(0.5);
  expect(unseen[0]).toBeGreaterThan(150);
  const drawn = await height(0);

  await rows.last().scrollIntoViewIfNeeded();
  await expect(rows.last().locator('section.glassdocx')).toHaveCount(1);
  await expect(rows.first().locator('section.glassdocx')).toHaveCount(0);
  expect(await copies.count()).toBeLessThan(12);
  // A row that let its copy go keeps the copy's height, so the list above
  // the rows on screen never moves.
  expect(Math.abs(await height(0) - drawn)).toBeLessThan(0.5);
  // The copy is the page it names.
  await expect(rows.last().locator('section.glassdocx')).toContainText(
    (await reader.getByTestId('glass-docx-render-root').locator('section.glassdocx').last().locator('article p').first().textContent()) ?? ''
  );
});

/** Caret at the end of the editable paragraph whose text starts with `start`; returns its text. */
async function caretAtEndOf(page: Page, start: string): Promise<string> {
  return page.evaluate((start) => {
    const node = Array.from(document.querySelectorAll<HTMLElement>('[data-testid="glass-docx-render-root"] p[data-docx-editable]'))
      .find((candidate) => (candidate.textContent ?? '').startsWith(start));
    if (!node) throw new Error(`no editable paragraph starts with ${start}`);
    const range = document.createRange();
    range.selectNodeContents(node);
    range.collapse(false);
    const selection = window.getSelection()!;
    selection.removeAllRanges();
    selection.addRange(range);
    document.querySelector<HTMLElement>('[data-testid="glass-docx-render-root"]')!.focus();
    return node.textContent ?? '';
  }, start);
}

/** The typing checkpoint stored for the file at `path`, or null. */
function checkpointText(page: Page, path = bridge.sourcePath): Promise<string | null> {
  return page.evaluate((prefix) => {
    const key = Object.keys(localStorage).find((candidate) => candidate.startsWith(prefix));
    return key ? (JSON.parse(localStorage.getItem(key) ?? 'null') as { text: string } | null)?.text ?? null : null;
  }, `glasswork:document-recovery:${encodeURIComponent(path)}:typing`);
}

// The checkpoint is written on every key, before the first save. Holding
// the whole document's text, it was read and stored again on each key:
// 4 ms a key at 400 pages, and a recovery copy of 200 pages to search for
// one sentence.
test('a typing checkpoint holds the paragraphs typed in, in document order, and nothing else', async ({ page }) => {
  await page.clock.install();
  await openReader(page);
  // No autosave runs while the clock stands still.
  await page.clock.pauseAt(await page.evaluate(() => Date.now()) + 1_000);
  const third = await caretAtEndOf(page, 'Page 1 paragraph 3:');
  await page.keyboard.insertText(' typed third');
  expect(await checkpointText(page)).toBe(`${third} typed third`);
  const first = await caretAtEndOf(page, 'Page 1 paragraph 1:');
  await page.keyboard.insertText(' typed first');
  expect(await checkpointText(page)).toBe(`${first} typed first\n${third} typed third`);
  await page.keyboard.insertText(' and more');
  expect(await checkpointText(page)).toBe(`${first} typed first and more\n${third} typed third`);
});

// Enter moves typed text into a paragraph that did not exist when it was
// typed: the checkpoint written while that save is on its way holds both.
test('a typing checkpoint follows typed text into the paragraph that Enter makes', async ({ page }) => {
  await page.clock.install();
  let applies = 0;
  let reached!: () => void;
  const secondSave = new Promise<void>((resolve) => { reached = resolve; });
  let release!: () => void;
  const held = new Promise<void>((resolve) => { release = resolve; });
  await page.route(`${bridge.url}/glass_docx_apply`, async (route) => {
    applies += 1;
    if (applies === 2) {
      reached();
      await held;
    }
    await route.continue();
  });
  const reader = await openReader(page);
  await page.clock.pauseAt(await page.evaluate(() => Date.now()) + 1_000);
  const second = await caretAtEndOf(page, 'Page 1 paragraph 2:');
  await page.keyboard.insertText(' moved tail');
  for (let step = 0; step < ' moved tail'.length; step += 1) await page.keyboard.press('ArrowLeft');
  await page.keyboard.press('Enter');
  // The typing is saved first, into the working version the first edit
  // forks; then the new paragraph, whose save is held here.
  await secondSave;
  const workingVersion = bridge.sourcePath.replace(/\.docx$/, '_v02.docx');
  await expect.poll(() => checkpointText(page, workingVersion)).toBe(`${second}\n moved tail`);
  release();
  // The first key's autosave is still due: it finds nothing left to save.
  await page.clock.runFor(2_500);
  await expect(reader.getByTestId('glass-docx-save-status')).toContainText('Saved to', { timeout: 20_000 });
  expect(await checkpointText(page, workingVersion)).toBeNull();
  expect(await checkpointText(page)).toBeNull();
});
