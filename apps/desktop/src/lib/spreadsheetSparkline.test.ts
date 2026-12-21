import { describe, expect, it } from 'vitest';
import { sparklineBars, sparklinePolylinePoints } from './spreadsheetSparkline';

describe('sparklinePolylinePoints', () => {
  it('scales a changing series into one cell-sized polyline', () => {
    expect(sparklinePolylinePoints([10, 20, 30], 100, 28, 3)).toBe('3,25 50,14 97,3');
  });

  it('centers constant and single-value series', () => {
    expect(sparklinePolylinePoints([4, 4], 100, 28, 3)).toBe('3,14 97,14');
    expect(sparklinePolylinePoints([4], 100, 28, 3)).toBe('50,14');
  });

  it('returns no path for no numeric data', () => {
    expect(sparklinePolylinePoints([])).toBe('');
  });

  it('leaves zero values empty in a win/loss sparkline', () => {
    const { bars, zeroY } = sparklineBars([4, 0, -2], 'win_loss');

    expect(zeroY).toBe(14);
    expect(bars[0]).toMatchObject({ y: 3, height: 11 });
    expect(bars[1]).toMatchObject({ y: 14, height: 0 });
    expect(bars[2]).toMatchObject({ y: 14, height: 11 });
  });
});
