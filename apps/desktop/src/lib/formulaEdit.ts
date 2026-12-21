/**
 * Formula "point mode" (Excel): while editing text that starts with "=",
 * clicking another cell inserts that cell's reference at the caret when the
 * caret follows an operator — instead of committing the edit. Clicking a
 * different cell while the inserted ref is still untouched REPLACES it.
 * Also home to the other in-editor formula helpers: draft auto-close and
 * F4 `$`-anchor cycling.
 */

import { mapFormulaReferences, rewriteReferencesIntoRect } from '@/lib/formulaRewrite';
import type { GridRect } from '@/lib/gridSelection';

/**
 * Operators after which a pointed cell reference is valid. Trailing spaces
 * are allowed ("=A1 + " still points). "=" alone qualifies.
 */
const POINT_OPERATOR = /[=+\-*/^,(<>:]\s*$/;

/** True when a click at this caret position should insert a reference. */
export function isPointContext(textBeforeCaret: string): boolean {
  if (!textBeforeCaret.startsWith('=')) return false;
  return POINT_OPERATOR.test(textBeforeCaret);
}

/**
 * A sheet-qualified A1 reference for cross-sheet point mode. Excel leaves
 * simple identifiers bare (`Inputs!A1`) and quotes names that contain
 * spaces/punctuation or could themselves be parsed as a cell reference.
 */
export function qualifyFormulaCellRef(sheetName: string, cellRef: string): string {
  const simpleIdentifier = /^[A-Za-z_][A-Za-z0-9_.]*$/.test(sheetName);
  const qualifier =
    simpleIdentifier
      ? sheetName
      : `'${sheetName.replace(/'/g, "''")}'`;
  return `${qualifier}!${cellRef}`;
}

/**
 * Append the ")"s an unfinished formula draft is missing (Excel auto-closes
 * "=SUM(B3" to "=SUM(B3)" on commit). Parens inside double-quoted string
 * literals do not count; Excel's escaped quote ("") falls out naturally.
 * Non-formula text returns unchanged.
 */
export function autoCloseFormula(draft: string): string {
  if (!draft.startsWith('=')) return draft;
  let open = 0;
  let inString = false;
  for (const char of draft) {
    if (inString) {
      if (char === '"') inString = false;
    } else if (char === '"') {
      inString = true;
    } else if (char === '(') {
      open += 1;
    } else if (char === ')' && open > 0) {
      open -= 1;
    }
  }
  return open > 0 ? draft + ')'.repeat(open) : draft;
}

/** The next F4 anchor state from the current one (Excel's cycle):
 *  A1 -> $A$1 -> A$1 -> $A1 -> A1. Returned as [col marker, row marker]. */
function nextAnchorState(colAnchored: boolean, rowAnchored: boolean): [string, string] {
  if (!colAnchored && !rowAnchored) return ['$', '$']; // A1  -> $A$1
  if (colAnchored && rowAnchored) return ['', '$']; //    $A$1 -> A$1
  if (!colAnchored && rowAnchored) return ['$', '']; //   A$1 -> $A1
  return ['', '']; //                                     $A1 -> A1
}

/**
 * Excel's F4 while editing a formula: cycle the `$` anchors of the reference
 * the caret touches (caret anywhere from the unit's start to just past its
 * end) through A1 -> $A$1 -> A$1 -> $A1 -> A1. Ranges cycle BOTH endpoints
 * to the same state, derived from the first endpoint; sheet qualifiers are
 * preserved; references inside string literals never match. Returns the new
 * draft plus the caret (end of the rewritten reference), or null when the
 * draft is not a formula or the caret is not on a reference.
 */
export function cycleReferenceAnchors(
  draft: string,
  caret: number
): { text: string; caret: number } | null {
  if (!draft.startsWith('=')) return null;
  let cycledEnd: number | null = null;
  const text = mapFormulaReferences(draft, (unit, original, index) => {
    if (cycledEnd !== null || caret < index || caret > index + original.length) return null;
    const [colAbs, rowAbs] = nextAnchorState(unit.colAbs1 === '$', unit.rowAbs1 === '$');
    const anchored = (letters: string, digits: string) =>
      `${colAbs}${letters.toUpperCase()}${rowAbs}${digits}`;
    let replaced = `${unit.sheet1 ?? ''}${anchored(unit.letters1, unit.row1)}`;
    if (unit.letters2 !== undefined) {
      replaced += `:${unit.sheet2 ?? ''}${anchored(unit.letters2, unit.row2 ?? '')}`;
    }
    cycledEnd = index + replaced.length;
    return replaced;
  });
  return cycledEnd === null ? null : { text, caret: cycledEnd };
}

/** Span of the last point-inserted ref, tracked until any key is typed. */
export interface PointRefSpan {
  start: number;
  end: number;
}

export interface PointRefInsertion {
  text: string;
  start: number;
  end: number;
}

/**
 * Insert `ref` into `draft` at the current selection. A non-collapsed text
 * selection is replaced, matching Excel's F2 point mode. With a collapsed
 * caret at the end of a still-pending inserted ref, the new ref replaces
 * that pending ref (clicking cell after cell swaps the pointed reference).
 * Returns null when the insertion start is not in point context — the
 * caller falls back to commit-and-select.
 */
export function insertPointRef(
  draft: string,
  selectionStart: number,
  selectionEnd: number,
  pending: PointRefSpan | null,
  ref: string
): PointRefInsertion | null {
  const hasSelection = selectionEnd > selectionStart;
  const start = !hasSelection && pending && pending.end === selectionStart && pending.start >= 0
    ? pending.start
    : selectionStart;
  const replaceEnd = hasSelection ? selectionEnd : selectionStart;
  const before = draft.slice(0, start);
  if (!isPointContext(before)) return null;
  return {
    text: before + ref + draft.slice(replaceEnd),
    start,
    end: start + ref.length,
  };
}

/**
 * Excel range-finder drag: move one highlighted reference to `target` while
 * preserving the token's `$` markers and range shape. Unlike copy semantics,
 * direct manipulation moves absolute references too; it is the same rule as
 * moving a referenced block. The caller supplies the exact formula span so
 * identical references elsewhere remain untouched.
 */
export function moveFormulaReference(
  draft: string,
  start: number,
  end: number,
  source: GridRect,
  target: GridRect
): { text: string; start: number; end: number } | null {
  if (!draft.startsWith('=') || start < 1 || end <= start || end > draft.length) return null;
  const rowOffset = target.minRow - source.minRow;
  const colOffset = target.minCol - source.minCol;
  if (rowOffset === 0 && colOffset === 0) return null;
  const token = draft.slice(start, end);
  const moved = rewriteReferencesIntoRect(
    `=${token}`,
    {
      minRow: source.minRow,
      maxRow: source.maxRow,
      minCol: source.minCol + 1,
      maxCol: source.maxCol + 1,
    },
    rowOffset,
    colOffset
  ).slice(1);
  if (!moved || moved === token) return null;
  return {
    text: draft.slice(0, start) + moved + draft.slice(end),
    start,
    end: start + moved.length,
  };
}
