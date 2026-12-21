# GlassPDF P2: extraction readiness (superseded)

Status: **superseded (2026-10-01).** This was the preparation document for
moving GlassPDF out of the desktop crate. The move is done: the core, the
agent tools, the CLI, the pdfium-render fork and the TypeScript packages live
in `packages/glasspdf` and its sibling packages, with their own CI
(`.github/workflows/glasspdf-sdk.yml`). The table story it asked to decide
first was already settled (glass-tabular is a path dependency). Its API
inventory, crate plan and release steps no longer describe the code. Read
these instead:

- `packages/glasspdf/README.md` and `packages/glasspdf/docs/api.md` for the
  current contract;
- `packages/glasspdf/docs/publication.md` for the offline dry runs and the
  publication blockers;
- `packages/glasspdf/docs/support.md` for the pre-1.0 policy.

The text below is kept as the record of the plan as written before the move.
It does **not** create a repo, publish a crate, or release anything.

All paths below are relative to the repo root. The inventory was taken from
`apps/desktop/src-tauri/src/glass_pdf/` on branch `glasspdf/plan-remaining`:
`mod.rs`, `document.rs`, `pdfium.rs`, `transaction.rs`, `write.rs`
(`corpus.rs` is `#[cfg(test)]`).

## (a) Public API surface inventory — what would become glasspdf-core

The module's contract is the `pub use` re-exports in `mod.rs` plus the free
functions and types defined there. The PDFium backend stays private by design
("callers speak in PDF capabilities, stable anchors, pages, search hits, and
revisions").

Every public function returns `PdfError { kind, message }` (`error.rs`). A
caller branches on `PdfErrorKind`, never on the message: `BackendUnavailable`,
`Malformed`, `PasswordRequired`, `PasswordIncorrect`, `InvalidRequest`, `Unsupported`,
`SignedRewriteRefused`, `EncryptedRewriteRefused`, `StaleRevision`,
`LimitExceeded`, `Cancelled`, `Io` and `Backend`. `From<PdfError> for String` keeps a
host's `?` into `String` compiling with the message unchanged.

**Reads (document.rs, via `PdfDocument`)**

| Item | Shape |
|---|---|
| `PdfDocument::open(bytes: Vec<u8>) -> Result<Self, PdfError>` | bytes in, no paths — the core has no files; walks every page, so a damaged page refuses the open |
| `PdfDocument::open_reader(reader: impl Read + Seek + Send + 'static) -> Result<Self, PdfError>` | the same type over a host reader PDFium reads lazily: no copy held, no hash and no page walk at open; a damaged page is refused by the read that reaches it (pdf-08d) |
| `open_with_password(bytes, PdfPassword, hooks)`, `open_reader_with_password(reader, PdfPassword)` | a user-password document, with the HOST's password (`PdfPassword::new` refuses a NUL; no serde, `Debug`/`Display` print `PdfPassword(***)`, zeroed on drop): none is `PasswordRequired`, a wrong one `PasswordIncorrect`; the owner password grants every permission. The handle keeps the password for its writes, whose outputs stay encrypted under it and `/P` (pdf-13) |
| `PdfRevision::of(bytes: &[u8]) -> Self` | `{ byte_size, content_hash }` (sha256); the core revision carries no mtime |
| `revision() -> Result<&PdfRevision>`, `bytes() -> Result<Cow<[u8]>>`, `page_count()` | accessors; a reader-backed handle hashes on first `revision()` (streamed, then cached) and reads its whole source for `bytes()` and for every write's scratch copy; a failed read is `Io` |
| `capabilities() -> Result<PdfCapabilities>` | `{ renders_pages, text_selection, search, links, stable_citations, annotations, edits }`; the text-layer walk can be cancelled, which is its one failure (pdf-12). Versioned saving is the host's claim (`host_capabilities.versioned_saving` on GlassWork's descriptor) |
| `pages() -> Vec<PdfPageDescriptor>` | `{ page_number, label, width_points, height_points, intrinsic_rotation_degrees }` |
| `render_page(page_number, target_width_px) -> Vec<u8>` | PNG bytes (PNG is the measured-cheaper encoder; the TS reader types the blob `image/png` and never sniffs) |
| `page_content(page_number) -> PdfPageContent` | `{ text_spans: [{ text, bbox }], links: [{ bbox, target }], annotations: [AnnotationInfo] }` — points, zoom-independent |
| `text_layer(page_number) -> PdfTextLayer` | `{ page_number, text, spans: [{ span: PdfTextSpan, start_char, end_char }] }` — `text` is PDFium's character stream (`\r\n` kept, NUL and unpaired surrogate halves dropped); `spans` are exactly `page_content`'s `text_spans`, each located by character offsets (end exclusive, `text[start..end] == span.text`) (pdf-08e) |
| `search(query, max_results) -> Vec<PdfSearchHit>` | `{ page_number, excerpt, bboxes }` |
| `resolve_anchor(anchor) -> PdfResolvedAnchor` | `PdfAnchor::Pdf { page_number, bbox, text }` → stable citation |
| `table_candidates() / capture_table(id)` | conservative text-layer table detection (no candidate rather than a fabricated spreadsheet) |
| `plain_text()` | whole-document text |
| `permissions() -> Option<PdfAccessPermissions>` | `/P` for the password the handle was opened with; `None` for a security handler pdfium-render cannot read (AES-256 R5/R6), and every write is then refused |
| `outline(max_items) -> PdfOutline` | `{ items: [{ title, depth, page_number }], truncated }` depth first; a cyclic `/First`/`/Next` ends; loads no page (pdf-13) |
| `metadata() -> PdfMetadataInfo` | the `/Info` entries (title, author, subject, keywords, creator, producer, raw creation and modification dates); XMP is not read (pdf-13) |
| `structure(page_number, max_elements) -> PdfStructure` | `{ tagged, elements: [{ depth, element_type, title, alt_text, actual_text, lang, id, marked_content_ids }], truncated }`: the page's tagged structure tree pre-order, each element once; `tagged` is the catalog's `/MarkInfo /Marked`, and PDFium reads no tree without it (pdf-14, through the fork's `PdfPage::structure_elements`) |
| `fonts(max_pages) -> PdfFontCensus` | `{ fonts: [{ name, embedded }], pages_checked, truncated }` over the first `max_pages` pages; a cancellable page walk (pdf-13) |
| `form_fields() -> Vec<FormFieldInfo>` | `{ name, value, fillable, kind }` |
| `annotations() -> Vec<AnnotationInfo>` | every `/Annots` entry |
| `text_census() -> TextCensus` | `{ pages, chars, per_page_chars }` — non-whitespace chars per page and in total; `pages_without_text()` lists the textless pages (pdf-12) |
| `open_with_hooks(bytes, hooks)`, `with_hooks(Arc<dyn PdfHooks>) -> Self` | binds the host's cancellation, progress, clock and ids (pdf-12); `open_with_hooks` binds them before the open's own page walk: every page walk checks `is_cancelled` before each page and reports `PdfProgress::Page`, each verification render checks first, `apply` checks and reports per edit, annotation `/NM`, `/CreationDate`, `/M` and a filled text field's `/M` come from `now`/`new_annotation_id`; a cancelled call is `PdfErrorKind::Cancelled` |
| `PdfLimits::CURRENT` | every enforced ceiling: render width clamps 160–3200 px, `max_render_pixels`, `max_search_results` 500, `max_transaction_edits` 128, `max_drawn_text_chars` 2000, `max_inserted_pages` 1000 (pdf-19), `max_redact_areas` 1000 (pdf-23), `max_image_bytes` 8 MiB and `max_image_pixels` 25,000,000 (pdf-20; an 8 MiB asset is about 10.7 MiB as base64, for a host that carries it in a request); refusals are `LimitExceeded` naming the field (pdf-12) |
| `images(page_number) -> Vec<PdfImageInfo>`, `extract_image(page_number, index) -> Vec<u8>` | `{ page, index, bbox, width_px, height_px, filters, extract_keeps_mask }` per image the page draws, drawing order, form XObjects descended, `bbox` carried through every enclosing form into page space; `extract_image` returns a PNG at the stored size, read on a fresh parse: an axis-aligned image through PDFium's rendered read (soft mask applied), a turned one as its raw stored pixels without its mask (the rendered read would distort it); over `max_image_pixels` refused before decoding. `/P` `extract` is reported, not enforced (pdf-20) |

**Edits.** The core's writes are `PdfDocument` methods that return the new
document and a report: `overlay`, `fill_form`, `annotate`,
`remove_annotations`, `update_annotations`, `rotate`, `delete_pages`,
`reorder_pages`, `insert_blank_pages`, `crop`, `flatten`, `watermark`,
`stamp_image`, `redact`, `split`,
`PdfDocument::merge`, `PdfDocument::assemble` and `apply`. GlassWork edits
an existing PDF only through `apply`: the agent's canonical tools
(`apply_pdf_edits`, then `save_pdf`, in `src/agent/glass_pdf_tools.rs`) and
the reader's `glass_pdf_apply_edits` command compile to the same
`PdfTransaction`. The host adapter `src/glass_pdf/paths.rs` keeps only the
file-level calls `pdf_export` and `inspect` make (pdf-33b retired
`pdf_edit`'s per-op adapters and their `Written` wrapper): each reads the
source file, runs the core and writes new files, never the source:

| Host function | Returns |
|---|---|
| `split(source, output_dir)` | `SplitReport`: new `page-N.pdf` files only, with the core's `SplitReport` (what the copies dropped) flattened in; a taken name refuses the whole split |
| `merge(sources, output)` | `MergeReport`, whose `assembly` is the core's `AssembleReport`; an output naming any input is refused |
| `extract_image(source, page, index, output)` | `ExtractImageReport`: one image as a new PNG, never replacing a file |
| `form_fields(source)`, `text_census(path)` | the core's `FormFieldInfo` list and `TextCensus`, read lazily |

`PdfOperation` today: `Overlay`, `FillForm`, `Annotate`, `Rotate`,
`RemoveAnnotations` and `UpdateAnnotations` (pdf-21), and `DeletePages`,
`ReorderPages`, `InsertBlankPages` and `Crop` (pdf-19), `Flatten`
(pdf-22), `Watermark` and `StampImage` (pdf-20), and `Redact` (pdf-23).
All edits refuse (rather
than silently invalidate) documents carrying signature values.

| Core page organization (pdf-19) | Contract |
|---|---|
| `rotate(degrees, pages: Option<&[u32]>)` | `RotateReport { source_revision, output_revision, degrees, pages, page_count, pages_checked, mismatches }`; `Rotate { degrees, pages? }` in a transaction, `pages` absent turning every page |
| `delete_pages(&[u32])`, `reorder_pages(&[u32])`, `insert_blank_pages(after, count, width_points?, height_points?)` | `PageOpsReport { source_revision, output_revision, page_count_before, page_count_after, page_map, pages_checked, mismatches, note }`. Delete refuses deleting every page; `order` must name every page once (the fork's `move_pages`, so fields, outline and internal links follow their pages); a blank page takes page `after`'s displayed size unless given, within 3-14400 pt, at most `max_inserted_pages` per edit. A deleted page's own content stream is not written (measured), but its fields leave orphaned `/Fields` entries and links or outline entries to it resolve to nothing. "Extract" is deleting the complement |
| `crop(rect, pages: Option<&[u32]>)` | `CropReport { …, rect, text_outside_crop_retained, content_removal_performed: false, note }`: `/CropBox` only, inside each page's MediaBox, the `ModifyContents` permission. Nothing is removed: PDFium and pypdf still extract the hidden text (PDFKit does not) |
| every page op | reads every output page back and compares it with what `page_map` puts there: displayed size to half a point, rotation, and the source page's words in any order (PDFium orders a turned page's lines by its display). A difference is a `PageMismatch`, and `verification.pages_mismatched` fails the receipt |
| `PdfDocument::assemble(&[PdfPagePick { document, pages }])`, `merge(&[&PdfDocument])` | a new document of copied pages and `AssembleReport { output_revision, inputs, page_count, form_fields_before, form_fields_after, outline_items_before, outline_items_after, info_matches_first_input, note }`, measured: the copy keeps content and annotations, widgets included, but no AcroForm (so no form fields), outline, page labels or `/Info` |

| Core edit of an existing annotation (pdf-21) | Contract |
|---|---|
| `AnnotationRef` | `{ id }` (the `/NM`) or `{ page, index }` (the `/Annots` position); an id matching none or several is refused, and a transaction takes a position only with `base_revision` and never after a removal |
| `remove_annotations(&[AnnotationRef])` | `RemoveAnnotationsReport { removed: [{ target, removed, popup, removed_from_listing, visible_change_in_render }], annotations_before, annotations_after, note }`: targets resolve before anything is deleted, deletes run highest index first per page, a markup annotation's `/Popup` goes with it (the fork's `linked_annotation_index`; an untyped pop-up stays). Refused: a form widget (named), a pop-up whose parent is on its page (found by the pop-up's `/Parent` or the parent's `/Popup`; a pair with neither side typed `/Annot` is not linked, so that pop-up is removed alone). `removed_from_listing` is a count on the saved listing; the summary's `annotations_not_removed` fails the rest. Not redaction |
| `update_annotations(&[AnnotationUpdate { target, contents?, author? }])` | `UpdateAnnotationsReport { updated: [{ target, before, contents_read_back, author_read_back, has_appearance, updated_as_requested }], note }`: `/Contents`, `/T` and the host clock's `/M` only. Refused: a widget, a pop-up, a contents change of a `/FreeText` or a GlassPDF `free_text` stamp (drawn text: remove and re-create) or of another writer's stamp (GlassPDF cannot tell whether it draws its `/Contents`), an update that changes nothing; colour is not a field. The summary's `annotations_not_updated` fails a read-back mismatch, and `annotations_without_appearance` an update that lost its `/AP` |

| Core choice fill and flatten (pdf-22) | Contract |
|---|---|
| `FieldValue` | untagged: a string (text), a boolean (checkbox, lone radio), `{ choice }` (a single-select combo or list box's option label, matched exactly; no free text, even in an editable combo), `{ group_option }` (a radio widget's `index_in_group`, 0-based). A multi-select box is not fillable (the focusing click would add to the selection). `FormFieldInfo` gains `options`, `multiselect`, `index_in_group`; a single-select box's `value` is its selected label |
| `fill_form` | a choice selects through the fork's `form_field_select_option_at`; a group option clicks only its widget. `FilledField` gains `group_option` (one entry stands for the group) and `set_as_requested`, which compares every read-back with the request; the summary's `fields_not_set` fails a mismatch |
| `flatten(pages: Option<&[u32]>)` | `FlattenReport { …, pages, fields_flattened, annotations_flattened, pages_checked: [{ page, annotations_left, pixels_lost, pixels_gained, as_expected }], warnings, note }`: PDFium's `FPDFPage_Flatten` after a render with form data (which generates the appearances it bakes; without it a NeedAppearances value and an `/AP`-less note vanished), `ModifyContents` and `Annotate` permissions; a field with widgets on pages both listed and not is refused (one copy would stay editable beside the baked one). The whole `/Annots` goes: links stop working, pop-ups and hidden or non-printing annotations vanish; flattened fields leave `/Fields` (the `/AcroForm` too once empty), and an `/XFA` packet stays (a warning). A page that keeps an annotation or loses 6+ pixels of ink against the source render fails `pages_mismatched`; `verify_transaction` re-runs that check on a supplied output. pdfium-render's `flatten` feature does not compile in 0.9.1, so the default path is used, and the page is dropped the moment it returns (its collections name the closed handle) |

| Core watermarks and image stamps (pdf-20) | Contract |
|---|---|
| `watermark(&WatermarkOp { text, pages?, size = 48, color = [128,128,128], opacity = 0.2, rotation_degrees = 45, layer = foreground })` | `WatermarkReport { …, text, layer, placements: [{ page, bounds, text_extracted, visible_in_render, occluded_text }], font, text_selectable: true, content_removal_performed: false }`: a real text object in the embedded Inter face (glyph check first), centred on the CropBox (else MediaBox), turned about its centre so it reads at `rotation_degrees` as displayed (`/Rotate` added), translucent through the fill alpha (an ExtGState `/ca`). `background` inserts it as the page's first object. Checks on the saved page: extraction (the text must occur on the saved page more often than on the source page, so words the page already has prove nothing); visibility (6+ pixels in `bounds` moved by half what its colour and opacity move white, 4 to 48 per channel), so a background watermark under an opaque image fails `stamps_not_visible`; occlusion (a text span under it with 6+ dark pixels lightened by 48+), failing `text_occluded`. A watermark as dark as the text it crosses merges with it and is not measured as occlusion |
| `stamp_image(&StampImageOp { page, rect, asset, preserve_aspect = true })` | `StampImageReport { …, asset, asset_sha256, asset_bytes, format, width_px, height_px, placed_bounds, visible_in_render, covered_text, digital_signature: false, note, content_removal_performed: false }`: the permission and signature checks run first, and a `rect` that does not meet the page's visible box (CropBox, else MediaBox) is refused `InvalidRequest`; then `PdfHooks::resolve_asset(asset, max_image_bytes)` (default: refused), then the bytes are checked (PNG or JPEG by signature, byte limit, pixel limit from the header before any decode; a PNG decodes under those bounds). A PNG's alpha becomes a soft mask; a JPEG is embedded as it came (`DCTDecode`) unless its EXIF orientation turns or flips it, when it is decoded under the same bounds, turned and embedded as pixels (`width_px`/`height_px` are as displayed). The image is fitted in `rect` (aspect kept unless `preserve_aspect` is false), upright as displayed. Covered text stays in the file and is listed in `covered_text`, disclosed, not failed |
| `verify_transaction_with_hooks(base, transaction, output, hooks)` | `verify_transaction` with the replay's document bound to the host's hooks, so a `stamp_image` resolves its asset again; the host must resolve it to the same bytes (`asset_sha256`). Rechecks each watermark's extraction, visibility and occlusion and each stamp's visibility on the supplied output, clearing what a later step hid in the replay too, and requires each watermark's and stamp's bounds to render alike in the supplied output and the replay (fewer than 6 pixels moved by the op's own visibility threshold: 48 per channel for a stamp, the watermark's faint threshold for a watermark). So an output carrying another image, or a watermark in another colour, size or angle, fails; a difference under that threshold (a slightly different opacity, a few faint pixels) passes |

| Core redaction (pdf-23) | Contract |
|---|---|
| `redact(&RedactOp { areas: [{ page, rect }], fill = [0,0,0], text_policy = refuse, graphics_policy = refuse })` | `RedactReport { …, areas, removed: [{ page, kind, bounds, text, beyond_areas }], collateral_text, document_level_dropped, verification, note }`. Refuses a signed or encrypted document, a `/P` denying `modify_contents`, and a document with form fields (the rebuild drops the AcroForm: flatten first). Each page object meeting an area (text by its glyph boxes, others by bounds, 0.5 pt tolerance) is removed when wholly inside one area; one crossing an edge is refused naming it, or removed whole under `remove_whole_object` (text by `text_policy`; images, vector paths and shadings by `graphics_policy`; a form XObject crossing an edge is always refused). Annotations meeting an area go with their pop-ups; widgets and replies (`/IRT`) to a removed one are refused. Removed objects are set inactive (PDFium leaves them out of the regenerated stream), each area is filled, and the pages are copied into a new document, which drops every catalog entry; `document_level_dropped` lists what it measured. The copy keeps every entry of a page's own dictionary and PDFium cannot remove one, so a page carrying an entry outside `leak_scan::PAGE_KEYS_KEPT` (boxes, `/Rotate`, `/UserUnit`, `/Resources`, `/Contents`, `/Annots`, `/Group`, `/StructParents`, `/Tabs`) is refused after the rebuild, naming the entries: `/PieceInfo`, `/Thumb`, `/AA` and a page's `/Metadata` survived the copy (measured). Annotations outside the areas are kept whole, their actions included. At most `max_redact_areas` areas. Must be a transaction's last edit |
| `RedactionVerification { extraction, raw_bytes, render, coverage, status, passed }` | each check `{ status, findings, not_run }`: failed on any finding, else incomplete on any `not_run`, else passed; the verdict is the worst of the three. Extraction: no glyph meets an area in the output, and each removed text extracts at most as often as the source minus what was removed. Raw bytes (`leak_scan`): a page entry outside the kept set fails; every PDF string (literal, hex, `TJ` arrays joined; decodable streams and outside them) and XMP text; a removed text may be stored as characters only as often as the output shows it, and counts only after calibration (the source's content streams hold it as often as its pages show it), else `not_run` (CID/Identity-H, custom encodings); whatever the calibration, a removed text held as plain bytes in any decoded stream (private data, a script) more often than shown fails; removed image streams, keyed by SHA-256 of their data inflated when Flate is their only filter (PDFium Flate-encodes an unfiltered stream on save), may not stay drawn more often than the source draws them outside the areas, nor stay in the file drawn or not; an embedded font still drawing kept text that drew characters only removed text drew is `not_run`, naming them (`coverage.fonts_keeping_removed_glyphs`: PDFium cannot re-subset a font); an undecodable stream is `not_run`. Render: every page against the source, no pixel outside the areas and objects removed whole moved, and 99% of each area's inner pixels in the fill colour. Folded into `PdfVerificationSummary.redaction_leaks` / `redaction_unverified`; `verify_transaction` re-runs all three on the supplied output |
| Measured limits (2026-09-30) | Word and LibreOffice exports put a line in one text object, so refuse refuses about 98% of single-word redactions; removing the line whole fails the render check because PDFium's content writer drops `Tc` char spacing (Word) and merges same-named font subsets (LibreOffice). No measured export stores text as characters, so none reaches `passed` (Chromium: incomplete). |

**Verification, preservation and sessions (pdf-15).**

| Core API | Contract |
|---|---|
| `PdfVerificationSummary.status` | `PdfVerificationStatus`: `passed`, `failed` (a check flagged, or preservation found a change), `incomplete` (only the `*_unverified` lists are non-empty; never a pass); `passed` is exactly `status == passed` |
| `PdfEditReceipt.preservation` | `PdfPreservationReport { byte_identical: false, byte_identity_reason, untouched_pages, text_changed_pages, links_changed_pages, annotations_changed_pages, image_count_changed_pages, geometry_changed_pages, form_values_changed, page_count_before, page_count_after }`: every page no edit touched, compared between base and output where the page map moved it (text normalized, links and annotations to 0.5 pt, an internal link's target renumbered and a link to a deleted page expected to resolve to none, `/NM` minted by GlassPDF and dates excluded, image objects counted through form XObjects, displayed size and rotation), and every field no fill named on a page the output kept. It walks those pages twice, so `apply` costs time linear in the document (`apply_with_its_preservation_check_grows_linearly`) |
| `verify_transaction(base, &PdfTransaction, output) -> PdfVerificationReport` | replays the transaction on `base` (reproducibility: `replay_receipt_status`) and checks the supplied `output` (`supplied_output_status`): semantic equality with the replay on every page and field (annotations as a multiset), and each step's own checks re-run on it — overlay extraction and visibility, filled-field ink, created annotations' `/AP` presence and visibility, removed annotations' absence from the listing, updated annotations' read-back and `/AP`. A visibility check the replay's own final output also fails (a later step covered the ink) does not count against the output. Not checked: what an appearance draws, and overlay rects. `status` is the worse; `differences` names each failure; `coverage` lists checks run and not run. A base that is not the transaction's is `StaleRevision`, and a replay that fails or is cancelled is an error, both before the output is read; an output that does not open is a `failed` verdict; the output must have the replay's page count, and untouched pages are compared where the page map moved them. Page ops re-run nothing of their own on the output (their checks are the page facts the replay comparison covers). An overlay, fill or annotation edit before a delete, reorder or insert is `Unsupported`: its checks cannot yet follow the move |
| `PdfEditSession::new(PdfDocument, PdfSessionLimits)` | `apply(&tx) -> (&PdfEditReceipt, PdfEvent)`, `apply_if(&tx, admit)` committing only when the host's `admit(&output, &receipt)` accepts (a refusal changes nothing), `undo()`/`redo() -> PdfEvent` restoring exact revisions from kept bytes, `can_undo()`/`can_redo()`, `history()`, `retained_bytes()` (exact, the current revision included), `history_truncated()`, `replay_pair(&revision) -> (base bytes, &tx)` for `verify_transaction`; default limits 32 steps within 128 MiB, the host registry's resident budget |
| `PdfEvent` | `applied { base_revision, revision, operations, dropped }`, `undone { from, revision }`, `redone { from, revision }`, returned by value; no subscription |
| `testing::representative_document()`, `representative_edits()`, `kinds()` | (`test-support`) one edit per `PdfOperationKind` for a two-page form; `PdfOperation::kind`, the crate-private `touched_pages` and `page_map`, and `representative_edit` are exhaustive, so a new op compiles only once it declares all four |

**Host-facing path facades, in the host adapter since pdf-08d**

`open(path)`, `render_page(path, …)`, `page_content(path, …)`, `search`,
`resolve_anchor`, `table_candidates`, `capture_table`, `file_status` live in
`src/glass_pdf/mod.rs` with `PdfDescriptor`, `PdfFileRevision` (content hash
plus mtime) and `PdfFileStatus`. Each read opens a reader-backed
`PdfDocument` over the file for the call, so a large scan is never held in
memory. The core works on bytes or a reader; the host adapter works on
paths. `inspect_text` also lives in the host adapter,
`src/glass_pdf/mod.rs`, as `pub(crate)` and *not* part of the future
surface: it returns the host's `ParsedDocument` and falls back to
Poppler/Tesseract, neither of which belongs to the PDF substrate.

## (b) Dependency-boundary status

**The boundary is a crate boundary (pdf-09).** The core lives in
`packages/glasspdf/crates/glasspdf-core/`, its own workspace, which cannot see
GlassWork, so the compiler now refuses a `crate::` path into the host.
GlassWork links it by path (`apps/desktop/src-tauri/Cargo.toml`), and
`src/glass_pdf/` is the thin host adapter over it.
`core_boundary_names_no_host_layer` scans the core's production code (test
modules removed; the test-only files are read from the `#[cfg(test)] mod x;`
declarations) for what the compiler cannot refuse: Tauri, and the filesystem
(`std::fs`, `std::path`, and the bare `fs`/`Path`/`PathBuf` a glob import
brings in). Its exact allowance list names only `backend.rs`'s PDFium library
candidates; an entry that is no longer needed also fails, so the list only
shrinks. `core_public_signatures_name_no_pdfium_type` keeps pdfium-render's
types out of `pub`/`pub(crate)` fn signatures, fields, consts, type aliases,
tuple-struct fields and `pub use` lines, resolving the two names both define
(`PdfDocument`, `PdfLink`) by lifetime and by the file's imports.

The guard: `the_pdfium_binding_and_its_lock_live_only_in_the_backend`
catches a second lock or bind anywhere in the core's `src/`. A host cannot
make either, because only the core depends on pdfium-render: GlassWork's
contract lock `only_glasspdf_core_depends_on_pdfium_render` reads the
resolved graph (`Cargo.lock`), which catches a renamed, table-form,
target-specific or dev-only dependency alike, and replaced pdf-08e's source
lock over host files. `glasspdf_test_support_is_enabled_for_tests_only`
keeps the `test-support` feature, which hands out the lock, in GlassWork's
dev-dependencies. `public_core_functions_that_reach_pdfium_take_the_lock`
requires the guard in the body of every public core function that reaches
PDFium. A private helper whose callers forget the guard is not caught.

What changed against the list this section used to carry:

- `crate::document_extract` — gone from core production code. The core's
  `backend.rs` owns the PDFium binding and the one operation guard;
  `document_extract` passes its library locations in through
  `configure_library_candidates` and, since pdf-08e, reads PDFs only through
  the public API: Workroom extraction builds its text and citation spans
  from `PdfDocument::text_layer` (the reader's spans, located in the page
  text), and OCR rasters and previews from `render_page`. `host_pdfium` is
  gone, and the guard reaches the host only in test builds. Outside test
  builds the host can name only `pub` core items; the compiler enforces
  that (`check_render_budget` and `PdfError`'s constructors are
  `pub(super)`), but no test forbids a new `pub(crate)` re-export. The
  fixed-width callers (OCR rasters, previews, artifact_verify) restate the
  core's `LimitExceeded` render refusal with their own remedy.
  `inspect_text` (the `parse_pdf_document_sync` compatibility path) moved to
  the host adapter `src/glass_pdf/`. Core tests skip on
  `PdfError::is_backend_unavailable()` and, since pdf-09, build their text
  fixtures with their own `test_support::text_pdf`.

  Limit (pdf-08e): Grounded Research sources indexed before pdf-08e keep
  their stored chunk and block anchors (per-character boxes, page taken
  from the `[page N]` marker), so a chunk that crosses a page break can
  name the next page with the previous page's boxes. Re-indexing does not
  refresh them. A project sync skips a file whose size and mtime match,
  and every indexing path keeps the stored chunks when the extracted
  text's hash is unchanged, which pdf-08e keeps identical on purpose. The
  anchors change only when the file's extracted text changes or the
  source is removed and re-added. Open decision for the lead: add an
  extraction/anchor version to both unchanged checks (the text-hash check
  and the sync's size/mtime check), run a one-off re-chunk migration, or
  accept the limit.
- `crate::glass_tabular` — the core names the external `glass_tabular` crate
  (`packages/glassdocx/crates/glass-tabular`) directly; the table types stay
  in its public return types, so that crate publishes first.
- `crate::utils` — gone (pdf-08d): the atomic write moved with the path
  write adapters to the host adapter's `src/glass_pdf/paths.rs`. pdf-09
  removed the last host reach from core *tests*: they build their own
  fixtures and drive bytes, not the host's path adapters.

Suggested work before extraction:

1. Done (pdf-08b): the lock above fences the core off from the host while
   the split is in progress.
2. Done (pdf-08d): `glasspdf_core` is bytes-or-reader in, bytes out, and the
   thin host adapter `src/glass_pdf/` holds the path facades, the path write
   adapters, `PdfFileRevision` (mtime-based), `validated_file` and
   `inspect_text`. `PdfRevision` (content hash) belongs to the core.
3. Decide the table story first: it is the only public API surface that names
   another workspace crate. `PdfDocument::table_candidates` and
   `capture_table` return `glass_tabular::TableCandidate`/`TableSnapshot`,
   which a caller limited to `glasspdf_core` cannot name, so the clean-room
   consumer (`examples/consumer`, whose reach lock refuses glass-tabular)
   does not exercise the table reads. Either re-export `glass_tabular` from
   the core's root or keep callers naming it directly; the core's name lock
   covers only the types the core defines.

External crates the core would carry (from `Cargo.toml` and the module):
`pdfium-render` (vendored fork, see below), `serde`/`serde_json`, `sha2`,
`image`, `parking_lot`, `uuid`, `tempfile` (tests). The authoritative list is
`Cargo.lock` plus the dependency-audit script (see license checklist).

## (c) License/notice checklist

- **Crate license: Apache-2.0.** The repo is Apache-2.0 (`LICENSE.APACHE`); the
  fixtures are "original, deterministic Apache-2.0 PDF probes". The crate
  ships its own `LICENSE` and `NOTICE` (pdf-09:
  `packages/glasspdf/crates/glasspdf-core/`), after the
  `packages/glassdocx/crates/glassdocx-core/` precedent.
- **`NOTICE` file.** Copyright line "Copyright (c) 2026 GlassWork Enterprises
  Inc. and GlassWork contributors", Apache-2.0 statement, and third-party
  attributions. Precedent: `packages/glassdocx/crates/glassdocx-core/NOTICE`.
- **Vendored pdfium-render: MIT election travels with the fork.** The vendor
  directory is pdfium-render 0.9.1, which upstream offers as "MIT OR
  Apache-2.0"; GlassWork **elects MIT alone** (rationale in
  `packages/glasspdf/vendor/pdfium-render/PATCHES.md`: Apache-2.0 §4(b)
  change notices are a standing burden on a tracking fork). The election is
  declared in the vendor `Cargo.toml`, marked atop each modified file, and
  attributed in the repo `NOTICE` and the crate's
  `packages/glasspdf/crates/glasspdf-core/NOTICE`; upstream `LICENSE.md` is
  retained unmodified. Any workspace that vendors this fork must keep all
  four: the MIT election, `PATCHES.md` (the authoritative list of GlassWork's
  patches), the upstream license, and the NOTICE attribution. The SDK's
  vendor lock (`crates/glasspdf-core/tests/vendor_lock.rs`) fails on a
  modified file that `PATCHES.md` does not list or that lacks the notice.
- **Native PDFium library.** `pdfium-render` binds a native PDFium binary
  (sourced via `vendor/pdfium-render/build.rs` / `config.toml`). Before any
  publish, confirm the redistribution story for that binary and add PDFium's
  BSD-3-Clause attribution to the crate's NOTICE/README. Open check, not done.
- **Dependency license audit.** Done (pdf-11):
  `packages/glasspdf/scripts/dependency-audit.py` is the GlassDocx audit
  (`packages/glassdocx/scripts/dependency-audit.py`, same allowed set) over
  the SDK workspace, and `glasspdf-sdk.yml` runs it. It differs from the
  GlassDocx audit in three ways: it resolves `--all-features` (a
  default-feature read missed the optional schemars graph), it fails unless
  every `Cargo.lock` crate was audited, and it fails unless the clean-room
  consumer's `Cargo.lock` resolves only crates, at versions, the workspace
  lock does. Its 2026-09-28 run audited 109 crates, all permitted.

## (d) CI shape

The extracted crate's CI must run the in-tree gates worth carrying — not just
"cargo test", but the gates that encode past mistakes:

- `committed_corpus_matches_its_manifest` — every fixture's bytes and sha256;
  the manifest now carries `description`/`expectations` too (the test only
  reads `bytes`/`sha256`, so it is forward compatible).
- The `corpus_*` tests: links/labels/rotation/annotations/anchors;
  image-only exact-color golden with no invented text; form value + bounded
  120-page search; malformed inputs failing cleanly; signature presence and
  rewrite refusal.
- `core_boundary_names_no_host_layer` and `core_public_signatures_name_no_pdfium_type` (see (b)).
- `page_image_bytes_are_png` — the PNG contract with the TS reader.
- `the_display_encoder_is_the_cheaper_of_the_two` — self-calibrating encoder
  gate (release PNG ~6ms vs JPEG ~22ms on a Letter page at 2x; the ordering
  once flipped in a different stack, which is why the test re-measures).
- `file_revision_streams_the_same_hash_as_a_whole_file_read` and
  `file_status_detects_external_changes_without_mutating_the_source` (or their
  adapter equivalents if `file_status` stays host-side).
- `large_pdf_open_grows_linearly_and_one_page_render_not_at_all` — growth
  ratios over a 4x longer document (120 to 480 pages): open within 8x, one
  page's render within 2x. They replaced 8s ceilings that could not fail on a
  fast machine; neither catches eager rasterization on open, which is linear
  (237 ms for 120 pages at 1200px, debug, M-series Mac).
- The donated-file skip shape from `tests/roundtrip_goldens.rs`:
  real-file tests skip with a printed reason when files are absent, never fail.
- The `no_real_db_in_tests.rs` spirit: fixture-only, no network, no system
  services.
- **The native PDFium library must be installed in CI.** Every PDFium-backed
  test degrades to a printed `UNVERIFIED` skip without it; a green run that
  skipped everything proves nothing. CI must fail if the PDFium-gated tests
  all skip (count the skips or gate on the library's presence).

## (e) Examples plan

`examples/` in the extracted crate, each runnable against
`fixtures/pdf/generated/`:

1. `open_inspect.rs` — open bytes, print descriptor (pages, labels,
   dimensions, rotation), capabilities, page content (text spans, links,
   annotations).
2. `render.rs` — render a page to PNG bytes, write to disk; note the
   `image/png` contract.
3. `edit.rs` — overlay text on the flat-form fixture, add a sticky-note
   annotation, fill a text field, rotate; print each receipt.
4. `verify.rs` — build a `PdfTransaction`, `apply` it, print
   `PdfEditReceipt` + `PdfVerificationSummary`; demonstrate `file_status`
   detecting an external edit (adapter-level).
5. `export.rs` — `bytes()` round-trip integrity, `split` + `merge`.

Every example asserts on the committed fixtures (needle strings, page counts)
so examples double as documentation tests.

## (f) Non-goals

- **No publishing.** Nothing goes to crates.io, and no version numbers are
  minted for public consumption.
- **No repo creation.** No new GitHub repository, no mirror, no transfer.
- **No stability promises.** The API is explicitly pre-release; no semver
  commitments, no deprecation policy.
- **No new coverage.** CJK/RTL fonts, native scanner files, real signed
  documents, and native-viewer certification are separate work, tracked in
  `docs/glasspdf-native-certification-protocol.md` and the fixtures README's
  donated-corpus table.
- Release — in any form — is an explicit user action. This document prepares
  for it; it does not start it.
