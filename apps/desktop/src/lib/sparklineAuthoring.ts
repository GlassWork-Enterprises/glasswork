import type {
  SpreadsheetChartSpec,
  SpreadsheetChartState,
  SpreadsheetSparklineKind,
} from '@/lib/ipc/spreadsheet';
import { parseCellRef, spreadsheetColumnLabel } from '@/lib/spreadsheetA1';
import { refFromPos, type GridRect } from '@/lib/gridSelection';

const EXCEL_MAX_ROW = 1_048_576;
const EXCEL_MAX_COLUMN = 16_383; // XFD, zero-based.
export const SPARKLINE_MAX_LOCATIONS = 512;
export const DEFAULT_SPARKLINE_COLOR = '#1F4E79';

export interface SparklineOptions {
  kind: SpreadsheetSparklineKind;
  color: string;
  markers: boolean;
  highPoint: boolean;
  lowPoint: boolean;
  firstPoint: boolean;
  lastPoint: boolean;
  negativePoints: boolean;
  axis: boolean;
}

export interface SparklineDialogValue extends SparklineOptions {
  dataRange: string;
  locationRange: string;
}

export const DEFAULT_SPARKLINE_OPTIONS: SparklineOptions = {
  kind: 'line',
  color: DEFAULT_SPARKLINE_COLOR,
  markers: false,
  highPoint: false,
  lowPoint: false,
  firstPoint: false,
  lastPoint: false,
  negativePoints: false,
  axis: false,
};

interface ParsedRange {
  sheetName: string;
  rect: GridRect;
}

export interface SparklinePlacement {
  anchorCell: string;
  values: string;
}

export type SparklinePlacementResult =
  | { ok: true; placements: SparklinePlacement[] }
  | { ok: false; error: string };

/** Excel-compatible sheet quoting for durable, absolute chart references. */
function quoteSheetName(name: string): string {
  return /^[A-Za-z_][A-Za-z0-9_.]*$/.test(name)
    ? name
    : `'${name.replace(/'/g, "''")}'`;
}

function absoluteRange(sheetName: string, rect: GridRect): string {
  const start = `$${spreadsheetColumnLabel(rect.minCol)}$${rect.minRow}`;
  const end = `$${spreadsheetColumnLabel(rect.maxCol)}$${rect.maxRow}`;
  return `${quoteSheetName(sheetName)}!${start}${start === end ? '' : `:${end}`}`;
}

/**
 * Parse the range syntax people type into the dialog. Unqualified refs mean
 * the active sheet; qualified refs are resolved case-insensitively to the
 * workbook's canonical sheet spelling.
 */
function parseDialogRange(
  input: string,
  activeSheet: string,
  sheetNames: string[]
): ParsedRange | string {
  const match = input.trim().match(
    /^(?:(?:'((?:[^']|'')+)'|([^!]+))!)?\$?([A-Za-z]{1,3})\$?(\d+)(?::\$?([A-Za-z]{1,3})\$?(\d+))?$/
  );
  if (!match) return `“${input.trim() || 'blank'}” is not a valid cell or range.`;
  const requestedSheet = (match[1]?.replace(/''/g, "'") ?? match[2] ?? activeSheet).trim();
  const sheetName = sheetNames.find(
    (candidate) => candidate.toLocaleLowerCase() === requestedSheet.toLocaleLowerCase()
  );
  if (!sheetName) return `Sheet “${requestedSheet}” does not exist in this workbook.`;
  const start = parseCellRef(`${match[3]}${match[4]}`);
  const end = parseCellRef(`${match[5] ?? match[3]}${match[6] ?? match[4]}`);
  if (
    !start || !end ||
    start.row < 1 || end.row < 1 ||
    start.row > EXCEL_MAX_ROW || end.row > EXCEL_MAX_ROW ||
    start.column > EXCEL_MAX_COLUMN || end.column > EXCEL_MAX_COLUMN
  ) {
    return `“${input.trim()}” is outside Excel's worksheet limits.`;
  }
  return {
    sheetName,
    rect: {
      minRow: Math.min(start.row, end.row),
      maxRow: Math.max(start.row, end.row),
      minCol: Math.min(start.column, end.column),
      maxCol: Math.max(start.column, end.column),
    },
  };
}

/**
 * Resolve Excel's data-range/location-range mapping. A single destination
 * receives one one-dimensional source. A vertical destination range maps
 * source rows; a horizontal destination range maps source columns. The
 * result is already split into the one-series objects the durable chart
 * operation accepts, so the caller can apply every sparkline atomically.
 */
export function sparklinePlacements(
  dataInput: string,
  locationInput: string,
  activeSheet: string,
  sheetNames: string[]
): SparklinePlacementResult {
  const data = parseDialogRange(dataInput, activeSheet, sheetNames);
  if (typeof data === 'string') return { ok: false, error: `Data range: ${data}` };
  const location = parseDialogRange(locationInput, activeSheet, sheetNames);
  if (typeof location === 'string') return { ok: false, error: `Location range: ${location}` };
  if (location.sheetName !== activeSheet) {
    return { ok: false, error: 'Sparkline locations must be on the active sheet.' };
  }

  const dataRows = data.rect.maxRow - data.rect.minRow + 1;
  const dataCols = data.rect.maxCol - data.rect.minCol + 1;
  const locationRows = location.rect.maxRow - location.rect.minRow + 1;
  const locationCols = location.rect.maxCol - location.rect.minCol + 1;
  const locationCount = locationRows * locationCols;
  if (locationCount > SPARKLINE_MAX_LOCATIONS) {
    return {
      ok: false,
      error: `Create at most ${SPARKLINE_MAX_LOCATIONS} sparklines at a time.`,
    };
  }
  if (locationRows > 1 && locationCols > 1) {
    return { ok: false, error: 'The location range must be one row or one column.' };
  }

  if (locationCount === 1) {
    if (dataRows > 1 && dataCols > 1) {
      return {
        ok: false,
        error: 'One sparkline needs a data range that is one row or one column.',
      };
    }
    return {
      ok: true,
      placements: [{
        anchorCell: refFromPos({ row: location.rect.minRow, col: location.rect.minCol }),
        values: absoluteRange(data.sheetName, data.rect),
      }],
    };
  }

  if (locationCols === 1 && locationRows === dataRows) {
    return {
      ok: true,
      placements: Array.from({ length: locationRows }, (_, index) => ({
        anchorCell: refFromPos({ row: location.rect.minRow + index, col: location.rect.minCol }),
        values: absoluteRange(data.sheetName, {
          minRow: data.rect.minRow + index,
          maxRow: data.rect.minRow + index,
          minCol: data.rect.minCol,
          maxCol: data.rect.maxCol,
        }),
      })),
    };
  }

  if (locationRows === 1 && locationCols === dataCols) {
    return {
      ok: true,
      placements: Array.from({ length: locationCols }, (_, index) => ({
        anchorCell: refFromPos({ row: location.rect.minRow, col: location.rect.minCol + index }),
        values: absoluteRange(data.sheetName, {
          minRow: data.rect.minRow,
          maxRow: data.rect.maxRow,
          minCol: data.rect.minCol + index,
          maxCol: data.rect.minCol + index,
        }),
      })),
    };
  }

  return {
    ok: false,
    error: locationCols === 1
      ? `Choose ${dataRows} destination cells to create one sparkline per data row.`
      : `Choose ${dataCols} destination cells to create one sparkline per data column.`,
  };
}

export function sparklineSpec(values: string, options: SparklineOptions): SpreadsheetChartSpec {
  return {
    kind: 'line',
    placement: 'cell',
    sparkline: {
      kind: options.kind,
      markers: options.markers,
      high_point: options.highPoint,
      low_point: options.lowPoint,
      first_point: options.firstPoint,
      last_point: options.lastPoint,
      negative_points: options.negativePoints,
      axis: options.axis,
    },
    series: [{ values, color: options.color }],
    legend: 'none',
    style: { gridlines: false },
  };
}

/** Suggested placement: one cell for a 1D source, one right-hand cell per row for a table. */
export function defaultSparklineLocation(rect: GridRect): string {
  const rows = rect.maxRow - rect.minRow + 1;
  const cols = rect.maxCol - rect.minCol + 1;
  const start = refFromPos({ row: rect.minRow, col: rect.maxCol + 1 });
  if (rows === 1 || cols === 1) return start;
  return `${start}:${refFromPos({ row: rect.maxRow, col: rect.maxCol + 1 })}`;
}

export function sparklineDialogValueForChart(chart: SpreadsheetChartState): SparklineDialogValue {
  const options = chart.spec.sparkline;
  return {
    dataRange: chart.spec.series[0]?.values ?? '',
    locationRange: chart.anchorCell.replace(/\$/g, ''),
    kind: options?.kind ?? 'line',
    color: chart.spec.series[0]?.color ?? chart.spec.style?.palette?.[0] ?? DEFAULT_SPARKLINE_COLOR,
    markers: options?.markers ?? false,
    highPoint: options?.high_point ?? false,
    lowPoint: options?.low_point ?? false,
    firstPoint: options?.first_point ?? false,
    lastPoint: options?.last_point ?? false,
    negativePoints: options?.negative_points ?? false,
    axis: options?.axis ?? false,
  };
}
