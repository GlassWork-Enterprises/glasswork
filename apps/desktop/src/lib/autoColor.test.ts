import { describe, expect, it } from 'vitest';
import {
  AUTOCOLOR_CROSS_SHEET_COLOR,
  AUTOCOLOR_EXTERNAL_COLOR,
  AUTOCOLOR_FORMULA_COLOR,
  AUTOCOLOR_INPUT_COLOR,
  autoColorClassFor,
  autoColorFor,
  buildAutoColorStyles,
  formulaHasExternalWorkbookRef,
} from './autoColor';

describe('external workbook detection', () => {
  it('detects a [Book] workbook qualifier', () => {
    expect(formulaHasExternalWorkbookRef("='[Book1.xlsx]Inputs'!B4")).toBe(true);
    expect(formulaHasExternalWorkbookRef('=[1]Sheet1!A1*2')).toBe(true);
  });

  it('ignores brackets inside string literals', () => {
    expect(formulaHasExternalWorkbookRef('=IF(A1>0, "[open]", "closed")')).toBe(false);
    // An escaped quote ("") must not end the literal early.
    expect(formulaHasExternalWorkbookRef('="say ""[hi]"" now"')).toBe(false);
  });

  it('is false for plain and cross-sheet formulas', () => {
    expect(formulaHasExternalWorkbookRef('=SUM(A1:A9)')).toBe(false);
    expect(formulaHasExternalWorkbookRef('=Inputs!B4')).toBe(false);
  });
});

describe('AutoColor classification', () => {
  it('colors numeric constants blue via the t discriminant', () => {
    expect(autoColorFor({ v: '389.9', t: 'n' })).toBe(AUTOCOLOR_INPUT_COLOR);
  });

  it('trusts t over the display value: numeric-looking TEXT is untouched', () => {
    // Quote-prefixed text ("'10%") displays like a number but is "s".
    expect(autoColorFor({ v: '10%', t: 's' })).toBeNull();
    expect(autoColorFor({ v: 'TRUE', t: 'b' })).toBeNull();
    expect(autoColorFor({ v: '#DIV/0!', t: 'e' })).toBeNull();
  });

  it('falls back to the display heuristic on legacy rows without t', () => {
    expect(autoColorFor({ v: '1,234.5' })).toBe(AUTOCOLOR_INPUT_COLOR);
    expect(autoColorFor({ v: 'Revenue' })).toBeNull();
  });

  it('colors same-sheet formulas black', () => {
    expect(autoColorFor({ v: '12', f: '=A1*B1', t: 'n' })).toBe(AUTOCOLOR_FORMULA_COLOR);
  });

  it('colors cross-sheet formulas green', () => {
    expect(autoColorFor({ v: '12', f: '=Inputs!B4*2' })).toBe(AUTOCOLOR_CROSS_SHEET_COLOR);
  });

  it('colors external-workbook formulas purple (beats cross-sheet)', () => {
    // External refs always also contain '!', so external must win.
    expect(autoColorFor({ v: '12', f: "='[FY26 Model.xlsx]DCF'!B4" })).toBe(
      AUTOCOLOR_EXTERNAL_COLOR
    );
  });

  it('does not treat a quoted "!" as a sheet reference', () => {
    expect(autoColorFor({ v: 'x', f: '="Alert!"' })).toBe(AUTOCOLOR_FORMULA_COLOR);
  });

  it('provides important display classes that can override imported font colors', () => {
    expect(autoColorClassFor({ v: '405', t: 'n' })).toBe('!text-[#0000FF]');
    expect(autoColorClassFor({ v: '12', f: '=Inputs!B4' })).toBe('!text-[#008000]');
    expect(autoColorClassFor({ v: 'Header', t: 's' })).toBeNull();
  });
});

describe('style batch building', () => {
  it('emits font_color-only entries and skips unclassifiable cells', () => {
    const styles = buildAutoColorStyles([
      { cell: 'B2', v: '100', t: 'n' },
      { cell: 'B3', v: 'Label', t: 's' },
      { cell: 'C2', v: '200', f: '=B2*2', t: 'n' },
      { cell: 'C3', v: '5', f: '=Inputs!A1' },
    ]);
    expect(styles).toEqual([
      { cell: 'B2', font_color: AUTOCOLOR_INPUT_COLOR },
      { cell: 'C2', font_color: AUTOCOLOR_FORMULA_COLOR },
      { cell: 'C3', font_color: AUTOCOLOR_CROSS_SHEET_COLOR },
    ]);
    // font_color only: bold and fill stay untouched per the op contract
    // (each entry sets ONLY the fields present).
    for (const entry of styles) {
      expect('bold' in entry).toBe(false);
      expect('fill_color' in entry).toBe(false);
    }
  });

  it('returns an empty batch for a text-only selection', () => {
    expect(buildAutoColorStyles([{ cell: 'A1', v: 'Header', t: 's' }])).toEqual([]);
  });
});
