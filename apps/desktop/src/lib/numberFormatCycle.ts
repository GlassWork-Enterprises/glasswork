/**
 * Banker number-format cycle (Track D v0): mod+Shift+N walks the selection's
 * number format through a fixed list. Pure helpers only — the grid wires
 * them to `spreadsheet_sql_run` (raw content read) and ONE `set_cells` batch.
 *
 * Why the SQL read: the ledger has no format-only edit — a `set_cells` entry
 * without value/formula CLEARS the cell (spreadsheet/apply.rs `set_cells`),
 * so each cycled cell must resend its content. Resending the grid cache's
 * DISPLAY value would destroy precision (0.0425 rendered "0.0" under
 * #,##0.0 would re-enter as 0), so the cycle reads the projection's raw
 * `value_json`/`formula` instead — and gets the anchor's CURRENT
 * `number_format` from the same query, so the cycle position derives from
 * real state, never a hidden counter.
 */

import type { SpreadsheetCellEdit, SpreadsheetGridCell } from '@/lib/ipc/spreadsheet';
/**
 * The fixed cycle. Plain numbers offer 1/2/0 decimals; money offers 2 then 0
 * decimals and NEVER 1 (Windows review, round 4 — $#,##0.00 is also the
 * agent-facing currency convention, so the cycle now matches it). The last
 * step is the plan's "0.0x" multiple; the literal x is quoted (`0.0"x"`)
 * because a quoted literal is the one form every format-code parser accepts.
 */
export const BANKER_FORMAT_CYCLE = [
  'General',
  '#,##0.0',
  '#,##0.00',
  '#,##0',
  '$#,##0.00',
  '$#,##0',
  '0.0%',
  '0.0"x"',
] as const;

/**
 * The step after `current` in the cycle. Null/empty/"general" (any case) is
 * position 0; an unrecognized custom format also enters at the first banker
 * step, so pressing the chord on any cell always makes visible progress.
 */
export function nextBankerFormat(current: string | null | undefined): string {
  const normalized = (current ?? '').trim();
  if (normalized === '' || /^general$/i.test(normalized)) return BANKER_FORMAT_CYCLE[1];
  const position = BANKER_FORMAT_CYCLE.findIndex((code) => code === normalized);
  if (position < 0) return BANKER_FORMAT_CYCLE[1];
  return BANKER_FORMAT_CYCLE[(position + 1) % BANKER_FORMAT_CYCLE.length];
}

/** The `number_format` wire directive for a cycle step ('General' resets). */
export function formatDirective(format: string): 'general' | { code: string } {
  return format === 'General' ? 'general' : { code: format };
}

/**
 * Read-only projection query for the cycle: raw content plus current format
 * of every occupied cell in the 1-BASED inclusive window. Column order is
 * the `FormatCycleRow` contract. The tauri-mock answers this exact shape
 * from its sheet state, so keep the text stable.
 */
export function formatCycleQuery(
  sheetName: string,
  rowStart: number,
  rowEnd: number,
  colStart: number,
  colEnd: number
): string {
  const escaped = sheetName.replace(/'/g, "''");
  return (
    `SELECT cell_ref, value_json, formula, number_format, value_type FROM cells ` +
    `WHERE sheet_name = '${escaped}' ` +
    `AND row_index BETWEEN ${rowStart} AND ${rowEnd} ` +
    `AND column_index BETWEEN ${colStart} AND ${colEnd} ` +
    `ORDER BY row_index, column_index`
  );
}

/** One parsed row of the cycle query. */
export interface FormatCycleRow {
  cellRef: string;
  /** Raw typed value as stored (JSON text), null for formula/legacy rows. */
  valueJson: string | null;
  formula: string | null;
  numberFormat: string | null;
  /** Source kind retained alongside the raw scalar; absent on legacy rows. */
  t?: SpreadsheetGridCell['t'];
}

/** Parse the SQL result rows (column order fixed by `formatCycleQuery`). */
export function parseFormatCycleRows(rows: unknown[][]): FormatCycleRow[] {
  return rows.map((row) => ({
    cellRef: String(row[0] ?? ''),
    valueJson: row[1] === null || row[1] === undefined ? null : String(row[1]),
    formula: row[2] === null || row[2] === undefined ? null : String(row[2]),
    numberFormat: row[3] === null || row[3] === undefined ? null : String(row[3]),
    ...(row[4] === 'n' || row[4] === 'b' || row[4] === 's' || row[4] === 'e' ? { t: row[4] } : {}),
  }));
}

/** The anchor cell's current format, null when the anchor is empty/absent. */
export function anchorNumberFormat(rows: FormatCycleRow[], anchorRef: string): string | null {
  return rows.find((row) => row.cellRef === anchorRef)?.numberFormat ?? null;
}

/**
 * One `set_cells` edit per cycleable cell: formulas resend their formula
 * text (exact by definition), constants resend the raw `value_json` number.
 * Imported workbook numbers are currently persisted as plain numeric JSON
 * strings, so normalize that one legacy representation too. Other text,
 * bools, errors, and rows without a typed raw value are skipped.
 */
export function buildFormatCycleEdits(
  rows: FormatCycleRow[],
  nextFormat: string
): SpreadsheetCellEdit[] {
  const directive = formatDirective(nextFormat);
  const edits: SpreadsheetCellEdit[] = [];
  for (const row of rows) {
    if (row.formula && row.formula.trim() !== '') {
      edits.push({ cell_ref: row.cellRef, formula: row.formula, number_format: directive });
      continue;
    }
    if (row.valueJson === null || (row.t !== undefined && row.t !== 'n')) continue;
    let raw: unknown;
    try {
      raw = JSON.parse(row.valueJson);
    } catch {
      continue; // legacy/unparseable raw: never guess at content
    }
    const numericValue =
      typeof raw === 'number'
        ? raw
        : typeof raw === 'string' && /^-?\d+(?:\.\d+)?$/.test(raw.trim())
          ? Number(raw)
          : null;
    if (numericValue === null || !Number.isFinite(numericValue)) continue;
    edits.push({ cell_ref: row.cellRef, value: numericValue, number_format: directive });
  }
  return edits;
}
