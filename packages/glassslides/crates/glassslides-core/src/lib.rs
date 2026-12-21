//! GlassSlides: owned retained PPTX/PPTM semantics with typed, revision-bound
//! edits and verified surgical saving — independent of any host UI, agent
//! policy, filesystem, or Tauri surface.
//!
//! The engine accepts owned package bytes and returns owned results. It never
//! touches the filesystem, the network, or a host framework; adapters above
//! (Tauri commands, agent tools, Workbench UI) own file policy, versioning,
//! publication, and external opening.
//!
//! [`glass_slides::SlidesSession`] is the host-facing edit session: revision-
//! guarded apply, bounded snapshot history, atomic byte-budget admission, and
//! a no-op verification gate, all reusing the shared [`glass_opc::session`]
//! mechanics.

pub mod glass_slides;

pub(crate) use glass_opc as opc_package;
pub use glass_slides::*;
