//! GlassPDF: owned PDF documents over PDFium, for application UIs and
//! agents alike.
//!
//! This is intentionally a deep module: callers speak in PDF capabilities,
//! stable anchors, pages, search hits, and revisions. Bytes or a reader go
//! in ([`PdfDocument::open`], [`PdfDocument::open_reader`], or their
//! `_with_password` twins for an encrypted document, with a password only
//! the host supplies) and bytes come out ([`PdfDocument::bytes`]); the
//! crate never opens a path. PDFium stays
//! private: the crate owns the process's one binding and the one lock every
//! call takes, and no public signature names a pdfium-render type. A host
//! hands it library locations with [`configure_library_candidates`]; see
//! the workspace README for the environment variables.

mod backend;
mod document;
mod error;
mod form_traits;
mod hooks;
mod images;
mod pdfium;
mod preservation;
mod security;
mod session;
mod structure;
mod transaction;
mod verify;
mod write;

#[cfg(test)]
mod corpus;
#[cfg(test)]
mod fork_patches;
#[cfg(test)]
mod hostile_input;
#[cfg(test)]
mod native_bundle;
#[cfg(test)]
mod test_support;

#[cfg(any(test, feature = "test-support"))]
#[doc(hidden)]
pub mod testing;

pub use backend::configure_library_candidates;
pub use document::{PdfDocument, PdfRevision};
pub use error::{PdfError, PdfErrorKind};
pub use form_traits::{PdfFormTraits, PdfXfa};
pub use hooks::{PdfHooks, PdfProgress, SystemHooks};
pub use images::PdfImageInfo;
pub use preservation::PdfPreservationReport;
pub use security::PdfPassword;
use serde::{Deserialize, Serialize};
pub use session::{PdfEditSession, PdfEvent, PdfSessionLimits};
pub use structure::{PdfMetadataInfo, PdfOutline, PdfOutlineItem, PdfStructElement, PdfStructure};
// The core's tests name these at the crate root.
#[cfg(test)]
pub(crate) use testing::{assemble_pdf, operation_guard};
#[cfg(feature = "schema")]
pub use transaction::pdf_operation_schema;
pub use transaction::{
    PdfEditReceipt, PdfOperation, PdfOperationKind, PdfOperationOutcome, PdfTransaction,
    PdfVerificationStatus, PdfVerificationSummary,
};
pub use verify::{
    verify_transaction, verify_transaction_with_hooks, PdfVerificationCoverage,
    PdfVerificationReport,
};
// Every public type this crate defines, so a caller can name what it builds
// and receives (the op payloads above all);
// `every_public_type_is_nameable_from_the_root`. The table reads
// (`table_candidates`, `capture_table`) return glass-tabular's types, which
// a caller names through that crate until the table story is decided
// (docs/glasspdf-p2-extraction-readiness.md).
pub use write::{
    AnnotateReport, AnnotationInfo, AnnotationKind, AnnotationOp, AnnotationOutcome, AnnotationRef,
    AnnotationRemoval, AnnotationUpdate, AnnotationUpdateOutcome, AnnotationVisibility,
    AssembleReport, CropReport, FieldValue, FillReport, FilledField, FlattenReport, FlattenedPage,
    FormFieldInfo, FormFieldKind, FreeTextOp, LinkOp, OverlayAlign, OverlayCollision, OverlayOp,
    OverlayPlacement, OverlayRect, OverlayReport, OverlayText, PageCopyCensus, PageMismatch,
    PageOpsReport, PdfPagePick, RedactArea, RedactOp, RedactReport, RedactedKind, RedactedObject,
    RedactionCheck, RedactionCoverage, RedactionVerification, RemoveAnnotationsReport,
    RotateReport, SplitReport, SquareOp, StampImageOp, StampImageReport, StickyNoteOp,
    StraddlePolicy, TextCensus, TextMarkupOp, UpdateAnnotationsReport, WatermarkLayer, WatermarkOp,
    WatermarkPlacement, WatermarkReport,
};

/// What GlassPDF can do with one opened document, computed from it: its
/// text layer, its signature values and its `/P` permissions. Saving a
/// version is the host's to claim: the core returns bytes and never
/// places them.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
pub struct PdfCapabilities {
    pub renders_pages: bool,
    /// Some page carries a text layer (a non-whitespace character PDFium
    /// extracts). False for image-only scans: nothing there to select.
    pub text_selection: bool,
    /// Search runs over that same text layer and never OCRs, so it is
    /// exactly `text_selection`.
    pub search: bool,
    pub links: bool,
    pub stable_citations: bool,
    /// Unsigned, and `/P` grants `annotate`: notes and highlights.
    pub annotations: bool,
    /// The reader's edit mode can write: unsigned, and `/P` grants
    /// `annotate` or `fill_forms`. Inside that mode a host may also offer
    /// overlay text where `permissions` grants `modify_contents`; page
    /// organization is an agent write. A file granting `modify_contents`
    /// alone reports no edits. Every write still checks its own permission
    /// and refuses when it is denied.
    pub edits: bool,
}

/// The document's user access permissions (`/P`) as PDFium reports them for
/// the password it was opened with. An unencrypted document grants all, and
/// so does one opened with its owner password; a write's output keeps the
/// source's `/Encrypt` and `/P` for every reader without that password
/// (`encrypted_save_behavior_is_measured`).
/// GlassPDF refuses every write whose permission is denied: `overlay`
/// needs `modify_contents`, `fill_form` `fill_forms`, `annotate`
/// `annotate`, and `rotate`, `split` and `merge` `assemble`. Split and merge
/// also refuse any encrypted input: they build a new, unencrypted document
/// that would drop `/P`. `extract` and `print` are reported, not enforced.
#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
pub struct PdfAccessPermissions {
    pub encrypted: bool,
    pub modify_contents: bool,
    pub annotate: bool,
    /// Granted by bit 9, or by bit 6 (annotate), which also covers filling.
    pub fill_forms: bool,
    pub assemble: bool,
    pub extract: bool,
    pub print: bool,
}

/// Every resource ceiling the core enforces, so a caller can plan around
/// them instead of discovering them as refusals. A request past a clamp is
/// served at the clamp; a request past a refusal limit fails with
/// `PdfErrorKind::LimitExceeded` and writes nothing.
#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
pub struct PdfLimits {
    /// Clamp: `render_page` renders no narrower than this.
    pub min_render_width_px: u32,
    /// Clamp: `render_page` renders no wider than this. The width already
    /// includes the device pixel ratio.
    pub max_render_width_px: u32,
    /// Refusal: most pixels (width × height) one page render may allocate,
    /// display and verification renders alike.
    pub max_render_pixels: u64,
    /// Clamp: `search` returns at most this many hits.
    pub max_search_results: usize,
    /// Refusal: most edits one transaction applies. Each edit saves,
    /// reopens and verifies the whole document.
    pub max_transaction_edits: usize,
    /// Refusal: most characters in one text the core draws with its
    /// embedded face (an overlay text, a `free_text` annotation's contents).
    pub max_drawn_text_chars: usize,
    /// Refusal: most blank pages one `insert_blank_pages` edit inserts.
    pub max_inserted_pages: usize,
    /// Refusal: most areas one `redact` edit lists. Each is tested against
    /// every object on its page and checked in the render of it.
    pub max_redact_areas: usize,
    /// Refusal: most bytes one `stamp_image` asset may have, as the host
    /// hands it over (8 MiB; about 10.7 MiB as base64, for a host that
    /// carries it in a request).
    pub max_image_bytes: usize,
    /// Refusal: most pixels (width × height) one stamped image may decode
    /// to, or one `extract_image` may encode, read from the image header
    /// before any decode: a small file that inflates past this is refused.
    pub max_image_pixels: u64,
}

impl PdfLimits {
    pub const CURRENT: Self = Self {
        min_render_width_px: 160,
        max_render_width_px: 3200,
        max_render_pixels: MAX_RENDER_PIXELS,
        max_search_results: 500,
        max_transaction_edits: 128,
        max_drawn_text_chars: 2000,
        max_inserted_pages: 1000,
        max_redact_areas: 1000,
        max_image_bytes: 8 * 1024 * 1024,
        max_image_pixels: 25_000_000,
    };
}

/// The reader asks for at most `max_render_width_px` (3200: a 1600 px page
/// at 2x device pixel ratio; `quantizeWidth` in `glassPdfService.ts` reads
/// it from the descriptor's limits). This budget lets that width render any
/// page up to twice as tall as it is wide: every standard paper size fits,
/// US Legal (1.65:1, 3200 × 5271 = 16.9 Mpx) being the tallest common one.
/// That is ~78 MiB of RGBA, held twice (PDFium's bitmap and the converted
/// image) until the PNG encode. A taller page renders narrower — the reader
/// asks for no more than this — and a hostile page (a 1 × 14400 pt MediaBox
/// is a multi-gigapixel raster at any usable width) is refused instead of
/// allocated.
pub const MAX_RENDER_PIXELS: u64 = 3200 * 3200 * 2;

/// Leading phrases of refusals a caller can match on while errors are still
/// strings. Each error these name starts with, or for a transaction step
/// contains, its phrase.
pub const RENDER_BUDGET_REFUSAL: &str = "PDF render refused: over the pixel budget";
pub const PERMISSION_REFUSAL: &str = "PDF write refused by the document's permissions";
pub const MISSING_GLYPH_REFUSAL: &str = "PDF text refused: the embedded Inter face has no glyph";
pub const MAX_LENGTH_REFUSAL: &str = "is longer than the field's /MaxLen";

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
pub struct PdfPageDescriptor {
    pub page_number: usize,
    pub label: String,
    pub width_points: f32,
    pub height_points: f32,
    pub intrinsic_rotation_degrees: f32,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
pub struct PdfTextSpan {
    pub text: String,
    /// PDF points in bottom-left coordinates: [x0, y0, x1, y1].
    pub bbox: [f32; 4],
}

/// One page's text layer: every character PDFium extracts from it, in
/// PDFium's order, with the reader's spans located in that text. A host
/// that cites the text builds its anchors from these spans, so a citation
/// highlights exactly the boxes the reader selects.
#[derive(Debug, Clone, PartialEq)]
pub struct PdfTextLayer {
    pub page_number: usize,
    /// Line breaks as PDFium generates them (`\r\n`); NUL and unpaired
    /// UTF-16 halves, which name no character, are dropped. Words with no
    /// usable geometry are here even though no span shows them.
    pub text: String,
    /// Exactly [`PdfPageContent::text_spans`] for the page, in order.
    pub spans: Vec<PdfLocatedSpan>,
}

/// A reader span and the characters of [`PdfTextLayer::text`] it covers:
/// characters `start_char..end_char` (Unicode scalar values, not bytes)
/// are the span's text.
#[derive(Debug, Clone, PartialEq)]
pub struct PdfLocatedSpan {
    pub span: PdfTextSpan,
    pub start_char: usize,
    pub end_char: usize,
}

/// One font the document's pages draw text with, as PDFium reads it back
/// from the saved bytes.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq, PartialOrd, Ord)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
pub struct PdfFontUsage {
    /// `/BaseFont` with any subset tag (`ABCDEF+`) removed.
    pub name: String,
    /// The font program is in the file. False means a viewer substitutes
    /// a face of its own.
    pub embedded: bool,
}

/// The fonts the first `pages_checked` pages draw text with.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
pub struct PdfFontCensus {
    pub fonts: Vec<PdfFontUsage>,
    pub pages_checked: usize,
    /// The document has pages past `pages_checked`, which were not read:
    /// a font only they use is not listed.
    pub truncated: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum PdfLinkTarget {
    InternalPage { page_number: usize },
    ExternalUrl { uri: String },
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
pub struct PdfLink {
    /// PDF points in bottom-left coordinates: [x0, y0, x1, y1].
    pub bbox: [f32; 4],
    pub target: PdfLinkTarget,
}

/// A page's selectable text, link boxes and annotations. All are expressed
/// in PDF points, so they are independent of the raster resolution the
/// reader happens to be showing and are fetched once per page rather than
/// once per zoom level.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
pub struct PdfPageContent {
    pub page_number: usize,
    pub text_spans: Vec<PdfTextSpan>,
    pub links: Vec<PdfLink>,
    /// Every `/Annots` entry, widgets and links included, so the reader can
    /// list comments beside the raster that already shows their appearance.
    pub annotations: Vec<AnnotationInfo>,
}

/// PNG, and measured rather than assumed.
///
/// The obvious reasoning says a page raster is a photograph, so a lossy
/// encoder should win. In this stack it loses badly: on one Letter page at 2x
/// device pixel ratio, release build, PNG encodes in ~6ms against JPEG's
/// ~22ms. The `png` crate compresses through `fdeflate`, which is built for
/// exactly this, while `image`'s JPEG encoder is pure Rust rather than
/// libjpeg-turbo. PNG is also lossless, which is what a document reader wants
/// for text. `the_display_encoder_is_the_cheaper_of_the_two` re-measures both
/// on every release test run so this stays a finding and not a folk belief.
///
/// The reader types the blob it wraps these bytes in with a matching media
/// type (`PDF_PAGE_IMAGE_MEDIA_TYPE` in `lib/ipc/glassPdf.ts`) and never
/// sniffs them, so changing the encoder here means changing that too.
pub(crate) fn encode_page_image(bitmap: image::RgbaImage) -> Result<Vec<u8>, PdfError> {
    let mut bytes = Vec::new();
    image::DynamicImage::ImageRgba8(bitmap)
        .write_to(
            &mut std::io::Cursor::new(&mut bytes),
            image::ImageFormat::Png,
        )
        .map_err(|error| {
            PdfError::backend(format!("Could not encode rendered PDF page: {error}"))
        })?;
    Ok(bytes)
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
pub struct PdfSearchHit {
    pub page_number: usize,
    pub excerpt: String,
    /// One or more rectangles because a match may wrap across lines.
    pub bboxes: Vec<[f32; 4]>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum PdfAnchor {
    Pdf {
        /// `pageNumber` is the legacy spelling, still read.
        #[serde(alias = "pageNumber")]
        page_number: usize,
        bbox: Option<[f32; 4]>,
        text: Option<String>,
    },
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
pub struct PdfResolvedAnchor {
    pub page_number: usize,
    pub bboxes: Vec<[f32; 4]>,
    pub label: String,
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::{Path, PathBuf};

    /// The reader wraps these bytes in a blob it types `image/png` and never
    /// sniffs them, so a change of encoder has to be a change on both sides.
    /// This fails here rather than as a blank page in the UI.
    #[test]
    fn page_image_bytes_are_png() {
        let bytes = encode_page_image(image::RgbaImage::new(4, 3)).expect("encode");
        assert_eq!(
            &bytes[..8],
            b"\x89PNG\r\n\x1a\n",
            "expected a PNG signature"
        );
    }

    /// Core production files and the host names each may still use: only
    /// `backend.rs`, whose library candidates are paths (and whose test-only
    /// `bound_library` hands one back). The path facades moved to the host
    /// adapter in pdf-08d. The lock fails on a name missing from here and on
    /// an entry no longer needed, so this list only shrinks.
    const HOST_NAME_ALLOWANCES: &[(&str, &[&str])] =
        &[("backend.rs", &["Path", "PathBuf", "std::path"])];

    /// The files of the modules that only tests compile, read from the
    /// `#[cfg(test)]\nmod x;` declarations in `lib.rs` and each `mod.rs`, so dropping
    /// that `#[cfg(test)]` puts the file back under the boundary.
    fn test_only_files(sources: &[(String, String)]) -> Vec<String> {
        let declaration =
            regex::Regex::new(r"(?m)^#\[cfg\(test\)\]\n(?:pub(?:\([^)]*\))? )?mod (\w+);").unwrap();
        let files: Vec<String> = sources
            .iter()
            .filter_map(|(name, source)| {
                let dir = match name.as_str() {
                    "lib.rs" => "",
                    name => name.strip_suffix("mod.rs")?,
                };
                Some((dir, source))
            })
            .flat_map(|(dir, source)| {
                declaration
                    .captures_iter(source)
                    .map(|capture| format!("{dir}{}.rs", &capture[1]))
                    .collect::<Vec<_>>()
            })
            .collect();
        assert!(
            files.contains(&"test_support.rs".to_string()),
            "found no #[cfg(test)] module declarations: {files:?}"
        );
        files
    }

    fn core_production_sources() -> Vec<(String, String)> {
        let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("src");
        let sources: Vec<(String, String)> = test_support::rust_sources("")
            .into_iter()
            .map(|path| {
                let name = path
                    .strip_prefix(&root)
                    .unwrap()
                    .to_string_lossy()
                    .replace('\\', "/");
                (name, std::fs::read_to_string(&path).unwrap())
            })
            .collect();
        let test_only = test_only_files(&sources);
        sources
            .into_iter()
            .filter(|(name, _)| !test_only.contains(name))
            .map(|(name, source)| (name, test_support::production_source(&source)))
            .collect()
    }

    /// Every name in a core file that the core may not use: Tauri, and the
    /// filesystem (`std::fs`, `std::path`, and the bare `fs`/`Path`/
    /// `PathBuf` a glob import brings into a submodule). Comments count too,
    /// so a lock never argues with a comment. GlassWork's own modules need
    /// no check: this crate depends on nothing of GlassWork's, so the
    /// compiler refuses any path to them.
    fn host_names(source: &str) -> std::collections::BTreeSet<String> {
        let mut names = std::collections::BTreeSet::new();
        for forbidden in ["tauri", "std::fs", "std::path"] {
            if source.contains(forbidden) {
                names.insert(forbidden.to_string());
            }
        }
        let word = regex::Regex::new(r"\b(fs|Path|PathBuf)\b").unwrap();
        for capture in word.captures_iter(source) {
            names.insert(capture[1].to_string());
        }
        names
    }

    /// The `glasspdf-core` boundary: production code names no Tauri and no
    /// filesystem, apart from the listed allowances: bytes and readers in,
    /// bytes out. A file absent from the list may name none: `document.rs`
    /// among them, the plan's P1 exit criterion (the owned handle needs no
    /// filesystem), which this lock took over from a per-file check.
    #[test]
    fn core_boundary_names_no_host_layer() {
        let sources = core_production_sources();
        let mut failures = Vec::new();
        for (name, source) in &sources {
            let found = host_names(source);
            let allowed = HOST_NAME_ALLOWANCES
                .iter()
                .find(|(file, _)| file == name)
                .map(|(_, names)| names.iter().map(|name| name.to_string()).collect())
                .unwrap_or_default();
            if found != allowed {
                failures.push(format!("{name}: names {found:?}, allowed {allowed:?}"));
            }
        }
        for (file, _) in HOST_NAME_ALLOWANCES {
            if !sources.iter().any(|(name, _)| name == file) {
                failures.push(format!("{file}: listed but not a core production file"));
            }
        }
        assert!(
            failures.is_empty(),
            "glasspdf-core names host layers outside its allowances:\n{}",
            failures.join("\n")
        );
    }

    /// Anchors and link targets name the page `page_number` on the wire; a
    /// citation anchor an older caller spelled `pageNumber` still resolves.
    #[test]
    fn anchors_and_link_targets_are_snake_case_with_the_legacy_anchor_read() {
        let anchor = PdfAnchor::Pdf {
            page_number: 2,
            bbox: None,
            text: Some("Total".to_string()),
        };
        let written = serde_json::to_value(&anchor).unwrap();
        assert_eq!(
            written,
            serde_json::json!({"kind": "pdf", "page_number": 2, "bbox": null, "text": "Total"})
        );
        let legacy: PdfAnchor = serde_json::from_value(
            serde_json::json!({"kind": "pdf", "pageNumber": 2, "bbox": null, "text": "Total"}),
        )
        .unwrap();
        assert_eq!(legacy, anchor);
        assert_eq!(
            serde_json::to_value(PdfLinkTarget::InternalPage { page_number: 3 }).unwrap(),
            serde_json::json!({"kind": "internal_page", "page_number": 3})
        );
    }

    /// Each `pub struct`/`pub enum` in `source` with its attribute block:
    /// the attributes (multi-line ones whole) and comments right above it.
    fn public_items_with_attributes(source: &str) -> Vec<(String, String)> {
        let item = regex::Regex::new(r"^pub (?:struct|enum) (\w+)").unwrap();
        let mut items = Vec::new();
        let mut block = String::new();
        let mut open_brackets = 0i32;
        for line in source.lines() {
            let trimmed = line.trim_start();
            if open_brackets > 0 || trimmed.starts_with("#[") || trimmed.starts_with("//") {
                if !trimmed.starts_with("//") {
                    open_brackets += line.matches('[').count() as i32;
                    open_brackets -= line.matches(']').count() as i32;
                }
                block.push_str(line);
                block.push('\n');
                continue;
            }
            if let Some(capture) = item.captures(line) {
                items.push((capture[1].to_string(), std::mem::take(&mut block)));
            }
            block.clear();
        }
        items
    }

    /// SCHEMA LOCK — every public wire type (a `pub` struct or enum that
    /// derives `Serialize` or `Deserialize`) also derives `JsonSchema` under
    /// the `schema` feature, so the schemas generated from these types never
    /// stop at a type the wire carries.
    #[test]
    fn every_public_wire_type_derives_schema() {
        const SCHEMA: &str = "#[cfg_attr(feature = \"schema\", derive(schemars::JsonSchema))]";
        let serde = regex::Regex::new(r"#\[derive\([^)]*\b(?:Serialize|Deserialize)\b").unwrap();
        let mut wire = Vec::new();
        let mut missing = Vec::new();
        for (file, source) in core_production_sources() {
            for (name, attributes) in public_items_with_attributes(&source) {
                if !serde.is_match(&attributes) {
                    continue;
                }
                if !attributes.contains(SCHEMA) {
                    missing.push(format!("{file}: {name}"));
                }
                wire.push(name);
            }
        }
        // 45 at pdf-10; a parse that finds far fewer has stopped reading.
        assert!(
            wire.len() >= 45,
            "found only {} wire types: {wire:?}",
            wire.len()
        );
        for name in ["PdfOperation", "OverlayRect", "PdfRevision"] {
            assert!(
                wire.iter().any(|found| found == name),
                "{name} not read: {wire:?}"
            );
        }
        assert!(
            missing.is_empty(),
            "public wire types without {SCHEMA}:\n{}",
            missing.join("\n")
        );
    }

    /// NAME LOCK — every `pub struct`/`pub enum` this crate defines in a
    /// private module is re-exported at the crate root. A type a caller
    /// cannot name is one it cannot build: `AnnotationOp::StickyNote` took a
    /// `StickyNoteOp` that no crate outside this one could spell until the
    /// clean-room consumer (`examples/consumer`) tried to. Types from other
    /// crates in public signatures (glass-tabular's, from the table reads)
    /// are outside this lock: a caller names them through their own crate.
    #[test]
    fn every_public_type_is_nameable_from_the_root() {
        let sources = core_production_sources();
        let lib = &sources.iter().find(|(name, _)| name == "lib.rs").unwrap().1;
        let public_modules: Vec<String> = regex::Regex::new(r"(?m)^pub mod (\w+);")
            .unwrap()
            .captures_iter(lib)
            .map(|capture| format!("{}.rs", &capture[1]))
            .collect();
        let word = regex::Regex::new(r"\w+").unwrap();
        let exported: std::collections::BTreeSet<&str> =
            regex::Regex::new(r"(?m)^pub use ([^;]+);")
                .unwrap()
                .captures_iter(lib)
                .flat_map(|capture| {
                    let tree = capture.get(1).unwrap().as_str();
                    word.find_iter(tree)
                        .map(|found| found.as_str())
                        .collect::<Vec<_>>()
                })
                .collect();
        let mut read = 0;
        let mut unnameable = Vec::new();
        for (file, source) in &sources {
            if file == "lib.rs" || public_modules.contains(file) {
                continue;
            }
            for (name, _) in public_items_with_attributes(source) {
                read += 1;
                if !exported.contains(name.as_str()) {
                    unnameable.push(format!("{file}: {name}"));
                }
            }
        }
        // 36 at pdf-11; a parse that finds far fewer has stopped reading.
        assert!(read >= 36, "read only {read} public types");
        assert!(
            unnameable.is_empty(),
            "public types no caller can name; add them to lib.rs's `pub use`:\n{}",
            unnameable.join("\n")
        );
    }

    /// pdfium-render's public type names, read from the vendored fork (see
    /// vendor/pdfium-render/PATCHES.md at the workspace root).
    fn pdfium_type_names() -> std::collections::BTreeSet<String> {
        let item = regex::Regex::new(r"pub\s+(?:struct|enum|trait|type)\s+(\w+)").unwrap();
        let names: std::collections::BTreeSet<String> =
            test_support::rust_sources("../../../vendor/pdfium-render/src")
                .iter()
                .flat_map(|path| {
                    let source = std::fs::read_to_string(path).unwrap();
                    item.captures_iter(&source)
                        .map(|capture| capture[1].to_string())
                        .collect::<Vec<_>>()
                })
                .collect();
        assert!(names.contains("PdfPage") && names.contains("Pdfium"));
        names
    }

    /// The `use` trees of `source`, one per `use` item.
    fn use_trees(source: &str) -> Vec<&str> {
        regex::Regex::new(r"(?m)^\s*(?:pub(?:\([^)]*\))?\s+)?use\s+([^;]+);")
            .unwrap()
            .captures_iter(source)
            .map(|capture| capture.get(1).unwrap().as_str())
            .collect()
    }

    /// Whether `name`, a type both pdfium-render and the core define, means
    /// pdfium-render's in the core file `file`. A definition or an explicit
    /// import wins over a glob import, as in Rust; `use super::*` takes the
    /// parent module's meaning.
    fn means_pdfium(core: &[(String, String)], file: &str, name: &str) -> bool {
        let Some((_, source)) = core.iter().find(|(path, _)| path == file) else {
            return false;
        };
        let defines = regex::Regex::new(&format!(
            r"(?m)^\s*(?:pub(?:\([^)]*\))?\s+)?(?:struct|enum|trait|type)\s+{name}\b"
        ))
        .unwrap();
        let imports = regex::Regex::new(&format!(r"\b{name}\b(\s+as\b)?")).unwrap();
        // One entry per `use` naming it unaliased: whether it comes from
        // pdfium-render.
        let imported_from_pdfium: Vec<bool> = use_trees(source)
            .into_iter()
            .filter(|tree| {
                imports
                    .captures_iter(tree)
                    .any(|capture| capture.get(1).is_none())
            })
            .map(|tree| tree.starts_with("pdfium_render"))
            .collect();
        if defines.is_match(source) || imported_from_pdfium.contains(&false) {
            return false;
        }
        if imported_from_pdfium.contains(&true) || source.contains("use pdfium_render::prelude::*")
        {
            return true;
        }
        let parent = match file.rsplit_once('/') {
            Some((dir, "mod.rs")) => match dir.rsplit_once('/') {
                Some((up, _)) => format!("{up}/mod.rs"),
                None => "lib.rs".to_string(),
            },
            Some((dir, _)) => format!("{dir}/mod.rs"),
            None if file == "lib.rs" => return false,
            None => "lib.rs".to_string(),
        };
        use_trees(source).contains(&"super::*") && means_pdfium(core, &parent, name)
    }

    /// pdfium-render stays an implementation detail: no core `pub` or
    /// `pub(crate)` fn signature, `pub` field, `pub const`/`static`,
    /// `pub type`, `pub` tuple-struct field or `pub use` names one of its
    /// types, outside `backend.rs`, which holds the binding and the host's
    /// listed raw access. A leak would make every caller depend on
    /// pdfium-render's semver and on holding the PDFium lock.
    ///
    /// Two names are both pdfium-render's and the core's: `PdfDocument` and
    /// `PdfLink`. Written with a lifetime (`PdfDocument<'_>`) they are
    /// pdfium-render's, whose types take one and the core's do not;
    /// otherwise they are pdfium-render's wherever the file's imports make
    /// them so (`pdfium.rs` glob-imports the prelude and imports only the
    /// core's `PdfLink`). The core's aliases (`PdfiumDocument`) count as
    /// pdfium-render types. Not scanned: enum variant fields, `pub(super)`
    /// items and the methods of a `pub` trait (the core has none).
    #[test]
    fn core_public_signatures_name_no_pdfium_type() {
        let core = core_production_sources();
        let vendor = pdfium_type_names();
        let core_defined = regex::Regex::new(
            r"(?m)^\s*(?:pub(?:\([^)]*\))?\s+)?(?:struct|enum|trait|type)\s+(\w+)",
        )
        .unwrap();
        let shared: std::collections::BTreeSet<String> = core
            .iter()
            .flat_map(|(_, source)| {
                core_defined
                    .captures_iter(source)
                    .map(|capture| capture[1].to_string())
                    .collect::<Vec<_>>()
            })
            .filter(|name| vendor.contains(name))
            .collect();
        assert!(shared.contains("PdfDocument"), "{shared:?}");
        let alias = regex::Regex::new(r"(\w+)\s+as\s+(\w+)").unwrap();
        let aliases: Vec<String> = core
            .iter()
            .flat_map(|(_, source)| use_trees(source))
            .filter(|tree| tree.starts_with("pdfium_render"))
            .flat_map(|tree| {
                alias
                    .captures_iter(tree)
                    .map(|capture| capture[2].to_string())
                    .collect::<Vec<_>>()
            })
            .collect();
        let with_lifetime = regex::Regex::new(r"(\w+)\s*<\s*'").unwrap();
        let signature =
            regex::Regex::new(r"pub(?:\(crate\))?\s+(?:(?:const|async|unsafe)\s+)*fn\s[^{;]*")
                .unwrap();
        let field =
            regex::Regex::new(r"(?m)^\s*pub(?:\(crate\))?\s+(?:(?:const|static)\s+)?\w+\s*:[^\n]*")
                .unwrap();
        let type_alias = regex::Regex::new(r"(?m)^\s*pub(?:\(crate\))?\s+type\s[^;]*;").unwrap();
        let tuple_struct =
            regex::Regex::new(r"pub(?:\(crate\))?\s+struct\s+\w+[^;{(]*\([^;{]*\bpub\b[^;{]*;")
                .unwrap();
        let reexport = regex::Regex::new(r"(?m)^\s*pub(?:\(crate\))?\s+use\s[^;]*;").unwrap();
        let identifier = regex::Regex::new(r"\w+").unwrap();
        let mut leaks = Vec::new();
        for (name, source) in core.iter().filter(|(name, _)| name != "backend.rs") {
            let pdfium_types: std::collections::BTreeSet<&str> = vendor
                .iter()
                .filter(|vendor_name| {
                    !shared.contains(*vendor_name) || means_pdfium(&core, name, vendor_name)
                })
                .chain(aliases.iter())
                .map(String::as_str)
                .collect();
            let public = signature
                .find_iter(source)
                .chain(field.find_iter(source))
                .chain(type_alias.find_iter(source))
                .chain(tuple_struct.find_iter(source))
                .chain(reexport.find_iter(source));
            for item in public {
                let text = item.as_str();
                let lifetimed: Vec<&str> = with_lifetime
                    .captures_iter(text)
                    .map(|capture| capture.get(1).unwrap().as_str())
                    .filter(|word| shared.contains(*word))
                    .collect();
                let leaked: Vec<&str> = identifier
                    .find_iter(text)
                    .map(|word| word.as_str())
                    .filter(|word| {
                        *word == "pdfium_render"
                            || pdfium_types.contains(*word)
                            || lifetimed.contains(word)
                    })
                    .collect();
                if !leaked.is_empty() {
                    leaks.push(format!("{name}: {leaked:?} in `{}`", text.trim()));
                }
            }
        }
        assert!(
            leaks.is_empty(),
            "pdfium-render types in the core's public surface:\n{}",
            leaks.join("\n")
        );
    }

    /// One binding and one lock per process, both in `backend.rs`. A second
    /// `ReentrantMutex` guarding PDFium, or a second bind, would let two
    /// callers drive the single-threaded library at once: the intermittent
    /// SIGSEGV of 2026-09-06. A host cannot make either: only this crate
    /// depends on pdfium-render (GlassWork's contract lock
    /// `only_glasspdf_core_depends_on_pdfium_render`).
    #[test]
    fn the_pdfium_binding_and_its_lock_live_only_in_the_backend() {
        let owners = [
            "ReentrantMutex::new",
            "bind_to_library",
            "bind_to_system_library",
            "Pdfium::new",
            "Pdfium::default",
        ];
        let core = core_production_sources();
        let backend = &core
            .iter()
            .find(|(name, _)| name == "backend.rs")
            .unwrap()
            .1;
        assert_eq!(backend.matches("ReentrantMutex::new").count(), 1);
        let elsewhere: Vec<String> = core
            .iter()
            .filter(|(name, _)| name != "backend.rs")
            .flat_map(|(name, source)| {
                owners
                    .iter()
                    .filter(|owner| source.contains(**owner))
                    .map(move |owner| format!("{name}: {owner}"))
                    .collect::<Vec<_>>()
            })
            .collect();
        assert!(
            elsewhere.is_empty(),
            "PDFium binding or lock outside backend.rs: {elsewhere:?}"
        );
    }

    /// Every `pub` or `pub(crate)` core function whose own body reaches
    /// PDFium (the owned handle's `.inner()` or `.scratch()`, or a backend
    /// open) takes the lock in that body. Helpers (`pub(super)` or private)
    /// run under their caller's lock, and that rests on review, not on this
    /// lock: a public function that reaches
    /// PDFium only through an unguarded helper passes here. `annotate`, for
    /// one, takes it in the private `annotate_with`.
    #[test]
    fn public_core_functions_that_reach_pdfium_take_the_lock() {
        let reaches =
            regex::Regex::new(r"\.inner\(\)|\.scratch\(|backend::(?:open_|create_document)")
                .unwrap();
        let mut checked = Vec::new();
        let mut unguarded = Vec::new();
        for (name, source) in core_production_sources() {
            for function in test_support::functions(&source) {
                let public = matches!(function.visibility.as_str(), "pub" | "pub(crate)");
                if function.test_only || !public || !reaches.is_match(&function.text) {
                    continue;
                }
                checked.push(format!("{name}: {}", function.name));
                if !function.text.contains("guard(") {
                    unguarded.push(format!("{name}: {}", function.name));
                }
            }
        }
        assert!(
            checked.contains(&"document.rs: pages".to_string()),
            "{checked:?}"
        );
        assert!(
            unguarded.is_empty(),
            "public core functions reach PDFium without the lock: {unguarded:?}"
        );
    }

    /// `testing` is test scaffolding, not API: it compiles only for this
    /// crate's tests and under the `test-support` feature, which is off by
    /// default, and it is hidden from the docs. A host enables the feature
    /// for its tests alone (GlassWork: `[dev-dependencies]`).
    #[test]
    fn test_helpers_compile_only_for_tests_and_the_test_support_feature() {
        let lib = std::fs::read_to_string(
            std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("src/lib.rs"),
        )
        .unwrap();
        assert!(
            lib.contains(concat!(
                "#[cfg(any(test, feature = \"test-support\"))]\n",
                "#[doc(hidden)]\n",
                "pub mod testing;\n"
            )),
            "lib.rs must declare `testing` behind the test-support feature and #[doc(hidden)]"
        );
        let manifest = std::fs::read_to_string(
            std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("Cargo.toml"),
        )
        .unwrap();
        let features = manifest
            .split_once("[features]")
            .and_then(|(_, rest)| rest.split("\n[").next())
            .expect("a [features] table");
        assert!(
            features.contains("default = []") && features.contains("test-support = []"),
            "test-support must exist, enable nothing else, and stay out of the defaults: {features}"
        );
    }

    /// The source locks read every production line: a `#[cfg(test)]` on a
    /// module declaration or a `use` cuts nothing (this file opens with
    /// four), a test module drops out whole, and code after one stays.
    #[test]
    fn source_locks_read_past_test_declarations_and_test_modules() {
        let source = concat!(
            "#[cfg(test)]\nmod corpus;\n",
            "#[cfg(test)]\npub(crate) use write::tests::stream;\n",
            "fn facade() {}\n",
            "#[cfg(test)]\nmod tests {\n    fn only_in_tests() {}\n}\n",
            "fn after_tests() {}\n",
            "#[cfg(test)]\npub(super) mod more_tests {\n    fn also_in_tests() {}\n}\n",
        );
        assert_eq!(
            test_support::production_source(source),
            concat!(
                "#[cfg(test)]\nmod corpus;\n",
                "#[cfg(test)]\npub(crate) use write::tests::stream;\n",
                "fn facade() {}\n",
                "fn after_tests() {}\n",
            )
        );
    }

    /// Performance gate for the reader's first paint, and the record of a
    /// mistake worth not repeating.
    ///
    /// I first measured this pipeline through Python bindings over the same
    /// native PDFium, saw PNG cost ~106ms against JPEG's ~10ms, and switched
    /// the reader to JPEG. In this stack the ordering is the other way round:
    /// release build, one Letter page at 2x device pixel ratio, PNG ~6ms and
    /// JPEG ~22ms. Pillow compresses PNG with zlib at level 6 and encodes JPEG
    /// with libjpeg-turbo; the `png` crate uses `fdeflate` and `image`'s JPEG
    /// encoder is pure Rust. The proxy was wrong in both directions at once.
    ///
    /// So this test times both encoders on the same bitmap in the same run and
    /// asserts the one actually shipped is the cheaper — self-calibrating, so
    /// it survives a slow shared runner and any fixture. It holds in both
    /// profiles now that `[profile.dev.package]` optimizes the codec stack:
    /// debug ~90ms against ~369ms, release ~6ms against ~22ms. Without that
    /// profile entry the debug ordering flips, which is why it is there.
    #[test]
    fn the_display_encoder_is_the_cheaper_of_the_two() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("encode-budget-fixture.pdf");
        let body = (1..=2_000)
            .map(|line| format!("Encode budget fixture line {line}"))
            .collect::<Vec<_>>()
            .join("\n");
        std::fs::write(&path, test_support::text_pdf("Encode budget", &body)).unwrap();

        let document = match PdfDocument::open(std::fs::read(&path).unwrap()) {
            Ok(document) => document,
            Err(error) if error.is_backend_unavailable() => {
                eprintln!("Skipping PDFium-backed encode budget: {error}");
                return;
            }
            Err(error) => panic!("Could not open fixture: {error}"),
        };
        let bitmap = {
            let _pdf_guard = backend::operation_guard();
            pdfium::render_page_bitmap(document.inner(), 1, 1700)
                .expect("Could not rasterize fixture page")
        };

        let shipped_started = std::time::Instant::now();
        let shipped = encode_page_image(bitmap.clone()).unwrap();
        let shipped_elapsed = shipped_started.elapsed();

        let alternative_started = std::time::Instant::now();
        let mut alternative = Vec::new();
        image::codecs::jpeg::JpegEncoder::new_with_quality(&mut alternative, 90)
            .encode_image(&image::DynamicImage::ImageRgba8(bitmap).into_rgb8())
            .unwrap();
        let alternative_elapsed = alternative_started.elapsed();

        eprintln!(
            "1700px page encode: shipped(png) {shipped_elapsed:?} ({} bytes), jpeg {alternative_elapsed:?} ({} bytes)",
            shipped.len(),
            alternative.len()
        );
        assert!(
            shipped_elapsed <= alternative_elapsed,
            "the shipped encoder ({shipped_elapsed:?}) is no longer the cheaper option ({alternative_elapsed:?}); re-measure before keeping it"
        );
    }

    /// Pages in the smaller document of a growth measurement; the larger has
    /// [`GROWTH_STEP`] times as many.
    pub(super) const GROWTH_BASE_PAGES: usize = 120;
    pub(super) const GROWTH_STEP: u32 = 4;
    /// Linear work may grow 4x over a 4x step and quadratic work 16x; 8x
    /// is their geometric midpoint.
    pub(super) const LINEAR_GROWTH_BOUND: u32 = 8;
    /// Work that must not depend on the document's length grows 1x; 2x is
    /// the midpoint between that and linear growth.
    pub(super) const CONSTANT_GROWTH_BOUND: u32 = 2;
    /// A ratio of two timings shorter than this is noise, not growth.
    const GROWTH_NOISE_FLOOR: std::time::Duration = std::time::Duration::from_millis(10);
    /// Each side repeats as often as the smaller side needs to total about
    /// this, 5x the noise floor, so a faster machine or a release build
    /// still compares measurable times.
    const GROWTH_SAMPLE_TARGET: std::time::Duration = std::time::Duration::from_millis(50);
    const GROWTH_MAX_REPEATS: u32 = 32;

    /// A text PDF of `pages` pages (the text writer fits 42 lines a page).
    pub(super) fn text_pdf_of_pages(dir: &Path, pages: usize) -> PathBuf {
        let path = dir.join(format!("growth-{pages}-pages.pdf"));
        let body = (1..=(42 * pages))
            .map(|line| format!("Growth fixture line {line}"))
            .collect::<Vec<_>>()
            .join("\n");
        std::fs::write(&path, test_support::text_pdf("Growth fixture", &body)).unwrap();
        path
    }

    /// The repo's perf doctrine: judge growth over a 4x larger input, never
    /// a wall-clock budget, so a slow shared runner cannot fail the gate and
    /// a fast machine cannot hide a regression under it. A first, discarded
    /// call of the smaller side sizes how often each side repeats (up to
    /// [`GROWTH_MAX_REPEATS`]) to reach [`GROWTH_SAMPLE_TARGET`]. Up to three
    /// interleaved rounds then keep each side's fastest total and stop at the
    /// first round that fits.
    ///
    /// A smaller side still under the noise floor is not judged: the test
    /// stays green locally, but its `UNVERIFIED growth:` line fails CI's
    /// PDF module step, so a vacuous ratio cannot pass there.
    pub(super) fn assert_growth_within(
        what: &str,
        bound: u32,
        mut small: impl FnMut() -> std::time::Duration,
        mut large: impl FnMut() -> std::time::Duration,
    ) {
        let once = small().as_nanos().max(1);
        let repeats = GROWTH_SAMPLE_TARGET
            .as_nanos()
            .div_ceil(once)
            .min(u128::from(GROWTH_MAX_REPEATS)) as u32;
        let total = |side: &mut dyn FnMut() -> std::time::Duration| {
            (0..repeats).map(|_| side()).sum::<std::time::Duration>()
        };
        let (mut fastest_small, mut fastest_large) =
            (std::time::Duration::MAX, std::time::Duration::MAX);
        for _ in 0..3 {
            fastest_small = fastest_small.min(total(&mut small));
            fastest_large = fastest_large.min(total(&mut large));
            if fastest_large < fastest_small * bound {
                break;
            }
        }
        let measured = format!(
            "{what}: {fastest_small:?} -> {fastest_large:?} for {repeats} repeat(s) over {GROWTH_STEP}x the pages (bound {bound}x)"
        );
        if fastest_small < GROWTH_NOISE_FLOOR {
            eprintln!("UNVERIFIED growth: {measured}; the smaller side is under the {GROWTH_NOISE_FLOOR:?} noise floor, so it is not judged");
            return;
        }
        eprintln!("{measured}");
        assert!(
            fastest_large < fastest_small * bound,
            "{what} grew from {fastest_small:?} to {fastest_large:?} over {GROWTH_STEP}x the pages; the bound is {bound}x"
        );
    }

    /// Describing a document walks every page, so it may grow linearly with
    /// the document but not faster: walking from the first page again for
    /// every page grows ~16x and fails. Opening a reader-backed handle and
    /// rendering one page, which is what each of GlassWork's per-call path
    /// reads does, must not grow with the document at all: thumbnailing
    /// every page first fails. An open that hashes the source or walks its
    /// pages is too cheap beside a render for this ratio to see (measured
    /// 1.5x and 1.4x against the 2x bound, pdf-08d);
    /// `document::tests::a_reader_backed_handle_reads_what_it_needs_and_hashes_on_demand`
    /// and the unloadable-page test catch those.
    ///
    /// This replaces 8 s ceilings that could not fail on a fast machine. The
    /// regression they named, rasterizing every page on open, took 237 ms for
    /// 120 pages at 1200px in a debug build on an M-series Mac. It is linear,
    /// so the descriptor's growth ratio does not catch it; the one-page
    /// render's does.
    #[test]
    fn large_pdf_open_grows_linearly_and_one_page_render_not_at_all() {
        let dir = tempfile::tempdir().unwrap();
        let small_pages = GROWTH_BASE_PAGES;
        let large_pages = GROWTH_BASE_PAGES * GROWTH_STEP as usize;
        let small = text_pdf_of_pages(dir.path(), small_pages);
        let lazy = |path: &Path| PdfDocument::open_reader(std::fs::File::open(path).unwrap());
        // The first open also loads PDFium, so it stays out of the timings.
        match lazy(&small) {
            Ok(_) => {}
            Err(error) if error.is_backend_unavailable() => {
                eprintln!("Skipping PDFium-backed performance assertion: {error}");
                return;
            }
            Err(error) => panic!("Could not open generated large PDF: {error}"),
        }
        let large = text_pdf_of_pages(dir.path(), large_pages);

        let timed_open = |path: &Path, pages: usize| {
            let started = std::time::Instant::now();
            let document = lazy(path).unwrap();
            let described = document.pages().unwrap();
            document.capabilities().unwrap();
            document.revision().unwrap();
            let elapsed = started.elapsed();
            assert_eq!(described.len(), pages);
            elapsed
        };
        assert_growth_within(
            "PDF descriptor",
            LINEAR_GROWTH_BOUND,
            || timed_open(&small, small_pages),
            || timed_open(&large, large_pages),
        );

        let timed_render = |path: &Path, pages: usize| {
            let started = std::time::Instant::now();
            let rendered = lazy(path).unwrap().render_page(pages / 2, 1200).unwrap();
            let elapsed = started.elapsed();
            assert!(!rendered.is_empty());
            elapsed
        };
        assert_growth_within(
            "one 1200px page render",
            CONSTANT_GROWTH_BOUND,
            || timed_render(&small, small_pages),
            || timed_render(&large, large_pages),
        );
    }
}
