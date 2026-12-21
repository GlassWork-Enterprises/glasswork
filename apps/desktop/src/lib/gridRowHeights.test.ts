import { describe, expect, it } from 'vitest';
import {
  clampRowHeight,
  draggedRowHeight,
  ENGINE_DEFAULT_ROW_HEIGHT,
  MAX_ROW_HEIGHT,
  MIN_ROW_HEIGHT,
  MODEL_DEFAULT_ROW_HEIGHT,
} from './gridRowHeights';

describe('clampRowHeight', () => {
  it('rounds to whole pixels inside the bounds', () => {
    expect(clampRowHeight(50.4)).toBe(50);
    expect(clampRowHeight(50.6)).toBe(51);
  });

  it('clamps to the resize bounds', () => {
    expect(clampRowHeight(2)).toBe(MIN_ROW_HEIGHT);
    expect(clampRowHeight(10_000)).toBe(MAX_ROW_HEIGHT);
  });

  it('falls back to the default for non-finite input', () => {
    expect(clampRowHeight(Number.NaN)).toBe(MODEL_DEFAULT_ROW_HEIGHT);
    expect(clampRowHeight(Number.POSITIVE_INFINITY)).toBe(MODEL_DEFAULT_ROW_HEIGHT);
  });
});

describe('draggedRowHeight', () => {
  it('passes ordinary heights through the clamp untouched', () => {
    expect(draggedRowHeight(66)).toBe(66);
    expect(draggedRowHeight(2)).toBe(MIN_ROW_HEIGHT);
    expect(draggedRowHeight(10_000)).toBe(MAX_ROW_HEIGHT);
  });

  it('nudges anything that rounds to the engine-default sentinel to 28.5', () => {
    expect(draggedRowHeight(ENGINE_DEFAULT_ROW_HEIGHT)).toBe(ENGINE_DEFAULT_ROW_HEIGHT + 0.5);
    // Boundary: 27.5 rounds up to 28 (nudged); 28.5 rounds up to 29 (kept).
    expect(draggedRowHeight(27.5)).toBe(ENGINE_DEFAULT_ROW_HEIGHT + 0.5);
    expect(draggedRowHeight(28.49)).toBe(ENGINE_DEFAULT_ROW_HEIGHT + 0.5);
    expect(draggedRowHeight(28.5)).toBe(29);
    expect(draggedRowHeight(27.49)).toBe(27);
  });
});

describe('reset-to-default contract', () => {
  it('the engine default lies inside the resize bounds so a reset op always validates', () => {
    expect(clampRowHeight(ENGINE_DEFAULT_ROW_HEIGHT)).toBe(ENGINE_DEFAULT_ROW_HEIGHT);
  });
});
