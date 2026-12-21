import { describe, expect, it } from 'vitest';
import {
  BANKER_FORMAT_CYCLE,
  anchorNumberFormat,
  buildFormatCycleEdits,
  formatCycleQuery,
  formatDirective,
  nextBankerFormat,
  parseFormatCycleRows,
} from './numberFormatCycle';

describe('nextBankerFormat', () => {
  it('walks the whole list and wraps back to General', () => {
    let format: string | null = null;
    const walked: string[] = [];
    for (let step = 0; step < BANKER_FORMAT_CYCLE.length; step += 1) {
      format = nextBankerFormat(format);
      walked.push(format);
    }
    expect(walked).toEqual([...BANKER_FORMAT_CYCLE.slice(1), 'General']);
    // One more press restarts the walk.
    expect(nextBankerFormat(format)).toBe(BANKER_FORMAT_CYCLE[1]);
  });

  it('treats null, empty, and any-case "general" as position 0', () => {
    expect(nextBankerFormat(null)).toBe('#,##0.0');
    expect(nextBankerFormat(undefined)).toBe('#,##0.0');
    expect(nextBankerFormat('')).toBe('#,##0.0');
    expect(nextBankerFormat('GENERAL')).toBe('#,##0.0');
    expect(nextBankerFormat('general')).toBe('#,##0.0');
  });

  it('enters an unrecognized custom format at the first banker step', () => {
    expect(nextBankerFormat('yyyy-mm-dd')).toBe('#,##0.0');
  });
});

describe('formatDirective', () => {
  it('resets via the general variant and applies codes otherwise', () => {
    expect(formatDirective('General')).toBe('general');
    expect(formatDirective('#,##0')).toEqual({ code: '#,##0' });
  });
});

describe('formatCycleQuery', () => {
  it('builds the 1-based window query the mock and projection answer', () => {
    expect(formatCycleQuery('Sheet1', 2, 4, 1, 3)).toBe(
      "SELECT cell_ref, value_json, formula, number_format, value_type FROM cells " +
        "WHERE sheet_name = 'Sheet1' AND row_index BETWEEN 2 AND 4 " +
        'AND column_index BETWEEN 1 AND 3 ORDER BY row_index, column_index'
    );
  });

  it('escapes single quotes in the sheet name', () => {
    expect(formatCycleQuery("Bob's DCF", 1, 1, 1, 1)).toContain("sheet_name = 'Bob''s DCF'");
  });
});

describe('row parsing and edit building', () => {
  const rows = parseFormatCycleRows([
    ['B2', '202', null, null],
    ['B3', '0.0425', null, '0.0%'],
    ['C2', null, '=B2*2', '#,##0.0'],
    ['C3', '"Label"', null, null],
    ['C4', 'not-json', null, null],
  ]);

  it('parses the fixed column order', () => {
    expect(rows[0]).toEqual({ cellRef: 'B2', valueJson: '202', formula: null, numberFormat: null });
    expect(rows[2]).toEqual({
      cellRef: 'C2',
      valueJson: null,
      formula: '=B2*2',
      numberFormat: '#,##0.0',
    });
  });

  it('reads the anchor format from the parsed rows', () => {
    expect(anchorNumberFormat(rows, 'B3')).toBe('0.0%');
    expect(anchorNumberFormat(rows, 'B2')).toBeNull(); // unformatted
    expect(anchorNumberFormat(rows, 'Z9')).toBeNull(); // empty anchor
  });

  it('resends exact content: formulas verbatim, constants as raw numbers', () => {
    expect(buildFormatCycleEdits(rows, '#,##0')).toEqual([
      { cell_ref: 'B2', value: 202, number_format: { code: '#,##0' } },
      { cell_ref: 'B3', value: 0.0425, number_format: { code: '#,##0' } },
      { cell_ref: 'C2', formula: '=B2*2', number_format: { code: '#,##0' } },
      // C3 (text) and C4 (unparseable legacy raw) are skipped: formats are
      // meaningless there and resending anything but the exact raw risks
      // type or precision mutation.
    ]);
  });

  it('emits the general reset when the cycle wraps', () => {
    const edits = buildFormatCycleEdits(rows.slice(0, 1), 'General');
    expect(edits).toEqual([{ cell_ref: 'B2', value: 202, number_format: 'general' }]);
  });

  it('formats imported workbook numbers persisted as plain JSON strings', () => {
    const importedRows = parseFormatCycleRows([
      ['D4', '"32400"', null, '$#,##0.00'],
      ['E4', '"405"', null, null],
      ['E5', '"642.0"', null, null],
      ['E6', '"not a number"', null, null],
      ['E7', '"1,295"', null, null],
    ]);

    expect(buildFormatCycleEdits(importedRows, '#,##0')).toEqual([
      { cell_ref: 'D4', value: 32400, number_format: { code: '#,##0' } },
      { cell_ref: 'E4', value: 405, number_format: { code: '#,##0' } },
      { cell_ref: 'E5', value: 642, number_format: { code: '#,##0' } },
    ]);
  });
});


it('retains the raw-read kind and never coerces known numeric text during a format cycle', () => {
  const rows = parseFormatCycleRows([
    ['A1', '"00123"', null, null, 's'],
    ['B1', '"123"', null, null, 's'],
    ['C1', '"#VALUE!"', null, null, 'e'],
    ['D1', '123', null, null, 'n'],
  ]);
  expect(rows.map((row) => row.t)).toEqual(['s', 's', 'e', 'n']);
  expect(buildFormatCycleEdits(rows, '#,##0.0')).toEqual([
    { cell_ref: 'D1', value: 123, number_format: { code: '#,##0.0' } },
  ]);
});
