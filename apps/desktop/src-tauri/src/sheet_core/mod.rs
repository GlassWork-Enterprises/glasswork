//! Spreadsheet primitives with no dependency on anything else in the crate.
//!
//! These modules are pure: A1 coordinate maths, array-formula ranges, the
//! operation DSL, the runtime-neutral operation context, and the paint tokens. None of them
//! imports `crate::` at all.
//!
//! They used to live under `spreadsheet/`, which meant `storage/` had to
//! import from `spreadsheet/` to reach them — three of the four
//! storage-to-spreadsheet edges in the crate were this, path-only coupling
//! rather than a real dependency. Hoisting them to their own root module
//! removes those edges without moving a line of logic. `spreadsheet/`
//! re-exports them, so all 105 existing `crate::spreadsheet::ops` paths keep
//! resolving.
//!
//! Nothing in here may gain a `crate::` import. That is the whole point: it
//! is the layer both `spreadsheet/` and `storage/` can stand on.

pub(crate) mod a1;
pub(crate) mod array_ranges;
pub(crate) mod format_ranges;
pub mod operation;
pub mod ops;
pub mod tokens;

/// IronCalc row dimensions use two engine pixels per OOXML point. Keep the
/// exact ratio; rounding through display pixels loses fractional heights.
pub(crate) fn row_height_to_points(engine_pixels: f64) -> f64 {
    engine_pixels / 2.0
}
