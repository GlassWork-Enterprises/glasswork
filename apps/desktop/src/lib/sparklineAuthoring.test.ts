import { describe, expect, it } from 'vitest';
import {
  DEFAULT_SPARKLINE_OPTIONS,
  defaultSparklineLocation,
  sparklinePlacements,
  sparklineSpec,
} from './sparklineAuthoring';

describe('sparkline authoring', () => {
  it('maps one row or column into one cell with an absolute durable range', () => {
    expect(sparklinePlacements('B2:B4', 'C2', 'Sheet1', ['Sheet1'])).toEqual({
      ok: true,
      placements: [{ anchorCell: 'C2', values: 'Sheet1!$B$2:$B$4' }],
    });
    expect(sparklinePlacements("'Owner''s View'!C4:E4", 'F4', "Owner's View", ["Owner's View"])).toEqual({
      ok: true,
      placements: [{ anchorCell: 'F4', values: "'Owner''s View'!$C$4:$E$4" }],
    });
  });

  it('maps a table by row into a vertical destination range', () => {
    expect(sparklinePlacements('B2:D4', 'E2:E4', 'Sheet1', ['Sheet1'])).toEqual({
      ok: true,
      placements: [
        { anchorCell: 'E2', values: 'Sheet1!$B$2:$D$2' },
        { anchorCell: 'E3', values: 'Sheet1!$B$3:$D$3' },
        { anchorCell: 'E4', values: 'Sheet1!$B$4:$D$4' },
      ],
    });
  });

  it('maps a table by column into a horizontal destination range', () => {
    expect(sparklinePlacements('B2:D4', 'B6:D6', 'Sheet1', ['Sheet1'])).toEqual({
      ok: true,
      placements: [
        { anchorCell: 'B6', values: 'Sheet1!$B$2:$B$4' },
        { anchorCell: 'C6', values: 'Sheet1!$C$2:$C$4' },
        { anchorCell: 'D6', values: 'Sheet1!$D$2:$D$4' },
      ],
    });
  });

  it('names mismatched and cross-sheet location errors', () => {
    expect(sparklinePlacements('B2:D4', 'E2:E3', 'Sheet1', ['Sheet1'])).toEqual({
      ok: false,
      error: 'Choose 3 destination cells to create one sparkline per data row.',
    });
    expect(sparklinePlacements('B2:B4', 'Other!C2', 'Sheet1', ['Sheet1', 'Other'])).toEqual({
      ok: false,
      error: 'Sparkline locations must be on the active sheet.',
    });
  });

  it('suggests a single destination for 1D data and a row-mapped range for tables', () => {
    expect(defaultSparklineLocation({ minRow: 2, maxRow: 4, minCol: 1, maxCol: 1 })).toBe('C2');
    expect(defaultSparklineLocation({ minRow: 2, maxRow: 4, minCol: 1, maxCol: 3 })).toBe('E2:E4');
  });

  it('builds one explicit shared spec for rendering and native XLSX export', () => {
    expect(sparklineSpec('Sheet1!$B$2:$D$2', {
      ...DEFAULT_SPARKLINE_OPTIONS,
      kind: 'win_loss',
      highPoint: true,
      negativePoints: true,
      axis: true,
    })).toMatchObject({
      kind: 'line',
      placement: 'cell',
      sparkline: {
        kind: 'win_loss',
        high_point: true,
        negative_points: true,
        axis: true,
      },
      series: [{ values: 'Sheet1!$B$2:$D$2', color: '#1F4E79' }],
    });
  });
});
