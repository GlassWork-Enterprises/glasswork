//! Typed GlassSlides failures.
//!
//! Every fallible core boundary returns [`SlidesError`], never a bare
//! string: the `kind` lets a host distinguish a stale anchor from a refused
//! edit without substring matching on prose, while the `message` stays
//! human-readable. Package-level failures reuse the shared typed OPC errors
//! ([`OpcErrorKind`]) instead of rewording them.

use glass_opc::{OpcError, OpcErrorKind};
use serde::{Deserialize, Serialize};

/// Machine-readable failure kinds at the GlassSlides core boundary.
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum SlidesErrorKind {
    /// A package-level failure; the OPC kind is preserved, not reworded.
    Opc(OpcErrorKind),
    /// Not a PresentationML presentation, or structurally incoherent XML.
    Malformed,
    /// A deck, shape, or image budget was exceeded.
    LimitExceeded,
    /// A shape or slide anchor no longer resolves; inspect the current revision.
    StaleAnchor,
    /// The transaction named a stale base revision.
    StaleRevision,
    /// The edit was refused: unsupported object, invalid geometry or text, an
    /// empty operation list, or a transaction that would change nothing.
    RefusedEdit,
    /// The reopened output failed verification; nothing was written.
    VerificationFailed,
}

/// A typed core failure: a machine-readable [`SlidesErrorKind`] plus a
/// human-readable message. Wire naming is `snake_case`, the canonical form
/// for GlassWork IPC.
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct SlidesError {
    pub kind: SlidesErrorKind,
    pub message: String,
}

impl SlidesError {
    pub fn new(kind: SlidesErrorKind, message: impl Into<String>) -> Self {
        Self {
            kind,
            message: message.into(),
        }
    }
}

impl std::fmt::Display for SlidesError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.message)
    }
}

impl std::error::Error for SlidesError {}

/// Package failures keep their typed kind across the boundary: an
/// [`OpcError`] becomes the [`SlidesErrorKind::Opc`] variant carrying the
/// same kind, with the message unchanged.
impl From<OpcError> for SlidesError {
    fn from(error: OpcError) -> Self {
        Self::new(
            SlidesErrorKind::Opc(error.kind.clone()),
            error.message.clone(),
        )
    }
}

/// Hosts that only need prose keep working unchanged: every `?` into a
/// `String` error still compiles, with the identical message as before.
impl From<SlidesError> for String {
    fn from(error: SlidesError) -> String {
        error.message
    }
}

impl From<SlidesError> for glass_opc::session::EditSessionError {
    fn from(error: SlidesError) -> Self {
        use glass_opc::session::{EditSessionError, EditSessionErrorCode};
        let code = match error.kind {
            SlidesErrorKind::StaleRevision => EditSessionErrorCode::StaleRevision,
            SlidesErrorKind::VerificationFailed => EditSessionErrorCode::VerificationFailed,
            SlidesErrorKind::LimitExceeded => EditSessionErrorCode::ResourceLimit,
            SlidesErrorKind::Malformed | SlidesErrorKind::Opc(_) => {
                EditSessionErrorCode::InvalidDocument
            }
            SlidesErrorKind::StaleAnchor | SlidesErrorKind::RefusedEdit => {
                EditSessionErrorCode::EditRefused
            }
        };
        EditSessionError::new(code, error.message)
    }
}
