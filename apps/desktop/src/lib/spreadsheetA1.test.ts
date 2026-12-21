import { describe, expect, it } from 'vitest';
import {
  normalizeCellRef,
  parseCellRef,
  spreadsheetColumnLabel,
  spreadsheetColumnNumber,
} from './spreadsheetA1';

describe('spreadsheet A1 codec', () => {
  it('parses and normalizes cell references with an explicit zero-based column', () => {
    expect(parseCellRef('b12')).toEqual({ column: 1, row: 12 });
    expect(parseCellRef(' AA1 ')).toEqual({ column: 26, row: 1 });
    expect(parseCellRef('12B')).toBeNull();
    expect(normalizeCellRef('aa10')).toBe('AA10');
    expect(normalizeCellRef('not-a-cell')).toBe('NOT-A-CELL');
  });

  it('round-trips zero-based labels and one-based column numbers', () => {
    expect(spreadsheetColumnLabel(0)).toBe('A');
    expect(spreadsheetColumnLabel(25)).toBe('Z');
    expect(spreadsheetColumnLabel(26)).toBe('AA');
    expect(spreadsheetColumnNumber('A')).toBe(1);
    expect(spreadsheetColumnNumber('Z')).toBe(26);
    expect(spreadsheetColumnNumber('AA')).toBe(27);
  });
});
