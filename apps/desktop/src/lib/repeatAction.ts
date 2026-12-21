import type {
  SpreadsheetBorderStyle,
  SpreadsheetCellEdit,
  SpreadsheetCellStyleEdit,
  SpreadsheetHorizontalAlign,
  SpreadsheetOperation,
  SpreadsheetVerticalAlign,
} from '@/lib/ipc/spreadsheet';
/**
 * Excel repeat-last-action (Cmd+Y / F4 with an empty redo stack): the grid
 * keeps ONE template describing the last successful user-initiated apply and
 * replays it at the CURRENT selection through the normal apply path, so each
 * repeat is one undoable batch. This module owns the template vocabulary and
 * the pure op builders; capture, precedence (backend redo first), and
 * execution live in SpreadsheetGrid. Templates whose replay must re-read
 * selection state the grid owns (number-format raw content, AutoColor
 * classification, clear bounds) carry no builder here — the grid re-runs its
 * own selection pipeline for those.
 */

import { parseCellRef, spreadsheetColumnLabel } from '@/lib/spreadsheetA1';
import { rewriteFormulaReferences } from '@/lib/formulaRewrite';
import type { FillDirection } from '@/lib/gridFill';
import { rectCellRefs, refFromPos, type GridRect } from '@/lib/gridSelection';

/** The last repeatable grid action (templates v1). */
export type RepeatTemplate =
  /** Cell content entry: formula, value, or '' (a clear). Repeat enters it
   *  into the ACTIVE cell, relative formula refs rewritten by
   *  (active - origin) — Excel's fill-like repeat of typing. */
  | { kind: 'set_content'; content: string; origin: string }
  /** Number-format application: repeat applies the SAME format (not the
   *  next cycle step) to the current selection. */
  | { kind: 'number_format'; format: string }
  /** AutoColor: repeat re-classifies and colors the current selection. */
  | { kind: 'auto_color' }
  /** Clear contents (Delete / context menu) over the current selection. */
  | { kind: 'clear_contents' }
  /** Excel fill (mod+D / mod+R): repeat re-runs the fill in the captured
   *  direction over the CURRENT selection. The source line re-derives from
   *  that selection (lib/gridFill.ts fillRects), so only the direction is
   *  captured and no builder lives here — the grid re-runs its fill
   *  pipeline (cache load + format read + buildFillEdits). */
  | { kind: 'fill'; direction: FillDirection }
  /** Structural insert/delete: repeat re-runs the op against the CURRENT
   *  selection — its row/col span is the count, anchored at its leading
   *  edge (Excel: select 3 rows, F4 inserts/deletes 3). */
  | {
      kind: 'structural';
      action: 'insert_rows' | 'delete_rows' | 'insert_cols' | 'delete_cols';
    }
  /** Column width / row height: the same px size applied to every
   *  column/row of the current selection. */
  | { kind: 'column_width'; width: number }
  | { kind: 'row_height'; height: number }
  /** Style toolbar action (font emphasis/color/fill/border/align): repeat rebuilds
   *  the same directive over the CURRENT selection via
   *  `buildStyleActionEdits` — border geometry (outline, edge lines)
   *  re-derives from the new rect. */
  | { kind: 'styles'; action: StyleAction };

/**
 * One style-toolbar action, captured for repeat and replayed by
 * `buildStyleActionEdits`. Toggles capture the RESULT (Excel repeats the
 * format that was applied, not the toggle): a bold press that bolded the
 * selection repeats as bold, never un-bold. `color: null` is the picker's
 * clear (Automatic / No fill). Border `style` defaults to thin; `edges:
 * 'none'` clears. Compound borders carry Excel's fixed multi-edge presets.
 * Align carries only the axes the press set.
 */
export type StyleAction =
  | { kind: 'bold'; bold: boolean }
  | { kind: 'italic'; italic: boolean }
  | { kind: 'underline'; underline: boolean }
  | { kind: 'font_color'; color: string | null }
  | { kind: 'fill_color'; color: string | null }
  | {
      kind: 'border';
      edges: 'all' | 'outline' | 'top' | 'bottom' | 'left' | 'right' | 'none';
      style?: SpreadsheetBorderStyle;
      color?: string;
    }
  | {
      kind: 'border_compound';
      preset: 'top_bottom' | 'top_thick_bottom' | 'bottom_double';
      color?: string;
    }
  | { kind: 'align'; h?: SpreadsheetHorizontalAlign; v?: SpreadsheetVerticalAlign };

/**
 * The `set_cell_styles` entries applying one style action to a rect — ONE
 * batch, one undo. Non-border actions emit one entry per cell. Borders
 * follow Excel's selection semantics: `all` grids every cell, `outline`
 * strokes only the rect perimeter (per-EDGE entries; the backend merges
 * same-cell entries edge-wise, so a corner carries two), a single edge
 * applies to the selection's matching edge line only, and `none` clears
 * every cell's borders (`border: null`).
 */
export function buildStyleActionEdits(
  action: StyleAction,
  rect: GridRect
): SpreadsheetCellStyleEdit[] {
  if (action.kind === 'border') return buildBorderEdits(action, rect);
  if (action.kind === 'border_compound') return buildCompoundBorderEdits(action, rect);
  const edits: SpreadsheetCellStyleEdit[] = [];
  for (const cell of rectCellRefs(rect)) {
    if (action.kind === 'bold') edits.push({ cell, bold: action.bold });
    else if (action.kind === 'italic') edits.push({ cell, italic: action.italic });
    else if (action.kind === 'underline') edits.push({ cell, underline: action.underline });
    else if (action.kind === 'font_color') edits.push({ cell, font_color: action.color });
    else if (action.kind === 'fill_color') edits.push({ cell, fill_color: action.color });
    else
      edits.push({
        cell,
        align: {
          ...(action.h !== undefined ? { h: action.h } : {}),
          ...(action.v !== undefined ? { v: action.v } : {}),
        },
      });
  }
  return edits;
}

/**
 * Unique cells one style action writes over `rect` — the measure the grid
 * caps a style batch on (it matches the backend's changed-cell count, and
 * therefore the cells_updated refetch threshold). Perimeter border actions
 * (outline, single edge) touch far fewer cells than the rect area, so
 * counting the area would reject a legitimate large outline; everything
 * else (bold, colors, align, border all/none) writes every cell.
 */
export function styleActionCellCount(action: StyleAction, rect: GridRect): number {
  const width = rect.maxCol - rect.minCol + 1;
  const height = rect.maxRow - rect.minRow + 1;
  if (action.kind === 'border_compound') {
    return action.preset === 'bottom_double' ? width : width * (height === 1 ? 1 : 2);
  }
  if (action.kind !== 'border' || action.edges === 'all' || action.edges === 'none') {
    return width * height;
  }
  if (action.edges === 'outline') {
    return width * height - Math.max(0, width - 2) * Math.max(0, height - 2);
  }
  return action.edges === 'top' || action.edges === 'bottom' ? width : height;
}

function buildCompoundBorderEdits(
  action: Extract<StyleAction, { kind: 'border_compound' }>,
  rect: GridRect
): SpreadsheetCellStyleEdit[] {
  const withColor = (border: Extract<StyleAction, { kind: 'border' }>) => ({
    ...border,
    ...(action.color !== undefined ? { color: action.color } : {}),
  });
  if (action.preset === 'bottom_double') {
    return buildBorderEdits(
      withColor({ kind: 'border', edges: 'bottom', style: 'double' }),
      rect
    );
  }
  const top = buildBorderEdits(
    withColor({ kind: 'border', edges: 'top', style: 'thin' }),
    rect
  );
  const bottom = buildBorderEdits(
    withColor({
      kind: 'border',
      edges: 'bottom',
      style: action.preset === 'top_thick_bottom' ? 'thick' : 'thin',
    }),
    rect
  );
  return [...top, ...bottom];
}

function buildBorderEdits(
  action: Extract<StyleAction, { kind: 'border' }>,
  rect: GridRect
): SpreadsheetCellStyleEdit[] {
  const edits: SpreadsheetCellStyleEdit[] = [];
  const directive = (edges: 'all' | 'outline' | 'top' | 'bottom' | 'left' | 'right') => ({
    edges,
    style: action.style ?? ('thin' as const),
    ...(action.color !== undefined ? { color: action.color } : {}),
  });
  for (let row = rect.minRow; row <= rect.maxRow; row += 1) {
    for (let col = rect.minCol; col <= rect.maxCol; col += 1) {
      const cell = refFromPos({ row, col });
      if (action.edges === 'none') {
        edits.push({ cell, border: null });
        continue;
      }
      if (action.edges === 'all') {
        edits.push({ cell, border: directive('all') });
        continue;
      }
      // The edges of THIS cell lying on the rect line the action strokes:
      // outline = the perimeter, a single edge = that side's edge line.
      const edges: Array<'top' | 'bottom' | 'left' | 'right'> = [];
      if ((action.edges === 'outline' || action.edges === 'top') && row === rect.minRow)
        edges.push('top');
      if ((action.edges === 'outline' || action.edges === 'bottom') && row === rect.maxRow)
        edges.push('bottom');
      if ((action.edges === 'outline' || action.edges === 'left') && col === rect.minCol)
        edges.push('left');
      if ((action.edges === 'outline' || action.edges === 'right') && col === rect.maxCol)
        edges.push('right');
      // A single-cell outline is all four edges: one whole-cell entry.
      if (action.edges === 'outline' && edges.length === 4) {
        edits.push({ cell, border: directive('outline') });
        continue;
      }
      for (const edge of edges) edits.push({ cell, border: directive(edge) });
    }
  }
  return edits;
}

/**
 * The `set_cells` edit replaying a content entry into `activeCell`.
 * Formulas rewrite relative refs by (active - origin) with Excel copy
 * semantics (`$` anchors pin per axis, off-grid collapses to #REF!); plain
 * values re-enter verbatim; '' clears (a bare cell_ref edit).
 */
export function repeatContentEdit(
  template: { content: string; origin: string },
  activeCell: string
): SpreadsheetCellEdit {
  const origin = parseCellRef(template.origin);
  const active = parseCellRef(activeCell);
  const cellRef = active ? `${spreadsheetColumnLabel(active.column)}${active.row}` : activeCell;
  if (template.content.startsWith('=')) {
    const rowOffset = origin && active ? active.row - origin.row : 0;
    const colOffset = origin && active ? active.column - origin.column : 0;
    return { cell_ref: cellRef, formula: rewriteFormulaReferences(template.content, rowOffset, colOffset) };
  }
  if (template.content !== '') return { cell_ref: cellRef, value: template.content };
  return { cell_ref: cellRef }; // value and formula both omitted = clear
}

/**
 * The structural op re-running an insert/delete at the current selection:
 * the selection's span on the op's axis is the count, applied at its
 * leading edge — Excel re-derives both from the selection, so a captured
 * 1-row insert repeated over 3 selected rows inserts 3 (rect rows are
 * 1-based, cols 0-based; the ops take 1-based indices on both axes).
 */
export function repeatStructuralOperation(
  template: { action: 'insert_rows' | 'delete_rows' | 'insert_cols' | 'delete_cols' },
  sheetName: string,
  rect: GridRect
): SpreadsheetOperation {
  if (template.action === 'insert_rows' || template.action === 'delete_rows') {
    const count = rect.maxRow - rect.minRow + 1;
    return { type: template.action, sheet_name: sheetName, row: rect.minRow, count };
  }
  const count = rect.maxCol - rect.minCol + 1;
  return { type: template.action, sheet_name: sheetName, col: rect.minCol + 1, count };
}

/** One `set_column_width` per selected column (1-based), all at the captured px. */
export function repeatColumnWidthOperations(
  template: { width: number },
  sheetName: string,
  rect: GridRect
): SpreadsheetOperation[] {
  const operations: SpreadsheetOperation[] = [];
  for (let col = rect.minCol; col <= rect.maxCol; col += 1) {
    operations.push({ type: 'set_column_width', sheet_name: sheetName, col: col + 1, width: template.width });
  }
  return operations;
}

/** One `set_row_height` per selected row, all at the captured px. */
export function repeatRowHeightOperations(
  template: { height: number },
  sheetName: string,
  rect: GridRect
): SpreadsheetOperation[] {
  const operations: SpreadsheetOperation[] = [];
  for (let row = rect.minRow; row <= rect.maxRow; row += 1) {
    operations.push({ type: 'set_row_height', sheet_name: sheetName, row, height: template.height });
  }
  return operations;
}
