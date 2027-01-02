import type { SpreadsheetChangeBatch, SpreadsheetOperation } from '@/lib/ipc/spreadsheet';
import { spreadsheetColumnLabel } from '@/lib/spreadsheetA1';
export interface SpreadsheetOperationPresentation {
  label: string;
  detail: string;
  changes?: SpreadsheetOperationChange[];
  hiddenChangeCount?: number;
}

export interface SpreadsheetOperationChange {
  target: string;
  previous?: string;
  next: string;
}

const DISPLAYED_CELL_CHANGE_LIMIT = 12;
const DISPLAYED_CELL_VALUE_LIMIT = 160;

/** Column ops carry 1-based `col` (the Rust engine's), so col 9 is "I". */
function columnLetter(col: number): string {
  return spreadsheetColumnLabel(col - 1);
}

function plural(count: number, singular: string, pluralForm = `${singular}s`): string {
  return `${count} ${count === 1 ? singular : pluralForm}`;
}

function cellList(cells: string[]): string {
  if (cells.length <= 4) return cells.join(', ');
  return `${cells.slice(0, 4).join(', ')} +${cells.length - 4}`;
}

function compactCellValue(value: string): string {
  if (value.length <= DISPLAYED_CELL_VALUE_LIMIT) return value;
  return `${value.slice(0, DISPLAYED_CELL_VALUE_LIMIT - 1)}…`;
}

function presentedCellValue(edit: {
  value?: string | number | boolean | null;
  formula?: string | null;
}): string {
  if (edit.formula?.trim()) return compactCellValue(edit.formula);
  if (edit.value === null || edit.value === undefined) return '(blank)';
  if (typeof edit.value === 'boolean') return edit.value ? 'TRUE' : 'FALSE';
  if (typeof edit.value === 'string') {
    return compactCellValue(edit.value.length === 0 ? '""' : edit.value);
  }
  return String(edit.value);
}

function presentedCellChanges(
  cells: Array<{
    cell_ref: string;
    value?: string | number | boolean | null;
    formula?: string | null;
  }>,
  previousValues?: NonNullable<SpreadsheetChangeBatch['previousCellValues']>[number]
): Pick<SpreadsheetOperationPresentation, 'changes' | 'hiddenChangeCount'> {
  return {
    changes: cells.slice(0, DISPLAYED_CELL_CHANGE_LIMIT).map((cell, index) => ({
      target: cell.cell_ref,
      previous: previousValues && index < previousValues.length
        ? presentedCellValue({ value: previousValues[index] })
        : undefined,
      next: presentedCellValue(cell),
    })),
    hiddenChangeCount: Math.max(0, cells.length - DISPLAYED_CELL_CHANGE_LIMIT),
  };
}

/** Compact, deterministic copy for the ledger-backed Inspect changes UI. */
export function presentSpreadsheetOperation(
  operation: SpreadsheetOperation,
  previousValues?: NonNullable<SpreadsheetChangeBatch['previousCellValues']>[number]
): SpreadsheetOperationPresentation {
  switch (operation.type) {
    case 'set_cell':
      return {
        label: `Edited ${operation.cell}`,
        detail: operation.sheet,
        ...presentedCellChanges([{ ...operation, cell_ref: operation.cell }], previousValues),
      };
    case 'set_cells': {
      const cells = operation.cells.map((cell) => cell.cell_ref);
      return {
        label: `Edited ${plural(cells.length, 'cell')}`,
        detail: `${operation.sheet_name} · ${cellList(cells)}`,
        ...presentedCellChanges(operation.cells, previousValues),
      };
    }
    case 'set_cell_styles': {
      const cells = [...new Set(operation.styles.map((style) => style.cell))];
      return {
        label: `Formatted ${plural(cells.length, 'cell')}`,
        detail: `${operation.sheet_name} · ${cellList(cells)}`,
      };
    }
    case 'fill_down':
      return {
        label: 'Filled down',
        detail: `${operation.sheet_name} · ${operation.source_ref} to row ${operation.target_end_row}`,
      };
    case 'insert_rows':
      return { label: `Inserted ${plural(operation.count, 'row')}`, detail: `${operation.sheet_name} · row ${operation.row}` };
    case 'delete_rows':
      return { label: `Deleted ${plural(operation.count, 'row')}`, detail: `${operation.sheet_name} · row ${operation.row}` };
    case 'insert_cols':
      return { label: `Inserted ${plural(operation.count, 'column')}`, detail: `${operation.sheet_name} · column ${columnLetter(operation.col)}` };
    case 'delete_cols':
      return { label: `Deleted ${plural(operation.count, 'column')}`, detail: `${operation.sheet_name} · column ${columnLetter(operation.col)}` };
    case 'set_column_width':
      return { label: 'Changed column width', detail: `${operation.sheet_name} · column ${columnLetter(operation.col)}` };
    case 'set_row_height':
      return { label: 'Changed row height', detail: `${operation.sheet_name} · row ${operation.row}` };
    case 'add_sheet':
      return { label: 'Added sheet', detail: operation.name };
    case 'rename_sheet':
      return { label: 'Renamed sheet', detail: `${operation.old} → ${operation.new}` };
    case 'delete_sheet':
      return { label: 'Deleted sheet', detail: operation.name };
    case 'move_sheet':
      return { label: 'Moved sheet', detail: `${operation.name} · position ${operation.index + 1}` };
    case 'copy_sheet':
      return {
        label: 'Copied sheet',
        detail: `${operation.source} → ${operation.name} · position ${operation.index + 1}`,
      };
    case 'set_sheet_tab_color':
      return {
        label: operation.color ? 'Changed tab color' : 'Cleared tab color',
        detail: operation.name,
      };
    case 'set_freeze_panes':
      return {
        label: operation.rows || operation.columns ? 'Froze panes' : 'Unfroze panes',
        detail: operation.rows || operation.columns
          ? `${operation.sheet_name} · ${operation.rows} rows, ${operation.columns} columns`
          : operation.sheet_name,
      };
    case 'add_chart':
      return { label: 'Added chart', detail: `${operation.sheet_name} · ${operation.anchor_cell}` };
    case 'update_chart':
      // The chart id is internal; say where the chart is when the op does.
      return { label: 'Updated chart', detail: [operation.sheet_name, operation.anchor_cell].filter(Boolean).join(' · ') || 'chart' };
    case 'delete_chart':
      return { label: 'Deleted chart', detail: 'chart' };
    case 'add_comment':
      return { label: 'Added comment', detail: `${operation.sheet} · ${operation.cell}` };
    case 'add_assumption':
      return { label: 'Added assumption', detail: operation.label };
    case 'add_assertion':
      return {
        label: 'Added assertion',
        detail: operation.sheet_name
          ? `${operation.sheet_name} · ${operation.label}`
          : operation.label,
      };
    case 'remove_assertion':
      return { label: 'Removed assertion', detail: operation.assertion_id };
    case 'attach_source':
      return { label: 'Attached source', detail: `${operation.sheet} · ${operation.cell} · ${operation.title}` };
    case 'remove_source':
      return { label: 'Removed source', detail: `${operation.sheet} · ${operation.cell}` };
    case 'detach_source':
      return { label: 'Removed source', detail: `${operation.sheet} · ${operation.cell}` };
    default: {
      const unknown = operation as { type?: string };
      return {
        label: 'Changed spreadsheet',
        detail: unknown.type ? `Unsupported operation: ${unknown.type}` : 'Unsupported operation',
      };
    }
  }
}

export function spreadsheetActorLabel(actor: string): string {
  if (actor === 'user') return 'You';
  if (actor === 'script') return 'Script';
  if (actor.startsWith('agent:')) return 'Workbench';
  if (actor === 'agent') return 'Workbench';
  return actor;
}

/** Human-visible changes inside one ledger batch. A set_cells operation is
 * one atomic undo record but carries one reviewable change per cell. */
export function spreadsheetBatchChangeCount(operations: SpreadsheetOperation[]): number {
  return operations.reduce((count, operation) => {
    if (operation.type === 'set_cells') return count + operation.cells.length;
    if (operation.type === 'set_cell_styles') {
      return count + new Set(operation.styles.map((style) => style.cell)).size;
    }
    return count + 1;
  }, 0);
}
