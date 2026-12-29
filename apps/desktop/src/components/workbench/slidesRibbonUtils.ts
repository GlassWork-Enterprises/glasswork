import type {
  Slide, SlideComment, SlideCommentReply, SlideRect, SlideShape, SlidesAnchor, SlidesAssertion, SlidesAssertionPredicate, SlidesAssertionScope,
  SlidesAssertionStatus, SlidesChartKind, SlidesChartSpec, SlidesOperation, SlidesOracleReport, SlidesPdfExport, SlidesPdfGapKind, SlidesResourceLimits, SlidesTableCellRef, SlidesTextAlignment,
  SlidesZOrder,
} from '@/lib/ipc/glassSlides';

/**
 * Shared disabled-reason precedence for the slides ribbon. A disabled control
 * always says why, in its tooltip: host-busy beats an external change, which
 * beats the control-specific reason. Pure logic, no UI imports, so it is
 * unit-testable in a node environment.
 */
export function editBlocker({ busy, status, detail }: { busy: boolean; status: string; detail?: string | null }): string | null {
  if (busy) return 'Working…';
  if (status !== 'unchanged') return 'The source changed outside GlassWork. Reload before editing.';
  return detail ?? null;
}

/**
 * Why a slide's notes editor is locked, or null. Notes a slide already has
 * lock when rewriting them as plain text would lose something; a slide
 * without notes locks when its deck cannot take them.
 */
export function notesLockReason({ notes_part, notes_editable }: { notes_part: string | null; notes_editable: boolean }): string | null {
  if (notes_editable) return null;
  return notes_part
    ? 'These speaker notes hold content a plain-text rewrite would lose, such as links, fields or line breaks.'
    : 'This deck cannot take speaker notes, so none can be added here.';
}

/**
 * How the inspector names the selection: a placeholder by its slot, a table
 * cell by its row and column, a group by the read-only objects it holds, a
 * chart by its kind and size, else the object's kind.
 */
export function slideSelectionLabel(shape: Pick<SlideShape, 'kind' | 'placeholder' | 'members' | 'chart'>, cell: SlidesTableCellRef | null): string {
  if (shape.placeholder) return `Layout placeholder ${shape.placeholder}`;
  if (cell) return `table · row ${cell.row + 1}, column ${cell.column + 1}`;
  if (shape.kind === 'group') return `group · ${shape.members.length} read-only ${shape.members.length === 1 ? 'object' : 'objects'}`;
  if (shape.chart) return `${shape.chart.kind} chart · ${shape.chart.series.length} series by ${shape.chart.categories.length} categories`;
  return shape.kind;
}

/**
 * Who wrote a comment or reply, and when, as the comments list shows it:
 * the stored date-time to the minute, as written (its zone, if any, is not
 * converted). An author the deck does not name reads as unknown.
 */
export function commentByline(comment: Pick<SlideCommentReply, 'author' | 'created'>): string {
  const author = comment.author ?? 'Unknown author';
  return comment.created ? `${author} · ${comment.created.slice(0, 16).replace('T', ' ')}` : author;
}

/** A comment thread's state worth a label: resolved or closed. Open and legacy comments have none. */
export function commentStateLabel(comment: Pick<SlideComment, 'status'>): string | null {
  return comment.status === 'resolved' ? 'Resolved' : comment.status === 'closed' ? 'Closed' : null;
}

/** One staged edit. `id` is the workspace's own, so a staged edit can be removed before the batch applies. */
export interface StagedSlidesEdit { id: number; op: SlidesOperation }

/**
 * What a staged edit changes: one kind of edit to one object or slide.
 * Restaging it replaces the staged one in place, so a batch never sends two
 * rewrites of the same thing. Added slides, added objects and notes
 * replacements have no target: each one is its own edit.
 */
function stagedTarget(op: SlidesOperation): string | null {
  if (op.op === 'add_assertion') return `${op.op}:${op.assertion.id}`;
  if (op.op === 'remove_assertion') return `${op.op}:${op.id}`;
  if (op.op === 'insert_table_row' || op.op === 'insert_table_column') return null;
  if (op.op === 'set_table_cell_text') return `${op.op}:${op.anchor.part}:${op.anchor.shape_id}:${op.row}:${op.column}`;
  if ('anchor' in op) return `${op.op}:${op.anchor.part}:${op.anchor.shape_id}`;
  if (op.op === 'insert_slide' || op.op === 'duplicate_slide' || op.op === 'replace_notes_text'
    || op.op === 'insert_text_box' || op.op === 'insert_shape' || op.op === 'insert_table' || op.op === 'insert_chart') return null;
  return `${op.op}:${op.part}`;
}

/** The batch with `edit` staged: replacing a staged edit with the same target, else appended. */
export function stageSlidesEdit(batch: StagedSlidesEdit[], edit: StagedSlidesEdit): StagedSlidesEdit[] {
  const target = stagedTarget(edit.op);
  const at = target === null ? -1 : batch.findIndex((staged) => stagedTarget(staged.op) === target);
  return at < 0 ? [...batch, edit] : batch.map((staged, index) => (index === at ? edit : staged));
}

/** The staged edit of this kind for this object, if any: a geometry edit builds on the one already staged. */
export function stagedFor<K extends SlidesOperation['op']>(batch: StagedSlidesEdit[], op: K, anchor: { part: string; shape_id: string }): Extract<SlidesOperation, { op: K }> | null {
  const staged = batch.find((item) => item.op.op === op && 'anchor' in item.op
    && item.op.anchor.part === anchor.part && item.op.anchor.shape_id === anchor.shape_id);
  return (staged?.op as Extract<SlidesOperation, { op: K }> | undefined) ?? null;
}

/**
 * Where the Insert tab puts a new object on a `width` by `height` point
 * slide: centred, two fifths as wide and a fifth as high, so it always lies
 * on the slide as the core requires. Moving it is a `set_geometry` later.
 */
export function newObjectRect(width: number, height: number): SlideRect {
  const points = (value: number) => Math.round(value * 100) / 100;
  return { x: points(width * 0.3), y: points(height * 0.4), width: points(width * 0.4), height: points(height * 0.2), rotation: 0 };
}

/**
 * PowerPoint's height for a new table row, 370,840 EMU: one line of 18 pt
 * text and the cell's margins. PowerPoint and LibreOffice grow an empty
 * row shorter than about 28.8 pt, so Insert > Table never stages one.
 */
const NEW_TABLE_ROW_HEIGHT = 29.2;

/** The most rows Insert > Table stages on a `height` point slide: every row at the new-row height, the table on the slide. */
function maxNewTableRows(height: number): number {
  return Math.floor(height / NEW_TABLE_ROW_HEIGHT + 1e-9);
}

/**
 * Where Insert > Table puts a `rows`-row table on a `width` by `height` point
 * slide: four fifths as wide, centred, each row PowerPoint's new-row height.
 * `newTableRefusal` keeps it on the slide. The core shares the box among
 * the columns and rows.
 */
export function newTableRect(width: number, height: number, rows: number): SlideRect {
  const points = (value: number) => Math.round(value * 100) / 100;
  const tableHeight = rows * NEW_TABLE_ROW_HEIGHT;
  return { x: points(width * 0.1), y: points((height - tableHeight) / 2), width: points(width * 0.8), height: points(tableHeight), rotation: 0 };
}

/** A `rows` by `columns` grid of empty cell texts for `insert_table`. */
export function emptyTableRows(rows: number, columns: number): string[][] {
  return Array.from({ length: rows }, () => Array.from({ length: columns }, () => ''));
}

/**
 * Why Insert > Table cannot stage a `rows` by `columns` table on a
 * `slideHeight` point slide, or null: each must be a whole number of at
 * least one, together within the core's `max_table_cells`, and the rows,
 * at the new-row height, on the slide.
 */
export function newTableRefusal(rows: number, columns: number, maxCells: number, slideHeight: number): string | null {
  if (!Number.isInteger(rows) || !Number.isInteger(columns) || rows < 1 || columns < 1) return 'A table needs at least one row and one column';
  if (rows * columns > maxCells) return `A table may have at most ${maxCells} cells`;
  const maxRows = maxNewTableRows(slideHeight);
  if (rows > maxRows) return `At most ${maxRows} rows fit on this slide, each tall enough for a line of text`;
  return null;
}

/**
 * Where Insert > Chart puts a new chart on a `width` by `height` point
 * slide: centred, three fifths as wide and as high, and at least the core's
 * smallest chart box (`minWidth` by `minHeight`) where the slide has room.
 */
export function newChartRect(width: number, height: number, minWidth: number, minHeight: number): SlideRect {
  const points = (value: number) => Math.round(value * 100) / 100;
  const chartWidth = Math.min(width, Math.max(width * 0.6, minWidth));
  const chartHeight = Math.min(height, Math.max(height * 0.6, minHeight));
  return { x: points((width - chartWidth) / 2), y: points((height - chartHeight) / 2), width: points(chartWidth), height: points(chartHeight), rotation: 0 };
}

/** The chart kinds Insert > Chart offers, in menu order, with their names. */
export const CHART_KINDS: Array<{ kind: SlidesChartKind; label: string }> = [
  { kind: 'column', label: 'Column' }, { kind: 'bar', label: 'Bar' }, { kind: 'line', label: 'Line' }, { kind: 'pie', label: 'Pie' },
];

/** The table a new chart starts from, as PowerPoint starts one: three categories of one series. */
export const SAMPLE_CHART_TABLE = '\tSeries 1\nCategory 1\t4.3\nCategory 2\t2.5\nCategory 3\t3.5';

/** The chart bounds `chartFromTable` checks, from the descriptor's limits. */
export type SlidesChartLimits = Pick<SlidesResourceLimits, 'max_chart_series' | 'max_chart_points' | 'max_chart_label_chars' | 'max_chart_value'>;

/** A plain decimal number, optionally signed, with a fraction or exponent. */
const NUMBER = /^[-+]?(\d+(\.\d*)?|\.\d+)([eE][-+]?\d+)?$/;
/** Thousands separators between digit groups, as a spreadsheet copies them. */
const THOUSANDS = /^[-+]?\d{1,3}(,\d{3})+(\.\d*)?$/;

/**
 * A chart's data table from cells pasted from a spreadsheet or typed: a row
 * per line, cells split by tabs, or by commas when no line has a tab. The
 * first row names the series after its corner cell; each row after it is a
 * category and one value per series. Tab-separated values may carry
 * thousands separators; any other text in a value cell refuses. The core's
 * bounds are checked here too, so a staged chart is one it will draw.
 */
export function chartFromTable(text: string, kind: SlidesChartKind, title: string, numberFormat: string, limits: SlidesChartLimits):
  { chart: SlidesChartSpec } | { refusal: string } {
  const lines = text.replace(/\r/g, '').split('\n');
  while (lines.length && !lines[lines.length - 1].trim()) lines.pop();
  if (lines.length < 2) return { refusal: 'Give a header row of series names and at least one category row' };
  const separator = lines.some((line) => line.includes('\t')) ? '\t' : ',';
  const rows = lines.map((line) => line.split(separator).map((cell) => cell.trim()));
  const names = rows[0].slice(1);
  if (!names.length || names.length > limits.max_chart_series) return { refusal: `A chart needs 1 to ${limits.max_chart_series} series: the header row names them after its first cell` };
  const categories = rows.slice(1);
  if (categories.length > limits.max_chart_points) return { refusal: `A chart may have at most ${limits.max_chart_points} categories` };
  const labels = [title, ...names, ...categories.map((row) => row[0])];
  if (labels.some((label) => [...label].length > limits.max_chart_label_chars)) {
    return { refusal: `A title, series name or category may have at most ${limits.max_chart_label_chars} characters` };
  }
  const values: number[][] = names.map(() => []);
  for (const [index, row] of categories.entries()) {
    if (row.length !== names.length + 1) return { refusal: `Row ${index + 2} has ${row.length - 1} values for ${names.length} series` };
    for (const [column, cell] of row.slice(1).entries()) {
      const plain = separator === '\t' && THOUSANDS.test(cell) ? cell.replace(/,/g, '') : cell;
      const value = Number(plain);
      if (!NUMBER.test(plain) || !Number.isFinite(value) || Math.abs(value) > limits.max_chart_value) {
        return { refusal: `Row ${index + 2}, value ${column + 1} (${cell || 'empty'}) is not a number; give plain numbers and set their look with Number format` };
      }
      values[column].push(value);
    }
  }
  if (kind === 'line' && categories.length < 2) return { refusal: 'A line chart needs at least two categories' };
  if (kind === 'pie' && names.length !== 1) return { refusal: 'A pie chart takes exactly one series' };
  if (kind === 'pie' && (values[0].some((value) => value < 0) || values[0].reduce((sum, value) => sum + value, 0) <= 0)) {
    return { refusal: 'A pie chart\u2019s values must not be negative, and one must be above zero' };
  }
  return { chart: {
    kind, title: title.trim() || null, categories: categories.map((row) => row[0]),
    series: names.map((name, column) => ({ name, values: values[column] })), number_format: numberFormat.trim() || null,
  } };
}

/** A chart as receipts name it: 'a column chart of 2 series by 3 categories'. */
export function chartSummary(chart: Pick<SlidesChartSpec, 'kind' | 'series' | 'categories'>): string {
  return `a ${chart.kind} chart of ${chart.series.length} series by ${chart.categories.length} ${chart.categories.length === 1 ? 'category' : 'categories'}`;
}

/** `text` with its first letter in capitals. */
export function capitalized(text: string): string {
  return text.charAt(0).toUpperCase() + text.slice(1);
}

/** A chart's data table as `chartFromTable` reads it, tab-separated, for editing. */
export function chartTableText(chart: SlidesChartSpec): string {
  return [['', ...chart.series.map((series) => series.name)],
    ...chart.categories.map((category, index) => [category, ...chart.series.map((series) => String(series.values[index]))])]
    .map((row) => row.join('\t')).join('\n');
}

/**
 * Each unmerged cell of a table object with its box in slide points, for
 * picking a cell on the slide. Columns and rows run from the frame's corner
 * by their stored widths and heights, as the preview draws them; a merged
 * cell's box covers its spans. Empty for anything else.
 */
export function tableCellBoxes(shape: SlideShape): Array<SlidesTableCellRef & { rect: SlideRect }> {
  const { table, rect } = shape;
  if (!table || !rect) return [];
  const offsets = (sizes: number[]) => sizes.reduce<number[]>((starts, size) => [...starts, starts[starts.length - 1] + size], [0]);
  const columns = offsets(table.columns);
  const rows = offsets(table.rows.map((row) => row.height));
  return table.rows.flatMap((row, rowIndex) => row.cells.flatMap((cell, column) => {
    if (cell.merged) return [];
    const right = columns[Math.min(column + cell.grid_span, table.columns.length)];
    const bottom = rows[Math.min(rowIndex + cell.row_span, table.rows.length)];
    return [{ row: rowIndex, column, rect: { x: rect.x + columns[column], y: rect.y + rows[rowIndex], width: right - columns[column], height: bottom - rows[rowIndex], rotation: 0 } }];
  }));
}

/** A staged edit's name for the batch list and the ledger summary ('set text'). */
export function stagedLabel(op: SlidesOperation): string {
  // The Review tab calls deck assertions checks, as the spreadsheet does.
  if (op.op === 'add_assertion') return 'add check';
  if (op.op === 'remove_assertion') return 'remove check';
  return op.op.replace(/_/g, ' ');
}

/** The checks Review > Add check offers. `linked_figure_resolves` is not one: nothing can compute it yet. */
export type SlidesCheckKind = Exclude<SlidesAssertionPredicate['kind'], 'linked_figure_resolves'>;
export const CHECK_KINDS: Array<{ kind: SlidesCheckKind; label: string }> = [
  { kind: 'text_fits', label: 'Text fits its box' },
  { kind: 'within_safe_margin', label: 'Inside a safe margin' },
  { kind: 'has_title', label: 'Slides have titles' },
  { kind: 'fonts_within', label: 'Only these typefaces' },
  { kind: 'colors_within', label: 'Only these text colours' },
];
const CHECK_NAMES: Record<SlidesAssertionPredicate['kind'], string> = {
  ...Object.fromEntries(CHECK_KINDS.map(({ kind, label }) => [kind, label])) as Record<SlidesCheckKind, string>,
  linked_figure_resolves: 'Linked figures resolve',
};
/**
 * One line for Review > Layout's browser check: how many of the slide's measured lines Chromium laid out as wide as
 * the preview, and the widest difference. A `stale` report is "Not checked" with the host's reason, never agreement.
 */
export function layoutCheckSummary(report: SlidesOracleReport): string {
  if (report.status === 'stale') return report.detail.startsWith('Not checked') ? report.detail : `Not checked: ${report.detail}`;
  const widest = Math.max(0, ...report.deltas.map((line) => Math.abs(line.delta)));
  const over = report.deltas.filter((line) => Math.abs(line.delta) > report.tolerance_pt).length;
  const lines = report.lines_compared === 1 ? '1 line' : `${report.lines_compared} lines`;
  return report.status === 'agree'
    ? `Chromium agrees: ${lines} within ${report.tolerance_pt} pt (widest ${widest.toFixed(2)} pt)`
    : `Chromium disagrees: ${over} of ${lines} off by more than ${report.tolerance_pt} pt (widest ${widest.toFixed(2)} pt)`;
}

const baseName = (path: string) => path.split(/[\\/]/).pop() ?? path;

/**
 * File > Export PDF's one-line result: the file written and the deck it printed (the two share one `_vNN` sequence,
 * so the numbers need not match), its pages, the gaps it was allowed to keep, how many slides Chromium's layout check
 * compared (the host refuses a slide whose check could not run, so the rest had no measured text), how many objects'
 * text overflows its box, and how many warnings the preview gives about what it draws differently from the deck.
 */
export function pdfExportSummary(result: SlidesPdfExport): string {
  const pages = result.verification.pages === 1 ? '1 page' : `${result.verification.pages} pages`;
  const gaps = result.gaps.length === 0 ? 'no gaps' : result.gaps.length === 1 ? '1 gap listed' : `${result.gaps.length} gaps listed`;
  const agreed = result.layout_checks.filter((check) => check.status === 'agree').length;
  const overflow = result.overflowing_text.length === 0 ? '' : result.overflowing_text.length === 1 ? '; text overflows 1 box' : `; text overflows ${result.overflowing_text.length} boxes`;
  const warnings = result.preview_warnings.length === 0 ? '' : result.preview_warnings.length === 1 ? '; 1 preview warning' : `; ${result.preview_warnings.length} preview warnings`;
  return `Saved ${baseName(result.path)} from ${baseName(result.source_path)}: ${pages}, ${gaps}; Chromium layout agrees on ${agreed} of ${result.layout_checks.length} slides, the rest had no measured text${overflow}${warnings}`;
}

/** What each allowed gap does to its object in the PDF. */
const PDF_GAP_EFFECTS: Record<SlidesPdfGapKind, string> = {
  retained_box: 'prints as a placeholder box',
  undrawn_artwork: 'is master or layout artwork the PDF leaves out',
  unplaced: 'has no position, so it is not printed',
  unmeasured_glyphs: 'has characters the preview fonts cannot draw, printed in another face or not at all',
};

/**
 * The export's tooltip: where the PDF went, then each allowed gap and each object whose text overflows its box, by
 * slide, then each preview warning with its slides, as the PDF has them too.
 */
export function pdfExportDetail(result: SlidesPdfExport): string {
  return [
    result.path,
    ...result.gaps.map(({ slide_index, name, kind, opaque_kind }) =>
      `Slide ${slide_index + 1}: '${name}' ${PDF_GAP_EFFECTS[kind]}${opaque_kind ? ` (${opaque_kind.replace(/_/g, ' ')})` : ''}`),
    ...result.overflowing_text.map(({ slide_index, name }) => `Slide ${slide_index + 1}: '${name}' text overflows its box`),
    ...result.preview_warnings.map(({ warning, slide_indices }) =>
      `${slide_indices.length === 1 ? 'Slide' : 'Slides'} ${slide_indices.map((index) => index + 1).join(', ')}: ${warning}`),
  ].join('\n');
}

/** What each check status says; `stale` is never a pass. */
export const CHECK_STATUS_LABELS: Record<SlidesAssertionStatus, string> = { pass: 'Passes', fail: 'Fails', stale: 'Not checked' };

/** Where a new check applies: every slide, the current one, or the selected object. */
export type SlidesCheckTarget = 'deck' | 'slide' | 'object';

/**
 * The predicate the Add check form describes, from the margin in points or
 * a comma-separated list of typefaces or `#RRGGBB` colours, or why it cannot
 * be staged. The core refuses the same values; this says so before staging.
 */
export function checkPredicate(kind: SlidesCheckKind, value: string, limits: Pick<SlidesResourceLimits, 'max_assertion_values' | 'max_assertion_name_chars' | 'max_slide_edge_points'>):
  { predicate: SlidesAssertionPredicate } | { refusal: string } {
  if (kind === 'within_safe_margin') {
    const inset = Number(value);
    const most = limits.max_slide_edge_points / 2;
    if (value.trim() === '' || !Number.isFinite(inset) || inset < 0 || inset > most) return { refusal: `Give a margin from 0 to ${most} points` };
    return { predicate: { kind, inset_pt: inset } };
  }
  if (kind === 'fonts_within' || kind === 'colors_within') {
    const items = value.split(',').map((item) => item.trim()).filter(Boolean);
    const what = kind === 'fonts_within' ? 'typefaces' : 'colours';
    if (!items.length || items.length > limits.max_assertion_values) return { refusal: `List 1 to ${limits.max_assertion_values} ${what}, separated by commas` };
    if (new Set(items.map((item) => item.toLowerCase())).size !== items.length) return { refusal: `One of the ${what} is listed twice` };
    if (kind === 'colors_within') {
      const bad = items.find((item) => !/^#[0-9a-f]{6}$/i.test(item));
      return bad ? { refusal: `${bad} is not a #RRGGBB colour` } : { predicate: { kind, colors: items } };
    }
    const long = items.find((item) => [...item].length > limits.max_assertion_name_chars);
    return long ? { refusal: `Typeface names have at most ${limits.max_assertion_name_chars} characters` } : { predicate: { kind, families: items } };
  }
  return { predicate: { kind } };
}

/** The scope a new check takes, or why it has none: `has_title` checks slides, and an object needs a selection. */
export function checkScope(kind: SlidesAssertionPredicate['kind'], target: SlidesCheckTarget, slide: Pick<Slide, 'part'> | undefined, selected: Pick<SlideShape, 'anchor'> | undefined):
  { scope: SlidesAssertionScope } | { refusal: string } {
  if (target === 'deck') return { scope: { kind: 'deck' } };
  if (target === 'slide') return slide ? { scope: { kind: 'slides', parts: [slide.part] } } : { refusal: 'Open a slide first' };
  if (kind === 'has_title') return { refusal: 'A title check applies to slides, not one object' };
  return selected ? { scope: { kind: 'shapes', anchors: [selected.anchor] } } : { refusal: 'Select an object on the slide first' };
}

/** An id new to `taken`: the check's kind and the first free number, such as `text-fits-2`. */
export function newCheckId(kind: SlidesAssertionPredicate['kind'], taken: string[]): string {
  const stem = kind.replace(/_/g, '-');
  let number = 1;
  while (taken.includes(`${stem}-${number}`)) number += 1;
  return `${stem}-${number}`;
}

/** "Text fits its box · slide 2", naming its values: what a check asserts, and where. */
export function checkLabel(assertion: SlidesAssertion, slides: Array<Pick<Slide, 'part'>>): string {
  const { predicate, scope } = assertion;
  const values = predicate.kind === 'within_safe_margin' ? ` (${predicate.inset_pt} pt)`
    : predicate.kind === 'fonts_within' ? ` (${predicate.families.join(', ')})`
    : predicate.kind === 'colors_within' ? ` (${predicate.colors.join(', ')})` : '';
  const slideNumber = (part: string) => {
    const index = slides.findIndex((slide) => slide.part === part);
    return index < 0 ? 'a removed slide' : `slide ${index + 1}`;
  };
  const where = scope.kind === 'deck' ? 'whole deck'
    : scope.kind === 'slides' ? scope.parts.map(slideNumber).join(', ')
    : scope.anchors.length === 1 ? `one object on ${slideNumber(scope.anchors[0].part)}` : `${scope.anchors.length} objects`;
  return `${CHECK_NAMES[predicate.kind]}${values} · ${where}`;
}

/**
 * Why Undo or Redo is unavailable, or null. Both step whole applied batches
 * in this editing session's working version, never a staged edit, so a
 * staged batch must be applied or discarded first. `available` is null
 * when nothing has been applied in this session.
 */
export function historyStepBlocker({ busy, status, staged, available, step }: {
  busy: boolean; status: string; staged: number; available: boolean | null; step: 'undo' | 'redo';
}): string | null {
  return editBlocker({ busy, status, detail:
    staged ? 'Apply or discard the staged batch first'
    : available === null ? 'Nothing has been applied in this editing session'
    : !available ? (step === 'undo' ? 'Nothing left to undo' : 'Nothing to redo') : null });
}

/** The Arrange menu's name for each `set_z_order` position, in menu order. */
export const Z_ORDER_LABELS: Record<SlidesZOrder, string> = {
  front: 'Bring to front', forward: 'Bring forward', backward: 'Send backward', back: 'Send to back',
};

/** What a staged `set_z_order` does, for the batch review. */
export const Z_ORDER_SUMMARIES: Record<SlidesZOrder, string> = {
  front: 'Moves in front of every other object on the slide.',
  forward: 'Moves in front of the object just above it.',
  backward: 'Moves behind the object just below it.',
  back: 'Moves behind every other object on the slide.',
};

/**
 * Why `set_z_order` cannot move the object at `index` (0 is the back) of the
 * slide's `count` objects to `position`, or null. A move to where the object
 * already is would change nothing, and the core refuses a batch of those.
 */
export function zOrderRefusal(position: SlidesZOrder, index: number, count: number): string | null {
  if (index < 0) return 'Select an object to arrange';
  if ((position === 'front' || position === 'forward') && index >= count - 1) return 'Already in front of every other object';
  if ((position === 'back' || position === 'backward') && index === 0) return 'Already behind every other object';
  return null;
}

/** The values `set_text_format` takes; each one left out stays as it is. */
export type SlidesTextFormatValues = Partial<Pick<Extract<SlidesOperation, { op: 'set_text_format' }>, 'bold' | 'italic' | 'color' | 'alignment'>>;

/** A whole text object's format as the Font group shows it: each value null when its runs or paragraphs differ. */
export interface SlidesTextFormatState { bold: boolean | null; italic: boolean | null; color: string | null; alignment: SlidesTextAlignment | null }

/** The preview weight of a run that is not bold; the core reads bold the same way. */
const REGULAR_WEIGHT = 400;

/** The `algn` codes `SlideParagraph.alignment` reads, by the alignment `set_text_format` writes. */
const ALIGNMENT_CODES: Record<string, SlidesTextAlignment> = { l: 'left', ctr: 'center', r: 'right', just: 'justify' };

function shared<T>(values: T[]): T | null {
  return values.length && values.every((value) => value === values[0]) ? values[0] : null;
}

/**
 * The format every run (bold, italic, colour) or paragraph (alignment) of
 * `shape` shares. Bold, italic and colour resolve through the deck's styles
 * and theme; a colour the core could not resolve is unknown (null), never
 * its #111827 stand-in.
 */
export function slideTextFormat(shape: SlideShape): SlidesTextFormatState {
  const runs = shape.paragraphs.flatMap((paragraph) => paragraph.runs);
  return {
    bold: shared(runs.map((run) => run.weight > REGULAR_WEIGHT)),
    italic: shared(runs.map((run) => run.italic)),
    color: shared(runs.map((run) => (run.color_source === 'unresolved' ? null : run.color.toLowerCase()))),
    alignment: shared(shape.paragraphs.map((paragraph) => ALIGNMENT_CODES[paragraph.alignment] ?? null)),
  };
}

/** What the Font group shows for an object: its own format with the staged `set_text_format` on top. */
export function stagedTextFormat(current: SlidesTextFormatState, staged: SlidesTextFormatValues | null): SlidesTextFormatState {
  return {
    bold: staged?.bold ?? current.bold,
    italic: staged?.italic ?? current.italic,
    color: staged?.color?.toLowerCase() ?? current.color,
    alignment: staged?.alignment ?? current.alignment,
  };
}

/**
 * The batch with `change` merged into the staged `set_text_format` for
 * `anchor`, so Bold then Italic stage one edit. Bold, italic or alignment
 * set back to what the whole object already shows drops out, and an edit
 * with nothing left leaves the batch. A colour always stays: the reader
 * cannot tell an inherited colour, so it never assumes one is set.
 */
export function stageTextFormat(batch: StagedSlidesEdit[], id: number, current: SlidesTextFormatState, anchor: SlidesAnchor, change: SlidesTextFormatValues): StagedSlidesEdit[] {
  const merged = { ...(stagedFor(batch, 'set_text_format', anchor) ?? {}), ...change };
  const values: SlidesTextFormatValues = {};
  if (merged.bold !== undefined && merged.bold !== current.bold) values.bold = merged.bold;
  if (merged.italic !== undefined && merged.italic !== current.italic) values.italic = merged.italic;
  if (merged.color !== undefined) values.color = merged.color;
  if (merged.alignment !== undefined && merged.alignment !== current.alignment) values.alignment = merged.alignment;
  if (Object.keys(values).length) return stageSlidesEdit(batch, { id, op: { op: 'set_text_format', anchor, ...values } });
  return batch.filter(({ op }) => !(op.op === 'set_text_format' && op.anchor.part === anchor.part && op.anchor.shape_id === anchor.shape_id));
}

const ALIGNMENT_NAMES: Record<SlidesTextAlignment, string> = { left: 'aligned left', center: 'centred', right: 'aligned right', justify: 'justified' };

/** What a staged `set_text_format` does, for the batch review ('Bold, not italic, colour #1f4e79, centred'). */
export function textFormatSummary(op: SlidesTextFormatValues): string {
  const parts = [
    op.bold !== undefined && (op.bold ? 'bold' : 'not bold'),
    op.italic !== undefined && (op.italic ? 'italic' : 'not italic'),
    op.color !== undefined && `colour ${op.color}`,
    op.alignment !== undefined && ALIGNMENT_NAMES[op.alignment],
  ].filter((part): part is string => Boolean(part));
  const text = parts.join(', ');
  return text.charAt(0).toUpperCase() + text.slice(1);
}
