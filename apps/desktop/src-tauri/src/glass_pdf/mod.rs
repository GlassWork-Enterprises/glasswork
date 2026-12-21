//! Host adapter over the `glasspdf-core` crate
//! (`packages/glasspdf/crates/glasspdf-core`). It re-exports the core, so
//! every `crate::glass_pdf::` call site keeps its path, and holds what only
//! GlassWork has: files. The core takes bytes or a reader and never names a
//! path; this module turns paths into those, and records what a file adds
//! to a document (its name and modified time) in [`PdfDescriptor`] and
//! [`PdfFileRevision`].
//!
//! The read facades open a reader-backed [`PdfDocument`] over the file for
//! each call, which PDFium reads lazily, so a call on a large scan holds
//! none of it in memory. The write adapters in `paths.rs` read the source
//! whole, because every write starts from a scratch copy of it.

mod paths;

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::UNIX_EPOCH;

use serde::{Deserialize, Serialize};

pub use glasspdf_core::*;
// The core's test helpers (feature `test-support`, enabled for GlassWork's
// tests only), at the paths host tests used before the extraction.
#[cfg(test)]
pub(crate) use glasspdf_core::testing::{
    assemble_pdf, backend_unavailable, operation_guard, pdfium_or_skip, refusal_or_skip, stream,
};
pub(crate) use paths::same_file;
pub use paths::{
    extract_image, form_fields, merge, split, text_census, ExtractImageReport, MergeReport,
    SplitReport,
};

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum PdfFormat {
    Pdf,
}

/// A file's revision: the core's content-addressed [`PdfRevision`] plus
/// the modified time the host polls for changes.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct PdfFileRevision {
    pub byte_size: u64,
    pub modified_millis: u64,
    pub content_hash: String,
}

/// What GlassWork, not the core, can do with an opened PDF. The core
/// returns bytes and never places them; saving them as a version is ours.
#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
pub struct PdfHostCapabilities {
    /// The reader's `glass_pdf_apply_edits` lands verified bytes in the
    /// next `_vNN` sibling (or a process-forked working version), so a
    /// document the core lets the edit mode write (`capabilities.edits`)
    /// is one GlassWork can save as a version.
    pub versioned_saving: bool,
}

impl PdfHostCapabilities {
    pub fn for_document(capabilities: &PdfCapabilities) -> Self {
        Self {
            versioned_saving: capabilities.edits,
        }
    }
}

/// GlassWork's hooks for one GlassPDF call: every page walk and transaction
/// stops at the next page (or edit) once the user presses Stop, which
/// raises the run's flag (`agent_stop`). Without a run the call is never
/// cancelled. Assets, the clock, ids and progress stay the core's
/// defaults: the canonical PDF tools resolve `stamp_image` assets through
/// their host (agent/glass_pdf_tools.rs), never through these hooks.
pub(crate) struct HostHooks {
    run_stop: Option<Arc<AtomicBool>>,
}

impl PdfHooks for HostHooks {
    fn is_cancelled(&self) -> bool {
        self.run_stop
            .as_ref()
            .is_some_and(|flag| flag.load(Ordering::Relaxed))
    }
}

/// The hooks a GlassPDF call runs with: the run's Stop when there is a run,
/// never cancelled otherwise.
pub(crate) fn hooks_for(run_stop: Option<&Arc<AtomicBool>>) -> Arc<dyn PdfHooks> {
    Arc::new(HostHooks {
        run_stop: run_stop.cloned(),
    })
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct PdfDescriptor {
    pub path: String,
    pub title: String,
    pub format: PdfFormat,
    pub capabilities: PdfCapabilities,
    pub host_capabilities: PdfHostCapabilities,
    /// `None` when PDFium opened the file but its security handler revision
    /// is one GlassPDF cannot read permissions from (R5/R6, AES-256); every
    /// write then refuses rather than guess.
    pub permissions: Option<PdfAccessPermissions>,
    pub limits: PdfLimits,
    pub revision: PdfFileRevision,
    pub pages: Vec<PdfPageDescriptor>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum PdfFileStatusKind {
    Unchanged,
    Changed,
    Missing,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct PdfFileStatus {
    pub status: PdfFileStatusKind,
    pub current_revision: Option<PdfFileRevision>,
}

/// A file read, write or stat failed. The core's `Io` kind, which the host
/// adapter builds through the core's public constructor.
fn io_error(message: impl Into<String>) -> PdfError {
    PdfError::new(PdfErrorKind::Io, message)
}

fn invalid_request(message: impl Into<String>) -> PdfError {
    PdfError::new(PdfErrorKind::InvalidRequest, message)
}

/// A reader-backed document over the PDF file at `path`, which PDFium reads
/// lazily for as long as the handle lives. Crate-visible for Workroom's
/// extraction and fixed-width renders in `document_extract`.
pub(crate) fn open_file(path: &Path) -> Result<PdfDocument, PdfError> {
    let file = std::fs::File::open(path).map_err(|error| {
        io_error(format!(
            "Could not open PDF {}: {}",
            path.display(),
            crate::utils::describe_read_error(&error)
        ))
    })?;
    PdfDocument::open_reader(file)
}

/// A path the read facades accept: an existing file named `.pdf`.
fn validated_pdf(path: &str) -> Result<PathBuf, PdfError> {
    let path = validated_file(path)?;
    let is_pdf = path
        .extension()
        .and_then(|value| value.to_str())
        .is_some_and(|value| value.eq_ignore_ascii_case("pdf"));
    if !is_pdf {
        return Err(invalid_request(format!(
            "GlassPDF cannot open {}.",
            path.display()
        )));
    }
    Ok(path)
}

pub fn open(path: &str, hooks: &Arc<dyn PdfHooks>) -> Result<PdfDescriptor, PdfError> {
    let path = validated_pdf(path)?;
    let document = open_file(&path)?.with_hooks(hooks.clone());
    let pages = document.pages()?;
    let capabilities = document.capabilities()?;
    Ok(PdfDescriptor {
        path: path.to_string_lossy().into_owned(),
        title: path
            .file_name()
            .and_then(|value| value.to_str())
            .unwrap_or("PDF document")
            .to_string(),
        format: PdfFormat::Pdf,
        host_capabilities: PdfHostCapabilities::for_document(&capabilities),
        capabilities,
        permissions: document.permissions(),
        limits: PdfLimits::CURRENT,
        revision: file_revision(&path)?,
        pages,
    })
}

/// Renders one page for display, returning the encoded image bytes. The
/// encode, which dominates, runs outside the PDFium lock (see
/// [`PdfDocument::render_page`]).
pub fn render_page(
    path: &str,
    page_number: usize,
    target_width_px: u32,
) -> Result<Vec<u8>, PdfError> {
    let path = validated_pdf(path)?;
    open_file(&path)?.render_page(page_number, target_width_px)
}

/// The width GlassWork's own rasters render at: OCR's page images and
/// artifact_verify's previews of Office files converted to PDF. Their
/// callers pick no width, so a page too tall for it is refused, not
/// narrowed.
pub(crate) const FIXED_RENDER_WIDTH_PX: u32 = 1400;

/// One page rendered to a PNG file by [`render_page_png_to`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct PdfRenderedPng {
    pub path: PathBuf,
    pub page_number: usize,
    pub width: u32,
    pub height: u32,
}

/// One page of the PDF at `path`, rendered at [`FIXED_RENDER_WIDTH_PX`]
/// and written atomically to `glasswork_<stem>_page_<n>.png` in `out_dir`:
/// artifact_verify's preview of an Office file converted to PDF.
pub(crate) fn render_page_png_to(
    path: &Path,
    page_number: usize,
    out_dir: &Path,
) -> Result<PdfRenderedPng, PdfError> {
    write_page_png(&open_file(path)?, path, page_number, out_dir)
}

/// [`render_page_png_to`] on a document already open from `source`, for a
/// caller that renders several of its pages (OCR).
pub(crate) fn write_page_png(
    document: &PdfDocument,
    source: &Path,
    page_number: usize,
    out_dir: &Path,
) -> Result<PdfRenderedPng, PdfError> {
    // The core refuses a page over the pixel budget before it rasterizes
    // anything, and tells a caller that picks the width to ask for a
    // narrower render. These callers cannot, so the refusal says what that
    // means here. `LimitExceeded` is the pixel budget: the only limit a
    // render has.
    let png = document
        .render_page(page_number, FIXED_RENDER_WIDTH_PX)
        .map_err(|error| match error.kind {
            PdfErrorKind::LimitExceeded => PdfError::new(
                PdfErrorKind::LimitExceeded,
                format!(
                    "{RENDER_BUDGET_REFUSAL}: page {page_number} at {FIXED_RENDER_WIDTH_PX} px \
                     wide would be over limits.max_render_pixels ({MAX_RENDER_PIXELS} pixels). \
                     Agent previews and OCR rasterize PDF pages at this fixed width, so this \
                     page is too tall to rasterize. Nothing was rendered."
                ),
            ),
            _ => error,
        })?;
    let (width, height) =
        image::ImageReader::with_format(std::io::Cursor::new(&png), image::ImageFormat::Png)
            .into_dimensions()
            .map_err(|error| {
                PdfError::new(
                    PdfErrorKind::Backend,
                    format!("Could not read the rendered PDF page's size: {error}"),
                )
            })?;
    std::fs::create_dir_all(out_dir)
        .map_err(|error| io_error(format!("Could not create render output directory: {error}")))?;
    let stem = source
        .file_stem()
        .and_then(|value| value.to_str())
        .map(|value| {
            value
                .chars()
                .map(|ch| {
                    if ch.is_ascii_alphanumeric() || ch == '-' || ch == '_' {
                        ch
                    } else {
                        '_'
                    }
                })
                .collect::<String>()
        })
        .filter(|value| !value.is_empty())
        .unwrap_or_else(|| "pdf".to_string());
    let path = out_dir.join(format!("glasswork_{stem}_page_{page_number}.png"));
    crate::utils::write_file_atomically(&path, &png)
        .map_err(|error| io_error(format!("Could not save rendered PDF page: {error}")))?;
    Ok(PdfRenderedPng {
        path,
        page_number,
        width,
        height,
    })
}

/// A page's selectable text and links. Separate from [`render_page`] because
/// nothing here changes with zoom, and thumbnails never ask for it at all.
pub fn page_content(path: &str, page_number: usize) -> Result<PdfPageContent, PdfError> {
    let path = validated_pdf(path)?;
    open_file(&path)?.page_content(page_number)
}

pub fn search(path: &str, query: &str, max_results: usize) -> Result<Vec<PdfSearchHit>, PdfError> {
    if query.trim().is_empty() {
        return Ok(Vec::new());
    }
    let path = validated_pdf(path)?;
    open_file(&path)?.search(query, max_results)
}

pub fn resolve_anchor(path: &str, anchor: &PdfAnchor) -> Result<PdfResolvedAnchor, PdfError> {
    let path = validated_pdf(path)?;
    open_file(&path)?.resolve_anchor(anchor)
}

/// Detect text-layer tables. This is intentionally conservative: image-only
/// and ambiguous visual tables produce no candidate rather than a fabricated
/// spreadsheet.
pub fn table_candidates(
    path: &str,
    hooks: &Arc<dyn PdfHooks>,
) -> Result<Vec<glass_tabular::TableCandidate>, PdfError> {
    discover_tables(path, hooks).map(|(tables, _)| tables)
}

/// Table choices and their revision from one reader-backed discovery. Keep
/// the large-file lazy reader, and refuse a file that changes during the read.
pub fn discover_tables(
    path: &str,
    hooks: &Arc<dyn PdfHooks>,
) -> Result<(Vec<glass_tabular::TableCandidate>, PdfFileRevision), PdfError> {
    let path = validated_pdf(path)?;
    let before = file_revision(&path)?;
    let document = open_file(&path)?.with_hooks(hooks.clone());
    let opened_hash = document.revision()?.content_hash.clone();
    let tables = document.table_candidates()?;
    if opened_hash != before.content_hash
        || file_revision(&path)?.content_hash != before.content_hash
    {
        return Err(PdfError::new(PdfErrorKind::StaleRevision,
            "The PDF changed while its tables were being listed. Reopen Extract table and try again."));
    }
    Ok((tables, before))
}

/// Capture one table, refusing it when the file moved under the capture:
/// the file is hashed before the open and after the read, and the snapshot
/// must carry that hash.
pub fn capture_table(path: &str, id: &str) -> Result<glass_tabular::TableSnapshot, PdfError> {
    let path = validated_pdf(path)?;
    let before = file_revision(&path)?;
    let snapshot = open_file(&path)?.capture_table(id)?;
    if snapshot.source_hash != before.content_hash
        || file_revision(&path)?.content_hash != before.content_hash
    {
        return Err(PdfError::new(
            PdfErrorKind::StaleRevision,
            "The PDF changed while its table was being captured. Reload and try again.",
        ));
    }
    Ok(snapshot)
}

pub fn file_status(path: &str, expected: &PdfFileRevision) -> Result<PdfFileStatus, PdfError> {
    let path = PathBuf::from(path.trim());
    if !path.exists() {
        return Ok(PdfFileStatus {
            status: PdfFileStatusKind::Missing,
            current_revision: None,
        });
    }
    let metadata = std::fs::metadata(&path)
        .map_err(|error| io_error(format!("Could not inspect document file: {error}")))?;
    let modified_millis = modified_millis(&metadata)?;
    if metadata.len() == expected.byte_size && modified_millis == expected.modified_millis {
        return Ok(PdfFileStatus {
            status: PdfFileStatusKind::Unchanged,
            current_revision: Some(expected.clone()),
        });
    }
    let current = file_revision(&path)?;
    Ok(PdfFileStatus {
        status: if current.content_hash == expected.content_hash {
            PdfFileStatusKind::Unchanged
        } else {
            PdfFileStatusKind::Changed
        },
        current_revision: Some(current),
    })
}

fn validated_file(path: &str) -> Result<PathBuf, PdfError> {
    let path = PathBuf::from(path.trim());
    if path.as_os_str().is_empty() {
        return Err(invalid_request("PDF path is required."));
    }
    // A path that names no readable file is `Io`: the request is well
    // formed.
    if !path.exists() {
        return Err(io_error(format!(
            "PDF file does not exist: {}",
            path.display()
        )));
    }
    if !path.is_file() {
        return Err(io_error(format!(
            "PDF path is not a file: {}",
            path.display()
        )));
    }
    Ok(path)
}

/// The file's revision, hashed as a stream. Reading the whole file into a
/// `Vec` first cost one file-size transient on every open, status poll and
/// table capture — 50 MB for a 50 MB scan. Streamed, opening a 47.8 MiB
/// scan grows peak RSS by ~1x the file (PDFium's page loads) instead of ~2x
/// (`pdf_handles::tests::isolated_large_scan_open_and_render`).
///
/// ring's SHA-256, not the core's `sha2`: ring runs the ARMv8 SHA-256
/// instructions, and `sha2` 0.10 reaches them only through its `asm`
/// feature, whose `sha2-asm` crate GlassWork does not carry (ring is
/// already in the graph through rustls). On that scan in a release build it
/// takes 0.17–0.22x of `sha2`'s time, 19.5 ms against 91.3 ms on a quiet
/// machine. Same
/// digest as the core's `PdfRevision::of`: see
/// `file_revision_streams_the_same_hash_as_a_whole_file_read`.
pub(crate) fn file_revision(path: &Path) -> Result<PdfFileRevision, PdfError> {
    let file = std::fs::File::open(path)
        .map_err(|error| io_error(format!("Could not read document revision: {error}")))?;
    let mut hasher = Sha256Writer(ring::digest::Context::new(&ring::digest::SHA256));
    std::io::copy(
        &mut std::io::BufReader::with_capacity(1 << 20, file),
        &mut hasher,
    )
    .map_err(|error| io_error(format!("Could not read document revision: {error}")))?;
    let metadata = std::fs::metadata(path)
        .map_err(|error| io_error(format!("Could not inspect document revision: {error}")))?;
    Ok(PdfFileRevision {
        byte_size: metadata.len(),
        modified_millis: modified_millis(&metadata)?,
        content_hash: hasher
            .0
            .finish()
            .as_ref()
            .iter()
            .map(|byte| format!("{byte:02x}"))
            .collect(),
    })
}

/// ring's digest as an `io::Write`, so `io::copy` streams a file into it.
struct Sha256Writer(ring::digest::Context);

impl std::io::Write for Sha256Writer {
    fn write(&mut self, bytes: &[u8]) -> std::io::Result<usize> {
        self.0.update(bytes);
        Ok(bytes.len())
    }

    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

/// The revision of a file the host just wrote from a document: that
/// document's core revision, which hashed the bytes written, plus the file's
/// modified time. No re-read.
pub(crate) fn written_file_revision(
    path: &Path,
    revision: &PdfRevision,
) -> Result<PdfFileRevision, PdfError> {
    let metadata = std::fs::metadata(path)
        .map_err(|error| io_error(format!("Could not inspect document revision: {error}")))?;
    Ok(PdfFileRevision {
        byte_size: revision.byte_size,
        modified_millis: modified_millis(&metadata)?,
        content_hash: revision.content_hash.clone(),
    })
}

/// Crate-visible so the handle registry can compose a `PdfFileRevision`
/// for a document it opened from bytes: the core `PdfRevision` carries no
/// mtime, because the core has no file.
pub(crate) fn modified_millis(metadata: &std::fs::Metadata) -> Result<u64, PdfError> {
    metadata
        .modified()
        .map_err(|error| io_error(format!("Could not read document modified time: {error}")))?
        .duration_since(UNIX_EPOCH)
        .map(|duration| duration.as_millis().min(u128::from(u64::MAX)) as u64)
        .map_err(|error| {
            io_error(format!(
                "Document modified time predates the system epoch: {error}"
            ))
        })
}

/// Text inspection for the existing agent facades, so the UI reader and
/// agent reads enter through the same GlassPDF boundary.
///
/// Host-side on purpose: it returns GlassWork's `ParsedDocument` from the
/// Workroom parse path, which falls back to Poppler/Tesseract, and none of
/// that belongs to the PDF core. It is a compatibility path for the
/// `inspect` facade.
pub(crate) async fn inspect_text(
    path: &str,
    hooks: &Arc<dyn PdfHooks>,
) -> Result<crate::document_extract::ParsedDocument, String> {
    let path = validated_file(path)?;
    let is_pdf = path
        .extension()
        .and_then(|value| value.to_str())
        .is_some_and(|value| value.eq_ignore_ascii_case("pdf"));
    if !is_pdf {
        return Err(format!("GlassPDF cannot inspect {}.", path.display()));
    }
    crate::document_extract::parse_pdf_document_sync(&path, hooks)
}

#[cfg(test)]
mod tests {
    use super::*;
    use sha2::{Digest, Sha256};

    /// The streaming hash must be the whole-file hash, byte for byte: the
    /// owned handle's `PdfRevision::of` digests a slice, and a reader id
    /// names the file by this string. Two implementations meet here: ring
    /// streams the file, `sha2` digests the whole of it.
    #[test]
    fn file_revision_streams_the_same_hash_as_a_whole_file_read() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("streamed.pdf");
        // Longer than the 1 MiB buffer so the hash spans several reads.
        let bytes = (0..(3 << 20) + 12_345)
            .map(|index| (index % 251) as u8)
            .collect::<Vec<_>>();
        std::fs::write(&path, &bytes).unwrap();
        let revision = file_revision(&path).unwrap();
        assert_eq!(revision.byte_size, bytes.len() as u64);
        assert_eq!(
            revision.content_hash,
            format!("{:x}", Sha256::digest(&bytes))
        );
        assert_eq!(revision, PdfRevisionCheck::of(&path, &bytes));

        // That digest has no byte under 0x10, so hex that drops a leading
        // zero would still match it. This one has two.
        let short = dir.path().join("short.pdf");
        std::fs::write(&short, b"%PDF-1.7").unwrap();
        let expected = Sha256::digest(b"%PDF-1.7");
        assert!(expected.iter().any(|byte| *byte < 0x10));
        assert_eq!(
            file_revision(&short).unwrap().content_hash,
            format!("{expected:x}")
        );
    }

    /// Ties the streamed file revision to the core's byte revision so the
    /// two cannot drift: same bytes, same hash, same size.
    struct PdfRevisionCheck;

    impl PdfRevisionCheck {
        fn of(path: &Path, bytes: &[u8]) -> PdfFileRevision {
            let core = PdfRevision::of(bytes);
            let metadata = std::fs::metadata(path).unwrap();
            PdfFileRevision {
                byte_size: core.byte_size,
                modified_millis: modified_millis(&metadata).unwrap(),
                content_hash: core.content_hash,
            }
        }
    }

    #[test]
    fn file_status_detects_external_changes_without_mutating_the_source() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("source.pdf");
        std::fs::write(&path, b"original").unwrap();
        let revision = file_revision(&path).unwrap();

        assert_eq!(
            file_status(&path.to_string_lossy(), &revision)
                .unwrap()
                .status,
            PdfFileStatusKind::Unchanged
        );
        std::fs::write(&path, b"externally changed and larger").unwrap();
        assert_eq!(
            file_status(&path.to_string_lossy(), &revision)
                .unwrap()
                .status,
            PdfFileStatusKind::Changed
        );
        std::fs::remove_file(&path).unwrap();
        assert_eq!(
            file_status(&path.to_string_lossy(), &revision)
                .unwrap()
                .status,
            PdfFileStatusKind::Missing
        );
    }

    #[test]
    fn real_pdf_open_render_search_preserves_source_bytes() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("reader-fixture.pdf");
        let body = (1..=60)
            .map(|line| {
                if line == 50 {
                    "launch critical needle".to_string()
                } else {
                    format!("Reader fixture line {line}")
                }
            })
            .collect::<Vec<_>>()
            .join("\n");
        crate::document_extract::create_text_pdf(&path, "Reader fixture", &body).unwrap();
        let before = std::fs::read(&path).unwrap();
        let path_text = path.to_string_lossy();

        let descriptor = match open(&path_text, &crate::glass_pdf::hooks_for(None)) {
            Ok(descriptor) => descriptor,
            Err(error) if error.is_backend_unavailable() => {
                eprintln!("Skipping PDFium-backed reader assertion: {error}");
                return;
            }
            Err(error) => panic!("Could not open generated PDF: {error}"),
        };
        assert_eq!(descriptor.pages.len(), 2);
        assert!(descriptor.capabilities.renders_pages);

        let rendered = render_page(&path_text, 2, 800).unwrap();
        assert_eq!(&rendered[..8], b"\x89PNG\r\n\x1a\n");

        let content = page_content(&path_text, 2).unwrap();
        assert_eq!(content.page_number, 2);
        assert!(!content.text_spans.is_empty());

        let hits = search(&path_text, "launch critical needle", 10).unwrap();
        assert_eq!(hits.len(), 1);
        assert_eq!(hits[0].page_number, 2);
        assert!(!hits[0].bboxes.is_empty());
        let resolved = resolve_anchor(
            &path_text,
            &PdfAnchor::Pdf {
                page_number: 2,
                bbox: None,
                text: Some("launch critical needle".to_string()),
            },
        )
        .unwrap();
        assert_eq!(resolved.page_number, 2);
        assert!(!resolved.bboxes.is_empty());
        assert_eq!(std::fs::read(&path).unwrap(), before);
    }

    /// The host adapter sits below the agent and the commands, and reaches
    /// PDFium only through the core: every file under `glass_pdf/`, nested
    /// modules and tests included, names none of them. (It was one of the
    /// core's source locks until the core left this crate.)
    #[test]
    fn host_adapter_stays_below_the_agent_and_off_pdfium() {
        let mut pending = vec![Path::new(env!("CARGO_MANIFEST_DIR")).join("src/glass_pdf")];
        let mut files = Vec::new();
        while let Some(dir) = pending.pop() {
            for entry in std::fs::read_dir(&dir).unwrap() {
                let path = entry.unwrap().path();
                if path.is_dir() {
                    pending.push(path);
                } else if path.extension().is_some_and(|value| value == "rs") {
                    files.push(path);
                }
            }
        }
        assert!(files.len() >= 2, "{files:?}");
        for file in files {
            let source = std::fs::read_to_string(&file).unwrap();
            // Split, so this file does not match itself.
            for forbidden in [
                concat!("crate::", "agent"),
                concat!("crate::", "commands"),
                concat!("crate::", "storage"),
                concat!("crate::", "security"),
                concat!("crate::", "artifact_export"),
                concat!("tauri", "::"),
                concat!("pdfium", "_render"),
            ] {
                assert!(
                    !source.contains(forbidden),
                    "the GlassPDF host adapter {} names {forbidden}",
                    file.display()
                );
            }
        }
    }

    /// `open`'s descriptor reports what the core computes for the same
    /// bytes, on every corpus PDF: capabilities, permissions, pages and the
    /// core's limits. The encrypted-user probe refuses both ways, with the
    /// same kind. The core's corpus tests stopped checking this descriptor
    /// when the core left this crate.
    #[test]
    fn open_descriptor_reports_the_cores_answers_on_the_corpus() {
        let mut compared = 0;
        let mut saving = std::collections::BTreeSet::new();
        for path in corpus_paths() {
            let name = path.file_name().unwrap().to_string_lossy().into_owned();
            let core = PdfDocument::open(std::fs::read(&path).unwrap());
            let descriptor = open(&path.to_string_lossy(), &crate::glass_pdf::hooks_for(None));
            match (core, descriptor) {
                (Ok(document), Ok(descriptor)) => {
                    assert_eq!(
                        descriptor.capabilities,
                        document.capabilities().unwrap(),
                        "{name}"
                    );
                    assert_eq!(descriptor.permissions, document.permissions(), "{name}");
                    assert_eq!(descriptor.pages, document.pages().unwrap(), "{name}");
                    assert_eq!(descriptor.limits, PdfLimits::CURRENT, "{name}");
                    // GlassWork saves a version exactly when the core lets
                    // the edit mode write.
                    assert_eq!(
                        descriptor.host_capabilities.versioned_saving,
                        descriptor.capabilities.edits,
                        "{name}"
                    );
                    saving.insert(descriptor.host_capabilities.versioned_saving);
                    compared += 1;
                }
                (Err(error), _) if error.is_backend_unavailable() => {
                    eprintln!("Skipping descriptor comparison: {error}");
                    return;
                }
                (Err(core), Err(host)) => assert_eq!(core.kind, host.kind, "{name}: {host}"),
                (core, host) => panic!(
                    "{name}: the core refused with {:?}, open with {:?}",
                    core.err(),
                    host.err()
                ),
            }
        }
        assert!(compared >= 15, "compared only {compared} corpus files");
        // Both answers occur: the owner-restricted probe cannot be saved.
        assert_eq!(saving.len(), 2, "versioned_saving took only {saving:?}");
    }

    /// The committed PDF corpus: the generated probes, the real forms and
    /// the one-off files (the self-signed probe, the RTL export).
    fn corpus_paths() -> Vec<PathBuf> {
        let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("fixtures/pdf");
        let mut paths: Vec<PathBuf> = ["generated", "real", "one-off"]
            .iter()
            .flat_map(|dir| std::fs::read_dir(root.join(dir)).unwrap())
            .map(|entry| entry.unwrap().path())
            .filter(|path| path.extension().is_some_and(|value| value == "pdf"))
            .collect();
        paths.sort();
        paths
    }

    fn union(boxes: impl Iterator<Item = [f32; 4]>) -> Option<[f32; 4]> {
        boxes.reduce(|a, b| {
            [
                a[0].min(b[0]),
                a[1].min(b[1]),
                a[2].max(b[2]),
                a[3].max(b[3]),
            ]
        })
    }

    /// pdf-08e: a Workroom citation highlights what the reader selects. On
    /// every corpus PDF with a text layer, `inspect_text`'s extraction is
    /// served by the GlassPDF core, and its spans are, page by page and in
    /// order, the reader's `page_content` text spans (text and box), each
    /// located at exactly its own text. Every chunk and block anchor that
    /// carries a box names the page of its first span and the union of the
    /// reader spans its range touches on that page, which the citation
    /// resolver hands back unchanged.
    #[test]
    fn citation_anchors_from_extraction_are_the_readers_spans_on_the_corpus() {
        let runtime = tokio::runtime::Runtime::new().unwrap();
        let (mut files, mut spans_checked, mut anchors_checked) = (0, 0, 0);
        for path in corpus_paths() {
            let document = match PdfDocument::open(std::fs::read(&path).unwrap()) {
                Ok(document) => document,
                Err(error) if error.is_backend_unavailable() => {
                    eprintln!("Skipping the citation anchor corpus: {error}");
                    return;
                }
                // Refused by the core (damaged, a user password): its text,
                // if any, comes from the labelled fallback.
                Err(_) => continue,
            };
            if !document.capabilities().unwrap().text_selection {
                continue;
            }
            let name = path.file_name().unwrap().to_string_lossy().into_owned();
            let parsed = runtime
                .block_on(inspect_text(
                    &path.to_string_lossy(),
                    &crate::glass_pdf::hooks_for(None),
                ))
                .unwrap_or_else(|error| panic!("{name}: {error}"));
            assert_eq!(parsed.telemetry.backend, "pdfium", "{name}");
            let text: Vec<char> = parsed.text.chars().collect();
            let mut reader = Vec::new();
            for page_number in 1..=document.page_count() {
                let expected: Vec<(String, [f32; 4])> = document
                    .page_content(page_number)
                    .unwrap()
                    .text_spans
                    .into_iter()
                    .map(|span| (span.text, span.bbox))
                    .collect();
                let extracted: Vec<_> = parsed
                    .spans
                    .iter()
                    .filter(|span| span.page_number == Some(page_number as i64))
                    .collect();
                let located: Vec<(String, [f32; 4])> = extracted
                    .iter()
                    .map(|span| (span.text.clone(), span.bbox.unwrap()))
                    .collect();
                assert_eq!(located, expected, "{name} page {page_number}");
                for span in extracted {
                    let covered: String = text[span.start_char..span.end_char].iter().collect();
                    assert_eq!(covered, span.text, "{name} page {page_number}");
                    reader.push((
                        page_number as i64,
                        span.start_char,
                        span.end_char,
                        span.bbox.unwrap(),
                    ));
                }
            }
            spans_checked += reader.len();
            assert_eq!(reader.len(), parsed.spans.len(), "{name}: spans on no page");
            let anchors = parsed
                .chunks
                .iter()
                .map(|chunk| (chunk.start_char, chunk.end_char, &chunk.anchor_json))
                .chain(
                    parsed
                        .blocks
                        .iter()
                        .map(|block| (block.start_char, block.end_char, &block.anchor_json)),
                );
            for (start, end, anchor) in anchors {
                let Some(bbox) = anchor.get("bbox") else {
                    continue;
                };
                let bbox: [f32; 4] = serde_json::from_value(bbox.clone()).unwrap();
                let touched = || {
                    reader
                        .iter()
                        .filter(move |span| span.1 < end && span.2 > start)
                };
                let page = touched().next().expect("a boxed anchor touches a span").0;
                assert_eq!(anchor["pageNumber"], page, "{name}: {anchor}");
                let on_page = touched().filter(|span| span.0 == page).map(|span| span.3);
                assert_eq!(Some(bbox), union(on_page), "{name}: {anchor}");
                let resolved = document
                    .resolve_anchor(&PdfAnchor::Pdf {
                        page_number: page as usize,
                        bbox: Some(bbox),
                        text: None,
                    })
                    .unwrap();
                assert_eq!(resolved.bboxes, vec![bbox], "{name}");
                anchors_checked += 1;
            }
            files += 1;
        }
        eprintln!(
            "citation anchors: {files} corpus files, {spans_checked} reader spans, {anchors_checked} boxed anchors"
        );
        assert!(
            files >= 8 && spans_checked >= 100 && anchors_checked >= 20,
            "the corpus exercised too little: {files} files, {spans_checked} spans, {anchors_checked} anchors"
        );
    }
}
