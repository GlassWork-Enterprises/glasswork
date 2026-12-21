/**
 * Viewport mechanics shared by GlassWork's paged readers (PDF and DOCX):
 * zoom and view modes, rotation, and the page box a scale and rotation
 * give. Format-free on purpose: it knows a page only by its size in
 * points, never PDF geometry, DOCX structure or spreadsheet semantics.
 */
export type PagedZoomMode = 'custom' | 'fit_width' | 'fit_page';
export type PagedViewMode = 'continuous' | 'single_page';

export interface PagedPageDescriptor {
  widthPoints: number;
  heightPoints: number;
}

export interface ViewportSize {
  width: number;
  height: number;
}

export interface PageSize {
  width: number;
  height: number;
}

export interface PositionedBox {
  leftPercent: number;
  topPercent: number;
  widthPercent: number;
  heightPercent: number;
}

export function normalizedRotation(degrees: number): 0 | 90 | 180 | 270 {
  const normalized = ((Math.round(degrees / 90) * 90) % 360 + 360) % 360;
  return normalized as 0 | 90 | 180 | 270;
}

export function rotatedPageSize(
  page: PagedPageDescriptor,
  rotationDegrees: number,
  scale = 1
): PageSize {
  const rotation = normalizedRotation(rotationDegrees);
  const sideways = rotation === 90 || rotation === 270;
  return {
    width: (sideways ? page.heightPoints : page.widthPoints) * scale,
    height: (sideways ? page.widthPoints : page.heightPoints) * scale,
  };
}

export function pagedSurfaceScale(args: {
  page: PagedPageDescriptor;
  rotationDegrees: number;
  mode: PagedZoomMode;
  customScale: number;
  viewport: ViewportSize;
  horizontalPadding?: number;
  verticalPadding?: number;
}): number {
  if (args.mode === 'custom') return clampScale(args.customScale);
  const unscaled = rotatedPageSize(args.page, args.rotationDegrees);
  const availableWidth = Math.max(120, args.viewport.width - (args.horizontalPadding ?? 48));
  const widthScale = availableWidth / Math.max(1, unscaled.width);
  if (args.mode === 'fit_width') return clampScale(widthScale);
  const availableHeight = Math.max(120, args.viewport.height - (args.verticalPadding ?? 48));
  return clampScale(Math.min(widthScale, availableHeight / Math.max(1, unscaled.height)));
}

export function clampScale(scale: number): number {
  return Math.min(4, Math.max(0.25, scale));
}
