/**
 * Relative cell-reference rewriting for copy-paste of formulas (Excel
 * semantics). `$` anchors are honored per axis: `$A$1` never moves, `A$1`
 * shifts columns only, `$A1` shifts rows only, `A1` shifts both. Ranges
 * rewrite both ends; sheet-qualified references (`Sheet1!A1`, `'My Sheet'!A1`)
 * rewrite the cell part only; text inside double-quoted string literals is
 * never touched. A reference shifted off-grid (row < 1 or column < 1)
 * becomes `#REF!` — for a range, the whole range collapses to `#REF!`.
 */

import {
  spreadsheetColumnLabel,
  spreadsheetColumnNumber,
} from '@/lib/spreadsheetA1';

/** Characters that extend an identifier: a ref match must not touch these. */
const IDENTIFIER_CHAR = /[A-Za-z0-9_.$]/;
/** A char AFTER a candidate ref that proves it is a longer token (`LOG10(`). */
const REJECT_AFTER = /[A-Za-z0-9_.($]/;

// Optional sheet prefix: quoted ('My Sheet'!, '' escapes an apostrophe) or
// bare (Sheet1!). Captured verbatim and re-emitted untouched.
const SHEET_PREFIX = String.raw`(?:'(?:[^']|'')+'|[A-Za-z_][A-Za-z0-9_.]*)!`;
// One A1-style endpoint: optional $ per axis, 1-3 column letters, row digits.
const ENDPOINT = String.raw`(\$?)([A-Za-z]{1,3})(\$?)([0-9]+)`;
// A reference unit: endpoint or endpoint:endpoint, each with an optional
// sheet prefix. Anchored so it can be tried at each scan position.
const REF_UNIT = new RegExp(
  `^(${SHEET_PREFIX})?${ENDPOINT}(?::(${SHEET_PREFIX})?${ENDPOINT})?`
);

/** Shift one endpoint; null when it lands off-grid (row or column < 1). */
function shiftEndpoint(
  colAbs: string,
  letters: string,
  rowAbs: string,
  digits: string,
  rowOffset: number,
  colOffset: number
): string | null {
  const column = spreadsheetColumnNumber(letters) + (colAbs ? 0 : colOffset);
  const row = Number(digits) + (rowAbs ? 0 : rowOffset);
  if (row < 1 || column < 1) return null;
  return `${colAbs}${spreadsheetColumnLabel(column - 1)}${rowAbs}${row}`;
}

/** One parsed reference unit; group values from REF_UNIT, names 1-indexed. */
export interface RefUnitMatch {
  sheet1?: string;
  colAbs1: string;
  letters1: string;
  rowAbs1: string;
  row1: string;
  sheet2?: string;
  colAbs2?: string;
  letters2?: string;
  rowAbs2?: string;
  row2?: string;
}

/** Index just past the double-quoted literal starting at `index` ("" escapes). */
function skipStringLiteral(formula: string, index: number): number {
  let end = index + 1;
  while (end < formula.length) {
    if (formula[end] === '"') {
      if (formula[end + 1] === '"') {
        end += 2;
        continue;
      }
      end += 1;
      break;
    }
    end += 1;
  }
  return end;
}

/**
 * True when the formula references another sheet: a "!" outside string
 * literals (Sheet1!A1, 'My Sheet'!A1, Sheet2!NamedRange). A sheet qualifier's
 * "!" is always followed by a ref or name start, which excludes error
 * literals like #REF! or #VALUE!.
 */
export function formulaHasSheetReference(formula: string): boolean {
  let index = 0;
  while (index < formula.length) {
    const char = formula[index];
    if (char === '"') {
      index = skipStringLiteral(formula, index);
      continue;
    }
    if (char === '!' && /[A-Za-z_$]/.test(formula[index + 1] ?? '')) return true;
    index += 1;
  }
  return false;
}

/**
 * Scan `formula`, calling `mapUnit` for every reference unit found outside
 * string literals. `mapUnit` returns the replacement text, or null to keep
 * the original text verbatim. `index` is the unit's character offset.
 */
export function mapFormulaReferences(
  formula: string,
  mapUnit: (unit: RefUnitMatch, original: string, index: number) => string | null
): string {
  let out = '';
  let index = 0;
  while (index < formula.length) {
    const char = formula[index];
    // String literal: copy verbatim ("" escapes an embedded quote).
    if (char === '"') {
      const end = skipStringLiteral(formula, index);
      out += formula.slice(index, end);
      index = end;
      continue;
    }
    // A ref cannot start mid-identifier (Rev_1Q27 must never match "Q27").
    const previous = index > 0 ? formula[index - 1] : '';
    if (!previous || !IDENTIFIER_CHAR.test(previous)) {
      const match = REF_UNIT.exec(formula.slice(index));
      if (match) {
        const after = formula[index + match[0].length];
        // A trailing identifier char or "(" proves a longer token (LOG10(...).
        if (after === undefined || !REJECT_AFTER.test(after)) {
          const [, sheet1, colAbs1, letters1, rowAbs1, row1, sheet2, colAbs2, letters2, rowAbs2, row2] = match;
          const replaced = mapUnit(
            { sheet1, colAbs1, letters1, rowAbs1, row1, sheet2, colAbs2, letters2, rowAbs2, row2 },
            match[0],
            index
          );
          out += replaced ?? match[0];
          index += match[0].length;
          continue;
        }
      }
    }
    out += char;
    index += 1;
  }
  return out;
}

/**
 * Rewrite every cell reference in `formula` by (rowOffset, colOffset).
 * Non-formula text (no leading `=`) and zero offsets pass through unchanged.
 */
export function rewriteFormulaReferences(
  formula: string,
  rowOffset: number,
  colOffset: number
): string {
  if (!formula.startsWith('=') || (rowOffset === 0 && colOffset === 0)) return formula;
  return mapFormulaReferences(formula, (unit) => {
    const first = shiftEndpoint(unit.colAbs1, unit.letters1, unit.rowAbs1, unit.row1, rowOffset, colOffset);
    const second =
      unit.letters2 !== undefined
        ? shiftEndpoint(unit.colAbs2 ?? '', unit.letters2, unit.rowAbs2 ?? '', unit.row2 ?? '', rowOffset, colOffset)
        : undefined;
    if (first === null || second === null) {
      // Any endpoint off-grid collapses the whole unit to #REF!.
      return `${unit.sheet1 ?? ''}#REF!`;
    }
    let replaced = `${unit.sheet1 ?? ''}${first}`;
    if (second !== undefined) replaced += `:${unit.sheet2 ?? ''}${second}`;
    return replaced;
  });
}

/** 1-based inclusive cell rectangle (rows AND columns 1-based). */
export interface RefRect {
  minRow: number;
  maxRow: number;
  minCol: number;
  maxCol: number;
}

/**
 * Excel MOVE (cut-paste) semantics for formulas inside the moved block:
 * references whose entire unit lies within the moved source rect follow the
 * block — shifted by the move offset REGARDLESS of `$` anchors (a move
 * relocates absolute references too, `$` markers are preserved) — while
 * references pointing outside the block stay verbatim. Sheet-qualified units
 * are left untouched (conservative: we cannot tell if the prefix names the
 * moved sheet). References OUTSIDE the moved block that point into it are the
 * engine's job, not the paster's.
 */
export function rewriteReferencesIntoRect(
  formula: string,
  rect: RefRect,
  rowOffset: number,
  colOffset: number
): string {
  if (!formula.startsWith('=') || (rowOffset === 0 && colOffset === 0)) return formula;
  const inside = (letters: string, digits: string): boolean => {
    const column = spreadsheetColumnNumber(letters);
    const row = Number(digits);
    return row >= rect.minRow && row <= rect.maxRow && column >= rect.minCol && column <= rect.maxCol;
  };
  const move = (colAbs: string, letters: string, rowAbs: string, digits: string): string | null => {
    const column = spreadsheetColumnNumber(letters) + colOffset;
    const row = Number(digits) + rowOffset;
    if (row < 1 || column < 1) return null;
    return `${colAbs}${spreadsheetColumnLabel(column - 1)}${rowAbs}${row}`;
  };
  return mapFormulaReferences(formula, (unit) => {
    if (unit.sheet1 || unit.sheet2) return null;
    if (!inside(unit.letters1, unit.row1)) return null;
    if (unit.letters2 !== undefined && !inside(unit.letters2, unit.row2 ?? '0')) return null;
    const first = move(unit.colAbs1, unit.letters1, unit.rowAbs1, unit.row1);
    const second =
      unit.letters2 !== undefined
        ? move(unit.colAbs2 ?? '', unit.letters2, unit.rowAbs2 ?? '', unit.row2 ?? '')
        : undefined;
    if (first === null || second === null) return '#REF!';
    return second !== undefined ? `${first}:${second}` : first;
  });
}
