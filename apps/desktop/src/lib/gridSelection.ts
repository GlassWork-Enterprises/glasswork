/**
 * Pure spreadsheet-grid selection and edit-mode logic. The SpreadsheetGrid
 * component delegates here so Excel-grade navigation semantics (anchor/focus
 * ranges, Enter vs Edit cell modes, data-edge scans) stay unit-testable.
 */

import { parseCellRef, spreadsheetColumnLabel } from '@/lib/spreadsheetA1';

export type GridDirection = 'up' | 'down' | 'left' | 'right';

/** Grid position: `row` is 1-based, `col` is 0-based (matches parseCellRef). */
export interface GridPos {
  row: number;
  col: number;
}

/**
 * Selection as {anchor, focus}. The anchor is the ACTIVE cell (keeps the
 * ring, feeds the formula bar); the focus is the extension endpoint moved by
 * Shift+Arrow / Shift+Click / drag. Equal anchor and focus = single cell.
 */
export interface GridSelection {
  anchor: GridPos;
  focus: GridPos;
}

/** Inclusive rectangle; `minCol`/`maxCol` are 0-based, rows 1-based. */
export interface GridRect {
  minRow: number;
  maxRow: number;
  minCol: number;
  maxCol: number;
}

export function posFromRef(ref: string): GridPos | null {
  const parsed = parseCellRef(ref);
  return parsed ? { row: parsed.row, col: parsed.column } : null;
}

export function refFromPos(pos: GridPos): string {
  return `${spreadsheetColumnLabel(pos.col)}${pos.row}`;
}

export function samePos(a: GridPos, b: GridPos): boolean {
  return a.row === b.row && a.col === b.col;
}

export function collapseTo(pos: GridPos): GridSelection {
  return { anchor: pos, focus: pos };
}

/** Extend keeps the anchor and moves the focus (Shift+Arrow / Shift+Click). */
export function extendTo(selection: GridSelection, focus: GridPos): GridSelection {
  return { anchor: selection.anchor, focus };
}

export function isSingleCell(selection: GridSelection): boolean {
  return samePos(selection.anchor, selection.focus);
}

export function selectionRect(selection: GridSelection): GridRect {
  return {
    minRow: Math.min(selection.anchor.row, selection.focus.row),
    maxRow: Math.max(selection.anchor.row, selection.focus.row),
    minCol: Math.min(selection.anchor.col, selection.focus.col),
    maxCol: Math.max(selection.anchor.col, selection.focus.col),
  };
}

/** Toolbar label: "K148" for a single cell, "K148:L152" for a range. */
export function selectionLabel(selection: GridSelection): string {
  if (isSingleCell(selection)) return refFromPos(selection.anchor);
  const rect = selectionRect(selection);
  const start = refFromPos({ row: rect.minRow, col: rect.minCol });
  const end = refFromPos({ row: rect.maxRow, col: rect.maxCol });
  return `${start}:${end}`;
}

/** Toolbar label for an ordered, non-contiguous selection. */
export function selectionAreasLabel(areas: GridSelection[]): string {
  return areas.map(selectionLabel).join(', ');
}

/** Smallest rectangle containing every rect (used only for placement/scroll geometry). */
export function unionRects(rects: GridRect[]): GridRect | null {
  if (rects.length === 0) return null;
  return rects.slice(1).reduce<GridRect>(
    (union, rect) => ({
      minRow: Math.min(union.minRow, rect.minRow),
      maxRow: Math.max(union.maxRow, rect.maxRow),
      minCol: Math.min(union.minCol, rect.minCol),
      maxCol: Math.max(union.maxCol, rect.maxCol),
    }),
    { ...rects[0] }
  );
}

/** All cell refs in the rect, row-major. Callers bound the rect first. */
export function rectCellRefs(rect: GridRect): string[] {
  const refs: string[] = [];
  for (let row = rect.minRow; row <= rect.maxRow; row += 1) {
    for (let col = rect.minCol; col <= rect.maxCol; col += 1) {
      refs.push(refFromPos({ row, col }));
    }
  }
  return refs;
}

/** Intersect two rects; null when they do not overlap. */
export function intersectRect(a: GridRect, b: GridRect): GridRect | null {
  const rect = {
    minRow: Math.max(a.minRow, b.minRow),
    maxRow: Math.min(a.maxRow, b.maxRow),
    minCol: Math.max(a.minCol, b.minCol),
    maxCol: Math.min(a.maxCol, b.maxCol),
  };
  if (rect.minRow > rect.maxRow || rect.minCol > rect.maxCol) return null;
  return rect;
}

/**
 * Cmd/Ctrl selection toggle. A candidate that does not touch the existing
 * selection is appended; an overlapping candidate removes its intersection
 * from every selected area. Rectangle subtraction can produce up to four
 * smaller rectangles, which is how an individual cell can be deselected
 * from the middle of a larger range without inventing per-cell state.
 */
export function toggleSelectionAreas(
  areas: GridSelection[],
  candidate: GridSelection
): GridSelection[] {
  const candidateRect = selectionRect(candidate);
  const overlaps = areas.some((area) => intersectRect(selectionRect(area), candidateRect));
  const next = overlaps
    ? areas.flatMap((area) => subtractRect(selectionRect(area), candidateRect).map(rectSelection))
    : [...areas, candidate];
  return next.filter(
    (area, index, all) =>
      all.findIndex((other) => selectionLabel(other) === selectionLabel(area)) === index
  );
}

/** `source - removed`, represented as non-overlapping rectangles. */
function subtractRect(source: GridRect, removed: GridRect): GridRect[] {
  const overlap = intersectRect(source, removed);
  if (!overlap) return [source];
  const remaining: GridRect[] = [];
  if (source.minRow < overlap.minRow) {
    remaining.push({
      minRow: source.minRow,
      maxRow: overlap.minRow - 1,
      minCol: source.minCol,
      maxCol: source.maxCol,
    });
  }
  if (overlap.maxRow < source.maxRow) {
    remaining.push({
      minRow: overlap.maxRow + 1,
      maxRow: source.maxRow,
      minCol: source.minCol,
      maxCol: source.maxCol,
    });
  }
  if (source.minCol < overlap.minCol) {
    remaining.push({
      minRow: overlap.minRow,
      maxRow: overlap.maxRow,
      minCol: source.minCol,
      maxCol: overlap.minCol - 1,
    });
  }
  if (overlap.maxCol < source.maxCol) {
    remaining.push({
      minRow: overlap.minRow,
      maxRow: overlap.maxRow,
      minCol: overlap.maxCol + 1,
      maxCol: source.maxCol,
    });
  }
  return remaining;
}

export function clampPos(pos: GridPos, bounds: GridRect): GridPos {
  return {
    row: Math.min(Math.max(pos.row, bounds.minRow), bounds.maxRow),
    col: Math.min(Math.max(pos.col, bounds.minCol), bounds.maxCol),
  };
}

// ── Header (full row/column) selection ──────────────────────────────
//
// Clicking a row number selects the full row; clicking a column letter
// selects the full column; drag / Shift+click across headers extends the
// span. The component records which axis the header selection runs along
// (rows or cols) so the structural insert/delete ops — which need only
// indices — stay valid even after the virtual extents grow.

export type HeaderAxis = 'rows' | 'cols';

/**
 * Selection for a header click at `anchorIndex` extended to `focusIndex`
 * (equal for a plain click): full rows or columns spanning the cross
 * extent of `bounds`. Indices follow GridPos: rows 1-based, cols 0-based.
 */
export function headerSelection(
  axis: HeaderAxis,
  anchorIndex: number,
  focusIndex: number,
  bounds: GridRect
): GridSelection {
  return axis === 'rows'
    ? {
        anchor: { row: anchorIndex, col: bounds.minCol },
        focus: { row: focusIndex, col: bounds.maxCol },
      }
    : {
        anchor: { row: bounds.minRow, col: anchorIndex },
        focus: { row: bounds.maxRow, col: focusIndex },
      };
}

/**
 * The selected span along the header axis as the 1-based `start` plus
 * `count` the insert/delete row/col ops take (cols convert from 0-based).
 */
export function headerSpan(
  axis: HeaderAxis,
  selection: GridSelection
): { start: number; count: number } {
  const rect = selectionRect(selection);
  return axis === 'rows'
    ? { start: rect.minRow, count: rect.maxRow - rect.minRow + 1 }
    : { start: rect.minCol + 1, count: rect.maxCol - rect.minCol + 1 };
}

/** Excel-style header label: rows "5:7", columns "B:D". */
export function headerSelectionLabel(axis: HeaderAxis, selection: GridSelection): string {
  const rect = selectionRect(selection);
  return axis === 'rows'
    ? `${rect.minRow}:${rect.maxRow}`
    : `${spreadsheetColumnLabel(rect.minCol)}:${spreadsheetColumnLabel(rect.maxCol)}`;
}

/** A structural (insert/delete row/col) action offered for a header selection. */
export interface StructuralAction {
  label: string;
  kind: 'insert_rows' | 'delete_rows' | 'insert_cols' | 'delete_cols';
  /** 1-based row/col the op starts at (insert = before this index). */
  index: number;
  count: number;
}

/**
 * Context-menu entries for a header selection: insert before/after the
 * span plus delete it, labeled Excel-style ("Insert 2 rows above",
 * "Delete columns B:D"). Element 0 is the insert-above/left action the
 * mod+Shift+Plus shortcut fires; element 2 is mod+Minus's delete.
 */
export function structuralActions(axis: HeaderAxis, selection: GridSelection): StructuralAction[] {
  const { start, count } = headerSpan(axis, selection);
  const rect = selectionRect(selection);
  if (axis === 'rows') {
    const noun = count === 1 ? 'row' : 'rows';
    const target = count === 1 ? `${rect.minRow}` : `${rect.minRow}:${rect.maxRow}`;
    return [
      { label: `Insert ${count} ${noun} above`, kind: 'insert_rows', index: start, count },
      { label: `Insert ${count} ${noun} below`, kind: 'insert_rows', index: start + count, count },
      { label: `Delete ${noun} ${target}`, kind: 'delete_rows', index: start, count },
    ];
  }
  const noun = count === 1 ? 'column' : 'columns';
  const target =
    count === 1
      ? spreadsheetColumnLabel(rect.minCol)
      : `${spreadsheetColumnLabel(rect.minCol)}:${spreadsheetColumnLabel(rect.maxCol)}`;
  return [
    { label: `Insert ${count} ${noun} left`, kind: 'insert_cols', index: start, count },
    { label: `Insert ${count} ${noun} right`, kind: 'insert_cols', index: start + count, count },
    { label: `Delete ${noun} ${target}`, kind: 'delete_cols', index: start, count },
  ];
}

// ── Select-all (mod+A) ──────────────────────────────────────────────────
//
// Excel Ctrl/Cmd+A semantics: the first press selects the current REGION —
// the contiguous data block around the active cell, bounded by blank rows
// and columns (diagonal neighbors join, like Excel's current region). A
// press while the selection already covers exactly that region — i.e. a
// second consecutive press — expands to the used range, as does a press on
// a blank active cell. Stateless on purpose: comparing the selection to the
// region detects the second press, so any interleaved selection change
// naturally resets to the first stage (this is also Excel's actual rule).

export function sameRect(a: GridRect, b: GridRect): boolean {
  return (
    a.minRow === b.minRow && a.maxRow === b.maxRow && a.minCol === b.minCol && a.maxCol === b.maxCol
  );
}

/** Selection covering the rect, anchored at its top-left. */
export function rectSelection(rect: GridRect): GridSelection {
  return {
    anchor: { row: rect.minRow, col: rect.minCol },
    focus: { row: rect.maxRow, col: rect.maxCol },
  };
}

/**
 * The contiguous data region containing `pos`: grow a rect from the cell
 * until every neighboring row and column (including diagonals — the scan
 * spans run one past the rect on each side) is blank. Null when `pos`
 * itself is blank. Bounded by `bounds`, so callers pass the used range.
 */
export function dataRegionRect(
  occupied: (row: number, col: number) => boolean,
  pos: GridPos,
  bounds: GridRect
): GridRect | null {
  if (
    pos.row < bounds.minRow ||
    pos.row > bounds.maxRow ||
    pos.col < bounds.minCol ||
    pos.col > bounds.maxCol ||
    !occupied(pos.row, pos.col)
  ) {
    return null;
  }
  const rect: GridRect = { minRow: pos.row, maxRow: pos.row, minCol: pos.col, maxCol: pos.col };

  // A boundary line (the row above/below or the column beside the rect)
  // blocks growth only once every cell in its scan span — one past the rect
  // on both ends, for the diagonal joins — is blank. Rescanning whole lines
  // every iteration is O(height^2) occupied() calls on tall regions (a dense
  // 8192-row column cost ~33.6M calls, a multi-second synchronous block), so
  // each side memoizes the span it already verified blank and rechecks only
  // newly exposed cells: the memo extends when the rect grows along the
  // perpendicular axis and resets when the rect grows into the side (a fresh
  // line becomes that boundary). The fixpoint — every boundary line blank
  // across its full current span — is unchanged.
  type Side = 'top' | 'bottom' | 'left' | 'right';
  const verifiedBlank: Record<Side, { lo: number; hi: number } | null> = {
    top: null,
    bottom: null,
    left: null,
    right: null,
  };
  /** True when the side's line has data in [lo, hi]; else records it blank. */
  const lineHasData = (
    side: Side,
    at: (along: number) => boolean,
    lo: number,
    hi: number
  ): boolean => {
    const scan = (from: number, to: number) => {
      for (let along = from; along <= to; along += 1) if (at(along)) return true;
      return false;
    };
    const span = verifiedBlank[side];
    if (span ? scan(lo, span.lo - 1) || scan(span.hi + 1, hi) : scan(lo, hi)) return true;
    verifiedBlank[side] = { lo, hi };
    return false;
  };

  let grew = true;
  while (grew) {
    grew = false;
    const colFrom = Math.max(rect.minCol - 1, bounds.minCol);
    const colTo = Math.min(rect.maxCol + 1, bounds.maxCol);
    if (
      rect.minRow > bounds.minRow &&
      lineHasData('top', (col) => occupied(rect.minRow - 1, col), colFrom, colTo)
    ) {
      rect.minRow -= 1;
      verifiedBlank.top = null;
      grew = true;
    }
    if (
      rect.maxRow < bounds.maxRow &&
      lineHasData('bottom', (col) => occupied(rect.maxRow + 1, col), colFrom, colTo)
    ) {
      rect.maxRow += 1;
      verifiedBlank.bottom = null;
      grew = true;
    }
    const rowFrom = Math.max(rect.minRow - 1, bounds.minRow);
    const rowTo = Math.min(rect.maxRow + 1, bounds.maxRow);
    if (
      rect.minCol > bounds.minCol &&
      lineHasData('left', (row) => occupied(row, rect.minCol - 1), rowFrom, rowTo)
    ) {
      rect.minCol -= 1;
      verifiedBlank.left = null;
      grew = true;
    }
    if (
      rect.maxCol < bounds.maxCol &&
      lineHasData('right', (row) => occupied(row, rect.maxCol + 1), rowFrom, rowTo)
    ) {
      rect.maxCol += 1;
      verifiedBlank.right = null;
      grew = true;
    }
  }
  return rect;
}

/**
 * Target rect for one mod+A press: the active cell's data region, or the
 * used range when the active cell is blank OR the region is already exactly
 * selected (the second consecutive press).
 */
export function selectAllRect(
  occupied: (row: number, col: number) => boolean,
  selection: GridSelection,
  usedRange: GridRect
): GridRect {
  const region = dataRegionRect(occupied, selection.anchor, usedRange);
  if (!region) return usedRange;
  if (sameRect(selectionRect(selection), region)) return usedRange;
  return region;
}

/**
 * Staleness guard for async select-all: model mode fetches the used range
 * before resolving the mod+A target, and a user action during that await
 * must win. The press is stale — apply nothing — when the selection STATE
 * OBJECT changed (identity, not deep equality: every selection setter
 * builds a fresh object, and a false positive only costs a re-press) or a
 * cell edit began (applying would discard the draft via the edit reset).
 */
export function selectAllIsStale(
  captured: GridSelection,
  current: GridSelection,
  editing: boolean
): boolean {
  return editing || current !== captured;
}

export function arrowDirection(key: string): GridDirection | null {
  switch (key) {
    case 'ArrowUp':
      return 'up';
    case 'ArrowDown':
      return 'down';
    case 'ArrowLeft':
      return 'left';
    case 'ArrowRight':
      return 'right';
    default:
      return null;
  }
}

/** One step in a direction, clamped to bounds. */
export function movePos(pos: GridPos, direction: GridDirection, bounds: GridRect): GridPos {
  const next = {
    row: pos.row + (direction === 'down' ? 1 : direction === 'up' ? -1 : 0),
    col: pos.col + (direction === 'right' ? 1 : direction === 'left' ? -1 : 0),
  };
  return clampPos(next, bounds);
}

// ── Edit modes ──────────────────────────────────────────────────────────
//
// Excel's two cell-editing modes:
// - 'enter' (start typing on a selected cell): arrows COMMIT and move the
//   selection in that direction.
// - 'edit' (F2 or double-click): arrows move the text caret.
// Enter/Tab commit and move (down/up, right/left with Shift) in both modes;
// Esc cancels; F2 toggles between the modes.

export type GridEditMode = 'enter' | 'edit';

export type EditorKeyAction =
  | { kind: 'commit'; move: GridDirection | null }
  | { kind: 'cancel' }
  | { kind: 'toggleMode' }
  /** Let the input handle the key (caret movement, text entry). */
  | { kind: 'caret' };

export function editorKeyAction(
  mode: GridEditMode,
  key: string,
  shiftKey: boolean,
  ctrlKey = false
): EditorKeyAction {
  // Excel parity: Ctrl+Enter commits without moving the selection.
  if (key === 'Enter' && ctrlKey) return { kind: 'commit', move: null };
  if (key === 'Enter') return { kind: 'commit', move: shiftKey ? 'up' : 'down' };
  if (key === 'Tab') return { kind: 'commit', move: shiftKey ? 'left' : 'right' };
  if (key === 'Escape') return { kind: 'cancel' };
  if (key === 'F2') return { kind: 'toggleMode' };
  const direction = arrowDirection(key);
  if (direction && mode === 'enter') return { kind: 'commit', move: direction };
  return { kind: 'caret' };
}

// ── Data-edge scan (fallback grids without a linked model) ──────────────

/**
 * Excel Ctrl/Cmd+Arrow semantics over a local occupancy predicate: from an
 * occupied cell whose neighbor is occupied, jump to the end of the run;
 * otherwise jump to the next occupied cell; otherwise to the bounds edge in
 * that direction with `foundData: false`.
 */
export function scanDataEdge(
  occupied: (row: number, col: number) => boolean,
  pos: GridPos,
  direction: GridDirection,
  bounds: GridRect
): { pos: GridPos; foundData: boolean } {
  const vertical = direction === 'up' || direction === 'down';
  const forward = direction === 'down' || direction === 'right';
  const step = forward ? 1 : -1;
  const limit = vertical
    ? forward
      ? bounds.maxRow
      : bounds.minRow
    : forward
      ? bounds.maxCol
      : bounds.minCol;
  const at = (along: number) => (vertical ? occupied(along, pos.col) : occupied(pos.row, along));
  const toPos = (along: number): GridPos =>
    vertical ? { row: along, col: pos.col } : { row: pos.row, col: along };

  const from = vertical ? pos.row : pos.col;
  if (from === limit) return { pos: toPos(limit), foundData: at(limit) };

  if (at(from) && at(from + step)) {
    // Inside a run: walk to its end.
    let along = from + step;
    while (along !== limit && at(along + step)) along += step;
    return { pos: toPos(along), foundData: true };
  }
  // Scan for the next occupied cell past any gap.
  for (let along = from + step; forward ? along <= limit : along >= limit; along += step) {
    if (at(along)) return { pos: toPos(along), foundData: true };
  }
  return { pos: toPos(limit), foundData: false };
}
