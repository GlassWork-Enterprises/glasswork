import { describe, expect, it } from 'vitest';
import { completeFormulaFunction, FORMULA_FUNCTIONS } from './formulaFunctions';

describe('completeFormulaFunction', () => {
  it('completes "=su" to "=SUM(" with the caret inside the parens', () => {
    expect(completeFormulaFunction('=su', 3)).toEqual({ text: '=SUM(', caret: 5 });
  });

  it('completes a unique prefix to the full name with parens', () => {
    expect(completeFormulaFunction('=vlook', 6)).toEqual({ text: '=VLOOKUP(', caret: 9 });
  });

  it('completes dotted names (unique prefix)', () => {
    expect(completeFormulaFunction('=percent', 8)).toEqual({
      text: '=PERCENTILE.INC(',
      caret: 16,
    });
  });

  it('extends an ambiguous prefix to the common prefix without parens', () => {
    // ROUND, ROUNDDOWN, ROUNDUP share "ROUND".
    expect(completeFormulaFunction('=rou', 4)).toEqual({ text: '=ROUND', caret: 6 });
  });

  it('falls back to the shortest candidate when the common prefix makes no progress', () => {
    // SUM vs SUMIF/SUMIFS/SUMPRODUCT: common prefix == input.
    expect(completeFormulaFunction('=sum', 4)).toEqual({ text: '=SUM(', caret: 5 });
  });

  it('completes nested function names at the caret, keeping the tail', () => {
    expect(completeFormulaFunction('=SUM(vlook)', 10)).toEqual({
      text: '=SUM(VLOOKUP()',
      caret: 13,
    });
  });

  it('returns null outside a formula', () => {
    expect(completeFormulaFunction('su', 2)).toBeNull();
  });

  it('returns null with no token before the caret', () => {
    expect(completeFormulaFunction('=1+', 3)).toBeNull();
    expect(completeFormulaFunction('=', 1)).toBeNull();
  });

  it('returns null for an unknown prefix', () => {
    expect(completeFormulaFunction('=zzz', 4)).toBeNull();
  });

  it('offers supported lookup, reference, and array functions', () => {
    expect(FORMULA_FUNCTIONS).toEqual(
      expect.arrayContaining(['COLUMN', 'INDEX', 'MATCH', 'SUMPRODUCT', 'XLOOKUP'])
    );
  });

  it('the function list stays sorted and unique', () => {
    const sorted = [...FORMULA_FUNCTIONS].sort();
    expect(FORMULA_FUNCTIONS).toEqual(sorted);
    expect(new Set(FORMULA_FUNCTIONS).size).toBe(FORMULA_FUNCTIONS.length);
  });
});
