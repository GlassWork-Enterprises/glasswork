import { describe, expect, it } from 'vitest';
import {
  arrowDirection,
  clampPos,
  collapseTo,
  dataRegionRect,
  editorKeyAction,
  extendTo,
  headerSelection,
  headerSelectionLabel,
  headerSpan,
  intersectRect,
  isSingleCell,
  movePos,
  posFromRef,
  rectCellRefs,
  rectSelection,
  refFromPos,
  scanDataEdge,
  selectAllIsStale,
  selectAllRect,
  selectionLabel,
  selectionAreasLabel,
  selectionRect,
  structuralActions,
  toggleSelectionAreas,
  unionRects,
  type GridRect,
} from './gridSelection';

const BOUNDS: GridRect = { minRow: 1, maxRow: 100, minCol: 0, maxCol: 25 };

describe('grid positions and refs', () => {
  it('round-trips refs through posFromRef/refFromPos', () => {
    expect(posFromRef('A1')).toEqual({ row: 1, col: 0 });
    expect(posFromRef('K148')).toEqual({ row: 148, col: 10 });
    expect(refFromPos({ row: 148, col: 10 })).toBe('K148');
    expect(refFromPos({ row: 1, col: 26 })).toBe('AA1');
    expect(posFromRef('not-a-ref')).toBeNull();
  });

  it('maps arrow keys to directions', () => {
    expect(arrowDirection('ArrowUp')).toBe('up');
    expect(arrowDirection('ArrowDown')).toBe('down');
    expect(arrowDirection('ArrowLeft')).toBe('left');
    expect(arrowDirection('ArrowRight')).toBe('right');
    expect(arrowDirection('Enter')).toBeNull();
  });
});

describe('selection reducer', () => {
  it('collapses to a single cell', () => {
    const selection = collapseTo({ row: 5, col: 2 });
    expect(isSingleCell(selection)).toBe(true);
    expect(selectionLabel(selection)).toBe('C5');
  });

  it('extends the focus while keeping the anchor', () => {
    let selection = collapseTo({ row: 148, col: 10 }); // K148
    selection = extendTo(selection, { row: 152, col: 11 }); // L152
    expect(selection.anchor).toEqual({ row: 148, col: 10 });
    expect(isSingleCell(selection)).toBe(false);
    expect(selectionLabel(selection)).toBe('K148:L152');
  });

  it('labels non-contiguous areas in selection order', () => {
    expect(
      selectionAreasLabel([
        extendTo(collapseTo({ row: 1, col: 0 }), { row: 4, col: 0 }),
        extendTo(collapseTo({ row: 1, col: 2 }), { row: 4, col: 2 }),
      ])
    ).toBe('A1:A4, C1:C4');
  });

  it('normalizes an upward/leftward extension in the label and rect', () => {
    let selection = collapseTo({ row: 152, col: 11 }); // L152
    selection = extendTo(selection, { row: 148, col: 10 }); // K148
    expect(selectionLabel(selection)).toBe('K148:L152');
    expect(selectionRect(selection)).toEqual({ minRow: 148, maxRow: 152, minCol: 10, maxCol: 11 });
  });

  it('collapsing after an extension drops the range', () => {
    let selection = extendTo(collapseTo({ row: 2, col: 1 }), { row: 4, col: 1 });
    selection = collapseTo({ row: 3, col: 3 });
    expect(isSingleCell(selection)).toBe(true);
    expect(selectionLabel(selection)).toBe('D3');
  });

  it('extending back onto the anchor is a single cell again', () => {
    let selection = extendTo(collapseTo({ row: 2, col: 1 }), { row: 4, col: 1 });
    selection = extendTo(selection, { row: 2, col: 1 });
    expect(isSingleCell(selection)).toBe(true);
    expect(selectionLabel(selection)).toBe('B2');
  });

  it('enumerates rect cell refs row-major', () => {
    expect(rectCellRefs({ minRow: 2, maxRow: 3, minCol: 1, maxCol: 2 })).toEqual([
      'B2',
      'C2',
      'B3',
      'C3',
    ]);
  });

  it('intersects rects and reports non-overlap as null', () => {
    expect(
      intersectRect({ minRow: 1, maxRow: 10, minCol: 0, maxCol: 5 }, { minRow: 5, maxRow: 20, minCol: 3, maxCol: 9 })
    ).toEqual({ minRow: 5, maxRow: 10, minCol: 3, maxCol: 5 });
    expect(
      intersectRect({ minRow: 1, maxRow: 2, minCol: 0, maxCol: 1 }, { minRow: 5, maxRow: 6, minCol: 0, maxCol: 1 })
    ).toBeNull();
  });

  it('bounds non-contiguous rects for chart placement without filling their gap', () => {
    expect(
      unionRects([
        { minRow: 1, maxRow: 4, minCol: 0, maxCol: 0 },
        { minRow: 1, maxRow: 4, minCol: 4, maxCol: 4 },
      ])
    ).toEqual({ minRow: 1, maxRow: 4, minCol: 0, maxCol: 4 });
    expect(unionRects([])).toBeNull();
  });

  it('Cmd/Ctrl toggles an already-selected area off', () => {
    const first = extendTo(collapseTo({ row: 1, col: 0 }), { row: 4, col: 0 });
    const second = extendTo(collapseTo({ row: 1, col: 2 }), { row: 4, col: 2 });

    expect(toggleSelectionAreas([first, second], first).map(selectionLabel)).toEqual([
      'C1:C4',
    ]);
  });

  it('Cmd/Ctrl can remove one cell from inside a selected range', () => {
    const range = rectSelection({ minRow: 1, maxRow: 3, minCol: 0, maxCol: 2 });
    const cell = collapseTo({ row: 2, col: 1 });

    expect(toggleSelectionAreas([range], cell).map(selectionLabel)).toEqual([
      'A1:C1',
      'A3:C3',
      'A2',
      'C2',
    ]);
  });

  it('Cmd/Ctrl appends a range that does not overlap', () => {
    const first = rectSelection({ minRow: 1, maxRow: 4, minCol: 0, maxCol: 0 });
    const second = rectSelection({ minRow: 1, maxRow: 4, minCol: 2, maxCol: 2 });

    expect(toggleSelectionAreas([first], second).map(selectionLabel)).toEqual([
      'A1:A4',
      'C1:C4',
    ]);
  });
});

describe('header (full row/column) selection', () => {
  it('a row-header click spans the full column extent', () => {
    const selection = headerSelection('rows', 5, 5, BOUNDS);
    expect(selection).toEqual({
      anchor: { row: 5, col: 0 },
      focus: { row: 5, col: 25 },
    });
    expect(headerSelectionLabel('rows', selection)).toBe('5:5');
    expect(headerSpan('rows', selection)).toEqual({ start: 5, count: 1 });
  });

  it('drag/Shift+click across row headers extends the span', () => {
    const selection = headerSelection('rows', 5, 7, BOUNDS);
    expect(headerSelectionLabel('rows', selection)).toBe('5:7');
    expect(headerSpan('rows', selection)).toEqual({ start: 5, count: 3 });
  });

  it('an upward header drag normalizes the span and label', () => {
    const selection = headerSelection('rows', 7, 5, BOUNDS);
    expect(selection.anchor.row).toBe(7); // the anchor row keeps the active cell
    expect(headerSelectionLabel('rows', selection)).toBe('5:7');
    expect(headerSpan('rows', selection)).toEqual({ start: 5, count: 3 });
  });

  it('a column-header click spans the full row extent with 1-based ops span', () => {
    const selection = headerSelection('cols', 1, 3, BOUNDS); // B..D (0-based)
    expect(selection).toEqual({
      anchor: { row: 1, col: 1 },
      focus: { row: 100, col: 3 },
    });
    expect(headerSelectionLabel('cols', selection)).toBe('B:D');
    // Ops are 1-based: column B (0-based 1) starts the span at 2.
    expect(headerSpan('cols', selection)).toEqual({ start: 2, count: 3 });
  });

  it('offers insert above/below and delete for a rows selection', () => {
    expect(structuralActions('rows', headerSelection('rows', 5, 7, BOUNDS))).toEqual([
      { label: 'Insert 3 rows above', kind: 'insert_rows', index: 5, count: 3 },
      { label: 'Insert 3 rows below', kind: 'insert_rows', index: 8, count: 3 },
      { label: 'Delete rows 5:7', kind: 'delete_rows', index: 5, count: 3 },
    ]);
    expect(structuralActions('rows', headerSelection('rows', 5, 5, BOUNDS))).toEqual([
      { label: 'Insert 1 row above', kind: 'insert_rows', index: 5, count: 1 },
      { label: 'Insert 1 row below', kind: 'insert_rows', index: 6, count: 1 },
      { label: 'Delete row 5', kind: 'delete_rows', index: 5, count: 1 },
    ]);
  });

  it('offers insert left/right and delete for a cols selection', () => {
    expect(structuralActions('cols', headerSelection('cols', 1, 3, BOUNDS))).toEqual([
      { label: 'Insert 3 columns left', kind: 'insert_cols', index: 2, count: 3 },
      { label: 'Insert 3 columns right', kind: 'insert_cols', index: 5, count: 3 },
      { label: 'Delete columns B:D', kind: 'delete_cols', index: 2, count: 3 },
    ]);
    expect(structuralActions('cols', headerSelection('cols', 2, 2, BOUNDS))).toEqual([
      { label: 'Insert 1 column left', kind: 'insert_cols', index: 3, count: 1 },
      { label: 'Insert 1 column right', kind: 'insert_cols', index: 4, count: 1 },
      { label: 'Delete column C', kind: 'delete_cols', index: 3, count: 1 },
    ]);
  });
});

describe('movement and clamping', () => {
  it('moves one step per direction', () => {
    const pos = { row: 5, col: 5 };
    expect(movePos(pos, 'up', BOUNDS)).toEqual({ row: 4, col: 5 });
    expect(movePos(pos, 'down', BOUNDS)).toEqual({ row: 6, col: 5 });
    expect(movePos(pos, 'left', BOUNDS)).toEqual({ row: 5, col: 4 });
    expect(movePos(pos, 'right', BOUNDS)).toEqual({ row: 5, col: 6 });
  });

  it('clamps at the bounds edges', () => {
    expect(movePos({ row: 1, col: 0 }, 'up', BOUNDS)).toEqual({ row: 1, col: 0 });
    expect(movePos({ row: 1, col: 0 }, 'left', BOUNDS)).toEqual({ row: 1, col: 0 });
    expect(movePos({ row: 100, col: 25 }, 'down', BOUNDS)).toEqual({ row: 100, col: 25 });
    expect(movePos({ row: 100, col: 25 }, 'right', BOUNDS)).toEqual({ row: 100, col: 25 });
    expect(clampPos({ row: 500, col: -3 }, BOUNDS)).toEqual({ row: 100, col: 0 });
  });
});

describe('editor key actions (Enter vs Edit mode)', () => {
  it('Enter commits and moves down, Shift+Enter up, in both modes', () => {
    for (const mode of ['enter', 'edit'] as const) {
      expect(editorKeyAction(mode, 'Enter', false)).toEqual({ kind: 'commit', move: 'down' });
      expect(editorKeyAction(mode, 'Enter', true)).toEqual({ kind: 'commit', move: 'up' });
    }
  });

  it('Tab commits and moves right, Shift+Tab left, in both modes', () => {
    for (const mode of ['enter', 'edit'] as const) {
      expect(editorKeyAction(mode, 'Tab', false)).toEqual({ kind: 'commit', move: 'right' });
      expect(editorKeyAction(mode, 'Tab', true)).toEqual({ kind: 'commit', move: 'left' });
    }
  });

  it('arrows commit and move in Enter mode but move the caret in Edit mode', () => {
    expect(editorKeyAction('enter', 'ArrowDown', false)).toEqual({ kind: 'commit', move: 'down' });
    expect(editorKeyAction('enter', 'ArrowLeft', false)).toEqual({ kind: 'commit', move: 'left' });
    expect(editorKeyAction('edit', 'ArrowDown', false)).toEqual({ kind: 'caret' });
    expect(editorKeyAction('edit', 'ArrowLeft', false)).toEqual({ kind: 'caret' });
  });

  it('Escape cancels and F2 toggles the mode', () => {
    expect(editorKeyAction('enter', 'Escape', false)).toEqual({ kind: 'cancel' });
    expect(editorKeyAction('edit', 'Escape', false)).toEqual({ kind: 'cancel' });
    expect(editorKeyAction('enter', 'F2', false)).toEqual({ kind: 'toggleMode' });
    expect(editorKeyAction('edit', 'F2', false)).toEqual({ kind: 'toggleMode' });
  });

  it('plain characters fall through to the input', () => {
    expect(editorKeyAction('enter', 'a', false)).toEqual({ kind: 'caret' });
    expect(editorKeyAction('edit', 'Home', false)).toEqual({ kind: 'caret' });
  });
});

describe('select-all (mod+A)', () => {
  // Used range A1:H20 holding two blocks separated by blank row 5 and
  // blank column D: B2:C4 (with a diagonal outlier at A1) and F7:H9.
  const USED: GridRect = { minRow: 1, maxRow: 20, minCol: 0, maxCol: 7 };
  const cells = new Set([
    '1:0', // A1 — touches B2 only diagonally
    '2:1', '2:2', '3:1', '3:2', '4:1', '4:2', // B2:C4
    '7:5', '7:6', '7:7', '8:5', '8:6', '8:7', '9:5', '9:6', '9:7', // F7:H9
  ]);
  const occupied = (row: number, col: number) => cells.has(`${row}:${col}`);

  it('finds the contiguous block around an occupied cell, joining diagonals', () => {
    expect(dataRegionRect(occupied, { row: 3, col: 1 }, USED)).toEqual({
      minRow: 1,
      maxRow: 4,
      minCol: 0,
      maxCol: 2,
    });
    expect(dataRegionRect(occupied, { row: 8, col: 6 }, USED)).toEqual({
      minRow: 7,
      maxRow: 9,
      minCol: 5,
      maxCol: 7,
    });
  });

  it('returns null for a blank or out-of-bounds active cell', () => {
    expect(dataRegionRect(occupied, { row: 6, col: 3 }, USED)).toBeNull();
    expect(dataRegionRect(occupied, { row: 25, col: 0 }, USED)).toBeNull();
  });

  it('clamps region growth to the used range', () => {
    // A1 sits on the used-range corner; the region cannot grow past it.
    const region = dataRegionRect(occupied, { row: 1, col: 0 }, USED);
    expect(region).toEqual({ minRow: 1, maxRow: 4, minCol: 0, maxCol: 2 });
  });

  it('first press selects the data region around the active cell', () => {
    const rect = selectAllRect(occupied, collapseTo({ row: 3, col: 1 }), USED);
    expect(rect).toEqual({ minRow: 1, maxRow: 4, minCol: 0, maxCol: 2 });
    expect(rectSelection(rect)).toEqual({
      anchor: { row: 1, col: 0 },
      focus: { row: 4, col: 2 },
    });
  });

  it('a blank active cell selects the used range', () => {
    expect(selectAllRect(occupied, collapseTo({ row: 6, col: 3 }), USED)).toEqual(USED);
  });

  it('a second consecutive press (region already selected) expands to the used range', () => {
    const first = selectAllRect(occupied, collapseTo({ row: 8, col: 6 }), USED);
    expect(first).toEqual({ minRow: 7, maxRow: 9, minCol: 5, maxCol: 7 });
    const second = selectAllRect(occupied, rectSelection(first), USED);
    expect(second).toEqual(USED);
  });

  it('moving the selection between presses resets to the region stage', () => {
    const first = selectAllRect(occupied, collapseTo({ row: 8, col: 6 }), USED);
    // The user clicked away to B2's block; mod+A selects THAT region.
    expect(selectAllRect(occupied, collapseTo({ row: 2, col: 1 }), USED)).not.toEqual(USED);
    expect(selectAllRect(occupied, rectSelection(first), USED)).toEqual(USED);
  });

  it('a region spanning the whole used range expands to itself harmlessly', () => {
    const solid = (row: number, col: number) => row <= 2 && col <= 1;
    const small: GridRect = { minRow: 1, maxRow: 2, minCol: 0, maxCol: 1 };
    const first = selectAllRect(solid, collapseTo({ row: 1, col: 0 }), small);
    expect(first).toEqual(small);
    expect(selectAllRect(solid, rectSelection(first), small)).toEqual(small);
  });

  it('joins a diagonal staircase into one region (memo reset/extend interplay)', () => {
    // Each step touches the previous one only diagonally, so the rect
    // alternates row and column growth — every boundary memo both extends
    // (perpendicular growth) and resets (the boundary line moves).
    const stairs = new Set(['2:2', '3:3', '4:4', '5:5']);
    const region = dataRegionRect(
      (row, col) => stairs.has(`${row}:${col}`),
      { row: 3, col: 3 },
      BOUNDS
    );
    expect(region).toEqual({ minRow: 2, maxRow: 5, minCol: 2, maxCol: 5 });
  });

  it('finds flank data exposed only after the region grows tall', () => {
    // Column C holds rows 1-10; column B is blank except row 10. The left
    // boundary memo must recheck ONLY newly exposed rows yet still catch
    // B10 once growth reaches it.
    const occupied = (row: number, col: number) =>
      (col === 2 && row >= 1 && row <= 10) || (col === 1 && row === 10);
    expect(dataRegionRect(occupied, { row: 1, col: 2 }, BOUNDS)).toEqual({
      minRow: 1,
      maxRow: 10,
      minCol: 1,
      maxCol: 2,
    });
  });

  it('scans a tall dense column in near-linear occupied() calls', () => {
    // Perf regression guard: rescanning the blank flanking columns over the
    // FULL growing rect height each iteration is O(height^2) — ~33.6M
    // occupied() calls (a multi-second synchronous block) for this 8192-row
    // column. The incremental boundary memo needs only O(height) calls.
    const tall: GridRect = { minRow: 1, maxRow: 9000, minCol: 0, maxCol: 25 };
    let calls = 0;
    const occupied = (row: number, col: number) => {
      calls += 1;
      return col === 2 && row >= 1 && row <= 8192;
    };
    expect(dataRegionRect(occupied, { row: 1, col: 2 }, tall)).toEqual({
      minRow: 1,
      maxRow: 8192,
      minCol: 2,
      maxCol: 2,
    });
    expect(calls).toBeLessThan(100_000);
  });

  it('selectAllIsStale bails on a selection object change or an active edit', () => {
    const captured = collapseTo({ row: 3, col: 1 });
    expect(selectAllIsStale(captured, captured, false)).toBe(false);
    // Identity, not deep equality: every selection setter builds a fresh
    // object, so an equal-looking replacement still means the user acted.
    expect(selectAllIsStale(captured, collapseTo({ row: 3, col: 1 }), false)).toBe(true);
    expect(selectAllIsStale(captured, collapseTo({ row: 9, col: 4 }), false)).toBe(true);
    expect(selectAllIsStale(captured, captured, true)).toBe(true);
  });
});

describe('scanDataEdge (local fallback)', () => {
  // Occupied: B2:B6 run, then a lone B10; row 3 has C3:E3.
  const cells = new Set(['2:1', '3:1', '4:1', '5:1', '6:1', '10:1', '3:2', '3:3', '3:4']);
  const occupied = (row: number, col: number) => cells.has(`${row}:${col}`);

  it('jumps to the end of a run when inside one', () => {
    expect(scanDataEdge(occupied, { row: 2, col: 1 }, 'down', BOUNDS)).toEqual({
      pos: { row: 6, col: 1 },
      foundData: true,
    });
    expect(scanDataEdge(occupied, { row: 6, col: 1 }, 'up', BOUNDS)).toEqual({
      pos: { row: 2, col: 1 },
      foundData: true,
    });
  });

  it('jumps across a gap to the next occupied cell', () => {
    expect(scanDataEdge(occupied, { row: 6, col: 1 }, 'down', BOUNDS)).toEqual({
      pos: { row: 10, col: 1 },
      foundData: true,
    });
    expect(scanDataEdge(occupied, { row: 8, col: 1 }, 'up', BOUNDS)).toEqual({
      pos: { row: 6, col: 1 },
      foundData: true,
    });
  });

  it('scans horizontally too', () => {
    expect(scanDataEdge(occupied, { row: 3, col: 2 }, 'right', BOUNDS)).toEqual({
      pos: { row: 3, col: 4 },
      foundData: true,
    });
    expect(scanDataEdge(occupied, { row: 3, col: 10 }, 'left', BOUNDS)).toEqual({
      pos: { row: 3, col: 4 },
      foundData: true,
    });
  });

  it('returns the bounds edge with foundData false when nothing lies ahead', () => {
    expect(scanDataEdge(occupied, { row: 10, col: 1 }, 'down', BOUNDS)).toEqual({
      pos: { row: 100, col: 1 },
      foundData: false,
    });
    expect(scanDataEdge(occupied, { row: 5, col: 20 }, 'right', BOUNDS)).toEqual({
      pos: { row: 5, col: 25 },
      foundData: false,
    });
    expect(scanDataEdge(occupied, { row: 1, col: 5 }, 'up', BOUNDS)).toEqual({
      pos: { row: 1, col: 5 },
      foundData: false,
    });
  });

  it('stays put at the bounds edge', () => {
    expect(scanDataEdge(occupied, { row: 100, col: 1 }, 'down', BOUNDS)).toEqual({
      pos: { row: 100, col: 1 },
      foundData: false,
    });
  });
});
