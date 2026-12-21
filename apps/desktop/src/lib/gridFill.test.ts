import { describe, expect, it } from 'vitest';
import {
  buildFillEdits,
  fillRects,
  parseFillRawValue,
  snapshotFillSource,
  type FillCellData,
} from './gridFill';
import { parseFormatCycleRows } from './numberFormatCycle';
import { collapseTo, refFromPos, type GridSelection } from './gridSelection';

// Source sheet fragment (rows 1-based, cols 0-based like GridPos):
// B2 value, C2 formula, D2 blank; B3 formatted value; A5/B5 for fill right.
const CELLS: Record<string, FillCellData> = {
  '2:1': { v: '10' }, // B2
  '2:2': { v: '30', f: '=A2+$A$1+B$2+$B2' }, // C2
  '3:1': { v: '0.5', nf: '0.0%' }, // B3
  '4:1': { v: '7', nf: null }, // B4: known General
  '5:0': { v: '42' }, // A5
  '5:1': { v: '84', f: '=A5*2' }, // B5
};
const cellAt = (row: number, col: number) => CELLS[`${row}:${col}`];

function selection(anchor: [number, number], focus?: [number, number]): GridSelection {
  const base = collapseTo({ row: anchor[0], col: anchor[1] });
  if (!focus) return base;
  return { anchor: base.anchor, focus: { row: focus[0], col: focus[1] } };
}

describe('fillRects', () => {
  it('multi-row fill down copies the top row into the rows below it', () => {
    const rects = fillRects({ minRow: 2, maxRow: 4, minCol: 1, maxCol: 2 }, 'down');
    expect(rects).toEqual({
      source: { minRow: 2, maxRow: 2, minCol: 1, maxCol: 2 },
      targets: { minRow: 3, maxRow: 4, minCol: 1, maxCol: 2 },
    });
  });

  it('multi-column fill right copies the left column into the columns beside it', () => {
    const rects = fillRects({ minRow: 5, maxRow: 6, minCol: 1, maxCol: 3 }, 'right');
    expect(rects).toEqual({
      source: { minRow: 5, maxRow: 6, minCol: 1, maxCol: 1 },
      targets: { minRow: 5, maxRow: 6, minCol: 2, maxCol: 3 },
    });
  });

  it('a flat selection fills from the neighbor line outside it', () => {
    // Single row: fill down copies the row ABOVE into the selection.
    expect(fillRects({ minRow: 3, maxRow: 3, minCol: 1, maxCol: 2 }, 'down')).toEqual({
      source: { minRow: 2, maxRow: 2, minCol: 1, maxCol: 2 },
      targets: { minRow: 3, maxRow: 3, minCol: 1, maxCol: 2 },
    });
    // Single column: fill right copies the column LEFT of the selection.
    expect(fillRects({ minRow: 5, maxRow: 6, minCol: 1, maxCol: 1 }, 'right')).toEqual({
      source: { minRow: 5, maxRow: 6, minCol: 0, maxCol: 0 },
      targets: { minRow: 5, maxRow: 6, minCol: 1, maxCol: 1 },
    });
  });

  it('is a no-op when the neighbor line sits off-grid', () => {
    // Top-row-only selection: no row above row 1 to fill from.
    expect(fillRects({ minRow: 1, maxRow: 1, minCol: 0, maxCol: 3 }, 'down')).toBeNull();
    // Column-A-only selection: no column left of A.
    expect(fillRects({ minRow: 2, maxRow: 6, minCol: 0, maxCol: 0 }, 'right')).toBeNull();
  });
});

describe('buildFillEdits (down)', () => {
  it('copies the top row values into every row below within the selection', () => {
    const edits = buildFillEdits(cellAt, selection([2, 1], [4, 1]), 'down');
    expect(edits).toEqual([
      { cell_ref: 'B3', value: '10' },
      { cell_ref: 'B4', value: '10' },
    ]);
  });

  it('rewrites relative formula refs by the per-target offset, $ anchors pinned per axis', () => {
    // C2 holds =A2+$A$1+B$2+$B2; two rows down shifts rows only where unpinned.
    const edits = buildFillEdits(cellAt, selection([2, 2], [4, 2]), 'down');
    expect(edits).toEqual([
      { cell_ref: 'C3', formula: '=A3+$A$1+B$2+$B3' },
      { cell_ref: 'C4', formula: '=A4+$A$1+B$2+$B4' },
    ]);
  });

  it('a blank source clears every target (bare cell_ref edits)', () => {
    // D2 is blank; filling D2:D4 down clears D3 and D4.
    const edits = buildFillEdits(cellAt, selection([2, 3], [4, 3]), 'down');
    expect(edits).toEqual([{ cell_ref: 'D3' }, { cell_ref: 'D4' }]);
  });

  it('single cell fills from the cell directly above', () => {
    const edits = buildFillEdits(cellAt, selection([3, 1]), 'down');
    expect(edits).toEqual([{ cell_ref: 'B3', value: '10' }]);
  });

  it('a top-row-only selection is a no-op', () => {
    expect(buildFillEdits(cellAt, selection([1, 0], [1, 3]), 'down')).toEqual([]);
    expect(buildFillEdits(cellAt, selection([1, 1]), 'down')).toEqual([]);
  });
});

describe('buildFillEdits (right)', () => {
  it('copies the left column into every column rightward within the selection', () => {
    // A5:C5 selected: A5's value lands in B5 and C5.
    const edits = buildFillEdits(cellAt, selection([5, 0], [5, 2]), 'right');
    expect(edits).toEqual([
      { cell_ref: 'B5', value: '42' },
      { cell_ref: 'C5', value: '42' },
    ]);
  });

  it('single cell fills from the cell directly left, shifting formula columns', () => {
    // C5 selected: B5's =A5*2 shifts one column right.
    const edits = buildFillEdits(cellAt, selection([5, 2]), 'right');
    expect(edits).toEqual([{ cell_ref: 'C5', formula: '=B5*2' }]);
  });

  it('a column-A-only selection is a no-op', () => {
    expect(buildFillEdits(cellAt, selection([5, 0]), 'right')).toEqual([]);
  });
});

describe('buildFillEdits number formats', () => {
  it('applies the source format code to the targets', () => {
    // B3:B4 selected; the top row B3 (0.5 formatted 0.0%) fills into B4.
    const edits = buildFillEdits(cellAt, selection([3, 1], [4, 1]), 'down');
    expect(edits).toEqual([{ cell_ref: 'B4', value: '0.5', number_format: { code: '0.0%' } }]);
  });

  it('a known-General source resets the target format', () => {
    // B4 (nf: null) filled into B5: 'general' resets whatever B5 had.
    const edits = buildFillEdits(cellAt, selection([4, 1], [5, 1]), 'down');
    expect(edits).toEqual([{ cell_ref: 'B5', value: '7', number_format: 'general' }]);
  });

  it('an unknown format (nf undefined) omits the directive entirely', () => {
    // B2 carries no nf: the target format is left alone (degraded fill).
    const edits = buildFillEdits(cellAt, selection([2, 1], [3, 1]), 'down');
    expect(edits[0]).toEqual({ cell_ref: 'B3', value: '10' });
    expect('number_format' in edits[0]).toBe(false);
  });

  it('a blank source with a known-null format clears content AND format', () => {
    const blankAware = (row: number, col: number): FillCellData | undefined =>
      CELLS[`${row}:${col}`] ?? { v: '', nf: null };
    const edits = buildFillEdits(blankAware, selection([2, 3], [3, 3]), 'down');
    expect(edits).toEqual([{ cell_ref: 'D3', number_format: 'general' }]);
  });
});

describe('buildFillEdits raw values', () => {
  const rawCellAt =
    (data: FillCellData) =>
    (row: number, col: number): FillCellData | undefined =>
      row === 2 && col === 1 ? data : undefined; // B2 is the only source

  it('re-enters the raw number, never the formatted display', () => {
    // 0.1049 formatted 0% displays "10%": re-entering the display would
    // silently round the source to 0.1.
    const edits = buildFillEdits(
      rawCellAt({ v: '10%', raw: 0.1049, nf: '0%' }),
      selection([2, 1], [3, 1]),
      'down'
    );
    expect(edits).toEqual([{ cell_ref: 'B3', value: 0.1049, number_format: { code: '0%' } }]);
  });

  it('quote-forces numeric-looking TEXT so it stays text', () => {
    const edits = buildFillEdits(
      rawCellAt({ v: '10%', raw: '10%', nf: null }),
      selection([2, 1], [3, 1]),
      'down'
    );
    expect(edits).toEqual([{ cell_ref: 'B3', value: "'10%", number_format: 'general' }]);
  });

  it('re-enters plain-number strings bare, matching backend hydration', () => {
    // Legacy imports store "389.9" as a string; the product classifies it
    // as a number (is_plain_number), so the fill re-enters it bare.
    const edits = buildFillEdits(
      rawCellAt({ v: '389.9', raw: '389.9', nf: null }),
      selection([2, 1], [3, 1]),
      'down'
    );
    expect(edits).toEqual([{ cell_ref: 'B3', value: '389.9', number_format: 'general' }]);
  });

  it('re-enters booleans typed', () => {
    const edits = buildFillEdits(
      rawCellAt({ v: 'TRUE', raw: true, nf: null }),
      selection([2, 1], [3, 1]),
      'down'
    );
    expect(edits).toEqual([{ cell_ref: 'B3', value: true, number_format: 'general' }]);
  });

  it('falls back to the display string when the raw is unknown', () => {
    const edits = buildFillEdits(rawCellAt({ v: '10%' }), selection([2, 1], [3, 1]), 'down');
    expect(edits).toEqual([{ cell_ref: 'B3', value: '10%' }]);
  });
});

describe('parseFillRawValue', () => {
  it('parses numbers, booleans, and non-empty strings', () => {
    expect(parseFillRawValue('0.1049')).toBe(0.1049);
    expect(parseFillRawValue('true')).toBe(true);
    expect(parseFillRawValue('"10%"')).toBe('10%');
  });

  it('returns undefined for null, empty, and unparseable raws', () => {
    expect(parseFillRawValue(null)).toBeUndefined(); // formula/legacy row
    expect(parseFillRawValue('""')).toBeUndefined();
    expect(parseFillRawValue('not json')).toBeUndefined();
    expect(parseFillRawValue('{"nested":1}')).toBeUndefined();
  });
});

describe('snapshotFillSource', () => {
  it('captures the source line so later store mutations cannot turn the fill into clears', () => {
    // Live store mimicking the grid window cache: shared mutable state.
    const store = new Map<string, FillCellData>(Object.entries(CELLS));
    const liveCellAt = (row: number, col: number) => store.get(`${row}:${col}`);
    const sel = selection([2, 1], [4, 2]);

    const snapshot = snapshotFillSource(liveCellAt, sel, 'down');
    // A concurrent cells_updated invalidation empties the cache while the
    // fill awaits its raw/format read.
    store.clear();

    const edits = buildFillEdits(
      (row, col) => snapshot.get(refFromPos({ row, col })),
      sel,
      'down'
    );
    // Values and formulas still fill from the snapshot — not silent clears.
    expect(edits).toEqual([
      { cell_ref: 'B3', value: '10' },
      { cell_ref: 'C3', formula: '=A3+$A$1+B$2+$B3' },
      { cell_ref: 'B4', value: '10' },
      { cell_ref: 'C4', formula: '=A4+$A$1+B$2+$B4' },
    ]);
  });

  it('captures only the source line and skips blanks', () => {
    const snapshot = snapshotFillSource(cellAt, selection([2, 1], [4, 3]), 'down');
    // Source row 2: B2 value, C2 formula; D2 blank stays absent.
    expect([...snapshot.keys()].sort()).toEqual(['B2', 'C2']);
  });

  it('is empty when the fill is a no-op', () => {
    expect(snapshotFillSource(cellAt, selection([1, 1]), 'down').size).toBe(0);
  });
});


describe('fill preserves retained scalar kinds', () => {
  it('retains numeric and boolean display fallback semantics without a raw read', () => {
    const cells: FillCellData[] = [{ v: '10%', t: 'n' }, { v: 'TRUE', t: 'b' }];
    expect(buildFillEdits((_row, col) => cells[col], selection([1, 0], [2, 1]), 'down')).toEqual([
      { cell_ref: 'A2', value: '10%' }, { cell_ref: 'B2', value: 'TRUE' },
    ]);
  });

  it.each([false, true])('keeps errors and identical text distinct after snapshotting (raw=%s)', (withRaw) => {
    const cells: FillCellData[] = [
      { v: '#VALUE!', t: 's' },
      { v: '#VALUE!', t: 'e' },
      { v: '00123', t: 's' },
      { v: '#VALUE!', f: '="#VALUE!"', t: 's' },
    ].map((cell) => withRaw ? { ...cell, raw: cell.v } : cell) as FillCellData[];
    const selected = selection([1, 0], [2, 3]);
    const snapshot = snapshotFillSource((_row, col) => cells[col], selected, 'down');
    expect(buildFillEdits(
      (row, col) => snapshot.get(refFromPos({ row, col })), selected, 'down'
    )).toEqual([
      { cell_ref: 'A2', value: "'#VALUE!" },
      { cell_ref: 'B2', value: '#VALUE!' },
      { cell_ref: 'C2', value: "'00123" },
      { cell_ref: 'D2', formula: '="#VALUE!"' },
    ]);
  });

  it('fills a true error rightward without quoting it as text', () => {
    expect(buildFillEdits(
      () => ({ v: '#DIV/0!', raw: '#DIV/0!', t: 'e' }),
      selection([1, 0], [1, 2]), 'right'
    )).toEqual([
      { cell_ref: 'B1', value: '#DIV/0!' },
      { cell_ref: 'C1', value: '#DIV/0!' },
    ]);
  });
});


it('fills raw-only errors and text when the source snapshot is absent', () => {
  const rows = parseFormatCycleRows([
    ['A900', '"#VALUE!"', null, null, 'e'],
    ['B900', '"#VALUE!"', null, null, 's'],
  ]);
  expect(buildFillEdits((_row, col) => ({
    v: '', raw: parseFillRawValue(rows[col].valueJson), t: rows[col].t,
  }), selection([900, 0], [901, 1]), 'down')).toEqual([
    { cell_ref: 'A901', value: '#VALUE!' },
    { cell_ref: 'B901', value: "'#VALUE!" },
  ]);
});
