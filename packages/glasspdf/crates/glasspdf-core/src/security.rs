//! Passwords a host supplies to open an encrypted PDF.
//!
//! A password comes from the HOST — its own prompt, its keychain — never
//! from a model's or a tool's input: a password in tool input is in the
//! model's output, the provider's logs and every transcript of the run.
//! So [`PdfPassword`] has no serde impl (no wire type can carry one), no
//! accessor a caller can read it back through, and a `Debug` and `Display`
//! that print `PdfPassword(***)`. No GlassPDF error message includes it.
//!
//! GlassPDF zeroes its own copy when the value drops. It cannot zero the
//! copies below it: pdfium-render builds a transient `CString` for each
//! open, and PDFium keeps the password in its parser for the document's
//! life. A host that needs more than that keeps the file closed.

use zeroize::Zeroizing;

use super::PdfError;

/// A password for [`PdfDocument::open_with_password`](crate::PdfDocument::open_with_password)
/// and [`PdfDocument::open_reader_with_password`](crate::PdfDocument::open_reader_with_password):
/// the user password, or the owner password, which PDFium also accepts
/// and which grants every permission. UTF-8, as PDFium takes it.
pub struct PdfPassword(Zeroizing<String>);

impl PdfPassword {
    /// Take the host's password. Refuses one with a NUL character, which
    /// PDFium's C string cannot carry (pdfium-render would panic on it, and
    /// a release build aborts); the refusal does not repeat the password.
    pub fn new(password: String) -> Result<Self, PdfError> {
        let password = Zeroizing::new(password);
        if password.contains('\0') {
            return Err(PdfError::invalid(
                "A PDF password cannot contain a NUL character.",
            ));
        }
        Ok(Self(password))
    }

    /// The password for PDFium, and for nothing else in this crate.
    pub(super) fn expose(&self) -> &str {
        &self.0
    }
}

impl std::fmt::Debug for PdfPassword {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter.write_str("PdfPassword(***)")
    }
}

impl std::fmt::Display for PdfPassword {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter.write_str("PdfPassword(***)")
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::PdfErrorKind;

    /// No PDFium needed: a NUL is refused before it can reach the C string
    /// that would panic on it, and neither the refusal nor the value ever
    /// prints the password.
    #[test]
    fn a_password_is_never_printed_and_a_nul_is_refused() {
        let refused = PdfPassword::new("before\0after".to_string()).unwrap_err();
        assert_eq!(refused.kind, PdfErrorKind::InvalidRequest, "{refused}");
        let accepted = PdfPassword::new("hunter2-secret".to_string()).unwrap();
        assert_eq!(accepted.expose(), "hunter2-secret");
        assert_eq!(format!("{accepted:?}"), "PdfPassword(***)");
        assert_eq!(accepted.to_string(), "PdfPassword(***)");
        let printed = format!("{refused:?} {refused} {accepted:?} {accepted:#?}");
        for secret in ["before", "after", "hunter2"] {
            assert!(!printed.contains(secret), "{secret:?} in {printed}");
        }
    }
}
