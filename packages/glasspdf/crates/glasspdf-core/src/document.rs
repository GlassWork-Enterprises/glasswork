//! The owned GlassPDF handle: a document, its source, a revision.
//!
//! This is the boundary the canonical plan calls "bytes at the engine
//! boundary". A host resolves paths, uploads or object references to bytes,
//! or to a reader over them, and hands them here; nothing in this file knows
//! what a filesystem is, and the boundary lock keeps it that way. Several
//! documents may be open at once and are independent of each other.
//!
//! There are two constructors and one type:
//!
//! - [`PdfDocument::open`] takes the bytes. PDFium takes ownership of the
//!   vector it is given and offers no way to read it back, so the handle
//!   keeps a second copy for revision checks and for the scratch copies that
//!   writes are applied to: one extra copy of the file per open handle.
//!   Opening walks every page, so a damaged page refuses the open.
//! - [`PdfDocument::open_reader`] takes a host reader, which PDFium reads
//!   lazily: the handle holds no copy of the file, and opening neither hashes
//!   it nor walks its pages, so a one-page read costs the same on a long
//!   document as on a short one. The revision is hashed from the reader the
//!   first time it is asked for, and a write, or [`PdfDocument::bytes`],
//!   reads the whole source when it needs it. A damaged page is refused by
//!   the read that reaches it. The reader must yield the same bytes for the
//!   handle's life. GlassWork's registry stat-checks the file before each
//!   call and its `capture_table` re-hashes around the read; its other
//!   per-call reads trust the file, as PDFium's own file loader did.
//!
//! Each has a `_with_password` twin for a document encrypted with a user
//! password. The handle keeps the host's [`PdfPassword`] (one zeroed-on-drop
//! copy, shared with the documents its writes return), because every write
//! reparses the source and reopens its output, and both need it. A write's
//! output stays encrypted under the same password and `/P` (measured,
//! `encrypted_save_behavior_is_measured`), so the host reopens those bytes
//! with the password it already holds.
//!
//! PDFium's process-wide serialization is a backend concern and stays one:
//! every method takes the operation guard internally, so a caller holding two
//! handles never has to know the native library is single-threaded.

use std::borrow::Cow;
use std::io::{Read, Seek, SeekFrom};
use std::sync::Arc;

use once_cell::sync::OnceCell;
use parking_lot::Mutex;
use pdfium_render::prelude::PdfDocument as PdfiumDocument;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

use super::{
    backend, pdfium, structure, PdfAccessPermissions, PdfAnchor, PdfCapabilities, PdfError,
    PdfErrorKind, PdfFontCensus, PdfHooks, PdfLimits, PdfMetadataInfo, PdfOutline, PdfPageContent,
    PdfPageDescriptor, PdfPassword, PdfResolvedAnchor, PdfSearchHit, PdfStructure, PdfTextLayer,
    SystemHooks, PERMISSION_REFUSAL,
};

/// The `/P` permission a write needs. Each write names its own, so a
/// refusal can say which permission the document denies.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum PdfWritePermission {
    /// `overlay`: drawing into page content.
    ModifyContents,
    /// `annotate`.
    Annotate,
    /// `fill_form`.
    FillForms,
    /// `rotate`, `split`, `merge`: inserting, rotating or copying pages.
    Assemble,
}

impl PdfWritePermission {
    fn granted_by(self, permissions: &PdfAccessPermissions) -> bool {
        match self {
            Self::ModifyContents => permissions.modify_contents,
            Self::Annotate => permissions.annotate,
            Self::FillForms => permissions.fill_forms,
            Self::Assemble => permissions.assemble,
        }
    }

    /// The `PdfAccessPermissions` field on the wire.
    fn wire_name(self) -> &'static str {
        match self {
            Self::ModifyContents => "modify_contents",
            Self::Annotate => "annotate",
            Self::FillForms => "fill_forms",
            Self::Assemble => "assemble",
        }
    }
}

/// Content-addressed identity of one set of PDF bytes. Two handles opened
/// from equal bytes carry equal revisions; every write produces a new one.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
pub struct PdfRevision {
    /// `byteSize` and `contentHash` are the legacy spellings, still read:
    /// published manifests on disk carry them.
    #[serde(alias = "byteSize")]
    pub byte_size: u64,
    #[serde(alias = "contentHash")]
    pub content_hash: String,
}

impl PdfRevision {
    pub fn of(bytes: &[u8]) -> Self {
        Self {
            byte_size: bytes.len() as u64,
            content_hash: format!("{:x}", Sha256::digest(bytes)),
        }
    }
}

/// An opened PDF. Owns its source, its revision, and the live PDFium
/// document; never touches a path.
pub struct PdfDocument {
    // `Option` only so `Drop` can close the PDFium document *inside* the
    // guarded body: `Drop::drop` runs before fields are dropped, so a guard
    // taken there would otherwise be released before the close happened.
    // Never `None` on a live handle.
    inner: Option<PdfiumDocument<'static>>,
    source: PdfSource,
    /// Set at open for bytes; hashed from the reader on first use.
    revision: OnceCell<PdfRevision>,
    page_count: usize,
    /// The page descriptors: the open's own walk for bytes, the first
    /// `pages` call's for a reader. A handle's bytes never change.
    pages: OnceCell<Vec<PdfPageDescriptor>>,
    /// The host's cancellation, progress, clock and ids; [`SystemHooks`]
    /// until [`with_hooks`](PdfDocument::with_hooks) binds others.
    hooks: Arc<dyn PdfHooks>,
    /// The host's password, for the scratch copies writes reparse and the
    /// outputs they reopen. Never printed: `Debug` below leaves it out.
    password: Option<Arc<PdfPassword>>,
}

/// Where a handle's bytes come from.
enum PdfSource {
    /// A copy of the bytes PDFium was given.
    Bytes(Arc<[u8]>),
    /// The host's reader, shared with PDFium, which reads it lazily.
    Reader(SharedReader),
}

/// A reader any [`PdfDocument::open_reader`] caller can hand over.
trait SourceReader: Read + Seek + Send {}

impl<R: Read + Seek + Send> SourceReader for R {}

/// One host reader, shared by PDFium's lazy loads and this handle's own
/// hash and materialization. Every use runs under the PDFium guard, which
/// is what keeps a read's seek and its read together; the mutex only makes
/// the handle `Sync`.
#[derive(Clone)]
struct SharedReader(Arc<Mutex<Box<dyn SourceReader>>>);

impl Read for SharedReader {
    fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
        self.0.lock().read(buf)
    }
}

impl Seek for SharedReader {
    fn seek(&mut self, position: SeekFrom) -> std::io::Result<u64> {
        self.0.lock().seek(position)
    }
}

/// The largest single read of a source reader: bounded, so hashing a large
/// file never holds more of it than this.
const READ_CHUNK_BYTES: usize = 1 << 20;

fn source_read_failed(error: std::io::Error) -> PdfError {
    PdfError::io(format!("Could not read the PDF source: {error}"))
}

impl SharedReader {
    /// The source's length, from a seek to its end. Caller holds the PDFium
    /// guard.
    fn byte_len(&self) -> Result<usize, PdfError> {
        let end = self
            .0
            .lock()
            .seek(SeekFrom::End(0))
            .map_err(source_read_failed)?;
        // Only a 32-bit host can fail this; it grows the copy instead.
        Ok(usize::try_from(end).unwrap_or(0))
    }

    /// Every byte from the start, in chunks, to `sink`. Caller holds the
    /// PDFium guard.
    fn stream(&self, mut sink: impl FnMut(&[u8])) -> Result<u64, PdfError> {
        let mut reader = self.0.lock();
        reader
            .seek(SeekFrom::Start(0))
            .map_err(source_read_failed)?;
        let mut chunk = vec![0; READ_CHUNK_BYTES];
        let mut total = 0u64;
        loop {
            match reader.read(&mut chunk) {
                Ok(0) => return Ok(total),
                Ok(read) => {
                    sink(&chunk[..read]);
                    total += read as u64;
                }
                Err(error) if error.kind() == std::io::ErrorKind::Interrupted => {}
                Err(error) => return Err(source_read_failed(error)),
            }
        }
    }
}

impl std::fmt::Debug for PdfDocument {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("PdfDocument")
            .field("revision", &self.revision.get())
            .field("page_count", &self.page_count)
            .finish_non_exhaustive()
    }
}

fn encrypted_refusal(message: String) -> PdfError {
    PdfError::new(PdfErrorKind::EncryptedRewriteRefused, message)
}

fn guard() -> parking_lot::ReentrantMutexGuard<'static, ()> {
    backend::operation_guard()
}

impl Drop for PdfDocument {
    /// Closing a PDFium document is PDFium work like any other and runs
    /// under the same guard. pdfium-render's `thread_safe` feature locks
    /// nothing — it only marks types `Send + Sync` — so this guard is the
    /// sole serialization of a single-threaded native library, and a close
    /// that ran outside it while another thread was mid-operation crashed
    /// the process (SIGSEGV, intermittent, measured in the full suite on
    /// 2026-09-06). The guard is re-entrant, so a drop inside a guarded
    /// section is fine too.
    fn drop(&mut self) {
        let _guard = guard();
        drop(self.inner.take());
    }
}

impl PdfDocument {
    /// Open a document from bytes. Fails, rather than returning an empty
    /// handle, for bytes PDFium cannot parse, a document with no pages, or a
    /// page PDFium cannot load.
    ///
    /// The open loads every page, so a host that can be stopped opens with
    /// [`open_with_hooks`](Self::open_with_hooks) instead: `open` then
    /// [`with_hooks`](Self::with_hooks) binds the hooks only after that walk.
    pub fn open(bytes: Vec<u8>) -> Result<Self, PdfError> {
        Self::open_with_hooks(bytes, Arc::new(SystemHooks))
    }

    /// [`open`](Self::open) with `hooks` bound before its page walk, so a
    /// Stop reaches the open itself and every later call on the handle.
    pub fn open_with_hooks(bytes: Vec<u8>, hooks: Arc<dyn PdfHooks>) -> Result<Self, PdfError> {
        Self::open_bytes(bytes, None, hooks)
    }

    /// [`open_with_hooks`](Self::open_with_hooks) for a document encrypted
    /// with a user password, with the host's `password` (see
    /// [`PdfPassword`] for where it may come from). A wrong password is
    /// `PasswordIncorrect`. The owner password opens the document too, and
    /// PDFium then grants every `/P` permission. The handle keeps the
    /// password for its writes, whose outputs stay encrypted under it.
    pub fn open_with_password(
        bytes: Vec<u8>,
        password: PdfPassword,
        hooks: Arc<dyn PdfHooks>,
    ) -> Result<Self, PdfError> {
        Self::open_bytes(bytes, Some(Arc::new(password)), hooks)
    }

    /// Every bytes-backed open: the public ones, and a write reopening its
    /// saved output with its source's hooks and password.
    pub(super) fn open_bytes(
        bytes: Vec<u8>,
        password: Option<Arc<PdfPassword>>,
        hooks: Arc<dyn PdfHooks>,
    ) -> Result<Self, PdfError> {
        let revision = PdfRevision::of(&bytes);
        Self::open_shared(Arc::from(bytes), revision, password, hooks)
    }

    /// A bytes-backed open that keeps `source` itself, shared with the
    /// caller, as its copy; `revision` must be `source`'s. An edit session
    /// reopens a retained revision this way without a second copy or a
    /// second hash.
    pub(super) fn open_shared(
        source: Arc<[u8]>,
        revision: PdfRevision,
        password: Option<Arc<PdfPassword>>,
        hooks: Arc<dyn PdfHooks>,
    ) -> Result<Self, PdfError> {
        let _guard = guard();
        let inner = backend::open_bytes(source.to_vec(), password.as_deref())?;
        let pages = pdfium::describe_pages(&inner, hooks.as_ref())?;
        Ok(Self {
            inner: Some(inner),
            source: PdfSource::Bytes(source),
            revision: OnceCell::with_value(revision),
            page_count: pages.len(),
            pages: OnceCell::with_value(pages),
            hooks,
            password,
        })
    }

    /// This handle's source bytes as one shared buffer: its own copy for a
    /// handle opened from bytes, the reader's whole source read into a new
    /// one otherwise.
    pub(super) fn shared_bytes(&self) -> Result<Arc<[u8]>, PdfError> {
        match &self.source {
            PdfSource::Bytes(bytes) => Ok(bytes.clone()),
            PdfSource::Reader(_) => Ok(Arc::from(self.bytes()?.into_owned())),
        }
    }

    /// Open a document PDFium reads lazily from `reader`, holding no copy
    /// of it. Fails for a source PDFium cannot parse or one with no pages;
    /// unlike [`open`](Self::open) it loads no page, so a damaged page is
    /// refused by the read that reaches it. See the module documentation
    /// for what the reader must promise.
    pub fn open_reader<R: Read + Seek + Send + 'static>(reader: R) -> Result<Self, PdfError> {
        Self::open_reader_with(reader, None)
    }

    /// [`open_reader`](Self::open_reader) with the host's `password`, as
    /// [`open_with_password`](Self::open_with_password) takes it.
    pub fn open_reader_with_password<R: Read + Seek + Send + 'static>(
        reader: R,
        password: PdfPassword,
    ) -> Result<Self, PdfError> {
        Self::open_reader_with(reader, Some(Arc::new(password)))
    }

    fn open_reader_with<R: Read + Seek + Send + 'static>(
        reader: R,
        password: Option<Arc<PdfPassword>>,
    ) -> Result<Self, PdfError> {
        let _guard = guard();
        let reader = SharedReader(Arc::new(Mutex::new(Box::new(reader))));
        let inner = backend::open_reader(reader.clone(), password.as_deref())?;
        let page_count = usize::try_from(inner.pages().len()).unwrap_or(0);
        if page_count == 0 {
            return Err(PdfError::new(
                PdfErrorKind::Malformed,
                "PDF contains no pages.",
            ));
        }
        Ok(Self {
            inner: Some(inner),
            source: PdfSource::Reader(reader),
            revision: OnceCell::new(),
            page_count,
            pages: OnceCell::new(),
            hooks: Arc::new(SystemHooks),
            password,
        })
    }

    /// Bind the host's [`PdfHooks`] to this handle: every later page walk
    /// and transaction on it, and every document a write derives from it,
    /// asks them whether to stop, reports progress to them, and stamps
    /// their clock and ids. A host shares one handle across callers only
    /// with hooks that suit all of them.
    pub fn with_hooks(mut self, hooks: Arc<dyn PdfHooks>) -> Self {
        self.hooks = hooks;
        self
    }

    pub(super) fn hooks(&self) -> &Arc<dyn PdfHooks> {
        &self.hooks
    }

    /// The host's password this handle was opened with, which a write's
    /// output is reopened with.
    pub(super) fn password(&self) -> Option<&Arc<PdfPassword>> {
        self.password.as_ref()
    }

    pub(super) fn inner(&self) -> &PdfiumDocument<'static> {
        self.inner
            .as_ref()
            .expect("a live handle always holds its document")
    }

    /// A fresh PDFium parse of this handle's bytes for a write to mutate.
    /// PDFium mutates in place, so operating on `inner` would make `&self`
    /// a lie; the scratch copy keeps every write a pure function of one
    /// revision. Caller holds the guard.
    pub(super) fn scratch(&self) -> Result<PdfiumDocument<'static>, PdfError> {
        self.ensure_rewrite_allowed()?;
        backend::open_bytes(self.bytes()?.into_owned(), self.password.as_deref())
    }

    /// Caller holds the PDFium guard. Saving and page copying cannot retain a
    /// digital signature's byte ranges; refuse before producing an apparently
    /// signed output. Reading the original remains available.
    pub(super) fn ensure_rewrite_allowed(&self) -> Result<(), PdfError> {
        if pdfium::has_signature_values(self.inner()) {
            return Err(PdfError::new(
                PdfErrorKind::SignedRewriteRefused,
                "This PDF contains a digital signature value. GlassPDF cannot preserve \
                signatures when rewriting or copying pages, so this edit was refused. Obtain \
                an unsigned original to edit; the signed source remains readable and unchanged.",
            ));
        }
        Ok(())
    }

    /// Caller holds the PDFium guard. Refuse a write the document's `/P`
    /// denies, or any write when the permissions cannot be read — before a
    /// scratch copy is made, so a refused write reads and writes nothing.
    pub(super) fn ensure_permitted(
        &self,
        action: &str,
        permission: PdfWritePermission,
    ) -> Result<(), PdfError> {
        let needed = permission.wire_name();
        match pdfium::access_permissions(self.inner()) {
            Some(permissions) if permission.granted_by(&permissions) => Ok(()),
            Some(_) => Err(encrypted_refusal(format!(
                "{PERMISSION_REFUSAL}: {action} needs the {needed} permission, which this \
                 PDF's /P denies. Nothing was written; the source remains readable and \
                 unchanged. Ask for a copy without that restriction."
            ))),
            None => Err(encrypted_refusal(format!(
                "{PERMISSION_REFUSAL}: {action} needs the {needed} permission, but GlassPDF \
                 cannot read this PDF's permissions (an encryption revision other than R2-R4, \
                 such as AES-256), so it refuses rather than guess. Nothing was written."
            ))),
        }
    }

    /// Caller holds the PDFium guard. Split and merge copy pages into a new
    /// document that carries no `/Encrypt`, so their output would drop every
    /// restriction an encrypted source's `/P` sets (measured 2026-09-28:
    /// split parts and merge output of `encrypted-owner-only.pdf` reported
    /// printing allowed). Writes that save a scratch copy of the source keep
    /// its `/Encrypt` and `/P`; these two cannot, so an encrypted source is
    /// refused — permissions unreadable (R5/R6) included.
    pub(super) fn ensure_unencrypted_for_new_document(&self, action: &str) -> Result<(), PdfError> {
        match pdfium::access_permissions(self.inner()) {
            Some(permissions) if !permissions.encrypted => Ok(()),
            _ => Err(encrypted_refusal(format!(
                "{PERMISSION_REFUSAL}: {action} copies pages into a new, unencrypted document, \
                 which would drop this encrypted PDF's /P restrictions. Nothing was written; \
                 the source remains readable and unchanged."
            ))),
        }
    }

    /// This handle's content-addressed revision. A reader-backed handle
    /// hashes its source the first time this is asked, streaming it in
    /// bounded chunks, and answers from that hash afterwards.
    pub fn revision(&self) -> Result<&PdfRevision, PdfError> {
        if let Some(revision) = self.revision.get() {
            return Ok(revision);
        }
        // The guard before the cell, never inside its init: `capture_table`
        // and every write report take the guard and then ask for the
        // revision, so a hash that took the guard inside the init would
        // deadlock against them on a shared handle, holding the guard.
        let _guard = guard();
        self.revision.get_or_try_init(|| match &self.source {
            PdfSource::Bytes(bytes) => Ok(PdfRevision::of(bytes)),
            PdfSource::Reader(reader) => {
                let mut hasher = Sha256::new();
                let byte_size = reader.stream(|chunk| hasher.update(chunk))?;
                Ok(PdfRevision {
                    byte_size,
                    content_hash: format!("{:x}", hasher.finalize()),
                })
            }
        })
    }

    /// The exact bytes this handle was opened from. Borrowed for a handle
    /// opened from bytes; read whole from the source for a reader-backed
    /// one, on every call, under the PDFium guard like every read of that
    /// reader.
    pub fn bytes(&self) -> Result<Cow<'_, [u8]>, PdfError> {
        match &self.source {
            PdfSource::Bytes(bytes) => Ok(Cow::Borrowed(bytes)),
            PdfSource::Reader(reader) => {
                let _guard = guard();
                // Sized up front, so the copy never holds twice the file
                // while it doubles.
                let mut bytes = Vec::with_capacity(reader.byte_len()?);
                reader.stream(|chunk| bytes.extend_from_slice(chunk))?;
                Ok(Cow::Owned(bytes))
            }
        }
    }

    pub fn page_count(&self) -> usize {
        self.page_count
    }

    /// Selectable text from this exact revision, never a reopened host path.
    /// Image-only pages have no selectable text; this does not perform OCR.
    pub fn plain_text(&self) -> Result<String, PdfError> {
        let _guard = guard();
        let mut text = String::new();
        for (index, page) in pdfium::each_page(self.inner(), self.hooks.as_ref()).enumerate() {
            let page = page?;
            let page_text = page.text().map_err(|error| {
                PdfError::backend(format!("Could not extract PDF page {}: {error}", index + 1))
            })?;
            if index > 0 {
                text.push('\n');
            }
            text.push_str(&pdfium::all_text(&page_text));
        }
        Ok(text)
    }

    /// What this document supports. Walks pages until it finds text, so
    /// an image-only scan costs a walk of every page's text layer; that
    /// walk honours cancellation, which is the one way this fails.
    pub fn capabilities(&self) -> Result<PdfCapabilities, PdfError> {
        let _guard = guard();
        pdfium::capabilities(self.inner(), self.hooks.as_ref())
    }

    /// `/P` for the password this handle was opened with; `None` when its
    /// security handler revision is one GlassPDF cannot read.
    pub fn permissions(&self) -> Option<PdfAccessPermissions> {
        let _guard = guard();
        pdfium::access_permissions(self.inner())
    }

    /// The fonts the first `max_pages` pages' content draws text with, and
    /// whether each is embedded. A walk of pages like the others: it
    /// honours cancellation and reports progress.
    pub fn fonts(&self, max_pages: usize) -> Result<PdfFontCensus, PdfError> {
        let _guard = guard();
        pdfium::fonts_in(self.inner(), self.hooks.as_ref(), max_pages)
    }

    /// The outline (bookmarks), depth first, at most `max_items` entries.
    /// Loads no page.
    pub fn outline(&self, max_items: usize) -> PdfOutline {
        let _guard = guard();
        structure::outline_of(self.inner(), max_items)
    }

    /// The `/Info` dictionary's standard entries. Loads no page.
    pub fn metadata(&self) -> PdfMetadataInfo {
        let _guard = guard();
        structure::metadata_of(self.inner())
    }

    /// Page `page_number`'s tagged structure elements, pre-order, at most
    /// `max_elements`, and whether the document is tagged at all.
    pub fn structure(
        &self,
        page_number: usize,
        max_elements: usize,
    ) -> Result<PdfStructure, PdfError> {
        let _guard = guard();
        structure::structure_of(self.inner(), page_number, max_elements)
    }

    /// Every page's size, rotation and label. A handle opened from bytes
    /// answers from the walk its open made; a reader-backed one walks its
    /// pages on the first call, which honours cancellation, and keeps the
    /// result of a walk that finished.
    pub fn pages(&self) -> Result<Vec<PdfPageDescriptor>, PdfError> {
        if let Some(pages) = self.pages.get() {
            return Ok(pages.clone());
        }
        // The guard before the cell, as for `revision`.
        let _guard = guard();
        self.pages
            .get_or_try_init(|| pdfium::describe_pages(self.inner(), self.hooks.as_ref()))
            .cloned()
    }

    /// One page as PNG bytes, `target_width_px` clamped to
    /// [`PdfLimits`]' render widths; a raster over `max_render_pixels` is
    /// refused. Rasterization runs under the guard; the encode, which
    /// dominates, deliberately does not.
    pub fn render_page(
        &self,
        page_number: usize,
        target_width_px: u32,
    ) -> Result<Vec<u8>, PdfError> {
        let limits = PdfLimits::CURRENT;
        let width = target_width_px.clamp(limits.min_render_width_px, limits.max_render_width_px);
        let bitmap = {
            let _guard = guard();
            pdfium::render_page_bitmap(self.inner(), page_number, width)?
        };
        super::encode_page_image(bitmap)
    }

    pub fn page_content(&self, page_number: usize) -> Result<PdfPageContent, PdfError> {
        let _guard = guard();
        pdfium::page_content_of(self.inner(), page_number)
    }

    /// One page's full text layer, with [`page_content`](Self::page_content)'s
    /// text spans located in it. Image-only pages have an empty layer; this
    /// does not perform OCR.
    pub fn text_layer(&self, page_number: usize) -> Result<PdfTextLayer, PdfError> {
        let _guard = guard();
        pdfium::text_layer_of(self.inner(), page_number)
    }

    pub fn search(&self, query: &str, max_results: usize) -> Result<Vec<PdfSearchHit>, PdfError> {
        let query = query.trim();
        if query.is_empty() {
            return Ok(Vec::new());
        }
        let _guard = guard();
        let max_results = max_results.clamp(1, PdfLimits::CURRENT.max_search_results);
        pdfium::search_in(self.inner(), self.hooks.as_ref(), query, max_results)
    }

    pub fn resolve_anchor(&self, anchor: &PdfAnchor) -> Result<PdfResolvedAnchor, PdfError> {
        let _guard = guard();
        pdfium::resolve_anchor_in(self.inner(), anchor)
    }

    pub fn table_candidates(&self) -> Result<Vec<glass_tabular::TableCandidate>, PdfError> {
        let _guard = guard();
        pdfium::table_candidates_in(self.inner(), self.hooks.as_ref())
    }

    /// The snapshot carries this handle's revision. There is no re-hash
    /// after the read: bytes cannot move under a handle, and a reader-backed
    /// handle's reader promises not to (GlassWork's path adapter re-hashes
    /// its file around this call).
    pub fn capture_table(&self, id: &str) -> Result<glass_tabular::TableSnapshot, PdfError> {
        let _guard = guard();
        let source_hash = self.revision()?.content_hash.clone();
        pdfium::capture_table_in(self.inner(), self.hooks.as_ref(), id, source_hash)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn fixture_bytes(dir: &std::path::Path, name: &str, body: &str) -> Vec<u8> {
        let bytes = crate::test_support::text_pdf(name, body);
        std::fs::write(dir.join(name), &bytes).unwrap();
        bytes
    }

    fn open_or_skip(bytes: Vec<u8>) -> Option<PdfDocument> {
        match PdfDocument::open(bytes) {
            Ok(document) => Some(document),
            Err(error) if error.is_backend_unavailable() => {
                eprintln!("Skipping owned-handle assertion: {error}");
                None
            }
            Err(error) => panic!("open failed: {error}"),
        }
    }

    #[test]
    fn plain_text_reads_every_page_of_the_owned_revision() {
        let dir = tempfile::tempdir().unwrap();
        let body = (0..50)
            .map(|index| format!("Snapshot line {index}"))
            .collect::<Vec<_>>()
            .join("\n");
        let bytes = fixture_bytes(dir.path(), "snapshot.pdf", &body);
        let expected_revision = PdfRevision::of(&bytes);
        let Some(document) = open_or_skip(bytes) else {
            return;
        };
        std::fs::remove_file(dir.path().join("snapshot.pdf")).unwrap();
        let text = document.plain_text().unwrap();
        assert!(text.contains("Snapshot line 0"));
        assert!(text.contains("Snapshot line 49"));
        assert_eq!(document.revision().unwrap(), &expected_revision);
    }

    /// The two constructors are one type answering one way: a handle that
    /// PDFium reads lazily from a file gives the pages, revision, bytes,
    /// capabilities, content, search hits and anchors of a handle opened
    /// from the same file's bytes.
    #[test]
    fn open_from_a_reader_answers_the_same_as_open_from_bytes() {
        let dir = tempfile::tempdir().unwrap();
        let body = (1..=60)
            .map(|line| {
                if line == 50 {
                    "launch critical needle".to_string()
                } else {
                    format!("Handle fixture line {line}")
                }
            })
            .collect::<Vec<_>>()
            .join("\n");
        let bytes = fixture_bytes(dir.path(), "handle.pdf", &body);
        let path = dir.path().join("handle.pdf");
        let Some(document) = open_or_skip(bytes.clone()) else {
            return;
        };
        let lazy = PdfDocument::open_reader(std::fs::File::open(&path).unwrap()).unwrap();

        assert_eq!(document.page_count(), 2);
        assert_eq!(lazy.page_count(), 2);
        assert_eq!(document.pages().unwrap(), lazy.pages().unwrap());
        assert_eq!(document.revision().unwrap(), lazy.revision().unwrap());
        assert_eq!(document.bytes().unwrap(), bytes.as_slice());
        assert_eq!(lazy.bytes().unwrap(), bytes.as_slice());
        assert_eq!(
            document.capabilities().unwrap(),
            lazy.capabilities().unwrap()
        );
        assert_eq!(document.permissions(), lazy.permissions());

        assert_eq!(
            document.page_content(2).unwrap(),
            lazy.page_content(2).unwrap()
        );

        let hits = document.search("launch critical needle", 10).unwrap();
        assert_eq!(hits, lazy.search("launch critical needle", 10).unwrap());
        assert_eq!(hits.len(), 1);
        assert!(document.search("   ", 10).unwrap().is_empty());

        let anchor = PdfAnchor::Pdf {
            page_number: 2,
            bbox: None,
            text: Some("launch critical needle".to_string()),
        };
        assert_eq!(
            document.resolve_anchor(&anchor).unwrap(),
            lazy.resolve_anchor(&anchor).unwrap()
        );

        let png = document.render_page(2, 800).unwrap();
        assert_eq!(&png[..8], b"\x89PNG\r\n\x1a\n");
        assert_eq!(png, lazy.render_page(2, 800).unwrap());
    }

    /// Counts the bytes a reader hands out and, once told to, fails every
    /// read and seek, as a file on a disconnected volume would.
    struct CountingReader {
        inner: std::io::Cursor<Vec<u8>>,
        read: Arc<std::sync::atomic::AtomicU64>,
        failing: Arc<std::sync::atomic::AtomicBool>,
    }

    impl CountingReader {
        #[allow(clippy::type_complexity)]
        fn over(
            bytes: Vec<u8>,
        ) -> (
            Self,
            Arc<std::sync::atomic::AtomicU64>,
            Arc<std::sync::atomic::AtomicBool>,
        ) {
            let read = Arc::new(std::sync::atomic::AtomicU64::new(0));
            let failing = Arc::new(std::sync::atomic::AtomicBool::new(false));
            let reader = Self {
                inner: std::io::Cursor::new(bytes),
                read: read.clone(),
                failing: failing.clone(),
            };
            (reader, read, failing)
        }

        fn check(&self) -> std::io::Result<()> {
            if self.failing.load(std::sync::atomic::Ordering::SeqCst) {
                return Err(std::io::Error::other("the volume went away"));
            }
            Ok(())
        }
    }

    impl Read for CountingReader {
        fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
            self.check()?;
            let read = self.inner.read(buf)?;
            self.read
                .fetch_add(read as u64, std::sync::atomic::Ordering::SeqCst);
            Ok(read)
        }
    }

    impl Seek for CountingReader {
        fn seek(&mut self, position: SeekFrom) -> std::io::Result<u64> {
            self.check()?;
            self.inner.seek(position)
        }
    }

    /// The reader constructor is lazy: opening a long document and reading
    /// one page reads a fraction of it, and the revision is not computed
    /// until asked for. Asked, it streams the whole source and equals the
    /// byte revision, and a write materializes the source and names that
    /// revision.
    #[test]
    fn a_reader_backed_handle_reads_what_it_needs_and_hashes_on_demand() {
        use std::sync::atomic::Ordering::SeqCst;
        let dir = tempfile::tempdir().unwrap();
        let bytes = std::fs::read(super::super::tests::text_pdf_of_pages(dir.path(), 480)).unwrap();
        let total = bytes.len() as u64;
        let (reader, read, _) = CountingReader::over(bytes.clone());
        let lazy = match PdfDocument::open_reader(reader) {
            Ok(document) => document,
            Err(error) if error.is_backend_unavailable() => {
                eprintln!("Skipping reader laziness assertion: {error}");
                return;
            }
            Err(error) => panic!("open failed: {error}"),
        };
        assert_eq!(lazy.page_count(), 480);
        let content = lazy.page_content(240).unwrap();
        assert!(!content.text_spans.is_empty());
        let after_one_page = read.load(SeqCst);
        eprintln!("reader open and one page read {after_one_page} of {total} bytes");
        assert!(
            after_one_page * 2 < total,
            "open and one page read {after_one_page} of {total} bytes"
        );
        assert!(lazy.revision.get().is_none(), "the open hashed the source");

        assert_eq!(lazy.revision().unwrap(), &PdfRevision::of(&bytes));
        assert!(read.load(SeqCst) >= after_one_page + total);
        let (_, report) = lazy.rotate(90, None).unwrap();
        assert_eq!(report.source_revision, PdfRevision::of(&bytes));
    }

    /// The reader-backed revision streams the source in bounded chunks and
    /// must equal the byte revision for a source longer than one chunk.
    /// No PDFium needed.
    #[test]
    fn a_reader_revision_streams_every_chunk_of_a_long_source() {
        let bytes = (0..(3 * READ_CHUNK_BYTES) + 12_345)
            .map(|index| (index % 251) as u8)
            .collect::<Vec<_>>();
        let reader = SharedReader(Arc::new(Mutex::new(Box::new(std::io::Cursor::new(
            bytes.clone(),
        )))));
        let mut hasher = Sha256::new();
        let mut copied = Vec::new();
        let total = reader
            .stream(|chunk| {
                hasher.update(chunk);
                copied.extend_from_slice(chunk);
            })
            .unwrap();
        assert_eq!(total, bytes.len() as u64);
        assert_eq!(copied, bytes);
        assert_eq!(
            format!("{:x}", hasher.finalize()),
            PdfRevision::of(&bytes).content_hash
        );
    }

    /// A reader that fails after the open is an `Io` failure wherever the
    /// handle reads its whole source, and form traits it cannot scan are
    /// unknown rather than guessed.
    #[test]
    fn a_reader_that_fails_after_open_is_an_io_error() {
        let Some(bytes) =
            crate::corpus::open_fixture("long.pdf").map(|_| crate::corpus::fixture("long.pdf"))
        else {
            return;
        };
        let (reader, _, failing) = CountingReader::over(bytes);
        let lazy = PdfDocument::open_reader(reader).unwrap();
        failing.store(true, std::sync::atomic::Ordering::SeqCst);
        let error = lazy.revision().unwrap_err();
        assert_eq!(error.kind, PdfErrorKind::Io, "{error}");
        assert!(error.message.contains("the volume went away"), "{error}");
        let error = lazy.bytes().unwrap_err();
        assert_eq!(error.kind, PdfErrorKind::Io, "{error}");
        let traits = lazy.form_traits();
        assert_eq!(traits.usage_rights_signature, None);
        assert_eq!(traits.sig_flags_append_only, None);
    }

    /// One reader-backed handle shared across threads, as the registry
    /// shares its `Arc<PdfDocument>`. A thread that holds the PDFium guard
    /// and then asks for the revision, as `capture_table` and every write
    /// report do, must not deadlock against a thread whose first
    /// `revision()` is hashing. With the hash taking the guard inside the
    /// cell's init, the sleep makes this deadlock every run, and the guard
    /// stays held for the rest of the process.
    #[test]
    fn a_shared_reader_handle_hashes_without_deadlocking_a_guard_holder() {
        use std::sync::mpsc;
        use std::time::Duration;
        let Some(bytes) =
            crate::corpus::open_fixture("long.pdf").map(|_| crate::corpus::fixture("long.pdf"))
        else {
            return;
        };
        let expected = PdfRevision::of(&bytes);
        let handle = Arc::new(PdfDocument::open_reader(std::io::Cursor::new(bytes)).unwrap());

        let (holding_tx, holding) = mpsc::channel();
        let (holder_tx, holder) = mpsc::channel();
        let shared = handle.clone();
        std::thread::spawn(move || {
            let _guard = backend::operation_guard();
            holding_tx.send(()).unwrap();
            // Long enough for the other thread to reach `revision()` first.
            std::thread::sleep(Duration::from_millis(300));
            let _ = shared.capture_table("no-such-table");
            holder_tx.send(shared.revision().cloned()).ok();
        });
        holding.recv().unwrap();
        let (hasher_tx, hasher) = mpsc::channel();
        let shared = handle.clone();
        std::thread::spawn(move || {
            hasher_tx.send(shared.revision().cloned()).ok();
        });

        let deadline = Duration::from_secs(20);
        let holder = holder.recv_timeout(deadline);
        let hasher = hasher.recv_timeout(deadline);
        assert!(
            holder.is_ok() && hasher.is_ok(),
            "deadlock with the PDFium guard held: guard holder {holder:?}, hasher {hasher:?}"
        );
        assert_eq!(holder.unwrap().unwrap(), expected);
        assert_eq!(hasher.unwrap().unwrap(), expected);
    }

    /// One type, one invariant: neither constructor hands back a handle
    /// with no pages.
    #[test]
    fn both_constructors_refuse_a_document_with_no_pages() {
        let bytes = crate::assemble_pdf(&[
            "<< /Type /Catalog /Pages 2 0 R >>".to_string(),
            "<< /Type /Pages /Kids [] /Count 0 >>".to_string(),
        ]);
        for (constructor, result) in [
            ("open", PdfDocument::open(bytes.clone())),
            (
                "open_reader",
                PdfDocument::open_reader(std::io::Cursor::new(bytes.clone())),
            ),
        ] {
            match result {
                Err(error) if error.is_backend_unavailable() => {
                    eprintln!("Skipping empty-document refusal: {error}");
                    return;
                }
                Err(error) => {
                    assert_eq!(
                        error.kind,
                        PdfErrorKind::Malformed,
                        "{constructor}: {error}"
                    );
                    assert!(error.message.contains("no pages"), "{constructor}: {error}");
                }
                Ok(document) => panic!("{constructor} opened {document:?}"),
            }
        }
    }

    #[test]
    fn two_documents_coexist_and_each_answers_for_itself() {
        let dir = tempfile::tempdir().unwrap();
        let alpha = fixture_bytes(
            dir.path(),
            "alpha.pdf",
            "alpha only text\nsecond alpha line",
        );
        let beta = fixture_bytes(dir.path(), "beta.pdf", "beta only text\nsecond beta line");
        let Some(a) = open_or_skip(alpha) else {
            return;
        };
        let b = PdfDocument::open(beta).unwrap();
        assert_ne!(a.revision(), b.revision());

        // Interleave reads across both handles; each must answer from its
        // own document and neither may be disturbed by the other's use.
        for _ in 0..3 {
            let a_text = a.page_content(1).unwrap();
            let b_text = b.page_content(1).unwrap();
            assert!(a_text
                .text_spans
                .iter()
                .any(|span| span.text.contains("alpha only")));
            assert!(a_text
                .text_spans
                .iter()
                .all(|span| !span.text.contains("beta")));
            assert!(b_text
                .text_spans
                .iter()
                .any(|span| span.text.contains("beta only")));
            assert!(b_text
                .text_spans
                .iter()
                .all(|span| !span.text.contains("alpha")));
            assert_eq!(a.search("beta", 5).unwrap().len(), 0);
            assert_eq!(b.search("beta only", 5).unwrap().len(), 1);
            assert!(!a.render_page(1, 300).unwrap().is_empty());
            assert!(!b.render_page(1, 300).unwrap().is_empty());
        }
        // Dropping one leaves the other whole.
        drop(a);
        assert_eq!(b.page_count(), 1);
        assert_eq!(b.search("beta only", 5).unwrap().len(), 1);
    }

    #[test]
    fn revisions_are_content_addressed() {
        let dir = tempfile::tempdir().unwrap();
        let bytes = fixture_bytes(dir.path(), "rev.pdf", "same bytes");
        let Some(first) = open_or_skip(bytes.clone()) else {
            return;
        };
        let second = PdfDocument::open(bytes).unwrap();
        assert_eq!(first.revision(), second.revision());
        let other = fixture_bytes(dir.path(), "rev2.pdf", "different bytes");
        assert_ne!(
            PdfDocument::open(other).unwrap().revision(),
            first.revision()
        );
        assert_eq!(PdfRevision::of(b"x").byte_size, 1);
    }

    /// A page, anchor or table the document does not have is the caller's
    /// mistake, not a damaged file: `InvalidRequest`, whichever read asks.
    #[test]
    fn reads_outside_the_document_are_invalid_requests() {
        let Some(document) = crate::corpus::open_fixture("long.pdf") else {
            return;
        };
        for page_number in [0, document.page_count() + 1] {
            let anchor = PdfAnchor::Pdf {
                page_number,
                bbox: None,
                text: None,
            };
            for (read, error) in [
                ("page_content", document.page_content(page_number).err()),
                ("render_page", document.render_page(page_number, 160).err()),
                ("resolve_anchor", document.resolve_anchor(&anchor).err()),
            ] {
                let error = error.unwrap_or_else(|| panic!("{read} read page {page_number}"));
                assert_eq!(
                    error.kind,
                    PdfErrorKind::InvalidRequest,
                    "{read} of page {page_number}: {error}"
                );
            }
        }
        let error = document.capture_table("pdf:1:99").unwrap_err();
        assert_eq!(error.kind, PdfErrorKind::InvalidRequest, "{error}");
    }

    #[test]
    fn unparseable_bytes_fail_to_open_with_a_reason() {
        for bytes in [Vec::new(), b"%PDF-1.4\nnot a pdf".to_vec()] {
            match PdfDocument::open(bytes) {
                Ok(document) => panic!("garbage opened as {document:?}"),
                Err(error) if error.is_backend_unavailable() => {
                    eprintln!("Skipping: {error}");
                    return;
                }
                Err(error) => {
                    assert_eq!(error.kind, PdfErrorKind::Malformed, "{error}");
                    assert!(error.message.contains("Could not open"), "{error}");
                }
            }
        }
    }

    #[test]
    fn one_handle_serves_many_pages_without_reopening() {
        // The same 20 page reads through one handle cost the same on a 4x
        // longer document; re-parsing the document for each read would grow
        // with it. Judged as growth, not against a wall-clock ceiling.
        use super::super::tests::{
            assert_growth_within, text_pdf_of_pages, CONSTANT_GROWTH_BOUND, GROWTH_BASE_PAGES,
            GROWTH_STEP,
        };
        let dir = tempfile::tempdir().unwrap();
        let handle = |pages: usize| {
            open_or_skip(std::fs::read(text_pdf_of_pages(dir.path(), pages)).unwrap())
        };
        let Some(small) = handle(GROWTH_BASE_PAGES) else {
            return;
        };
        let large = handle(GROWTH_BASE_PAGES * GROWTH_STEP as usize).unwrap();
        assert_eq!(small.page_count(), GROWTH_BASE_PAGES);
        let twenty_reads = |document: &PdfDocument| {
            let started = std::time::Instant::now();
            for page in (1..=GROWTH_BASE_PAGES).step_by(6) {
                document.page_content(page).unwrap();
            }
            started.elapsed()
        };
        assert_growth_within(
            "20 page reads through one handle",
            CONSTANT_GROWTH_BOUND,
            || twenty_reads(&small),
            || twenty_reads(&large),
        );
    }

    /// A refusal names the permission by its wire field, so the name must be
    /// the one serde writes, and it must be the field `granted_by` reads: a
    /// permissions value granting only that field grants that write, and
    /// one denying only it denies it. No PDFium needed.
    #[test]
    fn write_permission_names_are_the_wire_fields_they_check() {
        use PdfWritePermission::*;
        let every = [ModifyContents, Annotate, FillForms, Assemble];
        // A new variant fails to compile here, which points it at `every`.
        let _exhaustive = |permission: PdfWritePermission| match permission {
            ModifyContents | Annotate | FillForms | Assemble => (),
        };
        let all = PdfAccessPermissions {
            encrypted: true,
            modify_contents: true,
            annotate: true,
            fill_forms: true,
            assemble: true,
            extract: true,
            print: true,
        };
        let wire = serde_json::to_value(all).unwrap();
        for permission in every {
            let name = permission.wire_name();
            assert_eq!(
                wire[name],
                serde_json::json!(true),
                "{name} is not a wire field"
            );
            let with = |value: bool| {
                let mut fields = serde_json::to_value(all).unwrap();
                for (field, granted) in fields.as_object_mut().unwrap() {
                    if field != "encrypted" {
                        *granted = serde_json::json!(if field == name { value } else { !value });
                    }
                }
                serde_json::from_value::<PdfAccessPermissions>(fields).unwrap()
            };
            assert!(
                permission.granted_by(&with(true)),
                "{name} alone must grant it"
            );
            assert!(
                !permission.granted_by(&with(false)),
                "{name} denied must deny it"
            );
        }
    }
}
