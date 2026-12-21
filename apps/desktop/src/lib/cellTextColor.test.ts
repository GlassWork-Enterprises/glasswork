import { describe, expect, it } from 'vitest';
import { cellTextClass, isNumericInput } from './cellTextColor';

describe('isNumericInput', () => {
  it('accepts plain, formatted, percent, and currency numbers', () => {
    for (const value of ['42', '-3.5', '88,679.8', '4.0%', '$1,200', '0']) {
      expect(isNumericInput(value), value).toBe(true);
    }
  });

  it('rejects text, empties, and malformed numbers', () => {
    for (const value of ['', '  ', 'Revenue - iPhone', '4.0.0', 'A1', '-', '$']) {
      expect(isNumericInput(value), value).toBe(false);
    }
  });
});

describe('cellTextClass', () => {
  it('renders hardcoded numeric inputs in Excel input blue', () => {
    expect(cellTextClass('88,679.8', undefined)).toBe('text-sheet-input');
    expect(cellTextClass('4.0%', null)).toBe('text-sheet-input');
  });

  it('keeps plain text on the default color', () => {
    expect(cellTextClass('Revenue - iPhone', undefined)).toBeNull();
    expect(cellTextClass('', undefined)).toBeNull();
  });

  it('renders same-sheet formulas in the default color (not blue)', () => {
    expect(cellTextClass('101', '=SUM(A1:A9)')).toBeNull();
    expect(cellTextClass('7', '=D7*D6')).toBeNull();
  });

  it('renders formulas referencing another sheet in Excel green', () => {
    expect(cellTextClass('7', '=Sheet2!B4*2')).toBe('text-sheet-cross-sheet');
    expect(cellTextClass('7', "='FY 27'!B4")).toBe('text-sheet-cross-sheet');
  });

  it('does not treat a "!" inside a string literal as a sheet reference', () => {
    expect(cellTextClass('x', '="wow!"&A1')).toBeNull();
  });

  it('does not treat error literals ending in "!" as sheet references', () => {
    expect(cellTextClass('x', '=#REF!+1')).toBeNull();
    expect(cellTextClass('x', '=A1/#VALUE!')).toBeNull();
  });

  it('with an engine type, only "n" cells render blue', () => {
    expect(cellTextClass('88,679.8', undefined, 'n')).toBe('text-sheet-input');
    expect(cellTextClass('4.0%', null, 'n')).toBe('text-sheet-input');
    // A TEXT cell whose display value LOOKS numeric ("'10%") stays default.
    expect(cellTextClass('10%', undefined, 's')).toBeNull();
    expect(cellTextClass('TRUE', undefined, 'b')).toBeNull();
    expect(cellTextClass('#DIV/0!', undefined, 'e')).toBeNull();
  });

  it('the engine type never overrides formula coloring', () => {
    expect(cellTextClass('101', '=SUM(A1:A9)', 'n')).toBeNull();
    expect(cellTextClass('7', '=Sheet2!B4*2', 'n')).toBe('text-sheet-cross-sheet');
  });

  it('falls back to the display heuristic when the type is absent (legacy rows)', () => {
    expect(cellTextClass('4.0%', undefined)).toBe('text-sheet-input');
    expect(cellTextClass('Revenue', undefined)).toBeNull();
  });
});
