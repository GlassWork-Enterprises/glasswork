/**
 * Excel formula POINT MODE, arrow-key flavor: while a cell edit in 'enter'
 * mode holds a draft like "=SUM(" with the caret after an operator, arrows
 * move a phantom cell cursor away from the edited cell and write the
 * reference under it into the draft — instead of committing the incomplete
 * formula. Shift extends the pointed ref to a range (A1:B3). Typing any
 * other key locks the ref in (the component clears the state); Enter
 * commits; Esc cancels the whole edit without committing. In 'edit' mode
 * (F2) arrows stay caret moves — this module is never consulted.
 */

import { isPointContext, type PointRefSpan } from '@/lib/formulaEdit';
import {
  movePos,
  refFromPos,
  samePos,
  selectionRect,
  type GridDirection,
  type GridPos,
  type GridRect,
} from '@/lib/gridSelection';

/** Phantom cursor {anchor, focus} plus the span its ref occupies in the draft. */
export interface PointModeState {
  anchor: GridPos;
  focus: GridPos;
  span: PointRefSpan;
}

export interface PointModeUpdate {
  state: PointModeState;
  /** Full draft text with the pointed ref inserted or replaced. */
  text: string;
  /** Caret position after the update (end of the ref). */
  caret: number;
}

/** "B4" for a single cell, normalized "A1:B3" for a range. `prefix` is a
 * preformatted sheet qualifier such as "Inputs!" for cross-sheet pointing. */
export function pointModeRefText(anchor: GridPos, focus: GridPos, prefix = ''): string {
  if (samePos(anchor, focus)) return `${prefix}${refFromPos(anchor)}`;
  const rect = selectionRect({ anchor, focus });
  const start = refFromPos({ row: rect.minRow, col: rect.minCol });
  const end = refFromPos({ row: rect.maxRow, col: rect.maxCol });
  return `${prefix}${start}:${end}`;
}

/**
 * Apply one arrow press. Returns null when the press must fall through to
 * the editor's default handling (commit-and-move in 'enter' mode): no
 * active phantom cursor and the caret is not in point context.
 */
export function pointModeArrow(
  draft: string,
  caret: number,
  state: PointModeState | null,
  /** The cell being edited; the phantom cursor's first move starts here. */
  origin: GridPos,
  direction: GridDirection,
  extend: boolean,
  bounds: GridRect,
  refPrefix = ''
): PointModeUpdate | null {
  // Active phantom cursor: move it, replacing the stored span. While point
  // mode is active the span is authoritative — the caret is corrected in a
  // requestAnimationFrame after each render, so a fast second arrow (key
  // repeat) can arrive with a stale caret; comparing span to caret here
  // would drop the state and insert a duplicate ref. The component clears
  // the state on any other keypress, so the span cannot go stale. A plain
  // arrow collapses a range and moves from the anchor (grid selection
  // rules); Shift keeps the anchor and moves the focus.
  if (state) {
    if (extend) {
      const focus = movePos(state.focus, direction, bounds);
      return replaceRef(draft, state.span, { anchor: state.anchor, focus }, refPrefix);
    }
    const pos = movePos(state.anchor, direction, bounds);
    return replaceRef(draft, state.span, { anchor: pos, focus: pos }, refPrefix);
  }
  // First arrow: enters point mode only when the caret follows an operator.
  if (!isPointContext(draft.slice(0, caret))) return null;
  const start = movePos(origin, direction, bounds);
  return replaceRef(
    draft,
    { start: caret, end: caret },
    { anchor: start, focus: start },
    refPrefix
  );
}

/**
 * Replace the active pointed reference with an explicit target. This is the
 * data-edge counterpart to `pointModeArrow`: Cmd/Ctrl+Shift+Arrow resolves
 * the edge asynchronously, then lands here to extend the same phantom range
 * without committing the formula draft.
 */
export function pointModeTarget(
  draft: string,
  caret: number,
  state: PointModeState | null,
  origin: GridPos,
  target: GridPos,
  extend: boolean,
  refPrefix = ''
): PointModeUpdate | null {
  if (state) {
    return replaceRef(
      draft,
      state.span,
      extend
        ? { anchor: state.anchor, focus: target }
        : { anchor: target, focus: target },
      refPrefix
    );
  }
  if (!isPointContext(draft.slice(0, caret))) return null;
  return replaceRef(
    draft,
    { start: caret, end: caret },
    {
      anchor: extend ? origin : target,
      focus: target,
    },
    refPrefix
  );
}

function replaceRef(
  draft: string,
  span: PointRefSpan,
  cursor: { anchor: GridPos; focus: GridPos },
  refPrefix = ''
): PointModeUpdate {
  const ref = pointModeRefText(cursor.anchor, cursor.focus, refPrefix);
  const end = span.start + ref.length;
  return {
    state: { ...cursor, span: { start: span.start, end } },
    text: draft.slice(0, span.start) + ref + draft.slice(span.end),
    caret: end,
  };
}
