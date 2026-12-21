import { useEffect, useMemo, useState } from 'react';
import type { SpreadsheetChartState } from '@/lib/ipc/spreadsheet';
import { api } from '@/lib/tauri';
import {
  sparklineBars,
  sparklinePointCoordinates,
  sparklineZeroY,
  type SparklinePoint,
} from '@/lib/spreadsheetSparkline';
import {
  CHART_DEFAULT_PALETTE,
  numericCellValue,
  resolveChartData,
} from './spreadsheetChartVega';

export function SpreadsheetSparkline({
  modelId,
  chart,
  sheetNames,
  dataVersion,
}: {
  modelId: string;
  chart: SpreadsheetChartState;
  sheetNames: string[];
  dataVersion: number;
}) {
  const [values, setValues] = useState<number[]>([]);
  const range = chart.spec.series[0]?.values;
  const sheetsKey = sheetNames.join('|');

  useEffect(() => {
    let cancelled = false;
    if (!range) {
      setValues([]);
      return () => { cancelled = true; };
    }
    void resolveChartData(
      modelId,
      sheetNames,
      [range],
      api.spreadsheetGridFetchRange
    ).then((resolved) => {
      if (cancelled) return;
      setValues((resolved[range] ?? []).flatMap((cell) => {
        const value = numericCellValue(cell);
        return value === null ? [] : [value];
      }));
    }).catch(() => {
      if (!cancelled) setValues([]);
    });
    return () => { cancelled = true; };
    // sheetsKey is the stable dependency; the array itself is rebuilt by
    // the grid as authoritative sheet state arrives.
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [dataVersion, modelId, range, sheetsKey]);

  const options = chart.spec.sparkline;
  const kind = options?.kind ?? 'line';
  const linePoints = useMemo(
    () => sparklinePointCoordinates(values, 100, 28, 3, options?.axis ?? false),
    [options?.axis, values]
  );
  const columns = useMemo(
    () => kind === 'line' ? null : sparklineBars(values, kind),
    [kind, values]
  );
  if (linePoints.length === 0) return null;
  const color = chart.spec.series[0]?.color
    ?? chart.spec.style?.palette?.[0]
    ?? CHART_DEFAULT_PALETTE[0];
  const markerIndexes = sparklineMarkerIndexes(values, options);
  const minimum = Math.min(...values);
  const maximum = Math.max(...values);
  const axisY = options?.axis
    ? (kind === 'line' ? sparklineZeroY(values) : columns?.zeroY ?? 14)
    : null;

  return (
    <svg
      data-testid="spreadsheet-sparkline"
      data-spreadsheet-chart={chart.id}
      data-sparkline-kind={kind}
      aria-label="Cell sparkline"
      className="pointer-events-none absolute inset-0 z-[5] h-full w-full p-0.5"
      viewBox="0 0 100 28"
      preserveAspectRatio="none"
    >
      {axisY !== null && (
        <line
          x1="2"
          x2="98"
          y1={axisY}
          y2={axisY}
          stroke="#6B7D9F"
          strokeWidth="0.75"
          vectorEffect="non-scaling-stroke"
        />
      )}
      {kind === 'line' ? (
        <>
          <polyline
            points={linePoints.map(({ x, y }) => `${x},${y}`).join(' ')}
            fill="none"
            stroke={color}
            strokeWidth="2"
            strokeLinecap="round"
            strokeLinejoin="round"
            vectorEffect="non-scaling-stroke"
          />
          {linePoints
            .filter(({ index }) => markerIndexes.has(index))
            .map((point) => (
              <circle
                key={point.index}
                cx={point.x}
                cy={point.y}
                r="2.2"
                fill={sparklinePointColor(point, values.length, minimum, maximum, options, color)}
                vectorEffect="non-scaling-stroke"
              />
            ))}
        </>
      ) : (
        columns?.bars.map((bar) => (
          <rect
            key={bar.index}
            x={bar.x}
            y={bar.y}
            width={bar.width}
            height={bar.height}
            rx="0.5"
            fill={markerIndexes.has(bar.index)
              ? sparklinePointColor(bar, values.length, minimum, maximum, options, color)
              : color}
          />
        ))
      )}
    </svg>
  );
}

function sparklineMarkerIndexes(
  values: number[],
  options: SpreadsheetChartState['spec']['sparkline']
): Set<number> {
  const indexes = new Set<number>();
  if (values.length === 0) return indexes;
  if (options?.markers) values.forEach((_, index) => indexes.add(index));
  const maximum = Math.max(...values);
  const minimum = Math.min(...values);
  values.forEach((value, index) => {
    if (options?.high_point && value === maximum) indexes.add(index);
    if (options?.low_point && value === minimum) indexes.add(index);
    if (options?.negative_points && value < 0) indexes.add(index);
  });
  if (options?.first_point) indexes.add(0);
  if (options?.last_point) indexes.add(values.length - 1);
  return indexes;
}

function sparklinePointColor(
  point: SparklinePoint,
  valueCount: number,
  minimum: number,
  maximum: number,
  options: SpreadsheetChartState['spec']['sparkline'],
  baseColor: string
): string {
  if (options?.negative_points && point.value < 0) return '#C94C4C';
  if (options?.high_point && point.value === maximum) return '#2E8B57';
  if (options?.low_point && point.value === minimum) return '#C98A2E';
  if (options?.first_point && point.index === 0) return '#6CA5F7';
  if (options?.last_point && point.index === valueCount - 1) return '#6CA5F7';
  return baseColor;
}
