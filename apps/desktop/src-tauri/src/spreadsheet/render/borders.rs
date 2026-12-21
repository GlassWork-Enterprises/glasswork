//! Rust port of `apps/desktop/src/lib/cellBorders.ts`.
//!
//! Grid cells paint their own bottom/right sheet hairlines, and an explicit
//! `st.bd` edge is a 1-3px border drawn INSIDE its cell — so every shared
//! edge between two cells has two potential painters. Letting both paint
//! doubles the line, which is the single most visible fidelity bug this
//! renderer can have ('All borders' interiors reading 2px). The rule, one
//! painter per shared edge:
//!
//! - A styled shared edge belongs to the bottom/right owner: a cell's `t`/`l`
//!   yields when the neighbour above/left carries `b`/`r`.
//! - A cell with a styled `t`/`l` edge and an UNSTYLED neighbour paints the
//!   edge itself, and the neighbour suppresses its hairline on that side
//!   ([`ResolvedEdge::Suppressed`]) so the explicit line gains no seam.
//!
//! The test table below is `apps/desktop/src/lib/cellBorders.test.ts`,
//! ported case for case: both suites assert the same expectations on the
//! same inputs.

use crate::spreadsheet::ops::{SpreadsheetBorderEdgeState, SpreadsheetBorderState};

use super::tokens::border_edge_width_px;

/// What to draw on one edge of one cell.
#[derive(Debug, Clone, PartialEq)]
pub enum ResolvedEdge {
    /// Nothing explicit: the cell's own hairline applies (bottom/right
    /// only — the grid paints no top/left hairline).
    Default,
    /// The neighbour paints this shared edge; draw nothing at all.
    Suppressed,
    /// Draw this explicit edge.
    Painted(EdgePaint),
}

/// A resolved explicit edge: colour, width, and whether CSS `double`
/// semantics apply (two 1px strokes inside the 3px band).
#[derive(Debug, Clone, PartialEq)]
pub struct EdgePaint {
    pub color: String,
    pub width_px: f64,
    pub double: bool,
}

impl EdgePaint {
    fn from_edge(edge: &SpreadsheetBorderEdgeState) -> Self {
        Self {
            color: edge.c.clone(),
            width_px: border_edge_width_px(&edge.s),
            double: edge.s == "double",
        }
    }
}

/// Explicit borders of the four adjacent cells. `None` means unstyled — or
/// off-grid, which safely falls back to this cell painting its own edges.
#[derive(Debug, Clone, Default)]
pub struct NeighborBorders<'a> {
    pub above: Option<&'a SpreadsheetBorderState>,
    pub below: Option<&'a SpreadsheetBorderState>,
    pub left: Option<&'a SpreadsheetBorderState>,
    pub right: Option<&'a SpreadsheetBorderState>,
}

/// One cell's four resolved edges.
#[derive(Debug, Clone, PartialEq)]
pub struct ResolvedCellBorders {
    pub top: ResolvedEdge,
    pub bottom: ResolvedEdge,
    pub left: ResolvedEdge,
    pub right: ResolvedEdge,
}

/// Resolve one cell's borders so every shared edge paints exactly once.
pub fn resolve_cell_borders(
    bd: Option<&SpreadsheetBorderState>,
    neighbors: &NeighborBorders<'_>,
) -> ResolvedCellBorders {
    let top = match bd.and_then(|b| b.t.as_ref()) {
        Some(edge) if neighbors.above.and_then(|n| n.b.as_ref()).is_none() => {
            ResolvedEdge::Painted(EdgePaint::from_edge(edge))
        }
        _ => ResolvedEdge::Default,
    };
    let left = match bd.and_then(|b| b.l.as_ref()) {
        Some(edge) if neighbors.left.and_then(|n| n.r.as_ref()).is_none() => {
            ResolvedEdge::Painted(EdgePaint::from_edge(edge))
        }
        _ => ResolvedEdge::Default,
    };
    let bottom = match bd.and_then(|b| b.b.as_ref()) {
        Some(edge) => ResolvedEdge::Painted(EdgePaint::from_edge(edge)),
        None if neighbors.below.and_then(|n| n.t.as_ref()).is_some() => ResolvedEdge::Suppressed,
        None => ResolvedEdge::Default,
    };
    let right = match bd.and_then(|b| b.r.as_ref()) {
        Some(edge) => ResolvedEdge::Painted(EdgePaint::from_edge(edge)),
        None if neighbors.right.and_then(|n| n.l.as_ref()).is_some() => ResolvedEdge::Suppressed,
        None => ResolvedEdge::Default,
    };
    ResolvedCellBorders {
        top,
        bottom,
        left,
        right,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn edge(style: &str, color: &str) -> SpreadsheetBorderEdgeState {
        SpreadsheetBorderEdgeState {
            s: style.to_string(),
            c: color.to_string(),
        }
    }

    fn thin() -> SpreadsheetBorderEdgeState {
        edge("thin", "#000000")
    }

    fn red() -> SpreadsheetBorderEdgeState {
        edge("medium", "#FF0000")
    }

    fn borders(
        t: Option<SpreadsheetBorderEdgeState>,
        b: Option<SpreadsheetBorderEdgeState>,
        l: Option<SpreadsheetBorderEdgeState>,
        r: Option<SpreadsheetBorderEdgeState>,
    ) -> SpreadsheetBorderState {
        SpreadsheetBorderState { t, b, l, r }
    }

    fn all() -> SpreadsheetBorderState {
        borders(Some(thin()), Some(thin()), Some(thin()), Some(thin()))
    }

    fn painted(width_px: f64, color: &str, double: bool) -> ResolvedEdge {
        ResolvedEdge::Painted(EdgePaint {
            color: color.to_string(),
            width_px,
            double,
        })
    }

    #[test]
    fn border_edge_paint_maps_the_banker_style_vocabulary() {
        // `borderEdgeCss` cases from cellBorders.test.ts.
        assert_eq!(
            EdgePaint::from_edge(&edge("thin", "#000000")),
            EdgePaint {
                color: "#000000".into(),
                width_px: 1.0,
                double: false
            }
        );
        assert_eq!(
            EdgePaint::from_edge(&edge("medium", "#FF0000")).width_px,
            2.0
        );
        assert_eq!(
            EdgePaint::from_edge(&edge("thick", "#000000")).width_px,
            3.0
        );
        let double = EdgePaint::from_edge(&edge("double", "#000000"));
        assert_eq!(double.width_px, 3.0);
        assert!(double.double, "double needs 3px to render both strokes");
    }

    #[test]
    fn resolve_cell_borders_matches_the_typescript_table() {
        // "paints all own edges when no neighbor styles the shared lines"
        let resolved = resolve_cell_borders(Some(&all()), &NeighborBorders::default());
        assert_eq!(resolved.top, painted(1.0, "#000000", false));
        assert_eq!(resolved.bottom, painted(1.0, "#000000", false));
        assert_eq!(resolved.left, painted(1.0, "#000000", false));
        assert_eq!(resolved.right, painted(1.0, "#000000", false));

        // "leaves an unstyled cell with no styled neighbors alone"
        let bare = resolve_cell_borders(None, &NeighborBorders::default());
        assert_eq!(bare.top, ResolvedEdge::Default);
        assert_eq!(bare.bottom, ResolvedEdge::Default);
        assert_eq!(bare.left, ResolvedEdge::Default);
        assert_eq!(bare.right, ResolvedEdge::Default);
        let above = borders(Some(thin()), None, None, None);
        let left = borders(None, None, Some(thin()), None);
        let bare = resolve_cell_borders(
            None,
            &NeighborBorders {
                above: Some(&above),
                left: Some(&left),
                ..Default::default()
            },
        );
        assert_eq!(bare.top, ResolvedEdge::Default);
        assert_eq!(bare.left, ResolvedEdge::Default);

        // "yields top/left to the neighbor's bottom/right"
        let every = all();
        let resolved = resolve_cell_borders(
            Some(&every),
            &NeighborBorders {
                above: Some(&every),
                below: Some(&every),
                left: Some(&every),
                right: Some(&every),
            },
        );
        assert_eq!(resolved.top, ResolvedEdge::Default);
        assert_eq!(resolved.left, ResolvedEdge::Default);
        assert_eq!(resolved.bottom, painted(1.0, "#000000", false));
        assert_eq!(resolved.right, painted(1.0, "#000000", false));

        // "suppresses the hairline under a neighbor's explicit top/left edge"
        let below = borders(Some(red()), None, None, None);
        let right = borders(None, None, Some(red()), None);
        let resolved = resolve_cell_borders(
            None,
            &NeighborBorders {
                below: Some(&below),
                right: Some(&right),
                ..Default::default()
            },
        );
        assert_eq!(resolved.bottom, ResolvedEdge::Suppressed);
        assert_eq!(resolved.right, ResolvedEdge::Suppressed);
        assert_eq!(resolved.top, ResolvedEdge::Default);
        assert_eq!(resolved.left, ResolvedEdge::Default);

        // "own bottom/right beats hairline suppression from the far neighbor"
        let own = borders(None, Some(red()), None, Some(red()));
        let below_thin = borders(Some(thin()), None, None, None);
        let right_thin = borders(None, None, Some(thin()), None);
        let resolved = resolve_cell_borders(
            Some(&own),
            &NeighborBorders {
                below: Some(&below_thin),
                right: Some(&right_thin),
                ..Default::default()
            },
        );
        assert_eq!(resolved.bottom, painted(2.0, "#FF0000", false));
        assert_eq!(resolved.right, painted(2.0, "#FF0000", false));

        // "paints own top/left when the neighbor styles other edges only"
        let own = borders(Some(thin()), None, Some(thin()), None);
        let above_red = borders(Some(red()), None, None, None);
        let left_red = borders(None, None, Some(red()), None);
        let resolved = resolve_cell_borders(
            Some(&own),
            &NeighborBorders {
                above: Some(&above_red),
                left: Some(&left_red),
                ..Default::default()
            },
        );
        assert_eq!(resolved.top, painted(1.0, "#000000", false));
        assert_eq!(resolved.left, painted(1.0, "#000000", false));

        // "every shared edge of a 2x1 all-borders pair paints exactly once"
        let left_cell = resolve_cell_borders(
            Some(&every),
            &NeighborBorders {
                right: Some(&every),
                ..Default::default()
            },
        );
        let right_cell = resolve_cell_borders(
            Some(&every),
            &NeighborBorders {
                left: Some(&every),
                ..Default::default()
            },
        );
        assert_eq!(left_cell.right, painted(1.0, "#000000", false));
        assert_eq!(right_cell.left, ResolvedEdge::Default);
    }
}
