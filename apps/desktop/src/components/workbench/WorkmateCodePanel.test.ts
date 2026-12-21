/** Contract tests for Workmate's spreadsheet code panel operations. */
import { describe, expect, it } from 'vitest';
import {
  buildInsertOperation,
  displaySqlValue,
  formatSqlExecutionTime,
  SQL_DISPLAY_ROW_LIMIT,
} from '@/lib/workmateCodePanel';

describe('Workmate code panel insert batch', () => {
  const anchor = { row: 2, col: 5, sheetName: 'Sheet1' }; // F2

  it('materializes headers plus data rows as ONE set_cells batch at the anchor', () => {
    const operation = buildInsertOperation(
      ['cell_ref', 'display_value'],
      [
        ['A1', '101'],
        ['A2', 201],
      ],
      anchor
    );
    expect(operation).not.toBeNull();
    if (operation?.type !== 'set_cells') throw new Error('expected set_cells');
    expect(operation.sheet_name).toBe('Sheet1');
    // Header row at the anchor, data rows below; refs are row-major.
    expect(operation.cells.map((cell) => cell.cell_ref)).toEqual([
      'F2',
      'G2',
      'F3',
      'G3',
      'F4',
      'G4',
    ]);
    expect(operation.cells[0].value).toBe('cell_ref');
    expect(operation.cells[3].value).toBe('101');
    // Numbers and booleans keep their type instead of stringifying.
    expect(operation.cells[5].value).toBe(201);
  });

  it('skips null cells so existing sheet content is not cleared', () => {
    const operation = buildInsertOperation(['a', 'b'], [[null, true]], anchor);
    if (operation?.type !== 'set_cells') throw new Error('expected set_cells');
    expect(operation.cells.map((cell) => cell.cell_ref)).toEqual(['F2', 'G2', 'G3']);
    expect(operation.cells[2].value).toBe(true);
  });

  it('serializes non-scalar values as JSON text', () => {
    const operation = buildInsertOperation(['payload'], [[{ nested: 1 }]], anchor);
    if (operation?.type !== 'set_cells') throw new Error('expected set_cells');
    expect(operation.cells[1].value).toBe('{"nested":1}');
  });

  it('returns null for an empty result instead of an empty batch', () => {
    expect(buildInsertOperation([], [], anchor)).toBeNull();
  });

  it('caps materialized rows at the display limit', () => {
    const rows = Array.from({ length: SQL_DISPLAY_ROW_LIMIT + 50 }, (_, index) => [index]);
    const operation = buildInsertOperation(['n'], rows, anchor);
    if (operation?.type !== 'set_cells') throw new Error('expected set_cells');
    // 1 header + capped data rows.
    expect(operation.cells).toHaveLength(1 + SQL_DISPLAY_ROW_LIMIT);
  });
});

describe('displaySqlValue', () => {
  it('renders scalars, empties, and JSON values', () => {
    expect(displaySqlValue(null)).toBe('');
    expect(displaySqlValue(undefined)).toBe('');
    expect(displaySqlValue(3.5)).toBe('3.5');
    expect(displaySqlValue(false)).toBe('false');
    expect(displaySqlValue('text')).toBe('text');
    expect(displaySqlValue({ a: 1 })).toBe('{"a":1}');
  });
});

describe('formatSqlExecutionTime', () => {
  it('keeps sub-millisecond and interactive query timings legible', () => {
    expect(formatSqlExecutionTime(0.284)).toBe('0.28 ms');
    expect(formatSqlExecutionTime(8.24)).toBe('8.2 ms');
    expect(formatSqlExecutionTime(143.6)).toBe('144 ms');
  });
});
