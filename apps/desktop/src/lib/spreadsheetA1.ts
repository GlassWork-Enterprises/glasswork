/**
 * Canonical frontend A1 codec.
 *
 * Grid coordinates use a 1-based row and zero-based column. Backend/cache
 * boundaries that use one-based columns must convert exactly once at that
 * boundary and name the conversion explicitly.
 */
export interface SpreadsheetCellPosition {
  row: number;
  column: number;
}

/** Parse an unqualified A1 cell into a 1-based row and zero-based column. */
export function parseCellRef(cell: string): SpreadsheetCellPosition | null {
  const match = cell.trim().toUpperCase().match(/^([A-Z]{1,3})(\d+)$/);
  if (!match) return null;
  return {
    column: spreadsheetColumnNumber(match[1]) - 1,
    row: Number(match[2]),
  };
}

export function normalizeCellRef(cell: string): string {
  const parsed = parseCellRef(cell);
  if (!parsed) return cell.toUpperCase();
  return `${spreadsheetColumnLabel(parsed.column)}${parsed.row}`;
}

/** Convert a zero-based column index to Excel letters. */
export function spreadsheetColumnLabel(zeroBasedIndex: number): string {
  let number = zeroBasedIndex + 1;
  let label = '';
  while (number > 0) {
    const remainder = (number - 1) % 26;
    label = String.fromCharCode(65 + remainder) + label;
    number = Math.floor((number - 1) / 26);
  }
  return label;
}

/** Convert Excel column letters to a one-based column number. */
export function spreadsheetColumnNumber(letters: string): number {
  let column = 0;
  for (const char of letters.toUpperCase()) {
    column = column * 26 + (char.charCodeAt(0) - 64);
  }
  return column;
}
