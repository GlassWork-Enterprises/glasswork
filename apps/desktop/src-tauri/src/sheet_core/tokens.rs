//! The single source of paint constants for the sheet rasterizer.
//!
//! Every value here also lives in the frontend painter. That duplication is
//! deliberate — the renderer must not depend on the frontend at runtime —
//! but it is only safe because [`paint_tokens_match_the_frontend`] reads the
//! TypeScript back and fails the build when the two diverge. Change a
//! constant on one side and `cargo test` tells you about the other.

/// Default column width in px. Mirrors `MODEL_DEFAULT_COL_WIDTH`
/// (apps/desktop/src/lib/gridColumnWidths.ts).
pub const DEFAULT_COL_WIDTH_PX: f64 = 132.0;
/// Default row height in px. Mirrors `MODEL_DEFAULT_ROW_HEIGHT`
/// (apps/desktop/src/lib/gridRowHeights.ts).
///
/// The trap: IronCalc's own default is 28 (`ENGINE_DEFAULT_ROW_HEIGHT`),
/// used ONLY as a clear-the-override sentinel. Rendering at 28 would make
/// every sheet 22% too short.
pub const DEFAULT_ROW_HEIGHT_PX: f64 = 36.0;
/// Row-header gutter width. Mirrors `MODEL_GUTTER_WIDTH`.
pub const GUTTER_WIDTH_PX: f64 = 64.0;
/// Column-header band height. Mirrors `MODEL_HEADER_HEIGHT`.
pub const HEADER_HEIGHT_PX: f64 = 32.0;

/// Horizontal cell padding (`px-3` = 0.75rem).
pub const CELL_PAD_X_PX: f64 = 12.0;
/// Vertical cell padding (`py-2` = 0.5rem), which only moves text when the
/// cell carries an explicit top/bottom vertical alignment.
pub const CELL_PAD_Y_PX: f64 = 8.0;
/// Non-glyph width one cell adds: horizontal padding on both sides, the 1px
/// grid border, and 1px of slack. Derived from [`CELL_PAD_X_PX`] so it moves
/// with the padding the TOKEN LOCK already pins.
pub const CELL_CHROME_PX: f64 = CELL_PAD_X_PX * 2.0 + 2.0;

/// `text-xs` font size.
pub const CELL_FONT_SIZE_PX: f64 = 12.0;
/// `text-xs` line box height.
pub const CELL_LINE_HEIGHT_PX: f64 = 16.0;

/// Advance width of one glyph at [`CELL_FONT_SIZE_PX`].
///
/// JetBrains Mono is monospace at 600/1000 em units, so 12px x 0.6 = 7.2px
/// EXACTLY — which is why the frontend's `autofitColumnWidth` approximation
/// and this renderer's real measurement agree instead of merely being
/// close. [`super::fonts::bundled_advance_px`] proves it against the
/// bundled font bytes.
pub const CELL_PX_PER_CHAR: f64 = 7.2;

/// Baseline offset from the top of the 16px line box, in px.
///
/// CSS half-leading: the font's content height is
/// `(ascender - descender) / units_per_em * font_size`, centred in the line
/// box, and the baseline sits `ascender` below that content top. Pinned
/// here for golden stability and proved against the bundled face by
/// [`super::fonts::bundled_baseline_in_line_box_px`].
pub const CELL_BASELINE_IN_LINE_BOX_PX: f64 = 12.32;

/// The spreadsheet DATA area is theme-independent by design
/// (packages/design-system/src/tokens.ts `sheet`), which is what makes a
/// deterministic rasterization possible at all.
pub const SHEET_PAPER: &str = "#ffffff";
pub const SHEET_INK: &str = "#000000";
pub const SHEET_GRID: &str = "#d8dce3";

/// AutoColor lens hexes (apps/desktop/src/lib/autoColor.ts). `sheet.input`
/// and `sheet.crossSheet` in the design tokens are the same two values.
pub const AUTOCOLOR_INPUT: &str = "#0000FF";
pub const AUTOCOLOR_FORMULA: &str = "#000000";
pub const AUTOCOLOR_CROSS_SHEET: &str = "#008000";
pub const AUTOCOLOR_EXTERNAL: &str = "#7030A0";

/// Header chrome. The headers ride the APP theme (`surface.base` under a
/// translucent `glass.border`), unlike the data area. Alpha is a
/// determinism hazard for no visual gain, so the border is pre-composited
/// to an opaque hex: `rgba(148,178,235,.16)` over `#0d1428`.
pub const HEADER_FILL: &str = "#0d1428";
pub const HEADER_INK: &str = "#6b7d9f";
pub const HEADER_BORDER: &str = "#212c46";

/// Selection blue, used for `highlight` outlines (`ring-[#4472C4]`).
pub const HIGHLIGHT_STROKE: &str = "#4472C4";
pub const HIGHLIGHT_WIDTH_PX: f64 = 2.0;

/// Font family name the SVG asks for; only bundled faces can satisfy it.
pub const FONT_FAMILY: &str = "JetBrains Mono";

/// Explicit border-edge widths, by the banker style vocabulary. Mirrors
/// `borderEdgeCss` (apps/desktop/src/lib/cellBorders.ts): CSS `double`
/// needs at least 3px to render both of its strokes.
pub fn border_edge_width_px(style: &str) -> f64 {
    match style {
        "medium" => 2.0,
        "thick" | "double" => 3.0,
        _ => 1.0,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::PathBuf;

    fn frontend(relative: &str) -> String {
        let path = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .join("../src")
            .join(relative);
        std::fs::read_to_string(&path)
            .unwrap_or_else(|error| panic!("read {}: {error}", path.display()))
    }

    fn design_tokens() -> String {
        let path = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .join("../../../packages/design-system/src/tokens.ts");
        std::fs::read_to_string(&path)
            .unwrap_or_else(|error| panic!("read {}: {error}", path.display()))
    }

    /// Assert `source` contains `needle`, naming the constant that drifted.
    fn pins(source: &str, needle: &str, what: &str) {
        assert!(
            source.contains(needle),
            "{what}: the frontend no longer contains `{needle}`. \
             The Rust renderer and the React painter have drifted — update \
             spreadsheet/render/tokens.rs to match, or fix the frontend."
        );
    }

    /// Each needle is built from the Rust constant it guards. They used to
    /// be typed out a second time here (`"MODEL_DEFAULT_COL_WIDTH = 132"`),
    /// so changing the constant alone left the test green and the renderer
    /// wrong.
    #[test]
    fn paint_tokens_match_the_frontend() {
        let widths = frontend("lib/gridColumnWidths.ts");
        pins(
            &widths,
            &format!("MODEL_DEFAULT_COL_WIDTH = {DEFAULT_COL_WIDTH_PX}"),
            "DEFAULT_COL_WIDTH_PX",
        );
        pins(
            &widths,
            &format!("maxChars * {CELL_PX_PER_CHAR}"),
            "CELL_PX_PER_CHAR",
        );

        let heights = frontend("lib/gridRowHeights.ts");
        pins(
            &heights,
            &format!("MODEL_DEFAULT_ROW_HEIGHT = {DEFAULT_ROW_HEIGHT_PX}"),
            "DEFAULT_ROW_HEIGHT_PX",
        );
        // The sentinel must stay 28 AND stay distinct from the display
        // default, or "reset to default" stops travelling through the ledger.
        pins(
            &heights,
            "ENGINE_DEFAULT_ROW_HEIGHT = 28",
            "engine height sentinel",
        );
        assert_ne!(DEFAULT_ROW_HEIGHT_PX, 28.0);

        let grid = frontend("components/workbench/spreadsheet/SpreadsheetGrid.tsx");
        pins(
            &grid,
            &format!("MODEL_GUTTER_WIDTH = {GUTTER_WIDTH_PX}"),
            "GUTTER_WIDTH_PX",
        );
        pins(
            &grid,
            &format!("MODEL_HEADER_HEIGHT = {HEADER_HEIGHT_PX}"),
            "HEADER_HEIGHT_PX",
        );
        // The base cell classes carry the padding, type scale, alignment
        // default and hairline colour the renderer reproduces. Tailwind's
        // spacing unit is 4px and `text-xs` is 12px on a 16px line.
        pins(
            &grid,
            &format!(
                "border-b border-r border-sheet-grid px-{} py-{} text-left font-mono text-xs text-sheet-ink",
                CELL_PAD_X_PX / 4.0,
                CELL_PAD_Y_PX / 4.0
            ),
            "cell padding / type scale / default alignment",
        );
        assert_eq!((CELL_FONT_SIZE_PX, CELL_LINE_HEIGHT_PX), (12.0, 16.0));
        pins(
            &grid,
            &format!("ring-[{HIGHLIGHT_STROKE}]"),
            "HIGHLIGHT_STROKE",
        );

        let tokens = design_tokens();
        for (key, value, what) in [
            ("paper", SHEET_PAPER, "SHEET_PAPER"),
            ("ink", SHEET_INK, "SHEET_INK"),
            ("grid", SHEET_GRID, "SHEET_GRID"),
            ("input", AUTOCOLOR_INPUT, "AUTOCOLOR_INPUT"),
            ("crossSheet", AUTOCOLOR_CROSS_SHEET, "AUTOCOLOR_CROSS_SHEET"),
            ("base", HEADER_FILL, "HEADER_FILL"),
            ("gray", HEADER_INK, "HEADER_INK"),
        ] {
            pins(&tokens, &format!("{key}: '{value}'"), what);
        }
        pins(&tokens, &format!("'{FONT_FAMILY}'"), "FONT_FAMILY");

        let autocolor = frontend("lib/autoColor.ts");
        for (name, value, what) in [
            ("AUTOCOLOR_INPUT_COLOR", AUTOCOLOR_INPUT, "AUTOCOLOR_INPUT"),
            (
                "AUTOCOLOR_FORMULA_COLOR",
                AUTOCOLOR_FORMULA,
                "AUTOCOLOR_FORMULA",
            ),
            (
                "AUTOCOLOR_CROSS_SHEET_COLOR",
                AUTOCOLOR_CROSS_SHEET,
                "AUTOCOLOR_CROSS_SHEET",
            ),
            (
                "AUTOCOLOR_EXTERNAL_COLOR",
                AUTOCOLOR_EXTERNAL,
                "AUTOCOLOR_EXTERNAL",
            ),
        ] {
            pins(&autocolor, &format!("{name} = '{value}'"), what);
        }
    }

    #[test]
    fn border_widths_match_the_typescript_vocabulary() {
        // The four cases asserted by `borderEdgeCss` in
        // apps/desktop/src/lib/cellBorders.test.ts.
        assert_eq!(border_edge_width_px("thin"), 1.0);
        assert_eq!(border_edge_width_px("medium"), 2.0);
        assert_eq!(border_edge_width_px("thick"), 3.0);
        assert_eq!(border_edge_width_px("double"), 3.0);
        // An unknown style degrades to a hairline rather than vanishing.
        assert_eq!(border_edge_width_px("hairline"), 1.0);
    }
}
