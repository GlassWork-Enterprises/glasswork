/**
 * Scale a one-dimensional numeric series into an SVG polyline that fits a
 * spreadsheet cell. The renderer deliberately owns no workbook behavior;
 * the durable chart spec and range resolver remain the single data model.
 */
export function sparklinePolylinePoints(
  values: number[],
  width = 100,
  height = 28,
  padding = 3,
  includeZero = false
): string {
  return sparklinePointCoordinates(values, width, height, padding, includeZero)
    .map(({ x, y }) => `${Number(x.toFixed(3))},${Number(y.toFixed(3))}`)
    .join(' ');
}

export interface SparklinePoint {
  index: number;
  value: number;
  x: number;
  y: number;
}

export function sparklinePointCoordinates(
  values: number[],
  width = 100,
  height = 28,
  padding = 3,
  includeZero = false
): SparklinePoint[] {
  if (values.length === 0) return [];
  const minimum = Math.min(...values, ...(includeZero ? [0] : []));
  const maximum = Math.max(...values, ...(includeZero ? [0] : []));
  const span = maximum - minimum;
  const usableWidth = Math.max(0, width - padding * 2);
  const usableHeight = Math.max(0, height - padding * 2);
  return values
    .map((value, index) => {
      const x = values.length === 1
        ? width / 2
        : padding + (index / (values.length - 1)) * usableWidth;
      const y = span === 0
        ? height / 2
        : padding + ((maximum - value) / span) * usableHeight;
      return { index, value, x, y };
    });
}

export interface SparklineBar extends SparklinePoint {
  width: number;
  height: number;
}

export function sparklineZeroY(
  values: number[],
  height = 28,
  padding = 3
): number {
  const minimum = Math.min(...values, 0);
  const maximum = Math.max(...values, 0);
  const span = maximum - minimum;
  return span === 0
    ? height / 2
    : padding + (maximum / span) * Math.max(0, height - padding * 2);
}

/** Column and Win/Loss geometry around a visible zero baseline. */
export function sparklineBars(
  values: number[],
  kind: 'column' | 'win_loss',
  width = 100,
  height = 28,
  padding = 3
): { bars: SparklineBar[]; zeroY: number } {
  if (values.length === 0) return { bars: [], zeroY: height / 2 };
  const points = sparklinePointCoordinates(values, width, height, padding, true);
  const zeroY = kind === 'win_loss' ? height / 2 : sparklineZeroY(values, height, padding);
  const slotWidth = Math.max(1, (width - padding * 2) / values.length);
  const barWidth = Math.max(1, Math.min(12, slotWidth * 0.66));
  return {
    zeroY,
    bars: points.map((point) => {
      if (point.value === 0) {
        return {
          ...point,
          x: padding + point.index * slotWidth + (slotWidth - barWidth) / 2,
          y: zeroY,
          width: barWidth,
          height: 0,
        };
      }
      const winLossY = point.value >= 0 ? padding : zeroY;
      const winLossHeight = Math.max(1, height / 2 - padding);
      const y = kind === 'win_loss'
        ? (point.value >= 0 ? winLossY : zeroY)
        : Math.min(point.y, zeroY);
      const barHeight = kind === 'win_loss'
        ? winLossHeight
        : Math.max(1, Math.abs(zeroY - point.y));
      return {
        ...point,
        x: padding + point.index * slotWidth + (slotWidth - barWidth) / 2,
        y,
        width: barWidth,
        height: barHeight,
      };
    }),
  };
}
