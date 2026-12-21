import { describe, expect, it } from 'vitest';
import { rewriteFormulaReferences, rewriteReferencesIntoRect } from './formulaRewrite';

describe('rewriteFormulaReferences', () => {
  it('leaves non-formula text untouched', () => {
    expect(rewriteFormulaReferences('A1', 1, 1)).toBe('A1');
    expect(rewriteFormulaReferences('hello A1', 5, 5)).toBe('hello A1');
  });

  it('returns the formula unchanged for zero offsets', () => {
    expect(rewriteFormulaReferences('=A1+B2', 0, 0)).toBe('=A1+B2');
  });

  describe('every $ anchor combination', () => {
    it('A1 (both relative) shifts rows and columns', () => {
      expect(rewriteFormulaReferences('=A1', 2, 3)).toBe('=D3');
    });
    it('$A$1 (both absolute) never moves', () => {
      expect(rewriteFormulaReferences('=$A$1', 2, 3)).toBe('=$A$1');
    });
    it('A$1 (row fixed) shifts columns only', () => {
      expect(rewriteFormulaReferences('=A$1', 2, 3)).toBe('=D$1');
    });
    it('$A1 (column fixed) shifts rows only', () => {
      expect(rewriteFormulaReferences('=$A1', 2, 3)).toBe('=$A3');
    });
    it('handles negative offsets', () => {
      expect(rewriteFormulaReferences('=D5', -2, -1)).toBe('=C3');
    });
    it('crosses the multi-letter column boundary (Z -> AA)', () => {
      expect(rewriteFormulaReferences('=Z1', 0, 1)).toBe('=AA1');
      expect(rewriteFormulaReferences('=AA1', 0, -1)).toBe('=Z1');
    });
  });

  describe('ranges', () => {
    it('rewrites both ends', () => {
      expect(rewriteFormulaReferences('=SUM(A1:B2)', 1, 1)).toBe('=SUM(B2:C3)');
    });
    it('honors mixed anchors across the ends', () => {
      expect(rewriteFormulaReferences('=SUM($A$1:B2)', 1, 1)).toBe('=SUM($A$1:C3)');
    });
    it('collapses the whole range to #REF! when one end goes off-grid', () => {
      expect(rewriteFormulaReferences('=SUM(A1:B2)', -1, 0)).toBe('=SUM(#REF!)');
    });
  });

  describe('sheet-qualified references', () => {
    it('rewrites the cell part of Sheet1!A1 only', () => {
      expect(rewriteFormulaReferences('=Sheet1!A1', 1, 1)).toBe('=Sheet1!B2');
    });
    it('preserves quoted sheet names', () => {
      expect(rewriteFormulaReferences("='My Sheet'!A1", 1, 1)).toBe("='My Sheet'!B2");
    });
    it('preserves quoted sheet names with escaped apostrophes', () => {
      expect(rewriteFormulaReferences("='Bob''s Sheet'!B2*2", 1, 0)).toBe("='Bob''s Sheet'!B3*2");
    });
    it('rewrites sheet-qualified ranges on both ends', () => {
      expect(rewriteFormulaReferences('=SUM(Sheet2!A1:B2)', 1, 1)).toBe('=SUM(Sheet2!B2:C3)');
    });
    it('keeps the sheet prefix on an off-grid #REF!', () => {
      expect(rewriteFormulaReferences('=Sheet1!A1', -1, 0)).toBe('=Sheet1!#REF!');
    });
    it('does not shift the anchored parts of a qualified ref', () => {
      expect(rewriteFormulaReferences("='My Sheet'!$A$1", 5, 5)).toBe("='My Sheet'!$A$1");
    });
  });

  describe('off-grid references', () => {
    it('row below 1 becomes #REF!', () => {
      expect(rewriteFormulaReferences('=A1', -1, 0)).toBe('=#REF!');
    });
    it('column below A becomes #REF!', () => {
      expect(rewriteFormulaReferences('=A1', 0, -1)).toBe('=#REF!');
    });
    it('an anchored axis cannot go off-grid', () => {
      expect(rewriteFormulaReferences('=A$1', -5, 1)).toBe('=B$1');
      expect(rewriteFormulaReferences('=$A1', 1, -5)).toBe('=$A2');
    });
    it('only the off-grid reference collapses, the rest rewrite', () => {
      expect(rewriteFormulaReferences('=A1+C3', 0, -1)).toBe('=#REF!+B3');
    });
  });

  describe('function arguments and identifiers', () => {
    it('rewrites refs inside function arguments', () => {
      expect(rewriteFormulaReferences('=SUM(A1,B2,C3)', 1, 0)).toBe('=SUM(A2,B3,C4)');
    });
    it('never rewrites function names ending in digits (LOG10)', () => {
      expect(rewriteFormulaReferences('=LOG10(A1)', 1, 1)).toBe('=LOG10(B2)');
    });
    it('never rewrites named ranges containing ref-like fragments', () => {
      expect(rewriteFormulaReferences('=Rev_1Q27 * RD_Pct_1Q27', 3, 3)).toBe(
        '=Rev_1Q27 * RD_Pct_1Q27'
      );
    });
    it('never rewrites identifiers with more than three leading letters', () => {
      // ABCD1 cannot be an A1-style ref (columns max out at 3 letters).
      expect(rewriteFormulaReferences('=ABCD1+A1', 1, 1)).toBe('=ABCD1+B2');
    });
    it('handles nested functions and comparison operators', () => {
      expect(rewriteFormulaReferences('=IF(A1>B1,SUM(C1:C9),0)', 1, 0)).toBe(
        '=IF(A2>B2,SUM(C2:C10),0)'
      );
    });
  });

  describe('text in quotes', () => {
    it('="A1" stays verbatim', () => {
      expect(rewriteFormulaReferences('="A1"', 1, 1)).toBe('="A1"');
    });
    it('mixes quoted text and real refs', () => {
      expect(rewriteFormulaReferences('=CONCAT("A1 is ",A1)', 1, 1)).toBe('=CONCAT("A1 is ",B2)');
    });
    it('handles escaped quotes inside string literals', () => {
      expect(rewriteFormulaReferences('=CONCAT("say ""B2"" ",B2)', 1, 0)).toBe(
        '=CONCAT("say ""B2"" ",B3)'
      );
    });
  });

  it('normalizes lowercase refs while shifting', () => {
    expect(rewriteFormulaReferences('=a1+b2', 1, 1)).toBe('=B2+C3');
  });
});

describe('rewriteReferencesIntoRect (cut-move semantics)', () => {
  // Moved block: B2:C3 (rows 2-3, cols 2-3), offset +8 rows +3 cols.
  const RECT = { minRow: 2, maxRow: 3, minCol: 2, maxCol: 3 };
  const move = (formula: string) => rewriteReferencesIntoRect(formula, RECT, 8, 3);

  it('shifts relative refs inside the rect', () => {
    expect(move('=B2+C3')).toBe('=E10+F11');
  });

  it('shifts absolute refs inside the rect, preserving $ markers', () => {
    expect(move('=$B$2+B$3+$C2')).toBe('=$E$10+E$11+$F10');
  });

  it('leaves refs outside the rect verbatim', () => {
    expect(move('=A1+D4+B2')).toBe('=A1+D4+E10');
  });

  it('shifts ranges fully inside; leaves partially-outside ranges', () => {
    expect(move('=SUM(B2:C3)')).toBe('=SUM(E10:F11)');
    expect(move('=SUM(B2:D3)')).toBe('=SUM(B2:D3)');
    expect(move('=SUM(A1:C3)')).toBe('=SUM(A1:C3)');
  });

  it('leaves sheet-qualified refs untouched', () => {
    expect(move("=Sheet2!B2+'My Sheet'!C3")).toBe("=Sheet2!B2+'My Sheet'!C3");
  });

  it('never touches string literals or non-formulas', () => {
    expect(move('="B2"&B2')).toBe('="B2"&E10');
    expect(move('B2')).toBe('B2');
  });

  it('passes through on zero offsets', () => {
    expect(rewriteReferencesIntoRect('=B2', RECT, 0, 0)).toBe('=B2');
  });

  it('collapses off-grid moves to #REF!', () => {
    expect(rewriteReferencesIntoRect('=B2', RECT, -5, 0)).toBe('=#REF!');
  });
});
