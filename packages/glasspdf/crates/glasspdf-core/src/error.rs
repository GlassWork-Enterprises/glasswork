//! Typed GlassPDF failures.
//!
//! Every public core function returns [`PdfError`]: a [`PdfErrorKind`] a
//! caller can branch on, and a message for people. Callers used to
//! substring-match the prose ("pdfium", "stale"), and one such match
//! relabelled an encrypted file as "PDFium unavailable". The kind is the
//! contract; the message may be reworded.
//!
//! There is deliberately no `From<String>`: every site that fails says which
//! kind it is. A host that only needs prose keeps its `?` into `String`
//! through `From<PdfError> for String`, with the message unchanged (the
//! `SlidesError` precedent).

/// Why a GlassPDF call failed, for a caller that acts on it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PdfErrorKind {
    /// PDFium could not be bound (no library found) or is switched off
    /// (`GLASSPDF_DISABLE_PDFIUM=1`). Nothing about the document is known.
    BackendUnavailable,
    /// PDFium could not read the bytes as a PDF: not a PDF, damaged, no
    /// pages, or a page that does not load.
    Malformed,
    /// The document is encrypted with a user password and was opened
    /// without one. The host may ask its user and reopen with
    /// [`PdfDocument::open_with_password`](crate::PdfDocument::open_with_password).
    PasswordRequired,
    /// The host's password opens the document neither as its user nor as
    /// its owner.
    PasswordIncorrect,
    /// The request itself is wrong: a page out of range, an empty or
    /// non-finite rectangle, no operations, an unknown field or id, a value
    /// longer than its field allows, a password with a NUL character, an
    /// output path that would replace the source or an existing file, or an
    /// asset reference the host's own policy refuses. Fix the request and
    /// retry.
    InvalidRequest,
    /// A well-formed request GlassPDF cannot carry out: a field kind with no
    /// setter, a page-target link, characters the embedded face cannot draw,
    /// or a security handler PDFium does not support.
    Unsupported,
    /// A rewrite of a document carrying a digital signature value, which no
    /// GlassPDF write can preserve. The source stays readable.
    SignedRewriteRefused,
    /// A rewrite the document's encryption forbids: its `/P` denies the
    /// permission, the permissions cannot be read, or the output would drop
    /// the source's `/Encrypt`. The source stays readable.
    EncryptedRewriteRefused,
    /// A transaction composed against a revision other than the document's.
    StaleRevision,
    /// A request over one of [`PdfLimits`](crate::PdfLimits): the render
    /// pixel budget, the edits in one transaction, the characters in one
    /// drawn text.
    LimitExceeded,
    /// The host's [`PdfHooks::is_cancelled`](crate::PdfHooks::is_cancelled)
    /// said stop. Nothing was written.
    Cancelled,
    /// Reading the source failed: a reader-backed document's reader, or a
    /// host's own file read or write, which hosts report with this kind.
    Io,
    /// An operation on a document PDFium had opened failed inside PDFium (a
    /// page, text, render, save or object call) or inside GlassPDF (the
    /// embedded face, the PNG encoder), or a saved output failed the write's
    /// own read-back check.
    Backend,
}

/// A failed GlassPDF call: a [`PdfErrorKind`] and a message for people.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PdfError {
    pub kind: PdfErrorKind,
    pub message: String,
}

impl PdfError {
    pub fn new(kind: PdfErrorKind, message: impl Into<String>) -> Self {
        Self {
            kind,
            message: message.into(),
        }
    }

    /// PDFium itself is missing or switched off, as opposed to PDFium
    /// rejecting this document: the one failure a caller may route around
    /// (a byte scan, a skipped test) instead of reporting.
    pub fn is_backend_unavailable(&self) -> bool {
        self.kind == PdfErrorKind::BackendUnavailable
    }

    pub(super) fn invalid(message: impl Into<String>) -> Self {
        Self::new(PdfErrorKind::InvalidRequest, message)
    }

    pub(super) fn unsupported(message: impl Into<String>) -> Self {
        Self::new(PdfErrorKind::Unsupported, message)
    }

    pub(super) fn backend(message: impl Into<String>) -> Self {
        Self::new(PdfErrorKind::Backend, message)
    }

    pub(super) fn io(message: impl Into<String>) -> Self {
        Self::new(PdfErrorKind::Io, message)
    }

    /// The same failure, its message prefixed with where it happened.
    pub(super) fn context(self, prefix: impl std::fmt::Display) -> Self {
        Self {
            message: format!("{prefix}: {}", self.message),
            ..self
        }
    }
}

impl std::fmt::Display for PdfError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.message)
    }
}

impl std::error::Error for PdfError {}

/// Hosts that only need prose keep working: `?` into a `String` error
/// compiles, with the message exactly as before.
impl From<PdfError> for String {
    fn from(error: PdfError) -> String {
        error.message
    }
}
