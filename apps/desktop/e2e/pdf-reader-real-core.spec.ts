import { existsSync } from 'node:fs';
import { basename } from 'node:path';
import { expect, test, type Locator, type Page } from '@playwright/test';
import { bypassOnboarding, getTauriCalls, installTauriMock } from './support/tauri-mock';
import { glassPdfCli, pdfCoreHandlers, startPdfCoreBridge, type PdfCoreBridge } from './support/pdf-core-bridge';

/**
 * Edit in the PDF reader — against the REAL GlassPDF core.
 *
 * Every other reader spec answers IPC from constants. Here `glass_pdf_*` is
 * bridged to the `glasspdf` CLI over a scratch copy of a corpus file
 * (choice-form.pdf, or linked-annotated.pdf for its /Rotate 90 page), so
 * what these tests assert last is the file on disk, read back by the core.
 * The CLI is never built here: set GLASSPDF_CLI to a prebuilt binary (and
 * GLASSPDF_PDFIUM_LIB_DIR to the PDFium library), or the spec skips and
 * says why; GLASSPDF_REQUIRE_CLI=1 makes that a failure.
 */
const resolved = glassPdfCli();
if ('skip' in resolved) {
  if (process.env.GLASSPDF_REQUIRE_CLI) throw new Error(`GLASSPDF_REQUIRE_CLI is set but ${resolved.skip}`);
  console.warn(`pdf-reader-real-core skipped: ${resolved.skip}`);
}
test.skip('skip' in resolved, 'skip' in resolved ? resolved.skip : '');

let bridge: PdfCoreBridge;

async function startBridge(fixture: string) {
  if (!('cli' in resolved)) throw new Error('unreachable: the spec skips without a CLI');
  bridge = await startPdfCoreBridge(resolved.cli, fixture);
}
test.afterEach(async () => {
  await bridge?.close();
});

type BridgeWindow = typeof window & { __PDF_CORE_BRIDGE__: string; __PDF_SOURCE__: string };

/** Opens the bridged source from Workbench Home; waits for its pages
 *  unless `waitForPages` is false (a password-protected file prompts first). */
async function openReader(page: Page, { waitForPages = true } = {}): Promise<Locator> {
  await bypassOnboarding(page);
  await page.addInitScript(
    ({ url, source }) => {
      (window as BridgeWindow).__PDF_CORE_BRIDGE__ = url;
      (window as BridgeWindow).__PDF_SOURCE__ = source;
    },
    { url: bridge.url, source: bridge.sourcePath },
  );
  await installTauriMock(page, {
    defaults: {
      ...pdfCoreHandlers,
      list_projects: () => [
        {
          id: 'pdf-project', name: 'PDF project', workingDirectory: '/tmp/pdf-project', additionalDirectories: [],
          pinned: false, sortOrder: 0, collapsed: false, permissionLevel: 'standard', projectType: 'workroom',
          createdAt: '2026-01-01T00:00:00Z', lastActivityAt: '2026-01-01T00:00:00Z',
        },
      ],
      workbench_list_sessions: () => {
        const sourcePath = (window as BridgeWindow).__PDF_SOURCE__;
        const title = sourcePath.split('/').pop();
        return [
          {
            id: 'pdf-session', projectId: 'pdf-project', kind: 'word', title, sourcePath,
            importModel: { format: 'pdf', summary: 'Imported PDF', textPreview: '', spreadsheet: null, document: null, slides: null },
            createdAt: '2026-01-01T00:00:00Z', updatedAt: '2026-01-02T00:00:00Z', currentVersionId: 'pdf-session:v1',
            versions: [
              { id: 'pdf-session:v1', label: 'v1', path: sourcePath, title, createdAt: '2026-01-01T00:00:00Z', author: 'user', summary: 'Imported source' },
            ],
            patches: [], comments: [], links: [], provenance: [], commands: [],
          },
        ];
      },
    },
  });
  await page.goto('/');
  await page.locator('aside').first().getByRole('button', { name: /PDF project/i }).click();
  await page.getByRole('button', { name: /^Workbench$/i }).click();
  await page.getByTestId('workbench-home-session').filter({ hasText: basename(bridge.sourcePath) }).click();
  const reader = page.getByTestId('glass-pdf-reader');
  if (waitForPages) await expect(reader.getByTestId('document-page').first()).toBeVisible();
  return reader;
}

async function openedPaths(page: Page): Promise<string[]> {
  return (await getTauriCalls(page))
    .filter((call) => call.cmd === 'glass_pdf_open')
    .map((call) => (call.args.request as { path: string }).path);
}

function toast(page: Page, title: string, description: string): Locator {
  return page.locator('[data-sonner-toast]').filter({ hasText: title }).filter({ hasText: description });
}

const workingVersion = () => bridge.sourcePath.replace(/\.pdf$/, '_v02.pdf');
/** The reader's badge for encrypted-user.pdf, whose /P -4 grants its user
 *  password every permission (fixtures README). */
const ENCRYPTED_USER_BADGE = 'Encrypted. Allowed: print, copy text, add comments, fill forms, change contents, assemble pages.';
const choiceForm = 'generated/choice-form.pdf';

/** The values the core reads back from `path`, by field name; a radio
 *  group's widgets in group order. */
function values(path: string): Record<string, string> {
  const byName: Record<string, string[]> = {};
  for (const field of bridge.inspect(path).form_fields) {
    (byName[field.name] ??= []).push(field.value ?? '');
  }
  return Object.fromEntries(Object.entries(byName).map(([name, read]) => [name, read.join(',')]));
}

test('a box option and a radio-group widget picked in the reader fill the real file, read back by the core', async ({ page }) => {
  await startBridge(choiceForm);
  const sourceHash = bridge.sha(bridge.sourcePath);
  expect(values(bridge.sourcePath)).toEqual({ Color: 'Red', Size: 'Medium', Plan: 'false,false,false' });
  const reader = await openReader(page);
  await reader.getByTestId('glass-pdf-edit-toggle').click();
  await reader.getByTestId('glass-pdf-fill-form').click();

  const panel = reader.getByTestId('glass-pdf-form-panel');
  const input = (name: string) =>
    panel.locator(`[data-testid="glass-pdf-form-field"][data-field-name="${name}"]`).getByTestId('glass-pdf-form-field-input');
  const plan = (option: number) => panel.getByRole('radio', { name: `Plan, option ${option} of 3` });
  const apply = panel.getByTestId('glass-pdf-apply-form');

  // The panel shows what the core read from the file.
  await expect(input('Color').locator('option:checked')).toHaveText('Red');
  await expect(input('Size').locator('option:checked')).toHaveText('Medium');
  for (const option of [1, 2, 3]) await expect(plan(option)).not.toBeChecked();

  await input('Color').selectOption({ label: 'Blue' });
  await input('Size').selectOption({ label: 'Large' });
  await plan(2).check();
  await apply.click();
  await expect(toast(page, 'Saved choice-form_v02.pdf', 'A new version of the document was written.')).toBeVisible();
  expect(values(workingVersion())).toEqual({ Color: 'Blue', Size: 'Large', Plan: 'false,true,false' });
  expect(bridge.sha(bridge.sourcePath)).toBe(sourceHash);

  // The reader reopened the saved version; its panel reads the new values,
  // and a second pick saves into the same working version.
  await expect.poll(() => openedPaths(page)).toContain(workingVersion());
  await reader.getByTestId('glass-pdf-fill-form').click();
  await expect(input('Color').locator('option:checked')).toHaveText('Blue');
  await expect(plan(2)).toBeChecked();
  await plan(3).check();
  await apply.click();
  await expect(toast(page, 'Saved choice-form_v02.pdf', 'Saved into this editing session’s version.')).toBeVisible();
  expect(values(workingVersion())).toEqual({ Color: 'Blue', Size: 'Large', Plan: 'false,false,true' });
  expect(existsSync(bridge.sourcePath.replace(/\.pdf$/, '_v03.pdf'))).toBe(false);
});

test('a sticky note placed in the reader is read back from the saved bytes by the core', async ({ page }) => {
  await startBridge(choiceForm);
  const reader = await openReader(page);
  await reader.getByTestId('glass-pdf-edit-toggle').click();
  // choice-form.pdf's page is 300 x 400 pt; its lower-left quarter is blank.
  const pageBox = reader.getByTestId('document-page').first();
  const box = await pageBox.boundingBox();
  if (!box) throw new Error('page 1 has no box');
  const fraction = { x: 0.15, y: 0.85 };
  await pageBox.click({ position: { x: box.width * fraction.x, y: box.height * fraction.y } });
  const composer = reader.getByTestId('glass-pdf-note-composer');
  await composer.getByLabel('Note contents').fill('Check the plan');
  await composer.getByRole('button', { name: 'Add note' }).click();
  await expect(toast(page, 'Saved choice-form_v02.pdf', 'A new version of the document was written.')).toBeVisible();

  const notes = bridge.annotations(workingVersion(), 1).filter((annotation) => annotation.kind === 'sticky_note');
  expect(notes.map((note) => note.contents)).toEqual(['Check the plan']);
  // Its icon's bottom-left corner is where the click was, within a pixel.
  const pixelPoints = 300 / box.width;
  expect(Math.abs(notes[0].rect[0] - 300 * fraction.x)).toBeLessThanOrEqual(pixelPoints);
  expect(Math.abs(notes[0].rect[1] - 400 * (1 - fraction.y))).toBeLessThanOrEqual(pixelPoints);
});

// linked-annotated.pdf's page 2 carries /Rotate 90: the core renders it 400
// x 300 pt, but its text, link and annotation rects, and the points an edit
// takes, stay in the page's 300 x 400 user space.
test('on a /Rotate 90 page the text layer sits on the render and a note lands where clicked', async ({ page }) => {
  await startBridge('generated/linked-annotated.pdf');
  const reader = await openReader(page);
  const pageBox = reader.locator('[data-testid="document-page"][data-page-number="2"]');
  await pageBox.scrollIntoViewIfNeeded();
  const span = pageBox.locator('.document-text-span');
  await expect(span).toHaveText('Second page needle');
  const [x0, y0, x1, y1] = (await span.getAttribute('data-bbox'))!.split(',').map(Number);
  expect(y1).toBeGreaterThan(300); // beyond the displayed height: user space, not display
  const box = (await pageBox.boundingBox())!;
  const spanBox = (await span.boundingBox())!;
  // Displayed left is user-space y, displayed top is user-space x.
  expect(Math.abs((spanBox.x - box.x) / box.width - y0 / 400)).toBeLessThan(0.01);
  expect(Math.abs((spanBox.y - box.y) / box.height - x0 / 300)).toBeLessThan(0.01);
  expect(Math.abs(spanBox.width / box.width - (y1 - y0) / 400)).toBeLessThan(0.01);
  expect(Math.abs(spanBox.height / box.height - (x1 - x0) / 300)).toBeLessThan(0.01);
  // Its invisible text runs down the box at the glyph height (the box's
  // width here), not the run's length, so it stays on this run.
  const text = await span.evaluate((element) => ({
    writingMode: getComputedStyle(element).writingMode,
    fontSize: Number.parseFloat(getComputedStyle(element).fontSize),
  }));
  expect(text.writingMode).toBe('vertical-rl');
  expect(Math.abs(text.fontSize - spanBox.width)).toBeLessThan(1);

  await reader.getByTestId('glass-pdf-edit-toggle').click();
  const fraction = { x: 0.3, y: 0.7 };
  await pageBox.click({ position: { x: box.width * fraction.x, y: box.height * fraction.y } });
  const composer = reader.getByTestId('glass-pdf-note-composer');
  await composer.getByLabel('Note contents').fill('Rotated page note');
  await composer.getByRole('button', { name: 'Add note' }).click();
  await expect(toast(page, 'Saved linked-annotated_v02.pdf', 'A new version of the document was written.')).toBeVisible();
  const notes = bridge.annotations(workingVersion(), 2).filter((annotation) => annotation.kind === 'sticky_note');
  expect(notes.map((note) => note.contents)).toEqual(['Rotated page note']);
  // The click's displayed point (120, 210) is user-space (210, 120).
  const pixelPoints = 400 / box.width;
  expect(Math.abs(notes[0].rect[0] - 300 * fraction.y)).toBeLessThanOrEqual(pixelPoints);
  expect(Math.abs(notes[0].rect[1] - 400 * fraction.x)).toBeLessThanOrEqual(pixelPoints);
});

// The password path against the real core (pdf-26's reader, pdf-31's
// evidence): the committed user-password probe, whose test password the
// fixtures README documents. The bridge hands the typed password to the CLI
// as the host would hand it to the core.
test('a user-password PDF opens in the reader after the prompt, rendered and read by the real core', async ({ page }) => {
  await startBridge('generated/encrypted-user.pdf');
  const sourceHash = bridge.sha(bridge.sourcePath);
  const reader = await openReader(page, { waitForPages: false });
  const prompt = page.getByTestId('glass-pdf-password-prompt');
  await expect(prompt).toContainText('This PDF is protected by a password.');
  await expect(reader.getByTestId('document-page')).toHaveCount(0);

  await prompt.getByTestId('glass-pdf-password-input').fill('not-the-password-4417');
  await prompt.getByTestId('glass-pdf-password-submit').click();
  await expect(page.getByTestId('glass-pdf-password-error')).toHaveText('Incorrect password.');

  await page.getByTestId('glass-pdf-password-input').fill('glasspdf');
  await page.getByTestId('glass-pdf-password-submit').click();
  const firstPage = reader.getByTestId('document-page').first();
  // The text layer is the core's page_content of the decrypted page.
  // PDFium's platform font fallback can group this line into one or two
  // spans. The reader must expose all the text, not one OS's segmentation.
  await expect.poll(async () => (await firstPage.locator('.document-text-span').allTextContents()).join(' '))
    .toBe('GlassPDF encrypted user probe');
  await expect(page.getByTestId('glass-pdf-password-prompt')).toHaveCount(0);
  await expect(reader.getByTestId('glass-pdf-encrypted-badge')).toHaveText('Encrypted');
  expect(await reader.getByTestId('glass-pdf-encrypted-badge').getAttribute('title')).toBe(ENCRYPTED_USER_BADGE);
  expect(bridge.sha(bridge.sourcePath)).toBe(sourceHash);
});
