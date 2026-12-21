/**
 * Excel Fill Down / Fill Right (mod+D / mod+R). Pure: the grid supplies a
 * cell accessor and the selection; this module derives the fill geometry
 * and builds the ONE `set_cells` batch (= one undo) that copies the source
 * line across the targets. Fill IS copy-source-then-paste-to-rest, so it
 * reuses the clipboard machinery's reference rewriting
 * (`rewriteFormulaReferences`, Excel copy semantics: `$` anchors pin per
 * axis, off-grid collapses to #REF!) instead of reinventing it. Values
 * re-enter the RAW typed value when the accessor knows it (the formatted
 * display would destroy precision: 0.1049 rendered "10%" must not re-enter
 * as 0.1) and fall back to the display string otherwise; a BLANK source
 * clears its targets (Excel); source number formats ride along when the
 * accessor knows them.
 */

import type { SpreadsheetCellEdit, SpreadsheetGridCell } from '@/lib/ipc/spreadsheet';
import { rewriteFormulaReferences } from '@/lib/formulaRewrite';
import {
  refFromPos,
  selectionRect,
  type GridRect,
  type GridSelection,
} from '@/lib/gridSelection';

export type FillDirection = 'down' | 'right';

/** One source cell as the fill accessor reports it. */
export interface FillCellData {
  /** Display value ('' for an empty cell). */
  v: string;
  f?: string;
  /** Source scalar kind, including errors represented as raw JSON strings. */
  t?: SpreadsheetGridCell['t'];
  /**
   * Raw typed value of the source cell (parsed projection `value_json`).
   * When present it re-enters INSTEAD of the display string `v`: numbers
   * and booleans re-enter typed at full precision, strings re-enter with
   * text forced (see `rawEntryValue`). Undefined means the raw is unknown
   * (formula cells, legacy rows, or a failed raw read) — the fill degrades
   * to the display string.
   */
  raw?: string | number | boolean;
  /**
   * Number-format code of the source cell. A string applies that code to
   * the target; null means "known General" and RESETS the target's format
   * (Excel fill copies formats, default included); undefined means the
   * format is unknown — the edit omits the directive and leaves the
   * target's format alone (graceful degradation when a format read fails).
   */
  nf?: string | null;
}

/** Fill geometry: the line copied FROM and the rect written TO. */
export interface FillRects {
  /** One row (down) or one column (right); may sit OUTSIDE the selection. */
  source: GridRect;
  /** The cells the fill writes, always inside the selection. */
  targets: GridRect;
}

/**
 * Where a fill over `rect` reads and writes. A multi-line selection copies
 * its own first line (top row / left column) into the rest — Excel's
 * Ctrl+D / Ctrl+R. A FLAT selection (single row for down, single column
 * for right) copies the line directly above/left of it into the selection:
 * Excel's single-cell fill-from-neighbor, generalized to the whole flat
 * selection. Null when that neighbor line would sit off-grid (fill down
 * from row 1, fill right from column A) — the fill is a no-op.
 */
export function fillRects(rect: GridRect, direction: FillDirection): FillRects | null {
  if (direction === 'down') {
    const flat = rect.minRow === rect.maxRow;
    const sourceRow = flat ? rect.minRow - 1 : rect.minRow;
    if (sourceRow < 1) return null;
    return {
      source: { minRow: sourceRow, maxRow: sourceRow, minCol: rect.minCol, maxCol: rect.maxCol },
      targets: {
        minRow: flat ? rect.minRow : rect.minRow + 1,
        maxRow: rect.maxRow,
        minCol: rect.minCol,
        maxCol: rect.maxCol,
      },
    };
  }
  const flat = rect.minCol === rect.maxCol;
  const sourceCol = flat ? rect.minCol - 1 : rect.minCol;
  if (sourceCol < 0) return null;
  return {
    source: { minRow: rect.minRow, maxRow: rect.maxRow, minCol: sourceCol, maxCol: sourceCol },
    targets: {
      minRow: rect.minRow,
      maxRow: rect.maxRow,
      minCol: flat ? rect.minCol : rect.minCol + 1,
      maxCol: rect.maxCol,
    },
  };
}

/** The wire directive for a KNOWN source format (see FillCellData.nf). */
function numberFormatDirective(nf: string | null): 'general' | { code: string } {
  const normalized = (nf ?? '').trim();
  if (normalized === '' || /^general$/i.test(normalized)) return 'general';
  return { code: nf as string };
}

/**
 * Parse a projection `value_json` (JSON text) into the raw value a fill
 * re-enters. Numbers, booleans, and non-empty strings qualify; null
 * (formula rows), empty strings, and unparseable/legacy JSON return
 * undefined — the fill falls back to the display string.
 */
export function parseFillRawValue(
  valueJson: string | null
): string | number | boolean | undefined {
  if (valueJson === null) return undefined;
  let raw: unknown;
  try {
    raw = JSON.parse(valueJson);
  } catch {
    return undefined; // legacy/unparseable raw: never guess at content
  }
  if (typeof raw === 'number' && Number.isFinite(raw)) return raw;
  if (typeof raw === 'boolean') return raw;
  if (typeof raw === 'string' && raw !== '') return raw;
  return undefined;
}

/**
 * TS twin of the backend's plain-number rule (storage/spreadsheet_grid.rs
 * `is_plain_number`): `-?\d+(\.\d+)?` only, finite — exponent forms ("1E5")
 * and leading `+` count as text.
 */
function isPlainNumberText(text: string): boolean {
  const trimmed = text.trim();
  return /^-?\d+(\.\d+)?$/.test(trimmed) && Number.isFinite(Number(trimmed));
}

/**
 * The wire value re-entering a RAW source value, mirroring session
 * hydration (spreadsheet/session.rs `text_hydration_input`): numbers and
 * booleans re-enter typed — full precision, never the formatted display —
 * known errors re-enter bare and known text always quote-forces. Legacy
 * plain-number strings without a kind re-enter bare; other strings get an apostrophe
 * so numeric-LOOKING text ("10%", "1,234", "$5") stays text instead of
 * re-parsing as a number. Shared with the clipboard paste path
 * (gridClipboard), which re-enters raw values under the same rule.
 */
export function rawEntryValue(
  raw: string | number | boolean,
  type?: SpreadsheetGridCell['t']
): string | number | boolean {
  if (typeof raw !== 'string' || type === 'e' || type === 'n' || type === 'b') return raw;
  if (type === 's') return `'${raw}`;
  return isPlainNumberText(raw) ? raw : `'${raw}`;
}

/**
 * Eagerly snapshot the fill's SOURCE line through `cellAt` into a plain
 * ref-keyed map. The grid's window cache is shared mutable state — a
 * concurrent invalidation while the fill awaits its raw/format read would
 * make late `cellAt` calls read undefined and turn the fill into silent
 * CLEARS. Callers snapshot synchronously after the cache is loaded, then
 * feed `buildFillEdits` from the snapshot. Empty map when the fill is a
 * no-op (see `fillRects`).
 */
export function snapshotFillSource(
  cellAt: (row: number, col: number) => FillCellData | undefined,
  selection: GridSelection,
  direction: FillDirection
): Map<string, FillCellData> {
  const snapshot = new Map<string, FillCellData>();
  const rects = fillRects(selectionRect(selection), direction);
  if (!rects) return snapshot;
  const { source } = rects;
  for (let row = source.minRow; row <= source.maxRow; row += 1) {
    for (let col = source.minCol; col <= source.maxCol; col += 1) {
      const data = cellAt(row, col);
      if (data) snapshot.set(refFromPos({ row, col }), data);
    }
  }
  return snapshot;
}

/**
 * The `set_cells` edits for a fill over `selection`, row-major. Each target
 * copies its line's source cell: formulas rewrite relative refs by the
 * (target - source) offset, values re-enter the raw typed value when known
 * (display string otherwise; see FillCellData.raw), and a blank source
 * produces a bare clear edit. `cellAt` follows the grid convention
 * (row 1-based, col 0-based) and returning undefined means a blank cell.
 * Empty result = no-op (nothing to fill from; see fillRects).
 */
export function buildFillEdits(
  cellAt: (row: number, col: number) => FillCellData | undefined,
  selection: GridSelection,
  direction: FillDirection
): SpreadsheetCellEdit[] {
  const rects = fillRects(selectionRect(selection), direction);
  if (!rects) return [];
  const { source, targets } = rects;
  const edits: SpreadsheetCellEdit[] = [];
  for (let row = targets.minRow; row <= targets.maxRow; row += 1) {
    for (let col = targets.minCol; col <= targets.maxCol; col += 1) {
      const sourceRow = direction === 'down' ? source.minRow : row;
      const sourceCol = direction === 'down' ? col : source.minCol;
      const data = cellAt(sourceRow, sourceCol);
      const edit: SpreadsheetCellEdit = { cell_ref: refFromPos({ row, col }) };
      if (data?.f) {
        edit.formula = rewriteFormulaReferences(data.f, row - sourceRow, col - sourceCol);
      } else if (data?.raw !== undefined) {
        edit.value = rawEntryValue(data.raw, data.t);
      } else if (data !== undefined && data.v !== '') {
        edit.value = data.t ? rawEntryValue(data.v, data.t) : data.v;
      }
      // Neither set -> the edit clears the target (blank source, Excel).
      if (data?.nf !== undefined) edit.number_format = numberFormatDirective(data.nf);
      edits.push(edit);
    }
  }
  return edits;
}
