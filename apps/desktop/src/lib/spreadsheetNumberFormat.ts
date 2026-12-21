/**
 * The presentation boundary for spreadsheet values.
 *
 * GlassSheet stores Excel-compatible format codes verbatim. This module is
 * the one frontend authority that classifies those codes, renders cold-grid
 * values, supplies chart-axis formats, and exposes the user-facing preset
 * catalog. Import/export and the calculation engine remain free to preserve
 * codes this renderer does not yet understand; an unfamiliar code must never
 * change the underlying value.
 */

export type SpreadsheetNumberFormatCategory =
  | 'general'
  | 'number'
  | 'currency'
  | 'accounting'
  | 'date'
  | 'time'
  | 'percentage'
  | 'fraction'
  | 'scientific'
  | 'text'
  | 'special'
  | 'custom';

export interface SpreadsheetNumberFormatPreset {
  id: string;
  label: string;
  code: string;
  category: Exclude<SpreadsheetNumberFormatCategory, 'custom'>;
  /** A stable value used for the chooser's live sample. */
  sample: number | string;
}

export interface SpreadsheetNumberFormatCategoryDefinition {
  id: SpreadsheetNumberFormatCategory;
  label: string;
  presets: readonly SpreadsheetNumberFormatPreset[];
}

const preset = (
  category: SpreadsheetNumberFormatPreset['category'],
  id: string,
  label: string,
  code: string,
  sample: number | string
): SpreadsheetNumberFormatPreset => ({ category, id, label, code, sample });

const GENERAL_PRESETS = [preset('general', 'general', 'General', 'General', 1234.5)] as const;
const NUMBER_PRESETS = [
  preset('number', 'number-0', 'Number — 0 decimals', '#,##0', -1234.5),
  preset('number', 'number-1', 'Number — 1 decimal', '#,##0.0', -1234.5),
  preset('number', 'number-2', 'Number — 2 decimals', '#,##0.00', -1234.5),
  preset('number', 'number-plain-2', 'No thousands separator', '0.00', -1234.5),
  preset('number', 'number-parens-0', 'Negatives in parentheses', '#,##0;(#,##0)', -1234.5),
  preset(
    'number',
    'number-parens-2',
    '2 decimals; red parentheses',
    '#,##0.00;[Red](#,##0.00)',
    -1234.5
  ),
] as const;
const CURRENCY_PRESETS = [
  preset('currency', 'currency-usd', 'US dollar ($)', '[$$-409]#,##0.00;[Red]([$$-409]#,##0.00)', -1234.5),
  preset('currency', 'currency-gbp', 'British pound (£)', '[$£-809]#,##0.00;[Red]([$£-809]#,##0.00)', -1234.5),
  preset('currency', 'currency-eur', 'Euro (€)', '[$€-407]#,##0.00;[Red]([$€-407]#,##0.00)', -1234.5),
  preset('currency', 'currency-cny', 'Chinese yuan (¥)', '[$¥-804]#,##0.00;[Red]([$¥-804]#,##0.00)', -1234.5),
  preset('currency', 'currency-chf', 'Swiss franc (CHF)', '[$CHF-100C] #,##0.00;[Red]([$CHF-100C] #,##0.00)', -1234.5),
] as const;
const ACCOUNTING_PRESETS = [
  preset(
    'accounting',
    'accounting-usd',
    'US dollar ($)',
    '_([$$-409]* #,##0.00_);_([$$-409]* (#,##0.00);_([$$-409]* "-"??_);_(@_)',
    -1234.5
  ),
  preset(
    'accounting',
    'accounting-gbp',
    'British pound (£)',
    '_([$£-809]* #,##0.00_);_([$£-809]* (#,##0.00);_([$£-809]* "-"??_);_(@_)',
    -1234.5
  ),
  preset(
    'accounting',
    'accounting-eur',
    'Euro (€)',
    '_([$€-407]* #,##0.00_);_([$€-407]* (#,##0.00);_([$€-407]* "-"??_);_(@_)',
    -1234.5
  ),
  preset(
    'accounting',
    'accounting-cny',
    'Chinese yuan (¥)',
    '_([$¥-804]* #,##0.00_);_([$¥-804]* (#,##0.00);_([$¥-804]* "-"??_);_(@_)',
    -1234.5
  ),
  preset(
    'accounting',
    'accounting-chf',
    'Swiss franc (CHF)',
    '_([$CHF-100C]* #,##0.00_);_([$CHF-100C]* (#,##0.00);_([$CHF-100C]* "-"??_);_(@_)',
    -1234.5
  ),
] as const;
const DATE_PRESETS = [
  preset('date', 'date-short', '3/14/12', 'm/d/yy', 40982),
  preset('date', 'date-long', 'Wednesday, March 14, 2012', 'dddd, mmmm d, yyyy', 40982),
  preset('date', 'date-iso', '2012-03-14', 'yyyy-mm-dd', 40982),
  preset('date', 'date-month-day', '3/14', 'm/d', 40982),
  preset('date', 'date-padded', '03/14/12', 'mm/dd/yy', 40982),
  preset('date', 'date-day-month', '14-Mar', 'd-mmm', 40982),
  preset('date', 'date-day-month-year', '14-Mar-12', 'd-mmm-yy', 40982),
  preset('date', 'date-month-year', 'Mar-12', 'mmm-yy', 40982),
  preset('date', 'date-month-name', 'March 14, 2012', 'mmmm d, yyyy', 40982),
] as const;
const TIME_PRESETS = [
  preset('time', 'time-12h', '1:30 PM', 'h:mm AM/PM', 0.5625),
  preset('time', 'time-12h-seconds', '1:30:00 PM', 'h:mm:ss AM/PM', 0.5625),
  preset('time', 'time-24h', '13:30', 'hh:mm', 0.5625),
  preset('time', 'time-24h-seconds', '13:30:00', 'hh:mm:ss', 0.5625),
  preset('time', 'time-elapsed', '36:00:00', '[h]:mm:ss', 1.5),
] as const;
const PERCENTAGE_PRESETS = [
  preset('percentage', 'percent-0', 'Percentage — 0 decimals', '0%', 0.1234),
  preset('percentage', 'percent-1', 'Percentage — 1 decimal', '0.0%', 0.1234),
  preset('percentage', 'percent-2', 'Percentage — 2 decimals', '0.00%', 0.1234),
] as const;
const FRACTION_PRESETS = [
  preset('fraction', 'fraction-1', 'Up to one digit', '# ?/?', 1.25),
  preset('fraction', 'fraction-2', 'Up to two digits', '# ??/??', 1.125),
] as const;
const SCIENTIFIC_PRESETS = [
  preset('scientific', 'scientific-2', 'Scientific — 2 decimals', '0.00E+00', 1234567),
  preset('scientific', 'scientific-1', 'Scientific — 1 decimal', '0.0E+00', 1234567),
] as const;
const TEXT_PRESETS = [preset('text', 'text', 'Text', '@', '00123')] as const;
const SPECIAL_PRESETS = [
  preset('special', 'special-zip', 'ZIP Code', '00000', 1234),
  preset('special', 'special-zip4', 'ZIP Code + 4', '00000-0000', 123456789),
  preset('special', 'special-phone', 'Phone number', '(000) 000-0000', 2125550100),
  preset('special', 'special-ssn', 'Social Security number', '000-00-0000', 123456789),
] as const;

/**
 * The chooser catalog. Codes are ordinary Excel format codes, so SDK users
 * can use these presets or submit a custom code through the same contract.
 */
export const SPREADSHEET_NUMBER_FORMAT_CATEGORIES: readonly SpreadsheetNumberFormatCategoryDefinition[] = [
  { id: 'general', label: 'General', presets: GENERAL_PRESETS },
  { id: 'number', label: 'Number', presets: NUMBER_PRESETS },
  { id: 'currency', label: 'Currency', presets: CURRENCY_PRESETS },
  { id: 'accounting', label: 'Accounting', presets: ACCOUNTING_PRESETS },
  { id: 'date', label: 'Date', presets: DATE_PRESETS },
  { id: 'time', label: 'Time', presets: TIME_PRESETS },
  { id: 'percentage', label: 'Percentage', presets: PERCENTAGE_PRESETS },
  { id: 'fraction', label: 'Fraction', presets: FRACTION_PRESETS },
  { id: 'scientific', label: 'Scientific', presets: SCIENTIFIC_PRESETS },
  { id: 'text', label: 'Text', presets: TEXT_PRESETS },
  { id: 'special', label: 'Special', presets: SPECIAL_PRESETS },
  { id: 'custom', label: 'Custom', presets: [] },
] as const;

const MONTH_SHORT = ['Jan', 'Feb', 'Mar', 'Apr', 'May', 'Jun', 'Jul', 'Aug', 'Sep', 'Oct', 'Nov', 'Dec'];
const MONTH_LONG = [
  'January', 'February', 'March', 'April', 'May', 'June',
  'July', 'August', 'September', 'October', 'November', 'December',
];
const DAY_SHORT = ['Sun', 'Mon', 'Tue', 'Wed', 'Thu', 'Fri', 'Sat'];
const DAY_LONG = ['Sunday', 'Monday', 'Tuesday', 'Wednesday', 'Thursday', 'Friday', 'Saturday'];

/** Split format sections without treating quoted/escaped semicolons as separators. */
export function splitSpreadsheetNumberFormat(code: string): string[] {
  const sections: string[] = [];
  let section = '';
  let quoted = false;
  let bracketDepth = 0;
  for (let index = 0; index < code.length; index += 1) {
    const char = code[index];
    if (char === '\\' && index + 1 < code.length) {
      section += char + code[index + 1];
      index += 1;
      continue;
    }
    if (char === '"') quoted = !quoted;
    else if (!quoted && char === '[') bracketDepth += 1;
    else if (!quoted && char === ']' && bracketDepth > 0) bracketDepth -= 1;
    if (char === ';' && !quoted && bracketDepth === 0) {
      sections.push(section);
      section = '';
    } else {
      section += char;
    }
  }
  sections.push(section);
  return sections;
}

/** Minimal syntax gate for a user-authored custom code; imports stay lossless. */
export function spreadsheetNumberFormatCodeError(code: string): string | null {
  const normalized = code.trim();
  if (!normalized) return 'Enter a format code.';
  if (normalized.length > 255) return 'Format codes can contain at most 255 characters.';
  let quoted = false;
  let bracketDepth = 0;
  for (let index = 0; index < normalized.length; index += 1) {
    const char = normalized[index];
    if (char === '\\') {
      index += 1;
      continue;
    }
    if (char === '"') quoted = !quoted;
    else if (!quoted && char === '[') bracketDepth += 1;
    else if (!quoted && char === ']') {
      bracketDepth -= 1;
      if (bracketDepth < 0) return 'The format code has an unmatched closing bracket.';
    }
  }
  if (quoted) return 'The format code has an unmatched quote.';
  if (bracketDepth !== 0) return 'The format code has an unmatched opening bracket.';
  if (splitSpreadsheetNumberFormat(normalized).length > 4) {
    return 'A format code can contain at most four sections.';
  }
  return null;
}

function positiveSection(code: string): string {
  return splitSpreadsheetNumberFormat(code)[0]?.trim() ?? '';
}

function sectionForValue(code: string, value: number): { section: string; absolute: boolean } {
  const sections = splitSpreadsheetNumberFormat(code);
  if (value > 0) return { section: sections[0] ?? code, absolute: false };
  if (value < 0 && sections[1] !== undefined) return { section: sections[1], absolute: true };
  if (value === 0 && sections[2] !== undefined) return { section: sections[2], absolute: false };
  return { section: sections[0] ?? code, absolute: false };
}

function removeQuotedAndEscaped(code: string): string {
  return code
    .replace(/"(?:[^"]|"")*"/g, '')
    .replace(/\\./g, '')
    .replace(/_.|\*./g, '')
    .replace(/\[(?!h\]|m\]|s\])[^\]]*\]/gi, '');
}

/** Classify an arbitrary Excel code for the chooser and renderers. */
export function classifySpreadsheetNumberFormat(
  code: string | null | undefined
): SpreadsheetNumberFormatCategory {
  const normalized = (code ?? '').trim();
  if (!normalized || /^general$/i.test(normalized)) return 'general';
  const visible = removeQuotedAndEscaped(positiveSection(normalized));
  if (visible.includes('@')) return 'text';
  if (looksLikeDateOrTimeFormat(visible)) {
    return /(?:y|d)/i.test(visible) ? 'date' : 'time';
  }
  if (visible.includes('%')) return 'percentage';
  if (/[0#?]\s*\/\s*[0#?]/.test(visible)) return 'fraction';
  if (/[0#?](?:\.[0#?]+)?E[+-]?[0#?]+/i.test(visible)) return 'scientific';
  if (/\[\$(?:[^\]-]+)(?:-[^\]]+)?\]|[$€£¥]|CHF/i.test(normalized)) {
    return /_.|\*./.test(normalized) ? 'accounting' : 'currency';
  }
  return 'number';
}

/** Best matching chooser category; unfamiliar custom codes stay custom. */
export function chooserCategoryForNumberFormat(
  code: string | null | undefined
): SpreadsheetNumberFormatCategory {
  const normalized = (code ?? '').trim() || 'General';
  for (const category of SPREADSHEET_NUMBER_FORMAT_CATEGORIES) {
    if (category.presets.some((choice) => choice.code === normalized)) return category.id;
  }
  return classifySpreadsheetNumberFormat(normalized) === 'general'
    ? 'general'
    : 'custom';
}

/**
 * Format a plain raw numeric projection using an Excel-compatible code.
 * Already-formatted values and text are returned unchanged. The formatter
 * intentionally implements presentation only; format codes never coerce or
 * mutate the stored value.
 *
 * `raw` is the cell's stored input form. Under a General-with-literals code
 * the engine's text can still parse as a number (12 under `General"0"` is
 * "120"), so those cells render the stored number instead of re-formatting
 * the display text. Mirrors `format_display_value` (render/display.rs).
 */
export function formatSpreadsheetDisplayValue(
  value: string | number,
  numberFormat?: string | null,
  raw?: string | null
): string {
  const source = String(value);
  const code = numberFormat?.trim();
  if (!code || /^general$/i.test(code)) return source;
  const stored = raw == null || raw.trim() === '' ? Number.NaN : Number(raw.trim());
  if (
    Number.isFinite(stored)
    && /general/i.test(removeQuotedAndEscaped(sectionForValue(code, stored).section))
  ) {
    return formatExcelNumber(stored, code);
  }
  const numeric = typeof value === 'number' ? value : Number(source.trim());
  if (!Number.isFinite(numeric) || source.trim() === '') {
    if (classifySpreadsheetNumberFormat(code) === 'text') {
      return formatTextSection(source, splitSpreadsheetNumberFormat(code)[3] ?? positiveSection(code));
    }
    return source;
  }
  const category = classifySpreadsheetNumberFormat(code);
  if (category === 'text') return source;
  if (category === 'date' || category === 'time') {
    return formatExcelDateTime(numeric, sectionForValue(code, numeric).section);
  }
  return formatExcelNumber(numeric, code);
}

const FORMAT_COLORS: Readonly<Record<string, string>> = {
  black: '#000000',
  blue: '#0000FF',
  cyan: '#00FFFF',
  green: '#008000',
  magenta: '#FF00FF',
  red: '#FF0000',
  white: '#FFFFFF',
  yellow: '#FFFF00',
};

/** Font color declared by the active format section (`[Red]`, etc.). */
export function spreadsheetNumberFormatColor(
  value: string | number | null | undefined,
  numberFormat: string | null | undefined
): string | null {
  if (!numberFormat || value === null || value === undefined) return null;
  const numeric = typeof value === 'number' ? value : Number(value.trim());
  if (!Number.isFinite(numeric)) return null;
  const section = sectionForValue(numberFormat, numeric).section;
  for (const match of section.matchAll(/\[([^\]]+)\]/g)) {
    const color = FORMAT_COLORS[match[1].trim().toLowerCase()];
    if (color) return color;
  }
  return null;
}

function formatTextSection(value: string, section: string): string {
  if (!section.includes('@')) return value;
  return visibleFormatText(section).replace('@', value);
}

/**
 * The General token's number, rendered by IronCalc's rule so the browser
 * and the Rust display path (calc/number_format.rs) agree: nine decimals,
 * trailing zeros trimmed, for magnitudes in [1e-8, 1e11); otherwise a
 * five-decimal mantissa and a signed two-digit exponent (`1.23457E+11`).
 */
function formatGeneralNumber(value: number): string {
  const magnitude = Math.abs(value);
  if (magnitude >= 1e-8 && magnitude < 1e11) return trimFixed(toFixedTiesEven(value, 9));
  if (magnitude === 0) return '0';
  const exponent = Math.floor(Math.log10(magnitude));
  const mantissa = trimFixed(toFixedTiesEven(value / Number(`1e${exponent}`), 5));
  const sign = exponent < 0 ? '-' : '+';
  return `${mantissa}E${sign}${String(Math.abs(exponent)).padStart(2, '0')}`;
}

function trimFixed(text: string): string {
  return text.replace(/0+$/, '').replace(/\.$/, '');
}

/**
 * Rust's `{:.N}` (IronCalc's General) rounds an exact tie to even, while
 * `toFixed` rounds it away from zero: 0.0009765625 is 0.000976562 there.
 */
function toFixedTiesEven(value: number, digits: number): string {
  const rounded = value.toFixed(digits);
  const exact = value.toFixed(100);
  const cut = exact.indexOf('.') + 1 + digits;
  if (!/^50*$/.test(exact.slice(cut))) return rounded;
  const truncated = exact.slice(0, cut);
  return Number(truncated[truncated.length - 1]) % 2 === 0 ? truncated : rounded;
}

function visibleFormatText(section: string, generalValue?: number): string {
  let visible = '';
  for (let index = 0; index < section.length; index += 1) {
    const char = section[index];
    if (char === '"') {
      const end = section.indexOf('"', index + 1);
      if (end < 0) break;
      visible += section.slice(index + 1, end).replace(/""/g, '"');
      index = end;
      continue;
    }
    if (char === '\\' && index + 1 < section.length) {
      visible += section[index + 1];
      index += 1;
      continue;
    }
    if ((char === '_' || char === '*') && index + 1 < section.length) {
      index += 1;
      continue;
    }
    if (char === '[') {
      const end = section.indexOf(']', index + 1);
      if (end < 0) break;
      const body = section.slice(index + 1, end);
      const currency = /^\$([^\]-]*)(?:-[^\]]+)?$/.exec(body)?.[1];
      if (currency) visible += currency;
      index = end;
      continue;
    }
    // General is a numeric token, while quoted/escaped occurrences above
    // remain literal text. Custom formats may put labels on either side.
    if (generalValue !== undefined && /^general/i.test(section.slice(index))) {
      visible += formatGeneralNumber(generalValue);
      index += 'General'.length - 1;
      continue;
    }
    visible += char;
  }
  return visible;
}

interface NumericPattern {
  start: number;
  end: number;
  integer: string;
  decimals: string;
  percentCount: number;
  grouping: boolean;
  scaleCommas: number;
}

function numericPattern(section: string): NumericPattern | null {
  const visible = visibleFormatText(section);
  const match = /[0#?][0#?,]*(?:\.[0#?]+)?(?:[Ee][+-]?[0#?]+)?(?:\s+[0#?]+\/[0#?]+)?/.exec(visible);
  if (!match || match.index === undefined) return null;
  const pattern = match[0];
  const mantissa = pattern.split(/[Ee]/, 1)[0];
  const [integer = '', decimals = ''] = mantissa.split('.', 2);
  const trailingCommas = /,+$/.exec(integer)?.[0].length ?? 0;
  return {
    start: match.index,
    end: match.index + pattern.length,
    integer,
    decimals,
    percentCount: (visible.match(/%/g) ?? []).length,
    grouping: /#,##|0,0/.test(integer),
    scaleCommas: trailingCommas,
  };
}

function formatExcelNumber(value: number, code: string): string {
  const selected = sectionForValue(code, value);
  const magnitude = selected.absolute ? Math.abs(value) : value;
  if (/general/i.test(removeQuotedAndEscaped(selected.section))) {
    return visibleFormatText(selected.section, magnitude);
  }
  const visible = visibleFormatText(selected.section);
  const digitMask = formatDigitMask(value, visible);
  if (digitMask !== null) return digitMask;
  const pattern = numericPattern(selected.section);
  if (!pattern) return visible || String(value);
  const percentScale = 100 ** pattern.percentCount;
  const commaScale = 1_000 ** pattern.scaleCommas;
  const scaled = magnitude * percentScale / commaScale;
  let rendered: string;
  if (/[Ee][+-]?[0#?]+/i.test(visible.slice(pattern.start, pattern.end))) {
    rendered = formatScientific(Math.abs(scaled), pattern.decimals);
  } else if (/[0#?]\s*\/\s*[0#?]/.test(visible.slice(pattern.start, pattern.end))) {
    rendered = formatFraction(Math.abs(scaled), visible.slice(pattern.start, pattern.end));
  } else {
    const maximumFractionDigits = pattern.decimals.length;
    const minimumFractionDigits = (pattern.decimals.match(/0/g) ?? []).length;
    const requiredIntegerDigits = Math.max(1, (pattern.integer.match(/0/g) ?? []).length);
    rendered = Math.abs(scaled).toLocaleString('en-US', {
      useGrouping: pattern.grouping,
      minimumIntegerDigits: requiredIntegerDigits,
      minimumFractionDigits,
      maximumFractionDigits,
    });
  }
  const prefix = visible.slice(0, pattern.start);
  const suffix = visible.slice(pattern.end);
  // Mirror the substrate: rounded zero has no automatic minus. Explicit
  // negative sections still own their literal sign or parentheses.
  const nonzeroDigits = /[1-9]/.test(rendered.split(/[Ee]/, 1)[0]);
  const automaticNegative = value < 0 && nonzeroDigits && !selected.absolute && !prefix.includes('-');
  return `${automaticNegative ? '-' : ''}${prefix}${rendered}${suffix}`;
}

/** Excel's common fixed-width Special formats (ZIP, phone, SSN). */
function formatDigitMask(value: number, visible: string): string | null {
  // Plain zero placeholders specify a minimum width, never a digit limit.
  // Only split groups (phone/SSN/ZIP+4) need literal-position masking.
  if (!/^[0()\-\s]+$/.test(visible) || !/0[()\-\s]+0/.test(visible)) return null;
  const width = (visible.match(/0/g) ?? []).length;
  if (width === 0) return null;
  const digits = String(Math.trunc(Math.abs(value))).padStart(width, '0').slice(-width);
  let cursor = 0;
  const rendered = visible.replace(/0/g, () => digits[cursor++] ?? '0');
  return `${value < 0 ? '-' : ''}${rendered}`;
}

function formatScientific(value: number, decimals: string): string {
  const digits = decimals.length;
  const [coefficient, exponentText] = Math.abs(value).toExponential(digits).split('e');
  const exponent = Number(exponentText);
  return `${value < 0 ? '-' : ''}${coefficient}E${exponent >= 0 ? '+' : '-'}${String(Math.abs(exponent)).padStart(2, '0')}`;
}

function formatFraction(value: number, pattern: string): string {
  const absolute = Math.abs(value);
  const whole = Math.trunc(absolute);
  const fraction = absolute - whole;
  const denominatorPattern = /\/\s*([?0#]+)/.exec(pattern)?.[1] ?? '?';
  const maximumDenominator = 10 ** denominatorPattern.length - 1;
  let bestNumerator = 0;
  let bestDenominator = 1;
  let bestError = Number.POSITIVE_INFINITY;
  for (let denominator = 1; denominator <= maximumDenominator; denominator += 1) {
    const numerator = Math.round(fraction * denominator);
    const error = Math.abs(fraction - numerator / denominator);
    if (error < bestError) {
      bestError = error;
      bestNumerator = numerator;
      bestDenominator = denominator;
    }
  }
  if (bestNumerator === bestDenominator) return `${value < 0 ? '-' : ''}${whole + 1}`;
  const sign = value < 0 ? '-' : '';
  if (bestNumerator === 0) return `${sign}${whole}`;
  return `${sign}${whole > 0 ? `${whole} ` : ''}${bestNumerator}/${bestDenominator}`;
}

function looksLikeDateOrTimeFormat(format: string): boolean {
  const visible = removeQuotedAndEscaped(format);
  return /(?:y{1,4}|d{1,4}|h{1,2}|s{1,2}|AM\/PM|A\/P|\[(?:h|m|s)\])/i.test(visible);
}

interface ExcelDateParts {
  year: number;
  month: number;
  day: number;
  weekday: number;
  hour: number;
  minute: number;
  second: number;
  millisecond: number;
  elapsedHours: number;
  elapsedMinutes: number;
  elapsedSeconds: number;
}

function excelDateParts(serial: number): ExcelDateParts {
  const days = Math.floor(serial);
  const dayFraction = ((serial % 1) + 1) % 1;
  const totalMilliseconds = Math.round(dayFraction * 86_400_000) % 86_400_000;
  const fakeLeapDay = days === 60;
  const adjustedDays = days < 60 ? days : days - 1;
  const date = new Date(Date.UTC(1899, 11, 31) + adjustedDays * 86_400_000);
  const elapsedSeconds = Math.round(Math.abs(serial) * 86_400);
  return {
    year: fakeLeapDay ? 1900 : date.getUTCFullYear(),
    month: fakeLeapDay ? 2 : date.getUTCMonth() + 1,
    day: fakeLeapDay ? 29 : date.getUTCDate(),
    weekday: fakeLeapDay ? 4 : date.getUTCDay(),
    hour: Math.floor(totalMilliseconds / 3_600_000),
    minute: Math.floor(totalMilliseconds / 60_000) % 60,
    second: Math.floor(totalMilliseconds / 1_000) % 60,
    millisecond: totalMilliseconds % 1_000,
    elapsedHours: Math.floor(elapsedSeconds / 3_600),
    elapsedMinutes: Math.floor(elapsedSeconds / 60),
    elapsedSeconds,
  };
}

function formatExcelDateTime(serial: number, section: string): string {
  const parts = excelDateParts(serial);
  const hasMeridiem = /AM\/PM|A\/P/i.test(section);
  let output = '';
  for (let index = 0; index < section.length;) {
    const remainder = section.slice(index);
    const char = section[index];
    if (char === '"') {
      const end = section.indexOf('"', index + 1);
      if (end < 0) break;
      output += section.slice(index + 1, end).replace(/""/g, '"');
      index = end + 1;
      continue;
    }
    if (char === '\\' && index + 1 < section.length) {
      output += section[index + 1];
      index += 2;
      continue;
    }
    if ((char === '_' || char === '*') && index + 1 < section.length) {
      index += 2;
      continue;
    }
    if (char === '[') {
      const end = section.indexOf(']', index + 1);
      if (end < 0) break;
      const token = section.slice(index + 1, end).toLowerCase();
      if (token === 'h') output += String(parts.elapsedHours);
      else if (token === 'm') output += String(parts.elapsedMinutes);
      else if (token === 's') output += String(parts.elapsedSeconds);
      index = end + 1;
      continue;
    }
    const meridiem = /^(AM\/PM|A\/P)/i.exec(remainder)?.[0];
    if (meridiem) {
      const pm = parts.hour >= 12;
      output += meridiem.toLowerCase() === 'a/p' ? (pm ? 'P' : 'A') : (pm ? 'PM' : 'AM');
      index += meridiem.length;
      continue;
    }
    const token = /^(yyyy|mmmm|dddd|mmm|ddd|yy|hh|mm|ss|dd|y|m|d|h|s)/i.exec(remainder)?.[0];
    if (token) {
      output += renderDateToken(section, index, token, parts, hasMeridiem);
      index += token.length;
      continue;
    }
    if (char === '.' && /^\.0+/.test(remainder)) {
      const zeros = /^\.(0+)/.exec(remainder)?.[1] ?? '';
      output += `.${String(parts.millisecond).padStart(3, '0').slice(0, zeros.length)}`;
      index += zeros.length + 1;
      continue;
    }
    output += char;
    index += 1;
  }
  return output;
}

function renderDateToken(
  format: string,
  index: number,
  token: string,
  parts: ExcelDateParts,
  hasMeridiem: boolean
): string {
  const lower = token.toLowerCase();
  if (lower.startsWith('y')) {
    return lower === 'yy'
      ? String(parts.year % 100).padStart(2, '0')
      : String(parts.year).padStart(4, '0');
  }
  if (lower.startsWith('d')) {
    if (lower === 'dddd') return DAY_LONG[parts.weekday];
    if (lower === 'ddd') return DAY_SHORT[parts.weekday];
    return lower === 'dd' ? String(parts.day).padStart(2, '0') : String(parts.day);
  }
  if (lower.startsWith('h')) {
    const hour = hasMeridiem ? (parts.hour % 12 || 12) : parts.hour;
    return lower === 'hh' ? String(hour).padStart(2, '0') : String(hour);
  }
  if (lower.startsWith('s')) {
    return lower === 'ss' ? String(parts.second).padStart(2, '0') : String(parts.second);
  }
  const minute = isMinuteToken(format, index, token.length);
  const value = minute ? parts.minute : parts.month;
  if (!minute && lower === 'mmmm') return MONTH_LONG[parts.month - 1];
  if (!minute && lower === 'mmm') return MONTH_SHORT[parts.month - 1];
  return lower === 'mm' ? String(value).padStart(2, '0') : String(value);
}

function isMinuteToken(format: string, index: number, length: number): boolean {
  const before = format.slice(0, index);
  const after = format.slice(index + length);
  if (/h{1,2}\s*:?\s*$/i.test(before) || /^\s*:\s*s{1,2}/i.test(after)) return true;
  if (/^\s*:\s*/.test(after) && /h{1,2}/i.test(before)) return true;
  const timeOnly = /h|s|AM\/PM|A\/P|\[(?:h|s)\]/i.test(format)
    && !/y|d/i.test(removeQuotedAndEscaped(format));
  return timeOnly;
}

/** D3 number-format approximation used where Vega accepts only a format string. */
export function d3FormatFromNumFormat(numFormat: string | undefined): string | undefined {
  if (!numFormat) return undefined;
  const section = positiveSection(numFormat);
  if (looksLikeDateOrTimeFormat(section)) return undefined;
  const visible = visibleFormatText(section).replace(/\s+/g, '');
  const pattern = numericPattern(section);
  if (!pattern || /[0#?]\s*\/\s*[0#?]/.test(visible)) return undefined;
  const decimals = pattern.decimals.length;
  if (visible.includes('%')) return `.${decimals}%`;
  if (/[Ee][+-]?[0#?]+/i.test(visible)) return `.${decimals}e`;
  const currency = currencySymbol(section);
  return `${currency === '$' ? '$' : ''}${pattern.grouping ? ',' : ''}.${decimals}f`;
}

/** D3-time mapping for the date/time tokens used by Excel chart axes. */
export function d3TimeFormatFromNumFormat(numFormat: string | undefined): string | undefined {
  if (!numFormat) return undefined;
  const section = positiveSection(numFormat);
  if (!looksLikeDateOrTimeFormat(section)) return undefined;
  let output = '';
  for (let index = 0; index < section.length;) {
    const remainder = section.slice(index);
    const char = section[index];
    if (char === '"') {
      const end = section.indexOf('"', index + 1);
      if (end < 0) break;
      output += section.slice(index + 1, end);
      index = end + 1;
      continue;
    }
    if (char === '\\' && index + 1 < section.length) {
      output += section[index + 1];
      index += 2;
      continue;
    }
    if (char === '[') {
      const end = section.indexOf(']', index + 1);
      if (end < 0) break;
      index = end + 1;
      continue;
    }
    const token = /^(AM\/PM|A\/P|yyyy|mmmm|dddd|mmm|ddd|yy|hh|mm|ss|dd|y|m|d|h|s)/i.exec(remainder)?.[0];
    if (!token) {
      output += char;
      index += 1;
      continue;
    }
    const lower = token.toLowerCase();
    const mapped = (() => {
      if (lower === 'am/pm' || lower === 'a/p') return '%p';
      if (lower === 'yyyy') return '%Y';
      if (lower === 'yy' || lower === 'y') return '%y';
      if (lower === 'mmmm') return '%B';
      if (lower === 'mmm') return '%b';
      if (lower === 'dddd') return '%A';
      if (lower === 'ddd') return '%a';
      if (lower === 'dd') return '%d';
      if (lower === 'd') return '%-d';
      if (lower === 'hh') return /AM\/PM|A\/P/i.test(section) ? '%I' : '%H';
      if (lower === 'h') return /AM\/PM|A\/P/i.test(section) ? '%-I' : '%-H';
      if (lower === 'ss') return '%S';
      if (lower === 's') return '%-S';
      if (isMinuteToken(section, index, token.length)) return lower === 'mm' ? '%M' : '%-M';
      return lower === 'mm' ? '%m' : '%-m';
    })();
    output += mapped;
    index += token.length;
  }
  return output;
}

function currencySymbol(section: string): string {
  const bracketed = /\[\$([^\]-]*)(?:-[^\]]+)?\]/.exec(section)?.[1];
  if (bracketed !== undefined) return bracketed;
  return /CHF|[$€£¥]/.exec(visibleFormatText(section))?.[0] ?? '';
}

/**
 * Axis formatting that preserves non-dollar currency prefixes and custom
 * suffixes through Vega's label expression when a bare d3 string cannot.
 */
export function vegaAxisFormatFromNumFormat(
  numFormat: string | undefined
): { format?: string; labelExpr?: string } {
  const format = d3FormatFromNumFormat(numFormat);
  if (!format || !numFormat) return format ? { format } : {};
  const section = positiveSection(numFormat);
  const visible = visibleFormatText(section);
  const pattern = numericPattern(section);
  if (!pattern) return { format };
  const prefix = visible.slice(0, pattern.start);
  const suffix = visible.slice(pattern.end).replace(/%/g, '');
  if ((!prefix || prefix === '$') && !suffix) return { format };
  const d3 = format.replace('$', '');
  const labelExpr = [
    prefix ? JSON.stringify(prefix) : null,
    `format(datum.value, ${JSON.stringify(d3)})`,
    suffix ? JSON.stringify(suffix) : null,
  ].filter(Boolean).join(' + ');
  return { labelExpr };
}
