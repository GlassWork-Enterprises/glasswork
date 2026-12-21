import { describe, expect, it } from 'vitest';
import {
  pointModeArrow,
  pointModeRefText,
  pointModeTarget,
  type PointModeState,
} from './formulaPointMode';
import type { GridPos, GridRect } from './gridSelection';

const BOUNDS: GridRect = { minRow: 1, maxRow: 100, minCol: 0, maxCol: 25 };
const B5: GridPos = { row: 5, col: 1 };

describe('pointModeArrow', () => {
  it('enters point mode when the caret is in point context', () => {
    const update = pointModeArrow('=SUM(', 5, null, B5, 'up', false, BOUNDS);
    expect(update?.text).toBe('=SUM(B4');
    expect(update?.caret).toBe(7);
    expect(update?.state.span).toEqual({ start: 5, end: 7 });
    expect(update?.state.anchor).toEqual({ row: 4, col: 1 });
  });

  it('returns null outside point context so Enter mode falls back to commit', () => {
    // After a completed ref or in plain text, arrows must not point. Typing
    // exits point mode at the component level (any editor key clears the
    // state); this null is the reducer half of that contract.
    expect(pointModeArrow('=SUM(B4', 7, null, B5, 'up', false, BOUNDS)).toBeNull();
    expect(pointModeArrow('123', 3, null, B5, 'up', false, BOUNDS)).toBeNull();
    expect(pointModeArrow('', 0, null, B5, 'up', false, BOUNDS)).toBeNull();
  });

  it('moves the phantom cursor on subsequent arrows, replacing the ref', () => {
    const first = pointModeArrow('=SUM(', 5, null, B5, 'up', false, BOUNDS);
    const second = pointModeArrow(first!.text, first!.caret, first!.state, B5, 'up', false, BOUNDS);
    expect(second?.text).toBe('=SUM(B3');
    expect(second?.state.span).toEqual({ start: 5, end: 7 });
  });

  it('preserves the draft tail beyond the caret', () => {
    const update = pointModeArrow('=SUM(,A9)', 5, null, B5, 'right', false, BOUNDS);
    expect(update?.text).toBe('=SUM(C5,A9)');
    expect(update?.caret).toBe(7);
  });

  it('Shift+arrow extends the pointed ref to a normalized range', () => {
    const first = pointModeArrow('=', 1, null, B5, 'up', false, BOUNDS); // =B4
    const range = pointModeArrow(first!.text, first!.caret, first!.state, B5, 'up', true, BOUNDS);
    expect(range?.text).toBe('=B3:B4');
    const wider = pointModeArrow(range!.text, range!.caret, range!.state, B5, 'right', true, BOUNDS);
    expect(wider?.text).toBe('=B3:C4');
  });

  it('a plain arrow after a range collapses to a single cell moving from the anchor', () => {
    const first = pointModeArrow('=', 1, null, B5, 'down', false, BOUNDS); // =B6
    const range = pointModeArrow(first!.text, first!.caret, first!.state, B5, 'down', true, BOUNDS); // =B6:B7
    const collapsed = pointModeArrow(range!.text, range!.caret, range!.state, B5, 'left', false, BOUNDS);
    expect(collapsed?.text).toBe('=A6');
  });

  it('clamps the phantom cursor at the grid bounds', () => {
    const update = pointModeArrow('=', 1, null, { row: 1, col: 0 }, 'up', false, BOUNDS);
    expect(update?.text).toBe('=A1');
  });

  it('continues from a click-inserted ref when its span still ends at the caret', () => {
    // The click-to-insert machinery seeds the same state shape; the next
    // arrow moves from the clicked cell, exactly like Excel.
    const clicked: PointModeState = {
      anchor: { row: 9, col: 3 },
      focus: { row: 9, col: 3 },
      span: { start: 1, end: 3 },
    };
    const update = pointModeArrow('=D9', 3, clicked, B5, 'down', false, BOUNDS);
    expect(update?.text).toBe('=D10');
  });

  it('key repeat: a second arrow with a stale caret still replaces the ref', () => {
    // The component corrects the caret in a requestAnimationFrame after each
    // render, so a fast second arrow (key repeat) arrives while the input
    // still reports the pre-insert caret. The active span is authoritative:
    // the ref is replaced in place, never duplicated.
    const first = pointModeArrow('=SUM(', 5, null, B5, 'up', false, BOUNDS);
    expect(first?.text).toBe('=SUM(B4');
    // Stale caret 5 (the rAF correction to 7 has not run yet).
    const second = pointModeArrow(first!.text, 5, first!.state, B5, 'up', false, BOUNDS);
    expect(second?.text).toBe('=SUM(B3');
    expect(second?.state.span).toEqual({ start: 5, end: 7 });
    expect(second?.caret).toBe(7);
  });
});

describe('pointModeTarget', () => {
  it('extends an active pointed cell to an asynchronously resolved data edge', () => {
    const first = pointModeArrow('=SUM(', 5, null, { row: 27, col: 9 }, 'up', false, BOUNDS);
    const update = pointModeTarget(
      first!.text,
      first!.caret,
      first!.state,
      first!.state.focus,
      { row: 13, col: 9 },
      true
    );
    expect(update?.text).toBe('=SUM(J13:J26');
    expect(update?.state.anchor).toEqual({ row: 26, col: 9 });
    expect(update?.state.focus).toEqual({ row: 13, col: 9 });
  });
});

describe('pointModeRefText', () => {
  it('renders a single cell or a normalized range', () => {
    expect(pointModeRefText({ row: 4, col: 1 }, { row: 4, col: 1 })).toBe('B4');
    expect(pointModeRefText({ row: 4, col: 2 }, { row: 2, col: 0 })).toBe('A2:C4');
  });

  it('keeps one sheet qualifier on a cross-sheet range', () => {
    expect(pointModeRefText({ row: 4, col: 1 }, { row: 2, col: 0 }, 'Inputs!')).toBe(
      'Inputs!A2:B4'
    );
  });
});
