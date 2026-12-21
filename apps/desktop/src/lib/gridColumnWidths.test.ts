import { describe, expect, it } from 'vitest';
import {
  autofitColumnWidth,
  clampColumnWidth,
  MAX_COL_WIDTH,
  MIN_COL_WIDTH,
  MODEL_DEFAULT_COL_WIDTH,
} from './gridColumnWidths';

describe('clampColumnWidth', () => {
  it('rounds to whole pixels inside the bounds', () => {
    expect(clampColumnWidth(150.4)).toBe(150);
    expect(clampColumnWidth(150.6)).toBe(151);
  });

  it('clamps to the resize bounds', () => {
    expect(MAX_COL_WIDTH).toBe(1800);
    expect(clampColumnWidth(2)).toBe(MIN_COL_WIDTH);
    expect(clampColumnWidth(10_000)).toBe(MAX_COL_WIDTH);
  });

  it('falls back to the default for non-finite input', () => {
    expect(clampColumnWidth(Number.NaN)).toBe(MODEL_DEFAULT_COL_WIDTH);
    expect(clampColumnWidth(Number.POSITIVE_INFINITY)).toBe(MODEL_DEFAULT_COL_WIDTH);
  });
});

describe('autofitColumnWidth', () => {
  it('sizes from the character count of the widest cached cell', () => {
    // 10 chars * 7.2px + 26px chrome = 98.
    expect(autofitColumnWidth(10)).toBe(98);
    // ceil(7 * 7.2) = 51, + 26 = 77.
    expect(autofitColumnWidth(7)).toBe(77);
  });

  it('returns the default for an empty column', () => {
    expect(autofitColumnWidth(0)).toBe(MODEL_DEFAULT_COL_WIDTH);
    expect(autofitColumnWidth(-3)).toBe(MODEL_DEFAULT_COL_WIDTH);
  });

  it('clamps very short and very long content to the bounds', () => {
    expect(autofitColumnWidth(1)).toBe(MIN_COL_WIDTH);
    expect(autofitColumnWidth(500)).toBe(MAX_COL_WIDTH);
  });
});
