import type { SpreadsheetChartSpec } from '@/lib/ipc/spreadsheet';
/** Contract tests for Workbench's spreadsheet chart edits. */
import { describe, expect, it } from 'vitest';
import { buildChartSpecEdit, chartDataRangeError } from './chartSpecEdit';

// The panel's Apply contract: untouched fields (undefined drafts) read the
// LIVE spec at apply time, so a concurrent agent edit under the open panel
// is never clobbered by mount-time snapshots.

function liveSpec(): SpreadsheetChartSpec {
  return {
    kind: 'line',
    title: 'Agent title',
    legend: 'right',
    categories: 'M!$B$1:$E$1',
    series: [
      { name: 'Revenue', values: 'M!$B$2:$E$2', color: '#123456' },
      { name: 'Costs', values: 'M!$B$3:$E$3' },
    ],
  };
}

describe('buildChartSpecEdit', () => {
  it('keeps every live value when nothing was touched', () => {
    expect(
      buildChartSpecEdit(liveSpec(), { seriesColors: [undefined, undefined] })
    ).toEqual(liveSpec());
  });

  it('applies only the touched fields over the live spec', () => {
    const next = buildChartSpecEdit(liveSpec(), {
      kind: 'bar',
      seriesColors: [undefined, '#ff0000'],
    });
    expect(next.kind).toBe('bar');
    // Untouched fields keep the live (possibly agent-updated) values.
    expect(next.title).toBe('Agent title');
    expect(next.legend).toBe('right');
    expect(next.series[0].color).toBe('#123456');
    expect(next.series[1].color).toBe('#ff0000');
  });

  it('applies touched category, name, and value ranges without clobbering untouched series', () => {
    const next = buildChartSpecEdit(liveSpec(), {
      categories: ' Model!$A$2:$A$5 ',
      seriesNames: [undefined, 'Model!$F$1'],
      seriesValues: ['Model!$C$2:$C$5', undefined],
      seriesColors: [],
    });
    expect(next.categories).toBe('Model!$A$2:$A$5');
    expect(next.series[0]).toMatchObject({
      name: 'Revenue',
      values: 'Model!$C$2:$C$5',
      color: '#123456',
    });
    expect(next.series[1]).toMatchObject({
      name: 'Model!$F$1',
      values: 'M!$B$3:$E$3',
    });
  });

  it('clears optional category and series-name refs when touched to empty', () => {
    const next = buildChartSpecEdit(liveSpec(), {
      categories: '',
      seriesNames: ['', undefined],
      seriesValues: [],
      seriesColors: [],
    });
    expect(next.categories).toBeUndefined();
    expect(next.series[0].name).toBeUndefined();
    expect(next.series[1].name).toBe('Costs');
  });

  it('clears the title when touched to empty and trims whitespace', () => {
    expect(buildChartSpecEdit(liveSpec(), { title: '', seriesColors: [] }).title).toBeUndefined();
    expect(buildChartSpecEdit(liveSpec(), { title: '  Q4  ', seriesColors: [] }).title).toBe('Q4');
  });

  it("legend 'auto' unsets the spec field; other choices set it", () => {
    expect(
      buildChartSpecEdit(liveSpec(), { legend: 'auto', seriesColors: [] }).legend
    ).toBeUndefined();
    expect(buildChartSpecEdit(liveSpec(), { legend: 'bottom', seriesColors: [] }).legend).toBe(
      'bottom'
    );
  });

  it('null series-color drafts reset to the palette (delete color)', () => {
    const next = buildChartSpecEdit(liveSpec(), { seriesColors: [null, undefined] });
    expect(next.series[0].color).toBeUndefined();
    expect('color' in next.series[0]).toBe(false);
  });

  it('does not mutate the live spec', () => {
    const spec = liveSpec();
    buildChartSpecEdit(spec, { kind: 'pie', title: '', legend: 'none', seriesColors: [null, '#fff'] });
    expect(spec).toEqual(liveSpec());
  });
});

describe('chartDataRangeError', () => {
  it('accepts sheet-qualified cells and ranges', () => {
    expect(
      chartDataRangeError({
        categories: "'My Model'!$A$2:$A$5",
        seriesValues: ['Model!$C$2:$C$5'],
      })
    ).toBeNull();
  });

  it('requires every values range to be present and sheet-qualified', () => {
    expect(
      chartDataRangeError({ categories: 'A1:A3', seriesValues: ['Model!B1:B3'] })
    ).toContain('Category range');
    expect(
      chartDataRangeError({ seriesValues: [''] })
    ).toContain('Series 1 values');
    expect(
      chartDataRangeError({ seriesValues: ['C2:C5'] })
    ).toContain('Series 1 values');
  });
});
