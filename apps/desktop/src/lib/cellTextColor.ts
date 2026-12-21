/**
 * Banker text-color convention for spreadsheet cells (financial modeling
 * default): hardcoded numeric inputs render Excel input blue, formulas
 * inherit the sheet's black ink, formulas referencing another sheet render
 * Excel green, and plain text stays on the ink.
 */

import { formulaHasSheetReference } from '@/lib/formulaRewrite';

/** Display value that reads as a hardcoded number ("1,234.5", "4.0%", "$12"). */
export function isNumericInput(value: string): boolean {
  const cleaned = value.trim().replace(/^\$/, '').replace(/%$/, '').replace(/,/g, '');
  if (cleaned === '' || cleaned === '-') return false;
  return !Number.isNaN(Number(cleaned));
}

/**
 * Tailwind text class for a cell, or null for the default color (the
 * sheet's black ink). The classes carry the classic Excel palette:
 * `text-sheet-input` is input blue (#0000FF) and `text-sheet-cross-sheet`
 * is cross-sheet green (#008000) — the SAME hexes AutoColor persists
 * (src/lib/autoColor.ts), so display classes and ledger styles render
 * identically on the white sheet paper.
 *
 * `type` is the engine cell-type char served by fetch_range ("n" number,
 * "b" bool, "e" error, "s" string). When present it is authoritative: only
 * true numeric inputs render blue — a TEXT cell whose display value looks
 * numeric ("'10%") stays default. The display heuristic serves only rows
 * with no type (imported snapshots, demo grid).
 */
export function cellTextClass(
  value: string | undefined,
  formula: string | null | undefined,
  type?: string
): string | null {
  if (formula) return formulaHasSheetReference(formula) ? 'text-sheet-cross-sheet' : null;
  if (type !== undefined) return type === 'n' ? 'text-sheet-input' : null;
  if (value !== undefined && isNumericInput(value)) return 'text-sheet-input';
  return null;
}
