/**
 * TSV (tab-separated values) serialize/parse for spreadsheet clipboard
 * interchange. Follows the Excel clipboard convention: a cell containing a
 * tab, newline, or double quote is wrapped in double quotes with embedded
 * quotes doubled; everything else is written verbatim.
 */

function needsQuoting(value: string): boolean {
  return /[\t\n\r"]/.test(value);
}

/** Serialize a rectangular block of cell texts to clipboard TSV. */
export function serializeTsv(rows: string[][]): string {
  return rows
    .map((row) => row.map((cell) => (needsQuoting(cell) ? `"${cell.replace(/"/g, '""')}"` : cell)).join('\t'))
    .join('\n');
}

/**
 * Parse clipboard TSV into rows of cell texts. Handles quoted cells
 * (embedded tabs/newlines/doubled quotes) and both \n and \r\n row breaks.
 * Always returns at least one row with one cell.
 */
export function parseTsv(text: string): string[][] {
  const rows: string[][] = [];
  let row: string[] = [];
  let cell = '';
  let inQuotes = false;
  let index = 0;

  // A trailing newline terminates the last row rather than adding an empty one.
  const input = text.endsWith('\r\n') ? text.slice(0, -2) : text.endsWith('\n') ? text.slice(0, -1) : text;

  while (index < input.length) {
    const char = input[index];
    if (inQuotes) {
      if (char === '"') {
        if (input[index + 1] === '"') {
          cell += '"';
          index += 2;
          continue;
        }
        inQuotes = false;
        index += 1;
        continue;
      }
      cell += char;
      index += 1;
      continue;
    }
    if (char === '"' && cell === '') {
      inQuotes = true;
      index += 1;
      continue;
    }
    if (char === '\t') {
      row.push(cell);
      cell = '';
      index += 1;
      continue;
    }
    if (char === '\n' || char === '\r') {
      row.push(cell);
      rows.push(row);
      row = [];
      cell = '';
      index += char === '\r' && input[index + 1] === '\n' ? 2 : 1;
      continue;
    }
    cell += char;
    index += 1;
  }
  row.push(cell);
  rows.push(row);
  return rows;
}
