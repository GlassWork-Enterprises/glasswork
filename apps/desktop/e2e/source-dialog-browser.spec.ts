import { test, expect, type Page } from '@playwright/test';
import type { Operation, Plan } from './source-dialog-harness/services';
import type { RenderOptions } from './source-dialog-harness/main';
import type {} from './source-dialog-harness/types';
const url = (page: Page) => page.getByPlaceholder('Paste a website or YouTube URL');
const title = (page: Page) => page.getByPlaceholder('Optional source title');
const dialog = (page: Page) => page.getByRole('dialog');
const submit = (page: Page) => page.getByRole('button', { name: 'Add URL', exact: true }).click();
const local = (page: Page) => page.getByRole('button', { name: 'Local files or folders', exact: true }).click();
const snapshot = (page: Page) => page.evaluate(() => window.sourceDialogHarness.snapshot());
const count = async (page: Page, name: string) => (await snapshot(page)).calls[name]?.length ?? 0;
const plan = (page: Page, name: Operation, value: Plan) => page.evaluate(({ name, value }) => window.sourceDialogHarness.plan(name, value), { name, value });
const pending = (page: Page, id: string) => expect.poll(async () => (await snapshot(page)).pending.includes(id)).toBe(true);
const settle = (page: Page, id: string, result: 'resolve' | 'reject', value?: unknown) => page.evaluate(async ({ id, result, value }) => {
  window.sourceDialogHarness.settle(id, result, value);
  await window.sourceDialogHarness.flush();
}, { id, result, value });
const render = (page: Page, options: RenderOptions) => page.evaluate(options => window.sourceDialogHarness.render(options), options);
const drop = (page: Page) => page.evaluate(() => window.sourceDialogHarness.drop(['/synthetic/newer.xlsx']));
const busy = (page: Page) => dialog(page).getAttribute('aria-busy');
const noClose = async (page: Page) => expect(await count(page, 'close')).toBe(0);
const reject = (page: Page, name: Operation, message: string) => plan(page, name, { kind: 'reject', message });
let errors: string[];
test.beforeEach(async ({ page }) => {
  errors = [];
  page.on('pageerror', error => errors.push(error.message));
  await page.route('**/*', route => {
    if (new URL(route.request().url()).origin === new URL(test.info().project.use.baseURL as string).origin) return route.continue();
    errors.push('Unexpected external request'); return route.abort();
  });
  await page.goto('/e2e/source-dialog-harness/index.html');
  await page.waitForFunction(() => window.sourceDialogHarness?.snapshot().dropRegistered);
  await expect(dialog(page)).toBeVisible();
});
test.afterEach(() => expect(errors).toEqual([]));

test('M01 hostless URL preserves exact URL/title without queueing', async ({ page }) => {
  await url(page).fill('  https://  '); await title(page).fill('Synthetic title Ω'); await submit(page);
  await expect(page.getByRole('alert')).toContainText('website address');
  expect(await count(page, 'url')).toBe(0); await noClose(page);
  await expect(url(page)).toHaveValue('  https://  '); await expect(title(page)).toHaveValue('Synthetic title Ω');
});
test('M02 URL error is associated, announced and focused', async ({ page }) => {
  await url(page).fill('https://'); await submit(page);
  await expect(url(page)).toHaveAttribute('aria-invalid', 'true'); await expect(url(page)).toBeFocused();
  const id = await url(page).getAttribute('aria-describedby');
  expect(id).toBeTruthy(); await expect(page.locator(`[id="${id}"]`)).toHaveAttribute('role', 'alert');
});
test('M03 editing invalid URL clears error and valid URL queues once', async ({ page }) => {
  await url(page).fill('https://'); await submit(page); await url(page).fill('example.com/path');
  await expect(url(page)).not.toHaveAttribute('aria-invalid'); await expect(page.getByRole('alert')).toHaveCount(0); await submit(page);
  await expect.poll(() => count(page, 'close')).toBe(1);
  expect((await snapshot(page)).calls.url).toEqual([['synthetic-project', 'https://example.com/path', undefined]]);
  expect((await snapshot(page)).calls.close).toEqual([[false]]);
});
test('M04 Enter on invalid URL prevents default and preserves input', async ({ page }) => {
  await url(page).fill('https://');
  await page.evaluate(() => document.addEventListener('keydown', event => {
    if (event.key === 'Enter') window.fixtureEnterPrevented = event.defaultPrevented;
  }, { once: true }));
  await url(page).press('Enter'); await expect(page.getByRole('alert')).toContainText('website address');
  expect(await page.evaluate(() => window.fixtureEnterPrevented)).toBe(true);
  expect(await count(page, 'url')).toBe(0); await noClose(page); await expect(url(page)).toHaveValue('https://');
});
test('M05 queue refusal retains valid input and title', async ({ page }) => {
  await reject(page, 'url', 'Synthetic queue refusal'); await url(page).fill('https://example.com'); await title(page).fill('Retained'); await submit(page);
  await expect(dialog(page)).toContainText('Could not add this URL.'); await expect(dialog(page)).not.toContainText('Synthetic queue refusal');
  await expect(url(page)).toHaveValue('https://example.com'); await expect(title(page)).toHaveValue('Retained'); await noClose(page);
});
test('M06 syntax refusal replaces stale queue error', async ({ page }) => {
  await reject(page, 'url', 'Synthetic earlier queue refusal'); await url(page).fill('https://example.com'); await submit(page);
  await expect(dialog(page)).toContainText('Could not add this URL.'); await url(page).fill('https://'); await submit(page);
  await expect(page.getByRole('alert')).toContainText('website address'); await expect(dialog(page)).not.toContainText('Synthetic earlier queue refusal'); expect(await count(page, 'url')).toBe(1);
});
test('M07 invalid XLSX retains repair guidance and new-picker action', async ({ page }) => {
  await reject(page, 'importFiles', 'Could not create spreadsheet model database: Could not read spreadsheet package: invalid Zip archive: Could not find EOCD'); await local(page);
  await expect(dialog(page)).toContainText('valid XLSX spreadsheet'); await expect(dialog(page)).not.toContainText('Could not find EOCD');
  await expect(dialog(page)).toContainText('GW-IMPORT-XLSX-ZIP-END'); await noClose(page);
  await page.getByRole('button', { name: 'Choose another file', exact: true }).click();
  await expect.poll(() => count(page, 'newPicker')).toBe(1); expect(await count(page, 'importFiles')).toBe(1);
});
test('M08 unknown queue failure omits sensitive canary and retains values', async ({ page }) => {
  const canary = 'Decoder rejected record: /Users/Synthetic/Confidential/private-Ω.xlsx; sk-synthetic-NOT-A-REAL-KEY-7Q9';
  await reject(page, 'url', canary); await url(page).fill('https://example.test'); await title(page).fill('Preserved title Ω'); await submit(page);
  await expect(dialog(page)).toContainText('Could not add this URL.'); await expect(dialog(page)).not.toContainText(canary);
  await expect(url(page)).toHaveValue('https://example.test'); await expect(title(page)).toHaveValue('Preserved title Ω'); await noClose(page); expect(await count(page, 'url')).toBe(1);
});
for (const [index, canary] of ['/Users/Synthetic/Confidential/source-Ω.xlsx', 'sk-synthetic-NOT-A-REAL-KEY-7Q9', 'https://example.test/?token=SYNTHETIC_7Q9'].entries()) {
  test(`M${String(9 + index).padStart(2, '0')} safe URL feedback omits canary ${index + 1}`, async ({ page }) => {
    await reject(page, 'url', 'Decoder rejected record: ' + canary); await url(page).fill('https://example.test'); await title(page).fill('Keep exact title'); await submit(page);
    await expect(dialog(page)).toContainText('Could not add this URL.'); await expect(dialog(page)).not.toContainText(canary); await expect(title(page)).toHaveValue('Keep exact title'); await noClose(page);
  });
}
test('M12 vetted permission guidance remains useful without raw token', async ({ page }) => {
  await reject(page, 'url', 'Permission denied: sk-synthetic-NOT-A-REAL-KEY-7Q9'); await url(page).fill('https://example.test'); await submit(page);
  await expect(dialog(page)).toContainText('Permission denied. You may not have access'); await expect(dialog(page)).not.toContainText('sk-synthetic'); await noClose(page);
});
test('M13 text failure preserves exact multiline draft/title and safe guidance', async ({ page }) => {
  await reject(page, 'text', 'Decoder rejected record: sk-synthetic-NOT-A-REAL-KEY-7Q9'); await page.getByRole('button', { name: 'Copied text', exact: true }).click();
  await page.getByPlaceholder('Source title', { exact: true }).fill('Exact title Ω'); const area = page.getByPlaceholder('Paste notes, transcripts, research, or source text...');
  await area.fill('  Exact synthetic text Ω\nsecond line  '); await area.press('Control+Enter');
  await expect(dialog(page)).toContainText('Could not add this text. Your text has been kept'); await expect(dialog(page)).not.toContainText('sk-synthetic');
  await expect(area).toHaveValue('  Exact synthetic text Ω\nsecond line  '); await expect(page.getByPlaceholder('Source title', { exact: true })).toHaveValue('Exact title Ω');
  expect(await count(page, 'text')).toBe(1); await noClose(page);
});
test('M14 unknown local failure uses safe source guidance', async ({ page }) => {
  await reject(page, 'importFiles', 'Decoder rejected record: /Users/Synthetic/Confidential/source-Ω.xlsx'); await local(page);
  await expect(dialog(page)).toContainText('Could not add this source.'); await expect(dialog(page)).not.toContainText('/Users/Synthetic'); await noClose(page); expect(await count(page, 'importFiles')).toBe(1);
});
test('M15 cancelled picker does not relabel existing URL error', async ({ page }) => {
  await reject(page, 'url', 'Decoder rejected record'); await url(page).fill('https://example.test'); await submit(page); await expect(dialog(page)).toContainText('Could not add this URL.');
  await plan(page, 'picker', { kind: 'resolve', value: [] }); await local(page);
  await expect(dialog(page)).toContainText('Could not add this URL.'); await expect(dialog(page)).not.toContainText('Could not add this source.'); await noClose(page);
});
test('M16 older picker error cannot overwrite newer failure', async ({ page }) => {
  await plan(page, 'picker', { kind: 'defer', id: 'older' }); await plan(page, 'picker', { kind: 'defer', id: 'newer' }); await local(page); await local(page); await pending(page, 'newer');
  await settle(page, 'newer', 'reject', 'No space left on device'); await expect(dialog(page)).toContainText('Not enough disk space.');
  await settle(page, 'older', 'reject', 'Permission denied'); await expect(dialog(page)).toContainText('Not enough disk space.'); await expect(dialog(page)).not.toContainText('Permission denied.'); expect(await count(page, 'importFiles')).toBe(0);
});
test('M17 stale picker cannot import after newer URL admission', async ({ page }) => {
  await plan(page, 'picker', { kind: 'defer', id: 'older' }); await local(page); await pending(page, 'older'); await url(page).fill('https://example.test'); await submit(page);
  await expect.poll(() => count(page, 'close')).toBe(1); await settle(page, 'older', 'resolve', [{ path: '/synthetic/stale.xlsx', isDirectory: false }]);
  expect(await count(page, 'importFiles')).toBe(0); expect(await count(page, 'close')).toBe(1);
});
test('M18 prior-project picker cannot import into replacement dialog', async ({ page }) => {
  await plan(page, 'picker', { kind: 'defer', id: 'old' }); await local(page); await pending(page, 'old'); await render(page, { projectId: 'replacement-project' });
  await settle(page, 'old', 'resolve', [{ path: '/synthetic/old-project.xlsx', isDirectory: false }]); expect(await count(page, 'importFiles')).toBe(0); await noClose(page);
});
test('M19 picker after close cannot start import', async ({ page }) => {
  await plan(page, 'picker', { kind: 'defer', id: 'old' }); await local(page); await pending(page, 'old'); await render(page, { open: false }); await expect(dialog(page)).toHaveCount(0);
  await settle(page, 'old', 'resolve', [{ path: '/synthetic/closed.xlsx', isDirectory: false }]); expect(await count(page, 'importFiles')).toBe(0); await noClose(page);
});
test('M20 older aborted import cannot clear newer busy state', async ({ page }) => {
  await plan(page, 'importFiles', { kind: 'defer', id: 'older' }); await plan(page, 'importFiles', { kind: 'defer', id: 'newer' }); await local(page); await pending(page, 'older');
  const classifications = await count(page, 'pathKinds'); await drop(page);
  expect(await count(page, 'pathKinds')).toBe(classifications); expect(await count(page, 'importFiles')).toBe(1); expect(await busy(page)).toBe('true');
  await render(page, { open: false }); await render(page, { open: true }); await local(page); await pending(page, 'newer');
  expect(await count(page, 'importFiles')).toBe(2); await settle(page, 'older', 'reject', 'Synthetic late failure'); expect(await busy(page)).toBe('true'); await expect(dialog(page)).not.toContainText('Import cancelled.');
  await settle(page, 'newer', 'reject', 'No space left on device'); await expect(dialog(page)).toHaveAttribute('aria-busy', 'false'); await expect(dialog(page)).toContainText('Not enough disk space.');
});
test('M21 current local success closes once', async ({ page }) => {
  await local(page); await expect.poll(() => count(page, 'close')).toBe(1); expect(await count(page, 'importFiles')).toBe(1); expect((await snapshot(page)).calls.close).toEqual([[false]]);
});
test('M22 older URL acceptance cannot close newer local import', async ({ page }) => {
  await plan(page, 'url', { kind: 'defer', id: 'url' }); await plan(page, 'importFiles', { kind: 'defer', id: 'local' }); await url(page).fill('https://example.test'); await submit(page); await pending(page, 'url');
  const classifications = await count(page, 'pathKinds'); await drop(page);
  expect(await count(page, 'pathKinds')).toBe(classifications); expect(await count(page, 'importFiles')).toBe(0); expect(await busy(page)).toBe('true');
  await render(page, { open: false }); await render(page, { open: true }); await local(page); await pending(page, 'local');
  expect(await count(page, 'importFiles')).toBe(1); await settle(page, 'url', 'resolve', 'old-accepted-job'); await noClose(page); expect(await busy(page)).toBe('true');
  await settle(page, 'local', 'reject', 'No space left on device'); await expect(dialog(page)).toContainText('Not enough disk space.');
});
test('M23 URL success clears busy before close and supports reopening', async ({ page }) => {
  await url(page).fill('https://example.test'); await submit(page); await expect.poll(() => count(page, 'close')).toBe(1); expect(await busy(page)).toBe('false');
  await render(page, { open: false }); await render(page, { open: true }); await expect(dialog(page)).toHaveAttribute('aria-busy', 'false'); await url(page).fill('https://example.test/second'); await submit(page);
  await expect.poll(() => count(page, 'close')).toBe(2); expect(await count(page, 'url')).toBe(2);
});
test('M24 project replacement aborts/detaches import and retains edited values', async ({ page }) => {
  await plan(page, 'importFiles', { kind: 'defer', id: 'old' }); await url(page).fill('https://example.test/retained'); await title(page).fill('Retained title'); await local(page); await pending(page, 'old');
  await render(page, { projectId: 'replacement-project' }); expect((await snapshot(page)).controls[0].aborted).toBe(true); await expect(dialog(page)).toHaveAttribute('aria-busy', 'false');
  await page.evaluate(() => window.sourceDialogHarness.progress(0, 'STALE_PROGRESS_CANARY')); await expect(dialog(page)).not.toContainText('STALE_PROGRESS_CANARY'); await settle(page, 'old', 'resolve'); await noClose(page);
  await expect(url(page)).toHaveValue('https://example.test/retained'); await expect(title(page)).toHaveValue('Retained title');
});
test('M25 close/reopen ignores old import error', async ({ page }) => {
  await plan(page, 'importFiles', { kind: 'defer', id: 'old' }); await local(page); await pending(page, 'old'); await render(page, { open: false }); await render(page, { open: true });
  expect((await snapshot(page)).controls[0].aborted).toBe(true); await settle(page, 'old', 'reject', 'Permission denied'); await expect(dialog(page)).not.toContainText('Permission denied.'); await expect(dialog(page)).toHaveAttribute('aria-busy', 'false'); await noClose(page);
});
test('M26 cancel does not promise rollback when callback ignores abort', async ({ page }) => {
  await plan(page, 'importFiles', { kind: 'defer', id: 'done', addOnResolve: true }); await url(page).fill('https://example.test/retained'); await local(page); await pending(page, 'done');
  await page.getByRole('button', { name: 'Cancel import', exact: true }).click(); expect((await snapshot(page)).controls[0].aborted).toBe(true); await settle(page, 'done', 'resolve');
  expect((await snapshot(page)).added).toBe(1); await noClose(page); await expect(dialog(page)).toContainText('Some sources may already have been added'); await expect(dialog(page)).not.toContainText('source file was not changed');
  await expect(url(page)).toHaveValue('https://example.test/retained'); await expect(dialog(page)).toHaveAttribute('aria-busy', 'false');
});
test('M27 unmount aborts and late completion cannot close a dialog', async ({ page }) => {
  await plan(page, 'importFiles', { kind: 'defer', id: 'old' }); await local(page); await pending(page, 'old'); await page.evaluate(() => window.sourceDialogHarness.unmount());
  expect((await snapshot(page)).controls[0].aborted).toBe(true); await settle(page, 'old', 'resolve'); await noClose(page); await expect(dialog(page)).toHaveCount(0);
});
test('M28 trusted missing project retains actionable guidance and values', async ({ page }) => {
  await render(page, { projectId: null }); await url(page).fill('https://example.test'); await title(page).fill('Retained'); await submit(page);
  await expect(dialog(page)).toContainText('Select or create a Workroom project before adding Workroom sources.'); expect(await count(page, 'url')).toBe(0); await noClose(page);
  await expect(url(page)).toHaveValue('https://example.test'); await expect(title(page)).toHaveValue('Retained');
});
test('M29 backend text cannot impersonate trusted missing-project error', async ({ page }) => {
  await reject(page, 'url', 'Select or create a Workroom project before adding Workroom sources.'); await url(page).fill('https://example.test'); await submit(page);
  await expect(dialog(page)).toContainText('Could not add this URL.'); await expect(dialog(page)).not.toContainText('Select or create a Workroom project'); await noClose(page);
});
test('M30 trusted missing-project guidance survives research-file routing', async ({ page }) => {
  await render(page, { projectId: null, initialMode: 'file', withImportFiles: false }); await local(page);
  await expect(dialog(page)).toContainText('Select or create a Workroom project before adding Workroom sources.'); expect(await count(page, 'local')).toBe(0); await noClose(page);
});

// Positive control for the same drop boundary that M20/M22 refuse while busy.
test('M31 idle drop classifies and imports exactly once', async ({ page }) => {
  await drop(page);
  await expect.poll(() => count(page, 'close')).toBe(1);
  expect((await snapshot(page)).calls.pathKinds).toEqual([[['/synthetic/newer.xlsx']]]);
  expect((await snapshot(page)).calls.importFiles).toEqual([[['/synthetic/newer.xlsx']]]);
});
