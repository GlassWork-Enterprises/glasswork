import { describe, expect, it } from 'vitest';
import { readFileSync } from 'node:fs';
import {
  chooserCategoryForNumberFormat,
  classifySpreadsheetNumberFormat,
  d3FormatFromNumFormat,
  d3TimeFormatFromNumFormat,
  formatSpreadsheetDisplayValue,
  splitSpreadsheetNumberFormat,
  spreadsheetNumberFormatColor,
  vegaAxisFormatFromNumFormat,
} from './spreadsheetNumberFormat';

describe('formatSpreadsheetDisplayValue', () => {
  it.each([
    [2016, '0', '2016'],
    ['2020', '0', '2020'],
    [2025, '0', '2025'],
    [123456, '00000', '123456'],
    [5.6, '0', '6'],
    [-5.6, '0', '-6'],
    [-2016, '0;(0)', '(2016)'],
  ] as const)('preserves all digits and rounds %s with %s', (value, code, expected) => {
    expect(formatSpreadsheetDisplayValue(value, code)).toBe(expected);
  });

  const generalCases: Array<{ value: string; code: string; expected: string }> = JSON.parse(
    readFileSync(new URL('../../src-tauri/fixtures/spreadsheet/general_number_formats.json', import.meta.url), 'utf8')
  );
  // The same rows lock the Rust cold and warm paths (render/display.rs), so
  // the General token renders by one rule on both sides.
  it.each(generalCases)('renders General only outside literals: $value, $code', ({ value, code, expected }) => {
    expect(formatSpreadsheetDisplayValue(value, code)).toBe(expected);
    expect(formatSpreadsheetDisplayValue(value, code, value)).toBe(expected);
  });
  // Warm: the engine already rendered `expected`; the grid passes that text
  // with the stored value as `raw` and must not format it a second time.
  it.each(generalCases)('does not re-format warm General text: $value, $code', ({ value, code, expected }) => {
    expect(formatSpreadsheetDisplayValue(expected, code, value)).toBe(expected);
  });

  it('formats currency, percentages, grouped numbers, and Excel dates', () => {
    expect(formatSpreadsheetDisplayValue('198.9', '$#,##0.00')).toBe('$198.90');
    expect(formatSpreadsheetDisplayValue('-198.9', '$#,##0.00;($#,##0.00)')).toBe('($198.90)');
    expect(formatSpreadsheetDisplayValue('0.07', '0.0%')).toBe('7.0%');
    expect(formatSpreadsheetDisplayValue('66731082', '#,##0')).toBe('66,731,082');
    expect(formatSpreadsheetDisplayValue('42372', 'mm-dd-yy')).toBe('01-03-16');
    expect(formatSpreadsheetDisplayValue('42372', 'dd-mmm-yyyy')).toBe('03-Jan-2016');
  });

  it.each([
    [-0.001, '0.0%', '-0.1%'],
    [-0.000499, '0.0%', '0.0%'],
    [-0.000501, '0.0%', '-0.1%'],
    [0.000499, '0.0%', '0.0%'],
    [-0, '0.0%', '0.0%'],
    [-0.0499, '0.0', '0.0'],
    [-0.0501, '0.0', '-0.1'],
    [-0.000499, '0.0%;(0.0%)', '(0.0%)'],
  ] as const)('keeps cold and warm rounding/signs consistent for %s with %s', (value, code, expected) => {
    expect(formatSpreadsheetDisplayValue(value, code)).toBe(expected);
    expect(formatSpreadsheetDisplayValue(expected, code, String(value))).toBe(expected);
  });

  it('does not double-format engine-rendered values', () => {
    expect(formatSpreadsheetDisplayValue('$198.90', '$#,##0.00')).toBe('$198.90');
    expect(formatSpreadsheetDisplayValue('7.0%', '0.0%')).toBe('7.0%');
  });

  it('supports the Excel categories offered by the canonical catalog', () => {
    expect(formatSpreadsheetDisplayValue('-1234.5', '#,##0.00;[Red](#,##0.00)'))
      .toBe('(1,234.50)');
    expect(formatSpreadsheetDisplayValue('1234567', '0.00E+00')).toBe('1.23E+06');
    expect(formatSpreadsheetDisplayValue('1.125', '# ??/??')).toBe('1 1/8');
    expect(formatSpreadsheetDisplayValue('1234', '00000')).toBe('01234');
    expect(formatSpreadsheetDisplayValue('2125550100', '(000) 000-0000'))
      .toBe('(212) 555-0100');
    expect(formatSpreadsheetDisplayValue('123456789', '000-00-0000')).toBe('123-45-6789');
    expect(formatSpreadsheetDisplayValue('00123', '@')).toBe('00123');
  });

  it('renders dates, times, weekdays, and elapsed time without locale guessing', () => {
    expect(formatSpreadsheetDisplayValue('40982', 'dddd, mmmm d, yyyy'))
      .toBe('Wednesday, March 14, 2012');
    expect(formatSpreadsheetDisplayValue('0.5625', 'h:mm AM/PM')).toBe('1:30 PM');
    expect(formatSpreadsheetDisplayValue('0.5625', 'hh:mm:ss')).toBe('13:30:00');
    expect(formatSpreadsheetDisplayValue('1.5', '[h]:mm:ss')).toBe('36:00:00');
    expect(formatSpreadsheetDisplayValue('60', 'yyyy-mm-dd')).toBe('1900-02-29');
  });

  it('keeps quoted and escaped semicolons inside their format section', () => {
    expect(splitSpreadsheetNumberFormat('0.0";x";[Red](0.0)')).toEqual([
      '0.0";x"',
      '[Red](0.0)',
    ]);
  });

  it('classifies formats and treats unknown authored codes as Custom in the chooser', () => {
    expect(classifySpreadsheetNumberFormat('[$€-407]#,##0.00')).toBe('currency');
    expect(classifySpreadsheetNumberFormat('_($* #,##0.00_)')).toBe('accounting');
    expect(classifySpreadsheetNumberFormat('h:mm:ss')).toBe('time');
    expect(chooserCategoryForNumberFormat('m/d/yy')).toBe('date');
    expect(chooserCategoryForNumberFormat('0.0000" widgets"')).toBe('custom');
  });

  it('uses the color declared by the active positive/negative/zero section', () => {
    const code = '[Blue]#,##0;[Red](#,##0);[Green]"-"';
    expect(spreadsheetNumberFormatColor(12, code)).toBe('#0000FF');
    expect(spreadsheetNumberFormatColor(-12, code)).toBe('#FF0000');
    expect(spreadsheetNumberFormatColor(0, code)).toBe('#008000');
  });

  it('provides one chart mapping for number and date formats', () => {
    expect(d3FormatFromNumFormat('[$$-409]#,##0.00')).toBe('$,.2f');
    expect(d3FormatFromNumFormat('0.00E+00')).toBe('.2e');
    expect(d3TimeFormatFromNumFormat('dddd, mmmm d, yyyy')).toBe('%A, %B %-d, %Y');
    expect(d3TimeFormatFromNumFormat('h:mm AM/PM')).toBe('%-I:%M %p');
    expect(vegaAxisFormatFromNumFormat('[$£-809]#,##0.00')).toEqual({
      labelExpr: '"£" + format(datum.value, ",.2f")',
    });
  });
});
