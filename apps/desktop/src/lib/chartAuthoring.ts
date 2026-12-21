import type { SpreadsheetChartSeries, SpreadsheetChartSpec } from '@/lib/ipc/spreadsheet';
import { parseCellRef, spreadsheetColumnLabel } from '@/lib/spreadsheetA1';
import type { GridRect } from '@/lib/gridSelection';

/**
 * Selection -> chart-spec inference for the toolbar "Insert chart" button
 * (Track E authoring v1). Pure: the grid hands in the selection rect and a
 * cell reader over its window cache; this module owns Excel's simple
 * inference rules — first row = categories if text, first column = series
 * names if text, series along the SHORTER data dimension, else positional —
 * and the sheet-qualified range emission.
 */

/** Minimal cell view the inference reads (the grid window-cache shape). */
export interface ChartSourceCell {
  /** Display value; empty string = blank. */
  v: string;
  /** Backend value type ("n" number, "b" bool, "e" error, "s" text). */
  t?: 'n' | 'b' | 'e' | 's';
}

/** Reader over the selection's cells; rows 1-based, cols 0-based (GridRect). */
export type ChartSourceCellAt = (row: number, col: number) => ChartSourceCell | undefined;

// Inference source bounds, matching the chart card's per-range fetch clamp
// (spreadsheet_grid_fetch_range serves at most 512x128 per request) — a
// bigger selection would chart truncated data, so the button refuses it.
export const CHART_SOURCE_MAX_ROWS = 512;
export const CHART_SOURCE_MAX_COLS = 128;

// Most series a selection may infer: past this a chart is an unreadable
// legend soup and almost always a mis-selection, so the button refuses
// with a toast instead of charting it.
export const CHART_MAX_INFERRED_SERIES = 12;

// The backend add_chart defaults (spreadsheet/apply.rs) — the insert path
// sends no size, so anchor collision math must assume these.
export const CHART_DEFAULT_WIDTH_PX = 480;
export const CHART_DEFAULT_HEIGHT_PX = 300;

type CellKind = 'blank' | 'text' | 'number';

/**
 * Classify a cell for label/data detection. The backend type wins when
 * present; untyped cells (event-patched window entries carry no `t`) fall
 * back to display coercion with the same rules the chart renderer uses
 * ("$1,234", "(500)", "12%" are numbers). Error cells count as blank —
 * they are neither labels nor plottable values.
 */
export function chartCellKind(cell: ChartSourceCell | undefined): CellKind {
  if (!cell || cell.v === '') return 'blank';
  if (cell.t === 's') return 'text';
  if (cell.t === 'n' || cell.t === 'b') return 'number';
  if (cell.t === 'e') return 'blank';
  let text = cell.v.trim().replace(/[$,\s]/g, '');
  const parenthesized = /^\((.*)\)$/.exec(text);
  if (parenthesized) text = parenthesized[1];
  if (text.endsWith('%')) text = text.slice(0, -1);
  return /^-?\d*\.?\d+$/.test(text) ? 'number' : 'text';
}

/** Quote a sheet name for an A1 ref the way Excel does ('My Sheet'!A1). */
function quoteSheetName(name: string): string {
  return /^[A-Za-z_][A-Za-z0-9_]*$/.test(name) ? name : `'${name.replace(/'/g, "''")}'`;
}

/** Sheet-qualified absolute range over 1-based rows / 0-based cols. */
function rangeRef(
  sheetName: string,
  rowStart: number,
  colStart: number,
  rowEnd: number,
  colEnd: number
): string {
  const start = `$${spreadsheetColumnLabel(colStart)}$${rowStart}`;
  if (rowStart === rowEnd && colStart === colEnd) return `${quoteSheetName(sheetName)}!${start}`;
  return `${quoteSheetName(sheetName)}!${start}:$${spreadsheetColumnLabel(colEnd)}$${rowEnd}`;
}

/** True when the span holds at least one non-blank cell and every non-blank cell is text. */
function isLabelSpan(
  cellAt: ChartSourceCellAt,
  rowStart: number,
  rowEnd: number,
  colStart: number,
  colEnd: number
): boolean {
  let nonBlank = 0;
  for (let row = rowStart; row <= rowEnd; row += 1) {
    for (let col = colStart; col <= colEnd; col += 1) {
      const kind = chartCellKind(cellAt(row, col));
      if (kind === 'number') return false;
      if (kind === 'text') nonBlank += 1;
    }
  }
  return nonBlank > 0;
}

/** True when the region holds at least one numeric cell (a chartable value). */
function hasNumericCell(
  cellAt: ChartSourceCellAt,
  rowStart: number,
  rowEnd: number,
  colStart: number,
  colEnd: number
): boolean {
  for (let row = rowStart; row <= rowEnd; row += 1) {
    for (let col = colStart; col <= colEnd; col += 1) {
      if (chartCellKind(cellAt(row, col)) === 'number') return true;
    }
  }
  return false;
}

/** True when the span holds at least one non-blank cell (data, not a spacer). */
function hasNonBlankCell(
  cellAt: ChartSourceCellAt,
  rowStart: number,
  rowEnd: number,
  colStart: number,
  colEnd: number
): boolean {
  for (let row = rowStart; row <= rowEnd; row += 1) {
    for (let col = colStart; col <= colEnd; col += 1) {
      if (chartCellKind(cellAt(row, col)) !== 'blank') return true;
    }
  }
  return false;
}

/** Inference outcome: a spec, or a typed refusal the toolbar can toast. */
export type ChartSpecInference =
  | { ok: true; spec: SpreadsheetChartSpec }
  | { ok: false; reason: 'no-numeric-data' | 'too-many-series' | 'incompatible-areas' };

/**
 * Infer from a Cmd/Ctrl-selected list of aligned strips. The first strip is
 * the category vector and every later strip is one series. This is the
 * useful Excel gesture for charting A (periods) with C/E (non-adjacent
 * metrics), without loading or charting the columns between them.
 */
export function inferChartSpecFromAreas(
  sheetName: string,
  rects: GridRect[],
  cellAt: ChartSourceCellAt
): ChartSpecInference {
  if (rects.length <= 1) {
    return rects[0]
      ? inferChartSpecFromSelection(sheetName, rects[0], cellAt)
      : { ok: false, reason: 'no-numeric-data' };
  }
  if (rects.length - 1 > CHART_MAX_INFERRED_SERIES) {
    return { ok: false, reason: 'too-many-series' };
  }

  const vertical = rects.every(
    (rect) =>
      rect.minCol === rect.maxCol &&
      rect.minRow === rects[0].minRow &&
      rect.maxRow === rects[0].maxRow
  );
  const horizontal = rects.every(
    (rect) =>
      rect.minRow === rect.maxRow &&
      rect.minCol === rects[0].minCol &&
      rect.maxCol === rects[0].maxCol
  );
  if (!vertical && !horizontal) return { ok: false, reason: 'incompatible-areas' };

  const header = rects.every((rect) =>
    chartCellKind(cellAt(rect.minRow, rect.minCol)) === 'text'
  );
  const categoryRect = rects[0];
  const categories = vertical
    ? rangeRef(
        sheetName,
        categoryRect.minRow + (header ? 1 : 0),
        categoryRect.minCol,
        categoryRect.maxRow,
        categoryRect.maxCol
      )
    : rangeRef(
        sheetName,
        categoryRect.minRow,
        categoryRect.minCol + (header ? 1 : 0),
        categoryRect.maxRow,
        categoryRect.maxCol
      );
  const series: SpreadsheetChartSeries[] = [];
  for (const rect of rects.slice(1)) {
    const rowStart = rect.minRow + (vertical && header ? 1 : 0);
    const colStart = rect.minCol + (horizontal && header ? 1 : 0);
    if (!hasNumericCell(cellAt, rowStart, rect.maxRow, colStart, rect.maxCol)) {
      return { ok: false, reason: 'no-numeric-data' };
    }
    series.push({
      ...(header
        ? { name: rangeRef(sheetName, rect.minRow, rect.minCol, rect.minRow, rect.minCol) }
        : {}),
      values: rangeRef(sheetName, rowStart, colStart, rect.maxRow, rect.maxCol),
    });
  }
  return { ok: true, spec: { kind: 'column', categories, series } };
}

/**
 * Infer a chart spec from the selection, Excel's simple cases:
 *
 * - Single row / single column: one series; a leading text cell becomes the
 *   series name (as a live single-cell ref), the rest the values.
 * - Grid (>= 2x2): the first row is the category range when its cells
 *   (corner excluded) are all text; likewise the first column. Series run
 *   along the SHORTER data dimension, as in Excel — a tall 13x2 month
 *   table charts as ONE series over 12 categories, not 12 single-point
 *   series. Square data defaults to rows-as-series. The label vector on
 *   the category side becomes the categories; the one on the series side
 *   names the series (blank label cells leave the series unnamed).
 * - All-blank spans in the series direction (spacer rows/columns) are
 *   skipped instead of charted as empty series.
 * - Positional otherwise: unnamed series, numbered categories supplied
 *   downstream by the renderer.
 *
 * Refuses ('no-numeric-data') when the data region holds no numeric cell,
 * and ('too-many-series') past CHART_MAX_INFERRED_SERIES. Kind is always
 * 'column' (the edit panel changes it).
 */
export function inferChartSpecFromSelection(
  sheetName: string,
  rect: GridRect,
  cellAt: ChartSourceCellAt
): ChartSpecInference {
  const height = rect.maxRow - rect.minRow + 1;
  const width = rect.maxCol - rect.minCol + 1;

  if (height === 1 || width === 1) {
    // Single row/column: a leading text cell is the series NAME, not a
    // category — Excel's single-vector behavior. Requires >= 2 cells so
    // the values range stays non-empty.
    const vertical = width === 1;
    const span = vertical ? height : width;
    const named = span >= 2 && chartCellKind(cellAt(rect.minRow, rect.minCol)) === 'text';
    const valueStart = named ? 1 : 0;
    const rowStart = vertical ? rect.minRow + valueStart : rect.minRow;
    const colStart = vertical ? rect.minCol : rect.minCol + valueStart;
    if (!hasNumericCell(cellAt, rowStart, rect.maxRow, colStart, rect.maxCol)) {
      return { ok: false, reason: 'no-numeric-data' };
    }
    const series: SpreadsheetChartSeries = {
      ...(named ? { name: rangeRef(sheetName, rect.minRow, rect.minCol, rect.minRow, rect.minCol) } : {}),
      values: rangeRef(sheetName, rowStart, colStart, rect.maxRow, rect.maxCol),
    };
    return { ok: true, spec: { kind: 'column', series: [series] } };
  }

  // Grid: label detection excludes the shared corner cell, so a blank or
  // numeric corner (common over "metrics x quarters" layouts) never blocks
  // either label vector.
  const labelRow = isLabelSpan(cellAt, rect.minRow, rect.minRow, rect.minCol + 1, rect.maxCol);
  const labelCol = isLabelSpan(cellAt, rect.minRow + 1, rect.maxRow, rect.minCol, rect.minCol);
  const dataMinRow = rect.minRow + (labelRow ? 1 : 0);
  const dataMinCol = rect.minCol + (labelCol ? 1 : 0);
  if (!hasNumericCell(cellAt, dataMinRow, rect.maxRow, dataMinCol, rect.maxCol)) {
    return { ok: false, reason: 'no-numeric-data' };
  }

  const dataRows = rect.maxRow - dataMinRow + 1;
  const dataCols = rect.maxCol - dataMinCol + 1;
  const columnsAsSeries = dataRows > dataCols;

  const series: SpreadsheetChartSeries[] = [];
  if (columnsAsSeries) {
    for (let col = dataMinCol; col <= rect.maxCol; col += 1) {
      if (!hasNonBlankCell(cellAt, dataMinRow, rect.maxRow, col, col)) continue;
      const named = labelRow && chartCellKind(cellAt(rect.minRow, col)) !== 'blank';
      series.push({
        ...(named ? { name: rangeRef(sheetName, rect.minRow, col, rect.minRow, col) } : {}),
        values: rangeRef(sheetName, dataMinRow, col, rect.maxRow, col),
      });
    }
  } else {
    for (let row = dataMinRow; row <= rect.maxRow; row += 1) {
      if (!hasNonBlankCell(cellAt, row, row, dataMinCol, rect.maxCol)) continue;
      const named = labelCol && chartCellKind(cellAt(row, rect.minCol)) !== 'blank';
      series.push({
        ...(named ? { name: rangeRef(sheetName, row, rect.minCol, row, rect.minCol) } : {}),
        values: rangeRef(sheetName, row, dataMinCol, row, rect.maxCol),
      });
    }
  }
  if (series.length > CHART_MAX_INFERRED_SERIES) {
    return { ok: false, reason: 'too-many-series' };
  }

  const categories = columnsAsSeries
    ? labelCol
      ? rangeRef(sheetName, dataMinRow, rect.minCol, rect.maxRow, rect.minCol)
      : undefined
    : labelRow
      ? rangeRef(sheetName, rect.minRow, dataMinCol, rect.minRow, rect.maxCol)
      : undefined;
  return {
    ok: true,
    spec: { kind: 'column', ...(categories ? { categories } : {}), series },
  };
}

/** The existing-card geometry the anchor walk steps past. */
export interface ChartCardRect {
  /** Top-left grid anchor, e.g. "H2" (older ledgers persist "$H$2"). */
  anchorCell: string;
  widthPx: number;
  heightPx: number;
}

/** Rendered axis sizes, resolved by the caller (custom size or default). */
export interface ChartAnchorGeometry {
  /** Width of a 0-based column in px. */
  columnWidth: (col: number) => number;
  /** Height of a 1-based row in px. */
  rowHeight: (row: number) => number;
}

/**
 * Anchor for the inserted chart: the cell immediately right of the
 * selection, on its top row — stepped further right past every existing
 * card RECT it would overlap. Anchor-cell equality is not enough: cards
 * are CHART_DEFAULT_WIDTH_PX wide (~4 default columns), so a one-column
 * step would bury the previous chart. Rects are pixel-computed from each
 * card's anchor + widthPx/heightPx over the sheet's rendered column
 * widths / row heights.
 */
export function chartAnchorForSelection(
  rect: GridRect,
  existingCards: ChartCardRect[],
  geometry: ChartAnchorGeometry
): string {
  // Guard against zero/negative sizes so the walk always advances.
  const widthOf = (col: number) => Math.max(1, geometry.columnWidth(col));
  const xOf = (col: number): number => {
    let x = 0;
    for (let c = 0; c < col; c += 1) x += widthOf(c);
    return x;
  };
  const yOf = (row: number): number => {
    let y = 0;
    for (let r = 1; r < row; r += 1) y += Math.max(1, geometry.rowHeight(r));
    return y;
  };

  const top = yOf(rect.minRow);
  const bottom = top + CHART_DEFAULT_HEIGHT_PX;
  const taken = existingCards.flatMap((card) => {
    // parseCellRef rejects absolute anchors; strip '$' like the card layer.
    const anchor = parseCellRef(card.anchorCell.replace(/\$/g, ''));
    if (!anchor) return [];
    const cardLeft = xOf(anchor.column);
    const cardTop = yOf(anchor.row);
    return [
      {
        left: cardLeft,
        right: cardLeft + card.widthPx,
        top: cardTop,
        bottom: cardTop + card.heightPx,
      },
    ];
  });

  let col = rect.maxCol + 1;
  let left = xOf(col);
  // Each pass moves the candidate past the widest overlapping card, so a
  // card passed once can never overlap again; <= taken.length passes total.
  for (let pass = 0; pass <= taken.length; pass += 1) {
    const overlapping = taken.filter(
      (card) =>
        card.left < left + CHART_DEFAULT_WIDTH_PX &&
        card.right > left &&
        card.top < bottom &&
        card.bottom > top
    );
    if (overlapping.length === 0) break;
    const clearX = Math.max(...overlapping.map((card) => card.right));
    while (left < clearX) {
      left += widthOf(col);
      col += 1;
    }
  }
  return `${spreadsheetColumnLabel(col)}${rect.minRow}`;
}
