import type {
  SpreadsheetChartSpec,
  SpreadsheetGridFetchRangeRequest,
  SpreadsheetGridRange,
} from '@/lib/ipc/spreadsheet';
/** Contract tests for Workbench's spreadsheet chart renderer. */
import { describe, expect, it, vi } from 'vitest';
import {
  CHART_CARD_INSETS_PX,
  CHART_DEFAULT_PALETTE,
  chartDateValue,
  chartRangeRefs,
  chartRangeHighlights,
  dateAxisTickValues,
  d3FormatFromNumFormat,
  d3TimeFormatFromNumFormat,
  enqueueEmbedTask,
  numericCellValue,
  parseSheetRange,
  resolveChartData,
  splitChartSpecData,
  vegaEmbedOptions,
  vegaLiteSpecFromChart,
  waterfallSegments,
  type ResolvedChartData,
} from './spreadsheetChartVega';

describe('parseSheetRange', () => {
  it('parses absolute sheet-qualified ranges', () => {
    expect(parseSheetRange('Model!$B$3:$M$3')).toEqual({
      sheetName: 'Model',
      rowStart: 3,
      rowEnd: 3,
      colStart: 2,
      colEnd: 13,
    });
  });

  it('parses relative refs, single cells, and quoted sheet names', () => {
    expect(parseSheetRange('Data!B3')).toEqual({
      sheetName: 'Data',
      rowStart: 3,
      rowEnd: 3,
      colStart: 2,
      colEnd: 2,
    });
    expect(parseSheetRange("'Q1 ''26'!A1:A5")).toEqual({
      sheetName: "Q1 '26",
      rowStart: 1,
      rowEnd: 5,
      colStart: 1,
      colEnd: 1,
    });
  });

  it('normalizes reversed ranges so start <= end', () => {
    expect(parseSheetRange('M!C5:A2')).toEqual({
      sheetName: 'M',
      rowStart: 2,
      rowEnd: 5,
      colStart: 1,
      colEnd: 3,
    });
  });

  it('rejects unqualified and malformed refs', () => {
    expect(parseSheetRange('B3:M3')).toBeNull();
    expect(parseSheetRange('Model!')).toBeNull();
    expect(parseSheetRange('Model!B3:M')).toBeNull();
  });
});

describe('chartRangeRefs', () => {
  it('collects categories, series values, and ref names, deduped', () => {
    const spec: SpreadsheetChartSpec = {
      kind: 'line',
      categories: 'M!$B$1:$E$1',
      series: [
        { name: 'M!$A$2', values: 'M!$B$2:$E$2' },
        { name: 'Literal name', values: 'M!$B$2:$E$2' },
      ],
    };
    expect(chartRangeRefs(spec)).toEqual(['M!$B$1:$E$1', 'M!$B$2:$E$2', 'M!$A$2']);
  });
});

describe('chartRangeHighlights', () => {
  it('maps selected-chart references on the active sheet to grid rectangles', () => {
    const spec = {
      kind: 'column' as const,
      categories: 'Model!$B$3:$E$3',
      series: [
        { name: 'Model!$A$4', values: 'Model!$B$4:$E$4' },
        { name: 'Other!A1', values: 'Other!B1:E1' },
      ],
    };

    expect(chartRangeHighlights(spec, 'Model')).toEqual([
      expect.objectContaining({
        reference: 'Model!$B$3:$E$3',
        rect: { minRow: 3, maxRow: 3, minCol: 1, maxCol: 4 },
      }),
      expect.objectContaining({
        reference: 'Model!$B$4:$E$4',
        rect: { minRow: 4, maxRow: 4, minCol: 1, maxCol: 4 },
      }),
      expect.objectContaining({
        reference: 'Model!$A$4',
        rect: { minRow: 4, maxRow: 4, minCol: 0, maxCol: 0 },
      }),
    ]);
  });
});

describe('numericCellValue', () => {
  it('coerces plain, formatted, percent, and parenthesized-negative displays', () => {
    expect(numericCellValue({ v: '42', t: 'n' })).toBe(42);
    expect(numericCellValue({ v: '$1,234.5', t: 'n' })).toBe(1234.5);
    expect(numericCellValue({ v: '12%', t: 'n' })).toBeCloseTo(0.12);
    expect(numericCellValue({ v: '(500)', t: 'n' })).toBe(-500);
    expect(numericCellValue({ v: '-3.5' })).toBe(-3.5);
    expect(numericCellValue({ v: 'CHF 1’234.50', t: 'n', raw: '1234.5' })).toBe(1234.5);
  });

  it('returns null for text, error, and empty cells', () => {
    expect(numericCellValue({ v: '10%', t: 's' })).toBeNull();
    expect(numericCellValue({ v: '#DIV/0!', t: 'e' })).toBeNull();
    expect(numericCellValue({ v: '' })).toBeNull();
    expect(numericCellValue({ v: 'n/a' })).toBeNull();
  });
});

describe('d3FormatFromNumFormat', () => {
  it('maps the documented finance formats', () => {
    expect(d3FormatFromNumFormat('$#,##0')).toBe('$,.0f');
    expect(d3FormatFromNumFormat('$#,##0.00')).toBe('$,.2f');
    expect(d3FormatFromNumFormat('#,##0')).toBe(',.0f');
    expect(d3FormatFromNumFormat('0%')).toBe('.0%');
    expect(d3FormatFromNumFormat('0.0%')).toBe('.1%');
    // "x" multiple suffix is dropped (d3-format has no custom suffix).
    expect(d3FormatFromNumFormat('0.0x')).toBe('.1f');
    expect(d3FormatFromNumFormat('0.00')).toBe('.2f');
    expect(d3FormatFromNumFormat('"$"#,##0')).toBe('$,.0f');
    expect(d3FormatFromNumFormat('[$$-409]#,##0.00')).toBe('$,.2f');
    expect(d3FormatFromNumFormat('$#,##0_);($#,##0)')).toBe('$,.0f');
  });

  it('returns undefined for unknown codes (Vega-Lite default formatting)', () => {
    expect(d3FormatFromNumFormat(undefined)).toBeUndefined();
    expect(d3FormatFromNumFormat('yyyy-mm-dd')).toBeUndefined();
  });
});

describe('date-axis formatting', () => {
  it('maps Excel date formats without changing their authored cadence', () => {
    expect(d3TimeFormatFromNumFormat('[$-en-US]m/d/yyyy')).toBe('%-m/%-d/%Y');
    expect(d3TimeFormatFromNumFormat('mm-dd-yy')).toBe('%m-%d-%y');
  });

  it('parses common displayed dates and Excel serials as UTC values', () => {
    expect(chartDateValue('5/18/2012')).toBe(Date.UTC(2012, 4, 18));
    expect(chartDateValue('05-18-12')).toBe(Date.UTC(2012, 4, 18));
    expect(chartDateValue('41047')).toBe(Date.UTC(2012, 4, 18));
    expect(chartDateValue('not a date')).toBeNull();
  });

  it('anchors yearly ticks to the first source date instead of January', () => {
    const dates = [2012, 2013, 2014, 2015].map((year) => Date.UTC(year, 4, 18));
    expect(dateAxisTickValues({ date_axis: true, major_unit: 1, major_time_unit: 'years' }, dates))
      .toEqual(dates.map((year) => ({
        year: new Date(year).getUTCFullYear(),
        month: 5,
        date: 18,
        utc: true,
      })));
  });
});

describe('vegaEmbedOptions', () => {
  it('pins the CSP-compliant interpreter mode (app CSP has no unsafe-eval)', () => {
    const interpreter = { marker: true };
    expect(vegaEmbedOptions(interpreter)).toEqual({
      ast: true,
      expr: interpreter,
      actions: false,
      renderer: 'canvas',
    });
  });
});

// --- vegaLiteSpecFromChart fixtures -----------------------------------------

const CATS = 'M!$B$1:$E$1';
const S1 = 'M!$B$2:$E$2';
const S2 = 'M!$B$3:$E$3';
const NAME_REF = 'M!$A$2';

function resolved(): ResolvedChartData {
  return {
    [CATS]: [{ v: 'Q1' }, { v: 'Q2' }, { v: 'Q3' }, { v: 'Q4' }],
    [S1]: [
      { v: '10', t: 'n' },
      { v: '20', t: 'n' },
      { v: '-5', t: 'n' },
      { v: '15', t: 'n' },
    ],
    [S2]: [
      { v: '5', t: 'n' },
      { v: '5', t: 'n' },
      { v: '5', t: 'n' },
      { v: '5', t: 'n' },
    ],
    [NAME_REF]: [{ v: 'Revenue' }],
  };
}

function twoSeriesSpec(kind: SpreadsheetChartSpec['kind']): SpreadsheetChartSpec {
  return {
    kind,
    title: `${kind} fixture`,
    categories: CATS,
    series: [
      { name: NAME_REF, values: S1 },
      { name: 'Costs', values: S2 },
    ],
  };
}

/** Scatter x values are numeric cells that may carry display formatting;
 *  'n/a' is a non-numeric row that must be skipped, not plotted as NaN. */
function scatterResolved(): ResolvedChartData {
  return {
    ...resolved(),
    [CATS]: [{ v: '$1,200', t: 'n' }, { v: '2,400', t: 'n' }, { v: 'n/a' }, { v: '4,800', t: 'n' }],
  };
}

describe('vegaLiteSpecFromChart', () => {
  it.each(['bar', 'line', 'pie', 'scatter'] as const)('refuses silent error-row omission in %s charts', (kind) => {
    const data = resolved();
    data[S1][1] = { v: '#DIV/0!', t: 'e', raw: '=1/0' };
    expect(() => vegaLiteSpecFromChart(twoSeriesSpec(kind), data)).toThrow(/M!C2.*#DIV\/0!/);
  });

  it('retains deliberate NA gaps, blanks, and text without treating their spelling as an error', () => {
    for (const cell of [{ v: '#N/A', t: 'e' as const }, { v: '' }, { v: '#DIV/0!', t: 's' as const }]) {
      const data = resolved();
      data[S1][1] = cell;
      expect(() => vegaLiteSpecFromChart(twoSeriesSpec('line'), data)).not.toThrow();
    }
  });

  const CARTESIAN_KINDS: Array<SpreadsheetChartSpec['kind']> = [
    'column',
    'column_stacked',
    'column_percent_stacked',
    'bar',
    'bar_stacked',
    'line',
    'area',
    'area_stacked',
  ];

  for (const kind of CARTESIAN_KINDS) {
    it(`builds the ${kind} spec (snapshot)`, () => {
      expect(vegaLiteSpecFromChart(twoSeriesSpec(kind), resolved())).toMatchSnapshot();
    });
  }

  // Scatter uses its own fixture: x categories must be numeric for the
  // quantitative encoding, so the snapshot actually contains points.
  it('builds the scatter spec (snapshot)', () => {
    expect(vegaLiteSpecFromChart(twoSeriesSpec('scatter'), scatterResolved())).toMatchSnapshot();
  });

  it('coerces formatted scatter categories to numbers and skips non-numeric rows', () => {
    const built = vegaLiteSpecFromChart(twoSeriesSpec('scatter'), scatterResolved()) as {
      data: { values: Array<{ category: string | number; series: string; value: number }> };
      encoding: { x: { field: string; type: string } };
    };
    expect(built.encoding.x.type).toBe('quantitative');
    // "$1,200" -> 1200, "n/a" row dropped (its value -5 never plots as NaN).
    expect(
      built.data.values
        .filter((row) => row.series === 'Revenue')
        .map((row) => [row.category, row.value])
    ).toEqual([
      [1200, 10],
      [2400, 20],
      [4800, 15],
    ]);
    expect(built.data.values.every((row) => typeof row.category === 'number')).toBe(true);
  });

  it('keeps the scatter data-label layer x quantitative like the point layer', () => {
    const spec: SpreadsheetChartSpec = {
      ...twoSeriesSpec('scatter'),
      series: [
        { name: NAME_REF, values: S1, data_labels: { show: true } },
        { name: 'Costs', values: S2 },
      ],
    };
    const built = vegaLiteSpecFromChart(spec, scatterResolved()) as {
      layer: Array<{ encoding: { x: { field: string; type: string } } }>;
    };
    expect(built.layer).toHaveLength(2);
    expect(built.layer[0].encoding.x.type).toBe('quantitative');
    expect(built.layer[1].encoding.x).toEqual({ field: 'category', type: 'quantitative' });
  });

  it('builds the pie and doughnut specs (snapshot)', () => {
    const pie: SpreadsheetChartSpec = {
      kind: 'pie',
      categories: CATS,
      series: [{ values: S2 }],
    };
    expect(vegaLiteSpecFromChart(pie, resolved())).toMatchSnapshot();
    expect(vegaLiteSpecFromChart({ ...pie, kind: 'doughnut' }, resolved())).toMatchSnapshot();
  });

  it('builds the combo spec (snapshot)', () => {
    const combo: SpreadsheetChartSpec = {
      kind: 'combo',
      categories: CATS,
      series: [
        { name: NAME_REF, values: S1 },
        { name: 'Margin', values: S2, line_on_combo: true, secondary_axis: true },
      ],
      y2_axis: { label: 'Margin', num_format: '0%' },
    };
    expect(vegaLiteSpecFromChart(combo, resolved())).toMatchSnapshot();
  });

  it('builds the waterfall spec (snapshot)', () => {
    const waterfall: SpreadsheetChartSpec = {
      kind: 'waterfall',
      categories: CATS,
      series: [
        { name: 'Base', values: S1, waterfall_role: 'base' },
        { name: 'Delta', values: S2, waterfall_role: 'delta' },
      ],
    };
    expect(vegaLiteSpecFromChart(waterfall, resolved())).toMatchSnapshot();
  });

  it('uses inline data.values with resolved category labels and numbers', () => {
    const spec = vegaLiteSpecFromChart(twoSeriesSpec('column'), resolved()) as {
      data: { values: Array<{ category: string; series: string; value: number }> };
    };
    expect(spec.data.values).toContainEqual({ category: 'Q1', series: 'Revenue', value: 10 });
    expect(spec.data.values).toContainEqual({ category: 'Q3', series: 'Costs', value: 5 });
    // Series names resolve through single-cell refs.
    expect(spec.data.values.some((row) => row.series === 'Revenue')).toBe(true);
  });

  it('falls back to "Series N" when a name ref resolves to a blank cell', () => {
    // A name ref over a blank cell (inserted-chart labels can vanish under
    // later edits) must not put the raw range in the legend.
    const data = { ...resolved(), [NAME_REF]: [{ v: '' }] };
    const spec = vegaLiteSpecFromChart(twoSeriesSpec('column'), data) as {
      data: { values: Array<{ series: string }> };
    };
    const names = new Set(spec.data.values.map((row) => row.series));
    expect(names).toEqual(new Set(['Series 1', 'Costs']));

    // An unresolved name ref (fetch miss) gets the same fallback.
    const missing: typeof data = { ...data };
    delete (missing as Record<string, unknown>)[NAME_REF];
    const specMissing = vegaLiteSpecFromChart(twoSeriesSpec('column'), missing) as {
      data: { values: Array<{ series: string }> };
    };
    expect(new Set(specMissing.data.values.map((row) => row.series))).toEqual(
      new Set(['Series 1', 'Costs'])
    );
  });

  it('respects per-series color over the palette and palette otherwise', () => {
    const spec: SpreadsheetChartSpec = {
      ...twoSeriesSpec('column'),
      series: [
        { name: NAME_REF, values: S1, color: '#123456' },
        { name: 'Costs', values: S2 },
      ],
      style: { palette: ['#aaaaaa', '#bbbbbb'] },
    };
    const built = vegaLiteSpecFromChart(spec, resolved()) as {
      encoding: { color: { scale: { range: string[] } } };
    };
    expect(built.encoding.color.scale.range).toEqual(['#123456', '#bbbbbb']);
  });

  it('preserves imported title, axis, date-tick, and selected-label metadata', () => {
    const categories = Array.from({ length: 12 }, (_unused, index) => `5/18/${2012 + index}`);
    const categoryRef = 'M!$A$1:$A$12';
    const valuesRef = 'M!$B$1:$B$12';
    const spec: SpreadsheetChartSpec = {
      kind: 'line',
      title: 'Imported stock history',
      categories: categoryRef,
      series: [{
        values: valuesRef,
        data_labels: { show: false, points: [0, 11], num_format: '[$$-409]0.00' },
      }],
      x_axis: {
        date_axis: true,
        num_format: '[$-en-US]m/d/yyyy',
        major_unit: 1,
        major_time_unit: 'years',
        font_color: '#0066B3',
        font_bold: true,
      },
      y_axis: {
        min: 0,
        max: 450,
        num_format: '[$$-409]#,##0',
        font_color: '#0066B3',
        font_bold: true,
      },
      style: {
        gridlines: false,
        title_color: '#0066B3',
        title_align: 'center',
        line_markers: false,
      },
    };
    const built = vegaLiteSpecFromChart(spec, {
      [categoryRef]: categories.map((v) => ({ v, t: 's' })),
      [valuesRef]: categories.map((_v, index) => ({ v: String(index + 1), t: 'n' })),
    }) as {
      autosize: { type: string; contains: string; resize: boolean };
      padding: { top: number; right: number; bottom: number; left: number };
      title: { color: string; anchor: string };
      data: { values: Array<{ labelText?: string }> };
      layer: Array<{
        mark: { type: string; point: boolean };
        encoding: {
          x: {
            type: string;
            scale: { nice: boolean; padding: number };
            axis: {
              format: string;
              labelColor: string;
              labelFontWeight: string;
              values: Array<{ year: number; month: number; date: number; utc: true }>;
            };
          };
          y: {
            axis: { grid: boolean; format: string; labelFontWeight: string };
            scale: { domainMin: number; domainMax: number };
          };
        };
      }>;
    };

    expect(built.autosize).toEqual({ type: 'fit', contains: 'padding', resize: true });
    expect(CHART_CARD_INSETS_PX).toEqual({ top: 8, right: 24, bottom: 32, left: 8 });
    expect(built.title).toMatchObject({ color: '#0066B3', anchor: 'center' });
    expect(built.layer[0].encoding.x).toMatchObject({
      type: 'temporal',
      scale: { type: 'utc', nice: false, padding: 36 },
      axis: {
        format: '%-m/%-d/%Y',
        labelColor: '#0066B3',
        labelFontWeight: 'bold',
        values: categories.map((category) => {
          const date = new Date(chartDateValue(category)!);
          return {
            year: date.getUTCFullYear(),
            month: date.getUTCMonth() + 1,
            date: date.getUTCDate(),
            utc: true,
          };
        }),
      },
    });
    expect(built.layer[0].encoding.y.axis).toMatchObject({
      grid: false,
      format: '$,.0f',
      labelFontWeight: 'bold',
    });
    expect(built.layer[0].encoding.y.scale).toEqual({ domainMin: 0, domainMax: 450 });
    expect(built.layer[0].mark).toEqual({ type: 'line', point: false });
    expect(built.data.values.filter((row) => row.labelText)).toHaveLength(2);
    expect(built.data.values.filter((row) => row.labelText).map((row) => row.labelText))
      .toEqual(['$1.00', '$12.00']);
  });

  it('uses raw date serials when the displayed date text is locale-specific', () => {
    const spec: SpreadsheetChartSpec = {
      kind: 'line',
      categories: CATS,
      series: [{ values: S1 }],
      x_axis: { date_axis: true, num_format: 'dddd, mmmm d, yyyy' },
    };
    const built = vegaLiteSpecFromChart(spec, {
      [CATS]: [
        { v: 'Wednesday, March 14, 2012', t: 'n', raw: '40982', nf: 'dddd, mmmm d, yyyy' },
        { v: 'Thursday, March 14, 2013', t: 'n', raw: '41347', nf: 'dddd, mmmm d, yyyy' },
        { v: 'Friday, March 14, 2014', t: 'n', raw: '41712', nf: 'dddd, mmmm d, yyyy' },
        { v: 'Saturday, March 14, 2015', t: 'n', raw: '42077', nf: 'dddd, mmmm d, yyyy' },
      ],
      [S1]: [{ v: '1', t: 'n' }, { v: '2', t: 'n' }, { v: '3', t: 'n' }, { v: '4', t: 'n' }],
    }) as { encoding: { x: { type: string; axis: { format: string } } } };
    expect(built.encoding.x.type).toBe('temporal');
    expect(built.encoding.x.axis.format).toBe('%A, %B %-d, %Y');
  });

  it('falls back to the default palette', () => {
    const built = vegaLiteSpecFromChart(twoSeriesSpec('column'), resolved()) as {
      encoding: { color: { scale: { range: string[] } } };
    };
    expect(built.encoding.color.scale.range).toEqual(CHART_DEFAULT_PALETTE.slice(0, 2));
  });

  it('colors individual points on a single-series bar via point_colors', () => {
    const spec: SpreadsheetChartSpec = {
      kind: 'bar',
      categories: CATS,
      series: [{ values: S1, point_colors: ['#111111', '#222222', '#333333'] }],
    };
    const built = vegaLiteSpecFromChart(spec, resolved()) as {
      encoding: {
        color: {
          field: string;
          scale: { domain: string[]; range: string[] };
          legend: { orient: string } | null;
        };
      };
    };
    expect(built.encoding.color.field).toBe('category');
    expect(built.encoding.color.scale.domain).toEqual(['Q1', 'Q2', 'Q3', 'Q4']);
    // 4th point has no entry: falls back to the series' palette slot.
    expect(built.encoding.color.scale.range).toEqual([
      '#111111',
      '#222222',
      '#333333',
      CHART_DEFAULT_PALETTE[0],
    ]);
    // Point-colored single series hide the legend by default (it would
    // restate the category axis; the xlsx export mapper hides it too)...
    expect(built.encoding.color.legend).toBeNull();
    // ...but an explicit spec.legend always wins.
    const explicit = vegaLiteSpecFromChart({ ...spec, legend: 'bottom' }, resolved()) as {
      encoding: { color: { legend: { orient: string } | null } };
    };
    expect(explicit.encoding.color.legend?.orient).toBe('bottom');
  });

  it('honors point_colors on single-series stacked column/bar (export-mapper parity)', () => {
    for (const kind of ['column_stacked', 'bar_stacked'] as const) {
      const spec: SpreadsheetChartSpec = {
        kind,
        categories: CATS,
        series: [{ values: S1, point_colors: ['#111111', '#222222'] }],
      };
      const built = vegaLiteSpecFromChart(spec, resolved()) as {
        encoding: { color: { field: string; scale: { range: string[] } } };
      };
      expect(built.encoding.color.field).toBe('category');
      expect(built.encoding.color.scale.range).toEqual([
        '#111111',
        '#222222',
        CHART_DEFAULT_PALETTE[0],
        CHART_DEFAULT_PALETTE[0],
      ]);
    }
  });

  it('colors line MARKERS via point_colors and keeps one line in the series color', () => {
    const spec: SpreadsheetChartSpec = {
      kind: 'line',
      categories: CATS,
      series: [{ values: S1, color: '#123456', point_colors: ['#111111', null, '#333333'] }],
    };
    const built = vegaLiteSpecFromChart(spec, resolved()) as {
      layer: Array<{
        mark: { type: string; color?: string };
        encoding: { color?: { field: string; scale: { range: string[] } } };
      }>;
    };
    // A category color channel on the line mark would shatter it into
    // one-point fragments — the line stays whole in the series color and
    // a point layer carries the per-point scale.
    expect(built.layer).toHaveLength(2);
    expect(built.layer[0].mark).toEqual({ type: 'line', color: '#123456' });
    expect(built.layer[0].encoding.color).toBeUndefined();
    expect(built.layer[1].mark).toEqual({ type: 'point', filled: true });
    expect(built.layer[1].encoding.color?.field).toBe('category');
    expect(built.layer[1].encoding.color?.scale.range).toEqual([
      '#111111',
      '#123456',
      '#333333',
      '#123456',
    ]);
  });

  it('null point_colors entries fall back to the series color', () => {
    const spec: SpreadsheetChartSpec = {
      kind: 'column',
      categories: CATS,
      series: [{ values: S1, color: '#123456', point_colors: ['#111111', null, '#333333', null] }],
    };
    const built = vegaLiteSpecFromChart(spec, resolved()) as {
      encoding: { color: { scale: { range: string[] } } };
    };
    expect(built.encoding.color.scale.range).toEqual(['#111111', '#123456', '#333333', '#123456']);
  });

  it('keeps point colors aligned by entity order when null rows drop out', () => {
    // Q2 is text -> its row drops from the data, but Q3/Q4 keep their colors.
    const data: ResolvedChartData = {
      ...resolved(),
      [S1]: [{ v: '10', t: 'n' }, { v: 'n/a', t: 's' }, { v: '-5', t: 'n' }, { v: '15', t: 'n' }],
    };
    const spec: SpreadsheetChartSpec = {
      kind: 'column',
      categories: CATS,
      series: [{ values: S1, point_colors: ['#111111', '#222222', '#333333', '#444444'] }],
    };
    const built = vegaLiteSpecFromChart(spec, data) as {
      data: { values: Array<{ category: string }> };
      encoding: { color: { scale: { domain: string[]; range: string[] } } };
    };
    expect(built.data.values.map((row) => row.category)).toEqual(['Q1', 'Q3', 'Q4']);
    expect(built.encoding.color.scale.domain).toEqual(['Q1', 'Q2', 'Q3', 'Q4']);
    expect(built.encoding.color.scale.range).toEqual(['#111111', '#222222', '#333333', '#444444']);
  });

  it('multi-series charts ignore point_colors and color by series', () => {
    const spec: SpreadsheetChartSpec = {
      ...twoSeriesSpec('column'),
      series: [
        { name: NAME_REF, values: S1, point_colors: ['#111111'] },
        { name: 'Costs', values: S2 },
      ],
    };
    const built = vegaLiteSpecFromChart(spec, resolved()) as {
      encoding: { color: { field: string } };
    };
    expect(built.encoding.color.field).toBe('series');
  });

  it('pies vary point colors from the palette by default, point_colors overriding', () => {
    const pie: SpreadsheetChartSpec = { kind: 'pie', categories: CATS, series: [{ values: S2 }] };
    const plain = vegaLiteSpecFromChart(pie, resolved()) as {
      encoding: { color: { scale: { range: string[] } } };
    };
    expect(plain.encoding.color.scale.range).toEqual(CHART_DEFAULT_PALETTE.slice(0, 4));
    const overridden = vegaLiteSpecFromChart(
      { ...pie, series: [{ values: S2, point_colors: [null, '#ff00ff'] }] },
      resolved()
    ) as { encoding: { color: { scale: { range: string[] } } } };
    // Overrides land per point; nulls and missing entries keep the palette slot.
    expect(overridden.encoding.color.scale.range).toEqual([
      CHART_DEFAULT_PALETTE[0],
      '#ff00ff',
      CHART_DEFAULT_PALETTE[2],
      CHART_DEFAULT_PALETTE[3],
    ]);
  });

  it('hides the legend for a single plain series but honors an explicit legend', () => {
    const single: SpreadsheetChartSpec = {
      kind: 'column',
      categories: CATS,
      series: [{ values: S1 }],
    };
    const hidden = vegaLiteSpecFromChart(single, resolved()) as {
      encoding: { color: { legend: unknown } };
    };
    expect(hidden.encoding.color.legend).toBeNull();
    const explicit = vegaLiteSpecFromChart({ ...single, legend: 'right' }, resolved()) as {
      encoding: { color: { legend: { orient: string } | null } };
    };
    expect(explicit.encoding.color.legend?.orient).toBe('right');
  });

  it('honors legend position and legend: none', () => {
    const right = vegaLiteSpecFromChart(
      { ...twoSeriesSpec('column'), legend: 'right' },
      resolved()
    ) as { encoding: { color: { legend: { orient: string } | null } } };
    expect(right.encoding.color.legend?.orient).toBe('right');
    const none = vegaLiteSpecFromChart(
      { ...twoSeriesSpec('column'), legend: 'none' },
      resolved()
    ) as { encoding: { color: { legend: unknown } } };
    expect(none.encoding.color.legend).toBeNull();
  });

  it('maps axis num_format, labels, and min/max onto the value axis', () => {
    const built = vegaLiteSpecFromChart(
      {
        ...twoSeriesSpec('column'),
        y_axis: { label: 'Revenue ($mm)', num_format: '$#,##0', min: 0, max: 50 },
      },
      resolved()
    ) as {
      encoding: {
        y: { axis: { format?: string; title?: unknown }; scale?: { domainMin?: number; domainMax?: number } };
      };
    };
    expect(built.encoding.y.axis.format).toBe('$,.0f');
    expect(built.encoding.y.axis.title).toBe('Revenue ($mm)');
    expect(built.encoding.y.scale).toEqual({ domainMin: 0, domainMax: 50 });
  });

  it('never number-formats a text category axis', () => {
    // x_axis is the category axis for every kind; bar draws it vertically.
    const bar = vegaLiteSpecFromChart(
      {
        ...twoSeriesSpec('bar'),
        x_axis: { label: 'Program', num_format: '$#,##0' },
        y_axis: { label: 'Revenue', num_format: '$#,##0' },
      },
      resolved()
    ) as { encoding: { x: { axis: Record<string, unknown> }; y: { axis: Record<string, unknown> } } };
    expect(bar.encoding.y.axis).not.toHaveProperty('format');
    expect(bar.encoding.y.axis).not.toHaveProperty('labelExpr');
    expect(bar.encoding.y.axis.title).toBe('Program');
    expect(bar.encoding.x.axis.format).toBe('$,.0f');

    const waterfall = vegaLiteSpecFromChart(
      {
        kind: 'waterfall',
        categories: CATS,
        series: [
          { name: 'Base', values: S1, waterfall_role: 'base' },
          { name: 'Delta', values: S2, waterfall_role: 'delta' },
        ],
        x_axis: { num_format: '[$£-809]#,##0.00' },
      },
      resolved()
    ) as { encoding: { x: { axis: Record<string, unknown> } } };
    expect(waterfall.encoding.x.axis).not.toHaveProperty('format');
    expect(waterfall.encoding.x.axis).not.toHaveProperty('labelExpr');
  });

  it('normalizes the percent-stacked value axis', () => {
    const built = vegaLiteSpecFromChart(twoSeriesSpec('column_percent_stacked'), resolved()) as {
      encoding: { y: { stack?: string } };
    };
    expect(built.encoding.y.stack).toBe('normalize');
  });

  it('groups multi-series column charts with xOffset and bar charts with yOffset', () => {
    const column = vegaLiteSpecFromChart(twoSeriesSpec('column'), resolved()) as {
      encoding: Record<string, unknown>;
    };
    expect(column.encoding.xOffset).toEqual({ field: 'series' });
    const bar = vegaLiteSpecFromChart(twoSeriesSpec('bar'), resolved()) as {
      encoding: Record<string, unknown>;
    };
    expect(bar.encoding.yOffset).toEqual({ field: 'series' });
  });

  it('puts secondary_axis combo series in an independent right-axis layer group', () => {
    const combo: SpreadsheetChartSpec = {
      kind: 'combo',
      categories: CATS,
      series: [
        { name: 'Bars', values: S1 },
        { name: 'Line', values: S2, line_on_combo: true, secondary_axis: true },
      ],
    };
    const built = vegaLiteSpecFromChart(combo, resolved()) as {
      layer: Array<{ layer: Array<{ mark: unknown; encoding: { y: { axis: { orient?: string } } } }> }>;
      resolve?: { scale: { y: string } };
    };
    expect(built.layer).toHaveLength(2);
    expect(built.resolve).toEqual({ scale: { y: 'independent' } });
    expect(built.layer[0].layer[0].mark).toBe('bar');
    expect(built.layer[1].layer[0].mark).toEqual({ type: 'line', point: true });
    expect(built.layer[1].layer[0].encoding.y.axis.orient).toBe('right');
  });

  it('adds a data-label text layer when a series turns labels on', () => {
    const spec: SpreadsheetChartSpec = {
      ...twoSeriesSpec('column'),
      series: [
        { name: NAME_REF, values: S1, data_labels: { show: true, num_format: '$#,##0' } },
        { name: 'Costs', values: S2 },
      ],
    };
    const built = vegaLiteSpecFromChart(spec, resolved()) as {
      data: { values: Array<{ labelText?: string }> };
      layer?: Array<{ mark: unknown; encoding?: { text?: { field?: string; type?: string } } }>;
    };
    expect(built.layer).toHaveLength(2);
    expect(built.layer?.[1].encoding?.text).toEqual({ field: 'labelText', type: 'nominal' });
    expect(built.data.values.filter((row) => row.labelText).map((row) => row.labelText))
      .toEqual(['$10', '$20', '-$5', '$15']);
  });

  it('starts horizontal bar labels past the bar end, on the side the bar grows', () => {
    const labeled = (kind: SpreadsheetChartSpec['kind']): SpreadsheetChartSpec => ({
      ...twoSeriesSpec(kind),
      // S1 includes -5: a negative bar grows left, so its label sits left.
      series: [{ name: NAME_REF, values: S1, data_labels: { show: true, num_format: '$#,##0' } }],
    });
    type Layered = { layer: Array<{ mark: unknown; encoding: { x: { scale?: unknown } } }> };
    const bar = vegaLiteSpecFromChart(labeled('bar'), resolved()) as Layered;
    expect(bar.layer[1].mark).toEqual({
      type: 'text',
      align: { expr: "datum.value < 0 ? 'right' : 'left'" },
      dx: { expr: 'datum.value < 0 ? -4 : 4' },
      color: '#595959',
    });
    // Room for the widest label on each side the labels sit: "$20" right of
    // the positive bars and "-$5" left of the negative one (4 + 7 * 3 px).
    expect(bar.layer[0].encoding.x.scale).toEqual({
      domainMax: { expr: '20 + 25 * 25 / max(1, width - 50)' },
      domainMin: { expr: '-5 - 25 * 25 / max(1, width - 50)' },
    });
    // An all-positive chart keeps zero at its edge, and an explicit axis
    // minimum or maximum still wins.
    const positive = vegaLiteSpecFromChart(
      { ...labeled('bar'), series: [{ values: S2, data_labels: { show: true } }] },
      resolved()
    ) as Layered;
    expect(positive.layer[0].encoding.x.scale).toEqual({
      domainMax: { expr: '5 + 11 * 5 / max(1, width - 11)' },
    });
    const capped = vegaLiteSpecFromChart(
      { ...labeled('bar'), y_axis: { min: -50, max: 50 } },
      resolved()
    ) as Layered;
    expect(capped.layer[0].encoding.x.scale).toMatchObject({ domainMin: -50, domainMax: 50 });
    const column = vegaLiteSpecFromChart(labeled('column'), resolved()) as {
      layer: Array<{ mark: unknown; encoding: { y: { scale?: unknown } } }>;
    };
    expect(column.layer[1].mark).toEqual({ type: 'text', dy: -6, color: '#595959' });
    expect(column.layer[0].encoding.y.scale).toBeUndefined();
  });

  it('labels missing categories by 1-based index', () => {
    const spec: SpreadsheetChartSpec = { kind: 'column', series: [{ values: S1 }] };
    const built = vegaLiteSpecFromChart(spec, resolved()) as {
      data: { values: Array<{ category: string }> };
    };
    expect(built.data.values.map((row) => row.category)).toEqual(['1', '2', '3', '4']);
  });
});

describe('waterfallSegments', () => {
  it('composes base/delta/total series into running-total bars, skipping blanks', () => {
    const segments = waterfallSegments(
      [
        { name: 'Base', values: [100, null, null, null], role: 'base' },
        { name: 'Delta', values: [null, 30, -20, null], role: 'delta' },
        { name: 'Total', values: [null, null, null, 110], role: 'total' },
      ],
      ['Start', 'Up', 'Down', 'End']
    );
    expect(segments).toEqual([
      { category: 'Start', start: 0, end: 100, kind: 'total' },
      { category: 'Up', start: 100, end: 130, kind: 'increase' },
      { category: 'Down', start: 130, end: 110, kind: 'decrease' },
      { category: 'End', start: 0, end: 110, kind: 'total' },
    ]);
  });

  it('a valued total resets the running total', () => {
    const segments = waterfallSegments(
      [
        { name: 'Delta', values: [50, 25, null], role: 'delta' },
        { name: 'Total', values: [null, null, 100], role: 'total' },
      ],
      ['A', 'B', 'C']
    );
    expect(segments).toEqual([
      { category: 'A', start: 0, end: 50, kind: 'increase' },
      { category: 'B', start: 50, end: 75, kind: 'increase' },
      { category: 'C', start: 0, end: 100, kind: 'total' },
    ]);
  });
});

describe('splitChartSpecData', () => {
  it('names the single inline dataset and keys structure without the rows', () => {
    const { spec, datasets, structureKey } = splitChartSpecData(
      vegaLiteSpecFromChart(twoSeriesSpec('column'), resolved())
    );
    const data = spec.data as { name: string; values: unknown[] };
    expect(data.name).toBe('chart_data_0');
    expect(datasets.chart_data_0).toBe(data.values);
    expect(datasets.chart_data_0.length).toBeGreaterThan(0);
    // The key names the dataset but elides its rows.
    expect(structureKey).toContain('chart_data_0');
    expect(structureKey).not.toContain('"value":10');
  });

  it('keeps the structure key stable across data-only changes (in-place refresh)', () => {
    const before = splitChartSpecData(vegaLiteSpecFromChart(twoSeriesSpec('column'), resolved()));
    const edited = resolved();
    edited[S1][0] = { v: '999', t: 'n' };
    const after = splitChartSpecData(vegaLiteSpecFromChart(twoSeriesSpec('column'), edited));
    // A cell edit inside a charted range must qualify for the live-view
    // data update; a differing key would force the flashing full re-embed.
    expect(after.structureKey).toBe(before.structureKey);
    expect(after.datasets.chart_data_0).not.toEqual(before.datasets.chart_data_0);
  });

  it('changes the structure key when the compiled view shape changes', () => {
    const base = splitChartSpecData(vegaLiteSpecFromChart(twoSeriesSpec('column'), resolved()));
    // A series-name cell feeds the color scale's explicit domain (legend):
    // renaming it reshapes the view, so it must NOT take the in-place path.
    const renamedSeries = resolved();
    renamedSeries[NAME_REF] = [{ v: 'Turnover' }];
    expect(
      splitChartSpecData(vegaLiteSpecFromChart(twoSeriesSpec('column'), renamedSeries))
        .structureKey
    ).not.toBe(base.structureKey);
    // So does a spec change (retitle).
    expect(
      splitChartSpecData(
        vegaLiteSpecFromChart({ ...twoSeriesSpec('column'), title: 'Renamed' }, resolved())
      ).structureKey
    ).not.toBe(base.structureKey);
    // Category labels pin pie slice colors by entity order (explicit
    // domain), so a category rename re-embeds a pie...
    const pie: SpreadsheetChartSpec = { kind: 'pie', categories: CATS, series: [{ values: S2 }] };
    const pieBase = splitChartSpecData(vegaLiteSpecFromChart(pie, resolved()));
    const renamedCategory = resolved();
    renamedCategory[CATS][0] = { v: 'Q1 FY26' };
    expect(
      splitChartSpecData(vegaLiteSpecFromChart(pie, renamedCategory)).structureKey
    ).not.toBe(pieBase.structureKey);
    // ...while a multi-series column keeps its data-driven category domain:
    // the live view re-derives it from the new rows, so the rename stays on
    // the flash-free in-place path.
    expect(
      splitChartSpecData(vegaLiteSpecFromChart(twoSeriesSpec('column'), renamedCategory))
        .structureKey
    ).toBe(base.structureKey);
  });

  it('names every per-layer dataset of a combo spec in traversal order', () => {
    const combo: SpreadsheetChartSpec = {
      kind: 'combo',
      categories: CATS,
      series: [
        { name: NAME_REF, values: S1 },
        { name: 'Margin', values: S2, line_on_combo: true, secondary_axis: true },
      ],
    };
    const { datasets } = splitChartSpecData(vegaLiteSpecFromChart(combo, resolved()));
    expect(Object.keys(datasets)).toEqual(['chart_data_0', 'chart_data_1']);
    expect(datasets.chart_data_0).not.toEqual(datasets.chart_data_1);
  });
});

describe('resolveChartData', () => {
  const gridResponse = (over: Partial<SpreadsheetGridRange>): SpreadsheetGridRange => ({
    modelId: 'm1',
    sheetIndex: 0,
    sheetName: 'M',
    sheetNames: ['M'],
    sheetTabColors: [],
    sheetFreezePanes: [],
    totalRows: 10,
    totalCols: 10,
    rowStart: 1,
    rowEnd: 1,
    colStart: 1,
    colEnd: 1,
    cells: [],
    colWidths: [],
    rowHeights: [],
    ...over,
  });

  it('fetches by sheet ordinal and flattens row-major with blanks kept', async () => {
    const fetchRange = vi.fn(async (request: { sheetIndex: number; rowStart: number }) =>
      gridResponse({
        sheetIndex: request.sheetIndex,
        rowStart: 2,
        rowEnd: 2,
        colStart: 2,
        colEnd: 4,
        cells: [
          { r: 2, c: 2, v: '$10.00', t: 'n', raw: '10', nf: '$0.00' },
          { r: 2, c: 4, v: '30', t: 'n' },
        ],
      })
    );
    const data = await resolveChartData('m1', ['Other', 'M'], ['M!$B$2:$D$2'], fetchRange);
    expect(fetchRange).toHaveBeenCalledWith({
      modelId: 'm1',
      sheetIndex: 1,
      rowStart: 2,
      rowEnd: 2,
      colStart: 2,
      colEnd: 4,
    });
    expect(data['M!$B$2:$D$2']).toEqual([
      { v: '$10.00', t: 'n', raw: '10', nf: '$0.00' },
      { v: '' },
      { v: '30', t: 'n' },
    ]);
  });

  it('skips refs whose sheet is unknown', async () => {
    const fetchRange = vi.fn();
    const data = await resolveChartData('m1', ['M'], ['Missing!$A$1'], fetchRange);
    expect(fetchRange).not.toHaveBeenCalled();
    expect(data).toEqual({});
  });

  it('resolves chart ranges across every backend window without truncating rows', async () => {
    const fetchRange = vi.fn(async (request: SpreadsheetGridFetchRangeRequest) =>
      gridResponse({
        rowStart: request.rowStart,
        rowEnd: request.rowEnd,
        colStart: request.colStart,
        colEnd: request.colEnd,
        cells: Array.from(
          { length: request.rowEnd - request.rowStart + 1 },
          (_unused, index) => ({
            r: request.rowStart + index,
            c: request.colStart,
            v: String(request.rowStart + index),
            t: 'n' as const,
          })
        ),
      })
    );

    const data = await resolveChartData('m1', ['M'], ['M!$A$1:$A$1200'], fetchRange);

    expect(fetchRange).toHaveBeenCalledTimes(3);
    expect(fetchRange.mock.calls.map(([request]) => [request.rowStart, request.rowEnd])).toEqual([
      [1, 512],
      [513, 1024],
      [1025, 1200],
    ]);
    expect(data['M!$A$1:$A$1200']).toHaveLength(1200);
    expect(data['M!$A$1:$A$1200'].at(-1)).toEqual({ v: '1200', t: 'n' });
  });

  it('rejects an oversized chart range instead of rendering partial data', async () => {
    await expect(
      resolveChartData('m1', ['M'], ['M!$A$1:$B$125001'], vi.fn())
    ).rejects.toThrow('limit is 250000');
  });
});

describe('enqueueEmbedTask', () => {
  it('starts a queued task only after the previous one settles', async () => {
    const queue: { current: Promise<unknown> } = { current: Promise.resolve() };
    const order: string[] = [];
    let releaseFirst!: () => void;
    const first = enqueueEmbedTask(queue, () => {
      order.push('first:start');
      return new Promise<string>((resolve) => {
        releaseFirst = () => resolve('first');
      });
    });
    const second = enqueueEmbedTask(queue, async () => {
      order.push('second:start');
      return 'second';
    });
    // Drain microtasks: the second task must still be waiting on the first.
    await Promise.resolve();
    await Promise.resolve();
    expect(order).toEqual(['first:start']);
    releaseFirst();
    await expect(first).resolves.toBe('first');
    await expect(second).resolves.toBe('second');
    // The newer embed ran strictly after the older one settled, so its DOM
    // writes land last — a stale frame can never clobber the newer chart.
    expect(order).toEqual(['first:start', 'second:start']);
  });

  it('a rejected task rejects only its caller and never poisons the queue', async () => {
    const queue: { current: Promise<unknown> } = { current: Promise.resolve() };
    const failing = enqueueEmbedTask(queue, async () => {
      throw new Error('embed exploded');
    });
    const following = enqueueEmbedTask(queue, async () => 'ok');
    await expect(failing).rejects.toThrow('embed exploded');
    await expect(following).resolves.toBe('ok');
  });
});
