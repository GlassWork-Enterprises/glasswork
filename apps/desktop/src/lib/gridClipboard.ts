/**
 * Excel-grade cut/copy/paste buffer logic for the spreadsheet grid. Pure:
 * the component owns the state and the op dispatch, this module builds the
 * buffer and the paste batches. Semantics follow Excel:
 * - Cut does NOT clear the source; the clears ride in the PASTE batch so a
 *   single undo restores both source and destination.
 * - Copy-paste rewrites relative formula references by the paste offset;
 *   cut-paste moves formulas keeping refs OUTSIDE the moved block verbatim
 *   while refs INTO the moved block follow it (Excel move semantics, `$`
 *   anchors preserved but not exempt). References from cells outside the
 *   block into it are the engine's job and are not handled here.
 */

import type {
  SpreadsheetCellEdit,
  SpreadsheetCellStyle,
  SpreadsheetCellStyleEdit,
  SpreadsheetGridCell,
} from '@/lib/ipc/spreadsheet';
import { serializeTsv } from '@/lib/tsv';
import { parseFillRawValue, rawEntryValue } from '@/lib/gridFill';
import { refFromPos, type GridPos, type GridRect } from '@/lib/gridSelection';
import { rewriteFormulaReferences, rewriteReferencesIntoRect } from '@/lib/formulaRewrite';

export interface ClipboardCellData {
  /** Display value ('' for an empty cell). */
  v: string;
  f?: string;
  /** Captured scalar kind; JSON strings alone cannot distinguish errors from text. */
  t?: SpreadsheetGridCell['t'];
  /**
   * Raw typed value of the source cell (parsed projection `value_json`).
   * When present it re-enters on paste INSTEAD of the display string `v`,
   * exactly like a fill (gridFill `FillCellData.raw`): numbers and booleans
   * re-enter typed at full precision — 0.1049 rendered "10%" must not paste
   * as 0.1 — and strings re-enter quote-forced. Undefined means the raw is
   * unknown (formula cells, a failed raw read) — paste degrades to the
   * display string.
   */
  raw?: string | number | boolean;
  /** Exact number-format code and visual style for Paste All/Formats. */
  nf?: string;
  st?: SpreadsheetCellStyle;
}

export interface SpreadsheetClipboard {
  kind: 'copy' | 'cut';
  /** Source rectangle (marquee outline; cut clears it on paste). */
  rect: GridRect;
  /** Sheet the source was captured from. */
  sheetName: string;
  /** TSV as written to the system clipboard; the freshness check on paste. */
  text: string;
  /** Formula-preserving cell block, row-major. */
  cells: ClipboardCellData[][];
}

/** Snapshot the selected rect through a cell accessor (row 1-based, col 0-based). */
export function captureClipboard(
  kind: 'copy' | 'cut',
  rect: GridRect,
  sheetName: string,
  cellAt: (row: number, col: number) => ClipboardCellData | undefined
): SpreadsheetClipboard {
  const cells: ClipboardCellData[][] = [];
  for (let row = rect.minRow; row <= rect.maxRow; row += 1) {
    const line: ClipboardCellData[] = [];
    for (let col = rect.minCol; col <= rect.maxCol; col += 1) {
      const data = cellAt(row, col);
      line.push({
        v: data?.v ?? '',
        ...(data?.f !== undefined ? { f: data.f } : {}),
        ...(data?.t !== undefined ? { t: data.t } : {}),
        ...(data?.raw !== undefined ? { raw: data.raw } : {}),
        ...(data?.nf !== undefined ? { nf: data.nf } : {}),
        ...(data?.st !== undefined ? { st: data.st } : {}),
      });
    }
    cells.push(line);
  }
  const text = serializeTsv(cells.map((line) => line.map((cell) => cell.v)));
  return { kind, rect, sheetName, text, cells };
}

/** One raw content row of the projection read (numberFormatCycle
 * `FormatCycleRow`, structurally — the format column is not needed here). */
export interface ClipboardRawRow {
  /** Raw typed value as stored (JSON text), null for formula/legacy rows. */
  valueJson: string | null;
  formula: string | null;
  t?: SpreadsheetGridCell['t'];
}

/**
 * Merge the authoritative raw read into a captured buffer: the same
 * projection query the fill and format-cycle paths use answers `rowFor` by
 * cell ref. A returned row wins over the snapshot — formulas resend their
 * text, constants their typed `value_json`, never the formatted display. A
 * missing row (occupied-cells query miss) keeps the snapshot content, so a
 * failed or truncated read degrades by skipping the merge entirely. Visual
 * metadata (`nf` and `st`) always remains the captured source truth; enriching
 * content must never strip the formats used by Paste All/Formats. The TSV
 * `text` keeps the display values — the system clipboard carries what the
 * user sees. Returns a new buffer; the input is untouched.
 */
export function mergeClipboardRawContent(
  buffer: SpreadsheetClipboard,
  rowFor: (cellRef: string) => ClipboardRawRow | undefined
): SpreadsheetClipboard {
  return {
    ...buffer,
    cells: buffer.cells.map((line, rowIndex) =>
      line.map((cell, colIndex) => {
        const rowData = rowFor(
          refFromPos({
            row: buffer.rect.minRow + rowIndex,
            col: buffer.rect.minCol + colIndex,
          })
        );
        if (!rowData) return cell;
        const raw = parseFillRawValue(rowData.valueJson);
        return {
          v: cell.v,
          ...((rowData.t ?? cell.t) !== undefined ? { t: rowData.t ?? cell.t } : {}),
          ...(cell.nf !== undefined ? { nf: cell.nf } : {}),
          ...(cell.st !== undefined ? { st: cell.st } : {}),
          ...(rowData.formula?.trim() ? { f: rowData.formula } : {}),
          ...(raw !== undefined ? { raw } : {}),
        };
      })
    ),
  };
}

export interface PasteEdits {
  /** Writes at the destination (empty source cells become clear edits). */
  dest: SpreadsheetCellEdit[];
  /**
   * Source-rect clears for a cut buffer (empty for copy). When the paste
   * lands on the source sheet, cells the destination overwrites are excluded
   * so batch order cannot matter.
   */
  sourceClears: SpreadsheetCellEdit[];
}

export type PasteSpecialType = 'all' | 'formulas' | 'values' | 'formats';
export type PasteSpecialOperation = 'none' | 'add' | 'subtract' | 'multiply' | 'divide';

export interface PasteSpecialOptions {
  type: PasteSpecialType;
  operation: PasteSpecialOperation;
  skipBlanks: boolean;
  transpose: boolean;
}

export interface PasteSpecialEdits extends PasteEdits {
  styles: SpreadsheetCellStyleEdit[];
}

function stylePasteEdits(cell: string, style: SpreadsheetCellStyle | undefined): SpreadsheetCellStyleEdit[] {
  const edits: SpreadsheetCellStyleEdit[] = [{
    cell,
    font_color: style?.fc ?? null,
    bold: style?.b ?? null,
    italic: style?.i ?? null,
    underline: style?.u ?? null,
    fill_color: style?.bg ?? null,
    align: style?.al ? { h: style.al.h ?? null, v: style.al.v ?? null } : null,
    border: null,
  }];
  for (const [edge, border] of Object.entries(style?.bd ?? {})) {
    if (!border) continue;
    edits.push({
      cell,
      border: {
        edges: edge === 't' ? 'top' : edge === 'b' ? 'bottom' : edge === 'l' ? 'left' : 'right',
        style: border.s,
        color: border.c,
      },
    });
  }
  return edits;
}

function numericPasteValue(cell: ClipboardCellData | undefined): number | null {
  const candidate = typeof cell?.raw === 'number' ? cell.raw : cell?.v;
  if (typeof candidate === 'number') return Number.isFinite(candidate) ? candidate : null;
  if (typeof candidate !== 'string') return null;
  let normalized = candidate.trim().replace(/[$,\s]/g, '');
  const parenthesized = /^\((.*)\)$/.exec(normalized);
  if (parenthesized) normalized = `-${parenthesized[1]}`;
  const percent = normalized.endsWith('%');
  if (percent) normalized = normalized.slice(0, -1);
  const value = Number(normalized);
  return Number.isFinite(value) ? (percent ? value / 100 : value) : null;
}

function contentEdit(
  cell: ClipboardCellData,
  cellRef: string,
  type: PasteSpecialType,
  rowOffset: number,
  colOffset: number,
  destination: ClipboardCellData | undefined,
  operation: PasteSpecialOperation
): SpreadsheetCellEdit {
  const edit: SpreadsheetCellEdit = { cell_ref: cellRef };
  if (type === 'formats') {
    if (destination?.f) edit.formula = destination.f;
    else if (destination?.raw !== undefined) edit.value = rawEntryValue(destination.raw, destination.t);
    else if (destination?.v) edit.value = destination.t
      ? rawEntryValue(destination.v, destination.t) : destination.v;
  } else if (operation !== 'none') {
    const sourceNumber = numericPasteValue(cell);
    const destinationNumber = numericPasteValue(destination) ?? 0;
    if (sourceNumber !== null) {
      edit.value = operation === 'add'
        ? destinationNumber + sourceNumber
        : operation === 'subtract'
          ? destinationNumber - sourceNumber
          : operation === 'multiply'
            ? destinationNumber * sourceNumber
            : sourceNumber === 0
              ? '#DIV/0!'
              : destinationNumber / sourceNumber;
    }
  } else if (type === 'values') {
    if (cell.raw !== undefined) edit.value = rawEntryValue(cell.raw, cell.t);
    else if (cell.v !== '') edit.value = cell.t ? rawEntryValue(cell.v, cell.t) : cell.v;
  } else if (cell.f) {
    edit.formula = rewriteFormulaReferences(cell.f, rowOffset, colOffset);
  } else if (cell.raw !== undefined) edit.value = rawEntryValue(cell.raw, cell.t);
  else if (cell.v !== '') edit.value = cell.t ? rawEntryValue(cell.v, cell.t) : cell.v;

  if ((type === 'all' || type === 'formats') && cell.nf) {
    edit.number_format = { code: cell.nf };
  } else if (type === 'formats' && !cell.nf) {
    edit.number_format = 'general';
  }
  return edit;
}

/** Build Excel-style Paste Special as the same ordinary model operations
 * used by direct entry. The builder is pure so the SDK and UI can share its
 * semantics without exposing a paste-special-only agent tool. */
export function buildPasteSpecialEdits(
  buffer: SpreadsheetClipboard,
  anchor: GridPos,
  sameSheet: boolean,
  options: PasteSpecialOptions,
  destinationAt: (row: number, col: number) => ClipboardCellData | undefined,
  destinationRect?: GridRect
): PasteSpecialEdits {
  const dest: SpreadsheetCellEdit[] = [];
  const styles: SpreadsheetCellStyleEdit[] = [];
  const occupied = new Set<string>();
  const sourceRows = buffer.cells.length;
  const sourceCols = Math.max(0, ...buffer.cells.map((line) => line.length));
  const outputRows = options.transpose ? sourceCols : sourceRows;
  const outputCols = options.transpose ? sourceRows : sourceCols;
  const selectedRows = destinationRect
    ? destinationRect.maxRow - destinationRect.minRow + 1
    : 0;
  const selectedCols = destinationRect
    ? destinationRect.maxCol - destinationRect.minCol + 1
    : 0;
  // Excel tiles a copied block across an explicitly selected destination
  // when both destination dimensions are exact multiples of the source.
  // Cuts remain one-shot moves, and incompatible selections fall back to a
  // normal paste anchored at their top-left cell.
  const tileSelection = buffer.kind === 'copy'
    && outputRows > 0
    && outputCols > 0
    && selectedRows >= outputRows
    && selectedCols >= outputCols
    && selectedRows % outputRows === 0
    && selectedCols % outputCols === 0;
  const rowsToWrite = tileSelection ? selectedRows : outputRows;
  const colsToWrite = tileSelection ? selectedCols : outputCols;

  for (let outputRow = 0; outputRow < rowsToWrite; outputRow += 1) {
    for (let outputCol = 0; outputCol < colsToWrite; outputCol += 1) {
      const sourceOutputRow = outputRow % outputRows;
      const sourceOutputCol = outputCol % outputCols;
      const rowIndex = options.transpose ? sourceOutputCol : sourceOutputRow;
      const colIndex = options.transpose ? sourceOutputRow : sourceOutputCol;
      const cell = buffer.cells[rowIndex]?.[colIndex];
      if (!cell) continue;
      const blank = !cell.f && cell.raw === undefined && cell.v === '';
      if (options.skipBlanks && blank) continue;
      const targetRow = anchor.row + outputRow;
      const targetCol = anchor.col + outputCol;
      const cellRef = refFromPos({ row: targetRow, col: targetCol });
      occupied.add(`${targetRow}:${targetCol}`);
      dest.push(contentEdit(
        cell,
        cellRef,
        options.type,
        targetRow - (buffer.rect.minRow + rowIndex),
        targetCol - (buffer.rect.minCol + colIndex),
        destinationAt(targetRow, targetCol),
        options.operation
      ));
      if (options.type === 'all' || options.type === 'formats') {
        styles.push(...stylePasteEdits(cellRef, cell.st));
      }
    }
  }
  const sourceClears: SpreadsheetCellEdit[] = [];
  if (buffer.kind === 'cut') {
    for (let row = buffer.rect.minRow; row <= buffer.rect.maxRow; row += 1) {
      for (let col = buffer.rect.minCol; col <= buffer.rect.maxCol; col += 1) {
        if (sameSheet && occupied.has(`${row}:${col}`)) continue;
        sourceClears.push({ cell_ref: refFromPos({ row, col }) });
      }
    }
  }
  return { dest, sourceClears, styles };
}

/**
 * Build the paste batch anchored at `anchor`. `sameSheet` says whether the
 * paste targets the sheet the buffer was cut/copied from (controls both the
 * overlap exclusion and formula rewriting offsets applying to a cut).
 */
export function buildPasteEdits(
  buffer: SpreadsheetClipboard,
  anchor: GridPos,
  sameSheet: boolean
): PasteEdits {
  const rowOffset = anchor.row - buffer.rect.minRow;
  const colOffset = anchor.col - buffer.rect.minCol;
  const rows = buffer.rect.maxRow - buffer.rect.minRow;
  const cols = buffer.rect.maxCol - buffer.rect.minCol;
  const destRect: GridRect = {
    minRow: anchor.row,
    maxRow: anchor.row + rows,
    minCol: anchor.col,
    maxCol: anchor.col + cols,
  };

  const dest: SpreadsheetCellEdit[] = [];
  buffer.cells.forEach((line, rowIndex) => {
    line.forEach((cell, colIndex) => {
      const edit: SpreadsheetCellEdit = {
        cell_ref: refFromPos({ row: anchor.row + rowIndex, col: anchor.col + colIndex }),
      };
      if (cell.f) {
        edit.formula =
          buffer.kind === 'copy'
            ? rewriteFormulaReferences(cell.f, rowOffset, colOffset)
            : rewriteReferencesIntoRect(
                cell.f,
                {
                  minRow: buffer.rect.minRow,
                  maxRow: buffer.rect.maxRow,
                  // GridRect columns are 0-based; RefRect wants 1-based.
                  minCol: buffer.rect.minCol + 1,
                  maxCol: buffer.rect.maxCol + 1,
                },
                rowOffset,
                colOffset
              );
      } else if (cell.raw !== undefined) {
        // Raw typed re-entry (full precision / quote-forced text), exactly
        // like a fill — never the formatted display.
        edit.value = rawEntryValue(cell.raw, cell.t);
      } else if (cell.v !== '') {
        edit.value = cell.t ? rawEntryValue(cell.v, cell.t) : cell.v;
      }
      // All omitted -> the edit clears the destination cell.
      dest.push(edit);
    });
  });

  const sourceClears: SpreadsheetCellEdit[] = [];
  if (buffer.kind === 'cut' && (!sameSheet || rowOffset !== 0 || colOffset !== 0)) {
    for (let row = buffer.rect.minRow; row <= buffer.rect.maxRow; row += 1) {
      for (let col = buffer.rect.minCol; col <= buffer.rect.maxCol; col += 1) {
        const overlapsDest =
          sameSheet &&
          row >= destRect.minRow &&
          row <= destRect.maxRow &&
          col >= destRect.minCol &&
          col <= destRect.maxCol;
        if (overlapsDest) continue;
        sourceClears.push({ cell_ref: refFromPos({ row, col }) });
      }
    }
  }
  return { dest, sourceClears };
}
