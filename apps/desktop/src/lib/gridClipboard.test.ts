import { describe, expect, it } from 'vitest';
import {
  buildPasteEdits,
  buildPasteSpecialEdits,
  captureClipboard,
  mergeClipboardRawContent,
  type ClipboardCellData,
  type ClipboardRawRow,
} from './gridClipboard';
import { parseFormatCycleRows } from './numberFormatCycle';
import type { GridRect } from './gridSelection';

// 2x2 source at B2:C3 (rows 2-3, cols 1-2): values with one formula at C3.
const RECT: GridRect = { minRow: 2, maxRow: 3, minCol: 1, maxCol: 2 };
const CELLS: Record<string, ClipboardCellData> = {
  '2:1': { v: '10' },
  '2:2': { v: '20' },
  '3:1': { v: '30' },
  '3:2': { v: '60', f: '=B2+B3+C2' },
};
const cellAt = (row: number, col: number) => CELLS[`${row}:${col}`];

describe('captureClipboard', () => {
  it('snapshots the rect row-major with TSV text of display values', () => {
    const buffer = captureClipboard('copy', RECT, 'Sheet1', cellAt);
    expect(buffer.text).toBe('10\t20\n30\t60');
    expect(buffer.cells).toEqual([
      [{ v: '10' }, { v: '20' }],
      [{ v: '30' }, { v: '60', f: '=B2+B3+C2' }],
    ]);
    expect(buffer.rect).toEqual(RECT);
    expect(buffer.sheetName).toBe('Sheet1');
  });

  it('captures empty cells as empty values', () => {
    const buffer = captureClipboard('copy', { minRow: 1, maxRow: 1, minCol: 0, maxCol: 1 }, 'Sheet1', () => undefined);
    expect(buffer.text).toBe('\t');
    expect(buffer.cells).toEqual([[{ v: '' }, { v: '' }]]);
  });
});

describe('buildPasteEdits (copy)', () => {
  it('writes at the anchor offset and rewrites relative formula refs', () => {
    const buffer = captureClipboard('copy', RECT, 'Sheet1', cellAt);
    // Paste at E10 (row 10, col 4): offset (+8, +3).
    const { dest, sourceClears } = buildPasteEdits(buffer, { row: 10, col: 4 }, true);
    expect(sourceClears).toEqual([]);
    expect(dest).toEqual([
      { cell_ref: 'E10', value: '10' },
      { cell_ref: 'F10', value: '20' },
      { cell_ref: 'E11', value: '30' },
      { cell_ref: 'F11', formula: '=E10+E11+F10' },
    ]);
  });

  it('turns empty source cells into destination clears', () => {
    const buffer = captureClipboard(
      'copy',
      { minRow: 1, maxRow: 1, minCol: 0, maxCol: 1 },
      'Sheet1',
      (_row, col) => (col === 0 ? { v: 'x' } : undefined)
    );
    const { dest } = buildPasteEdits(buffer, { row: 5, col: 0 }, true);
    expect(dest).toEqual([{ cell_ref: 'A5', value: 'x' }, { cell_ref: 'B5' }]);
  });
});

describe('raw value precision (mergeClipboardRawContent + paste)', () => {
  // B2 holds 0.1049 formatted "10%": the display snapshot alone would
  // re-enter 0.1 on paste — the pre-fix fill bug, now shared machinery.
  const rawRows: Record<string, ClipboardRawRow> = {
    B2: { valueJson: '0.1049', formula: null }, // number shown as "10%"
    C2: { valueJson: '"10%"', formula: null }, // TEXT that looks numeric
    B3: { valueJson: null, formula: '=B2*2' }, // formula: SQL row authoritative
    C3: { valueJson: '"42"', formula: null }, // plain-number text re-enters bare
  };
  const displayCells: Record<string, ClipboardCellData> = {
    '2:1': { v: '10%' },
    '2:2': { v: '10%' },
    '3:1': { v: '21%' },
    '3:2': { v: '42' },
  };
  const capture = () =>
    mergeClipboardRawContent(
      captureClipboard('copy', RECT, 'Sheet1', (row, col) => displayCells[`${row}:${col}`]),
      (cellRef) => rawRows[cellRef]
    );

  it('pastes the exact raw number, never the formatted display', () => {
    const { dest } = buildPasteEdits(capture(), { row: 10, col: 4 }, true);
    expect(dest[0]).toEqual({ cell_ref: 'E10', value: 0.1049 });
  });

  it('quote-forces numeric-looking text so it stays text', () => {
    const { dest } = buildPasteEdits(capture(), { row: 10, col: 4 }, true);
    expect(dest[1]).toEqual({ cell_ref: 'F10', value: "'10%" });
  });

  it('re-enters plain-number text bare and formulas from the raw read', () => {
    const { dest } = buildPasteEdits(capture(), { row: 10, col: 4 }, true);
    expect(dest[2]).toEqual({ cell_ref: 'E11', formula: '=E10*2' });
    expect(dest[3]).toEqual({ cell_ref: 'F11', value: '42' });
  });

  it('keeps the display TSV text and falls back to it where no raw row exists', () => {
    const merged = mergeClipboardRawContent(
      captureClipboard('copy', RECT, 'Sheet1', (row, col) => displayCells[`${row}:${col}`]),
      (cellRef) => (cellRef === 'B2' ? rawRows.B2 : undefined)
    );
    expect(merged.text).toBe('10%\t10%\n21%\t42');
    const { dest } = buildPasteEdits(merged, { row: 10, col: 4 }, true);
    expect(dest[0]).toEqual({ cell_ref: 'E10', value: 0.1049 });
    // Query miss: the snapshot display string stands (degraded, honest).
    expect(dest[1]).toEqual({ cell_ref: 'F10', value: '10%' });
  });

  it('does not mutate the input buffer', () => {
    const original = captureClipboard('copy', RECT, 'Sheet1', (row, col) => displayCells[`${row}:${col}`]);
    mergeClipboardRawContent(original, (cellRef) => rawRows[cellRef]);
    expect(original.cells[0][0]).toEqual({ v: '10%' });
  });

  it('preserves exact number formats and styles while enriching raw content', () => {
    const style = {
      b: true,
      bg: '#112233',
      bd: { b: { s: 'double' as const, c: '#445566' } },
    };
    const original = captureClipboard('copy', RECT, 'Sheet1', (row, col) => ({
      ...displayCells[`${row}:${col}`],
      nf: '$#,##0.00',
      st: style,
    }));
    const merged = mergeClipboardRawContent(original, (cellRef) => rawRows[cellRef]);

    expect(merged.cells[0][0]).toEqual({
      v: '10%',
      raw: 0.1049,
      nf: '$#,##0.00',
      st: style,
    });
    const paste = buildPasteSpecialEdits(
      merged,
      { row: 10, col: 4 },
      true,
      { type: 'formats', operation: 'none', skipBlanks: false, transpose: false },
      () => ({ v: 'keep', raw: 'keep' })
    );
    expect(paste.dest[0].number_format).toEqual({ code: '$#,##0.00' });
    expect(paste.styles).toContainEqual({
      cell: 'E10',
      border: { edges: 'bottom', style: 'double', color: '#445566' },
    });
  });
});

describe('buildPasteEdits (cut)', () => {
  it('relocates refs INTO the moved block and clears the full source rect', () => {
    const buffer = captureClipboard('cut', RECT, 'Sheet1', cellAt);
    // Anchor F10: offset +8 rows, +3 cols. All three refs point inside the
    // moved B2:C3 block, so they follow it (Excel move semantics).
    const { dest, sourceClears } = buildPasteEdits(buffer, { row: 10, col: 4 }, true);
    expect(dest[3]).toEqual({ cell_ref: 'F11', formula: '=E10+E11+F10' });
    expect(sourceClears).toEqual([
      { cell_ref: 'B2' },
      { cell_ref: 'C2' },
      { cell_ref: 'B3' },
      { cell_ref: 'C3' },
    ]);
  });

  it('keeps refs OUTSIDE the moved block verbatim, even relative ones', () => {
    const cells: Record<string, ClipboardCellData> = {
      '2:1': { v: '5', f: '=A1*2' }, // A1 is outside B2:C3
      '2:2': { v: '7', f: '=B2+A9' }, // B2 inside, A9 outside
      '3:1': { v: '1', f: '=$B$2' }, // absolute ref inside: moves, $ kept
      '3:2': { v: '3', f: '=SUM(B2:C3)' }, // range fully inside: moves
    };
    const buffer = captureClipboard('cut', RECT, 'Sheet1', (row, col) => cells[`${row}:${col}`]);
    const { dest } = buildPasteEdits(buffer, { row: 10, col: 4 }, true);
    expect(dest[0].formula).toBe('=A1*2');
    expect(dest[1].formula).toBe('=E10+A9');
    expect(dest[2].formula).toBe('=$E$10');
    expect(dest[3].formula).toBe('=SUM(E10:F11)');
  });

  it('excludes source cells the destination overwrites (overlapping move)', () => {
    const buffer = captureClipboard('cut', RECT, 'Sheet1', cellAt);
    // Paste at C3: destination C3:D4 overlaps source B2:C3 at C3.
    const { sourceClears } = buildPasteEdits(buffer, { row: 3, col: 2 }, true);
    expect(sourceClears).toEqual([
      { cell_ref: 'B2' },
      { cell_ref: 'C2' },
      { cell_ref: 'B3' },
    ]);
  });

  it('pasting a cut onto its own origin produces no source clears', () => {
    const buffer = captureClipboard('cut', RECT, 'Sheet1', cellAt);
    const { sourceClears } = buildPasteEdits(buffer, { row: 2, col: 1 }, true);
    expect(sourceClears).toEqual([]);
  });

  it('clears the whole source when pasting onto another sheet', () => {
    const buffer = captureClipboard('cut', RECT, 'Sheet1', cellAt);
    // Same anchor as the origin, but on a different sheet: every source
    // cell must clear (no overlap exclusion across sheets).
    const { sourceClears } = buildPasteEdits(buffer, { row: 2, col: 1 }, false);
    expect(sourceClears).toHaveLength(4);
  });
});

describe('buildPasteSpecialEdits', () => {
  const formatted = captureClipboard(
    'copy',
    { minRow: 1, maxRow: 2, minCol: 0, maxCol: 1 },
    'Sheet1',
    (row, col) => ({
      v: String(row * 10 + col),
      raw: row * 10 + col,
      nf: '$#,##0.00',
      st: { b: true, bg: '#112233' },
      ...(row === 2 && col === 1 ? { f: '=A2*2' } : {}),
    })
  );

  it('transposes values and applies arithmetic against destinations', () => {
    const result = buildPasteSpecialEdits(
      formatted,
      { row: 5, col: 2 },
      true,
      { type: 'values', operation: 'add', skipBlanks: false, transpose: true },
      () => ({ v: '5', raw: 5 })
    );
    expect(result.dest).toEqual([
      { cell_ref: 'C5', value: 15 },
      { cell_ref: 'D5', value: 25 },
      { cell_ref: 'C6', value: 16 },
      { cell_ref: 'D6', value: 26 },
    ]);
    expect(result.styles).toEqual([]);
  });

  it('pastes formats while preserving destination content', () => {
    const result = buildPasteSpecialEdits(
      formatted,
      { row: 5, col: 2 },
      true,
      { type: 'formats', operation: 'none', skipBlanks: false, transpose: false },
      () => ({ v: 'keep', raw: 'keep' })
    );
    expect(result.dest[0]).toEqual({
      cell_ref: 'C5',
      value: "'keep",
      number_format: { code: '$#,##0.00' },
    });
    expect(result.styles[0]).toMatchObject({
      cell: 'C5',
      bold: true,
      fill_color: '#112233',
    });
  });

  it('skips blank sources without touching destination cells', () => {
    const blank = captureClipboard(
      'copy',
      { minRow: 1, maxRow: 1, minCol: 0, maxCol: 1 },
      'Sheet1',
      (_row, col) => (col === 0 ? { v: '' } : { v: 'x' })
    );
    const result = buildPasteSpecialEdits(
      blank,
      { row: 3, col: 0 },
      true,
      { type: 'all', operation: 'none', skipBlanks: true, transpose: false },
      () => undefined
    );
    expect(result.dest).toEqual([{ cell_ref: 'B3', value: 'x' }]);
  });

  it('tiles one copied format across an explicitly selected destination', () => {
    const single = captureClipboard(
      'copy',
      { minRow: 1, maxRow: 1, minCol: 0, maxCol: 0 },
      'Sheet1',
      () => ({ v: '$22,293.59', raw: 22_293.59, nf: '$#,##0.00', st: { b: true } })
    );
    const result = buildPasteSpecialEdits(
      single,
      { row: 2, col: 0 },
      true,
      { type: 'formats', operation: 'none', skipBlanks: false, transpose: false },
      (row) => ({ v: String(row), raw: row }),
      { minRow: 2, maxRow: 3, minCol: 0, maxCol: 0 }
    );
    expect(result.dest).toEqual([
      { cell_ref: 'A2', value: 2, number_format: { code: '$#,##0.00' } },
      { cell_ref: 'A3', value: 3, number_format: { code: '$#,##0.00' } },
    ]);
    expect(result.styles.map((style) => style.cell)).toEqual(['A2', 'A3']);
  });
});


describe('retained scalar kinds', () => {
  const rect = { minRow: 1, maxRow: 1, minCol: 0, maxCol: 3 };
  const cells: ClipboardCellData[] = [
    { v: '#VALUE!', t: 's' },
    { v: '#VALUE!', t: 'e' },
    { v: '#VALUE!', f: '="#VALUE!"', t: 's' },
    { v: '#DIV/0!', f: '=1/0', t: 'e' },
  ];
  const capture = () => captureClipboard('copy', rect, 'Sheet1', (_row, col) => cells[col]);
  const enrich = () => mergeClipboardRawContent(capture(), (cellRef) => {
    const index = cellRef.charCodeAt(0) - 'A'.charCodeAt(0);
    return { valueJson: JSON.stringify(cells[index].v), formula: cells[index].f ?? null };
  });

  it('keeps kinds through capture and raw merge, and distinguishes same-spelling constants on copy', () => {
    const buffer = enrich();
    expect(buffer.cells[0].map((cell) => cell.t)).toEqual(['s', 'e', 's', 'e']);
    expect(buildPasteEdits(buffer, { row: 2, col: 0 }, true).dest).toEqual([
      { cell_ref: 'A2', value: "'#VALUE!" },
      { cell_ref: 'B2', value: '#VALUE!' },
      { cell_ref: 'C2', formula: '="#VALUE!"' },
      { cell_ref: 'D2', formula: '=1/0' },
    ]);
  });

  it.each([false, true])('preserves constant and formula result kinds in Paste Values (raw=%s)', (withRaw) => {
    const pasted = buildPasteSpecialEdits(
      withRaw ? enrich() : capture(), { row: 2, col: 0 }, true,
      { type: 'values', operation: 'none', skipBlanks: false, transpose: false },
      () => undefined
    );
    expect(pasted.dest).toEqual([
      { cell_ref: 'A2', value: "'#VALUE!" },
      { cell_ref: 'B2', value: '#VALUE!' },
      { cell_ref: 'C2', value: "'#VALUE!" },
      { cell_ref: 'D2', value: '#DIV/0!' },
    ]);
  });

  it('preserves typed numeric text and exact formula results in Paste Values', () => {
    const buffer = captureClipboard('copy', rect, 'Sheet1', (_row, col) => [
      { v: '00123', raw: '00123', t: 's' as const },
      { v: '42', raw: '42', t: 's' as const, f: '=TEXT(42,"0")' },
      { v: '10%', raw: 0.1049, t: 'n' as const, f: '=0.1049' },
      { v: 'TRUE', raw: true, t: 'b' as const, f: '=1=1' },
    ][col]);
    expect(buildPasteSpecialEdits(
      buffer, { row: 2, col: 0 }, true,
      { type: 'values', operation: 'none', skipBlanks: false, transpose: false },
      () => undefined
    ).dest).toEqual([
      { cell_ref: 'A2', value: "'00123" },
      { cell_ref: 'B2', value: "'42" },
      { cell_ref: 'C2', value: 0.1049 },
      { cell_ref: 'D2', value: true },
    ]);
  });

  it('keeps a true destination error when pasting only formatting', () => {
    const buffer = captureClipboard('copy', { ...rect, maxCol: 0 }, 'Sheet1', () => ({ v: '1', nf: '0.00' }));
    expect(buildPasteSpecialEdits(
      buffer, { row: 2, col: 0 }, true,
      { type: 'formats', operation: 'none', skipBlanks: false, transpose: false },
      () => ({ v: '#VALUE!', raw: '#VALUE!', t: 'e' })
    ).dest).toEqual([{ cell_ref: 'A2', value: '#VALUE!', number_format: { code: '0.00' } }]);
  });
});


it('pastes raw-only errors and text when the source snapshot has no loaded cells', () => {
  const snapshot = captureClipboard('copy', { minRow: 900, maxRow: 900, minCol: 0, maxCol: 1 }, 'Sheet1', () => undefined);
  const rows = new Map(parseFormatCycleRows([
    ['A900', '"#VALUE!"', null, null, 'e'],
    ['B900', '"#VALUE!"', null, null, 's'],
  ]).map((row) => [row.cellRef, row]));
  const buffer = mergeClipboardRawContent(snapshot, (ref) => rows.get(ref));
  expect(buildPasteEdits(buffer, { row: 2, col: 0 }, true).dest).toEqual([
    { cell_ref: 'A2', value: '#VALUE!' },
    { cell_ref: 'B2', value: "'#VALUE!" },
  ]);
});
