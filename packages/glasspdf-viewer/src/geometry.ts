import type { PdfPageDescriptor } from '@glasswork/glasspdf/types';
import { normalizedRotation, type PositionedBox } from '@glasswork/paged-surface';

/** A rect in PDF points, bottom-left origin: [x0, y0, x1, y1], in the
 *  page's own (unrotated) user space. The frame of `PdfTextSpan.bbox`,
 *  `PdfLink.bbox`, `PdfAnnotationInfo.rect` and every rect an edit takes. */
export type PdfRect = readonly [number, number, number, number];

/** What the geometry needs of a page: its displayed size in points (the
 *  size its render has; PDFium reports a `/Rotate` 90 or 270 page's width
 *  and height swapped) and that intrinsic `/Rotate`. */
export type PdfPageFrame = Pick<PdfPageDescriptor, 'widthPoints' | 'heightPoints' | 'intrinsicRotationDegrees'>;

/** A quarter-turn view rotation, as `normalizedRotation` returns it. */
export type PdfViewRotation = 0 | 90 | 180 | 270;

/** A user-space point (bottom-left origin) in the displayed page's
 *  top-left frame, in points. `/Rotate` turns the page clockwise, so a
 *  90-degree page shows user-space y across and x down. Assumes the page
 *  box starts at the origin, as the reader always has. */
function toDisplay(x: number, y: number, page: PdfPageFrame): [number, number] {
  const width = page.widthPoints;
  const height = page.heightPoints;
  switch (normalizedRotation(page.intrinsicRotationDegrees)) {
    case 0: return [x, height - y];
    case 90: return [y, x];
    case 180: return [width - x, y];
    case 270: return [width - y, height - x];
  }
}

/** The inverse of `toDisplay`. */
function fromDisplay(left: number, top: number, page: PdfPageFrame): [number, number] {
  const width = page.widthPoints;
  const height = page.heightPoints;
  switch (normalizedRotation(page.intrinsicRotationDegrees)) {
    case 0: return [left, height - top];
    case 90: return [top, left];
    case 180: return [width - left, top];
    case 270: return [height - top, width - left];
  }
}

/** A user-space PDF rect as top-left CSS percentages of the displayed
 *  page (the page's render, before any view rotation). Either corner
 *  order is accepted. */
export function positionPdfBox(bbox: PdfRect, page: PdfPageFrame): PositionedBox {
  const [x0, y0, x1, y1] = bbox;
  const [ax, ay] = toDisplay(x0, y0, page);
  const [bx, by] = toDisplay(x1, y1, page);
  const left = Math.min(ax, bx);
  const top = Math.min(ay, by);
  return {
    leftPercent: (left / page.widthPoints) * 100,
    topPercent: (top / page.heightPoints) * 100,
    widthPercent: ((Math.max(ax, bx) - left) / page.widthPoints) * 100,
    heightPercent: ((Math.max(ay, by) - top) / page.heightPoints) * 100,
  };
}

/** The CSS a transparent, selectable text span needs, over its
 *  `positionPdfBox` box, for its text to run where the page shows the run.
 *  `fontSize` is the run's user-space height at `scale` CSS px per point:
 *  the glyph height on every `/Rotate`, so the text stays on its own run
 *  instead of spilling over its neighbours and taking their pointer events.
 *  A `/Rotate` 90 or 270 page writes the text down the box, and 180 or 270
 *  turn it half a turn, so a drag along the glyphs selects from the run's
 *  first character. Assumes the run is horizontal in user space, as the
 *  core's text spans are. */
export interface PdfTextSpanStyle {
  fontSize: string;
  writingMode: 'horizontal-tb' | 'vertical-rl';
  transform: 'none' | 'rotate(180deg)';
}

export function textSpanStyle(bbox: PdfRect, page: PdfPageFrame, scale: number): PdfTextSpanStyle {
  const rotation = normalizedRotation(page.intrinsicRotationDegrees);
  return {
    fontSize: `${Math.max(1, Math.abs(bbox[3] - bbox[1]) * scale)}px`,
    writingMode: rotation === 90 || rotation === 270 ? 'vertical-rl' : 'horizontal-tb',
    transform: rotation === 180 || rotation === 270 ? 'rotate(180deg)' : 'none',
  };
}

/** The inverse of `positionPdfBox` for a pointer: a client point back into
 *  user-space PDF points (bottom-left origin), or null when it lands
 *  outside the page.
 *
 *  `pageBox` is the client rect of the element holding the page, sized to
 *  the view-rotated page (`rotatedPageSize`). The displayed page
 *  (`widthPoints` x `heightPoints` at `scale` CSS px per point) is centered
 *  in it and CSS-rotated clockwise by `rotation`, which this unwinds. */
export function pdfPointFromClient(
  client: { clientX: number; clientY: number },
  pageBox: { left: number; top: number; width: number; height: number },
  page: PdfPageFrame,
  scale: number,
  rotation: PdfViewRotation,
): [number, number] | null {
  const dx = client.clientX - pageBox.left - pageBox.width / 2;
  const dy = client.clientY - pageBox.top - pageBox.height / 2;
  // Undo the CSS rotate(): rotate by -θ in screen space, where y grows down.
  const theta = (rotation * Math.PI) / 180;
  const cos = Math.cos(theta);
  const sin = Math.sin(theta);
  const baseWidth = page.widthPoints * scale;
  const baseHeight = page.heightPoints * scale;
  const fx = dx * cos + dy * sin + baseWidth / 2;
  const fy = -dx * sin + dy * cos + baseHeight / 2;
  if (fx < 0 || fy < 0 || fx > baseWidth || fy > baseHeight) return null;
  return fromDisplay(fx / scale, fy / scale, page);
}
