//! Region geometry: which rows and columns the render covers, where each
//! one sits in CSS pixels, and how much the canvas must shrink to stay
//! inside the image cap.
//!
//! Widths and heights come from the projection's COMPLETE `col_widths` /
//! `row_heights` lists (the same lists that replace the grid's own caches
//! on every fetch), falling back to the grid defaults — 132px and 36px —
//! for anything unset.

use super::tokens::{
    DEFAULT_COL_WIDTH_PX, DEFAULT_ROW_HEIGHT_PX, GUTTER_WIDTH_PX, HEADER_HEIGHT_PX,
};

/// Long edge of the rendered PNG, in device pixels.
///
/// Not arbitrary: Anthropic downsizes any image whose long edge exceeds
/// 1568px before tokenizing, and bills roughly `width x height / 750`
/// tokens, so a 1568px render already costs ~3,000 tokens and anything
/// larger burns bytes for zero information.
/// <https://docs.claude.com/en/docs/build-with-claude/vision>
pub const LONG_EDGE_CAP_PX: f64 = 1568.0;
/// Below this, 12px text renders under 9px and the image is unreadable —
/// better to refuse and ask for a narrower region than to return mush.
pub const MIN_SCALE: f64 = 0.75;
pub const MAX_SCALE: f64 = 3.0;
/// Backstop against a pathological custom-width sheet at scale 3.
pub const MAX_PIXEL_EDGE: f64 = 4000.0;

/// Resolved geometry for one rendered region.
#[derive(Debug, Clone)]
pub struct GridLayout {
    pub row_start: u32,
    pub row_end: u32,
    pub col_start: u32,
    pub col_end: u32,
    /// Left edge of the data area (the row-header gutter, or 0).
    pub origin_x: f64,
    /// Top edge of the data area (the column-header band, or 0).
    pub origin_y: f64,
    /// Cumulative x offsets from `origin_x`, one per column plus a tail.
    col_x: Vec<f64>,
    /// Cumulative y offsets from `origin_y`, one per row plus a tail.
    row_y: Vec<f64>,
}

impl GridLayout {
    pub fn build(
        row_start: u32,
        row_end: u32,
        col_start: u32,
        col_end: u32,
        col_widths: &[(u32, f64)],
        row_heights: &[(u32, f64)],
        headers: bool,
    ) -> Self {
        let mut col_x = Vec::with_capacity((col_end - col_start + 2) as usize);
        let mut offset = 0.0;
        for col in col_start..=col_end {
            col_x.push(offset);
            offset += lookup(col_widths, col).unwrap_or(DEFAULT_COL_WIDTH_PX);
        }
        col_x.push(offset);

        let mut row_y = Vec::with_capacity((row_end - row_start + 2) as usize);
        let mut offset = 0.0;
        for row in row_start..=row_end {
            row_y.push(offset);
            offset += lookup(row_heights, row).unwrap_or(DEFAULT_ROW_HEIGHT_PX);
        }
        row_y.push(offset);

        Self {
            row_start,
            row_end,
            col_start,
            col_end,
            origin_x: if headers { GUTTER_WIDTH_PX } else { 0.0 },
            origin_y: if headers { HEADER_HEIGHT_PX } else { 0.0 },
            col_x,
            row_y,
        }
    }

    /// Absolute left edge of a 1-based column, or `None` when it is outside
    /// the region.
    pub fn col_left(&self, col: u32) -> Option<f64> {
        let index = col.checked_sub(self.col_start)? as usize;
        (col <= self.col_end).then(|| self.origin_x + self.col_x[index])
    }

    pub fn col_width(&self, col: u32) -> Option<f64> {
        let index = col.checked_sub(self.col_start)? as usize;
        (col <= self.col_end).then(|| self.col_x[index + 1] - self.col_x[index])
    }

    pub fn row_top(&self, row: u32) -> Option<f64> {
        let index = row.checked_sub(self.row_start)? as usize;
        (row <= self.row_end).then(|| self.origin_y + self.row_y[index])
    }

    pub fn row_height(&self, row: u32) -> Option<f64> {
        let index = row.checked_sub(self.row_start)? as usize;
        (row <= self.row_end).then(|| self.row_y[index + 1] - self.row_y[index])
    }

    /// Full canvas width in CSS px, headers included.
    pub fn width_px(&self) -> f64 {
        self.origin_x + self.col_x[self.col_x.len() - 1]
    }

    /// Full canvas height in CSS px, headers included.
    pub fn height_px(&self) -> f64 {
        self.origin_y + self.row_y[self.row_y.len() - 1]
    }
}

fn lookup(entries: &[(u32, f64)], index: u32) -> Option<f64> {
    entries
        .iter()
        .find(|(candidate, _)| *candidate == index)
        .map(|(_, value)| *value)
}

/// Device pixels per CSS pixel for a canvas, honouring an explicit request
/// or auto-fitting the long edge to [`LONG_EDGE_CAP_PX`].
///
/// `Err` carries an actionable message: a region that can only be drawn
/// below [`MIN_SCALE`] is refused rather than returned as an unreadable
/// image, because a 1.1px glyph teaches a vision model nothing.
pub fn resolve_scale(width_px: f64, height_px: f64, requested: Option<f64>) -> Result<f64, String> {
    let long_edge = width_px.max(height_px);
    if long_edge <= 0.0 {
        return Ok(1.0);
    }
    let scale = match requested {
        Some(value) => value.clamp(MIN_SCALE, MAX_SCALE),
        None => (LONG_EDGE_CAP_PX / long_edge).min(1.0),
    };
    if scale < MIN_SCALE {
        let fit = (LONG_EDGE_CAP_PX / long_edge).max(0.0001);
        // Name the axis that binds: a tall region narrowed by columns is
        // refused again.
        let floor_edge = LONG_EDGE_CAP_PX / MIN_SCALE;
        let cols_fit = ((floor_edge - GUTTER_WIDTH_PX) / DEFAULT_COL_WIDTH_PX).floor();
        let rows_fit = ((floor_edge - HEADER_HEIGHT_PX) / DEFAULT_ROW_HEIGHT_PX).floor();
        let bound = match (width_px > floor_edge, height_px > floor_edge) {
            (true, true) => format!(
                "Columns and rows bind: about {cols_fit:.0} default-width columns and \
                 {rows_fit:.0} default-height rows fit at the floor (wider columns or taller \
                 rows fit fewer). Narrow 'range' on both axes"
            ),
            (false, true) => format!(
                "Rows bind: about {rows_fit:.0} default-height rows fit at the floor (taller \
                 rows fit fewer). Narrow 'range' by rows"
            ),
            _ => format!(
                "Columns bind: about {cols_fit:.0} default-width columns fit at the floor \
                 (wider columns fit fewer). Narrow 'range' by columns"
            ),
        };
        return Err(format!(
            "Region is {width_px:.0}x{height_px:.0} CSS px, which only fits the {LONG_EDGE_CAP_PX:.0}px \
             image cap at scale {fit:.2} — below the {MIN_SCALE} floor, so the 12px cell text would \
             render under 9px and be unreadable. {bound} and render the rest in a second call."
        ));
    }
    // A pathological sheet (very wide custom columns at scale 3) must not
    // allocate an enormous pixmap.
    let edge = long_edge * scale;
    if edge > MAX_PIXEL_EDGE {
        return Ok((MAX_PIXEL_EDGE / long_edge).max(MIN_SCALE));
    }
    Ok(scale)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn layout() -> GridLayout {
        // B..D of rows 2..4, with one custom width and one custom height.
        GridLayout::build(2, 4, 2, 4, &[(3, 200.0)], &[(4, 60.0)], true)
    }

    #[test]
    fn geometry_uses_projection_overrides_and_grid_defaults() {
        let layout = layout();
        assert_eq!(layout.col_width(2), Some(DEFAULT_COL_WIDTH_PX));
        assert_eq!(layout.col_width(3), Some(200.0));
        assert_eq!(layout.row_height(2), Some(DEFAULT_ROW_HEIGHT_PX));
        assert_eq!(layout.row_height(4), Some(60.0));
        // Offsets accumulate from the header origin.
        assert_eq!(layout.col_left(2), Some(GUTTER_WIDTH_PX));
        assert_eq!(layout.col_left(3), Some(GUTTER_WIDTH_PX + 132.0));
        assert_eq!(layout.col_left(4), Some(GUTTER_WIDTH_PX + 332.0));
        assert_eq!(layout.row_top(2), Some(HEADER_HEIGHT_PX));
        assert_eq!(layout.row_top(4), Some(HEADER_HEIGHT_PX + 72.0));
        assert_eq!(layout.width_px(), GUTTER_WIDTH_PX + 464.0);
        assert_eq!(layout.height_px(), HEADER_HEIGHT_PX + 132.0);
    }

    #[test]
    fn out_of_region_lookups_are_none_not_panics() {
        let layout = layout();
        assert_eq!(layout.col_left(1), None);
        assert_eq!(layout.col_left(5), None);
        assert_eq!(layout.row_top(1), None);
        assert_eq!(layout.row_top(9), None);
    }

    #[test]
    fn headers_can_be_dropped_from_the_canvas() {
        let bare = GridLayout::build(1, 1, 1, 1, &[], &[], false);
        assert_eq!(bare.origin_x, 0.0);
        assert_eq!(bare.origin_y, 0.0);
        assert_eq!(bare.width_px(), DEFAULT_COL_WIDTH_PX);
        assert_eq!(bare.height_px(), DEFAULT_ROW_HEIGHT_PX);
    }

    #[test]
    fn scale_auto_fits_the_long_edge_and_never_upscales() {
        // A small region stays at 1.0 rather than being blown up.
        assert_eq!(resolve_scale(400.0, 300.0, None), Ok(1.0));
        // 3136px wide fits the 1568px cap at exactly 0.5... which is below
        // the floor, so it is refused.
        assert!(resolve_scale(3136.0, 300.0, None).is_err());
        // 1960px fits at 0.8, above the floor.
        let scale = resolve_scale(1960.0, 300.0, None).expect("fits above the floor");
        assert!((scale - 0.8).abs() < 1e-9);
    }

    #[test]
    fn an_unreadable_region_is_refused_with_an_actionable_message() {
        let error = resolve_scale(9000.0, 400.0, None).expect_err("refused");
        assert!(error.contains("Narrow 'range'"), "{error}");
        assert!(error.contains("unreadable"), "{error}");
    }

    #[test]
    fn the_refusal_names_the_axis_that_binds() {
        let width = |cols: f64| GUTTER_WIDTH_PX + cols * DEFAULT_COL_WIDTH_PX;
        let height = |rows: f64| HEADER_HEIGHT_PX + rows * DEFAULT_ROW_HEIGHT_PX;
        // 57 rows and 15 columns fit; one more of either is refused.
        assert!(resolve_scale(width(15.0), height(57.0), None).is_ok());
        let rows = resolve_scale(width(7.0), height(58.0), None).expect_err("too tall");
        assert!(rows.contains("Rows bind"), "{rows}");
        assert!(rows.contains("57 default-height rows"), "{rows}");
        let cols = resolve_scale(width(16.0), height(36.0), None).expect_err("too wide");
        assert!(cols.contains("Columns bind"), "{cols}");
        assert!(cols.contains("15 default-width columns"), "{cols}");
        for error in [rows, cols] {
            assert!(!error.contains("roughly 11"), "{error}");
        }
    }

    #[test]
    fn an_explicit_scale_is_clamped_not_rejected() {
        assert_eq!(resolve_scale(400.0, 300.0, Some(9.0)), Ok(MAX_SCALE));
        assert_eq!(resolve_scale(400.0, 300.0, Some(0.1)), Ok(MIN_SCALE));
        // The hard pixel ceiling still wins over an explicit scale.
        let scale = resolve_scale(3000.0, 400.0, Some(3.0)).expect("clamped, not refused");
        assert!(scale * 3000.0 <= MAX_PIXEL_EDGE + 1.0, "scale {scale}");
    }
}
