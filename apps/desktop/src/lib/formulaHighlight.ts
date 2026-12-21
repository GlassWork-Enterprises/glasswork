/**
 * Excel "range finder": while a formula is being edited, every cell/range
 * reference in the draft gets a color, applied to the ref text in the
 * editor/formula bar and to a matching border overlay on the referenced
 * cells in the grid. Tokenization reuses the formulaRewrite scanner (one
 * parser); identical refs (case-insensitive) share a color, as in Excel.
 */

import { mapFormulaReferences, type RefUnitMatch } from '@/lib/formulaRewrite';
import type { GridRect } from '@/lib/gridSelection';
import { spreadsheetColumnNumber } from '@/lib/spreadsheetA1';

/** Excel range-finder color cycle (approximated), in assignment order. */
export const REF_HIGHLIGHT_COLORS = ['#4472C4', '#ED7D31', '#A64CA6', '#70AD47'] as const;

export const ROLE_COLORS = {
  input: '#4472C4',
  intermediate: '#70AD47',
  output: '#C9A227',
  error: '#C0392B',
  ghost: '#8892A0',
  touched: '#4472C4',
} as const;

export interface FormulaRefHighlight {
  /** Character span of the reference text in the formula. */
  start: number;
  end: number;
  text: string;
  color: string;
  /** Referenced rect (rows 1-based, cols 0-based); null for a 3-D range. */
  rect: GridRect | null;
  /**
   * Explicit target sheet, without Excel quoting/`!`; null means the
   * formula's origin sheet. Keeping sheet identity beside the rect lets the
   * grid paint every token on whichever tab is currently visible without
   * turning the ordinary active-cell ring into a fake reference color.
   */
  sheetName: string | null;
}

/** All reference units in a formula draft, colored in first-seen order. */
export function formulaReferenceHighlights(formula: string): FormulaRefHighlight[] {
  if (!formula.startsWith('=')) return [];
  const highlights: FormulaRefHighlight[] = [];
  const colorByRef = new Map<string, string>();
  mapFormulaReferences(formula, (unit, original, index) => {
    const key = original.toUpperCase();
    let color = colorByRef.get(key);
    if (!color) {
      color = REF_HIGHLIGHT_COLORS[colorByRef.size % REF_HIGHLIGHT_COLORS.length];
      colorByRef.set(key, color);
    }
    highlights.push({
      start: index,
      end: index + original.length,
      text: original,
      color,
      rect: refUnitRect(unit),
      sheetName: refUnitSheetName(unit),
    });
    return null; // scan only — the formula text stays unchanged
  });
  return highlights;
}

/** Cell rectangle for a unit, independent of which sheet owns it. */
function refUnitRect(unit: RefUnitMatch): GridRect | null {
  const firstSheet = normalizeSheetPrefix(unit.sheet1);
  const secondSheet = normalizeSheetPrefix(unit.sheet2);
  if (firstSheet && secondSheet && firstSheet !== secondSheet) return null;
  const col1 = spreadsheetColumnNumber(unit.letters1);
  const row1 = Number(unit.row1);
  const col2 =
    unit.letters2 !== undefined ? spreadsheetColumnNumber(unit.letters2) : col1;
  const row2 = unit.row2 !== undefined ? Number(unit.row2) : row1;
  return {
    minRow: Math.min(row1, row2),
    maxRow: Math.max(row1, row2),
    minCol: Math.min(col1, col2) - 1,
    maxCol: Math.max(col1, col2) - 1,
  };
}

/** Remove Excel's optional quotes and trailing `!` from a sheet prefix. */
function normalizeSheetPrefix(prefix: string | undefined): string | null {
  if (!prefix) return null;
  const withoutBang = prefix.slice(0, -1);
  if (!withoutBang.startsWith("'")) return withoutBang;
  return withoutBang.slice(1, -1).replace(/''/g, "'");
}

/**
 * A range may repeat its sheet prefix on the second endpoint. 3-D ranges
 * spanning two different sheets are not rectangular on one tab, so they
 * keep text color but intentionally paint no misleading cross-tab border.
 */
function refUnitSheetName(unit: RefUnitMatch): string | null {
  const first = normalizeSheetPrefix(unit.sheet1);
  const second = normalizeSheetPrefix(unit.sheet2);
  if (first && second && first !== second) return null;
  return first ?? second;
}
