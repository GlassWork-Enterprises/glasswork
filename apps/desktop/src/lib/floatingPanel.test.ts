import { describe, expect, it } from 'vitest';
import {
  clampFloatingPanelPixels,
  clampFloatingPanelSize,
  floatingPanelPixels,
  normalizedPanelPosition,
  resizeFloatingPanel,
} from './floatingPanel';

describe('floatingPanel', () => {
  it('maps normalized corners and center inside the container margin', () => {
    const container = { width: 1_000, height: 700 };
    const panel = { width: 400, height: 300 };

    expect(floatingPanelPixels(container, panel, { x: 0, y: 0 })).toEqual({ left: 8, top: 8 });
    expect(floatingPanelPixels(container, panel, { x: 1, y: 1 })).toEqual({ left: 592, top: 392 });
    expect(floatingPanelPixels(container, panel, { x: 0.5, y: 0.5 })).toEqual({ left: 300, top: 200 });
  });

  it('clamps dragged pixels and converts them back to normalized coordinates', () => {
    const container = { width: 900, height: 600 };
    const panel = { width: 500, height: 350 };
    const pixels = clampFloatingPanelPixels(container, panel, { left: -200, top: 900 });

    expect(pixels).toEqual({ left: 8, top: 242 });
    expect(normalizedPanelPosition(container, panel, pixels)).toEqual({ x: 0, y: 1 });
  });

  it('centers a panel when the surface leaves no travel on an axis', () => {
    expect(
      floatingPanelPixels(
        { width: 400, height: 300 },
        { width: 400, height: 280 },
        { x: 1, y: 0 },
      ),
    ).toEqual({ left: 0, top: 8 });
  });

  it('clamps a preferred size to both minimums and the owning surface', () => {
    expect(
      clampFloatingPanelSize(
        { width: 1_000, height: 700 },
        { width: 1_400, height: 100 },
        { width: 480, height: 360 },
      ),
    ).toEqual({ width: 984, height: 360 });
  });

  it('resizes corners without moving the opposite corner outside the surface', () => {
    const container = { width: 1_000, height: 700 };
    const minimum = { width: 480, height: 360 };
    const start = { left: 250, top: 160, width: 600, height: 420 };

    expect(resizeFloatingPanel(container, start, 'nw', { x: -500, y: -500 }, minimum)).toEqual({
      left: 8,
      top: 8,
      width: 842,
      height: 572,
    });
    expect(resizeFloatingPanel(container, start, 'se', { x: 500, y: 500 }, minimum)).toEqual({
      left: 250,
      top: 160,
      width: 742,
      height: 532,
    });
  });

  it('enforces the minimum size when an edge is dragged inward', () => {
    expect(
      resizeFloatingPanel(
        { width: 1_000, height: 700 },
        { left: 200, top: 100, width: 700, height: 500 },
        'w',
        { x: 600, y: 0 },
        { width: 480, height: 360 },
      ),
    ).toEqual({ left: 420, top: 100, width: 480, height: 500 });
  });
});
