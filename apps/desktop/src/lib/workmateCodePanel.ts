/**
 * Pure logic for the Workmate code panel (Track M v0): help copy and the
 * SQL-result -> set_cells materialization. Kept out of the component file
 * so it stays unit-testable and fast-refresh friendly.
 */

import type { SpreadsheetCellEdit, SpreadsheetOperation } from '@/lib/ipc/spreadsheet';
import { refFromPos } from '@/lib/gridSelection';

export type WorkmateCodeTab = 'sql' | 'python';

/** Active-cell target for "Insert at selection" (row 1-based, col 0-based). */
export interface WorkmateCodeAnchor {
  row: number;
  col: number;
  sheetName: string;
}

export const SQL_HELP =
  'Read-only DuckDB SQL over this model. Tables: cells, formulas, dependencies, ' +
  'cell_values, sheets, comments, assumptions, sources, diagnostics. 500 rows max.';

export const PYTHON_HELP =
  'import glasswork_sheet as gs — the prelude is the whole API in v0: gs.cells ' +
  '(dict "A1" -> value for the active sheet), gs.get(ref), gs.set(ref, value), ' +
  'gs.set_range(start_ref, rows). "=..." strings become formulas; None clears. ' +
  'Edits apply as one undoable batch (actor "script") after the script exits. ' +
  'No pip installs or file helpers.';

/** Rows shown in the results table; the backend command caps at 500 too. */
export const SQL_DISPLAY_ROW_LIMIT = 500;

export function formatSqlExecutionTime(milliseconds: number): string {
  if (!Number.isFinite(milliseconds) || milliseconds < 0) return '';
  if (milliseconds < 1) return `${milliseconds.toFixed(2)} ms`;
  if (milliseconds < 100) return `${milliseconds.toFixed(1)} ms`;
  return `${Math.round(milliseconds)} ms`;
}

export function displaySqlValue(value: unknown): string {
  if (value === null || value === undefined) return '';
  if (typeof value === 'object') return JSON.stringify(value);
  return String(value);
}

/**
 * Materialize a SQL result grid as ONE `set_cells` batch anchored at the
 * active cell: header row first, data rows below. Null cells are skipped
 * (they must not clear whatever the sheet holds there); non-scalar values
 * land as their JSON text.
 */
export function buildInsertOperation(
  columns: string[],
  rows: unknown[][],
  anchor: WorkmateCodeAnchor
): SpreadsheetOperation | null {
  const cells: SpreadsheetCellEdit[] = [];
  const push = (row: number, col: number, value: string | number | boolean) => {
    cells.push({ cell_ref: refFromPos({ row, col }), value });
  };
  columns.forEach((name, index) => push(anchor.row, anchor.col + index, name));
  rows.slice(0, SQL_DISPLAY_ROW_LIMIT).forEach((line, rowIndex) => {
    line.forEach((value, colIndex) => {
      if (value === null || value === undefined) return;
      const cellValue =
        typeof value === 'number' || typeof value === 'boolean'
          ? value
          : displaySqlValue(value);
      push(anchor.row + 1 + rowIndex, anchor.col + colIndex, cellValue);
    });
  });
  if (cells.length === 0) return null;
  return { type: 'set_cells', sheet_name: anchor.sheetName, cells };
}
