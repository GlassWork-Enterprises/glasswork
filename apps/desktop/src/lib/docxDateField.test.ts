import { describe, expect, it } from 'vitest';
import { DATE_FIELD_FORMATS, formatWordDate } from '@/lib/docxDateField';

describe('formatWordDate', () => {
  // A Tuesday with a one-digit month and a two-digit day, and a Sunday in
  // January with one-digit parts: padding and names both show.
  const tuesday = new Date(2026, 8, 29);
  const sunday = new Date(2027, 0, 3);

  it('writes every offered format as Word shows it', () => {
    expect(DATE_FIELD_FORMATS.map((format) => formatWordDate(format, tuesday))).toEqual([
      '9/29/2026', 'Tuesday, September 29, 2026', 'September 29, 2026', '29 September 2026', '2026-09-29',
    ]);
    expect(DATE_FIELD_FORMATS.map((format) => formatWordDate(format, sunday))).toEqual([
      '1/3/2027', 'Sunday, January 3, 2027', 'January 3, 2027', '3 January 2027', '2027-01-03',
    ]);
  });

  it('pads, abbreviates and refuses what it does not format', () => {
    expect(formatWordDate('dd MMM yy (ddd)', sunday)).toBe('03 Jan 27 (Sun)');
    expect(() => formatWordDate('h:mm', tuesday)).toThrow('holds h');
    expect(() => formatWordDate('yyy', tuesday)).toThrow('holds yyy');
  });
});
