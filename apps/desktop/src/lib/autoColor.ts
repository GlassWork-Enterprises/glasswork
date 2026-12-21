import type { SpreadsheetCellStyleEdit } from '@/lib/ipc/spreadsheet';
/**
 * Macabacus-style AutoColor classification (Track D): a PURE mapping from
 * cached cell content to the banker font-color convention. The grid uses it
 * as a default-on display lens; the explicit context-menu action persists
 * the same colors as ONE `set_cell_styles` batch so the recolor is one undo.
 */

import { formulaHasSheetReference } from '@/lib/formulaRewrite';
import { isNumericInput } from '@/lib/cellTextColor';

/** Hardcoded numeric inputs (constants). */
export const AUTOCOLOR_INPUT_COLOR = '#0000FF';
/** Formulas referencing only same-sheet cells. */
export const AUTOCOLOR_FORMULA_COLOR = '#000000';
/** Formulas referencing other sheets in this workbook. */
export const AUTOCOLOR_CROSS_SHEET_COLOR = '#008000';
/** Formulas referencing another workbook ("[Book1.xlsx]Sheet1!A1"). */
export const AUTOCOLOR_EXTERNAL_COLOR = '#7030A0';

/** The cached content AutoColor classifies (the model-grid cache shape). */
export interface AutoColorCell {
  /** A1 reference, used verbatim as the style entry's `cell`. */
  cell: string;
  /** Display value. */
  v: string;
  /** Formula, when the cell holds one. */
  f?: string;
  /** Value-type discriminant ("n"/"b"/"e"/"s"); authoritative when present. */
  t?: string;
}

/**
 * True when the formula references an external workbook: a `[...]` workbook
 * qualifier outside string literals ("[Book1.xlsx]Sheet1!A1"). Mirrors the
 * string-literal skipping of `formulaHasSheetReference` so a bracket inside
 * quoted text never classifies as external.
 */
export function formulaHasExternalWorkbookRef(formula: string): boolean {
  let index = 0;
  while (index < formula.length) {
    const char = formula[index];
    if (char === '"') {
      // Skip the string literal ("" escapes an embedded quote).
      index += 1;
      while (index < formula.length) {
        if (formula[index] === '"') {
          if (formula[index + 1] === '"') {
            index += 2;
            continue;
          }
          index += 1;
          break;
        }
        index += 1;
      }
      continue;
    }
    if (char === '[') return true;
    index += 1;
  }
  return false;
}

/**
 * The AutoColor font color for one cell, or null to leave it untouched.
 * Precedence inside formulas: external workbook > cross-sheet > same-sheet
 * (an external ref always also contains a '!').
 *
 * Constants follow `cellTextClass`'s classification exactly: the engine `t`
 * discriminant is authoritative when present (a TEXT cell displaying "10%"
 * is not an input), and the display heuristic serves only legacy rows
 * without a type. Text, bools, and errors return null — AutoColor never
 * colors what it cannot classify as an input or formula.
 */
export function autoColorFor(cell: Pick<AutoColorCell, 'v' | 'f' | 't'>): string | null {
  if (cell.f) {
    if (formulaHasExternalWorkbookRef(cell.f)) return AUTOCOLOR_EXTERNAL_COLOR;
    if (formulaHasSheetReference(cell.f)) return AUTOCOLOR_CROSS_SHEET_COLOR;
    return AUTOCOLOR_FORMULA_COLOR;
  }
  if (cell.t !== undefined) return cell.t === 'n' ? AUTOCOLOR_INPUT_COLOR : null;
  return isNumericInput(cell.v) ? AUTOCOLOR_INPUT_COLOR : null;
}

/**
 * Important display classes let the AutoColor lens temporarily override an
 * imported explicit font color without mutating that source style. Turning
 * the lens off immediately reveals the persisted color again.
 */
export function autoColorClassFor(
  cell: Pick<AutoColorCell, 'v' | 'f' | 't'>
): string | null {
  switch (autoColorFor(cell)) {
    case AUTOCOLOR_INPUT_COLOR:
      return '!text-[#0000FF]';
    case AUTOCOLOR_FORMULA_COLOR:
      return '!text-[#000000]';
    case AUTOCOLOR_CROSS_SHEET_COLOR:
      return '!text-[#008000]';
    case AUTOCOLOR_EXTERNAL_COLOR:
      return '!text-[#7030A0]';
    default:
      return null;
  }
}

/**
 * Style entries for one `set_cell_styles` batch: one `font_color`-only entry
 * per classifiable cell (bold and fill stay untouched — each entry sets ONLY
 * the fields present). Unclassifiable cells (text labels, bools, errors)
 * contribute no entry at all, so their existing styles survive.
 */
export function buildAutoColorStyles(cells: AutoColorCell[]): SpreadsheetCellStyleEdit[] {
  const styles: SpreadsheetCellStyleEdit[] = [];
  for (const cell of cells) {
    const color = autoColorFor(cell);
    if (color) styles.push({ cell: cell.cell, font_color: color });
  }
  return styles;
}
