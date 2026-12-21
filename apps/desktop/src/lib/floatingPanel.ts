export interface NormalizedPanelPosition {
  x: number;
  y: number;
}

export interface FloatingPanelSize {
  width: number;
  height: number;
}

export interface FloatingPanelPixels {
  left: number;
  top: number;
}

export interface FloatingPanelRect extends FloatingPanelPixels, FloatingPanelSize {}

export type FloatingPanelResizeEdge =
  | 'n'
  | 'ne'
  | 'e'
  | 'se'
  | 's'
  | 'sw'
  | 'w'
  | 'nw';

export const CENTERED_PANEL_POSITION: NormalizedPanelPosition = { x: 0.5, y: 0.5 };

function clamp(value: number, minimum: number, maximum: number): number {
  return Math.min(maximum, Math.max(minimum, value));
}

function travel(container: number, panel: number, margin: number): number {
  return Math.max(0, container - panel - margin * 2);
}

export function clampFloatingPanelSize(
  container: FloatingPanelSize,
  panel: FloatingPanelSize,
  minimum: FloatingPanelSize,
  margin = 8,
): FloatingPanelSize {
  const maxWidth = Math.max(0, container.width - margin * 2);
  const maxHeight = Math.max(0, container.height - margin * 2);
  return {
    width: clamp(panel.width, Math.min(minimum.width, maxWidth), maxWidth),
    height: clamp(panel.height, Math.min(minimum.height, maxHeight), maxHeight),
  };
}

/**
 * Converts a surface-independent normalized position to bounded pixels. The
 * same position can therefore move between differently sized app surfaces.
 */
export function floatingPanelPixels(
  container: FloatingPanelSize,
  panel: FloatingPanelSize,
  position: NormalizedPanelPosition,
  margin = 8,
): FloatingPanelPixels {
  const xTravel = travel(container.width, panel.width, margin);
  const yTravel = travel(container.height, panel.height, margin);
  return {
    left: xTravel === 0
      ? Math.max(0, (container.width - panel.width) / 2)
      : margin + clamp(position.x, 0, 1) * xTravel,
    top: yTravel === 0
      ? Math.max(0, (container.height - panel.height) / 2)
      : margin + clamp(position.y, 0, 1) * yTravel,
  };
}

export function clampFloatingPanelPixels(
  container: FloatingPanelSize,
  panel: FloatingPanelSize,
  pixels: FloatingPanelPixels,
  margin = 8,
): FloatingPanelPixels {
  const xTravel = travel(container.width, panel.width, margin);
  const yTravel = travel(container.height, panel.height, margin);
  return {
    left: xTravel === 0
      ? Math.max(0, (container.width - panel.width) / 2)
      : clamp(pixels.left, margin, margin + xTravel),
    top: yTravel === 0
      ? Math.max(0, (container.height - panel.height) / 2)
      : clamp(pixels.top, margin, margin + yTravel),
  };
}

export function normalizedPanelPosition(
  container: FloatingPanelSize,
  panel: FloatingPanelSize,
  pixels: FloatingPanelPixels,
  margin = 8,
): NormalizedPanelPosition {
  const bounded = clampFloatingPanelPixels(container, panel, pixels, margin);
  const xTravel = travel(container.width, panel.width, margin);
  const yTravel = travel(container.height, panel.height, margin);
  return {
    x: xTravel === 0 ? 0.5 : (bounded.left - margin) / xTravel,
    y: yTravel === 0 ? 0.5 : (bounded.top - margin) / yTravel,
  };
}

/** Resizes from one edge or corner while keeping the opposite edge anchored
 * and every side inside the panel's owning surface. */
export function resizeFloatingPanel(
  container: FloatingPanelSize,
  start: FloatingPanelRect,
  edge: FloatingPanelResizeEdge,
  delta: { x: number; y: number },
  minimum: FloatingPanelSize,
  margin = 8,
): FloatingPanelRect {
  const maxRight = Math.max(margin, container.width - margin);
  const maxBottom = Math.max(margin, container.height - margin);
  const minWidth = Math.min(minimum.width, Math.max(0, maxRight - margin));
  const minHeight = Math.min(minimum.height, Math.max(0, maxBottom - margin));
  const startRight = Math.min(maxRight, start.left + start.width);
  const startBottom = Math.min(maxBottom, start.top + start.height);

  let left = start.left;
  let top = start.top;
  let right = startRight;
  let bottom = startBottom;

  if (edge.includes('e')) {
    right = clamp(startRight + delta.x, start.left + minWidth, maxRight);
  } else if (edge.includes('w')) {
    left = clamp(start.left + delta.x, margin, startRight - minWidth);
  }

  if (edge.includes('s')) {
    bottom = clamp(startBottom + delta.y, start.top + minHeight, maxBottom);
  } else if (edge.includes('n')) {
    top = clamp(start.top + delta.y, margin, startBottom - minHeight);
  }

  return {
    left,
    top,
    width: Math.max(0, right - left),
    height: Math.max(0, bottom - top),
  };
}
