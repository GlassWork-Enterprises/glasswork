import { describe, expect, it } from 'vitest';
import { createElement } from 'react';
import { renderToStaticMarkup } from 'react-dom/server';
import type { SlideShape, SlideTextColorSource, SlidesChartSpec, SlidesOperation, SlidesOracleReport, SlidesPdfExport } from '@/lib/ipc/glassSlides';
import {
  chartFromTable, chartTableText, checkLabel, checkPredicate, checkScope, CHECK_KINDS, commentByline, newCheckId, commentStateLabel, editBlocker, emptyTableRows, historyStepBlocker, layoutCheckSummary, newChartRect, newObjectRect, newTableRect, newTableRefusal, notesLockReason, pdfExportDetail, pdfExportSummary,
  SAMPLE_CHART_TABLE, slideSelectionLabel, slideTextFormat, stagedFor,
  stagedLabel, stagedTextFormat, stageSlidesEdit, stageTextFormat, tableCellBoxes, textFormatSummary, zOrderRefusal, type StagedSlidesEdit,
} from './slidesRibbonUtils';
import { SlidesReviewControls } from './SlidesRibbonControls';

/**
 * The ribbon's disabled-controls contract: every disabled control names its
 * reason, and reasons have a fixed precedence. Written for CI; the desktop
 * node_modules are not installed in every build sandbox.
 */
describe('editBlocker', () => {
  it('reports busy before anything else', () => {
    expect(editBlocker({ busy: true, status: 'changed', detail: 'Select a text object to edit' })).toBe('Working…');
  });

  it('reports an external change before selection state', () => {
    expect(editBlocker({ busy: false, status: 'changed', detail: 'Select a text object to edit' }))
      .toBe('The source changed outside GlassWork. Reload before editing.');
    expect(editBlocker({ busy: false, status: 'missing', detail: null }))
      .toBe('The source changed outside GlassWork. Reload before editing.');
  });

  it('falls through to the control-specific reason', () => {
    expect(editBlocker({ busy: false, status: 'unchanged', detail: 'Select a text object to edit' }))
      .toBe('Select a text object to edit');
  });

  it('is null when nothing blocks', () => {
    expect(editBlocker({ busy: false, status: 'unchanged', detail: null })).toBeNull();
    expect(editBlocker({ busy: false, status: 'unchanged' })).toBeNull();
  });
});

describe('notesLockReason', () => {
  it('is null for notes set_notes can write or add', () => {
    expect(notesLockReason({ notes_part: 'ppt/notesSlides/notesSlide1.xml', notes_editable: true })).toBeNull();
    expect(notesLockReason({ notes_part: null, notes_editable: true })).toBeNull();
  });

  it('says what existing notes hold, and that a deck without notes cannot take them', () => {
    expect(notesLockReason({ notes_part: 'ppt/notesSlides/notesSlide1.xml', notes_editable: false }))
      .toBe('These speaker notes hold content a plain-text rewrite would lose, such as links, fields or line breaks.');
    expect(notesLockReason({ notes_part: null, notes_editable: false }))
      .toBe('This deck cannot take speaker notes, so none can be added here.');
  });
});

describe('stageSlidesEdit for charts', () => {
  const chart: SlidesChartSpec = { kind: 'column', title: null, categories: ['a'], series: [{ name: 's', values: [1] }], number_format: null };
  const rect = { x: 0, y: 0, width: 200, height: 120, rotation: 0 };
  it('keeps each inserted chart and replaces a chart\u2019s staged data', () => {
    let batch: StagedSlidesEdit[] = [];
    batch = stageSlidesEdit(batch, { id: 1, op: { op: 'insert_chart', part: 'p', rect, chart } });
    batch = stageSlidesEdit(batch, { id: 2, op: { op: 'insert_chart', part: 'p', rect, chart } });
    const anchor = { part: 'p', shape_id: '6' };
    batch = stageSlidesEdit(batch, { id: 3, op: { op: 'update_chart_data', anchor, chart } });
    batch = stageSlidesEdit(batch, { id: 4, op: { op: 'update_chart_data', anchor, chart: { ...chart, kind: 'pie' } } });
    expect(batch.map((item) => item.id)).toEqual([1, 2, 4]);
  });
});

describe('stageSlidesEdit', () => {
  const title = { part: 'ppt/slides/slide1.xml', shape_id: '2' };
  const body = { part: 'ppt/slides/slide1.xml', shape_id: '3' };
  const rect = { x: 36, y: 24, width: 648, height: 72, rotation: 0 };
  const stage = (ops: SlidesOperation[]) => ops.reduce<StagedSlidesEdit[]>((batch, op, index) => stageSlidesEdit(batch, { id: index + 1, op }), []);

  it('keeps distinct edits in staging order', () => {
    const batch = stage([
      { op: 'set_text', anchor: title, text: 'A' },
      { op: 'delete_shape', anchor: body },
      { op: 'set_font_size', anchor: title, font_size: 30 },
    ]);
    expect(batch.map((item) => [item.id, item.op.op])).toEqual([[1, 'set_text'], [2, 'delete_shape'], [3, 'set_font_size']]);
  });

  it('replaces a restaged edit to the same object or slide in place', () => {
    const batch = stage([
      { op: 'set_text', anchor: title, text: 'A' },
      { op: 'set_notes', part: 'ppt/slides/slide1.xml', text: 'First' },
      { op: 'set_text', anchor: title, text: 'B' },
      { op: 'set_notes', part: 'ppt/slides/slide1.xml', text: 'Second' },
    ]);
    expect(batch).toEqual([
      { id: 3, op: { op: 'set_text', anchor: title, text: 'B' } },
      { id: 4, op: { op: 'set_notes', part: 'ppt/slides/slide1.xml', text: 'Second' } },
    ]);
  });

  it('keeps every added slide as its own edit', () => {
    const insert: SlidesOperation = { op: 'insert_slide', layout_part: 'ppt/slideLayouts/slideLayout1.xml', after: 'ppt/slides/slide1.xml' };
    expect(stage([insert, insert, { op: 'duplicate_slide', part: 'ppt/slides/slide1.xml' }, { op: 'duplicate_slide', part: 'ppt/slides/slide1.xml' }])).toHaveLength(4);
  });

  it('keeps every added object as its own edit, even on the same slide', () => {
    const box = newObjectRect(720, 405);
    const textBox: SlidesOperation = { op: 'insert_text_box', part: 'ppt/slides/slide1.xml', rect: box, text: 'Note' };
    const shape: SlidesOperation = { op: 'insert_shape', part: 'ppt/slides/slide1.xml', rect: box, geometry: 'ellipse' };
    expect(stage([textBox, textBox, shape, shape])).toHaveLength(4);
    const table: SlidesOperation = { op: 'insert_table', part: 'ppt/slides/slide1.xml', rect: box, rows: [['']], header: true };
    expect(stage([table, table])).toHaveLength(2);
  });

  it('keeps one edit per table cell, replacing a restaged cell in place', () => {
    const cell = (row: number, column: number, text: string): SlidesOperation => ({ op: 'set_table_cell_text', anchor: body, row, column, text });
    const batch = stage([cell(0, 0, 'A'), cell(0, 1, 'B'), cell(1, 0, 'C'), cell(0, 1, 'D')]);
    expect(batch.map(({ id, op }) => [id, op.op === 'set_table_cell_text' && op.text])).toEqual([[1, 'A'], [4, 'D'], [3, 'C']]);
    expect(stagedLabel(batch[0].op)).toBe('set table cell text');
  });

  it('finds the geometry edit staged for an object so the next field builds on it', () => {
    const batch = stage([{ op: 'set_geometry', anchor: title, rect: { ...rect, x: 50 } }, { op: 'set_text', anchor: body, text: 'C' }]);
    expect(stagedFor(batch, 'set_geometry', title)?.rect.x).toBe(50);
    expect(stagedFor(batch, 'set_geometry', body)).toBeNull();
    expect(stagedLabel(batch[0].op)).toBe('set geometry');
  });
});

describe('tableCellBoxes', () => {
  const cell = (merged: boolean, grid_span = 1, row_span = 1) => ({ merged, grid_span, row_span });
  const table = (rows: Array<ReturnType<typeof cell>[]>) => ({
    rect: { x: 36, y: 100, width: 300, height: 90, rotation: 0 },
    table: { columns: [100, 80, 120], rows: rows.map((cells, index) => ({ height: [20, 30, 40][index], cells })) },
  }) as unknown as SlideShape;

  it('places each unmerged cell from the frame corner by stored widths and heights, merged ones covering their spans', () => {
    const boxes = tableCellBoxes(table([
      [cell(false, 2), cell(true), cell(false)],
      [cell(false), cell(false), cell(false, 1, 2)],
      [cell(false), cell(false), cell(true)],
    ]));
    expect(boxes.map(({ row, column }) => [row, column])).toEqual([[0, 0], [0, 2], [1, 0], [1, 1], [1, 2], [2, 0], [2, 1]]);
    expect(boxes[0].rect).toEqual({ x: 36, y: 100, width: 180, height: 20, rotation: 0 });
    expect(boxes[4].rect).toEqual({ x: 216, y: 120, width: 120, height: 70, rotation: 0 });
    expect(boxes[6].rect).toEqual({ x: 136, y: 150, width: 80, height: 40, rotation: 0 });
  });

  it('is empty for an object that is not a table', () => {
    expect(tableCellBoxes({ rect: { x: 0, y: 0, width: 10, height: 10, rotation: 0 }, table: null } as unknown as SlideShape)).toEqual([]);
  });
});

describe('newObjectRect', () => {
  it('centres a box on the slide, in points', () => {
    expect(newObjectRect(720, 405)).toEqual({ x: 216, y: 162, width: 288, height: 81, rotation: 0 });
    expect(newObjectRect(960, 540)).toEqual({ x: 288, y: 216, width: 384, height: 108, rotation: 0 });
  });
});

describe('Insert > Table', () => {
  it('centres a table four fifths as wide, each row PowerPoint\'s new-row height', () => {
    expect(newTableRect(720, 405, 3)).toEqual({ x: 72, y: 158.7, width: 576, height: 87.6, rotation: 0 });
  });
  it('never squeezes a row below the new-row height, which an empty row needs', () => {
    expect(newTableRect(720, 405, 13)).toEqual({ x: 72, y: 12.7, width: 576, height: 379.6, rotation: 0 });
  });
  it('stages empty cells, rows by columns', () => {
    expect(emptyTableRows(2, 3)).toEqual([['', '', ''], ['', '', '']]);
  });
  it('refuses sizes the core would refuse', () => {
    expect(newTableRefusal(3, 3, 10000, 405)).toBeNull();
    expect(newTableRefusal(10, 1000, 10000, 405)).toBeNull();
    expect(newTableRefusal(0, 3, 10000, 405)).toBe('A table needs at least one row and one column');
    expect(newTableRefusal(2.5, 3, 10000, 405)).toBe('A table needs at least one row and one column');
    expect(newTableRefusal(Number(''), 3, 10000, 405)).toBe('A table needs at least one row and one column');
    expect(newTableRefusal(11, 1000, 10000, 405)).toBe('A table may have at most 10000 cells');
  });
  it('refuses rows that would run off the slide at the new-row height, naming the most that fit', () => {
    expect(newTableRefusal(13, 3, 10000, 405)).toBeNull();
    expect(newTableRefusal(14, 3, 10000, 405)).toBe('At most 13 rows fit on this slide, each tall enough for a line of text');
    expect(newTableRefusal(18, 3, 10000, 540)).toBeNull();
    expect(newTableRefusal(19, 3, 10000, 540)).toBe('At most 18 rows fit on this slide, each tall enough for a line of text');
    // Exactly 21 rows' height holds 21 rows, though 21 * 29.2 rounds below 613.2.
    expect(newTableRefusal(21, 3, 10000, 21 * 29.2)).toBeNull();
  });
});

describe('historyStepBlocker', () => {
  const base = { busy: false, status: 'unchanged', staged: 0, available: true, step: 'undo' as const };
  it('steps only applied batches, never staged edits', () => {
    expect(historyStepBlocker({ ...base, staged: 2 })).toBe('Apply or discard the staged batch first');
  });
  it('says when nothing was applied in this session, or nothing is left', () => {
    expect(historyStepBlocker({ ...base, available: null })).toBe('Nothing has been applied in this editing session');
    expect(historyStepBlocker({ ...base, available: false })).toBe('Nothing left to undo');
    expect(historyStepBlocker({ ...base, available: false, step: 'redo' })).toBe('Nothing to redo');
    expect(historyStepBlocker(base)).toBeNull();
  });
  it('keeps the shared precedence', () => {
    expect(historyStepBlocker({ ...base, busy: true, staged: 2 })).toBe('Working…');
    expect(historyStepBlocker({ ...base, status: 'changed' })).toBe('The source changed outside GlassWork. Reload before editing.');
  });
});

describe('zOrderRefusal', () => {
  it('refuses a move to where the object already is, and needs a selection', () => {
    expect(zOrderRefusal('front', 3, 4)).toBe('Already in front of every other object');
    expect(zOrderRefusal('forward', 3, 4)).toBe('Already in front of every other object');
    expect(zOrderRefusal('back', 0, 4)).toBe('Already behind every other object');
    expect(zOrderRefusal('backward', 0, 4)).toBe('Already behind every other object');
    expect(zOrderRefusal('front', -1, 4)).toBe('Select an object to arrange');
  });

  it('allows every move from the middle, and the opposite moves from either end', () => {
    for (const position of ['front', 'forward', 'backward', 'back'] as const) expect(zOrderRefusal(position, 1, 4)).toBeNull();
    expect(zOrderRefusal('back', 3, 4)).toBeNull();
    expect(zOrderRefusal('front', 0, 4)).toBeNull();
  });

  it('restages a move for the same object in place', () => {
    const anchor = { part: 'ppt/slides/slide1.xml', shape_id: '3' };
    const batch = [
      { op: 'set_z_order', anchor, position: 'front' },
      { op: 'set_z_order', anchor, position: 'back' },
    ].reduce<StagedSlidesEdit[]>((staged, op, index) => stageSlidesEdit(staged, { id: index + 1, op: op as SlidesOperation }), []);
    expect(batch.map((item) => [item.id, item.op])).toEqual([[2, { op: 'set_z_order', anchor, position: 'back' }]]);
  });
});

describe('text format', () => {
  const anchor = { part: 'ppt/slides/slide1.xml', shape_id: '3' };
  const run = (weight: number, italic: boolean, color: string, color_source: SlideTextColorSource = 'run') => ({
    text: 'x', family: 'Carlito', source_family: 'Calibri', size: 18, size_source: 'run' as const, weight, italic, color,
    color_source, letter_spacing: 0, word_spacing: 0, line_height: 21.6, hyperlink: null,
  });
  const shape = (paragraphs: Array<{ alignment: string; runs: ReturnType<typeof run>[] }>) =>
    ({ anchor, paragraphs } as unknown as SlideShape);

  it('reads a value only when the whole object shares it', () => {
    expect(slideTextFormat(shape([{ alignment: 'ctr', runs: [run(700, true, '#1F4E79'), run(700, true, '#1f4e79')] }])))
      .toEqual({ bold: true, italic: true, color: '#1f4e79', alignment: 'center' });
    expect(slideTextFormat(shape([
      { alignment: 'l', runs: [run(700, false, '#111827')] },
      { alignment: 'r', runs: [run(400, false, '#C00000')] },
    ]))).toEqual({ bold: null, italic: false, color: null, alignment: null });
    // Inter's bold is 600, still bold; distributed text has no button.
    expect(slideTextFormat(shape([{ alignment: 'dist', runs: [run(600, false, '#111827')] }])))
      .toEqual({ bold: true, italic: false, color: '#111827', alignment: null });
    // An inherited colour is the object's; an unresolved one is unknown, not the stand-in.
    expect(slideTextFormat(shape([{ alignment: 'l', runs: [run(400, false, '#FFFFFF', 'style')] }])).color).toBe('#ffffff');
    expect(slideTextFormat(shape([{ alignment: 'l', runs: [run(400, false, '#111827', 'unresolved')] }])).color).toBeNull();
  });

  it('merges changes to one object into its one staged edit', () => {
    const current = { bold: false, italic: false, color: '#111827', alignment: 'left' as const };
    let batch: StagedSlidesEdit[] = [{ id: 1, op: { op: 'set_text', anchor, text: 'A' } }];
    batch = stageTextFormat(batch, 2, current, anchor, { bold: true });
    batch = stageTextFormat(batch, 3, current, anchor, { italic: true });
    batch = stageTextFormat(batch, 4, current, anchor, { alignment: 'justify', color: '#c00000' });
    expect(batch.map((item) => item.op)).toEqual([
      { op: 'set_text', anchor, text: 'A' },
      { op: 'set_text_format', anchor, bold: true, italic: true, color: '#c00000', alignment: 'justify' },
    ]);
    expect(stagedTextFormat(current, stagedFor(batch, 'set_text_format', anchor)))
      .toEqual({ bold: true, italic: true, color: '#c00000', alignment: 'justify' });
    expect(textFormatSummary({ bold: true, italic: false, color: '#c00000', alignment: 'center' }))
      .toBe('Bold, not italic, colour #c00000, centred');
  });

  it('drops a value set back to what the object shows, and the edit when nothing is left', () => {
    const current = { bold: false, italic: null, color: '#111827', alignment: 'left' as const };
    let batch = stageTextFormat([], 1, current, anchor, { bold: true, alignment: 'center' });
    batch = stageTextFormat(batch, 2, current, anchor, { bold: false });
    expect(batch.map((item) => item.op)).toEqual([{ op: 'set_text_format', anchor, alignment: 'center' }]);
    // A mixed value is never what the object shows, so either choice stays.
    batch = stageTextFormat(batch, 3, current, anchor, { italic: false });
    expect(stagedFor(batch, 'set_text_format', anchor)).toEqual({ op: 'set_text_format', anchor, alignment: 'center', italic: false });
    batch = stageTextFormat(batch, 4, current, anchor, { alignment: 'left' });
    batch = stageTextFormat(batch, 5, { ...current, italic: false }, anchor, {});
    expect(batch).toEqual([]);
    // A colour stays even when it matches: an inherited colour reads as the fallback.
    expect(stageTextFormat([], 6, current, anchor, { color: '#111827' }).map((item) => item.op))
      .toEqual([{ op: 'set_text_format', anchor, color: '#111827' }]);
  });
});

describe('slideSelectionLabel', () => {
  const member = { kind: 'shape', placeholder: null, members: [] } as unknown as SlideShape;
  it('names a group by the read-only objects it holds', () => {
    expect(slideSelectionLabel({ kind: 'group', placeholder: null, members: [member, member, member], chart: null }, null)).toBe('group · 3 read-only objects');
    expect(slideSelectionLabel({ kind: 'group', placeholder: null, members: [member], chart: null }, null)).toBe('group · 1 read-only object');
  });

  it('names a placeholder by its slot, a table cell by its row and column, and anything else by its kind', () => {
    expect(slideSelectionLabel({ kind: 'text', placeholder: 'title:0', members: [], chart: null }, null)).toBe('Layout placeholder title:0');
    expect(slideSelectionLabel({ kind: 'table', placeholder: null, members: [], chart: null }, { row: 1, column: 0 })).toBe('table · row 2, column 1');
    expect(slideSelectionLabel({ kind: 'image', placeholder: null, members: [], chart: null }, null)).toBe('image');
  });

  it('names a chart by its kind and size', () => {
    const chart: SlidesChartSpec = { kind: 'pie', title: null, categories: ['a', 'b'], series: [{ name: 's', values: [1, 2] }], number_format: null };
    expect(slideSelectionLabel({ kind: 'chart', placeholder: null, members: [member], chart }, null)).toBe('pie chart · 1 series by 2 categories');
  });
});

describe('Insert > Chart', () => {
  const limits = { max_chart_series: 12, max_chart_points: 200, max_chart_label_chars: 100, max_chart_value: 1e15 };
  const table = (text: string, kind: SlidesChartSpec['kind'] = 'column', title = '', format = '') => chartFromTable(text, kind, title, format, limits);

  it('reads cells pasted from a spreadsheet: series across the first row, categories down the first column', () => {
    expect(table('\tFY24\tFY25\r\nNorth\t1,200.5\t-3\nSouth\t98\t1e3\n\n', 'column', ' Revenue ', '$#,##0')).toEqual({ chart: {
      kind: 'column', title: 'Revenue', categories: ['North', 'South'],
      series: [{ name: 'FY24', values: [1200.5, 98] }, { name: 'FY25', values: [-3, 1000] }], number_format: '$#,##0' } });
    // Without a tab, commas separate cells, so no value carries a separator.
    expect(table(',Share\nNorth,60\nSouth,40', 'pie')).toEqual({ chart: {
      kind: 'pie', title: null, categories: ['North', 'South'], series: [{ name: 'Share', values: [60, 40] }], number_format: null } });
    expect(table(SAMPLE_CHART_TABLE)).toHaveProperty('chart.series.0.values', [4.3, 2.5, 3.5]);
  });

  it('refuses what the core would refuse, saying why', () => {
    const refusal = (result: ReturnType<typeof table>) => ('refusal' in result ? result.refusal : null);
    expect(refusal(table('\tA'))).toBe('Give a header row of series names and at least one category row');
    expect(refusal(table('x\nNorth\t1'))).toContain('1 to 12 series');
    expect(refusal(table('\tA\tB\nNorth\t1'))).toBe('Row 2 has 1 values for 2 series');
    expect(refusal(table('\tA\nNorth\t$1'))).toContain('Row 2, value 1 ($1) is not a number');
    expect(refusal(table('\tA\nNorth\t'))).toContain('(empty) is not a number');
    expect(refusal(table('\tA\nNorth\t2e15'))).toContain('is not a number');
    expect(refusal(table('\tA\nNorth\t1', 'line'))).toBe('A line chart needs at least two categories');
    expect(refusal(table('\tA\tB\nNorth\t1\t2', 'pie'))).toBe('A pie chart takes exactly one series');
    expect(refusal(table('\tA\nNorth\t0\nSouth\t0', 'pie'))).toContain('must not be negative');
    expect(refusal(table(`\t${'x'.repeat(101)}\nNorth\t1`))).toContain('at most 100 characters');
    expect(refusal(table(`\tA\n${Array.from({ length: 201 }, (_, index) => `c${index}\t1`).join('\n')}`))).toContain('at most 200 categories');
  });

  it('writes a chart back as the table it reads', () => {
    const chart: SlidesChartSpec = { kind: 'bar', title: 'T', categories: ['North', 'South'],
      series: [{ name: 'FY24', values: [1.5, 2] }, { name: 'FY25', values: [3, -4] }], number_format: '0%' };
    expect(chartTableText(chart)).toBe('\tFY24\tFY25\nNorth\t1.5\t3\nSouth\t2\t-4');
    expect(table(chartTableText(chart), 'bar', 'T', '0%')).toEqual({ chart });
  });

  it('centres a new chart at three fifths of the slide, never below the core minimum', () => {
    expect(newChartRect(720, 405, 144, 108)).toEqual({ x: 144, y: 81, width: 432, height: 243, rotation: 0 });
    expect(newChartRect(200, 150, 144, 108)).toEqual({ x: 28, y: 21, width: 144, height: 108, rotation: 0 });
  });
});

describe('comment labels', () => {
  it('shows the stored date-time to the minute, unconverted', () => {
    expect(commentByline({ author: 'Ada Reviewer', created: '2026-09-28T10:15:30.000000000' })).toBe('Ada Reviewer · 2026-09-28 10:15');
    expect(commentByline({ author: 'Ada Reviewer', created: '2026-09-29T09:30:00.000-05:00' })).toBe('Ada Reviewer · 2026-09-29 09:30');
  });

  it('names an unknown author and leaves out a missing date', () => {
    expect(commentByline({ author: null, created: null })).toBe('Unknown author');
  });

  it('labels only resolved and closed threads', () => {
    expect(commentStateLabel({ status: 'resolved' })).toBe('Resolved');
    expect(commentStateLabel({ status: 'closed' })).toBe('Closed');
    expect(commentStateLabel({ status: 'active' })).toBeNull();
    expect(commentStateLabel({ status: null })).toBeNull();
  });
});

describe('Review > Checks', () => {
  const limits = { max_assertion_values: 2, max_assertion_name_chars: 8, max_slide_edge_points: 10000 };
  const slides = [{ part: 'ppt/slides/slide1.xml' }, { part: 'ppt/slides/slide2.xml' }];
  const anchor = { part: 'ppt/slides/slide2.xml', shape_id: '4' };

  it('never offers linked figures, which nothing can check yet', () => {
    expect(CHECK_KINDS.map(({ kind }) => kind)).not.toContain('linked_figure_resolves');
  });

  it('builds each predicate and refuses what the core would refuse, saying why', () => {
    expect(checkPredicate('text_fits', '', limits)).toEqual({ predicate: { kind: 'text_fits' } });
    expect(checkPredicate('within_safe_margin', '36', limits)).toEqual({ predicate: { kind: 'within_safe_margin', inset_pt: 36 } });
    for (const margin of ['', '-1', '5000.5', 'wide']) {
      expect(checkPredicate('within_safe_margin', margin, limits)).toEqual({ refusal: 'Give a margin from 0 to 5000 points' });
    }
    expect(checkPredicate('fonts_within', ' Calibri , Arial ', limits)).toEqual({ predicate: { kind: 'fonts_within', families: ['Calibri', 'Arial'] } });
    expect(checkPredicate('fonts_within', 'Calibri, calibri', limits)).toEqual({ refusal: 'One of the typefaces is listed twice' });
    expect(checkPredicate('fonts_within', 'A, B, C', limits)).toEqual({ refusal: 'List 1 to 2 typefaces, separated by commas' });
    expect(checkPredicate('fonts_within', 'Very long typeface', limits)).toEqual({ refusal: 'Typeface names have at most 8 characters' });
    expect(checkPredicate('colors_within', '#1f4e79', limits)).toEqual({ predicate: { kind: 'colors_within', colors: ['#1f4e79'] } });
    expect(checkPredicate('colors_within', 'navy', limits)).toEqual({ refusal: 'navy is not a #RRGGBB colour' });
  });

  it('scopes a check to the deck, the slide or the selected object, and a title check to slides only', () => {
    expect(checkScope('text_fits', 'deck', undefined, undefined)).toEqual({ scope: { kind: 'deck' } });
    expect(checkScope('text_fits', 'slide', slides[1], undefined)).toEqual({ scope: { kind: 'slides', parts: ['ppt/slides/slide2.xml'] } });
    expect(checkScope('text_fits', 'object', slides[1], { anchor })).toEqual({ scope: { kind: 'shapes', anchors: [anchor] } });
    expect(checkScope('text_fits', 'object', slides[1], undefined)).toEqual({ refusal: 'Select an object on the slide first' });
    expect(checkScope('has_title', 'object', slides[1], { anchor })).toEqual({ refusal: 'A title check applies to slides, not one object' });
  });

  it('takes the first id no stored or staged check has', () => {
    expect(newCheckId('text_fits', [])).toBe('text-fits-1');
    expect(newCheckId('text_fits', ['text-fits-1', 'text-fits-3'])).toBe('text-fits-2');
  });

  it('names what a check asserts and where', () => {
    expect(checkLabel({ id: 'a', scope: { kind: 'deck' }, predicate: { kind: 'within_safe_margin', inset_pt: 36 } }, slides))
      .toBe('Inside a safe margin (36 pt) · whole deck');
    expect(checkLabel({ id: 'a', scope: { kind: 'slides', parts: ['ppt/slides/slide2.xml', 'ppt/slides/slide9.xml'] }, predicate: { kind: 'has_title' } }, slides))
      .toBe('Slides have titles · slide 2, a removed slide');
    expect(checkLabel({ id: 'a', scope: { kind: 'shapes', anchors: [anchor] }, predicate: { kind: 'fonts_within', families: ['Calibri'] } }, slides))
      .toBe('Only these typefaces (Calibri) · one object on slide 2');
    expect(checkLabel({ id: 'a', scope: { kind: 'deck' }, predicate: { kind: 'linked_figure_resolves' } }, slides))
      .toBe('Linked figures resolve · whole deck');
  });

  it('restages a check with the same id in place, and labels check edits as checks', () => {
    const add = (id: number, inset: number): StagedSlidesEdit => ({ id, op: { op: 'add_assertion', assertion: { id: 'margin-1', scope: { kind: 'deck' }, predicate: { kind: 'within_safe_margin', inset_pt: inset } } } });
    const batch = stageSlidesEdit(stageSlidesEdit([], add(1, 18)), add(2, 36));
    expect(batch).toEqual([add(2, 36)]);
    expect(stagedLabel(batch[0].op)).toBe('add check');
    expect(stagedLabel({ op: 'remove_assertion', id: 'margin-1' })).toBe('remove check');
  });
});

describe('layoutCheckSummary', () => {
  const report = (status: SlidesOracleReport['status'], deltas: number[], detail = 'Chromium laid out the lines'): SlidesOracleReport => ({
    status, detail, slide_index: 0, chromium_revision: 1585606, chromium_source: status === 'stale' ? null : 'pinned-download', tolerance_pt: 0.5,
    lines_compared: deltas.length, objects_skipped: 0, deltas: deltas.map((delta, line) => ({ shape_id: '2', line, core_width: 100, browser_width: 100 + delta, delta })),
  });

  it('counts the lines Chromium agrees on and names the widest difference', () => {
    expect(layoutCheckSummary(report('agree', [0.012, -0.2]))).toBe('Chromium agrees: 2 lines within 0.5 pt (widest 0.20 pt)');
    expect(layoutCheckSummary(report('agree', [0.004]))).toBe('Chromium agrees: 1 line within 0.5 pt (widest 0.00 pt)');
  });

  it('counts only the lines past the tolerance as disagreeing', () => {
    expect(layoutCheckSummary(report('disagree', [0.1, -0.75, 1.5]))).toBe('Chromium disagrees: 2 of 3 lines off by more than 0.5 pt (widest 1.50 pt)');
  });

  it('reads stale as not checked with the host reason, never as agreement', () => {
    const reason = 'Not checked in a browser engine: Chromium revision 1585606 is not installed.';
    expect(layoutCheckSummary(report('stale', [], reason))).toBe(reason);
    expect(layoutCheckSummary(report('stale', [], 'Slide 2 has no text whose fit the preview measures'))).toBe('Not checked: Slide 2 has no text whose fit the preview measures');
  });
});

describe('pdfExportSummary', () => {
  const check = (status: SlidesOracleReport['status']): SlidesOracleReport => ({
    status, detail: '', slide_index: 0, chromium_revision: 1585606, chromium_source: 'pinned-download', tolerance_pt: 0.5, lines_compared: 0, objects_skipped: 0, deltas: [],
  });
  const result = (path: string, pages: number, gaps: number, checks: SlidesOracleReport['status'][]): SlidesPdfExport => ({
    path, source_path: path.replace(/\.pdf$/, '.pptx'), source_revision: { byte_size: 1, content_hash: 'h' }, fidelity: 'glassslides_preview',
    chromium_revision: 1585606, chromium_source: 'pinned-download', page_width_pt: 720, page_height_pt: 405, preview_warnings: [], overflowing_text: [],
    gaps: Array.from({ length: gaps }, (_, index) => ({ slide_index: index, shape_id: '2', name: 'Diagram 1', kind: 'retained_box' as const, opaque_kind: 'smart_art' as const })),
    layout_checks: checks.map(check), verification: { pages, max_page_size_delta_pt: 0.12, page_size_tolerance_pt: 0.5, pages_with_text: pages },
  });

  it('names the file written, the deck printed, its pages, the gaps it kept and the slides Chromium compared', () => {
    expect(pdfExportSummary(result('/decks/board.pdf', 3, 0, ['agree', 'stale', 'agree'])))
      .toBe('Saved board.pdf from board.pptx: 3 pages, no gaps; Chromium layout agrees on 2 of 3 slides, the rest had no measured text');
    expect(pdfExportSummary(result('C:\\decks\\board_v02.pdf', 1, 1, ['stale'])))
      .toBe('Saved board_v02.pdf from board_v02.pptx: 1 page, 1 gap listed; Chromium layout agrees on 0 of 1 slides, the rest had no measured text');
    expect(pdfExportSummary(result('/decks/board.pdf', 2, 2, ['agree', 'agree']))).toContain('2 gaps listed');
    // A repeat print takes the next free name, which can be a later deck version's: the summary names the deck printed.
    expect(pdfExportSummary({ ...result('/decks/board_v03.pdf', 1, 0, ['agree']), source_path: '/decks/board_v02.pptx' }))
      .toMatch(/^Saved board_v03\.pdf from board_v02\.pptx: /);
  });

  it('counts the overflowing text and the preview warnings and lists each, with every allowed gap, in the detail', () => {
    const saved = { ...result('/decks/board.pdf', 3, 2, ['agree', 'agree', 'agree']), preview_warnings: [
      { warning: "'Table 1' uses a table style, which the preview does not apply", slide_indices: [1] },
      { warning: 'Logo is retained artwork the preview leaves undrawn', slide_indices: [0, 2] },
    ], overflowing_text: [{ slide_index: 0, shape_id: '3', name: 'Content Placeholder 2' }] };
    saved.gaps[1] = { slide_index: 2, shape_id: '7', name: 'Caption', kind: 'unmeasured_glyphs', opaque_kind: null };
    expect(pdfExportSummary(saved)).toMatch(/; text overflows 1 box; 2 preview warnings$/);
    expect(pdfExportSummary({ ...saved, overflowing_text: [...saved.overflowing_text, ...saved.overflowing_text] })).toContain('; text overflows 2 boxes;');
    expect(pdfExportDetail(saved)).toBe([
      '/decks/board.pdf',
      "Slide 1: 'Diagram 1' prints as a placeholder box (smart art)",
      "Slide 3: 'Caption' has characters the preview fonts cannot draw, printed in another face or not at all",
      "Slide 1: 'Content Placeholder 2' text overflows its box",
      "Slide 2: 'Table 1' uses a table style, which the preview does not apply",
      'Slides 1, 3: Logo is retained artwork the preview leaves undrawn',
    ].join('\n'));
    expect(pdfExportDetail({ ...saved, gaps: [{ slide_index: 1, shape_id: '4', name: 'Note', kind: 'unplaced', opaque_kind: null },
      { slide_index: 1, shape_id: '9', name: 'Emblem', kind: 'undrawn_artwork', opaque_kind: 'ole_object' }] }))
      .toContain("Slide 2: 'Note' has no position, so it is not printed\nSlide 2: 'Emblem' is master or layout artwork the PDF leaves out (ole object)");
  });
});

describe('SlidesReviewControls', () => {
  it('says no reader edit was applied, not that no version was saved', () => {
    // Its state is the reader's own receipt: an agent save leaves none.
    const markup = renderToStaticMarkup(createElement(SlidesReviewControls, { verification: null, preservation: null }));
    expect(markup).toContain('No edits applied in this reader yet.');
  });
});
