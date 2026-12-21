//! The renderer's font database: six bundled faces, and nothing else.
//!
//! `fontdb::Database::load_system_fonts()` appears nowhere in this tree and
//! must not. It is the single difference between a rasterizer whose goldens
//! are byte-identical on macOS, Linux, Windows and CI, and one whose
//! goldens fail on a developer's machine that happens to have JetBrains
//! Mono installed at a different version. The faces come from
//! `assets/fonts/` via `include_bytes!`, so there is no filesystem lookup
//! at runtime either.
//!
//! Two families, for two jobs. Four JetBrains Mono faces draw the GRID,
//! whose monospace advance the frontend's own column autofit math depends
//! on. Two Inter faces draw CHARTS: `chart_render`'s headless page pins
//! vega's text config to Inter and serves these same bytes through a local
//! `@font-face`, so the browser that MEASURES the chart's labels and the
//! rasterizer that DRAWS them agree glyph for glyph. Rasterizing a chart
//! with a font the browser did not lay it out in would misplace every
//! label.

use std::sync::Arc;

use resvg::usvg::fontdb;

use super::tokens::FONT_FAMILY;
#[cfg(test)]
use super::tokens::{CELL_FONT_SIZE_PX, CELL_LINE_HEIGHT_PX};

const REGULAR: &[u8] = include_bytes!("../../../assets/fonts/JetBrainsMono-Regular.ttf");
const BOLD: &[u8] = include_bytes!("../../../assets/fonts/JetBrainsMono-Bold.ttf");
const ITALIC: &[u8] = include_bytes!("../../../assets/fonts/JetBrainsMono-Italic.ttf");
const BOLD_ITALIC: &[u8] = include_bytes!("../../../assets/fonts/JetBrainsMono-BoldItalic.ttf");
const CHART_REGULAR: &[u8] = include_bytes!("../../../assets/fonts/Inter-Regular.ttf");
const CHART_SEMIBOLD: &[u8] = include_bytes!("../../../assets/fonts/Inter-SemiBold.ttf");

/// The six faces the renderer ships. Order is fixed so the database is
/// built identically on every run.
pub const BUNDLED_FACES: [&[u8]; 6] = [
    REGULAR,
    BOLD,
    ITALIC,
    BOLD_ITALIC,
    CHART_REGULAR,
    CHART_SEMIBOLD,
];

/// The families those faces provide, and nothing else may appear.
#[cfg(test)]
pub const BUNDLED_FAMILIES: [&str; 2] = [FONT_FAMILY, crate::chart_render::CHART_FONT_FAMILY];

/// Build the render font database. Bundled bytes only.
pub fn bundled_database() -> Arc<fontdb::Database> {
    let mut database = fontdb::Database::new();
    for face in BUNDLED_FACES {
        database.load_font_data(face.to_vec());
    }
    database.set_monospace_family(FONT_FAMILY);
    Arc::new(database)
}

/// Whether every char in `text` has a glyph in the regular face.
///
/// Tofu in a render must read as "font gap", never as "data corruption", so
/// the tool reports the cells this returns false for rather than letting
/// the agent conclude the workbook is broken.
pub fn has_full_coverage(text: &str) -> bool {
    let Ok(face) = ttf_parser::Face::parse(REGULAR, 0) else {
        return true;
    };
    text.chars()
        .filter(|c| !c.is_whitespace())
        .all(|c| face.glyph_index(c).is_some())
}

/// Advance width of one glyph at [`CELL_FONT_SIZE_PX`], measured from the
/// bundled regular face. Exists to PROVE the pinned token, so it lives
/// with the test that does the proving.
#[cfg(test)]
pub fn bundled_advance_px() -> Option<f64> {
    let face = ttf_parser::Face::parse(REGULAR, 0).ok()?;
    let glyph = face.glyph_index('M')?;
    let advance = face.glyph_hor_advance(glyph)? as f64;
    Some(advance / face.units_per_em() as f64 * CELL_FONT_SIZE_PX)
}

/// Baseline offset from the top of the [`CELL_LINE_HEIGHT_PX`] line box,
/// measured from the bundled regular face using the CSS half-leading model.
/// Test-only for the same reason as [`bundled_advance_px`].
#[cfg(test)]
pub fn bundled_baseline_in_line_box_px() -> Option<f64> {
    let face = ttf_parser::Face::parse(REGULAR, 0).ok()?;
    let units = face.units_per_em() as f64;
    let ascent = face.ascender() as f64 / units * CELL_FONT_SIZE_PX;
    let descent = -(face.descender() as f64) / units * CELL_FONT_SIZE_PX;
    let half_leading = (CELL_LINE_HEIGHT_PX - (ascent + descent)) / 2.0;
    Some(half_leading + ascent)
}

#[cfg(test)]
mod tests {
    use super::super::tokens::{CELL_BASELINE_IN_LINE_BOX_PX, CELL_PX_PER_CHAR};
    use super::*;

    #[test]
    fn font_database_holds_exactly_the_bundled_faces() {
        let database = bundled_database();
        assert_eq!(
            database.len(),
            BUNDLED_FACES.len(),
            "the render database must hold exactly the bundled faces — four JetBrains Mono for \
             the grid and two Inter for charts; a different count means load_system_fonts crept \
             in or a face was added without updating the goldens"
        );
        for face in database.faces() {
            assert!(
                face.families
                    .iter()
                    .any(|(name, _)| BUNDLED_FAMILIES.contains(&name.as_str())),
                "unexpected family in the render database: {:?}",
                face.families
            );
        }
    }

    #[test]
    fn rendering_never_grows_the_font_database() {
        // Proves nothing loaded a system font behind our back mid-render.
        let database = bundled_database();
        let before = database.len();
        let options = resvg::usvg::Options {
            font_family: FONT_FAMILY.to_string(),
            font_size: CELL_FONT_SIZE_PX as f32,
            fontdb: database.clone(),
            ..Default::default()
        };
        let svg = format!(
            r#"<svg xmlns="http://www.w3.org/2000/svg" width="80" height="20" viewBox="0 0 80 20"><text x="0" y="14" font-family="{FONT_FAMILY}" font-size="12">Revenue</text></svg>"#
        );
        let tree = resvg::usvg::Tree::from_str(&svg, &options).expect("parse svg");
        assert_eq!(tree.fontdb().len(), before);
        assert_eq!(database.len(), before);
    }

    #[test]
    fn pinned_metrics_come_from_the_bundled_font() {
        // The tokens are hand-written for golden stability; these assertions
        // are what make them true rather than merely plausible. JetBrains
        // Mono is monospace at 600/1000 em units, so 12px x 0.6 = 7.2px
        // EXACTLY — the same figure the frontend's autofit math uses.
        let advance = bundled_advance_px().expect("regular face parses");
        assert!(
            (advance - CELL_PX_PER_CHAR).abs() < 1e-9,
            "bundled advance {advance} != pinned CELL_PX_PER_CHAR {CELL_PX_PER_CHAR}"
        );
        let baseline = bundled_baseline_in_line_box_px().expect("regular face parses");
        assert!(
            (baseline - CELL_BASELINE_IN_LINE_BOX_PX).abs() < 0.005,
            "bundled baseline {baseline} != pinned CELL_BASELINE_IN_LINE_BOX_PX \
             {CELL_BASELINE_IN_LINE_BOX_PX}"
        );
    }

    #[test]
    fn glyph_coverage_flags_scripts_the_bundle_cannot_draw() {
        assert!(has_full_coverage("Revenue $1,234.50 (12%)"));
        // CJK renders as .notdef boxes; the tool must say so.
        assert!(!has_full_coverage("売上高"));
    }
}
