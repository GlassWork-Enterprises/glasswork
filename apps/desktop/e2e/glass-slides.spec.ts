import { expect, test, type Locator } from '@playwright/test';
import { openDeck } from './support/glass-slides';
import { bypassOnboarding, getTauriCalls, installTauriMock, mockTauriCommand } from './support/tauri-mock';

test('GlassSlides renders source slides, searches and records a verified versioned edit', async ({ page }) => {
  await openDeck(page);
  const reader = page.getByTestId('glass-slides-reader');
  await expect(reader.getByTestId('workbench-slide-thumbnail')).toHaveCount(3);
  await expect(reader.getByText('FY27 revenue bridge')).toHaveCount(0);
  await expect(page.getByRole('button', { name: 'Export PPTX', exact: true })).toHaveCount(0);
  await reader.getByLabel('Search presentation').fill('drivers');
  await reader.getByRole('button', { name: 'Slide 2 · Model drivers' }).click();
  await expect(reader.getByLabel('Selected shape text')).toHaveValue('Model drivers');
  await reader.getByLabel('Search presentation').fill('');
  await reader.getByTestId('workbench-slide-thumbnail').first().click();
  await reader.getByRole('button', { name: 'Select Title object' }).click();
  await reader.getByLabel('Selected shape text').fill('Revised source title');
  await reader.getByRole('button', { name: 'Edit text', exact: true }).click();
  expect((await getTauriCalls(page)).filter((call) => call.cmd === 'glass_slides_apply')).toHaveLength(0);
  await reader.getByRole('button', { name: 'Apply batch' }).click();
  await expect(reader.getByTestId('glass-slides-verification')).toBeVisible();
  const calls = await getTauriCalls(page);
  const apply = calls.find((call) => call.cmd === 'glass_slides_apply');
  expect(apply?.args).toEqual({ request: { path: '/tmp/slides-project/board.pptx', transaction: { base_revision: { byte_size: 2048, content_hash: 'slides-v1' }, edits: [{ op: 'set_text', anchor: { part: 'ppt/slides/slide1.xml', shape_id: '2' }, text: 'Revised source title' }] }, save: 'working_version' } });
  const ledger = calls.filter((call) => call.cmd === 'workbench_upsert_session').at(-1);
  expect(JSON.stringify(ledger?.args)).toContain('workbench.slides_applied');
  expect(JSON.stringify(ledger?.args)).toContain('board_v02.pptx');
  expect(JSON.stringify(ledger?.args)).toContain('untouched_parts_byte_identical');
  expect(calls.filter((call) => call.cmd === 'artifact_mode_export')).toHaveLength(0);
});

test('moving a presentation keeps unfinished edits in place until the batch is resolved', async ({ page }) => {
  await openDeck(page);
  await mockTauriCommand(page, 'workbench_open_window', () => null);
  const reader = page.getByTestId('glass-slides-reader');
  const move = page.getByRole('button', { name: 'Move board.pptx to new window' });
  const moves = async () => (await getTauriCalls(page)).filter((call) => call.cmd === 'workbench_open_window');
  await reader.getByRole('button', { name: 'Select Title object' }).click();
  await reader.getByLabel('Selected shape text').fill('Revised source title');
  await move.click();
  await expect(page.locator('[data-sonner-toast][data-type="error"]').first()).toContainText('pending presentation edits');
  await expect(reader.getByLabel('Selected shape text')).toHaveValue('Revised source title');
  await reader.getByRole('button', { name: 'Edit text', exact: true }).click();
  await move.click();
  const discard = reader.getByRole('button', { name: 'Discard all', exact: true });
  await expect(discard).toBeVisible();
  expect(await moves()).toHaveLength(0);
  await discard.click();
  await move.click();
  await expect(reader).toHaveCount(0);
  expect(await moves()).toHaveLength(1);
  await page.getByTestId('workbench-home-session').filter({ hasText: 'board.pptx' }).click();
  await expect.poll(moves).toHaveLength(2);
  await expect(reader).toHaveCount(0);
});

test('GlassSlides fills each render with faces it receives once and shows it through a Blob URL', async ({ page }) => {
  await openDeck(page);
  const reader = page.getByTestId('glass-slides-reader');
  const stage = reader.getByTestId('glass-slides-stage').locator('img');
  await expect(stage).toHaveAttribute('src', /^blob:/);
  await expect.poll(() => stage.evaluate((image: HTMLImageElement) => image.complete ? image.naturalWidth : 0)).toBeGreaterThan(0);
  await reader.getByTestId('workbench-slide-thumbnail').nth(1).click();
  await expect(stage).toHaveAttribute('src', /^blob:/);
  const renders = (await getTauriCalls(page)).filter((call) => call.cmd === 'glass_slides_render')
    .map((call) => (call.args as { request: { slide_index: number; cached_faces: string[] } }).request);
  // The first render asks with nothing cached; once the host has sent the
  // face, later renders name it and receive none.
  expect(renders[0]).toMatchObject({ slide_index: 0, cached_faces: [] });
  expect(renders.find((render) => render.slide_index === 1)).toMatchObject({ cached_faces: ['Carlito-Regular'] });
});

test('GlassSlides waits for image decoding, keeps a preview that lands late for its own slide, and revokes one that fails', async ({ page }) => {
  await page.addInitScript(() => {
    const state = window as unknown as {
      holdSlideImages: boolean;
      pendingSlideImages: Array<{ url: string; resolve: () => void; reject: (reason: Error) => void }>;
      revokedSlideImages: string[];
    };
    // Keep the rail out of view until we choose a slide so its visible
    // thumbnails do not pre-decode the slide this test stalls.
    const Observer = window.IntersectionObserver;
    window.IntersectionObserver = class extends Observer {
      observe(element: Element) {
        if (element.tagName !== 'CANVAS') super.observe(element);
      }
    };
    state.holdSlideImages = false;
    state.pendingSlideImages = [];
    state.revokedSlideImages = [];
    const decode = HTMLImageElement.prototype.decode;
    HTMLImageElement.prototype.decode = function () {
      if (!state.holdSlideImages || !this.src.startsWith('blob:')) return decode.call(this);
      return new Promise<void>((resolve, reject) => {
        state.pendingSlideImages.push({ url: this.src, resolve, reject });
      });
    };
    const revoke = URL.revokeObjectURL;
    URL.revokeObjectURL = (url) => { state.revokedSlideImages.push(url); revoke(url); };
  });
  await openDeck(page);
  const reader = page.getByTestId('glass-slides-reader');
  const image = reader.getByTestId('glass-slides-stage').locator('img');
  const thumbnails = reader.getByTestId('workbench-slide-thumbnail');
  const pendingCount = () => page.evaluate(() => (window as unknown as { pendingSlideImages: unknown[] }).pendingSlideImages.length);
  const revoked = () => page.evaluate(() => (window as unknown as { revokedSlideImages: string[] }).revokedSlideImages);
  // Slide 1 is up and slide 2 prepared. From here every decode waits.
  await expect.poll(async () => (await getTauriCalls(page)).filter((call) => call.cmd === 'glass_slides_render').length).toBe(2);
  await page.evaluate(() => { (window as unknown as { holdSlideImages: boolean }).holdSlideImages = true; });
  await thumbnails.nth(2).click();
  await expect.poll(pendingCount).toBe(1);
  await expect(image).toHaveCount(0);
  await expect(reader.getByTestId('glass-slides-shape')).toHaveCount(0);
  // The user moves on to slide 2 before slide 3 has decoded.
  await thumbnails.nth(1).click();
  await expect(image).toHaveAttribute('alt', 'Slide 2: Model drivers');
  const secondUrl = await image.getAttribute('src');
  // Slide 3's preview lands late: slide 2 stays up, and the preview is
  // kept for slide 3, not thrown away.
  const thirdUrl = await page.evaluate(() => {
    const state = window as unknown as { pendingSlideImages: Array<{ url: string; resolve: () => void }> };
    state.pendingSlideImages[0].resolve();
    return state.pendingSlideImages[0].url;
  });
  expect(thirdUrl).not.toBe(secondUrl);
  await expect(image).toHaveAttribute('src', secondUrl!);
  await thumbnails.nth(2).click();
  await expect(image).toHaveAttribute('src', thirdUrl);
  await expect(image).toHaveAttribute('alt', 'Slide 3: Revenue bridge');
  expect(await pendingCount()).toBe(1);
  expect(await revoked()).toEqual([]);
  // A reload renders slide 3 again, and this time it fails to decode: the
  // reader says so, shows no image, and revokes the failed Blob URL.
  await reader.getByRole('tab', { name: 'File' }).click();
  await reader.getByRole('button', { name: 'Reload' }).click();
  await expect.poll(pendingCount).toBe(2);
  await expect(image).toHaveCount(0);
  const failedUrl = await page.evaluate(() => {
    const state = window as unknown as { pendingSlideImages: Array<{ url: string; reject: (reason: Error) => void }> };
    state.pendingSlideImages[1].reject(new Error('test image decoding failure'));
    return state.pendingSlideImages[1].url;
  });
  await expect(reader.getByRole('alert')).toContainText('The slide preview could not be displayed: test image decoding failure');
  await expect(image).toHaveCount(0);
  expect(await revoked()).toContain(failedUrl);
});

test('GlassSlides never shows one slide\'s image under another slide\'s number while clicking fast', async ({ page }) => {
  await page.addInitScript(() => {
    const state = window as unknown as { slideSvgByUrl: Record<string, string>; stageSeen: Array<{ alt: string; src: string }> };
    state.slideSvgByUrl = {};
    state.stageSeen = [];
    const create = URL.createObjectURL;
    URL.createObjectURL = (blob: Blob) => {
      const url = create(blob);
      void blob.text().then((text) => { state.slideSvgByUrl[url] = text; });
      return url;
    };
    // Every image the stage ever holds, with the label it holds it under.
    const record = () => {
      const image = document.querySelector<HTMLImageElement>('[data-testid="glass-slides-stage"] img');
      if (image) state.stageSeen.push({ alt: image.alt, src: image.src });
    };
    new MutationObserver(record).observe(document, { subtree: true, childList: true, attributes: true, attributeFilter: ['src', 'alt'] });
  });
  await openDeck(page);
  const reader = page.getByTestId('glass-slides-reader');
  // Slides render out of order: the first is the slowest and the last the
  // fastest, so an earlier click's image lands after a later one's.
  await mockTauriCommand(page, 'glass_slides_render', async ({ request }) => {
    const index = (request as { slide_index: number }).slide_index;
    await new Promise((resolve) => setTimeout(resolve, [240, 120, 20][index] + Math.random() * 40));
    const title = ['Actual quarterly results', 'Model drivers', 'Revenue bridge'][index];
    return { svg: `<svg xmlns="http://www.w3.org/2000/svg" width="720" height="405"><style></style><text x="36" y="60">${title}</text></svg>`, warnings: [], text_fit: [], faces: [], face_css: {} };
  });
  // A new revision of the same deck, so no image from before is kept.
  await reader.getByRole('tab', { name: 'File' }).click();
  await reader.getByRole('button', { name: 'Reload' }).click();
  const thumbnails = reader.getByTestId('workbench-slide-thumbnail');
  await expect(thumbnails).toHaveCount(3);
  const clicks = [1, 2, 0, 2, 1, 0, 1, 2, 0, 1, 0, 2, 1, 2, 0, 1];
  for (const [turn, slide] of clicks.entries()) {
    await thumbnails.nth(slide).click();
    // Some clicks land before the last slide is up, some after.
    await page.waitForTimeout(turn % 3 === 0 ? 150 : 15);
  }
  const image = reader.getByTestId('glass-slides-stage').locator('img');
  await expect(image).toHaveAttribute('alt', 'Slide 2: Model drivers');
  const seen = await page.evaluate(() => {
    const state = window as unknown as { slideSvgByUrl: Record<string, string>; stageSeen: Array<{ alt: string; src: string }> };
    return state.stageSeen.map(({ alt, src }) => ({ alt, svg: state.slideSvgByUrl[src] ?? `no SVG recorded for ${src}` }));
  });
  const titles = ['Actual quarterly results', 'Model drivers', 'Revenue bridge'];
  expect(new Set(seen.map(({ alt }) => alt)).size).toBe(3);
  for (const { alt, svg } of seen) {
    const number = Number(/^Slide (\d+):/.exec(alt)?.[1]);
    expect(svg, `the stage showed this under "${alt}"`).toContain(`>${titles[number - 1]}</text>`);
  }
});

test('GlassSlides keeps the last slides shown, prepares the next one, and revokes them all when the revision changes', async ({ page }) => {
  await page.addInitScript(() => {
    const state = window as unknown as { createdSlideUrls: string[]; revokedSlideUrls: string[] };
    state.createdSlideUrls = [];
    state.revokedSlideUrls = [];
    const create = URL.createObjectURL;
    URL.createObjectURL = (blob: Blob) => {
      const url = create(blob);
      if (blob.type === 'image/svg+xml') state.createdSlideUrls.push(url);
      return url;
    };
    const revoke = URL.revokeObjectURL;
    URL.revokeObjectURL = (url) => { state.revokedSlideUrls.push(url); revoke(url); };
  });
  await openDeck(page);
  const reader = page.getByTestId('glass-slides-reader');
  const image = reader.getByTestId('glass-slides-stage').locator('img');
  const rendered = async () => (await getTauriCalls(page)).filter((call) => call.cmd === 'glass_slides_render')
    .map((call) => (call.args as { request: { slide_index: number } }).request.slide_index);
  const urls = () => page.evaluate(() => {
    const state = window as unknown as { createdSlideUrls: string[]; revokedSlideUrls: string[] };
    return { created: state.createdSlideUrls, revoked: state.revokedSlideUrls };
  });
  // Slide 1 is up, and slide 2 was prepared without a click.
  await expect(image).toHaveAttribute('alt', 'Slide 1: Actual quarterly results');
  await expect.poll(rendered).toEqual([0, 1, 2]);
  const thumbnails = reader.getByTestId('workbench-slide-thumbnail');
  await thumbnails.nth(1).click();
  await expect(image).toHaveAttribute('alt', 'Slide 2: Model drivers');
  await expect.poll(rendered).toEqual([0, 1, 2]);
  // Every slide is kept now: moving between them asks the host nothing.
  for (const [slide, label] of [[2, 'Slide 3: Revenue bridge'], [0, 'Slide 1: Actual quarterly results'], [1, 'Slide 2: Model drivers'], [0, 'Slide 1: Actual quarterly results']] as const) {
    await thumbnails.nth(slide).click();
    await expect(image).toHaveAttribute('alt', label);
    await expect.poll(() => image.evaluate((shown: HTMLImageElement) => shown.complete ? shown.naturalWidth : 0)).toBeGreaterThan(0);
  }
  expect(await rendered()).toEqual([0, 1, 2]);
  const kept = await urls();
  expect(kept.created).toHaveLength(3);
  expect(kept.revoked).toEqual([]);
  // An applied edit moves the reader to a new version: every image of the
  // revision it left is revoked, and the new one is rendered afresh.
  await reader.getByRole('button', { name: 'Select Title object' }).click();
  await reader.getByLabel('Selected shape text').fill('Revised source title');
  await reader.getByRole('button', { name: 'Edit text', exact: true }).click();
  await reader.getByRole('button', { name: 'Apply batch' }).click();
  await expect(reader.getByTestId('glass-slides-verification')).toBeVisible();
  await expect.poll(async () => (await urls()).created.length).toBeGreaterThan(3);
  await expect(image).toHaveAttribute('src', /^blob:/);
  const after = await urls();
  expect(after.revoked).toEqual(expect.arrayContaining(kept.created));
  // Nothing is revoked twice, and all that is left is the new revision's
  // open slide and the one prepared after it.
  expect(new Set(after.revoked).size).toBe(after.revoked.length);
  const live = after.created.filter((url) => !after.revoked.includes(url));
  expect(live).toContain(await image.getAttribute('src'));
  expect(live.length).toBeLessThanOrEqual(3);
});

test('Blank presentation opens a one-slide deck in the GlassSlides reader', async ({ page }) => {
  await bypassOnboarding(page);
  await installTauriMock(page, { defaults: {
    list_projects: () => [{ id: 'cp1', name: 'Model project', workingDirectory: '/tmp/model-project', additionalDirectories: [], pinned: false, sortOrder: 0, collapsed: false, permissionLevel: 'standard', projectType: 'workroom', createdAt: '2026-01-01T00:00:00Z', lastActivityAt: '2026-01-01T00:00:00Z' }],
  } });
  await page.goto('/');
  await page.locator('aside').first().getByRole('button', { name: /Model project/i }).click();
  await page.getByRole('button', { name: /^Workbench$/i }).click();
  await page.locator('main').getByRole('button', { name: /Add Sources/i }).click();
  const dialog = page.getByRole('dialog');
  await dialog.getByRole('button', { name: 'Blank presentation' }).click();

  await expect(dialog).toHaveCount(0);
  const reader = page.getByTestId('glass-slides-reader');
  await expect(reader.getByTestId('workbench-slide-thumbnail')).toHaveCount(1);
  await reader.getByRole('button', { name: 'Select Title object' }).click();
  await expect(reader.getByLabel('Selected shape text')).toHaveValue('Untitled presentation');
  const calls = await getTauriCalls(page);
  expect(calls.find((call) => call.cmd === 'artifact_mode_create')?.args).toEqual({
    request: { kind: 'slides', projectId: 'cp1', title: 'Untitled presentation' },
  });
  expect(calls.find((call) => call.cmd === 'glass_slides_open')?.args).toEqual({
    request: { path: '/tmp/model-project/Untitled presentation.pptx' },
  });
  expect(JSON.stringify(calls.filter((call) => call.cmd === 'workbench_upsert_session').at(-1)?.args)).toContain('"kind":"slides"');
});

test('GlassSlides finds a table cell by search, edits it and applies the cell edit', async ({ page }) => {
  await openDeck(page);
  const reader = page.getByTestId('glass-slides-reader');
  await expect(reader.getByTestId('workbench-slide-thumbnail')).toHaveCount(3);
  const opens = async () => (await getTauriCalls(page)).filter((call) => call.cmd === 'glass_slides_open').length;
  const opened = await opens();
  await reader.getByLabel('Search presentation').fill('  gross MARGIN ');
  // Typing filters the open descriptor; nothing rereads the deck.
  expect(await opens()).toBe(opened);
  // The hit names its cell and is editable: no read-only mark.
  await reader.getByRole('button', { name: 'Slide 2 · Row 2, column 1 · Gross margin', exact: true }).click();
  await expect(reader.getByTestId('workbench-slide-thumbnail').nth(1)).toHaveAttribute('aria-selected', 'true');
  await expect(reader.getByText('Margin table', { exact: true })).toBeVisible();
  await expect(reader.getByTestId('glass-slides-selection-kind')).toHaveText('table · row 2, column 1');
  const text = reader.getByLabel('Selected shape text');
  await expect(text).toHaveValue('Gross margin');
  await expect(text).not.toHaveAttribute('readonly', '');
  await expect(reader.getByRole('button', { name: 'Select row 2, column 1 of Margin table' })).toHaveClass(/ring-2/);
  await text.fill('Gross margin (adj.)');
  await reader.getByLabel('Search presentation').fill('');
  await reader.getByRole('button', { name: 'Edit text', exact: true }).click();
  const staged = reader.getByTestId('glass-slides-staged-edit');
  await expect(staged).toContainText('set table cell text');
  await expect(staged).toContainText('Row 2, column 1');
  await reader.getByRole('button', { name: 'Apply batch' }).click();
  await expect(reader.getByTestId('glass-slides-verification')).toBeVisible();
  const apply = (await getTauriCalls(page)).find((call) => call.cmd === 'glass_slides_apply');
  expect((apply?.args as { request: { transaction: { edits: unknown[] } } }).request.transaction.edits).toEqual([
    { op: 'set_table_cell_text', anchor: { part: 'ppt/slides/slide2.xml', shape_id: '4' }, row: 1, column: 0, text: 'Gross margin (adj.)' },
  ]);
  // The reopened version reads the new cell text, and the cell stays picked.
  await expect(text).toHaveValue('Gross margin (adj.)');
  await reader.getByLabel('Search presentation').fill('adj.');
  await expect(reader.getByRole('button', { name: 'Slide 2 · Row 2, column 1 · Gross margin (adj.)', exact: true })).toBeVisible();
  // A linked cell's hit carries the read-only mark.
  await reader.getByLabel('Search presentation').fill('10-k');
  await expect(reader.getByRole('button', { name: 'Slide 2 · Row 4, column 1 · Source: 10-K · read-only', exact: true })).toBeVisible();
});

test('GlassSlides picks a table cell on the slide and keeps the frame itself read-only', async ({ page }) => {
  await openDeck(page);
  await page.getByRole('button', { name: 'Minimize conversation' }).click();
  const reader = page.getByTestId('glass-slides-reader');
  await reader.getByTestId('workbench-slide-thumbnail').nth(1).click();
  await reader.getByRole('button', { name: 'Select Margin table' }).click();
  // The frame alone shows its cells' text read-only and asks for a cell.
  const text = reader.getByLabel('Selected shape text');
  await expect(text).toHaveValue('Metric\nGross margin\n41%\nSource: 10-K');
  await expect(text).toHaveAttribute('readonly', '');
  await expect(reader.getByRole('button', { name: 'Edit text', exact: true })).toBeDisabled();
  await expect(reader.getByRole('button', { name: 'Edit text', exact: true })).toHaveAttribute('title', 'Pick a cell on the slide to edit its text');
  await expect(reader.getByTestId('glass-slides-table-cell')).toHaveCount(4);
  // A linked cell shows its text read-only and says why Edit text is off.
  await reader.getByRole('button', { name: 'Select row 4, column 1 of Margin table' }).click();
  await expect(text).toHaveValue('Source: 10-K');
  await expect(text).toHaveAttribute('readonly', '');
  await expect(reader.getByRole('button', { name: 'Edit text', exact: true })).toBeDisabled();
  await expect(reader.getByRole('button', { name: 'Edit text', exact: true })).toHaveAttribute('title', 'This cell holds a link or field and cannot be rewritten here');
  await expect(reader.getByText('This cell holds a link or field, so its text cannot be replaced here.')).toBeVisible();
  await reader.getByRole('button', { name: 'Select row 3, column 1 of Margin table' }).click();
  await expect(text).toHaveValue('41%');
  await expect(reader.getByRole('button', { name: 'Edit text', exact: true })).toHaveAttribute('title', 'Edit the cell text first');
  await text.fill('42%');
  await reader.getByRole('button', { name: 'Edit text', exact: true }).click();
  // Another cell stages beside it; restaging a cell replaces its edit.
  await reader.getByRole('button', { name: 'Select row 1, column 1 of Margin table' }).click();
  await text.fill('Measure');
  await reader.getByRole('button', { name: 'Edit text', exact: true }).click();
  await reader.getByRole('button', { name: 'Select row 3, column 1 of Margin table' }).click();
  await text.fill('43%');
  await reader.getByRole('button', { name: 'Edit text', exact: true }).click();
  const staged = reader.getByTestId('glass-slides-staged-edit');
  await expect(staged).toHaveCount(2);
  await expect(staged.nth(0)).toContainText('Row 3, column 1');
  await expect(staged.nth(0)).toContainText('43%');
  await expect(staged.nth(1)).toContainText('Row 1, column 1');
  // Selecting another object leaves the cell behind.
  await reader.getByRole('button', { name: 'Select Title object' }).click();
  await expect(reader.getByTestId('glass-slides-table-cell')).toHaveCount(0);
});

test('GlassSlides offers only slide objects for selection, never read-only master artwork', async ({ page }) => {
  await openDeck(page);
  const reader = page.getByTestId('glass-slides-reader');
  // The mock's first slide shows the master's logo beneath its two objects.
  await expect(reader.getByTestId('glass-slides-shape')).toHaveCount(2);
  await expect(reader.getByRole('button', { name: 'Select Brand logo' })).toHaveCount(0);
});

test('GlassSlides names the faces an overflowing text box was measured with', async ({ page }) => {
  await openDeck(page);
  const reader = page.getByTestId('glass-slides-reader');
  await expect(reader.getByTestId('glass-slides-fit-notice')).toHaveCount(0);
  await mockTauriCommand(page, 'glass_slides_render', () => ({
    svg: '<svg xmlns="http://www.w3.org/2000/svg" width="720" height="405"><style></style></svg>', warnings: [],
    text_fit: [{ shape_id: '3', status: 'overflow', measured_width: 640, measured_height: 300, lines: 12, line_widths: Array(12).fill(640), measuring_faces: [{ face: 'Carlito', source_family: 'Calibri', metrics: 'metric_compatible' }] }],
    faces: [], face_css: {},
  }));
  // The thumbnail rail can prepare all visible slides. Reload to pick
  // up the new render response even for a previously visible slide.
  await reader.getByRole('tab', { name: 'File' }).click();
  await reader.getByRole('button', { name: 'Reload' }).click();
  await expect(reader.getByTestId('glass-slides-fit-notice')).toHaveText('Text exceeds its frame in this preview, measured in Carlito (Calibri widths). Review in the original application before delivery.');
});

test('GlassSlides checks the shown slide\'s layout in a browser engine and never reads not checked as agreement', async ({ page }) => {
  await openDeck(page);
  const reader = page.getByTestId('glass-slides-reader');
  await reader.getByRole('tab', { name: 'Review', exact: true }).click();
  await expect(reader.getByTestId('glass-slides-layout-check')).toHaveCount(0);
  await reader.getByRole('button', { name: 'Check layout', exact: true }).click();
  await expect(reader.getByTestId('glass-slides-layout-check')).toHaveText('Chromium agrees: 1 line within 0.5 pt (widest 0.01 pt)');
  await expect(reader.getByTestId('glass-slides-layout-check')).toHaveAttribute('title', /PowerPoint's layout is not checked/);
  const call = (await getTauriCalls(page)).filter((entry) => entry.cmd === 'glass_slides_layout_oracle').at(-1);
  expect(call?.args).toEqual({ request: { path: '/tmp/slides-project/board.pptx', expected_revision: { byte_size: 2048, content_hash: 'slides-v1' }, slide_index: 0 } });
  // A result belongs to the slide it checked.
  await reader.getByTestId('workbench-slide-thumbnail').nth(1).click();
  await expect(reader.getByTestId('glass-slides-layout-check')).toHaveCount(0);
  // With no browser installed the host reports stale: "Not checked", with its reason.
  const reason = 'Not checked in a browser engine: Chromium revision 1585606 is not installed. The browser download is approximately 180 MB.';
  // The handler runs in the page, so it carries its own copy of the reason.
  await mockTauriCommand(page, 'glass_slides_layout_oracle', () => ({
    status: 'stale', detail: 'Not checked in a browser engine: Chromium revision 1585606 is not installed. The browser download is approximately 180 MB.', slide_index: 1, chromium_revision: 1585606, chromium_source: null, tolerance_pt: 0.5, lines_compared: 0, objects_skipped: 0, deltas: [],
  }));
  await reader.getByRole('button', { name: 'Check layout', exact: true }).click();
  await expect(reader.getByTestId('glass-slides-layout-check')).toHaveText(reason);
  await expect(reader.getByTestId('glass-slides-layout-check')).not.toContainText('agrees');
});

test('GlassSlides exports the saved deck to a PDF beside it and shows why it refused one', async ({ page }) => {
  await openDeck(page);
  const reader = page.getByTestId('glass-slides-reader');
  await reader.getByRole('tab', { name: 'File', exact: true }).click();
  await expect(reader.getByTestId('glass-slides-export-pdf-status')).toHaveCount(0);
  await reader.getByRole('button', { name: 'Export PDF', exact: true }).click();
  await expect(reader.getByTestId('glass-slides-export-pdf-status')).toHaveText(
    'Saved board.pdf from board.pptx: 3 pages, no gaps; Chromium layout agrees on 1 of 3 slides, the rest had no measured text; text overflows 1 box; 1 preview warning');
  await expect(reader.getByTestId('glass-slides-export-pdf-status')).toHaveAttribute('title',
    /^\/tmp\/slides-project\/board\.pdf\nSlide 1: 'Title' text overflows its box\nSlide 2: 'Table 1' uses a table style/);
  const call = (await getTauriCalls(page)).filter((entry) => entry.cmd === 'glass_slides_export_pdf').at(-1);
  expect(call?.args).toEqual({ request: { path: '/tmp/slides-project/board.pptx', expected_revision: { byte_size: 2048, content_hash: 'slides-v1' }, allow_gaps: false } });
  // A refusal shows the host's reason; "Allow gaps" asks again with them allowed.
  await mockTauriCommand(page, 'glass_slides_export_pdf', () => {
    throw new Error("The PDF would not match the deck: slide 2: 'Diagram 1' would print as a placeholder box. Allow these gaps to export anyway; nothing was written.");
  });
  await reader.getByRole('button', { name: 'Export PDF', exact: true }).click();
  await expect(reader.getByTestId('glass-slides-export-pdf-status')).toContainText("Not exported: The PDF would not match the deck: slide 2: 'Diagram 1' would print as a placeholder box");
  await reader.getByTestId('glass-slides-export-allow-gaps').check();
  await reader.getByRole('button', { name: 'Export PDF', exact: true }).click();
  const retry = (await getTauriCalls(page)).filter((entry) => entry.cmd === 'glass_slides_export_pdf').at(-1);
  expect((retry?.args as { request: { allow_gaps: boolean } }).request.allow_gaps).toBe(true);
  // Staged edits are not in the saved deck, so the export waits for them.
  await reader.getByRole('tab', { name: 'Home', exact: true }).click();
  await reader.getByRole('button', { name: 'Select Title object' }).click();
  await reader.getByLabel('Selected shape text').fill('Staged title');
  await reader.getByRole('button', { name: 'Edit text', exact: true }).click();
  await reader.getByRole('tab', { name: 'File', exact: true }).click();
  await expect(reader.getByRole('button', { name: 'Export PDF', exact: true })).toBeDisabled();
  await expect(reader.getByRole('button', { name: 'Export PDF', exact: true })).toHaveAttribute('title', /Apply or discard the staged edits first/);
});

test('GlassSlides refuses stale edits without promoting a version', async ({ page }) => {
  await openDeck(page);
  await mockTauriCommand(page, 'glass_slides_apply', () => { throw new Error('Slides transaction is stale; reload and inspect the current revision'); });
  const reader = page.getByTestId('glass-slides-reader');
  await reader.getByRole('button', { name: 'Select Title object' }).click();
  await reader.getByLabel('Selected shape text').fill('Stale replacement');
  await reader.getByRole('button', { name: 'Edit text', exact: true }).click();
  await reader.getByRole('button', { name: 'Apply batch' }).click();
  await expect(reader.getByRole('alert')).toContainText('transaction is stale');
  expect((await getTauriCalls(page)).filter((call) => call.cmd === 'workbench_upsert_session' && JSON.stringify(call.args).includes('workbench.slides_applied'))).toHaveLength(0);
});

test('GlassSlides shows why notes holding links or fields cannot be rewritten', async ({ page }) => {
  await openDeck(page);
  const reader = page.getByTestId('glass-slides-reader');
  const reason = 'These speaker notes hold content a plain-text rewrite would lose, such as links, fields or line breaks.';
  await reader.getByTestId('workbench-slide-thumbnail').nth(1).click();
  await expect(reader.getByTestId('glass-slides-edit-notes')).toBeDisabled();
  await expect(reader.getByTestId('glass-slides-edit-notes')).toHaveAttribute('title', reason);
  await reader.getByRole('tab', { name: 'View', exact: true }).click();
  await reader.getByTestId('glass-slides-toggle-notes').click();
  await expect(reader.getByText(reason)).toBeVisible();
  await expect(reader.getByLabel('Speaker notes', { exact: true })).toBeDisabled();
  await reader.getByTestId('workbench-slide-thumbnail').first().click();
  await expect(reader.getByText(reason)).toHaveCount(0);
  await expect(reader.getByLabel('Speaker notes', { exact: true })).toBeEnabled();
});

test('GlassSlides reviews bounded font-size edits before saving a revision-bound version', async ({ page }) => {
  await openDeck(page);
  const reader = page.getByTestId('glass-slides-reader');
  await reader.getByRole('button', { name: 'Select Title object' }).click();
  const size = reader.getByLabel('Shape font size');
  const stage = reader.getByRole('button', { name: 'Set font size', exact: true });
  await expect(size).toHaveValue('24');
  await expect(stage).toBeDisabled();
  for (const invalid of ['', '0', '401', '12.001']) {
    await size.fill(invalid);
    await expect(stage).toBeDisabled();
  }
  await size.fill('32.25');
  await stage.click();
  await expect(reader.getByTestId('glass-slides-review')).toContainText('32.25 pt');
  expect((await getTauriCalls(page)).filter((call) => call.cmd === 'glass_slides_apply')).toHaveLength(0);
  await reader.getByRole('button', { name: 'Remove set font size' }).click();
  await expect(reader.getByTestId('glass-slides-review')).toHaveCount(0);
  await stage.click();
  await reader.getByRole('button', { name: 'Apply batch' }).click();
  await expect(reader.getByTestId('glass-slides-verification')).toBeVisible();
  const calls = await getTauriCalls(page);
  expect(calls.find((call) => call.cmd === 'glass_slides_apply')?.args).toEqual({ request: {
    path: '/tmp/slides-project/board.pptx', transaction: {
      base_revision: { byte_size: 2048, content_hash: 'slides-v1' },
      edits: [{ op: 'set_font_size', anchor: { part: 'ppt/slides/slide1.xml', shape_id: '2' }, font_size: 32.25 }],
    },
    save: 'working_version',
  } });
  expect(JSON.stringify(calls.filter((call) => call.cmd === 'workbench_upsert_session').at(-1)?.args)).toContain('set_font_size');
});

test('GlassSlides shows where an inherited font size comes from and can pin that size on every run', async ({ page }) => {
  await openDeck(page);
  const reader = page.getByTestId('glass-slides-reader');
  const size = reader.getByLabel('Shape font size');
  const origin = reader.getByTestId('glass-slides-font-size-origin');
  await reader.getByRole('button', { name: 'Select Title object' }).click();
  await expect(size).toHaveValue('24');
  await expect(origin).toHaveCount(0);
  await reader.getByTestId('workbench-slide-thumbnail').nth(1).click();
  await reader.getByRole('button', { name: 'Select Title object' }).click();
  await expect(size).toHaveValue('44');
  await expect(origin).toHaveText('Inherited from the slide master');
  // The same number is a real edit: the core writes it on every run.
  const stage = reader.getByRole('button', { name: 'Set font size', exact: true });
  await expect(stage).toBeEnabled();
  await stage.click();
  await expect(reader.getByTestId('glass-slides-review')).toContainText('44 pt');
  await reader.getByRole('button', { name: 'Apply batch' }).click();
  await expect(reader.getByTestId('glass-slides-verification')).toBeVisible();
  const apply = (await getTauriCalls(page)).find((call) => call.cmd === 'glass_slides_apply');
  expect(apply?.args).toMatchObject({ request: { transaction: {
    edits: [{ op: 'set_font_size', anchor: { part: 'ppt/slides/slide2.xml', shape_id: '2' }, font_size: 44 }],
  } } });
});

test('GlassSlides shows where an inherited box comes from and gives the object its own position on save', async ({ page }) => {
  await openDeck(page);
  const reader = page.getByTestId('glass-slides-reader');
  const origin = reader.getByTestId('glass-slides-geometry-origin');
  await reader.getByRole('button', { name: 'Select Title object' }).click();
  await expect(reader.getByLabel('Shape x', { exact: true })).toHaveValue('36');
  await expect(origin).toHaveCount(0);
  await reader.getByTestId('workbench-slide-thumbnail').nth(1).click();
  // The master's box is drawn and selectable like any other.
  await reader.getByRole('button', { name: 'Select Title object' }).click();
  await expect(origin).toHaveText('Inherited from the slide master');
  await reader.getByLabel('Shape x', { exact: true }).fill('50');
  await reader.getByLabel('Shape y', { exact: true }).focus();
  const review = reader.getByTestId('glass-slides-review');
  await expect(review).toContainText('x 50, y 24');
  await expect(review).toContainText('This object gets its own position and stops following the slide master.');
  await reader.getByRole('button', { name: 'Apply batch' }).click();
  await expect(reader.getByTestId('glass-slides-verification')).toBeVisible();
  const apply = (await getTauriCalls(page)).find((call) => call.cmd === 'glass_slides_apply');
  expect(apply?.args).toMatchObject({ request: { transaction: {
    edits: [{ op: 'set_geometry', anchor: { part: 'ppt/slides/slide2.xml', shape_id: '2' }, rect: { x: 50, y: 24, width: 648, height: 72, rotation: 0 } }],
  } } });
});

test('GlassSlides names a group by its read-only members and moves it whole', async ({ page }) => {
  await openDeck(page);
  await page.getByRole('button', { name: 'Minimize conversation' }).click();
  const reader = page.getByTestId('glass-slides-reader');
  await reader.getByTestId('workbench-slide-thumbnail').nth(2).click();
  // Members are drawn by the core's render, never offered for selection.
  await expect(reader.getByRole('button', { name: 'Select Crest left' })).toHaveCount(0);
  await reader.getByRole('button', { name: 'Select Crest group' }).click();
  await expect(reader.getByTestId('glass-slides-selection-kind')).toHaveText('group · 2 read-only objects');
  await expect(reader.getByLabel('Selected shape text')).not.toBeEditable();
  await expect(reader.getByTestId('glass-slides-geometry-locked')).toHaveCount(0);
  await expect(reader.getByLabel('Shape x', { exact: true })).toBeEnabled();
});

test('GlassSlides lists a slide\'s review comments read-only and selects the object one is on', async ({ page }) => {
  await openDeck(page);
  const reader = page.getByTestId('glass-slides-reader');
  // Slides with comments carry a count on their thumbnail.
  await expect(reader.getByLabel('2 comments')).toHaveCount(1);
  await expect(reader.getByLabel('1 comment', { exact: true })).toHaveCount(1);
  await expect(reader.getByTestId('glass-slides-comments')).toHaveCount(0);
  await reader.getByRole('tab', { name: 'Review', exact: true }).click();
  await reader.getByTestId('glass-slides-toggle-comments').click();
  const list = reader.getByTestId('glass-slides-comments');
  await expect(list.getByRole('heading')).toHaveText('2 comments · read-only; reply or resolve in PowerPoint');
  const [thread, resolved] = [list.getByTestId('glass-slides-comment').nth(0), list.getByTestId('glass-slides-comment').nth(1)];
  await expect(thread).toContainText('Ada Reviewer · 2026-09-28 10:15');
  await expect(thread).toContainText('Check the Q3 number');
  await expect(thread.getByTestId('glass-slides-comment-reply')).toHaveText(/Bo Analyst · 2026-09-28 11:00\s*Fixed in v2/);
  await expect(thread.getByTestId('glass-slides-comment-state')).toHaveCount(0);
  await expect(resolved.getByTestId('glass-slides-comment-state')).toHaveText('Resolved');
  await expect(resolved.getByRole('button')).toHaveCount(0);
  // The thread is on the body: its link selects that object.
  await thread.getByRole('button', { name: 'On Body text' }).click();
  await expect(reader.getByRole('button', { name: 'Select Body text' })).toHaveClass(/ring-2/);
  await expect(reader.getByText('Body text', { exact: true })).toBeVisible();
  // A legacy comment whose author the deck does not name.
  await reader.getByTestId('workbench-slide-thumbnail').nth(1).click();
  await expect(list.getByTestId('glass-slides-comment')).toHaveCount(1);
  await expect(list.getByTestId('glass-slides-comment')).toContainText('Unknown author · 2026-09-28 10:15');
  await reader.getByTestId('workbench-slide-thumbnail').nth(2).click();
  await expect(list.getByRole('heading')).toHaveText('No comments on this slide.');
  // Nothing here writes: no transaction was applied.
  expect((await getTauriCalls(page)).filter((call) => call.cmd === 'glass_slides_apply')).toHaveLength(0);
});

test('GlassSlides rotates a mirrored object without sending its flips and locks a box the core cannot move', async ({ page }) => {
  await openDeck(page);
  const reader = page.getByTestId('glass-slides-reader');
  await reader.getByTestId('workbench-slide-thumbnail').nth(2).click();
  await reader.getByRole('button', { name: 'Select Body text' }).click();
  await expect(reader.getByTestId('glass-slides-geometry-locked')).toBeVisible();
  await expect(reader.getByLabel('Shape x', { exact: true })).toBeDisabled();
  await expect(reader.getByLabel('Shape rotation', { exact: true })).toBeDisabled();
  await reader.getByRole('button', { name: 'Select Title object' }).click();
  await expect(reader.getByTestId('glass-slides-geometry-locked')).toHaveCount(0);
  await expect(reader.getByTestId('glass-slides-geometry-mirror')).toHaveText('Mirrored horizontally');
  await expect(reader.getByLabel('Shape rotation', { exact: true })).toHaveValue('0');
  await reader.getByLabel('Shape rotation', { exact: true }).fill('15');
  await reader.getByLabel('Shape x', { exact: true }).focus();
  await expect(reader.getByTestId('glass-slides-review')).toContainText('rotation 15°');
  await reader.getByRole('button', { name: 'Apply batch' }).click();
  await expect(reader.getByTestId('glass-slides-verification')).toBeVisible();
  const apply = (await getTauriCalls(page)).find((call) => call.cmd === 'glass_slides_apply');
  const edits = (apply?.args as { request: { transaction: { edits: unknown[] } } }).request.transaction.edits;
  expect(edits).toEqual([{ op: 'set_geometry', anchor: { part: 'ppt/slides/slide3.xml', shape_id: '2' }, rect: { x: 36, y: 24, width: 648, height: 72, rotation: 15 } }]);
});

test('GlassSlides accumulates geometry edits and retries ledger recording without rewriting the file', async ({ page }) => {
  await openDeck(page);
  await mockTauriCommand(page, 'workbench_upsert_session', ({ request }) => {
    const req = request as { eventType?: string; session?: unknown };
    if (req.eventType === 'workbench.slides_applied') throw new Error('database is locked');
    return req.session;
  });
  const reader = page.getByTestId('glass-slides-reader');
  await reader.getByRole('button', { name: 'Select Title object' }).click();
  await reader.getByLabel('Shape x', { exact: true }).fill('50');
  await reader.getByLabel('Shape y', { exact: true }).fill('40');
  await reader.getByLabel('Shape width', { exact: true }).focus();
  await expect(reader.getByTestId('glass-slides-review')).toContainText('x 50, y 40');
  await reader.getByRole('button', { name: 'Apply batch' }).click();
  await expect(reader.getByRole('alert')).toContainText('could not be recorded');
  await expect(reader.getByTestId('glass-slides-verification')).toHaveCount(0);
  const firstCalls = await getTauriCalls(page);
  const request = firstCalls.find((call) => call.cmd === 'glass_slides_apply')?.args as { request: { transaction: { edits: Array<{ rect: { x: number; y: number } }> } } };
  expect(request.request.transaction.edits[0].rect).toMatchObject({ x: 50, y: 40 });
  await mockTauriCommand(page, 'workbench_upsert_session', ({ request }) => (request as { session: unknown }).session);
  await reader.getByRole('button', { name: 'Apply batch' }).click();
  await expect(reader.getByTestId('glass-slides-verification')).toBeVisible();
  expect((await getTauriCalls(page)).filter((call) => call.cmd === 'glass_slides_apply')).toHaveLength(1);
});


test('GlassSlides never reuses an unrecorded version for a different reviewed edit', async ({ page }) => {
  await openDeck(page);
  await mockTauriCommand(page, 'workbench_upsert_session', ({ request }) => {
    const req = request as { eventType?: string; session?: unknown };
    if (req.eventType === 'workbench.slides_applied') throw new Error('database is locked');
    return req.session;
  });
  const reader = page.getByTestId('glass-slides-reader');
  await reader.getByRole('button', { name: 'Select Title object' }).click();
  await reader.getByLabel('Selected shape text').fill('First unrecorded edit');
  await reader.getByRole('button', { name: 'Edit text', exact: true }).click();
  await reader.getByRole('button', { name: 'Apply batch' }).click();
  await expect(reader.getByRole('alert')).toContainText('could not be recorded');
  await reader.getByRole('button', { name: 'Remove set text' }).click();
  await reader.getByLabel('Selected shape text').fill('Different reviewed edit');
  await reader.getByRole('button', { name: 'Edit text', exact: true }).click();
  await mockTauriCommand(page, 'workbench_upsert_session', ({ request }) => (request as { session: unknown }).session);
  await reader.getByRole('button', { name: 'Apply batch' }).click();
  await expect(reader.getByTestId('glass-slides-verification')).toBeVisible();
  const calls = (await getTauriCalls(page)).filter((call) => call.cmd === 'glass_slides_apply');
  expect(calls).toHaveLength(2);
  expect(calls[1].args).toMatchObject({ request: { transaction: { edits: [{ op: 'set_text', text: 'Different reviewed edit' }] } } });
});

test('GlassSlides applies a staged batch as one change, drops a removed edit, and undoes and redoes the batch', async ({ page }) => {
  await openDeck(page);
  const reader = page.getByTestId('glass-slides-reader');
  const review = reader.getByTestId('glass-slides-review');
  const text = reader.getByLabel('Selected shape text');
  await reader.getByRole('button', { name: 'Select Title object' }).click();
  await text.fill('Batched title');
  await reader.getByRole('button', { name: 'Edit text', exact: true }).click();
  await reader.getByRole('button', { name: 'Select Body text' }).click();
  await reader.getByRole('button', { name: 'Delete object', exact: true }).click();
  await reader.getByRole('button', { name: 'Select Title object' }).click();
  await reader.getByLabel('Shape font size').fill('30');
  await reader.getByRole('button', { name: 'Set font size', exact: true }).click();
  await expect(review).toContainText('Staged batch · 3 edits');
  await expect(reader.getByTestId('glass-slides-staged-edit')).toHaveCount(3);
  // Undo steps applied batches only, never what is staged.
  await reader.getByRole('tab', { name: 'File', exact: true }).click();
  await expect(reader.getByTestId('glass-slides-undo')).toBeDisabled();
  await expect(reader.getByTestId('glass-slides-undo')).toHaveAttribute('title', 'Apply or discard the staged batch first');

  await review.getByRole('button', { name: 'Remove delete shape' }).click();
  await expect(reader.getByTestId('glass-slides-staged-edit')).toHaveCount(2);
  expect((await getTauriCalls(page)).filter((call) => call.cmd === 'glass_slides_apply')).toHaveLength(0);
  await reader.getByRole('button', { name: 'Apply batch' }).click();
  await expect(reader.getByTestId('glass-slides-verification')).toContainText('Undo reverts the last applied batch; earlier files are in Versions.');
  let calls = await getTauriCalls(page);
  const applies = calls.filter((call) => call.cmd === 'glass_slides_apply');
  expect(applies).toHaveLength(1);
  expect(applies[0].args).toEqual({ request: {
    path: '/tmp/slides-project/board.pptx',
    transaction: { base_revision: { byte_size: 2048, content_hash: 'slides-v1' }, edits: [
      { op: 'set_text', anchor: { part: 'ppt/slides/slide1.xml', shape_id: '2' }, text: 'Batched title' },
      { op: 'set_font_size', anchor: { part: 'ppt/slides/slide1.xml', shape_id: '2' }, font_size: 30 },
    ] },
    save: 'working_version',
  } });
  const events = () => getTauriCalls(page).then((all) => all
    .map((call) => call.args.request as { eventType?: string; payload?: Record<string, unknown> } | undefined)
    .filter((request) => request?.eventType?.startsWith('workbench.slides_')));
  expect((await events()).map((event) => event?.eventType)).toEqual(['workbench.slides_applied']);
  // The removed deletion never ran: the reopened deck keeps the body.
  await expect(reader.getByRole('button', { name: 'Select Body text' })).toBeVisible();
  await reader.getByRole('button', { name: 'Select Title object' }).click();
  await expect(text).toHaveValue('Batched title');

  const undo = reader.getByTestId('glass-slides-undo');
  const redo = reader.getByTestId('glass-slides-redo');
  await expect(redo).toHaveAttribute('title', 'Nothing to redo');
  await undo.click();
  await expect(text).toHaveValue('Actual quarterly results');
  calls = await getTauriCalls(page);
  expect(calls.filter((call) => call.cmd === 'glass_slides_undo').map((call) => call.args)).toEqual([{ request: {
    path: '/tmp/slides-project/board_v02.pptx', expected_revision: { byte_size: 2048, content_hash: 'slides-v3' },
  } }]);
  await expect(undo).toHaveAttribute('title', 'Nothing left to undo');
  await expect.poll(async () => (await events()).at(-1)).toMatchObject({ eventType: 'workbench.slides_undo', payload: {
    path: '/tmp/slides-project/board_v02.pptx',
    from_revision: { byte_size: 2048, content_hash: 'slides-v3' }, revision: { byte_size: 2048, content_hash: 'slides-v1' },
  } });

  await redo.click();
  await expect(text).toHaveValue('Batched title');
  calls = await getTauriCalls(page);
  expect(calls.filter((call) => call.cmd === 'glass_slides_redo')).toHaveLength(1);
  expect(calls.filter((call) => call.cmd === 'glass_slides_undo')).toHaveLength(1);
  await expect.poll(async () => (await events()).at(-1)).toMatchObject({ eventType: 'workbench.slides_redo', payload: {
    from_revision: { content_hash: 'slides-v1' }, revision: { content_hash: 'slides-v3' },
  } });
  // Hovering moved the reason into the instant tooltip; the button is off.
  await expect(redo).toBeDisabled();
  await expect(undo).toBeEnabled();
  expect(calls.filter((call) => call.cmd === 'glass_slides_apply')).toHaveLength(1);
});

/** Stage a new title for slide 1 and apply it; resolves once the batch has left the staged list. */
async function applyTitle(reader: Locator, title: string, target: string) {
  await reader.getByRole('button', { name: 'Select Title object' }).click();
  await reader.getByLabel('Selected shape text').fill(title);
  await reader.getByRole('button', { name: 'Edit text', exact: true }).click();
  await expect(reader.getByTestId('glass-slides-batch-target')).toContainText(target);
  await reader.getByRole('button', { name: 'Apply batch' }).click();
  await expect(reader.getByTestId('glass-slides-review')).toHaveCount(0);
}

const FORK = '/tmp/slides-project/board_v02.pptx';
const NEW_VERSION = 'saved as a new version; the file you opened stays as it was';
const IN_PLACE = 'This session’s version (board_v02.pptx) is updated in place; the original file stays as it was';

test('GlassSlides saves a second batch into the working version, rereads it, and undoes from its revision', async ({ page }) => {
  await openDeck(page);
  const reader = page.getByTestId('glass-slides-reader');
  const text = reader.getByLabel('Selected shape text');
  await applyTitle(reader, 'First batch', NEW_VERSION);
  await expect(text).toHaveValue('First batch');
  await applyTitle(reader, 'Second batch', IN_PLACE);
  await expect(text).toHaveValue('Second batch');

  let calls = await getTauriCalls(page);
  const applies = calls.filter((call) => call.cmd === 'glass_slides_apply');
  expect(applies).toHaveLength(2);
  // Composed against the fork as reread after the first batch.
  expect(applies[1].args).toEqual({ request: {
    path: FORK,
    transaction: { base_revision: { byte_size: 2048, content_hash: 'slides-v2' }, edits: [{ op: 'set_text', anchor: { part: 'ppt/slides/slide1.xml', shape_id: '2' }, text: 'Second batch' }] },
    save: 'working_version',
  } });
  // The in-place save keeps the path, so the reader rereads the fork itself.
  const forkOpens = calls.flatMap((call, index) => call.cmd === 'glass_slides_open' && (call.args.request as { path: string }).path === FORK ? [index] : []);
  expect(forkOpens).toHaveLength(2);
  expect(forkOpens[1]).toBeGreaterThan(calls.indexOf(applies[1]));
  await expect(reader.getByRole('alert')).toHaveCount(0);

  await reader.getByRole('tab', { name: 'File', exact: true }).click();
  await reader.getByTestId('glass-slides-undo').click();
  await expect(text).toHaveValue('First batch');
  calls = await getTauriCalls(page);
  // The second batch's output revision (the mock's third), not the fork's first.
  expect(calls.filter((call) => call.cmd === 'glass_slides_undo').map((call) => call.args)).toEqual([{ request: {
    path: FORK, expected_revision: { byte_size: 2048, content_hash: 'slides-v3' },
  } }]);
  await expect(reader.getByRole('alert')).toHaveCount(0);

  // A batch after the undo composes against the restored revision.
  await reader.getByRole('tab', { name: 'Home', exact: true }).click();
  await applyTitle(reader, 'Third batch', IN_PLACE);
  await expect(text).toHaveValue('Third batch');
  await expect(reader.getByRole('alert')).toHaveCount(0);
  const third = (await getTauriCalls(page)).filter((call) => call.cmd === 'glass_slides_apply').at(-1);
  expect(third?.args).toMatchObject({ request: { path: FORK, transaction: { base_revision: { content_hash: 'slides-v2' } } } });
});

test('GlassSlides keeps an unrecorded in-place batch pending past Discard and records it before the next undo', async ({ page }) => {
  await openDeck(page);
  const reader = page.getByTestId('glass-slides-reader');
  const text = reader.getByLabel('Selected shape text');
  await applyTitle(reader, 'First batch', NEW_VERSION);
  await expect(text).toHaveValue('First batch');
  await mockTauriCommand(page, 'workbench_upsert_session', ({ request }) => {
    const req = request as { eventType?: string; session?: unknown };
    if (req.eventType === 'workbench.slides_applied') throw new Error('database is locked');
    return req.session;
  });
  await applyTitle(reader, 'Second batch', IN_PLACE);
  await expect(reader.getByRole('alert')).toContainText(`The batch was saved in ${FORK}, but the version history could not record it (database is locked); it is recorded before the next change.`);
  // The batch is in the file: it is reread, not left staged for a second apply.
  await expect(text).toHaveValue('Second batch');

  // Discarding a new staged edit never drops the pending row.
  await reader.getByLabel('Selected shape text').fill('Never applied');
  await reader.getByRole('button', { name: 'Edit text', exact: true }).click();
  await reader.getByTestId('glass-slides-review').getByRole('button', { name: 'Discard all' }).click();
  await mockTauriCommand(page, 'workbench_upsert_session', ({ request }) => (request as { session: unknown }).session);

  await reader.getByRole('tab', { name: 'File', exact: true }).click();
  await reader.getByTestId('glass-slides-undo').click();
  await expect(text).toHaveValue('First batch');
  const calls = await getTauriCalls(page);
  expect(calls.filter((call) => call.cmd === 'glass_slides_apply')).toHaveLength(2);
  const rows = calls
    .map((call) => call.args.request as { eventType?: string; payload?: { path?: string; transaction?: { edits?: Array<{ text?: string }> } } } | undefined)
    .filter((request) => request?.eventType?.startsWith('workbench.slides_'));
  // The failed row, its retry before the undo, then the undo: the ledger keeps the file's order.
  expect(rows.map((row) => [row?.eventType, row?.payload?.transaction?.edits?.[0]?.text ?? null])).toEqual([
    ['workbench.slides_applied', 'First batch'],
    ['workbench.slides_applied', 'Second batch'],
    ['workbench.slides_applied', 'Second batch'],
    ['workbench.slides_undo', null],
  ]);
  await expect(reader.getByRole('alert')).toHaveCount(0);
});


test('GlassSlides retains staged edits across restart without replaying them', async ({ page }) => {
  await openDeck(page);
  const reader = page.getByTestId('glass-slides-reader');
  await reader.getByRole('button', { name: 'Select Title object' }).click();
  await reader.getByLabel('Selected shape text').fill('PENDING-SLIDE-CRASH-DRAFT');
  await reader.getByRole('button', { name: 'Edit text', exact: true }).click();
  await expect(reader.getByTestId('glass-slides-staged-edit')).toContainText('PENDING-SLIDE-CRASH-DRAFT');
  await page.reload();
  await page.getByRole('button', { name: 'board.pptx', exact: true }).click();
  await expect(reader).toBeVisible();
  await reader.getByText('Show recovery text', { exact: true }).click();
  await expect(reader.getByLabel('Recovered unsaved text')).toHaveValue(/PENDING-SLIDE-CRASH-DRAFT/);
  await expect(reader.getByTestId('glass-slides-staged-edit')).toHaveCount(0);
  expect((await getTauriCalls(page)).filter((call) => call.cmd === 'glass_slides_apply')).toHaveLength(0);
});


for (const action of ['save', 'discard', 'remove'] as const) {
  test(`GlassSlides ${action} releases only the current batch recovery checkpoint`, async ({ page }) => {
    await openDeck(page);
    await page.evaluate(() => {
      const path = '/tmp/slides-project/board.pptx';
      localStorage.setItem(`glasswork:document-recovery:${encodeURIComponent(path)}:retained:older`,
        JSON.stringify({ path, text: 'OLDER-UNRESOLVED-DRAFT', reason: 'Earlier refused edit', savedAt: 1 }));
    });
    const reader = page.getByTestId('glass-slides-reader');
    await reader.getByRole('button', { name: 'Select Title object' }).click();
    await reader.getByLabel('Selected shape text').fill('CURRENT-STAGED-EDIT');
    await reader.getByRole('button', { name: 'Edit text', exact: true }).click();
    const recoveryTexts = () => page.evaluate(() => Object.keys(localStorage)
      .filter((key) => key.startsWith('glasswork:document-recovery:'))
      .map((key) => JSON.parse(localStorage.getItem(key)!).text as string));
    expect((await recoveryTexts()).join('\n')).toContain('CURRENT-STAGED-EDIT');
    if (action === 'save') {
      await reader.getByRole('button', { name: 'Apply batch', exact: true }).click();
      await expect(reader.getByTestId('glass-slides-verification')).toBeVisible();
    } else if (action === 'remove') {
      await reader.getByRole('button', { name: 'Remove set text', exact: true }).click();
    } else {
      await reader.getByRole('tab', { name: 'File', exact: true }).click();
      await reader.getByTestId('glass-slides-discard').click();
    }
    await expect(reader.getByTestId('glass-slides-staged-edit')).toHaveCount(0);
    expect(await recoveryTexts()).toEqual(['OLDER-UNRESOLVED-DRAFT']);
  });
}


test('GlassSlides dismissing an earlier recovery copy retains the current staged draft', async ({ page }) => {
  await page.addInitScript(() => {
    const path = '/tmp/slides-project/board.pptx';
    const key = `glasswork:document-recovery:${encodeURIComponent(path)}:retained:older`;
    if (!sessionStorage.getItem('seeded-slide-recovery')) {
      localStorage.setItem(key, JSON.stringify({ path, text: 'OLDER-UNRESOLVED-DRAFT', reason: 'Earlier refused edit', savedAt: 1 }));
      sessionStorage.setItem('seeded-slide-recovery', 'true');
    }
  });
  await openDeck(page);
  const reader = page.getByTestId('glass-slides-reader');
  await reader.getByRole('button', { name: 'Select Title object' }).click();
  await reader.getByLabel('Selected shape text').fill('NEWER-STAGED-DRAFT');
  await reader.getByRole('button', { name: 'Edit text', exact: true }).click();
  await reader.getByRole('button', { name: 'Dismiss recovery copy', exact: true }).click();
  await expect(reader.getByTestId('glass-slides-staged-edit')).toContainText('NEWER-STAGED-DRAFT');
  await page.reload();
  await page.getByRole('button', { name: 'board.pptx', exact: true }).click();
  await reader.getByText('Show recovery text', { exact: true }).click();
  await expect(reader.getByLabel('Recovered unsaved text')).toHaveValue(/NEWER-STAGED-DRAFT/);
  await expect(reader.getByLabel('Recovered unsaved text')).not.toHaveValue(/OLDER-UNRESOLVED-DRAFT/);
});


test('GlassSlides retains text typed before staging across restart', async ({ page }) => {
  await openDeck(page);
  const reader = page.getByTestId('glass-slides-reader');
  await reader.getByRole('button', { name: 'Select Title object' }).click();
  await reader.getByLabel('Selected shape text').fill('UNSTAGED-TYPING-CRASH-SENTINEL');
  await expect(reader.getByTestId('glass-slides-staged-edit')).toHaveCount(0);
  await page.reload();
  await page.getByRole('button', { name: 'board.pptx', exact: true }).click();
  await reader.getByText('Show recovery text', { exact: true }).click();
  await expect(reader.getByLabel('Recovered unsaved text')).toHaveValue(/UNSTAGED-TYPING-CRASH-SENTINEL/);
  expect((await getTauriCalls(page)).filter((call) => call.cmd === 'glass_slides_apply')).toHaveLength(0);
});


test('GlassSlides keeps separate object, notes and insertion drafts without saving or replay', async ({ page }) => {
  await openDeck(page);
  const reader = page.getByTestId('glass-slides-reader');
  await reader.getByRole('button', { name: 'Select Title object' }).click();
  await reader.getByLabel('Selected shape text').fill('TITLE-UNSTAGED');
  await reader.getByRole('button', { name: 'Select Body text' }).click();
  await reader.getByLabel('Selected shape text').fill('BODY-UNSTAGED');
  await reader.getByRole('tab', { name: 'View', exact: true }).click();
  await reader.getByTestId('glass-slides-toggle-notes').click();
  await reader.getByLabel('Speaker notes', { exact: true }).fill('NOTES-UNSTAGED');
  await reader.getByRole('tab', { name: 'Insert', exact: true }).click();
  await reader.getByLabel('New object text').fill('INSERT-UNSTAGED');
  await page.reload();
  await page.getByRole('button', { name: 'board.pptx', exact: true }).click();
  await reader.getByText('Show recovery text', { exact: true }).click();
  for (const text of ['TITLE-UNSTAGED', 'BODY-UNSTAGED', 'NOTES-UNSTAGED', 'INSERT-UNSTAGED']) {
    await expect(reader.getByLabel('Recovered unsaved text')).toHaveValue(new RegExp(text));
  }
  await expect(reader.getByTestId('glass-slides-staged-edit')).toHaveCount(0);
  expect((await getTauriCalls(page)).filter((call) => call.cmd === 'glass_slides_apply')).toHaveLength(0);
});


test('GlassSlides saving one batch preserves unstaged text for another object', async ({ page }) => {
  await openDeck(page);
  const reader = page.getByTestId('glass-slides-reader');
  await reader.getByRole('button', { name: 'Select Body text' }).click();
  await reader.getByLabel('Selected shape text').fill('BODY-STILL-UNSTAGED');
  await reader.getByRole('button', { name: 'Select Title object' }).click();
  await reader.getByLabel('Selected shape text').fill('TITLE-EXPLICITLY-SAVED');
  await reader.getByRole('button', { name: 'Edit text', exact: true }).click();
  await reader.getByRole('button', { name: 'Apply batch', exact: true }).click();
  await expect(reader.getByTestId('glass-slides-verification')).toBeVisible();
  const copies = await page.evaluate(() => Object.keys(localStorage)
    .filter((key) => key.startsWith('glasswork:document-recovery:'))
    .map((key) => JSON.parse(localStorage.getItem(key)!).text as string));
  expect(copies).toHaveLength(1);
  expect(copies[0]).toContain('BODY-STILL-UNSTAGED');
  expect(copies[0]).not.toContain('TITLE-EXPLICITLY-SAVED');
  const apply = (await getTauriCalls(page)).find((call) => call.cmd === 'glass_slides_apply');
  expect(JSON.stringify(apply?.args)).not.toContain('BODY-STILL-UNSTAGED');
});


test('GlassSlides dismissing earlier recovery never rewrites or loses a current draft when writes fail', async ({ page }) => {
  await page.addInitScript(() => {
    const path = '/tmp/slides-project/board.pptx';
    if (!sessionStorage.getItem('seeded-quota-recovery')) {
      localStorage.setItem(`glasswork:document-recovery:${encodeURIComponent(path)}:retained:older`,
        JSON.stringify({ path, text: 'OLDER-RECOVERY-TO-DISMISS', reason: 'Earlier edit', savedAt: 1 }));
      sessionStorage.setItem('seeded-quota-recovery', 'true');
    }
  });
  await openDeck(page);
  const reader = page.getByTestId('glass-slides-reader');
  await reader.getByRole('button', { name: 'Select Title object' }).click();
  await reader.getByLabel('Selected shape text').fill('CURRENT-DRAFT-MUST-SURVIVE-QUOTA');
  await page.evaluate(() => {
    const original = Storage.prototype.setItem;
    Storage.prototype.setItem = function (key, value) {
      if (key.startsWith('glasswork:document-recovery:')) throw new Error('synthetic storage write failure');
      return original.call(this, key, value);
    };
  });
  await reader.getByRole('button', { name: 'Dismiss recovery copy', exact: true }).click();
  await page.reload();
  await page.getByRole('button', { name: 'board.pptx', exact: true }).click();
  await reader.getByText('Show recovery text', { exact: true }).click();
  await expect(reader.getByLabel('Recovered unsaved text')).toHaveValue(/CURRENT-DRAFT-MUST-SURVIVE-QUOTA/);
  await expect(reader.getByLabel('Recovered unsaved text')).not.toHaveValue(/OLDER-RECOVERY-TO-DISMISS/);
});


test('GlassSlides dismissal never reports failed latest typing as durable', async ({ page }) => {
  await openDeck(page);
  const reader = page.getByTestId('glass-slides-reader');
  await reader.getByRole('button', { name: 'Select Title object' }).click();
  await reader.getByLabel('Selected shape text').fill('LAST-DURABLE-TYPING');
  await page.evaluate(() => {
    const original = Storage.prototype.setItem;
    Storage.prototype.setItem = function (key, value) {
      if (key.startsWith('glasswork:document-recovery:')) throw new Error('synthetic quota');
      return original.call(this, key, value);
    };
  });
  await reader.getByLabel('Selected shape text').fill('LATEST-NOT-DURABLE');
  await expect(reader.getByText('The recovery copy could not be stored or removed.', { exact: false })).toBeVisible();
  await reader.getByRole('button', { name: 'Dismiss recovery copy', exact: true }).click();
  await expect(reader.getByRole('alert')).toContainText('The presentation draft could not be stored.');
  await expect(reader.getByLabel('Selected shape text')).toHaveValue('LATEST-NOT-DURABLE');
  await page.reload();
  await page.getByRole('button', { name: 'board.pptx', exact: true }).click();
  await reader.getByText('Show recovery text', { exact: true }).click();
  await expect(reader.getByLabel('Recovered unsaved text')).toHaveValue(/LAST-DURABLE-TYPING/);
});

test('slide previews, arrow navigation and position survive Workroom', async ({ page }) => {
  await openDeck(page);
  await page.getByRole('button', { name: 'Minimize conversation' }).click();
  const rail = page.getByTestId('workbench-slide-thumbnail');
  await expect(rail.first().locator('canvas')).toHaveAttribute('width', '256');
  await rail.first().click();
  await page.keyboard.press('ArrowRight');
  await page.keyboard.press('ArrowDown');
  await expect(rail.nth(2)).toHaveAttribute('aria-selected', 'true');
  await page.getByRole('button', { name: 'Workroom', exact: true }).click();
  await page.getByRole('button', { name: 'Workbench', exact: true }).click();
  await expect(rail.nth(2)).toHaveAttribute('aria-selected', 'true');
  await rail.nth(2).click();
  await page.keyboard.press('ArrowLeft');
  await expect(rail.nth(1)).toHaveAttribute('aria-selected', 'true');
  await page.getByRole('button', { name: 'Select Margin table' }).click();
  await page.getByTestId('glass-slides-table-cell').first().click({ button: 'right' });
  await page.getByRole('button', { name: 'Insert row below' }).click();
  await expect(page.getByText('Insert below row 1, sharing its height.')).toBeVisible();
});

test('Workmate floats over the deck and keeps its draft across drag, resize and minimize', async ({ page }) => {
  await openDeck(page);
  const orb = page.getByTestId('workmate-chat-launcher');
  if (await orb.getAttribute('aria-label') === 'Expand Workmate') await orb.click();
  const draft = page.getByTestId('workmate-composer').locator('textarea');
  await draft.fill('Keep this draft');
  const pane = page.getByTestId('workmate-chat-popup');
  const region = page.getByTestId('workbench-artifact-region');
  const bounds = await region.boundingBox();
  const before = (await pane.boundingBox())!;
  const grip = page.getByTestId('workmate-chat-drag-handle');
  await grip.hover({ position: { x: 16, y: 20 } });
  await page.mouse.down();
  await page.mouse.move(before.x + 90, before.y - 90, { steps: 5 });
  await page.mouse.up();
  expect((await pane.boundingBox())!.y).toBeLessThan(before.y - 50);
  await page.getByRole('button', { name: 'Show conversation history' }).click();
  const expanded = (await pane.boundingBox())!;
  expect(expanded.height).toBeGreaterThan(before.height);
  await page.getByTestId('workmate-chat-resize-e').hover();
  await page.mouse.down();
  await page.mouse.move(expanded.x + expanded.width - 60, expanded.y + 100);
  await page.mouse.up();
  expect((await pane.boundingBox())!.width).toBeLessThan(expanded.width);
  await page.getByRole('button', { name: 'Minimize conversation' }).click();
  await expect(pane).toBeHidden();
  await orb.click();
  await expect(draft).toHaveValue('Keep this draft');
  await expect(page.getByTestId('workmate-thread-picker')).toBeVisible();
  expect(await region.boundingBox()).toEqual(bounds);
});
