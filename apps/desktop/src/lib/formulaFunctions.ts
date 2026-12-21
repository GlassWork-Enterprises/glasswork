/**
 * Engine-supported formula function names and Tab autocompletion. The list
 * is the conformance-tested set (src-tauri/fixtures/formula_conformance/)
 * plus the ubiquitous aggregation basics the engine (IronCalc) supports.
 */

export const FORMULA_FUNCTIONS: readonly string[] = [
  'ABS',
  'AND',
  'AVERAGE',
  'AVERAGEIF',
  'AVERAGEIFS',
  'CHOOSE',
  'COLUMN',
  'COLUMNS',
  'CONCAT',
  'COUNT',
  'COUNTA',
  'COUNTBLANK',
  'COUNTIF',
  'COUNTIFS',
  'DATE',
  'DATEDIF',
  'DAY',
  'EDATE',
  'EOMONTH',
  'FILTER',
  'FIND',
  'FORMULATEXT',
  'FV',
  'IF',
  'IFERROR',
  'IFNA',
  'IFS',
  'INDEX',
  'INDIRECT',
  'INT',
  'IPMT',
  'IRR',
  'ISBLANK',
  'ISERROR',
  'ISNA',
  'ISNUMBER',
  'LAMBDA',
  'LARGE',
  'LEFT',
  'LEN',
  'LET',
  'MATCH',
  'MAX',
  'MAXIFS',
  'MEDIAN',
  'MID',
  'MIN',
  'MINIFS',
  'MOD',
  'MONTH',
  'NA',
  'NOT',
  'NPER',
  'NPV',
  'OFFSET',
  'OR',
  'PERCENTILE.INC',
  'PMT',
  'PPMT',
  'PV',
  'RANK.EQ',
  'RATE',
  'RIGHT',
  'ROUND',
  'ROUNDDOWN',
  'ROUNDUP',
  'ROW',
  'ROWS',
  'SEQUENCE',
  'SMALL',
  'SORT',
  'STDEV.S',
  'SUBSTITUTE',
  'SUBTOTAL',
  'SUM',
  'SUMIF',
  'SUMIFS',
  'SUMPRODUCT',
  'SWITCH',
  'TEXT',
  'TEXTJOIN',
  'TRIM',
  'UNIQUE',
  'UPPER',
  'VALUE',
  'VLOOKUP',
  'XIRR',
  'XLOOKUP',
  'XMATCH',
  'XNPV',
  'YEAR',
  'YEARFRAC',
];

export interface FunctionCompletion {
  text: string;
  caret: number;
}

function longestCommonPrefix(names: string[]): string {
  let prefix = names[0];
  for (const name of names.slice(1)) {
    let length = 0;
    while (length < prefix.length && length < name.length && prefix[length] === name[length]) {
      length += 1;
    }
    prefix = prefix.slice(0, length);
  }
  return prefix;
}

/**
 * Tab autocompletion for the function name ending at `caret` in a formula.
 * - A unique match completes to `NAME(` with the caret inside the parens.
 * - An ambiguous prefix completes to the candidates' common prefix.
 * - When the common prefix makes no progress, the shortest candidate wins
 *   ("=su" -> "=SUM(", not the longer SUBSTITUTE/SUMPRODUCT).
 * Returns null when `text` is not a formula or nothing completes.
 */
export function completeFormulaFunction(text: string, caret: number): FunctionCompletion | null {
  if (!text.startsWith('=')) return null;
  const before = text.slice(0, caret);
  const token = /([A-Za-z][A-Za-z0-9.]*)$/.exec(before);
  if (!token) return null;
  const start = caret - token[1].length;
  if (start === 0) return null; // the leading "=" is not a function position
  const prefix = token[1].toUpperCase();
  const candidates = FORMULA_FUNCTIONS.filter((name) => name.startsWith(prefix));
  if (candidates.length === 0) return null;

  const complete = (inserted: string): FunctionCompletion => ({
    text: text.slice(0, start) + inserted + text.slice(caret),
    caret: start + inserted.length,
  });
  if (candidates.length === 1) return complete(`${candidates[0]}(`);
  const common = longestCommonPrefix(candidates);
  if (common.length > prefix.length) return complete(common);
  const shortest = [...candidates].sort(
    (a, b) => a.length - b.length || a.localeCompare(b)
  )[0];
  return complete(`${shortest}(`);
}
