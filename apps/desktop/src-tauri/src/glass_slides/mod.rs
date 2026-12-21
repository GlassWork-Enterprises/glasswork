//! Thin host adapter for the extracted GlassSlides retained engine.
//!
//! The engine lives in `packages/glassslides/crates/glassslides-core` and is
//! host-independent (see its `tests/boundary.rs` lock): owned bytes in,
//! typed revision-bound transactions out. This module is a public re-export
//! only — the same shape as the desktop `glass_docx` module over
//! `glassdocx-core`. GlassWork keeps file policy, version placement, sessions,
//! external opening, and audit above this line; typed core errors become
//! `String`s only at the Tauri/agent boundary (via `From<SlidesError>`).
pub use glassslides_core::*;
