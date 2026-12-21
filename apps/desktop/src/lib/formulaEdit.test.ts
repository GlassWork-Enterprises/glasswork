import { describe, expect, it } from 'vitest';
import {
  autoCloseFormula,
  cycleReferenceAnchors,
  insertPointRef,
  isPointContext,
  moveFormulaReference,
  qualifyFormulaCellRef,
} from './formulaEdit';

describe('isPointContext', () => {
  it('requires a leading =', () => {
    expect(isPointContext('A1+')).toBe(false);
    expect(isPointContext('')).toBe(false);
  });

  it('is active right after "="', () => {
    expect(isPointContext('=')).toBe(true);
  });

  it('is active after every point operator', () => {
    for (const op of ['=', '+', '-', '*', '/', '^', ',', '(', '<', '>', ':']) {
      expect(isPointContext(`=A1${op}`)).toBe(true);
    }
  });

  it('allows trailing spaces after the operator', () => {
    expect(isPointContext('=A1 + ')).toBe(true);
  });

  it('is inactive after a completed reference or literal', () => {
    expect(isPointContext('=A1')).toBe(false);
    expect(isPointContext('=SUM')).toBe(false);
    expect(isPointContext('=1')).toBe(false);
    expect(isPointContext('=A1)')).toBe(false);
  });
});

describe('qualifyFormulaCellRef', () => {
  it('keeps simple sheet names bare and quotes ambiguous names', () => {
    expect(qualifyFormulaCellRef('Tab2', 'A1')).toBe('Tab2!A1');
    expect(qualifyFormulaCellRef('My Sheet', 'B3')).toBe("'My Sheet'!B3");
    expect(qualifyFormulaCellRef("Owner's View", 'C4')).toBe("'Owner''s View'!C4");
    expect(qualifyFormulaCellRef('A1', 'D5')).toBe('A1!D5');
  });
});

describe('insertPointRef', () => {
  it('inserts the ref at the caret in point context', () => {
    const result = insertPointRef('=', 1, 1, null, 'B2');
    expect(result).toEqual({ text: '=B2', start: 1, end: 3 });
  });

  it('inserts mid-formula, preserving the tail', () => {
    const result = insertPointRef('=SUM(,A9)', 5, 5, null, 'C3');
    expect(result).toEqual({ text: '=SUM(C3,A9)', start: 5, end: 7 });
  });

  it('replaces highlighted formula text with the pointed cell', () => {
    const result = insertPointRef('=#REF!/(D7-C7)', 1, 6, null, 'C5');
    expect(result).toEqual({ text: '=C5/(D7-C7)', start: 1, end: 3 });
  });

  it('replaces the just-inserted ref on the next click', () => {
    const first = insertPointRef('=A1+', 4, 4, null, 'B2');
    expect(first).toEqual({ text: '=A1+B2', start: 4, end: 6 });
    const second = insertPointRef('=A1+B2', 6, 6, { start: 4, end: 6 }, 'D10');
    expect(second).toEqual({ text: '=A1+D10', start: 4, end: 7 });
  });

  it('does not replace once the caret moved off the pending ref', () => {
    // Caret at 5 (inside "B2"): the pending span no longer ends at the
    // caret, and "=A1+B" before it is not point context.
    expect(insertPointRef('=A1+B2', 5, 5, { start: 4, end: 6 }, 'D10')).toBeNull();
  });

  it('returns null outside point context (caller commits instead)', () => {
    expect(insertPointRef('=A1', 3, 3, null, 'B2')).toBeNull();
    expect(insertPointRef('plain text', 5, 5, null, 'B2')).toBeNull();
  });
});

describe('moveFormulaReference', () => {
  it('moves only the dragged reference in a formula', () => {
    expect(
      moveFormulaReference(
        '=A1+A2',
        1,
        3,
        { minRow: 1, maxRow: 1, minCol: 0, maxCol: 0 },
        { minRow: 3, maxRow: 3, minCol: 2, maxCol: 2 }
      )
    ).toEqual({ text: '=C3+A2', start: 1, end: 3 });
  });

  it('moves a range as one block and preserves absolute markers', () => {
    expect(
      moveFormulaReference(
        '=SUM($A$1:B2)',
        5,
        13,
        { minRow: 1, maxRow: 2, minCol: 0, maxCol: 1 },
        { minRow: 4, maxRow: 5, minCol: 3, maxCol: 4 }
      )
    ).toEqual({ text: '=SUM($D$4:E5)', start: 5, end: 13 });
  });

  it('does nothing when the reference was not actually moved', () => {
    const rect = { minRow: 1, maxRow: 1, minCol: 0, maxCol: 0 };
    expect(moveFormulaReference('=A1+1', 1, 3, rect, rect)).toBeNull();
  });
});

describe('autoCloseFormula', () => {
  it('closes a single unbalanced paren (point-mode commit shape)', () => {
    expect(autoCloseFormula('=SUM(B3')).toBe('=SUM(B3)');
  });

  it('closes every level of nesting', () => {
    expect(autoCloseFormula('=IF(SUM(A1:A9')).toBe('=IF(SUM(A1:A9))');
    expect(autoCloseFormula('=ROUND(SUM(A1,MAX(B1')).toBe('=ROUND(SUM(A1,MAX(B1)))');
  });

  it('ignores parens inside double-quoted string literals', () => {
    expect(autoCloseFormula('=CONCAT("(",A1')).toBe('=CONCAT("(",A1)');
    expect(autoCloseFormula('=IF(A1,"a)b"')).toBe('=IF(A1,"a)b")');
    // Unterminated string: nothing after the quote counts as structure.
    expect(autoCloseFormula('=SUM(A1)&"(')).toBe('=SUM(A1)&"(');
  });

  it('handles Excel\'s escaped quote ("") inside a literal', () => {
    expect(autoCloseFormula('=IF(A1,"say ""("" now"')).toBe('=IF(A1,"say ""("" now")');
  });

  it('leaves balanced formulas untouched', () => {
    expect(autoCloseFormula('=SUM(B3)')).toBe('=SUM(B3)');
    expect(autoCloseFormula('=A1+B2')).toBe('=A1+B2');
  });

  it('does not append for excess closers', () => {
    expect(autoCloseFormula('=SUM(A1))')).toBe('=SUM(A1))');
  });

  it('leaves non-formula text untouched', () => {
    expect(autoCloseFormula('note (draft')).toBe('note (draft');
    expect(autoCloseFormula('')).toBe('');
  });
});

describe('cycleReferenceAnchors', () => {
  it('cycles a plain ref through the Excel F4 order', () => {
    // Caret at the end of the draft (the just-typed position).
    expect(cycleReferenceAnchors('=D7', 3)).toEqual({ text: '=$D$7', caret: 5 });
    expect(cycleReferenceAnchors('=$D$7', 5)).toEqual({ text: '=D$7', caret: 4 });
    expect(cycleReferenceAnchors('=D$7', 4)).toEqual({ text: '=$D7', caret: 4 });
    expect(cycleReferenceAnchors('=$D7', 4)).toEqual({ text: '=D7', caret: 3 });
  });

  it('cycles the reference the caret touches, not the first one', () => {
    expect(cycleReferenceAnchors('=A1+B2', 5)).toEqual({ text: '=A1+$B$2', caret: 8 });
    // Caret at a unit's start also counts as touching it.
    expect(cycleReferenceAnchors('=A1+B2', 4)).toEqual({ text: '=A1+$B$2', caret: 8 });
  });

  it('cycles both range endpoints to the same state', () => {
    expect(cycleReferenceAnchors('=SUM(A1:B2)', 8)).toEqual({
      text: '=SUM($A$1:$B$2)',
      caret: 14,
    });
    expect(cycleReferenceAnchors('=SUM($A$1:$B$2)', 8)).toEqual({
      text: '=SUM(A$1:B$2)',
      caret: 12,
    });
  });

  it('derives a mixed-anchor range from its first endpoint', () => {
    expect(cycleReferenceAnchors('=A1:$B$2', 4)).toEqual({ text: '=$A$1:$B$2', caret: 10 });
  });

  it('preserves sheet qualifiers', () => {
    expect(cycleReferenceAnchors('=Sheet1!A1', 10)).toEqual({
      text: '=Sheet1!$A$1',
      caret: 12,
    });
    expect(cycleReferenceAnchors("='My Sheet'!A1+1", 14)).toEqual({
      text: "='My Sheet'!$A$1+1",
      caret: 16,
    });
  });

  it('uppercases lowercase refs while cycling', () => {
    expect(cycleReferenceAnchors('=d7', 3)).toEqual({ text: '=$D$7', caret: 5 });
  });

  it('returns null when the caret is not on a reference', () => {
    expect(cycleReferenceAnchors('=D7+1', 5)).toBeNull();
    expect(cycleReferenceAnchors('=SUM(', 5)).toBeNull();
  });

  it('returns null for non-formula drafts and refs inside string literals', () => {
    expect(cycleReferenceAnchors('D7', 2)).toBeNull();
    expect(cycleReferenceAnchors('="A1"&B1', 3)).toBeNull();
  });
});
