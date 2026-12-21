/** Pure spreadsheet-range to Vega conversion for Workbench charts. */
import type {
  SpreadsheetChartAxis,
  SpreadsheetChartSeries,
  SpreadsheetChartSpec,
  SpreadsheetGridFetchRangeRequest,
  SpreadsheetGridRange,
} from '@/lib/ipc/spreadsheet';
import { REF_HIGHLIGHT_COLORS } from '@/lib/formulaHighlight';
import type { GridRect } from '@/lib/gridSelection';
import { parseCellRef, spreadsheetColumnLabel } from '@/lib/spreadsheetA1';
import {
  d3TimeFormatFromNumFormat,
  formatSpreadsheetDisplayValue,
  vegaAxisFormatFromNumFormat,
} from '@/lib/spreadsheetNumberFormat';

// Compatibility exports for existing callers; implementation is shared by
// grid cells, charts, and the number-format chooser.
export { d3FormatFromNumFormat, d3TimeFormatFromNumFormat } from '@/lib/spreadsheetNumberFormat';

/**
 * Chart-spec -> Vega-Lite translation for the Workbench spreadsheet chart
 * cards. Everything here is pure: range refs are parsed, raw typed values
 * determine scale semantics, and format codes determine presentation. The
 * card owns fetching and this module owns shape. Charts render on canvas, so colors are literal hex (CSS
 * variables cannot reach a canvas).
 */

/** One resolved cell of a chart range: display value + backend value type. */
export interface ResolvedRangeCell {
  v: string;
  t?: 'n' | 'b' | 'e' | 's';
  raw?: string;
  nf?: string;
}

/** Resolved values keyed by the range ref EXACTLY as written in the spec. */
export type ResolvedChartData = Record<string, ResolvedRangeCell[]>;

/**
 * Space reserved inside a floating chart card for chart chrome. The live
 * Workbench renderer and the headless agent renderer both consume this one
 * contract so axis labels cannot fit on one surface and clip on the other.
 */
export const CHART_CARD_INSETS_PX = Object.freeze({
  top: 8,
  right: 24,
  bottom: 32,
  left: 8,
});

/** A parsed sheet-qualified A1 range; rows and cols 1-based, start <= end. */
export interface ParsedSheetRange {
  sheetName: string;
  rowStart: number;
  rowEnd: number;
  colStart: number;
  colEnd: number;
}

/**
 * Parse a sheet-qualified A1 range ("Model!$B$3:$M$3", "'My Sheet'!B3",
 * quoted names may contain escaped '' quotes). Returns null for anything
 * else — chart refs MUST be sheet-qualified, there is no active-sheet
 * fallback to guess against.
 */
export function parseSheetRange(ref: string): ParsedSheetRange | null {
  const match = /^(?:'((?:[^']|'')+)'|([^'!]+))!(\$?[A-Za-z]{1,3}\$?\d+)(?::(\$?[A-Za-z]{1,3}\$?\d+))?$/.exec(
    ref.trim()
  );
  if (!match) return null;
  const sheetName = match[1] ? match[1].replace(/''/g, "'") : match[2].trim();
  const start = parseA1(match[3]);
  const end = match[4] ? parseA1(match[4]) : start;
  if (!start || !end) return null;
  return {
    sheetName,
    rowStart: Math.min(start.row, end.row),
    rowEnd: Math.max(start.row, end.row),
    colStart: Math.min(start.col, end.col),
    colEnd: Math.max(start.col, end.col),
  };
}

function parseA1(cell: string): { row: number; col: number } | null {
  const parsed = parseCellRef(cell.replace(/\$/g, ''));
  return parsed ? { row: parsed.row, col: parsed.column + 1 } : null;
}

/**
 * Every sheet-qualified range ref a chart needs resolved: categories,
 * series values, and series names that are refs (deduped, spec order).
 */
export function chartRangeRefs(spec: SpreadsheetChartSpec): string[] {
  const refs: string[] = [];
  const push = (ref: string | undefined) => {
    if (ref && parseSheetRange(ref) && !refs.includes(ref)) refs.push(ref);
  };
  push(spec.categories);
  for (const series of spec.series) {
    push(series.values);
    push(series.name);
  }
  return refs;
}

export interface ChartRangeHighlight {
  reference: string;
  color: string;
  rect: GridRect;
}

/** Excel-style source-range outlines for a selected chart on the active sheet. */
export function chartRangeHighlights(
  spec: SpreadsheetChartSpec,
  activeSheetName: string
): ChartRangeHighlight[] {
  return chartRangeRefs(spec).flatMap((reference, index) => {
    const range = parseSheetRange(reference);
    if (!range || range.sheetName !== activeSheetName) return [];
    return [{
      reference,
      color: REF_HIGHLIGHT_COLORS[index % REF_HIGHLIGHT_COLORS.length],
      rect: {
        minRow: range.rowStart,
        maxRow: range.rowEnd,
        minCol: range.colStart - 1,
        maxCol: range.colEnd - 1,
      },
    }];
  });
}

/**
 * Numeric value of a resolved cell. Display strings carry spreadsheet
 * formatting, so "$1,234.5", "(500)" (negative), and "12%" (-> 0.12, the
 * underlying fraction) all coerce. Text cells (t: 's') and unparseable
 * displays are null — charts skip them rather than plot zeros.
 */
export function numericCellValue(cell: ResolvedRangeCell): number | null {
  if (cell.t === 's' || cell.t === 'e' || cell.v === '') return null;
  if (cell.t === 'b') return cell.v.toUpperCase() === 'TRUE' ? 1 : 0;
  const raw = cell.raw?.trim();
  if (raw && /^-?\d+(?:\.\d+)?(?:[Ee][+-]?\d+)?$/.test(raw)) {
    const numeric = Number(raw);
    if (Number.isFinite(numeric)) return numeric;
  }
  let text = cell.v.trim().replace(/[$,\s]/g, '');
  let negative = false;
  const parenthesized = /^\((.*)\)$/.exec(text);
  if (parenthesized) {
    negative = true;
    text = parenthesized[1];
  }
  let percent = false;
  if (text.endsWith('%')) {
    percent = true;
    text = text.slice(0, -1);
  }
  if (!/^-?\d*\.?\d+$/.test(text)) return null;
  let value = Number(text);
  if (percent) value /= 100;
  if (negative) value = -value;
  return value;
}

const DAY_MS = 86_400_000;

/** Parse the common Excel date displays returned by the grid into UTC ms. */
export function chartDateValue(label: string): number | null {
  const value = label.trim();
  let year: number;
  let month: number;
  let day: number;
  let match = /^(\d{1,2})[-/](\d{1,2})[-/](\d{2}|\d{4})$/.exec(value);
  if (match) {
    month = Number(match[1]);
    day = Number(match[2]);
    year = Number(match[3]);
    if (match[3].length === 2) year += year >= 70 ? 1900 : 2000;
  } else {
    match = /^(\d{4})[-/](\d{1,2})[-/](\d{1,2})$/.exec(value);
    if (match) {
      year = Number(match[1]);
      month = Number(match[2]);
      day = Number(match[3]);
    } else if (/^\d+(?:\.\d+)?$/.test(value)) {
      const serial = Number(value);
      // Excel's 1900 date system: 25569 is 1970-01-01. Restrict the
      // plausible range so ordinary category numbers aren't dates by
      // accident merely because the workbook declared a date axis.
      return serial >= 60 && serial <= 2_958_465
        ? Math.round((serial - 25_569) * DAY_MS)
        : null;
    } else {
      return null;
    }
  }
  const timestamp = Date.UTC(year, month - 1, day);
  const date = new Date(timestamp);
  return date.getUTCFullYear() === year
    && date.getUTCMonth() === month - 1
    && date.getUTCDate() === day
    ? timestamp
    : null;
}

// Default series palette matches the Rust xlsx chart mapper's professional
// Excel defaults (navy, gray, light blue, dark gray, tan, green) so in-app
// charts and exported charts read as the same chart. Colors assign by
// entity order — series index into this palette, point index for pie
// slices — and are never re-derived from a filtered subset.
export const CHART_DEFAULT_PALETTE = [
  '#1F4E79',
  '#7F7F7F',
  '#5B9BD5',
  '#404040',
  '#C9B370',
  '#6E8B5E',
];
// Waterfall semantics in classic Excel colors (green up, red down, blue
// total) — charts render on the white sheet paper, where the old Midnight
// Glass pastels washed out.
const WATERFALL_COLORS = { increase: '#70AD47', decrease: '#C00000', total: '#4472C4' };
const TEXT_PRIMARY = '#404040';
const TEXT_SECONDARY = '#595959';
/** Gap between a horizontal bar's end and its data label. */
const BAR_LABEL_GAP_PX = 4;
/** Generous width of one 11px data-label glyph, for reserving label room. */
const LABEL_GLYPH_PX = 7;
// Excel-parity chart chrome on the white sheet paper: light gray value-axis
// gridlines, no chart border, and Excel's own #595959 axis labels (correct
// now that cards sit on paper instead of dark glass).
const GRID_COLOR = '#D9D9D9';
const AXIS_LABEL_COLOR = '#595959';

/**
 * vega-embed options for the app webview. The Tauri CSP (tauri.conf.json)
 * is script-src 'self' with no unsafe-eval, so vega MUST run in its
 * documented CSP-compliant mode: parse to an AST and evaluate it with
 * vega-interpreter ({ ast: true, expr }). A plain embed() call compiles
 * expressions with the Function constructor and throws under the CSP.
 * Canvas renderer + no action menu: the card owns chrome and PNG export.
 */
export function vegaEmbedOptions<Expr>(expressionInterpreter: Expr): {
  ast: true;
  expr: Expr;
  actions: false;
  renderer: 'canvas';
} {
  return { ast: true, expr: expressionInterpreter, actions: false, renderer: 'canvas' };
}

interface SeriesModel {
  name: string;
  values: Array<number | null>;
  series: SpreadsheetChartSeries;
  color: string;
}

/** Legend label: resolved single-cell ref > literal name > "Series N". */
function seriesName(
  series: SpreadsheetChartSeries,
  index: number,
  resolved: ResolvedChartData
): string {
  if (series.name && parseSheetRange(series.name)) {
    const cells = resolved[series.name];
    if (cells?.[0]?.v) return cells[0].v;
    // A name ref over a blank (or unresolved) cell must not surface the
    // raw range as the legend label.
    return `Series ${index + 1}`;
  }
  return series.name || `Series ${index + 1}`;
}

function buildSeriesModels(spec: SpreadsheetChartSpec, resolved: ResolvedChartData): SeriesModel[] {
  const palette = spec.style?.palette?.length ? spec.style.palette : CHART_DEFAULT_PALETTE;
  const names = new Set<string>();
  return spec.series.map((series, index) => {
    let name = seriesName(series, index, resolved);
    // Duplicate legend names would merge series in the color scale.
    while (names.has(name)) name = `${name} (${index + 1})`;
    names.add(name);
    return {
      name,
      values: (resolved[series.values] ?? []).map(numericCellValue),
      series,
      color: series.color ?? palette[index % palette.length],
    };
  });
}

interface CategoryModel {
  labels: string[];
  /** Date axes carry UTC timestamps; nominal axes carry their display text. */
  values: Array<string | number | null>;
  temporal: boolean;
}

/** Vega-Lite's explicit UTC date literal for authored temporal-axis ticks. */
export interface UtcDateTimeValue {
  year: number;
  month: number;
  date: number;
  utc: true;
}

function chartCategories(
  spec: SpreadsheetChartSpec,
  resolved: ResolvedChartData,
  length: number
): CategoryModel {
  const cells = spec.categories ? resolved[spec.categories] : undefined;
  const labels = Array.from({ length }, (_unused, index) => {
    const label = cells?.[index]?.v;
    return label !== undefined && label !== '' ? label : String(index + 1);
  });
  if (!spec.x_axis?.date_axis) return { labels, values: labels, temporal: false };
  const dates = labels.map((label, index) => chartDateValue(cells?.[index]?.raw ?? label));
  const parsed = dates.filter((value): value is number => value !== null).length;
  // A workbook may incorrectly retain dateAx after its source becomes text.
  // Require a clear majority before changing scale semantics; otherwise the
  // chart remains visible as nominal data instead of dropping most points.
  return parsed >= 2 && parsed / Math.max(1, labels.length) >= 0.8
    ? { labels, values: dates, temporal: true }
    : { labels, values: labels, temporal: false };
}

function axisDef(axis: SpreadsheetChartAxis | undefined, gridlines: boolean): Record<string, unknown> {
  const def: Record<string, unknown> = {
    grid: gridlines,
    gridColor: GRID_COLOR,
    domainColor: GRID_COLOR,
    tickColor: GRID_COLOR,
    labelColor: axis?.font_color ?? AXIS_LABEL_COLOR,
    titleColor: TEXT_SECONDARY,
    ...(axis?.font_bold !== undefined
      ? { labelFontWeight: axis.font_bold ? 'bold' : 'normal' }
      : {}),
  };
  if (axis?.label) def.title = axis.label;
  else def.title = null;
  Object.assign(def, vegaAxisFormatFromNumFormat(axis?.num_format));
  return def;
}

function addDateUnit(
  timestamp: number,
  unit: NonNullable<SpreadsheetChartAxis['major_time_unit']>,
  step: number
): number {
  if (unit === 'days') return timestamp + step * DAY_MS;
  const date = new Date(timestamp);
  return unit === 'months'
    ? Date.UTC(date.getUTCFullYear(), date.getUTCMonth() + step, date.getUTCDate())
    : Date.UTC(date.getUTCFullYear() + step, date.getUTCMonth(), date.getUTCDate());
}

/** Tick dates anchored to the source's first date, not January 1 guesses. */
export function dateAxisTickValues(
  axis: SpreadsheetChartAxis | undefined,
  values: Array<number | null>
): UtcDateTimeValue[] {
  const dates = values.filter((value): value is number => value !== null).sort((a, b) => a - b);
  if (dates.length === 0) return [];
  const first = dates[0];
  const last = dates[dates.length - 1];
  const spanDays = Math.max(1, (last - first) / DAY_MS);
  const inferredUnit: NonNullable<SpreadsheetChartAxis['major_time_unit']> =
    spanDays >= 730 ? 'years' : spanDays >= 60 ? 'months' : 'days';
  const unit = axis?.major_time_unit ?? inferredUnit;
  const inferredStep = unit === 'years'
    ? Math.max(1, Math.ceil(spanDays / (365.25 * 11)))
    : unit === 'months'
      ? Math.max(1, Math.ceil(spanDays / (30.4375 * 11)))
      : Math.max(1, Math.ceil(spanDays / 11));
  const step = Math.max(1, Math.round(axis?.major_unit ?? inferredStep));
  const ticks: UtcDateTimeValue[] = [];
  let cursor = first;
  // 1,000 is a defensive ceiling for malformed sub-day metadata. Normal
  // chart axes produce at most a few dozen values here.
  for (let index = 0; cursor <= last && index < 1_000; index += 1) {
    const date = new Date(cursor);
    ticks.push({
      year: date.getUTCFullYear(),
      month: date.getUTCMonth() + 1,
      date: date.getUTCDate(),
      utc: true,
    });
    const next = addDateUnit(cursor, unit, step);
    if (next <= cursor) break;
    cursor = next;
  }
  return ticks;
}

function categoryAxisDef(
  axis: SpreadsheetChartAxis | undefined,
  gridlines: boolean,
  categories: CategoryModel
): Record<string, unknown> {
  const def = axisDef(axis, gridlines);
  if (categories.temporal) {
    def.format = d3TimeFormatFromNumFormat(axis?.num_format) ?? '%-m/%-d/%Y';
    def.values = dateAxisTickValues(axis, categories.values as Array<number | null>);
    def.labelAngle = 0;
    def.labelOverlap = false;
    return def;
  }
  // A nominal axis shows the category cells' own display text; a number
  // format here runs d3-format over strings ("Open play" -> "$NaN").
  delete def.format;
  delete def.labelExpr;
  if (categories.labels.length <= 12) return def;
  const stride = Math.ceil(categories.labels.length / 12);
  def.values = categories.labels.filter((_label, index) => index % stride === 0);
  return def;
}

function categoryFieldEncoding(
  axis: SpreadsheetChartAxis | undefined,
  categories: CategoryModel
): Record<string, unknown> {
  return {
    field: 'category',
    type: categories.temporal ? 'temporal' : 'nominal',
    // Keep the first/last line points and selected value labels inside the
    // chart frame. Continuous-scale padding is measured in pixels and
    // expands the domain without inventing dates.
    ...(categories.temporal
      ? { scale: { type: 'utc', nice: false, padding: 36 } }
      : { sort: null }),
    axis: categoryAxisDef(axis, false, categories),
  };
}

function scaleDomain(axis: SpreadsheetChartAxis | undefined): Record<string, unknown> | undefined {
  if (axis?.min === undefined && axis?.max === undefined) return undefined;
  const scale: Record<string, unknown> = {};
  if (axis?.min !== undefined) scale.domainMin = axis.min;
  if (axis?.max !== undefined) scale.domainMax = axis.max;
  return scale;
}

/**
 * `showByDefault` is the kind-specific default when the spec is silent:
 * multi-series charts and pie/doughnut (whose legend names the slices) get
 * a bottom legend; a single series — plain or point-colored — hides it,
 * matching the xlsx export mapper's legend defaults. An explicit
 * spec.legend always wins.
 */
function legendDef(
  spec: SpreadsheetChartSpec,
  showByDefault: boolean
): Record<string, unknown> | null {
  if (spec.legend === 'none') return null;
  if (!spec.legend && !showByDefault) return null;
  return {
    orient: spec.legend ?? 'bottom',
    labelColor: TEXT_SECONDARY,
    titleColor: TEXT_SECONDARY,
    title: null,
  };
}

function colorEncoding(models: SeriesModel[], spec: SpreadsheetChartSpec): Record<string, unknown> {
  return {
    field: 'series',
    type: 'nominal',
    scale: { domain: models.map((model) => model.name), range: models.map((model) => model.color) },
    legend: legendDef(spec, models.length > 1),
  };
}

/**
 * Per-point color scale for a single-series chart with point_colors: the
 * domain is the FULL category list, so each point keeps its color by entity
 * order even when null-valued rows drop out of the data. Null/missing
 * entries fall back to the series color (series.color or its palette slot).
 * The legend hides by default (a per-point legend restates the category
 * axis; the export mapper hides it too) — explicit spec.legend wins.
 */
function pointColorEncoding(
  model: SeriesModel,
  categories: string[],
  spec: SpreadsheetChartSpec
): Record<string, unknown> {
  const pointColors = model.series.point_colors ?? [];
  return {
    field: 'category',
    type: 'nominal',
    scale: {
      domain: categories,
      range: categories.map((_category, index) => pointColors[index] ?? model.color),
    },
    legend: legendDef(spec, false),
  };
}

interface CartesianRow {
  /** Nominal label, except scatter where x is the coerced numeric value. */
  category: string | number;
  series: string;
  value: number;
  /** Fully rendered from the series' Excel format code by the shared formatter. */
  labelText?: string;
}

function cartesianRows(
  models: SeriesModel[],
  categories: Array<string | number | null>
): CartesianRow[] {
  const rows: CartesianRow[] = [];
  for (const model of models) {
    model.values.forEach((value, index) => {
      if (value === null || index >= categories.length) return;
      const category = categories[index];
      // Scatter passes numeric categories with non-numeric rows nulled;
      // skip those rows rather than plot NaN.
      if (category === null) return;
      const labels = model.series.data_labels;
      const pointLabeled = Boolean(labels?.show || labels?.points?.includes(index));
      const labelText = pointLabeled
        ? formatSpreadsheetDisplayValue(value, labels?.num_format ?? '#,##0')
        : undefined;
      rows.push({
        category,
        series: model.name,
        value,
        ...(labelText !== undefined ? { labelText } : {}),
      });
    });
  }
  return rows;
}

/** One computed waterfall bar: [start, end] on the value axis. */
export interface WaterfallSegment {
  category: string;
  start: number;
  end: number;
  kind: 'increase' | 'decrease' | 'total';
}

/**
 * Waterfall composition: series pair up on the shared categories by
 * `waterfall_role`, a blank cell meaning "no bar from this series here"
 * (the pairing the Workmate prompt teaches). Walking the categories in
 * order, per role:
 *   base  — absolute bar [0, v]; resets the running total to v.
 *   delta — floating bar [running, running+v]; colored by sign.
 *   total — absolute bar [0, v] (subtotals are sheet values, usually a
 *           formula cell); resets the running total to v.
 */
export function waterfallSegments(
  models: Array<{ name: string; values: Array<number | null>; role?: 'base' | 'delta' | 'total' }>,
  categories: string[]
): WaterfallSegment[] {
  const segments: WaterfallSegment[] = [];
  let running = 0;
  categories.forEach((category, index) => {
    for (const model of models) {
      const value = model.values[index] ?? null;
      if (value === null) continue;
      const role = model.role ?? 'delta';
      if (role === 'delta') {
        segments.push({
          category,
          start: running,
          end: running + value,
          kind: value >= 0 ? 'increase' : 'decrease',
        });
        running += value;
      } else {
        segments.push({ category, start: 0, end: value, kind: 'total' });
        running = value;
      }
    }
  });
  return segments;
}

/**
 * Build the Vega-Lite spec (inline data.values only) for one chart. Sizing
 * is 'container' on both axes — the card supplies the box from the chart
 * state's widthPx/heightPx.
 */
export function vegaLiteSpecFromChart(
  spec: SpreadsheetChartSpec,
  resolved: ResolvedChartData
): Record<string, unknown> {
  // A formula failure is not an absent observation. Keep deliberate #N/A
  // gaps, blanks and text, but never turn other typed errors into a plausible
  // partial chart. This boundary is shared by the card and headless renderer.
  for (const reference of chartRangeRefs(spec)) {
    const cells = resolved[reference] ?? [];
    const index = cells.findIndex((cell) => cell.t === 'e' && cell.v.trim().toUpperCase() !== '#N/A');
    if (index < 0) continue;
    const range = parseSheetRange(reference);
    const width = range ? range.colEnd - range.colStart + 1 : 1;
    const address = range
      ? `${reference.slice(0, reference.lastIndexOf('!') + 1)}${spreadsheetColumnLabel(range.colStart - 1 + index % width)}${range.rowStart + Math.floor(index / width)}`
      : reference;
    throw new Error(`Chart source ${address} has ${cells[index].v}. Fix the source cell to restore the chart.`);
  }
  const models = buildSeriesModels(spec, resolved);
  const length = Math.max(0, ...models.map((model) => model.values.length));
  const categories = chartCategories(spec, resolved, length);
  const gridlines = spec.style?.gridlines ?? true;

  const base: Record<string, unknown> = {
    $schema: 'https://vega.github.io/schema/vega-lite/v6.json',
    width: 'container',
    height: 'container',
    // Container dimensions describe the entire imported chart object, not
    // just its plot area. `fit` makes axes, rotated labels, and the title
    // consume that box instead of extending past it and being clipped by the
    // card at the bottom/right edge.
    autosize: { type: 'fit', contains: 'padding', resize: true },
    // Opaque paper white so exported PNGs match the on-screen card (the
    // chart chrome is dark-on-white now).
    background: '#ffffff',
    ...(spec.title
      ? {
          title: {
            text: spec.title,
            color: spec.style?.title_color ?? TEXT_PRIMARY,
            fontSize: 14,
            fontWeight: 600,
            anchor: spec.style?.title_align ?? 'start',
          },
        }
      : {}),
    // No chart border (view stroke), matching the exported Excel look.
    config: { view: { stroke: null } },
  };

  switch (spec.kind) {
    case 'pie':
    case 'doughnut': {
      // Single-series by definition; extra series are ignored.
      const model = models[0];
      const values = model ? cartesianRows([model], categories.values) : [];
      const palette = spec.style?.palette?.length ? spec.style.palette : CHART_DEFAULT_PALETTE;
      // Pie/doughnut vary colors by point from the palette even without
      // point_colors (Excel's varyColors default); point_colors overrides
      // individual slices, nulls keep the palette slot.
      const pointColors = model?.series.point_colors ?? [];
      return {
        ...base,
        data: { values },
        mark: spec.kind === 'doughnut' ? { type: 'arc', innerRadius: 45 } : { type: 'arc' },
        encoding: {
          theta: { field: 'value', type: 'quantitative' },
          color: {
            field: 'category',
            type: 'nominal',
            scale: {
              domain: categories.labels,
              range: categories.labels.map((_c, i) => pointColors[i] ?? palette[i % palette.length]),
            },
            legend: legendDef(spec, true),
          },
        },
      };
    }
    case 'waterfall': {
      const segments = waterfallSegments(
        models.map((model) => ({
          name: model.name,
          values: model.values,
          role: model.series.waterfall_role,
        })),
        categories.labels
      );
      const labeledSeries = models.find((model) => model.series.data_labels?.show);
      const labelFormat = labeledSeries?.series.data_labels?.num_format ?? '#,##0';
      const bar = {
        mark: 'bar',
        encoding: {
          x: {
            field: 'category',
            type: 'nominal',
            sort: null,
            axis: categoryAxisDef(spec.x_axis, false, categories),
          },
          y: {
            field: 'start',
            type: 'quantitative',
            axis: axisDef(spec.y_axis, gridlines),
            ...(scaleDomain(spec.y_axis) ? { scale: scaleDomain(spec.y_axis) } : {}),
          },
          y2: { field: 'end' },
          color: {
            field: 'kind',
            type: 'nominal',
            scale: {
              domain: ['increase', 'decrease', 'total'],
              range: [WATERFALL_COLORS.increase, WATERFALL_COLORS.decrease, WATERFALL_COLORS.total],
            },
            legend: null,
          },
        },
      };
      if (!labeledSeries) return { ...base, data: { values: segments }, ...bar };
      const labeledSegments = segments.map((segment) => ({
        ...segment,
        labelText: formatSpreadsheetDisplayValue(segment.end, labelFormat),
      }));
      return {
        ...base,
        data: { values: labeledSegments },
        layer: [
          bar,
          {
            mark: { type: 'text', dy: -6, color: TEXT_SECONDARY },
            encoding: {
              x: { field: 'category', type: 'nominal', sort: null },
              y: { field: 'end', type: 'quantitative' },
              text: { field: 'labelText', type: 'nominal' },
            },
          },
        ],
      };
    }
    case 'combo':
      return comboSpec(base, spec, models, categories, gridlines);
    default:
      return cartesianSpec(base, spec, models, categories, gridlines);
  }
}

/**
 * Horizontal bar labels start past the bar end. Widen the value domain by
 * the widest label's pixels on each side that has labels, so a label stays
 * inside the plot instead of clipping at the card edge (Vega's one-pass
 * `fit` under-reserves for marks) or running into the category labels.
 * Not scale `padding`: Vega 6 pads after zero and an explicit axis min/max,
 * which would push an all-positive chart's edge past $0.
 */
function barLabelRoom(rows: CartesianRow[]): Record<string, unknown> {
  const roomPx = (labeled: CartesianRow[]) =>
    labeled.length === 0
      ? 0
      : BAR_LABEL_GAP_PX + LABEL_GLYPH_PX * Math.max(...labeled.map((row) => row.labelText?.length ?? 0));
  const labeled = rows.filter((row) => row.labelText !== undefined);
  const right = roomPx(labeled.filter((row) => row.value >= 0));
  const left = roomPx(labeled.filter((row) => row.value < 0));
  const max = Math.max(0, ...rows.map((row) => row.value));
  const min = Math.min(0, ...rows.map((row) => row.value));
  if (max === min) return {};
  // Domain units per pixel once both rooms are taken out of the plot width.
  const perPx = `${max - min} / max(1, width - ${left + right})`;
  return {
    ...(right > 0 ? { domainMax: { expr: `${max} + ${right} * ${perPx}` } } : {}),
    ...(left > 0 ? { domainMin: { expr: `${min} - ${left} * ${perPx}` } } : {}),
  };
}

/** column/bar (grouped, stacked, percent), line, area, scatter. */
function cartesianSpec(
  base: Record<string, unknown>,
  spec: SpreadsheetChartSpec,
  models: SeriesModel[],
  categories: CategoryModel,
  gridlines: boolean
): Record<string, unknown> {
  const scatter = spec.kind === 'scatter';
  // Scatter x values are numeric: coerce the category display strings
  // ("$1,200" -> 1200) and null out non-numeric rows — a raw display
  // string in the quantitative x encoding is NaN and Vega-Lite silently
  // drops the point.
  const rows = cartesianRows(
    models,
    scatter
      ? categories.labels.map((label) => numericCellValue({ v: label }))
      : categories.values
  );
  const horizontal = spec.kind === 'bar' || spec.kind === 'bar_stacked';
  const grouped = (spec.kind === 'column' || spec.kind === 'bar') && models.length > 1;
  const labeled = rows.some((row) => row.labelText !== undefined);
  const labelRoom = spec.kind === 'bar' && labeled ? barLabelRoom(rows) : undefined;
  const valueScale =
    labelRoom || scaleDomain(spec.y_axis) ? { ...labelRoom, ...scaleDomain(spec.y_axis) } : undefined;

  // Gridlines live on the value axis only (horizontal for column/line,
  // vertical for horizontal bars) — the Excel default; scatter included.
  const categoryEncoding: Record<string, unknown> = scatter
    ? // Scatter: categories are the numeric x values.
      { field: 'category', type: 'quantitative', axis: axisDef(spec.x_axis, false) }
    : categoryFieldEncoding(spec.x_axis, categories);
  const valueEncoding: Record<string, unknown> = {
    field: 'value',
    type: 'quantitative',
    axis: axisDef(spec.y_axis, gridlines),
    ...(valueScale ? { scale: valueScale } : {}),
    ...(spec.kind === 'column_percent_stacked' ? { stack: 'normalize' } : {}),
    // Plain (unstacked) area overlaps; without stack:null Vega-Lite stacks
    // any mark with a color channel.
    ...(spec.kind === 'area' ? { stack: null } : {}),
  };

  const mark =
    spec.kind === 'line'
      ? { type: 'line', point: spec.style?.line_markers ?? true }
      : spec.kind === 'area' || spec.kind === 'area_stacked'
        ? { type: 'area', ...(spec.kind === 'area' ? { opacity: 0.6 } : {}), line: true }
        : spec.kind === 'scatter'
          ? { type: 'point', filled: true }
          : 'bar';

  const encoding: Record<string, unknown> = horizontal
    ? {
        y: categoryEncoding,
        x: valueEncoding,
        ...(grouped ? { yOffset: { field: 'series' } } : {}),
      }
    : {
        x: categoryEncoding,
        y: valueEncoding,
        ...(grouped ? { xOffset: { field: 'series' } } : {}),
      };
  // Single-series bar-like kinds with point_colors color each point (the
  // fix for "make each bar a different color") instead of coloring the
  // series — the same kinds the xlsx export mapper honors per-point, so
  // preview matches export. Line is handled below: its point colors go on
  // the MARKERS only.
  const POINT_COLOR_KINDS: ReadonlyArray<SpreadsheetChartSpec['kind']> = [
    'column',
    'column_stacked',
    'bar',
    'bar_stacked',
  ];
  const pointColors = Boolean(models[0]?.series.point_colors?.length);
  const pointColored = models.length === 1 && pointColors && POINT_COLOR_KINDS.includes(spec.kind);
  const lineMarkerColored = models.length === 1 && pointColors && spec.kind === 'line';
  encoding.color = pointColored
    ? pointColorEncoding(models[0], categories.labels, spec)
    : colorEncoding(models, spec);

  // point_colors on a single line series color the markers, never the line
  // (a category color channel on a line mark would shatter it into
  // one-point fragments): the line keeps the series color as a literal
  // mark color, and a point layer carries the per-point scale.
  let markLayers: Array<Record<string, unknown>> = [{ mark, encoding }];
  if (lineMarkerColored) {
    const channelsWithoutColor = { ...encoding };
    delete channelsWithoutColor.color;
    markLayers = [
      { mark: { type: 'line', color: models[0].color }, encoding: channelsWithoutColor },
      {
        mark: { type: 'point', filled: true },
        encoding: { ...encoding, color: pointColorEncoding(models[0], categories.labels, spec) },
      },
    ];
  }

  const stacked = spec.kind !== 'column' && spec.kind !== 'bar' && spec.kind !== 'line' && spec.kind !== 'scatter' && spec.kind !== 'area';
  // Data labels only on unstacked cartesian kinds: stacked label geometry
  // needs stack midpoints, out of scope for v1.
  if (!labeled || stacked) {
    return markLayers.length === 1
      ? { ...base, data: { values: rows }, ...markLayers[0] }
      : { ...base, data: { values: rows }, layer: markLayers };
  }
  // The label layer's category channel must agree with the mark layer on
  // type: scatter is quantitative, everything else nominal — a mismatch on
  // the same field breaks the shared scale.
  const labelCategory: Record<string, unknown> = scatter
    ? { field: 'category', type: 'quantitative' }
    : categories.temporal
      ? { field: 'category', type: 'temporal', scale: { type: 'utc' } }
      : { field: 'category', type: 'nominal', sort: null };
  return {
    ...base,
    data: { values: rows },
    layer: [
      ...markLayers,
      {
        transform: [{ filter: 'isValid(datum.labelText)' }],
        mark: horizontal
          ? {
              type: 'text',
              // Start past the bar end; Vega centres text by default, which drew
              // the "$" of "$1,260" over the bar. Negative bars grow left.
              align: { expr: "datum.value < 0 ? 'right' : 'left'" },
              dx: { expr: `datum.value < 0 ? -${BAR_LABEL_GAP_PX} : ${BAR_LABEL_GAP_PX}` },
              color: TEXT_SECONDARY,
            }
          : { type: 'text', dy: -6, color: TEXT_SECONDARY },
        encoding: {
          ...(horizontal
            ? { y: labelCategory, x: { field: 'value', type: 'quantitative' } }
            : { x: labelCategory, y: { field: 'value', type: 'quantitative' } }),
          ...(grouped
            ? horizontal
              ? { yOffset: { field: 'series' } }
              : { xOffset: { field: 'series' } }
            : {}),
          text: { field: 'labelText', type: 'nominal' },
        },
      },
    ],
  };
}

/**
 * Combo: bar series + line_on_combo series, layered; secondary_axis series
 * live in a second layer group with an independent right-hand y scale.
 * The nesting matters — the top-level resolve makes the two GROUPS
 * independent while layers inside a group share their y scale.
 */
function comboSpec(
  base: Record<string, unknown>,
  spec: SpreadsheetChartSpec,
  models: SeriesModel[],
  categories: CategoryModel,
  gridlines: boolean
): Record<string, unknown> {
  const color = colorEncoding(models, spec);
  const x = categoryFieldEncoding(spec.x_axis, categories);
  const layerFor = (group: SeriesModel[], axis: SpreadsheetChartAxis | undefined, orient?: 'right') => {
    const layers = (['bar', 'line'] as const)
      .map((markType) => ({
        markType,
        members: group.filter((model) => Boolean(model.series.line_on_combo) === (markType === 'line')),
      }))
      .filter(({ members }) => members.length > 0)
      .map(({ markType, members }) => ({
        data: { values: cartesianRows(members, categories.values) },
        mark:
          markType === 'line'
            ? { type: 'line', point: spec.style?.line_markers ?? true }
            : 'bar',
        encoding: {
          x,
          y: {
            field: 'value',
            type: 'quantitative',
            axis: { ...axisDef(axis, gridlines), ...(orient ? { orient } : {}) },
            ...(scaleDomain(axis) ? { scale: scaleDomain(axis) } : {}),
          },
          color,
        },
      }));
    return layers;
  };
  const primary = models.filter((model) => !model.series.secondary_axis);
  const secondary = models.filter((model) => model.series.secondary_axis);
  const groups: Array<Record<string, unknown>> = [];
  if (primary.length > 0) groups.push({ layer: layerFor(primary, spec.y_axis) });
  if (secondary.length > 0) groups.push({ layer: layerFor(secondary, spec.y2_axis, 'right') });
  return {
    ...base,
    layer: groups,
    ...(secondary.length > 0 && primary.length > 0
      ? { resolve: { scale: { y: 'independent' } } }
      : {}),
  };
}

/** Inline data block (`{ values: [...] }`) — the only data form the spec builder emits. */
function isInlineDataBlock(value: unknown): value is { values: unknown[]; name?: string } {
  return Boolean(
    value && typeof value === 'object' && Array.isArray((value as { values?: unknown }).values)
  );
}

export interface ChartSpecSplit {
  /** Deep copy of the built spec with every inline dataset named; embed this one. */
  spec: Record<string, unknown>;
  /** Dataset name -> rows, for `view.data(name, rows)` refreshes. */
  datasets: Record<string, unknown[]>;
  /**
   * The spec JSON with dataset values elided (names kept). Two builds with
   * equal keys compile to the same view structure — scales, explicit
   * domains, resolved legend names, layer shape — so the live view can take
   * the new rows in place; any difference needs a full re-embed.
   */
  structureKey: string;
}

/**
 * Name every inline dataset in a built Vega-Lite spec (deterministic
 * traversal order: `chart_data_0`, `chart_data_1`, ...) and split it into
 * embeddable spec + datasets + structure key. Vega-Lite keeps a named
 * inline source addressable on the compiled view (`view.data(name, rows)`),
 * which is what lets the chart card refresh data on the LIVE view instead
 * of re-embedding — a re-embed blanks the canvas, the "chart flashes on
 * every edit" bug.
 */
export function splitChartSpecData(spec: Record<string, unknown>): ChartSpecSplit {
  const datasets: Record<string, unknown[]> = {};
  const visit = (node: unknown): unknown => {
    if (Array.isArray(node)) return node.map(visit);
    if (!node || typeof node !== 'object') return node;
    const out: Record<string, unknown> = {};
    for (const [key, value] of Object.entries(node as Record<string, unknown>)) {
      if (key === 'data' && isInlineDataBlock(value)) {
        const name = `chart_data_${Object.keys(datasets).length}`;
        datasets[name] = value.values;
        out[key] = { name, values: value.values };
      } else {
        out[key] = visit(value);
      }
    }
    return out;
  };
  const named = visit(spec) as Record<string, unknown>;
  const structureKey = JSON.stringify(named, (key, value: unknown) =>
    key === 'data' && isInlineDataBlock(value) ? { name: value.name } : value
  );
  return { spec: named, datasets, structureKey };
}

/**
 * Serializes overlapping vega-embed renders for one chart card. A card
 * re-render can start a new embed while a cancelled older one is still in
 * flight, and if the older embed resolves LAST it repaints the shared
 * container over the newer chart — a stale frame presented as 'ready'.
 * Each queued task runs only after every previously queued task settled,
 * so the caller can re-check cancellation and mutate the shared view/DOM
 * knowing no older embed will touch it afterwards. A rejected task never
 * poisons the queue; its rejection reaches only its own caller.
 */
export function enqueueEmbedTask<T>(
  queue: { current: Promise<unknown> },
  task: () => Promise<T>
): Promise<T> {
  const run = queue.current.then(task, task);
  queue.current = run.catch(() => undefined);
  return run;
}

/**
 * Resolve every range a chart references through the windowed grid fetch —
 * one direct fetch per range (banker chart ranges are tiny; the block cache
 * in useSpreadsheetModelGrid is per-visible-window and not worth threading
 * in here). `sheetNames` is the live canonical sheet order: fetch_range
 * addresses sheets by ordinal while chart refs carry names. Ranges are
 * flattened row-major with blanks kept, so series align with categories.
 */
export async function resolveChartData(
  modelId: string,
  sheetNames: string[],
  refs: string[],
  fetchRange: (request: SpreadsheetGridFetchRangeRequest) => Promise<SpreadsheetGridRange>
): Promise<ResolvedChartData> {
  const resolved: ResolvedChartData = {};
  await Promise.all(
    refs.map(async (ref) => {
      const range = parseSheetRange(ref);
      if (!range) return;
      const sheetIndex = sheetNames.findIndex(
        (name) => name.toLowerCase() === range.sheetName.toLowerCase()
      );
      if (sheetIndex < 0) return;
      const rowCount = range.rowEnd - range.rowStart + 1;
      const colCount = range.colEnd - range.colStart + 1;
      const cellCount = rowCount * colCount;
      // A chart cannot usefully render an unbounded source range. Reject a
      // genuinely oversized spec explicitly; never turn it into a plausible
      // but incomplete chart by silently taking the first backend window.
      if (cellCount > 250_000) {
        throw new Error(`Chart range ${ref} contains ${cellCount} cells; the limit is 250000.`);
      }
      const requests: SpreadsheetGridFetchRangeRequest[] = [];
      for (let rowStart = range.rowStart; rowStart <= range.rowEnd; rowStart += 512) {
        for (let colStart = range.colStart; colStart <= range.colEnd; colStart += 128) {
          requests.push({
            modelId,
            sheetIndex,
            rowStart,
            rowEnd: Math.min(range.rowEnd, rowStart + 511),
            colStart,
            colEnd: Math.min(range.colEnd, colStart + 127),
          });
        }
      }
      const byKey = new Map<string, ResolvedRangeCell>();
      // Four concurrent windows keep long daily-series charts quick without
      // flooding the IPC bridge for skinny, many-thousand-row ranges.
      for (let index = 0; index < requests.length; index += 4) {
        const responses = await Promise.all(
          requests.slice(index, index + 4).map((request) => fetchRange(request))
        );
        for (const response of responses) {
          for (const cell of response.cells) {
            byKey.set(`${cell.r}:${cell.c}`, {
              v: cell.v,
              ...(cell.t ? { t: cell.t } : {}),
              ...(cell.raw !== undefined ? { raw: cell.raw } : {}),
              ...(cell.nf ? { nf: cell.nf } : {}),
            });
          }
        }
      }
      const cells: ResolvedRangeCell[] = [];
      for (let row = range.rowStart; row <= range.rowEnd; row += 1) {
        for (let col = range.colStart; col <= range.colEnd; col += 1) {
          cells.push(byKey.get(`${row}:${col}`) ?? { v: '' });
        }
      }
      resolved[ref] = cells;
    })
  );
  return resolved;
}
