//! The process-wide PDFium binding and the one lock all PDFium work runs
//! under.
//!
//! pdfium-render keeps its library bindings in a process-wide global, and
//! PDFium itself is single-threaded, so there is exactly one binding and one
//! lock per process, and the core owns both. Callers of the public API never
//! see either: every `PdfDocument` method takes [`operation_guard`] itself.
//!
//! Binding order: the host's candidates ([`configure_library_candidates`]),
//! then `GLASSPDF_PDFIUM_LIB_DIR`, then `PDFIUM_DYNAMIC_LIB_PATH`, then the
//! system library. A candidate may name the library file or a directory that
//! holds it. A failed bind is not cached, so a host that configures after an
//! early failure still binds. `GLASSPDF_DISABLE_PDFIUM=1` refuses every call,
//! bound or not. This crate's tests bind through `GLASSPDF_PDFIUM_LIB_DIR`.

use std::path::PathBuf;

use once_cell::sync::OnceCell;
use parking_lot::{Mutex, ReentrantMutex, ReentrantMutexGuard};
use pdfium_render::prelude::PdfDocument as PdfiumDocument;
use pdfium_render::prelude::*;

use super::{PdfError, PdfErrorKind, PdfPassword};

/// Set to `1`, every PDFium call fails as if the library were missing.
const DISABLE_ENV: &str = "GLASSPDF_DISABLE_PDFIUM";
/// A directory holding the platform's libpdfium, or the library file.
const LIBRARY_DIR_ENV: &str = "GLASSPDF_PDFIUM_LIB_DIR";
/// pdfium-render's own build-time variable, honoured at run time too.
const DYNAMIC_LIB_ENV: &str = "PDFIUM_DYNAMIC_LIB_PATH";
/// Starts the refusal when no candidate or system library binds, which
/// names the inputs that would have found one.
const NOT_FOUND: &str = "libpdfium was not found";

static PDFIUM: OnceCell<Pdfium> = OnceCell::new();
static CANDIDATES: Mutex<Vec<PathBuf>> = Mutex::new(Vec::new());
static BOUND_LIBRARY: OnceCell<PathBuf> = OnceCell::new();
static OPERATIONS: ReentrantMutex<()> = ReentrantMutex::new(());

/// Where the host looks for libpdfium, searched before the environment and
/// the system library. Returns `false`, and changes nothing, once PDFium is
/// bound: the binding is process-wide and cannot move.
pub fn configure_library_candidates(candidates: Vec<PathBuf>) -> bool {
    if PDFIUM.get().is_some() {
        return false;
    }
    *CANDIDATES.lock() = candidates;
    true
}

/// Serializes every PDFium call in the process. PDFium is not safe to drive
/// concurrently, and pdfium-render's `thread_safe` feature locks nothing (it
/// only marks types `Send + Sync`), so this is the only serialization there
/// is. A call that bypassed it raced another thread inside the library and
/// crashed the process (SIGSEGV, intermittent, the full suite on
/// 2026-09-06).
///
/// Re-entrant on purpose. An owned `PdfDocument` closes its PDFium document
/// in `Drop`, which must also run under this guard; a handle can be dropped
/// inside a guarded section (a write that fails after it has reopened its
/// own output, for instance), and a plain mutex would deadlock there. Other
/// threads are excluded exactly as before.
///
/// Nothing outside the core takes it in production: every public read and
/// write takes it internally, and the core hands it to a host only through
/// `crate::testing`, which the `test-support` feature compiles.
pub(crate) fn operation_guard() -> ReentrantMutexGuard<'static, ()> {
    OPERATIONS.lock()
}

/// Whether `error`, as prose, is this module's refusal to bind — the
/// disable switch or no library found — rather than PDFium rejecting a
/// document. Test-only (`crate::testing`), for host tests that see a
/// message a tool already turned into text; a caller holding a
/// [`PdfError`] checks [`PdfErrorKind::BackendUnavailable`] instead.
#[cfg(any(test, feature = "test-support"))]
pub(crate) fn backend_unavailable(error: &str) -> bool {
    error.contains(DISABLE_ENV) || error.contains(NOT_FOUND)
}

/// The bound library, binding it on first use. Callers hold
/// [`operation_guard`] for as long as they use what it opens.
fn pdfium() -> Result<&'static Pdfium, PdfError> {
    if std::env::var(DISABLE_ENV).ok().as_deref() == Some("1") {
        return Err(PdfError::new(
            PdfErrorKind::BackendUnavailable,
            format!("{DISABLE_ENV}=1"),
        ));
    }
    PDFIUM
        .get_or_try_init(bind)
        .map_err(|error| PdfError::new(PdfErrorKind::BackendUnavailable, error))
}

/// Open a PDF from bytes the caller already holds, with the host's
/// password when it gave one. PDFium retains the vector for the document's
/// lifetime. Caller holds [`operation_guard`].
pub(super) fn open_bytes(
    bytes: Vec<u8>,
    password: Option<&PdfPassword>,
) -> Result<PdfiumDocument<'static>, PdfError> {
    pdfium()?
        .load_pdf_from_byte_vec(bytes, password.map(PdfPassword::expose))
        .map_err(|error| {
            open_refusal(
                &error,
                password.is_some(),
                format!("Could not open PDF bytes: {error}"),
            )
        })
}

/// Why PDFium would not open a document. It reports a user password it
/// was not given, or one that authenticates neither as the user nor as the
/// owner, as `PasswordError`, and an unknown security handler as
/// `SecurityError`; everything else it could not parse is malformed. The
/// message is PDFium's error name, never the password.
fn open_refusal(error: &PdfiumError, password_given: bool, message: String) -> PdfError {
    let kind = match error {
        PdfiumError::PdfiumLibraryInternalError(PdfiumInternalError::PasswordError) => {
            if password_given {
                PdfErrorKind::PasswordIncorrect
            } else {
                PdfErrorKind::PasswordRequired
            }
        }
        PdfiumError::PdfiumLibraryInternalError(PdfiumInternalError::SecurityError) => {
            PdfErrorKind::Unsupported
        }
        _ => PdfErrorKind::Malformed,
    };
    PdfError::new(kind, message)
}

/// An empty PDF, which split and merge fill with copied pages. Caller
/// holds [`operation_guard`].
pub(super) fn create_document() -> Result<PdfiumDocument<'static>, PdfError> {
    pdfium()?
        .create_new_pdf()
        .map_err(|error| PdfError::backend(format!("Could not create a PDF: {error}")))
}

/// Open a PDF PDFium reads lazily from `reader`, which it keeps for the
/// document's lifetime. Caller holds [`operation_guard`].
pub(super) fn open_reader(
    reader: impl std::io::Read + std::io::Seek + 'static,
    password: Option<&PdfPassword>,
) -> Result<PdfiumDocument<'static>, PdfError> {
    pdfium()?
        .load_pdf_from_reader(reader, password.map(PdfPassword::expose))
        .map_err(|error| {
            let message = format!("Could not open PDF with pdfium: {error}");
            match error {
                // PDFium could not read the source, which says nothing
                // about its contents.
                PdfiumError::PdfiumLibraryInternalError(PdfiumInternalError::FileError) => {
                    PdfError::io(message)
                }
                error => open_refusal(&error, password.is_some(), message),
            }
        })
}

/// The library file [`bind`] loaded, when it came from a candidate path
/// rather than the system search. Render goldens hash it as their
/// provenance: the local dylib carries no version string.
#[cfg(test)]
pub(crate) fn bound_library() -> Option<&'static std::path::Path> {
    BOUND_LIBRARY.get().map(PathBuf::as_path)
}

fn bind() -> Result<Pdfium, String> {
    for candidate in library_candidates() {
        let library = if candidate.is_dir() {
            Pdfium::pdfium_platform_library_name_at_path(&candidate)
        } else {
            candidate
        };
        match Pdfium::bind_to_library(&library).map(Pdfium::new) {
            Ok(pdfium) => {
                let _ = BOUND_LIBRARY.set(library);
                return Ok(pdfium);
            }
            Err(PdfiumError::PdfiumLibraryBindingsAlreadyInitialized) => {
                return Ok(Pdfium::default());
            }
            Err(_) => {}
        }
    }
    Pdfium::bind_to_system_library()
        .map(Pdfium::new)
        .map_err(|error| {
            format!(
                "{NOT_FOUND} (set {LIBRARY_DIR_ENV} to the directory that holds it, or have \
                 the host call configure_library_candidates); the system library failed too: \
                 {error}"
            )
        })
}

fn library_candidates() -> Vec<PathBuf> {
    let mut candidates = CANDIDATES.lock().clone();
    for variable in [LIBRARY_DIR_ENV, DYNAMIC_LIB_ENV] {
        if let Ok(path) = std::env::var(variable) {
            candidates.push(PathBuf::from(path));
        }
    }
    candidates
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::test_support;

    /// The library file the parent hands its child as the one candidate.
    const TEST_LIBRARY_ENV: &str = "GLASSPDF_TEST_LIBRARY";
    const BINDING_CHECKED: &str = "BINDING CHECKED:";

    /// A fresh process binds from the host's candidates, after failing
    /// without them and without caching that failure; ignores a
    /// configuration once bound; and refuses every call while
    /// `GLASSPDF_DISABLE_PDFIUM=1`, bound or not. Binding is process-wide
    /// and happens once, and the switch is an environment variable, so all
    /// of it runs in a child with a clean environment rather than racing
    /// this binary's other tests.
    #[test]
    fn binding_follows_the_configured_candidates_and_the_disable_switch() {
        if test_support::is_child() {
            return bind_in_this_process();
        }
        let library = match pdfium() {
            Ok(_) => bound_library(),
            Err(error) => {
                eprintln!("UNVERIFIED PDFium binding: PDFium unavailable: {error}");
                return;
            }
        };
        let Some(library) = library else {
            eprintln!("UNVERIFIED PDFium binding: bound a system library, no file to hand on");
            return;
        };
        let run = test_support::run_child(
            "backend::tests::binding_follows_the_configured_candidates_and_the_disable_switch",
            &[(TEST_LIBRARY_ENV, &library.to_string_lossy())],
            std::time::Duration::from_secs(20),
            None,
        );
        match run.outcome {
            test_support::ChildOutcome::Exited(0) => assert!(
                run.output.contains(BINDING_CHECKED),
                "the child exited green without reporting an outcome"
            ),
            test_support::ChildOutcome::Exited(test_support::UNVERIFIED_EXIT) => {
                eprintln!("UNVERIFIED PDFium binding: the child found a system library");
            }
            outcome => panic!("the binding child ended {outcome:?}; its output is above"),
        }
    }

    fn bind_in_this_process() {
        let library = PathBuf::from(std::env::var(TEST_LIBRARY_ENV).unwrap());
        // Single-threaded child (`--test-threads=1`): nothing else reads the
        // environment while it changes.
        for variable in [LIBRARY_DIR_ENV, DYNAMIC_LIB_ENV, DISABLE_ENV] {
            std::env::remove_var(variable);
        }
        match pdfium() {
            Err(error) => {
                assert_eq!(error.kind, PdfErrorKind::BackendUnavailable, "{error}");
                // The refusal names the input that would have found the
                // library, and a host's prose check still recognises it.
                assert!(error.message.contains(LIBRARY_DIR_ENV), "{error}");
                assert!(backend_unavailable(&error.message), "{error}");
            }
            Ok(_) => {
                assert_eq!(bound_library(), None);
                eprintln!("UNVERIFIED PDFium binding: a system library bound first");
                std::process::exit(test_support::UNVERIFIED_EXIT);
            }
        }
        assert!(configure_library_candidates(vec![
            PathBuf::from("/nonexistent/libpdfium"),
            library.clone(),
        ]));
        pdfium().expect("the configured candidate binds");
        assert_eq!(bound_library(), Some(library.as_path()));
        assert!(
            !configure_library_candidates(Vec::new()),
            "a configuration after binding must report it changed nothing"
        );
        pdfium().expect("still bound after a refused configuration");

        std::env::set_var(DISABLE_ENV, "1");
        let error = pdfium().map(|_| ()).unwrap_err();
        assert_eq!(error.kind, PdfErrorKind::BackendUnavailable, "{error}");
        // The public API reports the switch by kind, not by prose: bytes
        // that open once the switch is off are refused as unavailable, not
        // as malformed.
        let bytes = crate::corpus::fixture("long.pdf");
        let error = crate::PdfDocument::open(bytes.clone()).unwrap_err();
        assert_eq!(error.kind, PdfErrorKind::BackendUnavailable, "{error}");
        std::env::remove_var(DISABLE_ENV);
        crate::PdfDocument::open(bytes).expect("the same bytes open with the switch off");
        pdfium().expect("the switch off again");
        eprintln!("{BINDING_CHECKED} {}", library.display());
    }
}
