import { describe, expect, it } from 'vitest';
import { parseTsv, serializeTsv } from './tsv';

describe('serializeTsv / parseTsv', () => {
  it('serializes a plain block with tabs and newlines as separators', () => {
    expect(
      serializeTsv([
        ['a', 'b'],
        ['1', '2'],
      ])
    ).toBe('a\tb\n1\t2');
  });

  it('quotes cells containing tabs, newlines, and quotes', () => {
    expect(serializeTsv([['has\ttab', 'has\nnewline', 'has "quote"']])).toBe(
      '"has\ttab"\t"has\nnewline"\t"has ""quote"""'
    );
  });

  it('round-trips tabs, newlines, and quotes inside cell text', () => {
    const block = [
      ['plain', 'tab\tinside', 'line\nbreak'],
      ['"quoted"', 'mix "q"\tand\ttabs', ''],
      ['', 'trailing', '=SUM(A1:B2)'],
    ];
    expect(parseTsv(serializeTsv(block))).toEqual(block);
  });

  it('parses external clipboard TSV with CRLF row breaks', () => {
    expect(parseTsv('a\tb\r\nc\td')).toEqual([
      ['a', 'b'],
      ['c', 'd'],
    ]);
  });

  it('ignores a single trailing newline (Excel appends one on copy)', () => {
    expect(parseTsv('a\tb\n')).toEqual([['a', 'b']]);
    expect(parseTsv('a\tb\r\n')).toEqual([['a', 'b']]);
  });

  it('parses a single cell and preserves empty cells', () => {
    expect(parseTsv('hello')).toEqual([['hello']]);
    expect(parseTsv('')).toEqual([['']]);
    expect(parseTsv('a\t\tb')).toEqual([['a', '', 'b']]);
  });
});
