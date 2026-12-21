import { describe, expect, it } from 'vitest';
import {
  CHART_MAX_INFERRED_SERIES,
  chartAnchorForSelection,
  chartCellKind,
  inferChartSpecFromAreas,
  inferChartSpecFromSelection,
  type ChartAnchorGeometry,
  type ChartSourceCell,
} from './chartAuthoring';
import type { GridRect } from './gridSelection';

/** Build a cellAt reader from "A1"-keyed literals (cols 0-based in reads). */
function readerFrom(cells: Record<string, string | ChartSourceCell>) {
  const byKey = new Map<string, ChartSourceCell>();
  for (const [ref, value] of Object.entries(cells)) {
    const match = /^([A-Z]+)(\d+)$/.exec(ref);
    if (!match) throw new Error(`bad ref ${ref}`);
    let col = 0;
    for (const letter of match[1]) col = col * 26 + (letter.charCodeAt(0) - 64);
    byKey.set(
      `${match[2]}:${col - 1}`,
      typeof value === 'string' ? { v: value } : value
    );
  }
  return (row: number, col: number) => byKey.get(`${row}:${col}`);
}

const rect = (minRow: number, maxRow: number, minCol: number, maxCol: number): GridRect => ({
  minRow,
  maxRow,
  minCol,
  maxCol,
});

describe('chartCellKind', () => {
  it('trusts the backend type over the display string', () => {
    expect(chartCellKind({ v: '10%', t: 's' })).toBe('text');
    expect(chartCellKind({ v: 'TRUE', t: 'b' })).toBe('number');
    expect(chartCellKind({ v: '#DIV/0!', t: 'e' })).toBe('blank');
  });

  it('coerces untyped displays like the chart renderer', () => {
    expect(chartCellKind({ v: '$1,234.50' })).toBe('number');
    expect(chartCellKind({ v: '(500)' })).toBe('number');
    expect(chartCellKind({ v: '12%' })).toBe('number');
    expect(chartCellKind({ v: 'Q1' })).toBe('text');
    expect(chartCellKind({ v: '' })).toBe('blank');
    expect(chartCellKind(undefined)).toBe('blank');
  });
});

describe('inferChartSpecFromSelection', () => {
  it('detects a text label row and label column (corner excluded)', () => {
    const cellAt = readerFrom({
      A1: '101', // numeric corner must not block either label vector
      B1: 'Q1',
      C1: 'Q2',
      A2: 'Revenue',
      B2: '100',
      C2: '110',
      A3: 'Margin',
      B3: '40',
      C3: '44',
    });
    expect(inferChartSpecFromSelection('Sheet1', rect(1, 3, 0, 2), cellAt)).toEqual({
      ok: true,
      spec: {
        kind: 'column',
        categories: 'Sheet1!$B$1:$C$1',
        series: [
          { name: 'Sheet1!$A$2', values: 'Sheet1!$B$2:$C$2' },
          { name: 'Sheet1!$A$3', values: 'Sheet1!$B$3:$C$3' },
        ],
      },
    });
  });

  it('label row only: categories without series names', () => {
    const cellAt = readerFrom({
      A1: 'Q1',
      B1: 'Q2',
      A2: '100',
      B2: '110',
    });
    expect(inferChartSpecFromSelection('Sheet1', rect(1, 2, 0, 1), cellAt)).toEqual({
      ok: true,
      spec: {
        kind: 'column',
        categories: 'Sheet1!$A$1:$B$1', // no label col -> categories span every column
        series: [{ values: 'Sheet1!$A$2:$B$2' }],
      },
    });
  });

  it('label column only: named series over positional categories', () => {
    const cellAt = readerFrom({
      A1: 'Revenue',
      B1: '100',
      C1: '110',
      A2: 'Margin',
      B2: '40',
      C2: '44',
    });
    expect(inferChartSpecFromSelection('Sheet1', rect(1, 2, 0, 2), cellAt)).toEqual({
      ok: true,
      spec: {
        kind: 'column',
        series: [
          { name: 'Sheet1!$A$1', values: 'Sheet1!$B$1:$C$1' },
          { name: 'Sheet1!$A$2', values: 'Sheet1!$B$2:$C$2' },
        ],
      },
    });
  });

  it('numeric-only square selection is positional: rows as series, no categories', () => {
    const cellAt = readerFrom({
      B2: '1',
      C2: '2',
      B3: '3',
      C3: '4',
    });
    expect(inferChartSpecFromSelection('Sheet1', rect(2, 3, 1, 2), cellAt)).toEqual({
      ok: true,
      spec: {
        kind: 'column',
        series: [{ values: 'Sheet1!$B$2:$C$2' }, { values: 'Sheet1!$B$3:$C$3' }],
      },
    });
  });

  it('a vertical table charts columns as series: one series over the label rows', () => {
    // The Excel case: months down column A, values in B, headers on row 1
    // — 13x2 must yield ONE 'Sales' series over 12 categories, not 12
    // single-point series.
    const cells: Record<string, string | ChartSourceCell> = { A1: 'Month', B1: 'Sales' };
    for (let row = 2; row <= 13; row += 1) {
      cells[`A${row}`] = `M${row - 1}`;
      cells[`B${row}`] = { v: String(row * 10), t: 'n' };
    }
    expect(inferChartSpecFromSelection('Sheet1', rect(1, 13, 0, 1), readerFrom(cells))).toEqual({
      ok: true,
      spec: {
        kind: 'column',
        categories: 'Sheet1!$A$2:$A$13',
        series: [{ name: 'Sheet1!$B$1', values: 'Sheet1!$B$2:$B$13' }],
      },
    });
  });

  it('vertical table without a header row: label column still becomes categories', () => {
    const cells: Record<string, string | ChartSourceCell> = {};
    for (let row = 1; row <= 12; row += 1) {
      cells[`A${row}`] = `M${row}`;
      cells[`B${row}`] = { v: String(row), t: 'n' };
    }
    expect(inferChartSpecFromSelection('Sheet1', rect(1, 12, 0, 1), readerFrom(cells))).toEqual({
      ok: true,
      spec: {
        kind: 'column',
        categories: 'Sheet1!$A$1:$A$12',
        series: [{ values: 'Sheet1!$B$1:$B$12' }],
      },
    });
  });

  it('vertical table with several value columns: one series per column, named from the header', () => {
    const cells: Record<string, string | ChartSourceCell> = {
      A1: 'Month',
      B1: 'Sales',
      C1: '', // blank header: the series stays unnamed (renderer says "Series N")
    };
    for (let row = 2; row <= 13; row += 1) {
      cells[`A${row}`] = `M${row - 1}`;
      cells[`B${row}`] = { v: String(row), t: 'n' };
      cells[`C${row}`] = { v: String(row * 2), t: 'n' };
    }
    expect(inferChartSpecFromSelection('Sheet1', rect(1, 13, 0, 2), readerFrom(cells))).toEqual({
      ok: true,
      spec: {
        kind: 'column',
        categories: 'Sheet1!$A$2:$A$13',
        series: [
          { name: 'Sheet1!$B$1', values: 'Sheet1!$B$2:$B$13' },
          { values: 'Sheet1!$C$2:$C$13' },
        ],
      },
    });
  });

  it('skips all-blank spacer rows instead of charting empty series', () => {
    const cellAt = readerFrom({
      B1: 'Q1',
      C1: 'Q2',
      D1: 'Q3',
      A2: 'Revenue',
      B2: '100',
      C2: '110',
      D2: '120',
      // Row 3 is a spacer: entirely blank.
      A4: 'Margin',
      B4: '40',
      C4: '44',
      D4: '48',
    });
    expect(inferChartSpecFromSelection('Sheet1', rect(1, 4, 0, 3), cellAt)).toEqual({
      ok: true,
      spec: {
        kind: 'column',
        categories: 'Sheet1!$B$1:$D$1',
        series: [
          { name: 'Sheet1!$A$2', values: 'Sheet1!$B$2:$D$2' },
          { name: 'Sheet1!$A$4', values: 'Sheet1!$B$4:$D$4' },
        ],
      },
    });
  });

  it('omits the series name when its label cell is blank', () => {
    const cellAt = readerFrom({
      A1: 'Revenue',
      B1: '1',
      C1: '2',
      D1: '3',
      E1: '4',
      // A2 blank, but the row holds data: unnamed series, not a raw ref.
      B2: '5',
      C2: '6',
      D2: '7',
      E2: '8',
      A3: 'Margin',
      B3: '9',
      C3: '10',
      D3: '11',
      E3: '12',
    });
    expect(inferChartSpecFromSelection('Sheet1', rect(1, 3, 0, 4), cellAt)).toEqual({
      ok: true,
      spec: {
        kind: 'column',
        series: [
          { name: 'Sheet1!$A$1', values: 'Sheet1!$B$1:$E$1' },
          { values: 'Sheet1!$B$2:$E$2' },
          { name: 'Sheet1!$A$3', values: 'Sheet1!$B$3:$E$3' },
        ],
      },
    });
  });

  it('refuses selections that would chart too many series', () => {
    const numeric = (): ChartSourceCell => ({ v: '1', t: 'n' });
    const size = CHART_MAX_INFERRED_SERIES + 1;
    expect(inferChartSpecFromSelection('Sheet1', rect(1, size, 0, size - 1), numeric)).toEqual({
      ok: false,
      reason: 'too-many-series',
    });
    // At the cap it still charts.
    const atCap = inferChartSpecFromSelection(
      'Sheet1',
      rect(1, CHART_MAX_INFERRED_SERIES, 0, CHART_MAX_INFERRED_SERIES - 1),
      numeric
    );
    expect(atCap.ok).toBe(true);
    if (atCap.ok) expect(atCap.spec.series).toHaveLength(CHART_MAX_INFERRED_SERIES);
  });

  it('a mixed text/number header row stays data, not categories', () => {
    const cellAt = readerFrom({
      A1: 'Metric',
      B1: '2024', // numeric header cell breaks the label row
      C1: 'FY25',
      A2: '1',
      B2: '2',
      C2: '3',
    });
    const inference = inferChartSpecFromSelection('Sheet1', rect(1, 2, 0, 2), cellAt);
    expect(inference.ok).toBe(true);
    if (inference.ok) {
      expect(inference.spec.categories).toBeUndefined();
      expect(inference.spec.series).toHaveLength(2);
    }
  });

  it('single row: a leading text cell names the one series', () => {
    const cellAt = readerFrom({ A5: 'Revenue', B5: '100', C5: '110' });
    expect(inferChartSpecFromSelection('Sheet1', rect(5, 5, 0, 2), cellAt)).toEqual({
      ok: true,
      spec: {
        kind: 'column',
        series: [{ name: 'Sheet1!$A$5', values: 'Sheet1!$B$5:$C$5' }],
      },
    });
  });

  it('single numeric row: one unnamed series over the whole row', () => {
    const cellAt = readerFrom({ A5: '100', B5: '110' });
    expect(inferChartSpecFromSelection('Sheet1', rect(5, 5, 0, 1), cellAt)).toEqual({
      ok: true,
      spec: {
        kind: 'column',
        series: [{ values: 'Sheet1!$A$5:$B$5' }],
      },
    });
  });

  it('single column: a leading text cell names the one series', () => {
    const cellAt = readerFrom({ B2: 'Margin', B3: '40', B4: '44' });
    expect(inferChartSpecFromSelection('Sheet1', rect(2, 4, 1, 1), cellAt)).toEqual({
      ok: true,
      spec: {
        kind: 'column',
        series: [{ name: 'Sheet1!$B$2', values: 'Sheet1!$B$3:$B$4' }],
      },
    });
  });

  it('refuses when the data region has no numeric cell', () => {
    expect(
      inferChartSpecFromSelection('Sheet1', rect(1, 2, 0, 1), readerFrom({ A1: 'a', B2: 'b' }))
    ).toEqual({ ok: false, reason: 'no-numeric-data' });
    expect(inferChartSpecFromSelection('Sheet1', rect(1, 1, 0, 0), readerFrom({}))).toEqual({
      ok: false,
      reason: 'no-numeric-data',
    });
    // Single text cell: nothing left to chart after the name.
    expect(
      inferChartSpecFromSelection('Sheet1', rect(1, 1, 0, 0), readerFrom({ A1: 'label' }))
    ).toEqual({ ok: false, reason: 'no-numeric-data' });
  });

  it('quotes sheet names that need it, with escaped quotes', () => {
    const cellAt = readerFrom({ A1: '1', B1: '2' });
    expect(inferChartSpecFromSelection("Jon's Model", rect(1, 1, 0, 1), cellAt)).toEqual({
      ok: true,
      spec: {
        kind: 'column',
        series: [{ values: "'Jon''s Model'!$A$1:$B$1" }],
      },
    });
  });
});

describe('inferChartSpecFromAreas', () => {
  it('uses the first non-contiguous column for categories and later columns for series', () => {
    const cellAt = readerFrom({
      A1: 'Month',
      A2: 'Jan',
      A3: 'Feb',
      A4: 'Mar',
      C1: 'Gross profit',
      C2: '40',
      C3: '44',
      C4: '48',
    });
    expect(
      inferChartSpecFromAreas(
        'Model',
        [rect(1, 4, 0, 0), rect(1, 4, 2, 2)],
        cellAt
      )
    ).toEqual({
      ok: true,
      spec: {
        kind: 'column',
        categories: 'Model!$A$2:$A$4',
        series: [{ name: 'Model!$C$1', values: 'Model!$C$2:$C$4' }],
      },
    });
  });

  it('builds several series from discontiguous columns in selection order', () => {
    const cellAt = readerFrom({
      A1: 'Month', A2: 'Jan', A3: 'Feb',
      C1: 'Revenue', C2: '100', C3: '110',
      E1: 'Margin', E2: '40', E3: '44',
    });
    expect(
      inferChartSpecFromAreas(
        'Model',
        [rect(1, 3, 0, 0), rect(1, 3, 2, 2), rect(1, 3, 4, 4)],
        cellAt
      )
    ).toEqual({
      ok: true,
      spec: {
        kind: 'column',
        categories: 'Model!$A$2:$A$3',
        series: [
          { name: 'Model!$C$1', values: 'Model!$C$2:$C$3' },
          { name: 'Model!$E$1', values: 'Model!$E$2:$E$3' },
        ],
      },
    });
  });

  it('supports the same gesture across non-contiguous rows', () => {
    const cellAt = readerFrom({
      A1: 'Period', B1: 'Q1', C1: 'Q2',
      A3: 'Revenue', B3: '100', C3: '110',
      A5: 'Margin', B5: '40', C5: '44',
    });
    expect(
      inferChartSpecFromAreas(
        'Model',
        [rect(1, 1, 0, 2), rect(3, 3, 0, 2), rect(5, 5, 0, 2)],
        cellAt
      )
    ).toEqual({
      ok: true,
      spec: {
        kind: 'column',
        categories: 'Model!$B$1:$C$1',
        series: [
          { name: 'Model!$A$3', values: 'Model!$B$3:$C$3' },
          { name: 'Model!$A$5', values: 'Model!$B$5:$C$5' },
        ],
      },
    });
  });

  it('refuses misaligned or two-dimensional non-contiguous areas', () => {
    const cellAt = readerFrom({ A1: 'Jan', A2: 'Feb', C2: '1', C3: '2' });
    expect(
      inferChartSpecFromAreas('Model', [rect(1, 2, 0, 0), rect(2, 3, 2, 2)], cellAt)
    ).toEqual({ ok: false, reason: 'incompatible-areas' });
    expect(
      inferChartSpecFromAreas('Model', [rect(1, 2, 0, 1), rect(1, 2, 3, 4)], cellAt)
    ).toEqual({ ok: false, reason: 'incompatible-areas' });
  });
});

describe('chartAnchorForSelection', () => {
  // Uniform default sizes (the grid resolves custom sizes before calling).
  const geometry: ChartAnchorGeometry = { columnWidth: () => 132, rowHeight: () => 36 };
  const card = (anchorCell: string) => ({ anchorCell, widthPx: 480, heightPx: 300 });
  /** Left x of a 0-based column under the uniform geometry. */
  const xOf = (col: number) => col * 132;

  it('anchors one column right of the selection, on its top row', () => {
    expect(chartAnchorForSelection(rect(2, 6, 1, 3), [], geometry)).toBe('E2');
  });

  it('two inserts from the same selection produce non-overlapping card rects', () => {
    const selection = rect(2, 6, 1, 3);
    const first = chartAnchorForSelection(selection, [], geometry);
    expect(first).toBe('E2');
    const second = chartAnchorForSelection(selection, [card(first)], geometry);
    expect(second).toBe('I2');
    // First card spans [528, 1008); the second must start at or after 1008.
    expect(xOf(8)).toBeGreaterThanOrEqual(xOf(4) + 480);
  });

  it('steps past a chain of cards and matches absolute anchor forms', () => {
    expect(chartAnchorForSelection(rect(2, 6, 1, 3), [card('$E$2'), card('I2')], geometry)).toBe(
      'M2'
    );
  });

  it('steps past a card anchored left of the candidate whose rect overhangs it', () => {
    // B2 card spans [132, 612): the candidate at E2 (x=528) sits under it.
    expect(chartAnchorForSelection(rect(2, 6, 1, 3), [card('B2')], geometry)).toBe('F2');
  });

  it('ignores cards on non-overlapping rows', () => {
    // E30 starts at y=1044; the candidate card spans [36, 336).
    expect(chartAnchorForSelection(rect(2, 6, 1, 3), [card('E30')], geometry)).toBe('E2');
  });

  it('uses custom column widths to clear cards in fewer steps', () => {
    const wide: ChartAnchorGeometry = {
      columnWidth: (col) => (col === 4 ? 600 : 132),
      rowHeight: () => 36,
    };
    // Column E is 600px wide: one step clears the 480px card at E2.
    expect(chartAnchorForSelection(rect(2, 6, 1, 3), [card('E2')], wide)).toBe('F2');
  });

  it('skips unparseable anchors instead of colliding forever', () => {
    expect(
      chartAnchorForSelection(rect(2, 6, 1, 3), [{ anchorCell: '??', widthPx: 480, heightPx: 300 }], geometry)
    ).toBe('E2');
  });
});
