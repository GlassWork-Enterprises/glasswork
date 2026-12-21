/** Pure edit operations for Workbench spreadsheet chart specifications. */
import type { SpreadsheetChartKind, SpreadsheetChartSpec } from '@/lib/ipc/spreadsheet';
import { parseSheetRange } from './spreadsheetChartVega';

/**
 * Pure spec-building for the ChartEditPanel (SpreadsheetChartCard.tsx):
 * kept out of the component file so it stays unit-testable and the file's
 * fast-refresh contract stays intact.
 */

/** 'auto' = leave spec.legend unset (kind-specific renderer default). */
export const LEGEND_OPTIONS = [
  { value: 'auto', label: 'Automatic' },
  { value: 'none', label: 'None' },
  { value: 'bottom', label: 'Bottom' },
  { value: 'right', label: 'Right' },
  { value: 'top', label: 'Top' },
] as const;
export type LegendChoice = (typeof LEGEND_OPTIONS)[number]['value'];

/**
 * Panel drafts, one sentinel rule across every field: `undefined` =
 * untouched. Untouched fields keep whatever the LIVE spec holds at apply
 * time, so an agent edit landing while the panel is open is never
 * clobbered by the panel's mount-time snapshot.
 */
export interface ChartSpecEditDrafts {
  kind?: SpreadsheetChartKind;
  /** '' clears the title. */
  title?: string;
  /** 'auto' resets to the kind-specific renderer default. */
  legend?: LegendChoice;
  /** '' clears the optional category range. */
  categories?: string;
  /** Per-series: '' clears the optional name/cell ref. */
  seriesNames?: Array<string | undefined>;
  /** Per-series value ranges are required by the chart contract. */
  seriesValues?: Array<string | undefined>;
  /** Per-series: null = reset to the palette, string = picked. */
  seriesColors: Array<string | null | undefined>;
}

/** Whole next spec from the live spec + the panel's touched drafts (pure). */
export function buildChartSpecEdit(
  spec: SpreadsheetChartSpec,
  drafts: ChartSpecEditDrafts
): SpreadsheetChartSpec {
  const next: SpreadsheetChartSpec = {
    ...spec,
    kind: drafts.kind ?? spec.kind,
    series: spec.series.map((series, index) => {
      const out = { ...series };
      const name = drafts.seriesNames?.[index];
      if (name !== undefined) {
        const trimmed = name.trim();
        if (trimmed) out.name = trimmed;
        else delete out.name;
      }
      const values = drafts.seriesValues?.[index];
      if (values !== undefined) out.values = values.trim();
      const color = drafts.seriesColors[index];
      if (color === null) delete out.color;
      else if (color !== undefined) out.color = color;
      return out;
    }),
  };
  if (drafts.title !== undefined) {
    const trimmed = drafts.title.trim();
    if (trimmed) next.title = trimmed;
    else delete next.title;
  }
  if (drafts.legend !== undefined) {
    if (drafts.legend === 'auto') delete next.legend;
    else next.legend = drafts.legend;
  }
  if (drafts.categories !== undefined) {
    const trimmed = drafts.categories.trim();
    if (trimmed) next.categories = trimmed;
    else delete next.categories;
  }
  return next;
}

export interface ChartDataRangeDrafts {
  categories?: string;
  seriesValues: Array<string | undefined>;
}

/** First actionable chart-range error, or null when every touched ref is valid. */
export function chartDataRangeError(drafts: ChartDataRangeDrafts): string | null {
  const invalid = (value: string) => !parseSheetRange(value.trim());
  if (drafts.categories?.trim() && invalid(drafts.categories)) {
    return 'Category range must be a sheet-qualified cell or range.';
  }
  for (let index = 0; index < drafts.seriesValues.length; index += 1) {
    const values = drafts.seriesValues[index]?.trim() ?? '';
    if (!values || invalid(values)) {
      return `Series ${index + 1} values must be a sheet-qualified cell or range.`;
    }
  }
  return null;
}
