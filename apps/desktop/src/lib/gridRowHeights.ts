// Row-height math for the model-backed spreadsheet grid.
//
// Heights travel through the op ledger in CSS pixels (the engine's unit),
// so the grid renders persisted heights without conversion. Rows without a
// persisted height render at MODEL_DEFAULT_ROW_HEIGHT.

/** Default row height in px — matches the min-h-9 cells of the fallback grids. */
export const MODEL_DEFAULT_ROW_HEIGHT = 36;

/**
 * The ENGINE's default row height in px (IronCalc DEFAULT_ROW_HEIGHT,
 * ironcalc_base/src/constants.rs). Sending `set_row_height` with exactly
 * this value clears the row's custom-height entry in the engine
 * (calc/ironcalc_engine.rs), so the event carries a null delta and the
 * grid falls back to its own default — that is how "reset to default"
 * travels through the op ledger without a dedicated op.
 */
export const ENGINE_DEFAULT_ROW_HEIGHT = 28;

/** Resize bounds: shorter clips to nothing, taller is a mistake. */
export const MIN_ROW_HEIGHT = 20;
export const MAX_ROW_HEIGHT = 400;

export function clampRowHeight(px: number): number {
  if (!Number.isFinite(px)) return MODEL_DEFAULT_ROW_HEIGHT;
  return Math.min(MAX_ROW_HEIGHT, Math.max(MIN_ROW_HEIGHT, Math.round(px)));
}

/**
 * Height for a drag COMMIT. 28px is the engine-default sentinel (see
 * ENGINE_DEFAULT_ROW_HEIGHT above): committing exactly 28 clears the
 * custom-height entry, so a drag landing there would render at the 36px grid
 * default — the row visibly jumps. Nudge such commits half a pixel taller:
 * visually identical, but persisted. Double-click remains the intentional
 * reset path that sends the bare sentinel.
 */
export function draggedRowHeight(px: number): number {
  const height = clampRowHeight(px);
  return height === ENGINE_DEFAULT_ROW_HEIGHT ? ENGINE_DEFAULT_ROW_HEIGHT + 0.5 : height;
}
