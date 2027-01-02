import { expect, test, type Page } from '@playwright/test';
import { openDeck } from './support/glass-slides';
import { getTauriCalls, mockTauriCommand } from './support/tauri-mock';

// UI lifecycle for the staged operations beyond text, font size and geometry:
// stage from the ribbon, review, save a verified version, and reopen it. The
// mocked apply writes the edit into the saved path's descriptor, so each
// test checks the reopened deck, not only the request.

/** The saved version carries exactly `edit`: the apply request bound to the
 * opened revision, and the ledger event that records the same transaction. */
async function expectSavedEdit(page: Page, edit: Record<string, unknown>) {
  await expect(page.getByTestId('glass-slides-verification')).toBeVisible();
  const calls = await getTauriCalls(page);
  expect(calls.find((call) => call.cmd === 'glass_slides_apply')?.args).toEqual({ request: {
    path: '/tmp/slides-project/board.pptx',
    transaction: { base_revision: { byte_size: 2048, content_hash: 'slides-v1' }, edits: [edit] },
    save: 'working_version',
  } });
  const recorded = calls.map((call) => call.args.request as { eventType?: string; payload?: unknown } | undefined)
    .find((request) => request?.eventType === 'workbench.slides_applied');
  expect(recorded?.payload).toMatchObject({ path: '/tmp/slides-project/board_v02.pptx', transaction: { edits: [edit] } });
}

test('GlassSlides saves edited speaker notes as a verified version that reopens with them', async ({ page }) => {
  await openDeck(page);
  const reader = page.getByTestId('glass-slides-reader');
  await reader.getByRole('tab', { name: 'View', exact: true }).click();
  await reader.getByTestId('glass-slides-toggle-notes').click();
  const notes = reader.getByLabel('Speaker notes', { exact: true });
  await expect(notes).toHaveValue('Original speaker note');
  await reader.getByRole('tab', { name: 'Home', exact: true }).click();
  const stage = reader.getByRole('button', { name: 'Edit notes', exact: true });
  await expect(stage).toBeDisabled();
  await notes.fill('Revised speaker note');
  await stage.click();
  const review = reader.getByTestId('glass-slides-review');
  await expect(review).toContainText('set notes');
  await expect(review).toContainText('Revised speaker note');
  await reader.getByRole('button', { name: 'Apply batch' }).click();
  await expectSavedEdit(page, { op: 'set_notes', part: 'ppt/slides/slide1.xml', text: 'Revised speaker note' });
  // Leaving the slide and returning re-reads the notes from the reopened deck.
  const thumbnails = reader.getByTestId('workbench-slide-thumbnail');
  await thumbnails.nth(1).click();
  await thumbnails.first().click();
  await expect(notes).toHaveValue('Revised speaker note');
});

test('GlassSlides adds speaker notes to a slide without a notes page', async ({ page }) => {
  await openDeck(page);
  const reader = page.getByTestId('glass-slides-reader');
  await reader.getByTestId('workbench-slide-thumbnail').nth(2).click();
  await reader.getByRole('tab', { name: 'View', exact: true }).click();
  await reader.getByTestId('glass-slides-toggle-notes').click();
  // Empty notes start collapsed.
  await reader.locator('summary', { hasText: 'Speaker notes' }).click();
  const notes = reader.getByLabel('Speaker notes', { exact: true });
  await expect(notes).toHaveValue('');
  await expect(notes).toBeEnabled();
  await notes.fill('Bridge talking points');
  await reader.getByRole('tab', { name: 'Home', exact: true }).click();
  await reader.getByRole('button', { name: 'Edit notes', exact: true }).click();
  const review = reader.getByTestId('glass-slides-review');
  await expect(review).toContainText('This slide has no notes page yet; saving adds one.');
  await reader.getByRole('button', { name: 'Apply batch' }).click();
  await expectSavedEdit(page, { op: 'set_notes', part: 'ppt/slides/slide3.xml', text: 'Bridge talking points' });
  // The reopened deck reads the notes back from the new notes page.
  await expect(notes).toHaveValue('Bridge talking points');
});

test('GlassSlides deletes the selected object into a verified version without it', async ({ page }) => {
  await openDeck(page);
  const reader = page.getByTestId('glass-slides-reader');
  const shapes = reader.getByTestId('glass-slides-shape');
  await expect(shapes).toHaveCount(2);
  const remove = reader.getByRole('button', { name: 'Delete object', exact: true });
  await expect(remove).toBeDisabled();
  await reader.getByRole('button', { name: 'Select Body text' }).click();
  await remove.click();
  await expect(reader.getByTestId('glass-slides-review')).toContainText('delete shape');
  await reader.getByRole('button', { name: 'Apply batch' }).click();
  await expectSavedEdit(page, { op: 'delete_shape', anchor: { part: 'ppt/slides/slide1.xml', shape_id: '3' } });
  // The reopened slide draws only its title.
  await expect(shapes).toHaveCount(1);
  await expect(reader.getByRole('button', { name: 'Select Title object' })).toBeVisible();
});

test('GlassSlides binds the slide to another deck layout as a verified version', async ({ page }) => {
  await openDeck(page);
  const reader = page.getByTestId('glass-slides-reader');
  await reader.getByRole('tab', { name: 'Layout', exact: true }).click();
  const menu = reader.getByTestId('glass-slides-layout-menu');
  // The menu renders in a portal outside the reader.
  const current = page.getByRole('menuitem', { name: 'Title and Content' });
  const other = page.getByRole('menuitem', { name: 'Title Only' });
  await menu.click();
  await expect(current).toHaveAttribute('aria-disabled', 'true');
  await other.click();
  const review = reader.getByTestId('glass-slides-review');
  await expect(review).toContainText('set layout');
  await expect(review).toContainText('Placeholders the Title Only layout has a slot for take its positions unless moved by hand. Any it has no slot for keep their position.');
  await reader.getByRole('button', { name: 'Apply batch' }).click();
  await expectSavedEdit(page, { op: 'set_layout', part: 'ppt/slides/slide1.xml', layout_part: 'ppt/slideLayouts/slideLayout2.xml' });
  // The receipt's remap names the placeholder Title Only has no slot for.
  await expect(page.getByTestId('glass-slides-verification')).toContainText(
    'The new layout has no slot for Body text. It keeps its position, and its text style now follows the slide master.');
  // The reopened slide reports the new layout as its current one.
  await menu.click();
  await expect(other).toHaveAttribute('aria-disabled', 'true');
  await expect(current).not.toHaveAttribute('aria-disabled', 'true');
});

test('GlassSlides resets the slide placeholders to their layout boxes as a verified version', async ({ page }) => {
  await openDeck(page);
  const reader = page.getByTestId('glass-slides-reader');
  await reader.getByRole('tab', { name: 'Layout', exact: true }).click();
  const reset = reader.getByTestId('glass-slides-reset-slide');
  await reset.click();
  const review = reader.getByTestId('glass-slides-review');
  await expect(review).toContainText('reset placeholders');
  await expect(review).toContainText("Placeholders that match this slide's layout drop their own position and follow the layout again. Text and its formatting stay as they are.");
  await reader.getByRole('button', { name: 'Apply batch' }).click();
  await expectSavedEdit(page, { op: 'reset_placeholders', part: 'ppt/slides/slide1.xml' });
  // The reopened placeholders follow the master, so nothing is left to reset.
  await expect(reset).toBeDisabled();
  await expect(reset).toHaveAttribute('title', 'No placeholder on this slide has a position of its own');
  await reader.getByRole('button', { name: 'Select Body text' }).click();
  await expect(reader.getByTestId('glass-slides-geometry-origin')).toHaveText('Inherited from the slide master');
});

test('GlassSlides deletes the open slide into a verified version without it', async ({ page }) => {
  await openDeck(page);
  const reader = page.getByTestId('glass-slides-reader');
  const thumbnails = reader.getByTestId('workbench-slide-thumbnail');
  await expect(thumbnails).toHaveCount(3);
  await thumbnails.nth(1).click();
  await reader.getByRole('button', { name: 'Delete slide', exact: true }).click();
  const review = reader.getByTestId('glass-slides-review');
  await expect(review).toContainText('delete slide');
  await expect(review).toContainText('Slide 2: Model drivers. Its speaker notes go with it');
  await reader.getByRole('button', { name: 'Apply batch' }).click();
  await expectSavedEdit(page, { op: 'delete_slide', part: 'ppt/slides/slide2.xml' });
  // The reopened deck lists the two remaining slides in their order.
  await expect(thumbnails).toHaveText(['1. Actual quarterly results', '2. Revenue bridge']);
});

test('GlassSlides moves the open slide up into a verified version and keeps it open', async ({ page }) => {
  await openDeck(page);
  const reader = page.getByTestId('glass-slides-reader');
  const thumbnails = reader.getByTestId('workbench-slide-thumbnail');
  const up = reader.getByRole('button', { name: 'Move slide up', exact: true });
  const down = reader.getByRole('button', { name: 'Move slide down', exact: true });
  // The first slide cannot move earlier; the last cannot move later.
  await expect(up).toBeDisabled();
  await expect(up).toHaveAttribute('title', 'This is already the first slide');
  await thumbnails.nth(2).click();
  await expect(down).toBeDisabled();
  await up.click();
  await expect(reader.getByTestId('glass-slides-review')).toContainText('Slide 3 moves to position 2.');
  await reader.getByRole('button', { name: 'Apply batch' }).click();
  await expectSavedEdit(page, { op: 'move_slide', part: 'ppt/slides/slide3.xml', after: 'ppt/slides/slide1.xml' });
  await expect(thumbnails).toHaveText(['1. Actual quarterly results', '2. Revenue bridge', '3. Model drivers']);
  // The moved slide stays the open one at its new position.
  await expect(thumbnails.nth(1)).toHaveAttribute('aria-selected', 'true');
});

test('GlassSlides moves the first slide down after the next slide and keeps it open', async ({ page }) => {
  await openDeck(page);
  const reader = page.getByTestId('glass-slides-reader');
  const thumbnails = reader.getByTestId('workbench-slide-thumbnail');
  await expect(thumbnails.first()).toHaveAttribute('aria-selected', 'true');
  await reader.getByRole('button', { name: 'Move slide down', exact: true }).click();
  await expect(reader.getByTestId('glass-slides-review')).toContainText('Slide 1 moves to position 2.');
  await reader.getByRole('button', { name: 'Apply batch' }).click();
  await expectSavedEdit(page, { op: 'move_slide', part: 'ppt/slides/slide1.xml', after: 'ppt/slides/slide2.xml' });
  await expect(thumbnails).toHaveText(['1. Model drivers', '2. Actual quarterly results', '3. Revenue bridge']);
  await expect(thumbnails.nth(1)).toHaveAttribute('aria-selected', 'true');
});

test('GlassSlides moves the second slide first without naming a slide before it', async ({ page }) => {
  await openDeck(page);
  const reader = page.getByTestId('glass-slides-reader');
  const thumbnails = reader.getByTestId('workbench-slide-thumbnail');
  await thumbnails.nth(1).click();
  await reader.getByRole('button', { name: 'Move slide up', exact: true }).click();
  await expect(reader.getByTestId('glass-slides-review')).toContainText('Slide 2 moves to position 1.');
  await reader.getByRole('button', { name: 'Apply batch' }).click();
  await expectSavedEdit(page, { op: 'move_slide', part: 'ppt/slides/slide2.xml' });
  await expect(thumbnails).toHaveText(['1. Model drivers', '2. Actual quarterly results', '3. Revenue bridge']);
  await expect(thumbnails.first()).toHaveAttribute('aria-selected', 'true');
});

test('GlassSlides inserts a slide from a deck layout after the open slide and opens it', async ({ page }) => {
  await openDeck(page);
  const reader = page.getByTestId('glass-slides-reader');
  const thumbnails = reader.getByTestId('workbench-slide-thumbnail');
  await reader.getByTestId('glass-slides-new-slide').click();
  // The layout menu renders in a portal outside the reader.
  await page.getByRole('menuitem', { name: 'Title Only' }).click();
  const review = reader.getByTestId('glass-slides-review');
  await expect(review).toContainText('insert slide');
  // The new slide gets no notes page; set_notes adds one when notes are saved.
  await expect(review).toContainText('A new slide from the Title Only layout becomes slide 2. Its placeholders take their boxes from the layout or its master.');
  await reader.getByRole('button', { name: 'Apply batch' }).click();
  await expectSavedEdit(page, { op: 'insert_slide', layout_part: 'ppt/slideLayouts/slideLayout2.xml', after: 'ppt/slides/slide1.xml' });
  // The reopened deck lists the new slide second, and it is the open one.
  await expect(thumbnails).toHaveCount(4);
  await expect(thumbnails.first()).toHaveText('1. Actual quarterly results');
  await expect(thumbnails.nth(2)).toHaveText('3. Model drivers');
  await expect(thumbnails.nth(1)).toHaveAttribute('aria-selected', 'true');
});

test('GlassSlides duplicates the open slide after itself and opens the copy', async ({ page }) => {
  await openDeck(page);
  const reader = page.getByTestId('glass-slides-reader');
  const thumbnails = reader.getByTestId('workbench-slide-thumbnail');
  await thumbnails.nth(1).click();
  await reader.getByRole('button', { name: 'Duplicate slide', exact: true }).click();
  const review = reader.getByTestId('glass-slides-review');
  await expect(review).toContainText('duplicate slide');
  await expect(review).toContainText('Slide 2: Model drivers is copied to slide 3, with its speaker notes. Pictures and the layout are shared, not copied.');
  await reader.getByRole('button', { name: 'Apply batch' }).click();
  await expectSavedEdit(page, { op: 'duplicate_slide', part: 'ppt/slides/slide2.xml', after: 'ppt/slides/slide2.xml' });
  await expect(thumbnails).toHaveText(['1. Actual quarterly results', '2. Model drivers', '3. Model drivers', '4. Revenue bridge']);
  await expect(thumbnails.nth(2)).toHaveAttribute('aria-selected', 'true');
});

test('GlassSlides adds a text box to the open slide and selects it in the reopened version', async ({ page }) => {
  await openDeck(page);
  const reader = page.getByTestId('glass-slides-reader');
  await reader.getByRole('tab', { name: 'Insert', exact: true }).click();
  const textBox = reader.getByTestId('glass-slides-insert-text-box');
  // An empty text box shows nothing, so the core refuses one; so does the ribbon.
  await expect(textBox).toBeDisabled();
  await expect(textBox).toHaveAttribute('title', 'Type the text for the new box first');
  await reader.getByLabel('New object text').fill('Source: company filings');
  await textBox.click();
  const review = reader.getByTestId('glass-slides-review');
  await expect(review).toContainText('insert text box');
  await expect(review).toContainText('A text box goes on top of slide 1 at x 216, y 162, width 288, height 81.');
  await expect(review).toContainText('Source: company filings');
  await reader.getByRole('button', { name: 'Apply batch' }).click();
  const rect = { x: 216, y: 162, width: 288, height: 81, rotation: 0 };
  await expectSavedEdit(page, { op: 'insert_text_box', part: 'ppt/slides/slide1.xml', rect, text: 'Source: company filings' });
  // The reopened slide draws the new object, and it is the selected one.
  await expect(reader.getByTestId('glass-slides-shape')).toHaveCount(3);
  await expect(reader.getByRole('button', { name: 'Select TextBox 5' })).toHaveClass(/ring-2/);
  await expect(reader.getByLabel('Selected shape text')).toHaveValue('Source: company filings');
});

test('GlassSlides adds an oval in a picked colour, or in the theme colour, to the open slide', async ({ page }) => {
  await openDeck(page);
  const reader = page.getByTestId('glass-slides-reader');
  await reader.getByTestId('workbench-slide-thumbnail').nth(1).click();
  await reader.getByRole('tab', { name: 'Insert', exact: true }).click();
  const colour = reader.getByLabel('New shape fill');
  await expect(colour).toBeDisabled();
  await reader.getByLabel('Theme fill').uncheck();
  await colour.fill('#00b050');
  await reader.getByTestId('glass-slides-insert-shape').click();
  // The shape menu renders in a portal outside the reader.
  await page.getByTestId('glass-slides-insert-shape-ellipse').click();
  await reader.getByLabel('Theme fill').check();
  await reader.getByTestId('glass-slides-insert-shape').click();
  await page.getByTestId('glass-slides-insert-shape-round_rect').click();
  const review = reader.getByTestId('glass-slides-review');
  await expect(review).toContainText('An oval filled #00b050 goes on top of slide 2');
  await expect(review).toContainText('A rounded rectangle filled with the theme\u2019s accent colour goes on top of slide 2');
  await reader.getByRole('button', { name: 'Apply batch' }).click();
  await expect(page.getByTestId('glass-slides-verification')).toBeVisible();
  const rect = { x: 216, y: 162, width: 288, height: 81, rotation: 0 };
  const calls = await getTauriCalls(page);
  expect((calls.find((call) => call.cmd === 'glass_slides_apply')?.args as { request: { transaction: { edits: unknown[] } } }).request.transaction.edits).toEqual([
    { op: 'insert_shape', part: 'ppt/slides/slide2.xml', rect, geometry: 'ellipse', fill: '#00b050' },
    { op: 'insert_shape', part: 'ppt/slides/slide2.xml', rect, geometry: 'round_rect' },
  ]);
  // Slide 2 stays open with the object added last selected.
  await expect(reader.getByTestId('workbench-slide-thumbnail').nth(1)).toHaveAttribute('aria-selected', 'true');
  await expect(reader.getByRole('button', { name: 'Select Oval 5' })).toBeVisible();
  await expect(reader.getByRole('button', { name: 'Select Rounded Rectangle 6' })).toHaveClass(/ring-2/);
});

test('GlassSlides stages an empty table from Insert > Table and types into a cell of the reopened one', async ({ page }) => {
  await openDeck(page);
  const reader = page.getByTestId('glass-slides-reader');
  await reader.getByRole('tab', { name: 'Insert', exact: true }).click();
  await reader.getByTestId('glass-slides-insert-table').click();
  // The popover renders in a portal outside the reader.
  const popover = page.getByTestId('glass-slides-insert-table-popover');
  const stageTable = popover.getByTestId('glass-slides-stage-table');
  await popover.getByLabel('Table rows').fill('0');
  await expect(stageTable).toBeDisabled();
  await expect(popover).toContainText('A table needs at least one row and one column');
  // Rows keep PowerPoint's new-row height, 29.2 pt: 13 fit the 405 pt slide.
  await popover.getByLabel('Table rows').fill('14');
  await expect(stageTable).toBeDisabled();
  await expect(popover).toContainText('At most 13 rows fit on this slide, each tall enough for a line of text');
  await popover.getByLabel('Table rows').fill('2');
  await popover.getByLabel('Table columns').fill('3');
  await stageTable.click();
  await expect(popover).toBeHidden();
  const review = reader.getByTestId('glass-slides-review');
  await expect(review).toContainText('insert table');
  await expect(review).toContainText('An empty table of 2 rows by 3 columns, header row on, goes on top of slide 1 at x 72, y 173.3, width 576, height 58.4.');
  await reader.getByRole('button', { name: 'Apply batch' }).click();
  const rect = { x: 72, y: 173.3, width: 576, height: 58.4, rotation: 0 };
  await expectSavedEdit(page, { op: 'insert_table', part: 'ppt/slides/slide1.xml', rect, rows: [['', '', ''], ['', '', '']], header: true });
  // The reopened slide draws the table, selected, with a pickable cell each.
  await expect(reader.getByRole('button', { name: 'Select Table 5' })).toHaveClass(/ring-2/);
  await expect(reader.getByTestId('glass-slides-table-cell')).toHaveCount(6);
  await reader.getByRole('button', { name: 'Select row 1, column 2 of Table 5' }).click();
  const text = reader.getByLabel('Selected shape text');
  await expect(text).toHaveValue('');
  await text.fill('FY25');
  await reader.getByRole('tab', { name: 'Home', exact: true }).click();
  await reader.getByRole('button', { name: 'Edit text', exact: true }).click();
  const staged = reader.getByTestId('glass-slides-staged-edit');
  await expect(staged).toHaveCount(1);
  await expect(staged).toContainText('Row 1, column 2');
  await expect(staged).toContainText('FY25');
});

test('GlassSlides stages a chart from pasted cells and redraws the reopened one from a new table', async ({ page }) => {
  await openDeck(page);
  const reader = page.getByTestId('glass-slides-reader');
  await reader.getByRole('tab', { name: 'Insert', exact: true }).click();
  // Nothing is selected, so there is no chart whose data to edit.
  const chartData = reader.getByTestId('glass-slides-chart-data');
  await expect(chartData).toBeDisabled();
  await expect(chartData).toHaveAttribute('title', 'Select a chart to edit its data');
  await reader.getByTestId('glass-slides-insert-chart').click();
  // The popover renders in a portal outside the reader, and never promises Edit Data.
  const popover = page.getByTestId('glass-slides-chart-popover');
  await expect(popover).toContainText("PowerPoint's Edit Data is unavailable");
  const table = popover.getByTestId('glass-slides-chart-table');
  await expect(table).toHaveValue('\tSeries 1\nCategory 1\t4.3\nCategory 2\t2.5\nCategory 3\t3.5');
  const stageChart = popover.getByTestId('glass-slides-stage-chart');
  await table.fill('\tFY24\tFY25\nNorth\t$120\t131');
  await expect(stageChart).toBeDisabled();
  await expect(popover.getByTestId('glass-slides-chart-refusal')).toContainText('Row 2, value 1 ($120) is not a number');
  // Cells as a spreadsheet copies them: tabs between, thousands separators in.
  await table.fill('\tFY24\tFY25\nNorth\t1,200\t1,310\nSouth\t950\t1,020');
  await popover.getByLabel('Chart title').fill('Revenue by region');
  await popover.getByLabel('Number format').fill('$#,##0');
  await stageChart.click();
  await expect(popover).toBeHidden();
  const review = reader.getByTestId('glass-slides-review');
  await expect(review).toContainText('insert chart');
  await expect(review).toContainText('A column chart of 2 series by 2 categories goes on top of slide 1 at x 144, y 81, width 432, height 243, drawn as shapes.');
  await reader.getByRole('button', { name: 'Apply batch' }).click();
  const chart = { kind: 'column', title: 'Revenue by region', categories: ['North', 'South'],
    series: [{ name: 'FY24', values: [1200, 950] }, { name: 'FY25', values: [1310, 1020] }], number_format: '$#,##0' };
  await expectSavedEdit(page, { op: 'insert_chart', part: 'ppt/slides/slide1.xml', rect: { x: 144, y: 81, width: 432, height: 243, rotation: 0 }, chart });
  // The reopened chart is selected; its table opens for editing as tab-separated cells.
  await expect(reader.getByRole('button', { name: 'Select Chart 5' })).toHaveClass(/ring-2/);
  await expect(reader.getByTestId('glass-slides-selection-kind')).toHaveText('column chart · 2 series by 2 categories');
  await chartData.click();
  await expect(table).toHaveValue('\tFY24\tFY25\nNorth\t1200\t1310\nSouth\t950\t1020');
  await expect(popover.getByLabel('Chart title')).toHaveValue('Revenue by region');
  await popover.getByTestId('glass-slides-chart-kind-pie').click();
  await expect(popover.getByTestId('glass-slides-chart-refusal')).toHaveText('A pie chart takes exactly one series');
  await table.fill('\tShare\nNorth\t60\nSouth\t40');
  await stageChart.click();
  await expect(review).toContainText('update chart data');
  await expect(review).toContainText('Redrawn in its box as a pie chart of 1 series by 2 categories from the new table.');
  await reader.getByRole('button', { name: 'Apply batch' }).click();
  await expect(reader.getByTestId('glass-slides-selection-kind')).toHaveText('pie chart · 1 series by 2 categories');
  const calls = await getTauriCalls(page);
  const applied = calls.filter((call) => call.cmd === 'glass_slides_apply').at(-1)?.args as { request: { transaction: { edits: unknown[] } } };
  expect(applied.request.transaction.edits).toEqual([{ op: 'update_chart_data', anchor: { part: 'ppt/slides/slide1.xml', shape_id: '5' },
    chart: { kind: 'pie', title: 'Revenue by region', categories: ['North', 'South'], series: [{ name: 'Share', values: [60, 40] }], number_format: '$#,##0' } }]);
});

test('GlassSlides selects an added object only when its slide is the one kept open', async ({ page }) => {
  await openDeck(page);
  const reader = page.getByTestId('glass-slides-reader');
  const thumbnails = reader.getByTestId('workbench-slide-thumbnail');
  // A text box on slide 2, then one on slide 1: both take shape id 5.
  await thumbnails.nth(1).click();
  await reader.getByRole('tab', { name: 'Insert', exact: true }).click();
  await reader.getByLabel('New object text').fill('Slide two note');
  await reader.getByTestId('glass-slides-insert-text-box').click();
  await thumbnails.first().click();
  await reader.getByLabel('New object text').fill('Slide one note');
  await reader.getByTestId('glass-slides-insert-text-box').click();
  // Moving slide 2 last keeps slide 2 open after the save.
  await thumbnails.nth(1).click();
  await reader.getByRole('tab', { name: 'Home', exact: true }).click();
  await reader.getByRole('button', { name: 'Move slide down', exact: true }).click();
  await reader.getByRole('button', { name: 'Apply batch' }).click();
  await expect(page.getByTestId('glass-slides-verification')).toBeVisible();
  await expect(thumbnails.nth(2)).toHaveAttribute('aria-selected', 'true');
  // Slide 2's own text box shares the id of the object added last, on
  // slide 1, and must not be selected in its place.
  const sameId = reader.getByRole('button', { name: 'Select TextBox 5' });
  await expect(sameId).toBeVisible();
  await expect(sameId).not.toHaveClass(/ring-2/);
});

test('GlassSlides inserts a described picture as its own verified change whose ledger row carries no bytes', async ({ page }) => {
  await openDeck(page);
  await mockTauriCommand(page, 'plugin:dialog|open', () => '/tmp/slides-project/quarterly-chart.png');
  const reader = page.getByTestId('glass-slides-reader');
  await reader.getByRole('tab', { name: 'Insert', exact: true }).click();
  const picture = reader.getByTestId('glass-slides-insert-picture');
  // A picture saves at once, so a staged batch must go first.
  await reader.getByLabel('New object text').fill('Staged note');
  await reader.getByTestId('glass-slides-insert-text-box').click();
  await expect(picture).toBeDisabled();
  await expect(picture).toHaveAttribute('title', 'Apply or discard the staged batch first');
  await reader.getByRole('button', { name: 'Discard all' }).click();
  await picture.click();
  // The popover renders in a portal outside the reader.
  const popover = page.getByTestId('glass-slides-insert-picture-popover');
  await expect(popover).toContainText('PNG or JPEG, up to 8 MiB');
  const insert = popover.getByRole('button', { name: 'Insert picture' });
  await expect(insert).toBeDisabled();
  await popover.getByTestId('glass-slides-choose-picture').click();
  const description = popover.getByRole('textbox', { name: 'Picture description' });
  await expect(description).toHaveValue('quarterly chart');
  await description.fill('   ');
  await expect(insert).toBeDisabled();
  await description.fill('Quarterly revenue by region');
  await insert.click();
  await expect(page.getByTestId('glass-slides-verification')).toBeVisible();
  await expect(popover).toBeHidden();
  const calls = await getTauriCalls(page);
  // The host is handed the file's path, never its bytes.
  expect(calls.find((call) => call.cmd === 'glass_slides_insert_image')?.args).toEqual({ request: {
    path: '/tmp/slides-project/board.pptx', base_revision: { byte_size: 2048, content_hash: 'slides-v1' },
    part: 'ppt/slides/slide1.xml', image_path: '/tmp/slides-project/quarterly-chart.png',
    alt_text: 'Quarterly revenue by region', save: 'working_version',
  } });
  const recorded = calls.map((call) => call.args.request as { eventType?: string; payload?: { transaction?: unknown } } | undefined)
    .find((request) => request?.eventType === 'workbench.slides_applied');
  expect(recorded?.payload?.transaction).toMatchObject({ edits: [{ op: 'insert_image', part: 'ppt/slides/slide1.xml', image: { bytes: [], alt_text: 'Quarterly revenue by region' } }] });
  // The reopened slide draws the picture, and it is the selected object.
  await expect(reader.getByTestId('glass-slides-shape')).toHaveCount(3);
  await expect(reader.getByRole('button', { name: 'Select Picture 5' })).toHaveClass(/ring-2/);
});

test('GlassSlides sends the selected object to the back as a verified version, offering only moves that change something', async ({ page }) => {
  await openDeck(page);
  const reader = page.getByTestId('glass-slides-reader');
  const arrange = reader.getByTestId('glass-slides-arrange');
  await expect(arrange).toBeDisabled();
  await expect(arrange).toHaveAttribute('title', 'Select an object to arrange');
  // Slide 1 stacks the title (2) under the body (3).
  await reader.getByRole('button', { name: 'Select Body text' }).click();
  await arrange.click();
  // The menu renders in a portal outside the reader.
  await expect(page.getByTestId('glass-slides-arrange-front')).toHaveAttribute('data-disabled', '');
  await expect(page.getByTestId('glass-slides-arrange-forward')).toHaveAttribute('data-disabled', '');
  await page.getByTestId('glass-slides-arrange-back').click();
  const review = reader.getByTestId('glass-slides-review');
  await expect(review).toContainText('set z order');
  await expect(review).toContainText('Moves behind every other object on the slide.');
  await reader.getByRole('button', { name: 'Apply batch' }).click();
  await expectSavedEdit(page, { op: 'set_z_order', anchor: { part: 'ppt/slides/slide1.xml', shape_id: '3' }, position: 'back' });
  // The reopened slide lists the body first, beneath the title.
  const shapes = reader.getByTestId('glass-slides-shape');
  await expect(shapes.first()).toHaveAttribute('aria-label', 'Select Body text');
  await expect(shapes.nth(1)).toHaveAttribute('aria-label', 'Select Title object');
});

/** Ask Workbench about the open deck and click the answer's citation. The
 * click takes the real handoff path (artifact import, pending citation
 * target, workspace), not a component prop. Workroom routes slides citations
 * to the output sidebar instead, so this is the path that reaches the deck.
 * A prompt containing "deleted" cites an object the deck no longer has. */
async function citeInWorkbench(page: Page, prompt: string, beforeCiting?: () => Promise<void>) {
  await openDeck(page);
  await beforeCiting?.();
  await mockTauriCommand(page, 'artifact_mode_import', ({ request }) => {
    const req = request as { kind: string; path: string };
    return { kind: req.kind, path: req.path, title: 'board.pptx', format: 'pptx', summary: 'Imported deck.', textPreview: '', spreadsheet: null, document: null, slides: null };
  });
  await mockTauriCommand(page, 'agent_start', ({ task, sessionId }) => {
    const assistantMessageId = String(task ?? '').includes('deleted') ? 'slides-citation-deleted' : 'slides-citation';
    setTimeout(() => {
      (window as unknown as { __TAURI_MOCK_EMIT__?: (event: string, payload: unknown) => void }).__TAURI_MOCK_EMIT__?.('agent:done', { sessionId, assistantMessageId, content: 'Price and volume drove the quarter [1].' });
    }, 0);
    return null;
  });
  await mockTauriCommand(page, 'conversation_list_citations', ({ request }) => {
    const id = (request as { assistantMessageId?: string } | undefined)?.assistantMessageId;
    if (id !== 'slides-citation' && id !== 'slides-citation-deleted') return [];
    return [{
      id: `${id}-1`, assistantMessageId: id, displayNumber: 1, sourceTitle: 'board.pptx',
      location: '/tmp/slides-project/board.pptx', passageText: 'Price and volume assumptions',
      metadata: { documentPart: 'ppt/slides/slide2.xml', shapeId: id === 'slides-citation-deleted' ? '99' : '3' },
    }];
  });
  const main = page.locator('main');
  await main.getByPlaceholder(/GlassWork can work natively in this document/i).fill(prompt);
  await main.getByRole('button', { name: 'Send to Workbench' }).click();
  await main.getByRole('button', { name: 'Show conversation history' }).click();
  await main.getByTestId('workmate-chat-transcript').getByRole('button', { name: '1', exact: true }).click();
  await main.getByRole('button', { name: 'Hide conversation history' }).click();
  return main.getByTestId('glass-slides-reader');
}

test('GlassSlides formats the selected object as one staged edit and reopens it bold, italic, coloured and centred', async ({ page }) => {
  await openDeck(page);
  const reader = page.getByTestId('glass-slides-reader');
  const bold = reader.getByTestId('glass-slides-bold');
  const center = reader.getByTestId('glass-slides-align-center');
  // Formatting needs a text object, and says so.
  await expect(bold).toBeDisabled();
  await expect(bold).toHaveAttribute('title', 'Select a text object with text to format');
  await reader.getByRole('button', { name: 'Select Body text' }).click();
  await expect(bold).toHaveAttribute('aria-pressed', 'false');
  await expect(reader.getByTestId('glass-slides-align-left')).toHaveAttribute('aria-pressed', 'true');
  await bold.click();
  await reader.getByTestId('glass-slides-italic').click();
  await reader.getByLabel('Text colour').fill('#c00000');
  await center.click();
  // Four changes to one object are one staged edit, and the ribbon shows it.
  const review = reader.getByTestId('glass-slides-review');
  await expect(reader.getByTestId('glass-slides-staged-edit')).toHaveCount(1);
  await expect(review).toContainText('set text format');
  await expect(review).toContainText('Bold, italic, colour #c00000, centred · All text runs and paragraphs.');
  await expect(bold).toHaveAttribute('aria-pressed', 'true');
  await expect(center).toHaveAttribute('aria-pressed', 'true');
  await reader.getByRole('button', { name: 'Apply batch' }).click();
  await expectSavedEdit(page, {
    op: 'set_text_format', anchor: { part: 'ppt/slides/slide1.xml', shape_id: '3' },
    bold: true, italic: true, color: '#c00000', alignment: 'center',
  });
  // The reopened deck reads the object back formatted, with nothing staged.
  await expect(review).toHaveCount(0);
  await expect(bold).toHaveAttribute('aria-pressed', 'true');
  await expect(reader.getByTestId('glass-slides-italic')).toHaveAttribute('aria-pressed', 'true');
  await expect(center).toHaveAttribute('aria-pressed', 'true');
  await expect(reader.getByLabel('Text colour')).toHaveValue('#c00000');
  // Turning bold off stages it; turning it back on leaves nothing to apply.
  await bold.click();
  await expect(review).toContainText('Not bold');
  await bold.click();
  await expect(review).toHaveCount(0);
});

test('A slides citation moves the open deck to the cited slide with the cited object selected', async ({ page }) => {
  const reader = await citeInWorkbench(page, 'What drove the quarter?');
  await expect(reader.getByTestId('workbench-slide-thumbnail').nth(1)).toHaveAttribute('aria-selected', 'true');
  await expect(reader.getByLabel('Selected shape text')).toHaveValue('Price and volume assumptions');
  await expect(reader.getByText('Layout placeholder body:1')).toBeVisible();
  await expect(reader.getByRole('alert')).toHaveCount(0);
  const resolve = (await getTauriCalls(page)).filter((call) => call.cmd === 'glass_slides_resolve_anchor');
  expect(resolve.at(-1)?.args).toEqual({ request: { path: '/tmp/slides-project/board.pptx', expected_revision: { byte_size: 2048, content_hash: 'slides-v1' }, anchor: { part: 'ppt/slides/slide2.xml', shape_id: '3' } } });
});

test('A citation resolving after the user moved leaves them there, and a reload does not follow it again', async ({ page }) => {
  const reader = await citeInWorkbench(page, 'What drove the quarter?', () => mockTauriCommand(page, 'glass_slides_resolve_anchor', ({ request }) => new Promise((resolve) => {
    const req = request as { anchor: unknown };
    (window as unknown as { __RELEASE_CITATION__?: () => void }).__RELEASE_CITATION__ = () => resolve({ slide_index: 1, anchor: req.anchor });
  })));
  const count = async (cmd: string) => (await getTauriCalls(page)).filter((call) => call.cmd === cmd).length;
  await expect.poll(() => count('glass_slides_resolve_anchor')).toBeGreaterThan(0);
  const thumbnails = reader.getByTestId('workbench-slide-thumbnail');
  await thumbnails.nth(2).click();
  await page.evaluate(() => (window as unknown as { __RELEASE_CITATION__: () => void }).__RELEASE_CITATION__());
  const resolves = await count('glass_slides_resolve_anchor');
  const renders = await count('glass_slides_render');
  await reader.getByRole('tab', { name: 'File' }).click();
  await reader.getByTestId('glass-slides-reload').click();
  // The reloaded descriptor's render runs in the same effect pass as the citation.
  await expect.poll(() => count('glass_slides_render')).toBeGreaterThan(renders);
  await expect(thumbnails.nth(2)).toHaveAttribute('aria-selected', 'true');
  await expect(reader.getByText('Select an object to inspect its text and geometry.')).toBeVisible();
  expect(await count('glass_slides_resolve_anchor')).toBe(resolves);
});

test('A citation to a deleted slide object says so instead of selecting something else', async ({ page }) => {
  const reader = await citeInWorkbench(page, 'Cite the deleted chart.');
  // The host resolves the anchor in the file; the refusal is the core's.
  await expect(reader.getByRole('alert')).toHaveText('The cited slide object could not be shown. No slide in this revision holds this object');
  await expect(reader.getByTestId('workbench-slide-thumbnail').first()).toHaveAttribute('aria-selected', 'true');
  await expect(reader.getByText('Select an object to inspect its text and geometry.')).toBeVisible();
});

test('GlassSlides keeps a check in the file, re-runs it after each edit, and removes it', async ({ page }) => {
  await openDeck(page);
  const reader = page.getByTestId('glass-slides-reader');
  await reader.getByRole('tab', { name: 'Review', exact: true }).click();
  await reader.getByTestId('glass-slides-toggle-checks').click();
  const checks = reader.getByTestId('glass-slides-checks');
  await expect(checks).toContainText('No checks yet.');
  // A title check applies to slides, never to one object.
  await reader.getByRole('button', { name: 'Select Body text' }).click();
  await reader.getByTestId('glass-slides-add-check').click();
  const popover = page.getByTestId('glass-slides-add-check-popover');
  await popover.getByRole('combobox', { name: 'Check kind' }).click();
  await page.getByRole('option', { name: 'Slides have titles', exact: true }).click();
  await popover.getByLabel('Check selected object').check();
  await expect(popover.getByTestId('glass-slides-stage-check')).toBeDisabled();
  await expect(popover).toContainText('A title check applies to slides, not one object');
  await popover.getByRole('combobox', { name: 'Check kind' }).click();
  await page.getByRole('option', { name: 'Text fits its box', exact: true }).click();
  await expect(popover).toContainText("Measured in the preview's bundled faces");
  await popover.getByTestId('glass-slides-stage-check').click();
  const review = reader.getByTestId('glass-slides-review');
  await expect(review).toContainText('add check');
  await expect(review).toContainText('Text fits its box · one object on slide 1. The file keeps it, and every later edit re-runs it.');
  await reader.getByRole('button', { name: 'Apply batch' }).click();
  const anchor = { part: 'ppt/slides/slide1.xml', shape_id: '3' };
  await expectSavedEdit(page, { op: 'add_assertion', assertion: { id: 'text-fits-1', scope: { kind: 'shapes', anchors: [anchor] }, predicate: { kind: 'text_fits' } } });
  // The reopened deck keeps the check, and the host runs it against the revision shown.
  const check = reader.getByTestId('glass-slides-check');
  await expect(check).toHaveCount(1);
  await expect(check.getByTestId('glass-slides-check-status')).toHaveText('Passes');
  await expect(check).toContainText('Measured in Carlito for Calibri; not checked in a browser engine.');
  const checked = (await getTauriCalls(page)).filter((call) => call.cmd === 'glass_slides_check_assertions');
  expect(checked.at(-1)?.args).toEqual({ request: { path: '/tmp/slides-project/board_v02.pptx', expected_revision: { byte_size: 2048, content_hash: 'slides-v2' } } });

  // Text that outgrows the box fails the check, and the failing object is one click away.
  await reader.getByLabel('Selected shape text').fill('Revenue rose on price and volume across every region, led by two contracts that closed early in the North.');
  await reader.getByRole('tab', { name: 'Home', exact: true }).click();
  await reader.getByRole('button', { name: 'Edit text', exact: true }).click();
  await reader.getByRole('button', { name: 'Apply batch' }).click();
  await expect(check.getByTestId('glass-slides-check-status')).toHaveText('Fails');
  await reader.getByRole('button', { name: 'Select Title object' }).click();
  await check.getByTestId('glass-slides-check-subject').click();
  await expect(reader.getByRole('button', { name: 'Select Body text' })).toHaveClass(/ring-2/);

  // Removing the check stages it like any edit, and the reopened deck has none.
  await check.getByRole('button', { name: 'Remove check text-fits-1' }).click();
  await expect(review).toContainText('remove check');
  await expect(review).toContainText('Text fits its box · one object on slide 1 stops being checked.');
  await reader.getByRole('button', { name: 'Apply batch' }).click();
  await expect(checks).toContainText('No checks yet.');
});
