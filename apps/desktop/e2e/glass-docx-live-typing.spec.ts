import { expect, test, type Page } from '@playwright/test';
import { execFileSync } from 'node:child_process';
import { basename } from 'node:path';
import { bypassOnboarding, getTauriCalls, installTauriMock, mockTauriCommand } from './support/tauri-mock';
import { docxCoreHandlers, startDocxCoreBridge, type DocxCoreBridge } from './support/docx-core-bridge';

/**
 * Click into the page and type — against the REAL retained core.
 *
 * Every other docx spec answers IPC from constants. Here `glass_docx_*` is
 * bridged to the `glassdocx` CLI over a scratch copy of the corpus report,
 * so what these tests assert last is the file on disk, read back by the core.
 *
 * Nothing here waits on a timer. The bridge runs the core synchronously in
 * this worker, so Playwright's keys wait behind every save, and the reader
 * saves about every two seconds from the first key: keys typed one by one
 * can land in one save or several. A test that counts saves or steps types
 * its text as one input event, and every test waits for the saved file, a
 * ledger row or the reader's status, never for an interval.
 */
let bridge: DocxCoreBridge;

test.beforeEach(async () => {
  // Every test makes real-core saves, each a CLI run that blocks this
  // worker; beside other workers that can outlast the default 30 s.
  test.slow();
  bridge = await startDocxCoreBridge('report.docx');
});
test.afterEach(async () => {
  await bridge.close();
});

async function openReader(page: Page) {
  await bypassOnboarding(page);
  await page.addInitScript((url) => { (window as unknown as { __DOCX_CORE_BRIDGE__: string }).__DOCX_CORE_BRIDGE__ = url; }, bridge.url);
  await installTauriMock(page, { defaults: {
    ...docxCoreHandlers,
    list_projects: () => [{ id: 'typing-project', name: 'Typing project', workingDirectory: '/tmp/typing-project', additionalDirectories: [], pinned: false, sortOrder: 0, collapsed: false, permissionLevel: 'standard', projectType: 'workroom', createdAt: '2026-01-01T00:00:00Z', lastActivityAt: '2026-01-01T00:00:00Z' }],
    workbench_list_sessions: () => [{ id: 'typing-doc', projectId: 'typing-project', kind: 'word', title: 'Conformance report', sourcePath: (window as unknown as { __DOCX_SOURCE__: string }).__DOCX_SOURCE__,
      importModel: { format: 'docx', summary: 'Retained DOCX', textPreview: '', spreadsheet: null, slides: null, document: { paragraphs: [] } },
      createdAt: '2026-01-01T00:00:00Z', updatedAt: '2026-01-03T00:00:00Z', currentVersionId: 'typing-doc:v1',
      versions: [{ id: 'typing-doc:v1', label: 'v1 Current', createdAt: '2026-01-01T00:00:00Z', author: 'user', summary: 'Imported.' }], patches: [], comments: [], links: [], provenance: [], commands: [] }],
  } });
  await page.addInitScript((source) => { (window as unknown as { __DOCX_SOURCE__: string }).__DOCX_SOURCE__ = source; }, bridge.sourcePath);
  await page.goto('/');
  await page.locator('aside').first().getByRole('button', { name: /Typing project/i }).click();
  await page.locator('header').getByRole('button', { name: /^Workbench$/ }).click();
  await page.getByTestId('workbench-home-session').filter({ hasText: 'Conformance report' }).click();
  const reader = page.getByTestId('glass-docx-reader');
  await expect(reader.locator('p[data-docx-editable]').first()).toBeVisible();
  return reader;
}

async function caretAt(page: Page, text: string, offset: number | 'end') {
  await page.evaluate(({ text, offset }) => {
    const node = Array.from(document.querySelectorAll<HTMLElement>('p[data-docx-editable]')).find((candidate) => candidate.textContent === text)!;
    const walker = document.createTreeWalker(node, NodeFilter.SHOW_TEXT);
    let remaining = offset === 'end' ? (node.textContent ?? '').length : offset;
    let current = walker.nextNode();
    while (current && remaining > (current.textContent ?? '').length) {
      remaining -= (current.textContent ?? '').length;
      current = walker.nextNode();
    }
    const range = document.createRange();
    range.setStart(current!, remaining);
    range.collapse(true);
    const selection = window.getSelection()!;
    selection.removeAllRanges();
    selection.addRange(range);
    document.querySelector<HTMLElement>('[data-testid="glass-docx-render-root"]')!.focus();
  }, { text, offset });
}

/** Select from `from` scalars into the paragraph reading `first` to `to`
 *  scalars into the later one reading `last`, as a drag would. */
async function selectAcross(page: Page, first: string, from: number, last: string, to: number) {
  await page.evaluate(({ first, from, last, to }) => {
    const point = (text: string, offset: number) => {
      const node = Array.from(document.querySelectorAll<HTMLElement>('p[data-docx-editable]')).find((candidate) => candidate.textContent === text)!;
      const walker = document.createTreeWalker(node, NodeFilter.SHOW_TEXT);
      let remaining = offset;
      let current = walker.nextNode();
      while (current && remaining > (current.textContent ?? '').length) {
        remaining -= (current.textContent ?? '').length;
        current = walker.nextNode();
      }
      return [current!, remaining] as const;
    };
    const range = document.createRange();
    range.setStart(...point(first, from));
    range.setEnd(...point(last, to));
    const selection = window.getSelection()!;
    selection.removeAllRanges();
    selection.addRange(range);
    document.querySelector<HTMLElement>('[data-testid="glass-docx-render-root"]')!.focus();
  }, { first, from, last, to });
}

/** Every save-failure toast, and every banner saying the file changed
 *  outside GlassWork, from now on, however briefly each one shows. */
async function watchFailures(page: Page) {
  await page.evaluate(() => {
    const win = window as unknown as { __FAILURES__: string[] };
    win.__FAILURES__ = [];
    new MutationObserver((records) => {
      for (const node of records.flatMap((record) => [...record.addedNodes])) {
        if (!(node instanceof HTMLElement)) continue;
        const toasts = [...(node.matches('[data-sonner-toast]') ? [node] : []), ...node.querySelectorAll('[data-sonner-toast]')];
        win.__FAILURES__.push(...toasts.map((toast) => toast.textContent ?? '').filter((text) => /could not be saved|no longer matches/i.test(text)));
        if (node.textContent?.includes('changed outside GlassWork')) win.__FAILURES__.push('The source file changed outside GlassWork.');
      }
    }).observe(document.body, { childList: true, subtree: true });
  });
  return () => page.evaluate(() => (window as unknown as { __FAILURES__: string[] }).__FAILURES__);
}

/** What each file-change check the reader ran answered, as it arrived. */
async function watchFileChecks(page: Page) {
  await page.evaluate(() => {
    const win = window as unknown as {
      __TAURI_INTERNALS__: { invoke: (command: string, args: unknown) => Promise<unknown> };
      __FILE_CHECKS__: string[];
    };
    win.__FILE_CHECKS__ = [];
    const ipc = win.__TAURI_INTERNALS__;
    const invoke = ipc.invoke;
    ipc.invoke = async (command, args) => {
      const result = await invoke(command, args);
      if (command === 'glass_docx_file_status') win.__FILE_CHECKS__.push((result as { status: string }).status);
      return result;
    };
  });
  return () => page.evaluate(() => (window as unknown as { __FILE_CHECKS__: string[] }).__FILE_CHECKS__);
}

const applies = async (page: Page) => (await getTauriCalls(page)).filter((entry) => entry.cmd === 'glass_docx_apply')
  .map((entry) => (entry.args as { request: { path: string; save: string; transaction: { track_changes: boolean; edits: { op: string }[] } } }).request);
/** The reader's undo and redo steps, as the ledger recorded them. A step is
 *  over once its row is written: the file alone can read as its result
 *  before it runs, and a row is written only once its step's file is on
 *  disk. */
const historyRows = async (page: Page) => (await getTauriCalls(page))
  .filter((entry) => entry.cmd === 'workbench_upsert_session')
  .map((entry) => (entry.args as { request: { eventType: string; payload: { toRevision?: { content_hash: string } } } }).request)
  .filter((request) => /^workbench\.docx_(undo|redo)$/.test(request.eventType));
const historySteps = async (page: Page) => (await historyRows(page)).length;
const texts = (path: string) => bridge.inspect(path).descriptor.paragraphs.map((paragraph) => paragraph.runs.map((run) => run.text).join(''));
/** How long one wait for a save may take: a ceiling for a loaded machine,
 *  not an estimate (a wait ends as soon as the save is there). */
const saveWait = { timeout: 30_000 };
const workingVersion = () => bridge.sourcePath.replace(/\.docx$/, '_v02.docx');

test('typing forks a version once, then saves into it, and never touches the opened document', async ({ page }) => {
  const sourceHash = bridge.sha(bridge.sourcePath);
  const reader = await openReader(page);
  await caretAt(page, 'Bulleted beta', 'end');
  // Key by key, so a save may land between any two keys.
  await page.keyboard.type(' and gamma rays');
  const status = reader.getByTestId('glass-docx-save-status');
  await expect.poll(() => existsSyncSafe(workingVersion()) && texts(workingVersion()).includes('Bulleted beta and gamma rays'), saveWait).toBe(true);
  await expect(status).toHaveText('Saved to report_v02.docx', saveWait);

  // Keep typing: the caret was not disturbed by the save, and the next
  // save lands IN the working version rather than beside it.
  const typed = (await applies(page)).length;
  await page.keyboard.type('!');
  await expect.poll(() => texts(workingVersion()).includes('Bulleted beta and gamma rays!'), saveWait).toBe(true);
  await expect(status).toHaveText('Saved to report_v02.docx', saveWait);

  const requests = await applies(page);
  expect(requests).toHaveLength(typed + 1);
  expect(requests.every((request) => request.save === 'working_version')).toBe(true);
  expect(requests[0].path).toBe(bridge.sourcePath);
  for (const request of requests.slice(1)) expect(request.path).toBe(workingVersion());
  expect(requests.flatMap((request) => request.transaction.edits.map((edit) => edit.op)).every((op) => op === 'insert_text')).toBe(true);

  // The proof is the file, read back by the core.
  expect(texts(workingVersion())).toContain('Bulleted beta and gamma rays!');
  expect(bridge.sha(bridge.sourcePath)).toBe(sourceHash);
  expect(texts(bridge.sourcePath)).toContain('Bulleted beta');
  // One version was created for the whole session, and the session moved to it.
  await expect(page.getByTestId('glass-docx-reader')).toBeVisible();
  const upserts = (await getTauriCalls(page)).filter((entry) => entry.cmd === 'workbench_upsert_session');
  expect(JSON.stringify(upserts[upserts.length - 1].args)).toContain('report_v02.docx');
  expect(JSON.stringify(upserts[upserts.length - 1].args)).not.toContain('report_v03.docx');

  // Every save is its own ledger row; the Version history shows the working
  // version's saves as one entry that says how many there are.
  const rows = upserts.filter((entry) => (entry.args as { request: { eventType: string } }).request.eventType === 'workbench.docx_applied');
  expect(rows).toHaveLength(requests.length);
  await reader.getByRole('tab', { name: 'File', exact: true }).click();
  await reader.getByRole('button', { name: 'Versions', exact: true }).click();
  const entries = page.getByTestId('artifact-inspector-panel').locator('[data-artifact-version-id]');
  await expect(entries).toHaveCount(2);
  await expect(entries.first().getByTestId('artifact-version-saves')).toContainText(`${rows.length} saves, `);
  await expect(entries.first()).toContainText('Latest: Edited a paragraph');
  // The document as opened holds no save and is not grouped.
  await expect(entries.last().getByTestId('artifact-version-saves')).toHaveCount(0);
});

test('Cmd+Z after typing, Enter and typing undoes one save at a time, back to the opened text, and records each step', async ({ page }) => {
  // Real-core saves, each undo's own and the reopens after them: beside
  // other workers one core run has taken 6 s, past the 30 s default.
  test.slow();
  const sourceHash = bridge.sha(bridge.sourcePath);
  const reader = await openReader(page);
  const before = texts(bridge.sourcePath);
  const at = before.indexOf('Bulleted beta');
  const withItem = (...items: string[]) => [...before.slice(0, at), ...items, ...before.slice(at + 1)];
  await caretAt(page, 'Bulleted beta', 'end');
  // Each as one input event, so each is one save (see the top of the file).
  await page.keyboard.insertText(' one');
  await page.keyboard.press('Enter');
  await page.keyboard.insertText('two');
  // Each undo is laid out again from the file; the next key waits for the
  // page to take typing again, as a person's next press would land on it.
  // A `glass-docx-*` test id clicks Home's Undo or Redo instead of a key.
  const undoTo = async (expected: string[], keys = 'ControlOrMeta+z') => {
    await expect(reader.getByTestId('glass-docx-undo')).toBeEnabled(saveWait);
    const steps = await historySteps(page);
    if (keys.startsWith('glass-docx-')) await reader.getByTestId(keys).click();
    else await page.keyboard.press(keys);
    await expect.poll(() => historySteps(page), saveWait).toBe(steps + 1);
    expect(texts(workingVersion())).toEqual(expected);
    await expect(reader.getByTestId('glass-docx-undo')).toBeEnabled(saveWait);
  };
  // Enter took the typing before it (the fork) and the split; the first
  // undo saves "two", then takes it back.
  await undoTo(withItem('Bulleted beta one', ''));
  expect((await applies(page)).flatMap((request) => request.transaction.edits.map((edit) => edit.op)))
    .toEqual(['insert_text', 'split_paragraph', 'insert_text']);
  // The pages were laid out from the file, so the browser has nothing left
  // to undo on them: the host takes each further undo, a save at a time.
  await undoTo(withItem('Bulleted beta one'));
  // Home > Undo does what the key does.
  await undoTo(before, 'glass-docx-undo');
  expect(bridge.sha(workingVersion())).toBe(sourceHash);
  expect(bridge.sha(bridge.sourcePath)).toBe(sourceHash);
  // Redo brings the saves back in order, by key and by Home > Redo.
  await undoTo(withItem('Bulleted beta one'), 'ControlOrMeta+Shift+z');
  await undoTo(withItem('Bulleted beta one', ''), 'glass-docx-redo');

  // Every step is a ledger row naming the revisions it moved between.
  const rows = await historyRows(page);
  expect(rows.map((row) => row.eventType)).toEqual(['workbench.docx_undo', 'workbench.docx_undo', 'workbench.docx_undo', 'workbench.docx_redo', 'workbench.docx_redo']);
  expect(rows[2].payload.toRevision?.content_hash).toBe(sourceHash);
  expect(rows[4].payload.toRevision?.content_hash).toBe(bridge.sha(workingVersion()));
  // No version beside the working one was ever made.
  expect(existsSyncSafe(bridge.sourcePath.replace(/\.docx$/, '_v03.docx'))).toBe(false);
  // Its one entry in the Version history counts every row, undo and redo too.
  const saves = (await getTauriCalls(page))
    .filter((entry) => entry.cmd === 'workbench_upsert_session')
    .filter((entry) => /^workbench\.docx_(applied|undo|redo)$/.test((entry.args as { request: { eventType: string } }).request.eventType));
  expect(saves).toHaveLength(8);
  await reader.getByRole('tab', { name: 'File', exact: true }).click();
  await reader.getByRole('button', { name: 'Versions', exact: true }).click();
  const working = page.getByTestId('artifact-inspector-panel').locator('[data-artifact-version-id]').first();
  await expect(working.getByTestId('artifact-version-saves')).toContainText('8 saves, ');
  await expect(working).toContainText('Latest: Redid a change');
});

test('Cmd+Z inside a paragraph is the browser\'s own undo, and a later one never brings back the typing it took', async ({ page }) => {
  const reader = await openReader(page);
  const before = texts(bridge.sourcePath);
  await caretAt(page, 'Bulleted beta', 'end');
  // One input event, so one browser undo step: typed key by key, a save
  // landing between keys (the 2 s timer, on a loaded machine) splits the
  // browser's undo, and one Cmd+Z takes back only the last keys.
  await page.keyboard.insertText(' xyz');
  const status = reader.getByTestId('glass-docx-save-status');
  await expect(status).toHaveText('Saved to report_v02.docx', saveWait);
  // The browser takes its own typing back, caret and all; the page is
  // saved as any typing is.
  await page.keyboard.press('ControlOrMeta+z');
  await expect(page.locator('p[data-docx-editable]', { hasText: /^Bulleted beta$/ })).toBeVisible();
  await expect.poll(() => texts(workingVersion()), saveWait).toEqual(before);
  expect((await getTauriCalls(page)).some((entry) => entry.cmd === 'glass_docx_undo')).toBe(false);
  // The page reads as drawn again. It was drawn from the opened file, and
  // nothing comes before that: the next undo stays the browser's, and
  // " xyz" is not restored.
  await expect(status).toHaveText('Saved to report_v02.docx', saveWait);
  await page.keyboard.press('ControlOrMeta+z');
  await expect(page.locator('p[data-docx-editable]', { hasText: /^Bulleted beta$/ })).toBeVisible();
  await expect(status).toHaveText('Saved to report_v02.docx');
  expect(texts(workingVersion())).toEqual(before);
  expect((await getTauriCalls(page)).some((entry) => entry.cmd === 'glass_docx_undo')).toBe(false);
});

// The undo's own save is due ~2 s after it: after the held save lands (the
// usual case), or before, when that save is slow, and then the capture it
// makes finds nothing to save: the page reads as the file did before " xyz".
for (const undoSaveDue of ['after', 'before'] as const) {
  test(`an undo that lands while its typing is being saved is saved next, its own save due ${undoSaveDue} that one lands`, async ({ page }) => {
    if (undoSaveDue === 'before') await page.clock.install();
    const reader = await openReader(page);
    const before = texts(bridge.sourcePath);
    const failures = await watchFailures(page);
    // The save of " xyz" is held until the browser has undone it.
    let reached!: () => void;
    const saving = new Promise<void>((resolve) => { reached = resolve; });
    let release!: () => void;
    const held = new Promise<void>((resolve) => { release = resolve; });
    await page.route(`${bridge.url}/glass_docx_apply`, async (route) => {
      reached();
      await held;
      await route.continue();
    }, { times: 1 });
    await caretAt(page, 'Bulleted beta', 'end');
    await page.keyboard.insertText(' xyz');
    await saving;
    await page.keyboard.press('ControlOrMeta+z');
    await expect(page.locator('p[data-docx-editable]', { hasText: /^Bulleted beta$/ })).toBeVisible();
    if (undoSaveDue === 'before') await page.clock.runFor(2_500);
    release();
    // Against the saved " xyz" the page is a change, and it is saved next:
    // the file reads as opened again.
    await expect.poll(() => existsSyncSafe(workingVersion()) && texts(workingVersion()), saveWait).toEqual(before);
    await expect(reader.getByTestId('glass-docx-save-status')).toHaveText('Saved to report_v02.docx', saveWait);
  expect(await page.evaluate(() => Object.keys(localStorage).filter((key) => key.startsWith('glasswork:document-recovery:') && key.includes(':typing')))).toEqual([]);
    expect(await failures()).toEqual([]);
    expect((await applies(page)).map((request) => request.path)).toEqual([bridge.sourcePath, workingVersion()]);
  });
}

test('the file-change check never takes the reader\'s own save, written but not yet adopted, for another program\'s', async ({ page }) => {
  const reader = await openReader(page);
  const status = reader.getByTestId('glass-docx-save-status');
  // The first save forks the working version, which the reader then checks.
  await caretAt(page, 'Bulleted beta', 'end');
  await page.keyboard.insertText(' xy');
  await expect(status).toHaveText('Saved to report_v02.docx', saveWait);
  // The next save is written into it; the reader's reopen of it is held.
  const failures = await watchFailures(page);
  let reached!: () => void;
  const reopening = new Promise<void>((resolve) => { reached = resolve; });
  let release!: () => void;
  const held = new Promise<void>((resolve) => { release = resolve; });
  await page.route(`${bridge.url}/glass_docx_apply`, async (route) => {
    await page.route(`${bridge.url}/glass_docx_open`, async (open) => {
      reached();
      await held;
      await open.continue();
    }, { times: 1 });
    await route.continue();
  }, { times: 1 });
  const checks = await watchFileChecks(page);
  await page.keyboard.insertText('z');
  await reopening;
  // Focus runs the check now, and it answers: the file moved on from what
  // the pages were drawn from, by this reader's own save.
  await page.evaluate(() => window.dispatchEvent(new Event('focus')));
  await expect.poll(checks, saveWait).toContain('changed');
  release();
  await expect(status).toHaveText('Saved to report_v02.docx', saveWait);
  // Typing goes on into the working version.
  await page.keyboard.type('!');
  await expect.poll(() => texts(workingVersion()).includes('Bulleted beta xyz!'), saveWait).toBe(true);
  expect(await failures()).toEqual([]);
});

test('the file-change check never takes an undo the reader wrote, but has not laid out yet, for another program\'s', async ({ page }) => {
  const reader = await openReader(page);
  const before = texts(bridge.sourcePath);
  const at = before.indexOf('Bulleted beta');
  await caretAt(page, 'Bulleted beta', 'end');
  await page.keyboard.insertText(' one');
  await page.keyboard.press('Enter');
  // The host's undo writes the file; laying the pages out from it is held.
  const failures = await watchFailures(page);
  let reached!: () => void;
  const layingOut = new Promise<void>((resolve) => { reached = resolve; });
  let release!: () => void;
  const held = new Promise<void>((resolve) => { release = resolve; });
  await page.route(`${bridge.url}/glass_docx_undo`, async (route) => {
    await page.route(`${bridge.url}/glass_docx_open`, async (open) => {
      reached();
      await held;
      await open.continue();
    }, { times: 1 });
    await route.continue();
  }, { times: 1 });
  const checks = await watchFileChecks(page);
  await page.keyboard.press('ControlOrMeta+z');
  await layingOut;
  await page.evaluate(() => window.dispatchEvent(new Event('focus')));
  await expect.poll(checks, saveWait).toContain('changed');
  release();
  await expect.poll(() => historySteps(page), saveWait).toBe(1);
  expect(texts(workingVersion())).toEqual([...before.slice(0, at), 'Bulleted beta one', ...before.slice(at + 1)]);
  await expect(reader.getByTestId('glass-docx-undo')).toBeEnabled(saveWait);
  expect(await failures()).toEqual([]);
});

test('a save landing mid-word, and the notice it raises, leave Cmd+Z taking the whole word back', async ({ page }) => {
  // Chrome ends its typing group when ANY node in the page is removed, and
  // its undo then takes back only the keys after that. Nothing that happens
  // while typing saves may remove one: not the pages' tab-stop pass just
  // after they are drawn, not the save status, not the fork's toast.
  // Three saves and a toast's lifetime: slow on purpose.
  test.slow();
  const reader = await openReader(page);
  const before = texts(bridge.sourcePath);
  const status = reader.getByTestId('glass-docx-save-status');
  await caretAt(page, 'Bulleted beta', 'end');
  // From the moment the page takes keys, slowly enough that the first
  // save (the fork) lands mid-word...
  await page.keyboard.type(' xyz', { delay: 700 });
  await expect(status).toHaveText('Saved to report_v02.docx', saveWait);
  // ...and on past the time that save's toast would time out.
  await page.waitForTimeout(6_000);
  await page.keyboard.type('!');
  await expect.poll(() => texts(workingVersion()), saveWait).toContain('Bulleted beta xyz!');
  await page.keyboard.press('ControlOrMeta+z');
  await expect(page.locator('p[data-docx-editable]', { hasText: /^Bulleted beta$/ })).toBeVisible();
  await expect.poll(() => texts(workingVersion()), saveWait).toEqual(before);
  await expect(reader.getByText('Autosaving a copy · original unchanged')).toBeVisible();
  await expect(page.getByText('Editing report_v02.docx')).toHaveCount(0);
});

test('drawn from a save the core wrote, a later save of the same bytes never makes undo bring typing back', async ({ page }) => {
  // Real-core saves, each undo's own and the reopens after them: beside
  // other workers one core run has taken 6 s, past the 30 s default.
  test.slow();
  const sourceHash = bridge.sha(bridge.sourcePath);
  const reader = await openReader(page);
  const before = texts(bridge.sourcePath);
  const at = before.indexOf('Bulleted beta');
  const withItem = (...items: string[]) => [...before.slice(0, at), ...items, ...before.slice(at + 1)];
  const status = reader.getByTestId('glass-docx-save-status');
  await caretAt(page, 'Bulleted beta', 'end');
  // One input event, so " one" is one save, the one the last undo names.
  await page.keyboard.insertText(' one');
  await page.keyboard.press('Enter');
  // The host takes the split back: the pages are drawn from the save of
  // " one", which the core wrote. That save alone already reads this way,
  // so the undo is over only once it is recorded.
  await page.keyboard.press('ControlOrMeta+z');
  await expect.poll(() => historySteps(page), saveWait).toBe(1);
  expect(texts(workingVersion())).toEqual(withItem('Bulleted beta one'));
  const drawnHash = bridge.sha(workingVersion());
  await expect(reader.getByTestId('glass-docx-undo')).toBeEnabled(saveWait);
  // The reader puts the caret back as the pages come up; the test's own
  // caret goes after that, a frame later, as a click would.
  await page.evaluate(() => new Promise((done) => requestAnimationFrame(() => requestAnimationFrame(done))));
  await caretAt(page, 'Bulleted beta one', 'end');
  // One input event, one browser undo step, as in the test above.
  await page.keyboard.insertText(' xyz');
  await expect.poll(() => texts(workingVersion()), saveWait).toEqual(withItem('Bulleted beta one xyz'));
  // The browser takes " xyz" back, and the save of that repeats the drawn
  // save's bytes exactly.
  await page.keyboard.press('ControlOrMeta+z');
  await expect(page.locator('p[data-docx-editable]', { hasText: /^Bulleted beta one$/ })).toBeVisible();
  await expect.poll(() => bridge.sha(workingVersion()), saveWait).toBe(drawnHash);
  await expect(status).toHaveText('Saved to report_v02.docx', saveWait);
  // The next undo goes back past the save the pages were drawn from, named
  // by its id: " one" goes, and " xyz" does not come back.
  await page.keyboard.press('ControlOrMeta+z');
  await expect.poll(() => historySteps(page), saveWait).toBe(2);
  expect(texts(workingVersion())).toEqual(before);
  expect(bridge.sha(workingVersion())).toBe(sourceHash);
  const undo = (await getTauriCalls(page)).filter((entry) => entry.cmd === 'glass_docx_undo')
    .map((entry) => (entry.args as { request: { before: number | null } }).request.before);
  expect(undo).toHaveLength(2);
  expect(undo[0]).toBeNull();
  expect(typeof undo[1]).toBe('number');
});

test('an undo is taken at its key: what is typed or pressed while its saves land is refused, never saved and taken back in its place', async ({ page }) => {
  // Real-core saves, each undo's own and the reopens after them: beside
  // other workers one core run has taken 6 s, past the 30 s default.
  test.slow();
  const reader = await openReader(page);
  const before = texts(bridge.sourcePath);
  const at = before.indexOf('Bulleted beta');
  const withItem = (...items: string[]) => [...before.slice(0, at), ...items, ...before.slice(at + 1)];
  await caretAt(page, 'Bulleted beta', 'end');
  await page.keyboard.type(' one');
  // The split's save is held until the keys after the undo are in, as a
  // user presses them while it is in flight.
  let release!: () => void;
  const held = new Promise<void>((resolve) => { release = resolve; });
  await page.route((url) => url.href === `${bridge.url}/glass_docx_apply`, async (route) => {
    if (route.request().postData()?.includes('split_paragraph')) await held;
    await route.continue();
  });
  await page.keyboard.press('Enter');
  await page.keyboard.press('ControlOrMeta+z');
  // Busy from the key on: Undo is off, and the page takes nothing more.
  await expect(reader.getByTestId('glass-docx-history-status')).toHaveText('Undoing…');
  await expect(reader.getByTestId('glass-docx-undo')).toBeDisabled();
  await page.keyboard.type('x');
  await page.keyboard.press('ControlOrMeta+z');
  await expect(page.locator('[data-sonner-toast]', { hasText: 'Wait for the undo to finish.' })).toBeVisible();
  release();
  await expect.poll(() => historySteps(page), saveWait).toBe(1);
  // The split was taken back, " one" was kept, and "x" never reached the file.
  expect(texts(workingVersion())).toEqual(withItem('Bulleted beta one'));
  expect((await applies(page)).flatMap((request) => request.transaction.edits.map((edit) => edit.op))).toEqual(['insert_text', 'split_paragraph']);
  expect((await getTauriCalls(page)).filter((entry) => entry.cmd === 'glass_docx_undo')).toHaveLength(1);
  // The pages come back from the file, and take typing again.
  await expect(reader.getByTestId('glass-docx-undo')).toBeEnabled(saveWait);
  await expect(reader.getByTestId('glass-docx-history-status')).toHaveCount(0);
  await expect(page.locator('p[data-docx-editable]', { hasText: /^Bulleted beta one$/ })).toBeVisible();
  expect((await historyRows(page)).map((row) => row.eventType)).toEqual(['workbench.docx_undo']);
});

test('typing into a signed document says once that the edit breaks the signature', async ({ page }) => {
  // The core puts this warning first on every save of a signed package
  // (glassdocx-core package.rs, tested there). report.docx is unsigned, so
  // each save's receipt gains it at the IPC seam, as a signed one arrives.
  const signed = 'This document is digitally signed, and editing breaks the signature. The saved version keeps the signature parts unchanged, not renewed, so apps that check signatures should report it as invalid.';
  const reader = await openReader(page);
  await page.evaluate((warning) => {
    const win = window as unknown as {
      __TAURI_INTERNALS__: { invoke: (command: string, args: unknown) => Promise<unknown> };
      __SIGNED_TOASTS__: number;
    };
    const ipc = win.__TAURI_INTERNALS__;
    const invoke = ipc.invoke;
    ipc.invoke = async (command, args) => {
      const result = await invoke(command, args);
      if (command === 'glass_docx_apply') (result as { receipt: { steps: { warnings: string[] }[] } }).receipt.steps[0].warnings.unshift(warning);
      return result;
    };
    // Count every toast that says it, however briefly each one stays up.
    win.__SIGNED_TOASTS__ = 0;
    new MutationObserver((records) => {
      for (const node of records.flatMap((record) => [...record.addedNodes])) {
        if (!(node instanceof HTMLElement)) continue;
        const toasts = [...(node.matches('[data-sonner-toast]') ? [node] : []), ...node.querySelectorAll('[data-sonner-toast]')];
        win.__SIGNED_TOASTS__ += toasts.filter((toast) => toast.textContent?.includes(warning)).length;
      }
    }).observe(document.body, { childList: true, subtree: true });
  }, signed);

  const toasts = () => page.evaluate(() => (window as unknown as { __SIGNED_TOASTS__: number }).__SIGNED_TOASTS__);
  await caretAt(page, 'Bulleted beta', 'end');
  // One input event, so one save (see the top of the file).
  await page.keyboard.insertText(' and gamma');
  const status = reader.getByTestId('glass-docx-save-status');
  await expect(status).toHaveText('Saved to report_v02.docx', saveWait);
  // Counted, not looked for: a toast may already be gone on a slow run.
  await expect.poll(toasts).toBe(1);

  // The next save carries the same warning; it is not said again.
  await page.keyboard.type('!');
  await expect.poll(() => texts(workingVersion()).includes('Bulleted beta and gamma!'), saveWait).toBe(true);
  await expect(status).toHaveText('Saved to report_v02.docx', saveWait);
  expect(await applies(page)).toHaveLength(2);
  expect(await toasts()).toBe(1);
});

test('Enter and Backspace restructure the saved document and keep run formatting', async ({ page }) => {
  await openReader(page);
  const mixed = 'This document exercises the retained-package reader';
  const before = texts(bridge.sourcePath);
  const paragraph = before.find((text) => text.startsWith(mixed))!;
  // Split inside the BOLD run: both halves must stay bold.
  const offset = 'This document exercises the retained-'.length;
  await caretAt(page, paragraph, offset);
  await page.keyboard.press('Enter');
  await page.keyboard.type('NEW ');
  await expect.poll(() => existsSyncSafe(workingVersion()) && texts(workingVersion()).some((text) => text.startsWith('NEW package reader')), saveWait).toBe(true);

  const saved = bridge.inspect(workingVersion()).descriptor.paragraphs;
  const head = saved.find((candidate) => candidate.runs.map((run) => run.text).join('') === 'This document exercises the retained-')!;
  const tail = saved[saved.indexOf(head) + 1];
  expect(tail.runs.map((run) => run.text).join('').startsWith('NEW package reader with ')).toBe(true);
  expect(head.runs[head.runs.length - 1]).toMatchObject({ text: 'retained-', bold: true });
  expect(tail.runs.find((run) => run.text.includes('package reader'))).toMatchObject({ bold: true });
  expect(saved.length).toBe(before.length + 1);

  // Backspace at the start of the new paragraph joins it back.
  await expect(page.locator('p[data-docx-editable]', { hasText: /^NEW package reader/ })).toBeVisible(saveWait);
  await caretAt(page, tail.runs.map((run) => run.text).join(''), 0);
  await page.keyboard.press('Backspace');
  await expect.poll(() => texts(workingVersion()).length, saveWait).toBe(before.length);
  expect(texts(workingVersion()).some((text) => text.startsWith('This document exercises the retained-NEW package reader'))).toBe(true);
  expect((await applies(page)).every((request) => request.transaction.edits.length === 1)).toBe(true);
});

/** A caret right before or right after the footnote mark of report.docx's
 *  "Footnoted claim.", as a click beside it leaves one. */
async function besideNoteMark(page: Page, side: 'before' | 'after') {
  await page.evaluate((side) => {
    const mark = document.querySelector('[data-testid="glass-docx-reader"] p[data-docx-editable] .glassdocx-note-mark')!;
    const range = document.createRange();
    if (side === 'before') range.setStartBefore(mark);
    else range.setStartAfter(mark);
    document.querySelector<HTMLElement>('[data-testid="glass-docx-render-root"]')!.focus();
    const selection = window.getSelection()!;
    selection.removeAllRanges();
    selection.addRange(range);
  }, side);
}

test('typing after a footnote mark and then before it saves each on its side, and keeps the mark', async ({ page }) => {
  const reader = await openReader(page);
  await expect(reader.locator('p[data-docx-editable]', { hasText: 'Footnoted claim.' })).toBeVisible();
  await besideNoteMark(page, 'after');
  // One input event, so one save per side (see the top of the file).
  await page.keyboard.insertText(' More.');
  await besideNoteMark(page, 'before');
  await page.keyboard.type('!');
  await expect.poll(() => existsSyncSafe(workingVersion()) && texts(workingVersion()).includes('Footnoted claim.! More.'), saveWait).toBe(true);
  // The file, read back: "!" before the reference run, " More." after it.
  const xml = bridge.part(workingVersion(), 'word/document.xml');
  const paragraph = xml.slice(xml.lastIndexOf('<w:p>', xml.indexOf('Footnoted claim.')), xml.indexOf('</w:p>', xml.indexOf('Footnoted claim.')));
  const [bang, reference, more] = ['>!<', 'footnoteReference', '> More.<'].map((needle) => paragraph.indexOf(needle));
  expect(bang).toBeGreaterThan(0);
  expect(reference).toBeGreaterThan(bang);
  expect(more).toBeGreaterThan(reference);
  expect(bridge.part(workingVersion(), 'word/footnotes.xml')).toContain('Source: the GlassDocx corpus generator.');
  // One side per save, each saying which side of the mark it goes.
  const edits = (await applies(page)).map((request) => request.transaction.edits);
  expect(edits).toEqual([
    [expect.objectContaining({ op: 'insert_text', offset: 16, text: ' More.', after_objects: 1 })],
    [expect.objectContaining({ op: 'insert_text', offset: 16, text: '!', after_objects: 0 })],
  ]);
  // Backspace right after the mark would take it: refused, with the reason.
  await besideNoteMark(page, 'after');
  await page.keyboard.press('Backspace');
  await expect(page.locator('[data-sonner-toast]', { hasText: 'A note mark cannot be deleted or typed over here.' })).toBeVisible();
  await expect(reader.locator('p[data-docx-editable] .glassdocx-note-mark')).toHaveCount(1);
});

test('a paste from a web page keeps its bold and italic, one verified step per line, with the Enter between them', async ({ page }) => {
  const reader = await openReader(page);
  await caretAt(page, 'Bulleted beta', 'end');
  await page.evaluate(() => {
    const data = new DataTransfer();
    data.setData('text/plain', ' bold and italic\nnext line');
    data.setData('text/html', '<p>&nbsp;<b>bold</b> and <i>italic</i></p><p><u>next</u> line</p>');
    document.querySelector('[data-testid="glass-docx-render-root"]')!.dispatchEvent(new ClipboardEvent('paste', { clipboardData: data, bubbles: true, cancelable: true }));
  });
  await expect(reader.locator('p[data-docx-editable]', { hasText: /^next line$/ })).toBeVisible();
  await expect.poll(() => existsSyncSafe(workingVersion()) && texts(workingVersion()).includes('next line'), saveWait).toBe(true);
  expect((await applies(page)).map((request) => request.transaction.edits.map((edit) => edit.op))).toEqual([
    ['insert_formatted_text'], ['split_paragraph'], ['insert_formatted_text'],
  ]);
  // The file, read back by the core: each run with its own format.
  const paragraphs = bridge.inspect(workingVersion()).descriptor.paragraphs;
  const beta = paragraphs.find((candidate) => candidate.text === 'Bulleted beta bold and italic')!;
  expect(beta.runs.map((run) => [run.text, run.bold, run.italic])).toEqual([
    ['Bulleted beta', false, false], [' ', false, false], ['bold', true, false], [' and ', false, false], ['italic', false, true],
  ]);
  const next = paragraphs.find((candidate) => candidate.text === 'next line')!;
  expect(next.runs.map((run) => [run.text, run.underline])).toEqual([['next', true], [' line', false]]);
  await expect(reader.getByTestId('glass-docx-save-status')).toHaveText('Saved to report_v02.docx', saveWait);
});

/** A caret at the end of the `index`th page's copy of its header or
 *  footer line: an editing host of its own inside the read-only region, so
 *  it takes the focus, as a click there leaves it. */
async function caretInCopy(page: Page, region: 'header' | 'footer', index: number) {
  await page.evaluate(({ region, index }) => {
    const node = document.querySelectorAll('[data-testid="glass-docx-render-root"] section.glassdocx')[index]
      .querySelector<HTMLElement>(`${region} p[data-docx-ordinal]`)!;
    node.scrollIntoView({ block: 'center' });
    node.focus();
    const range = document.createRange();
    range.selectNodeContents(node);
    range.collapse(false);
    window.getSelection()!.removeAllRanges();
    window.getSelection()!.addRange(range);
  }, { region, index });
}
/** The `data-page-number` of the page holding the selection's anchor. */
const caretPage = (page: Page) => page.evaluate(() => {
  const anchor = window.getSelection()?.anchorNode;
  return (anchor instanceof Element ? anchor : anchor?.parentElement)?.closest<HTMLElement>('.glass-docx-page')?.dataset.pageNumber ?? null;
});

// running-header.docx: one default header and footer, drawn on three pages.
test('typing into page 3\'s header saves the part; every page shows it, and the caret stays on page 3 to type on', async ({ page }) => {
  await bridge.close();
  bridge = await startDocxCoreBridge('running-header.docx');
  const reader = await openReader(page);
  const failures = await watchFailures(page);
  const copies = reader.getByTestId('glass-docx-render-root').locator('header p[data-docx-ordinal]');
  await expect(copies).toHaveCount(3);
  for (const copy of await copies.all()) await expect(copy).toHaveAttribute('data-docx-editable', 'true');
  await caretInCopy(page, 'header', 2);
  await page.keyboard.type(' draft');
  // Saved into the header part itself, in a run after the one it continues.
  await expect.poll(() => existsSyncSafe(workingVersion()) && texts(workingVersion()).includes('Running header draft'), saveWait).toBe(true);
  expect(bridge.part(workingVersion(), 'word/header1.xml')).toContain('<w:t>Running header</w:t></w:r><w:r><w:t xml:space="preserve"> draft</w:t>');
  // Once the pages are laid out again every copy reads it, and the caret
  // is where it was typed, in view: no jump to page 1.
  await expect(copies).toHaveText(Array(3).fill('Running header draft'), saveWait);
  await expect.poll(() => caretPage(page)).toBe('3');
  await expect(copies.nth(2)).toBeInViewport();
  // The next keys go on there, on the new pages.
  await page.keyboard.type(' more');
  await expect.poll(() => texts(workingVersion()).includes('Running header draft more'), saveWait).toBe(true);
  await expect(copies).toHaveText(Array(3).fill('Running header draft more'), saveWait);
  expect(await caretPage(page)).toBe('3');
  expect(texts(workingVersion())).toEqual([...texts(bridge.sourcePath).slice(0, 3), 'Running header draft more', 'Running footer']);
  expect(await failures()).toEqual([]);
});

test('typing on in page 3\'s header while its save is in flight only adds to the saved header, and page 1\'s copy says why it takes no key', async ({ page }) => {
  await bridge.close();
  bridge = await startDocxCoreBridge('running-header.docx');
  const reader = await openReader(page);
  const failures = await watchFailures(page);
  const copies = reader.getByTestId('glass-docx-render-root').locator('header p[data-docx-ordinal]');
  // The first save is held until the keys after it are in.
  let reached!: () => void;
  const saving = new Promise<void>((resolve) => { reached = resolve; });
  let release!: () => void;
  const held = new Promise<void>((resolve) => { release = resolve; });
  await page.route(`${bridge.url}/glass_docx_apply`, async (route) => {
    reached();
    await held;
    await route.continue();
  }, { times: 1 });
  await caretInCopy(page, 'header', 2);
  await page.keyboard.type(' one');
  await saving;
  await page.keyboard.type(' two');
  // Page 1's copy is held while page 3's is typed in: a key there types
  // nothing, and says why.
  await expect(copies.first()).toHaveAttribute('contenteditable', 'false');
  await copies.first().click();
  await page.keyboard.type('x');
  await expect(page.locator('[data-sonner-toast]', { hasText: 'This header or footer is being edited on another page' })).toBeVisible();
  await expect(copies.first()).toHaveText('Running header');
  release();
  await expect.poll(() => existsSyncSafe(workingVersion()) && texts(workingVersion()).includes('Running header one two'), saveWait).toBe(true);
  await expect(copies).toHaveText(Array(3).fill('Running header one two'), saveWait);
  // Every save only added to the header: none took text away, or saved
  // page 1's copy back over page 3's.
  const edits = (await applies(page)).flatMap((request) => request.transaction.edits as unknown as { op: string; anchor: { part: string }; text: string }[]);
  expect(edits.length).toBeGreaterThan(1);
  expect(edits.every((edit) => edit.op === 'insert_text' && edit.anchor.part === 'word/header1.xml')).toBe(true);
  expect(edits.map((edit) => edit.text).join('')).toBe(' one two');
  expect(await failures()).toEqual([]);
});

test('a click into page 1\'s copy while page 3\'s header save is in flight leaves the caret there, at the end, to type on once the pages are laid out again', async ({ page }) => {
  await bridge.close();
  bridge = await startDocxCoreBridge('running-header.docx');
  const reader = await openReader(page);
  const failures = await watchFailures(page);
  const copies = reader.getByTestId('glass-docx-render-root').locator('header p[data-docx-ordinal]');
  let reached!: () => void;
  const saving = new Promise<void>((resolve) => { reached = resolve; });
  let release!: () => void;
  const held = new Promise<void>((resolve) => { release = resolve; });
  await page.route(`${bridge.url}/glass_docx_apply`, async (route) => {
    reached();
    await held;
    await route.continue();
  }, { times: 1 });
  await caretInCopy(page, 'header', 2);
  await page.keyboard.type(' a');
  await saving;
  // Page 1's copy is held, and reads as drawn: a click on its last letter's
  // right half puts the caret at its end.
  await expect(copies.first()).toHaveAttribute('contenteditable', 'false');
  const end = await copies.first().evaluate((node) => {
    const range = document.createRange();
    range.selectNodeContents(node);
    const text = range.getBoundingClientRect();
    const box = node.getBoundingClientRect();
    return { x: text.right - box.left - 1, y: text.top - box.top + text.height / 2 };
  });
  await copies.first().click({ position: end });
  expect(await caretPage(page)).toBe('1');
  expect(await page.evaluate(() => {
    const anchor = getSelection()?.anchorNode;
    return (anchor instanceof Element ? anchor : anchor?.parentElement)?.closest<HTMLElement>('header p')?.dataset.docxPart ?? null;
  })).toBe('word/header1.xml');
  release();
  await expect(copies).toHaveText(Array(3).fill('Running header a'), saveWait);
  // The new pages hold the caret in page 1's copy, at the end of what it
  // reads now, and the next key types there.
  await expect.poll(() => caretPage(page)).toBe('1');
  await page.keyboard.type('Z');
  await expect.poll(() => texts(workingVersion()).includes('Running header aZ'), saveWait).toBe(true);
  await expect(copies).toHaveText(Array(3).fill('Running header aZ'), saveWait);
  expect(await caretPage(page)).toBe('1');
  expect(await failures()).toEqual([]);
});

test('typing over a selection across paragraphs saves one joined paragraph, head, typed text and tail', async ({ page }) => {
  await openReader(page);
  const before = texts(bridge.sourcePath);
  await selectAcross(page, 'Bulleted alpha', 3, 'Bulleted gamma', 4);
  await page.keyboard.type('x');
  // The page joins at once; typing goes on at the caret after the x.
  await expect(page.locator('p[data-docx-editable]', { hasText: /^Bulxeted gamma$/ })).toBeVisible();
  await page.keyboard.type('y');
  await expect.poll(() => existsSyncSafe(workingVersion()) && texts(workingVersion()).includes('Bulxyeted gamma'), saveWait).toBe(true);
  const saved = bridge.inspect(workingVersion()).descriptor.paragraphs;
  expect(saved.length).toBe(before.length - 2);
  expect(texts(workingVersion()).filter((text) => text.startsWith('Bul'))).toEqual(['Bulxyeted gamma']);
  // The joined paragraph keeps the first paragraph's style (a bullet here).
  expect(saved.find((paragraph) => paragraph.text === 'Bulxyeted gamma')!.style_id).toBe('ListBullet');
  const ops = (await applies(page)).map((request) => request.transaction.edits.map((edit) => edit.op));
  expect(ops[0]).toEqual(['replace_text_span']);
  expect((await applies(page))[0].transaction.edits[0]).toMatchObject({ expected_text: 'leted alpha\nBulleted beta\nBull', text: 'x' });
  expect(ops.slice(1).flat().every((op) => op === 'insert_text')).toBe(true);
});

test('with Track changes on, typing over paragraphs keeps them, records Word\'s deletion and insertion, and saves every keystroke in order', async ({ page }) => {
  const reader = await openReader(page);
  const before = texts(bridge.sourcePath);
  await reader.getByRole('tab', { name: 'Review' }).click();
  await reader.getByTestId('glass-docx-track-changes').click();
  // The session must not fail its adopt after the save and reload the page.
  const failures = await watchFailures(page);
  await page.evaluate(() => { document.querySelector<HTMLElement>('[data-testid="glass-docx-render-root"]')!.dataset.typedPage = 'true'; });
  await selectAcross(page, 'Bulleted alpha', 3, 'Bulleted gamma', 4);
  await page.keyboard.type('xyz');
  // The page keeps the paragraphs and shows the typed text where the file
  // puts it, after the last paragraph's selected head; typing goes on there.
  await expect(page.locator('p[data-docx-editable]', { hasText: /^Bullxyzeted gamma$/ })).toBeVisible();
  // Saved once the file reads so: no status is waited for, because the
  // pages laid out again after a tracked save show none until the next key.
  await expect.poll(() => existsSyncSafe(workingVersion()) && texts(workingVersion()).includes('Bullxyzeted gamma'), saveWait).toBe(true);
  const saved = bridge.inspect(workingVersion()).descriptor.paragraphs;
  expect(saved.length).toBe(before.length);
  const [alpha, beta, gamma] = ['Bulleted alpha', 'Bulleted beta', 'Bullxyzeted gamma']
    .map((text) => saved.find((paragraph) => paragraph.runs.map((run) => run.text).join('') === text)!);
  const by = (kind: string) => ({ change: expect.objectContaining({ kind, author: 'e2e-user' }) });
  expect(alpha.runs.find((run) => run.text === 'leted alpha')).toMatchObject(by('deleted'));
  expect(alpha.mark_change).toMatchObject({ kind: 'deleted', author: 'e2e-user' });
  expect(beta.mark_change).toMatchObject({ kind: 'deleted', author: 'e2e-user' });
  expect(gamma.runs.find((run) => run.text === 'Bull')).toMatchObject(by('deleted'));
  // Every typed character, in order, an insertion by the user.
  const inserted = gamma.runs.filter((run) => run.change?.kind === 'inserted');
  expect(inserted.map((run) => run.text).join('')).toBe('xyz');
  for (const run of inserted) expect(run).toMatchObject(by('inserted'));
  // One span, then the typing after it, each saved on its own.
  const ops = (await applies(page)).map((request) => request.transaction.edits.map((edit) => edit.op));
  expect(ops[0]).toEqual(['replace_text_span']);
  expect(ops.slice(1).flat().every((op) => op === 'insert_text')).toBe(true);
  // The page typed on is laid out again from the saved file: the selection
  // struck through, the paragraphs still apart.
  const rendered = page.locator('[data-testid="glass-docx-render-root"]:not([data-typed-page])');
  await expect(rendered.locator('del', { hasText: 'leted alpha' })).toBeVisible(saveWait);
  // Swapping the pages in lets go of the session that saved; it still says so.
  await expect(reader.getByTestId('glass-docx-save-status')).toHaveText('Saved to report_v02.docx');
  expect(await failures()).toEqual([]);
});

test('Shift+Enter saves a line break (w:br) inside the paragraph, mid-text and at its end', async ({ page }) => {
  const reader = await openReader(page);
  const before = texts(bridge.sourcePath);
  await caretAt(page, 'Bulleted beta', 'Bulleted'.length);
  await page.keyboard.press('Shift+Enter');
  await page.keyboard.type('NEW');
  await caretAt(page, 'Bulleted gamma', 'end');
  await page.keyboard.press('Shift+Enter');
  await expect.poll(() => existsSyncSafe(workingVersion()) && texts(workingVersion()), saveWait)
    .toEqual(expect.arrayContaining(['Bulleted\nNEW beta', 'Bulleted gamma\n']));

  // Typed text, not a new paragraph: nothing split, and the count held.
  expect((await applies(page)).flatMap((request) => request.transaction.edits.map((edit) => edit.op))
    .every((op) => op === 'insert_text')).toBe(true);
  expect(texts(workingVersion())).toHaveLength(before.length);
  // In the file, a plain w:br sits between the halves, and one ends gamma.
  const xml = bridge.part(workingVersion(), 'word/document.xml');
  const paragraphXml = (needle: RegExp) => xml.split('</w:p>').filter((candidate) => needle.test(candidate));
  const [beta] = paragraphXml(/NEW/);
  expect(paragraphXml(/NEW/)).toHaveLength(1);
  expect(beta.replace(/<[^>]*>/g, (tag) => (tag === '<w:br/>' ? '|' : ''))).toBe('Bulleted|NEW beta');
  const [gamma] = paragraphXml(/Bulleted gamma/);
  expect(gamma.replace(/<[^>]*>/g, (tag) => (tag === '<w:br/>' ? '|' : ''))).toBe('Bulleted gamma|');

  // The saved paragraph is still the page's: typing on goes on saving into it.
  await expect(reader.getByTestId('glass-docx-save-status')).toHaveText('Saved to report_v02.docx', saveWait);
  await caretAt(page, 'BulletedNEW beta', 'end');
  await page.keyboard.type('!');
  await expect.poll(() => texts(workingVersion()).includes('Bulleted\nNEW beta!'), saveWait).toBe(true);
});

test('a line break the host re-rendered from the saved file stays editable', async ({ page }) => {
  // Tracked, every save re-renders: the page is laid out again from the file.
  const reader = await openReader(page);
  await reader.getByRole('tab', { name: 'Review' }).click();
  await reader.getByTestId('glass-docx-track-changes').click();
  await caretAt(page, 'Bulleted beta', 'Bulleted'.length);
  await page.evaluate(() => { document.querySelector<HTMLElement>('[data-testid="glass-docx-render-root"]')!.dataset.typedPage = 'true'; });
  await page.keyboard.press('Shift+Enter');
  await page.keyboard.type('NEW');
  await expect.poll(() => existsSyncSafe(workingVersion()) && texts(workingVersion()).includes('Bulleted\nNEW beta'), saveWait).toBe(true);
  // The page typed on was swapped out for one laid out from the saved file…
  await expect(page.locator('[data-testid="glass-docx-render-root"]:not([data-typed-page])').locator('p[data-docx-editable]', { hasText: 'BulletedNEW beta' }))
    .toBeVisible(saveWait);
  // …where the paragraph reads as the model does, break included, so typing on is saved.
  await caretAt(page, 'BulletedNEW beta', 'end');
  await page.keyboard.type('!');
  await expect.poll(() => texts(workingVersion()).includes('Bulleted\nNEW beta!'), saveWait).toBe(true);
});

test('with Track changes on, typing is recorded as a tracked insertion by the user', async ({ page }) => {
  const reader = await openReader(page);
  await reader.getByRole('tab', { name: 'Review' }).click();
  await reader.getByTestId('glass-docx-track-changes').click();
  await expect(reader.getByTestId('glass-docx-track-changes')).toHaveAttribute('aria-pressed', 'true');
  await caretAt(page, 'Bulleted alpha', 'end');
  // One input event, so one save and one inserted run.
  await page.keyboard.insertText(' tracked');
  await expect.poll(async () => (await applies(page)).length, saveWait).toBeGreaterThan(0);
  expect((await applies(page))[0].transaction.track_changes).toBe(true);
  await expect.poll(() => existsSyncSafe(workingVersion()) && texts(workingVersion()).includes('Bulleted alpha tracked'), saveWait).toBe(true);
  const saved = bridge.inspect(workingVersion()).descriptor.paragraphs.find((candidate) => candidate.text.startsWith('Bulleted alpha'))!;
  // Every typed character, an insertion by the user, however many saves the
  // keys straddled: on a loaded machine the 2 s timer can fire mid-word.
  const inserted = saved.runs.filter((run) => run.change?.kind === 'inserted');
  expect(inserted.map((run) => run.text).join('')).toBe(' tracked');
  for (const run of inserted) expect(run).toMatchObject({ change: { kind: 'inserted', author: 'e2e-user' } });
});

test('leaving the document before the autosave fires still saves what was typed', async ({ page }) => {
  await page.clock.install();
  const reader = await openReader(page);
  // The page's clock stops, so the autosave timer cannot fire however long
  // the typing takes: only leaving can save it.
  await page.clock.pauseAt(await page.evaluate(() => Date.now()) + 1_000);
  await caretAt(page, 'Bulleted gamma', 'end');
  await page.keyboard.type(' typed just before leaving');
  await expect(reader.getByTestId('glass-docx-save-status')).toHaveText('Unsaved changes');
  expect(await applies(page)).toHaveLength(0);
  await reader.getByRole('tab', { name: 'File' }).click();
  await page.locator('header').getByRole('button', { name: 'New Workbench tab' }).click();
  await expect(page.getByTestId('glass-docx-reader')).toHaveCount(0);
  await expect.poll(() => existsSyncSafe(workingVersion()) && texts(workingVersion()).includes('Bulleted gamma typed just before leaving'), saveWait).toBe(true);
});

function existsSyncSafe(path: string): boolean {
  try {
    bridge.sha(path);
    return true;
  } catch {
    return false;
  }
}


test('native hyphens and positional tabs draw the text the core edits, preserving untouched token XML', async ({ page }) => {
  execFileSync('python3', ['-c', `
import sys, zipfile
path=sys.argv[1]
with zipfile.ZipFile(path) as z: parts=[(i,z.read(i.filename)) for i in z.infolist()]
with zipfile.ZipFile(path,'w') as z:
 for info, data in parts:
  if info.filename=='word/document.xml':
   data=data.replace(b'Bulleted beta',b'Form 10</w:t><w:noBreakHyphen/><w:t>K and co</w:t><w:softHyphen/><w:t>operated')
   data=data.replace(b'Bulleted alpha',b'Tabs L</w:t><w:ptab w:alignment="left" w:relativeTo="margin" w:leader="none"/><w:t>R')
  z.writestr(info,data)
`, bridge.sourcePath]);
  const reader = await openReader(page);
  const initial = 'Form 10\u2011K and co\u00adoperated';
  await expect(reader.locator('p[data-docx-editable]', { hasText: initial })).toBeVisible();
  await expect(reader.locator('p[data-docx-editable]', { hasText: 'Tabs L' })).toBeVisible();
  expect(texts(bridge.sourcePath)).toContain('Tabs L\tR');
  await caretAt(page, initial, 9);
  await page.keyboard.press('Backspace');
  await page.keyboard.type('Q');
  await expect.poll(() => existsSyncSafe(workingVersion()) && texts(workingVersion()).includes('Form 10\u2011Q and co\u00adoperated'), saveWait).toBe(true);
  const xml = bridge.part(workingVersion(), 'word/document.xml');
  expect(xml).toContain('<w:noBreakHyphen/>');
  expect(xml).toContain('<w:softHyphen/>');
  expect(xml).toContain('<w:ptab ');
});

test('a refused typing save retains a local text recovery copy across reload without replay', async ({ page }) => {
  const reader = await openReader(page);
  const before = bridge.sha(bridge.sourcePath);
  await page.route(`${bridge.url}/glass_docx_apply`, async (route) => {
    await route.fulfill({ status: 409, contentType: 'application/json', body: JSON.stringify({ error: 'Synthetic stale revision refusal' }) });
  });
  await caretAt(page, 'Bulleted beta', 'end');
  await page.keyboard.insertText(' retained local draft');
  const recovery = reader.getByTestId('glass-docx-recovery');
  await expect(recovery).toContainText('Edit not saved', saveWait);
  await recovery.getByText('Show recovery text').click();
  await expect(recovery.getByLabel('Recovered unsaved text')).toContainText('Bulleted beta retained local draft');
  expect(bridge.sha(bridge.sourcePath)).toBe(before);
  expect(existsSyncSafe(workingVersion())).toBe(false);
  await page.reload();
  await page.locator('header').getByRole('button', { name: /^Workbench$/ }).click();
  const home = page.getByTestId('workbench-home-session').filter({ hasText: 'Conformance report' });
  await expect(home).toBeVisible();
  await home.click();
  await expect(page.getByTestId('glass-docx-recovery')).toContainText('Recovered unsaved text');
  await page.getByTestId('glass-docx-recovery').getByText('Show recovery text').click();
  await expect(page.getByLabel('Recovered unsaved text')).toContainText('retained local draft');
  expect((await applies(page)).length).toBe(0);
  expect(bridge.sha(bridge.sourcePath)).toBe(before);
});

test('a refused save arriving after the reader leaves retains the last rendered draft', async ({ page }) => {
  const reader = await openReader(page);
  const before = bridge.sha(bridge.sourcePath);
  let arrived!: () => void;
  const saving = new Promise<void>((resolve) => { arrived = resolve; });
  let release!: () => void;
  const held = new Promise<void>((resolve) => { release = resolve; });
  await page.route(`${bridge.url}/glass_docx_apply`, async (route) => {
    arrived();
    await held;
    await route.fulfill({ status: 409, contentType: 'application/json', body: JSON.stringify({ error: 'Synthetic delayed stale refusal' }) });
  });
  await caretAt(page, 'Bulleted beta', 'end');
  await page.keyboard.insertText(' survives leaving');
  await saving;
  await page.locator('header').getByRole('button', { name: /^Workroom$/ }).click();
  release();
  await expect.poll(async () => page.evaluate(() => Object.keys(localStorage).filter((key) => key.startsWith('glasswork:document-recovery:')).map((key) => localStorage.getItem(key)).join(''))).toContain('survives leaving');
  await page.locator('header').getByRole('button', { name: /^Workbench$/ }).click();
  await expect(reader.getByTestId('glass-docx-recovery')).toBeVisible();
  await reader.getByTestId('glass-docx-recovery').getByText('Show recovery text').click();
  await expect(reader.getByLabel('Recovered unsaved text')).toContainText('survives leaving');
  expect(bridge.sha(bridge.sourcePath)).toBe(before);
});

test('typing has a restart recovery copy before the first autosave request', async ({ page }) => {
  await page.clock.install();
  const reader = await openReader(page);
  const before = bridge.sha(bridge.sourcePath);
  await page.clock.pauseAt(await page.evaluate(() => Date.now()) + 1_000);
  await caretAt(page, 'Bulleted gamma', 'end');
  await page.keyboard.insertText(' first unsaved');
  await page.keyboard.insertText(' latest unsaved');
  await expect(reader.getByTestId('glass-docx-save-status')).toHaveText('Unsaved changes');
  expect(await applies(page)).toHaveLength(0);
  const prefix = `glasswork:document-recovery:${encodeURIComponent(bridge.sourcePath)}:typing`;
  const copy = await page.evaluate((prefix) => { const key = Object.keys(localStorage).find((key) => key.startsWith(prefix)); return JSON.parse(key ? localStorage.getItem(key) ?? 'null' : 'null'); }, prefix);
  expect(copy?.text).toContain('Bulleted gamma first unsaved latest unsaved');
  // Reload destroys the unsent editor/timer. It must show the checkpoint,
  // never replay its text into the original document.
  await page.reload();
  await page.locator('header').getByRole('button', { name: /^Workbench$/ }).click();
  // Selecting the surface can restore an active document, not its Home.
  // Exercise that state deliberately before navigating via the public new-tab action.
  await page.getByTestId('workbench-title-tab').filter({ hasText: 'Conformance report' }).click();
  await expect(page.getByTestId('glass-docx-reader')).toBeVisible();
  await expect(page.getByTestId('workbench-home-session')).toHaveCount(0);
  await page.getByRole('button', { name: 'New Workbench tab', exact: true }).click();
  await page.getByTestId('workbench-home-session').filter({ hasText: 'Conformance report' }).click();
  const recovery = page.getByTestId('glass-docx-recovery');
  await expect(recovery).toContainText('Recovered unsaved text');
  await recovery.getByText('Show recovery text').click();
  await expect(recovery.getByLabel('Recovered unsaved text')).toContainText('latest unsaved');
  expect(bridge.sha(bridge.sourcePath)).toBe(before);
  expect(existsSyncSafe(workingVersion())).toBe(false);
});

for (const outcome of ['saved', 'refused'] as const) {
  test(`an old ${outcome} save cannot clear a reopened reader's newer typing checkpoint`, async ({ page }) => {
    await page.clock.install();
    const reader = await openReader(page);
    let arrived!: () => void;
    const firstSave = new Promise<void>((resolve) => { arrived = resolve; });
    let release!: () => void;
    const held = new Promise<void>((resolve) => { release = resolve; });
    let requests = 0;
    await page.route(`${bridge.url}/glass_docx_apply`, async (route) => {
      requests += 1;
      if (requests === 1) {
        arrived();
        await held;
        if (outcome === 'refused') {
          await route.fulfill({ status: 409, contentType: 'application/json', body: JSON.stringify({ error: 'Synthetic old-session refusal' }) });
          return;
        }
      }
      const response = await route.fetch();
      await route.fulfill({ response });
    });
    await caretAt(page, 'Bulleted beta', 'end');
    await page.keyboard.insertText(' older pending save');
    await firstSave;
    await page.locator('header').getByRole('button', { name: /^Workroom$/ }).click();
    await page.locator('header').getByRole('button', { name: /^Workbench$/ }).click();
    await expect(reader.locator('p[data-docx-editable]').first()).toBeVisible();
    await page.clock.pauseAt(await page.evaluate(() => Date.now()) + 1_000);
    await caretAt(page, 'Bulleted gamma', 'end');
    await page.keyboard.insertText(' NEWER UNSENT checkpoint');
    const pendingText = () => page.evaluate(() => Object.keys(localStorage).filter((key) => key.startsWith('glasswork:document-recovery:') && key.includes(':typing')).map((key) => localStorage.getItem(key)).join(''));
    expect(await pendingText()).toContain('NEWER UNSENT checkpoint');
    release();
    if (outcome === 'refused') await expect.poll(async () => page.evaluate(() => Object.keys(localStorage).filter((key) => key.startsWith('glasswork:document-recovery:') && !key.includes(':typing')).map((key) => localStorage.getItem(key)).join(''))).toContain('older pending save');
    else {
      await expect.poll(() => existsSyncSafe(workingVersion()), saveWait).toBe(true);
      await expect(reader.locator('p[data-docx-editable]', { hasText: 'NEWER UNSENT checkpoint' })).toBeVisible();
    }
    // The newer draft must still have a durable checkpoint or be independently
    // confirmed in a saved file, never silently removed by an old completion.
    // File publication precedes the apply response, reopen and saved-status
    // callback. Wait for that callback's checkpoint cleanup before inspecting
    // its effect on the newer reader; file existence alone is not an ack.
    if (outcome === 'saved') await expect.poll(pendingText, saveWait).not.toContain('older pending save');
    const checkpoint = await pendingText();
    const savedNewer = existsSyncSafe(workingVersion()) && texts(workingVersion()).includes('NEWER UNSENT checkpoint');
    expect(checkpoint.includes('NEWER UNSENT checkpoint') || savedNewer).toBe(true);
  });
}

for (const mutation of ['paragraph split', 'paragraph join', 'soft line break', 'formatted paste', 'list indent', 'header text'] as const) {
  test(`UX-04 ${mutation} undo restores the original package and records attribution`, async ({ page }) => {
    if (mutation === 'header text') {
      await bridge.close();
      bridge = await startDocxCoreBridge('running-header.docx');
    }
    if (mutation === 'list indent') {
      // This positive undo case requires a list that actually defines level1.
      // The original level0-only corpus remains a separate refusal control.
      execFileSync('python3', ['-c', `
import sys,zipfile,copy,xml.etree.ElementTree as E
path=sys.argv[1]; ns='{http://schemas.openxmlformats.org/wordprocessingml/2006/main}'
with zipfile.ZipFile(path) as z: parts=[(i,z.read(i.filename)) for i in z.infolist()]
with zipfile.ZipFile(path,'w') as z:
 for info,data in parts:
  if info.filename=='word/numbering.xml':
   root=E.fromstring(data)
   for abstract in root.findall(ns+'abstractNum'):
    base=abstract.find(ns+'lvl')
    if base is not None and not any(l.get(ns+'ilvl')=='1' for l in abstract.findall(ns+'lvl')):
     nested=copy.deepcopy(base);nested.set(ns+'ilvl','1')
     ind=nested.find('.//'+ns+'ind')
     if ind is not None:ind.set(ns+'left','1440')
     abstract.append(nested)
   data=E.tostring(root,encoding='utf-8',xml_declaration=True)
  z.writestr(info,data)
`, bridge.sourcePath]);
    }
    const outcomes: string[] = [];
    page.on('response', async (response) => { if (response.url().endsWith('/glass_docx_apply')) outcomes.push(await response.text()); });
    const reader = await openReader(page);
    const original = bridge.sha(bridge.sourcePath);
    if (mutation === 'header text') {
      await caretInCopy(page, 'header', 2);
      await page.keyboard.insertText(' UX04 header');
    } else {
      await caretAt(page, mutation === 'paragraph join' ? 'Bulleted gamma' : 'Bulleted beta', mutation === 'paragraph join' ? 0 : 'end');
      if (mutation === 'paragraph split') await page.keyboard.press('Enter');
      if (mutation === 'paragraph join') await page.keyboard.press('Backspace');
      if (mutation === 'soft line break') await page.keyboard.press('Shift+Enter');
      if (mutation === 'list indent') await reader.getByRole('button', { name: /Increase Indent/ }).click();
      if (mutation === 'formatted paste') await page.evaluate(() => {
        const data = new DataTransfer();
        data.setData('text/plain', ' UX04 rich paste');
        data.setData('text/html', '<p> <b>UX04 rich paste</b></p>');
        document.querySelector('[data-testid="glass-docx-render-root"]')!.dispatchEvent(new ClipboardEvent('paste', { clipboardData: data, bubbles: true, cancelable: true }));
      });
    }
    try {
    await expect.poll(() => existsSyncSafe(workingVersion()) && bridge.sha(workingVersion()) !== original, saveWait).toBe(true);
    // Ribbon formatting has no pending typing buffer; saved bytes and undo
    // attribution are its durable completion oracle.
    if (mutation !== 'list indent') await expect(reader.getByTestId('glass-docx-save-status')).toHaveText(`Saved to ${basename(workingVersion())}`, saveWait);
    if (mutation === 'header text') {
      // Exercise host snapshot undo from freshly drawn saved pages. Native
      // text undo may restore identical OOXML with different ZIP encoding.
      await page.locator('header').getByRole('button', { name: /^Workroom$/ }).click();
      await page.locator('header').getByRole('button', { name: /^Workbench$/ }).click();
      await expect(reader.locator('header p[data-docx-ordinal]').first()).toHaveText('Running header UX04 header', saveWait);
    }
    await expect(reader.getByTestId('glass-docx-undo')).toBeEnabled(saveWait);
    await reader.getByTestId('glass-docx-undo').click();
    await expect.poll(() => bridge.sha(workingVersion()), saveWait).toBe(original);
    expect(bridge.sha(bridge.sourcePath)).toBe(original);
    // The host replaces the file before the reader records its history.
    // Observe both durable boundaries; seeing original bytes alone does
    // not establish that the asynchronous undo operation has finished.
    await expect.poll(async () => {
      const row = (await historyRows(page)).at(-1);
      return { eventType: row?.eventType, hash: row?.payload.toRevision?.content_hash };
    }, saveWait).toEqual({ eventType: 'workbench.docx_undo', hash: original });
    expect(bridge.sha(workingVersion())).toBe(original);
    expect(bridge.sha(bridge.sourcePath)).toBe(original);
    } finally {
      await test.info().attach('independent-tool-outcomes', { body: JSON.stringify({ mutation, outcomes, calls: await applies(page) }, null, 2), contentType: 'application/json' });
    }
  });
}

test('unsupported indent of an imported single-level list explains refusal and preserves bytes', async ({ page }) => {
  const reader = await openReader(page);
  const original = bridge.sha(bridge.sourcePath);
  await caretAt(page, 'Bulleted beta', 'end');
  await reader.getByRole('button', { name: /Increase Indent/ }).click();
  await expect(page.getByText(/does not define list_level 1/).first()).toBeVisible();
  expect(bridge.sha(bridge.sourcePath)).toBe(original);
  expect(existsSyncSafe(workingVersion())).toBe(false);
  expect(await applies(page)).toHaveLength(1);
});

test('explicit save flushes pending typing and File offers Save As', async ({ page }) => {
  const reader = await openReader(page);
  await caretAt(page, 'Bulleted beta', 'end');
  await page.keyboard.insertText(' saved now');
  await page.keyboard.press('ControlOrMeta+s');
  await expect(reader.getByText(/^Saved report_v02.docx ·/)).toBeVisible(saveWait);
  expect(texts(workingVersion())).toContain('Bulleted beta saved now');
  await reader.getByRole('tab', { name: 'File' }).click();
  await expect(reader.getByRole('button', { name: 'Save As', exact: true })).toBeVisible();
  await expect(reader.getByRole('button', { name: 'Workbench home' })).toHaveCount(0);
});

test('Word receives a new path after another edit to the open document', async ({ page }) => {
  const reader = await openReader(page);
  await mockTauriCommand(page, 'glass_docx_open_external', () => ({ app: 'preferred' }));
  await mockTauriCommand(page, 'glass_docx_word_snapshot', () => 'report_v03.docx');
  const opened = async () => (await getTauriCalls(page))
    .filter(({ cmd }) => cmd === 'glass_docx_open_external')
    .map(({ args }) => (args.request as { path: string }).path);
  await caretAt(page, 'Bulleted beta', 'end');
  await page.keyboard.insertText(' one');
  await reader.getByRole('tab', { name: 'File' }).click();
  const word = reader.getByRole('button', { name: 'Open in Microsoft Word' });
  await word.click();
  await expect.poll(opened, saveWait).toEqual([workingVersion()]);
  await caretAt(page, 'Bulleted beta one', 'end');
  await page.keyboard.insertText(' two');
  await word.click();
  await expect.poll(opened, saveWait).toEqual([workingVersion(), 'report_v03.docx']);
  expect(texts(workingVersion())).toContain('Bulleted beta one two');
});
