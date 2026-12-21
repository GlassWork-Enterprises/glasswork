import { describe, expect, it } from 'vitest';
import {
  buildStyleActionEdits,
  repeatColumnWidthOperations,
  repeatContentEdit,
  repeatRowHeightOperations,
  repeatStructuralOperation,
  styleActionCellCount,
  type RepeatTemplate,
  type StyleAction,
} from './repeatAction';
import { buildFillEdits } from './gridFill';
import type { GridRect } from './gridSelection';

// Rows 1-based, cols 0-based (GridRect): B4:C6.
const RECT: GridRect = { minRow: 4, maxRow: 6, minCol: 1, maxCol: 2 };

describe('repeatContentEdit', () => {
  it('rewrites relative formula refs by (active - origin)', () => {
    // The user's repro: "=D7" entered in E7, repeated one row down in E8.
    expect(repeatContentEdit({ content: '=D7', origin: 'E7' }, 'E8')).toEqual({
      cell_ref: 'E8',
      formula: '=D8',
    });
    expect(repeatContentEdit({ content: '=SUM(A1:B2)', origin: 'C3' }, 'E6')).toEqual({
      cell_ref: 'E6',
      formula: '=SUM(C4:D5)',
    });
  });

  it('re-enters the formula unchanged when repeated on the origin cell', () => {
    expect(repeatContentEdit({ content: '=D7*2', origin: 'E7' }, 'E7')).toEqual({
      cell_ref: 'E7',
      formula: '=D7*2',
    });
  });

  it('preserves $ anchors per axis', () => {
    // E7 -> F9 is (+2 rows, +1 col): $D$7 pinned, D$7 shifts cols only,
    // $D7 shifts rows only.
    expect(repeatContentEdit({ content: '=$D$7+D$7+$D7', origin: 'E7' }, 'F9')).toEqual({
      cell_ref: 'F9',
      formula: '=$D$7+E$7+$D9',
    });
  });

  it('collapses refs shifted off-grid to #REF!', () => {
    expect(repeatContentEdit({ content: '=A1', origin: 'B2' }, 'A1')).toEqual({
      cell_ref: 'A1',
      formula: '=#REF!',
    });
  });

  it('repeats plain values verbatim', () => {
    expect(repeatContentEdit({ content: '4242', origin: 'B2' }, 'C9')).toEqual({
      cell_ref: 'C9',
      value: '4242',
    });
  });

  it('repeats a cleared entry as a bare cell_ref edit (clear)', () => {
    expect(repeatContentEdit({ content: '', origin: 'B2' }, 'C9')).toEqual({ cell_ref: 'C9' });
  });
});

describe('repeatStructuralOperation', () => {
  // Excel re-derives BOTH anchor and count from the current selection:
  // a 1-row insert repeated over a 3-row selection inserts 3 rows.
  it('re-runs row ops at the selection top with the selection row span as count', () => {
    // RECT spans rows 4..6 = 3 rows.
    expect(repeatStructuralOperation({ action: 'insert_rows' }, 'Sheet1', RECT)).toEqual({
      type: 'insert_rows',
      sheet_name: 'Sheet1',
      row: 4,
      count: 3,
    });
    expect(repeatStructuralOperation({ action: 'delete_rows' }, 'Sheet1', RECT)).toEqual({
      type: 'delete_rows',
      sheet_name: 'Sheet1',
      row: 4,
      count: 3,
    });
  });

  it('re-runs column ops at the selection left edge, 1-based, with the column span as count', () => {
    // RECT spans cols 1..2 (0-based) = 2 columns, left edge B = col 2 (1-based).
    expect(repeatStructuralOperation({ action: 'insert_cols' }, 'Sheet1', RECT)).toEqual({
      type: 'insert_cols',
      sheet_name: 'Sheet1',
      col: 2,
      count: 2,
    });
    expect(repeatStructuralOperation({ action: 'delete_cols' }, 'Sheet1', RECT)).toEqual({
      type: 'delete_cols',
      sheet_name: 'Sheet1',
      col: 2,
      count: 2,
    });
  });

  it('a single-cell selection repeats as a count of 1 on either axis', () => {
    const cell: GridRect = { minRow: 7, maxRow: 7, minCol: 3, maxCol: 3 };
    expect(repeatStructuralOperation({ action: 'insert_rows' }, 'Sheet1', cell)).toEqual({
      type: 'insert_rows',
      sheet_name: 'Sheet1',
      row: 7,
      count: 1,
    });
    expect(repeatStructuralOperation({ action: 'delete_cols' }, 'Sheet1', cell)).toEqual({
      type: 'delete_cols',
      sheet_name: 'Sheet1',
      col: 4,
      count: 1,
    });
  });
});

describe('fill template', () => {
  // The template captures ONLY the direction: replay re-derives the source
  // line from the CURRENT selection through the grid's fill pipeline
  // (lib/gridFill.ts buildFillEdits), so it must never grow positional
  // state. Exercised here exactly the way the grid replays it.
  it('replays through buildFillEdits at the current selection', () => {
    const template: RepeatTemplate = { kind: 'fill', direction: 'down' };
    const edits = buildFillEdits(
      (row, col) => (row === 4 && col === 2 ? { v: '9' } : undefined),
      { anchor: { row: 4, col: 2 }, focus: { row: 6, col: 2 } },
      template.direction
    );
    expect(edits).toEqual([
      { cell_ref: 'C5', value: '9' },
      { cell_ref: 'C6', value: '9' },
    ]);
  });
});

describe('buildStyleActionEdits (styles template)', () => {
  // B2:C3 — rows 1-based, cols 0-based.
  const SQUARE: GridRect = { minRow: 2, maxRow: 3, minCol: 1, maxCol: 2 };
  const CELL: GridRect = { minRow: 2, maxRow: 2, minCol: 1, maxCol: 1 };

  it('emits one bold entry per cell (result, not toggle)', () => {
    expect(buildStyleActionEdits({ kind: 'bold', bold: true }, CELL)).toEqual([
      { cell: 'B2', bold: true },
    ]);
    expect(buildStyleActionEdits({ kind: 'bold', bold: false }, SQUARE)).toEqual([
      { cell: 'B2', bold: false },
      { cell: 'C2', bold: false },
      { cell: 'B3', bold: false },
      { cell: 'C3', bold: false },
    ]);
  });

  it('emits italic and underline as explicit toggle results', () => {
    expect(buildStyleActionEdits({ kind: 'italic', italic: true }, CELL)).toEqual([
      { cell: 'B2', italic: true },
    ]);
    expect(buildStyleActionEdits({ kind: 'underline', underline: false }, CELL)).toEqual([
      { cell: 'B2', underline: false },
    ]);
  });

  it('emits font/fill color entries; null is the picker clear', () => {
    expect(buildStyleActionEdits({ kind: 'font_color', color: '#0000FF' }, CELL)).toEqual([
      { cell: 'B2', font_color: '#0000FF' },
    ]);
    expect(buildStyleActionEdits({ kind: 'fill_color', color: null }, CELL)).toEqual([
      { cell: 'B2', fill_color: null },
    ]);
  });

  it('emits align entries carrying only the pressed axes', () => {
    expect(buildStyleActionEdits({ kind: 'align', h: 'center' }, CELL)).toEqual([
      { cell: 'B2', align: { h: 'center' } },
    ]);
    expect(buildStyleActionEdits({ kind: 'align', h: 'right', v: 'middle' }, CELL)).toEqual([
      { cell: 'B2', align: { h: 'right', v: 'middle' } },
    ]);
  });

  it('border all grids every cell; style defaults to thin, color rides only when set', () => {
    expect(buildStyleActionEdits({ kind: 'border', edges: 'all' }, SQUARE)).toEqual([
      { cell: 'B2', border: { edges: 'all', style: 'thin' } },
      { cell: 'C2', border: { edges: 'all', style: 'thin' } },
      { cell: 'B3', border: { edges: 'all', style: 'thin' } },
      { cell: 'C3', border: { edges: 'all', style: 'thin' } },
    ]);
    expect(
      buildStyleActionEdits({ kind: 'border', edges: 'all', style: 'thick', color: '#C00000' }, CELL)
    ).toEqual([{ cell: 'B2', border: { edges: 'all', style: 'thick', color: '#C00000' } }]);
  });

  it('border outline strokes only the perimeter, per edge (corners carry two entries)', () => {
    expect(buildStyleActionEdits({ kind: 'border', edges: 'outline' }, SQUARE)).toEqual([
      { cell: 'B2', border: { edges: 'top', style: 'thin' } },
      { cell: 'B2', border: { edges: 'left', style: 'thin' } },
      { cell: 'C2', border: { edges: 'top', style: 'thin' } },
      { cell: 'C2', border: { edges: 'right', style: 'thin' } },
      { cell: 'B3', border: { edges: 'bottom', style: 'thin' } },
      { cell: 'B3', border: { edges: 'left', style: 'thin' } },
      { cell: 'C3', border: { edges: 'bottom', style: 'thin' } },
      { cell: 'C3', border: { edges: 'right', style: 'thin' } },
    ]);
    // Interior cells of a 3x3 outline contribute nothing.
    const wide: GridRect = { minRow: 1, maxRow: 3, minCol: 0, maxCol: 2 };
    const edits = buildStyleActionEdits({ kind: 'border', edges: 'outline' }, wide);
    expect(edits.some((edit) => edit.cell === 'B2')).toBe(false);
  });

  it('a single-cell outline collapses to one whole-cell entry', () => {
    expect(buildStyleActionEdits({ kind: 'border', edges: 'outline' }, CELL)).toEqual([
      { cell: 'B2', border: { edges: 'outline', style: 'thin' } },
    ]);
  });

  it('a single edge applies to the matching selection edge line only (Excel)', () => {
    expect(buildStyleActionEdits({ kind: 'border', edges: 'top' }, SQUARE)).toEqual([
      { cell: 'B2', border: { edges: 'top', style: 'thin' } },
      { cell: 'C2', border: { edges: 'top', style: 'thin' } },
    ]);
    expect(buildStyleActionEdits({ kind: 'border', edges: 'right' }, SQUARE)).toEqual([
      { cell: 'C2', border: { edges: 'right', style: 'thin' } },
      { cell: 'C3', border: { edges: 'right', style: 'thin' } },
    ]);
  });

  it('border none clears every cell (border: null)', () => {
    expect(buildStyleActionEdits({ kind: 'border', edges: 'none' }, SQUARE)).toEqual([
      { cell: 'B2', border: null },
      { cell: 'C2', border: null },
      { cell: 'B3', border: null },
      { cell: 'C3', border: null },
    ]);
  });

  it('builds Excel compound border presets as one mergeable style batch', () => {
    expect(
      buildStyleActionEdits({ kind: 'border_compound', preset: 'top_bottom' }, SQUARE)
    ).toEqual([
      { cell: 'B2', border: { edges: 'top', style: 'thin' } },
      { cell: 'C2', border: { edges: 'top', style: 'thin' } },
      { cell: 'B3', border: { edges: 'bottom', style: 'thin' } },
      { cell: 'C3', border: { edges: 'bottom', style: 'thin' } },
    ]);
    expect(
      buildStyleActionEdits({ kind: 'border_compound', preset: 'top_thick_bottom' }, SQUARE)
    ).toEqual([
      { cell: 'B2', border: { edges: 'top', style: 'thin' } },
      { cell: 'C2', border: { edges: 'top', style: 'thin' } },
      { cell: 'B3', border: { edges: 'bottom', style: 'thick' } },
      { cell: 'C3', border: { edges: 'bottom', style: 'thick' } },
    ]);
    expect(
      buildStyleActionEdits({ kind: 'border_compound', preset: 'bottom_double' }, SQUARE)
    ).toEqual([
      { cell: 'B3', border: { edges: 'bottom', style: 'double' } },
      { cell: 'C3', border: { edges: 'bottom', style: 'double' } },
    ]);
  });
});

describe('styleActionCellCount (style batch cap measure)', () => {
  // A1-anchored 45x45 rect — the review's repro: a 45x45 OUTLINE was
  // rejected because the cap counted the rect area (2025 > 2000) even
  // though the batch touches only the 176 perimeter cells.
  const BIG: GridRect = { minRow: 1, maxRow: 45, minCol: 0, maxCol: 44 };

  it('counts only the perimeter for an outline (45x45 = 176, not 2025)', () => {
    expect(styleActionCellCount({ kind: 'border', edges: 'outline' }, BIG)).toBe(176);
  });

  it('counts one edge line for a single-edge action', () => {
    expect(styleActionCellCount({ kind: 'border', edges: 'top' }, BIG)).toBe(45);
    expect(styleActionCellCount({ kind: 'border', edges: 'bottom' }, BIG)).toBe(45);
    expect(styleActionCellCount({ kind: 'border', edges: 'left' }, BIG)).toBe(45);
    expect(styleActionCellCount({ kind: 'border', edges: 'right' }, BIG)).toBe(45);
  });

  it('counts unique cells touched by compound border presets', () => {
    expect(styleActionCellCount({ kind: 'border_compound', preset: 'top_bottom' }, BIG)).toBe(90);
    expect(
      styleActionCellCount({ kind: 'border_compound', preset: 'top_thick_bottom' }, BIG)
    ).toBe(90);
    expect(styleActionCellCount({ kind: 'border_compound', preset: 'bottom_double' }, BIG)).toBe(45);
    const oneRow: GridRect = { minRow: 3, maxRow: 3, minCol: 0, maxCol: 4 };
    expect(styleActionCellCount({ kind: 'border_compound', preset: 'top_bottom' }, oneRow)).toBe(5);
  });

  it('counts the full area for border all/none and non-border actions', () => {
    expect(styleActionCellCount({ kind: 'border', edges: 'all' }, BIG)).toBe(2025);
    expect(styleActionCellCount({ kind: 'border', edges: 'none' }, BIG)).toBe(2025);
    expect(styleActionCellCount({ kind: 'bold', bold: true }, BIG)).toBe(2025);
    expect(styleActionCellCount({ kind: 'fill_color', color: '#FFF2CC' }, BIG)).toBe(2025);
    expect(styleActionCellCount({ kind: 'align', h: 'center' }, BIG)).toBe(2025);
  });

  it('a one-row/one-column rect never double-counts its outline', () => {
    const row: GridRect = { minRow: 2, maxRow: 2, minCol: 0, maxCol: 4 };
    const col: GridRect = { minRow: 1, maxRow: 5, minCol: 3, maxCol: 3 };
    expect(styleActionCellCount({ kind: 'border', edges: 'outline' }, row)).toBe(5);
    expect(styleActionCellCount({ kind: 'border', edges: 'outline' }, col)).toBe(5);
  });

  it('matches the unique cells buildStyleActionEdits actually emits', () => {
    const rects: GridRect[] = [
      { minRow: 2, maxRow: 2, minCol: 1, maxCol: 1 },
      { minRow: 2, maxRow: 3, minCol: 1, maxCol: 2 },
      { minRow: 1, maxRow: 6, minCol: 0, maxCol: 4 },
      { minRow: 3, maxRow: 3, minCol: 0, maxCol: 6 },
    ];
    const actions: StyleAction[] = [
      { kind: 'border', edges: 'outline' },
      { kind: 'border', edges: 'all' },
      { kind: 'border', edges: 'none' },
      { kind: 'border', edges: 'top' },
      { kind: 'border', edges: 'bottom' },
      { kind: 'border', edges: 'left' },
      { kind: 'border', edges: 'right' },
      { kind: 'bold', bold: true },
    ];
    for (const rect of rects) {
      for (const action of actions) {
        const unique = new Set(buildStyleActionEdits(action, rect).map((edit) => edit.cell));
        expect(styleActionCellCount(action, rect), `${JSON.stringify({ action, rect })}`).toBe(
          unique.size
        );
      }
    }
  });
});

describe('repeat sizing operations', () => {
  it('applies the captured width to every selected column (1-based)', () => {
    expect(repeatColumnWidthOperations({ width: 96 }, 'Sheet1', RECT)).toEqual([
      { type: 'set_column_width', sheet_name: 'Sheet1', col: 2, width: 96 },
      { type: 'set_column_width', sheet_name: 'Sheet1', col: 3, width: 96 },
    ]);
  });

  it('applies the captured height to every selected row', () => {
    expect(repeatRowHeightOperations({ height: 44 }, 'Sheet1', RECT)).toEqual([
      { type: 'set_row_height', sheet_name: 'Sheet1', row: 4, height: 44 },
      { type: 'set_row_height', sheet_name: 'Sheet1', row: 5, height: 44 },
      { type: 'set_row_height', sheet_name: 'Sheet1', row: 6, height: 44 },
    ]);
  });
});
