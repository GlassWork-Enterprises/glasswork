import { expect, test, type Page } from '@playwright/test';
import { installLatencyProbe, probeMeasure, probeReport } from './support/probe';
import { gotoWorkbench, PDF_SESSION, SHEET_SESSION, SLIDES_SESSION, type LatencySession } from './support/workbench';

// The instruments themselves: each surface records how long it took to show
// a document and to show an edit (`src/lib/latency.ts`), with the stages a
// reader of that number needs. Nothing else fails when a mark is removed.
// The DOCX reader's two are what `docx.spec.ts` waits on.

const TIMEOUT_MS = 30_000;

async function open(page: Page, session: LatencySession, shown: string): Promise<void> {
  await installLatencyProbe(page);
  const tile = await gotoWorkbench(page, session);
  // Workbench lands on its home list, or straight on the session.
  await expect(tile.or(page.locator(shown).first())).toBeVisible();
  if (await tile.isVisible()) await tile.click();
  await expect(page.locator(shown).first()).toBeVisible();
}

/** The stages of the one `name` measure recorded so far. */
async function recorded(page: Page, name: string): Promise<Record<string, number>> {
  await probeMeasure(page, name, TIMEOUT_MS);
  const [measure] = (await probeReport(page)).measures.filter((entry) => entry.name === name);
  expect(measure.duration).toBeGreaterThan(0);
  return measure.stages;
}

test('marks @gate: the grid records its open and a cell commit', async ({ page }) => {
  await open(page, SHEET_SESSION, '[data-spreadsheet-cell="A1"]');
  await recorded(page, 'glasswork:sheet:open');
  await page.locator('[data-spreadsheet-cell="C3"]').first().click();
  await page.keyboard.type('42');
  await page.keyboard.press('Enter');
  expect(await recorded(page, 'glasswork:sheet:edit')).toHaveProperty('applyMs');
});

test('marks @gate: the PDF reader records its open and a note', async ({ page }) => {
  await open(page, PDF_SESSION, '[data-testid="document-page"]');
  expect(await recorded(page, 'glasswork:pdf:open')).toHaveProperty('openMs');
  const reader = page.getByTestId('glass-pdf-reader');
  await reader.getByTestId('glass-pdf-edit-toggle').click();
  await reader.getByTestId('document-page').first().click({ position: { x: 80, y: 80 } });
  const composer = reader.getByTestId('glass-pdf-note-composer');
  await composer.getByLabel('Note contents').fill('Check the total');
  await composer.getByRole('button', { name: 'Add note' }).click();
  // The edit's wait runs through the reopen of the version it wrote.
  const stages = await recorded(page, 'glasswork:pdf:edit');
  expect(stages).toHaveProperty('applyMs');
  expect(stages).toHaveProperty('openMs');
});

test('marks @gate: the slides reader records its open and an applied batch', async ({ page }) => {
  await open(page, SLIDES_SESSION, '[data-testid="glass-slides-shape"]');
  expect(await recorded(page, 'glasswork:slides:open')).toHaveProperty('openMs');
  const reader = page.getByTestId('glass-slides-reader');
  await reader.getByRole('button', { name: 'Select Title object' }).click();
  await reader.getByLabel('Selected shape text').fill('Revised source title');
  await reader.getByRole('button', { name: 'Edit text', exact: true }).click();
  await reader.getByRole('button', { name: 'Apply batch' }).click();
  expect(await recorded(page, 'glasswork:slides:edit')).toHaveProperty('applyMs');
});
