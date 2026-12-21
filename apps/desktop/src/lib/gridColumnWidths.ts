// Column-width math for the model-backed spreadsheet grid.
//
// Widths travel through the op ledger in CSS pixels (the engine's unit),
// so the grid renders persisted widths without conversion. Columns without
// a persisted width render at MODEL_DEFAULT_COL_WIDTH.

/** Default column width in px — matches the 132px template of the fallback grids. */
export const MODEL_DEFAULT_COL_WIDTH = 132;

/** Resize bounds: narrower is unusable as a drop target; very wide columns
 * remain useful for long notes and imported document-like spreadsheet data. */
export const MIN_COL_WIDTH = 40;
export const MAX_COL_WIDTH = 1800;

export function clampColumnWidth(px: number): number {
  if (!Number.isFinite(px)) return MODEL_DEFAULT_COL_WIDTH;
  return Math.min(MAX_COL_WIDTH, Math.max(MIN_COL_WIDTH, Math.round(px)));
}

/**
 * Autofit width from the widest CACHED cell's character count. An
 * approximation, not a text measurement: model cells render as 12px
 * monospace (`font-mono text-xs`, ~7.2px per glyph) inside `px-3` padding
 * (24px) plus a 1px border — good enough for a double-click fit, and it
 * never depends on which rows happen to be scrolled into view beyond the
 * window cache.
 */
export function autofitColumnWidth(maxChars: number): number {
  if (maxChars <= 0) return MODEL_DEFAULT_COL_WIDTH;
  return clampColumnWidth(Math.ceil(maxChars * 7.2) + 26);
}
