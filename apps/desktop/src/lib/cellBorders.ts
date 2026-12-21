/**
 * Explicit cell-border rendering (Track D `st.bd`) for the model grid.
 * Grid cells paint only their own bottom/right sheet hairlines (`border-b
 * border-r`), and an explicit edge is a 1-3px inline border drawn INSIDE
 * its cell — so every shared edge between two cells has two potential
 * painters, and letting both paint doubles the line: 'All borders'
 * interior lines read as 2px (two adjacent 1px insets), and an explicit
 * top/left edge stacks beside the neighbor's hairline. `resolveCellBorders`
 * picks exactly one painter per shared edge:
 *
 * - A styled shared edge belongs to the bottom/right owner: a cell's
 *   inline `t`/`l` yields when the neighbor above/left carries `b`/`r`
 *   (that neighbor already paints the shared line).
 * - A cell with a styled `t`/`l` edge and an UNstyled neighbor paints the
 *   edge itself, and the neighbor suppresses its hairline on that side
 *   (`'none'`) so the explicit line does not gain a hairline seam.
 */

import type { SpreadsheetCellBorderEdge, SpreadsheetCellBorders } from '@/lib/ipc/spreadsheet';
/**
 * CSS shorthand for one explicit border edge (st.bd.*). Widths follow the
 * banker vocabulary (thin 1px, medium 2px, thick/double 3px — CSS `double`
 * needs at least 3px to render both strokes).
 */
export function borderEdgeCss(edge: SpreadsheetCellBorderEdge): string {
  const width = edge.s === 'medium' ? '2px' : edge.s === 'thick' || edge.s === 'double' ? '3px' : '1px';
  return `${width} ${edge.s === 'double' ? 'double' : 'solid'} ${edge.c}`;
}

/**
 * Explicit borders (`st.bd`) of the four adjacent cells. Undefined means
 * unstyled — or off-grid / not yet cached, which safely falls back to
 * this cell painting its own edges.
 */
export interface NeighborBorders {
  above?: SpreadsheetCellBorders;
  below?: SpreadsheetCellBorders;
  left?: SpreadsheetCellBorders;
  right?: SpreadsheetCellBorders;
}

/**
 * Inline border CSS for one cell. A string value is a border shorthand
 * that replaces the sheet hairline on that edge; `'none'` suppresses the
 * cell's own hairline because the neighbor paints the shared edge; an
 * absent field leaves the default hairline classes alone.
 */
export interface ResolvedCellBorders {
  top?: string;
  bottom?: string;
  left?: string;
  right?: string;
}

/** Resolve one cell's inline borders so every shared edge paints exactly once. */
export function resolveCellBorders(
  bd: SpreadsheetCellBorders | undefined,
  neighbors: NeighborBorders
): ResolvedCellBorders {
  const resolved: ResolvedCellBorders = {};
  if (bd?.t && !neighbors.above?.b) resolved.top = borderEdgeCss(bd.t);
  if (bd?.l && !neighbors.left?.r) resolved.left = borderEdgeCss(bd.l);
  if (bd?.b) resolved.bottom = borderEdgeCss(bd.b);
  else if (neighbors.below?.t) resolved.bottom = 'none';
  if (bd?.r) resolved.right = borderEdgeCss(bd.r);
  else if (neighbors.right?.l) resolved.right = 'none';
  return resolved;
}
