# API and contracts

This describes `glasspdf-core` and `glasspdf-agent` 0.1.0 as GlassWork uses
them after the agent cutover. The API is pre-1.0: see
[the support policy](support.md) for what may change. Test names are
`cargo test` filters in this workspace unless a path says otherwise.

## One document type

`PdfDocument` is the only document handle. It opens owned bytes
(`PdfDocument::open`) or any `Read + Seek + Send` source
(`PdfDocument::open_reader`) and answers the same reads either way
(`document::tests::open_from_a_reader_answers_the_same_as_open_from_bytes`).
A reader-backed handle reads only what PDFium asks for and hashes its source
the first time `revision()` is called. `bytes()` returns the exact bytes the
handle opened. The crate never opens a path.

`open_reader` loads no page, so a damaged page is refused by the read that
reaches it; `open` walks every page. Hooks bind at the open
(`open_with_hooks`, and `open_with_password`, which takes them too), so the
open's own page walk honors them, or afterwards with `with_hooks`. A password
opens through `open_with_password` or `open_reader_with_password`. It is a
`PdfPassword`, which only a host builds: no request type carries one, it has
no serde impl, and its `Debug` and `Display` print `PdfPassword(***)`. See
[security](security.md).

`PdfRevision` is the content address of a revision: its SHA-256 and byte size
(`document::tests::revisions_are_content_addressed`).

## Reads

| Read | Returns | Bound |
|---|---|---|
| `page_count`, `pages` | Count; each page's number, label, size in points and `/Rotate` | Every page |
| `capabilities` | Renders, text selection, search, links, citations, annotations, edits: computed from the text layer, signatures and `/P` | Walks pages until it finds text |
| `permissions` | `/P` for the handle's password; `None` when PDFium cannot read the security handler (R5/R6) | Loads no page |
| `form_traits` | XFA, `/Perms` usage rights, `/SigFlags`, and the warnings a fill carries | Loads no page, but scans the whole source (a reader-backed handle reads it into memory); inflates at most 8 MiB per object stream and 64 MiB in all, past which a key it did not find reads as unknown, not absent |
| `render_page(page, width_px)` | One page as PNG | Width clamped to 160–3200 px; refused past `max_render_pixels` |
| `page_content(page)` | Text spans, links and annotations in PDF points | One page |
| `text_layer(page)` | The page's text with each span located in it | One page |
| `plain_text` | Every page's selectable text | Never OCR |
| `search(query, max)` | Hits with boxes (several when a match wraps) | At most 500 hits |
| `resolve_anchor` | A citation anchor's boxes | One page |
| `fonts(max_pages)` | Fonts drawn and whether each is embedded | First `max_pages` pages, `truncated` says if more exist |
| `outline(max)`, `metadata()` | Bookmarks depth first; the `/Info` entries | Loads no page |
| `structure(page, max)` | Tagged structure elements, pre-order | At most `max` |
| `form_fields`, `annotations` | Every field and every `/Annots` entry | Every page |
| `images(page)`, `extract_image(page, index)` | Image objects with box, pixel size and filters; one image as PNG | `max_image_pixels` |
| `text_census`, `pages_without_text` | Characters per page | Every page |
| `table_candidates`, `capture_table` | glass-tabular's table candidates and snapshots | Every page |

Every read leaves the source bytes unchanged. Reads that walk pages honor
cancellation (see Hooks).

## Writes

Each write is a method returning a new `PdfDocument` and a typed report:
`overlay`, `fill_form`, `annotate`, `remove_annotations`,
`update_annotations`, `flatten`, `watermark`, `stamp_image`, `rotate`,
`delete_pages`, `reorder_pages`, `insert_blank_pages`, `crop`, `redact`,
`merge` and `assemble`. `split` returns one new document per page, with no
report. A write opens a scratch copy of the source,
saves it, reopens what it saved and measures the report on those bytes. The
source handle never changes.

`PdfTransaction { base_revision, actor, edits }` applies a list of
`PdfOperation`s in order through `PdfDocument::apply`, which returns the
output and a `PdfEditReceipt`. There are 14 operation kinds: `overlay`,
`fill_form`, `rotate`, `annotate`, `remove_annotations`,
`update_annotations`, `delete_pages`, `reorder_pages`, `insert_blank_pages`,
`crop`, `flatten`, `watermark`, `stamp_image` and `redact`
(`transaction::tests` locks the list to `testing::kinds()`). Split, merge and
assemble produce several documents or take several, so they are methods, not
operations.

- `base_revision` guards the transaction: `apply` refuses any other revision
  with `StaleRevision`. Without it, the receipt records which revision ran.
- Unknown fields are refused on transactions and edits, so a misspelled guard
  cannot drop silently.
- A transaction applies at most 128 edits (`PdfLimits::max_transaction_edits`).
- New annotation rectangles must intersect the visible page bounds
  (CropBox intersected with MediaBox). A wholly off-page rectangle is an
  `InvalidRequest` that reports the actual bounds before writing. Partial
  overlap is allowed; existing off-page annotations and their metadata edits
  remain supported.
  The annotation bounds tests cover cropped, reordered and rotated pages.
- The receipt's `preservation` compares every page no edit touched, and every
  field no fill named, between source and output; a change there fails it.
- `verification.status` is `passed`, `incomplete` or `failed`. A check that
  could not run makes it `incomplete`, never `passed`; `verification.passed`
  is true only for `passed`.

`pdf_operation_schema()` (feature `schema`) returns the JSON Schema of one
edit, generated from the types `apply` deserializes.

## Verification

`verify_transaction(base, transaction, output)` replays the transaction on
`base` and compares the supplied `output` with the replay. It does not trust a
receipt. It re-runs each step's own checks (appearance streams, visibility,
read-back) on the supplied output as well as on the replay, so an output with
its annotations' `/AP` removed fails while the replay passes
(`verify::tests::an_output_whose_annotations_lost_their_appearance_streams_fails`).
A replay proves the same implementation reproduces the output; it does not
prove another viewer agrees (see [compatibility](compatibility.md)).

`verify_transaction_with_hooks` replays through the host's hooks, which a
`stamp_image` needs: the host must resolve the asset to the same bytes, or
the stamp's pixels differ and the output fails. Verification refuses, as
`Unsupported`, a transaction whose fill or annotation edit comes
before a page delete, reorder or insert: those checks address pages by
number and are not followed through the move. Overlay extraction and visibility
checks follow composed page maps through reorder, insert and delete; an
intentionally deleted placement has no final-output check. `apply` can run the
unsupported non-overlay combinations, but they cannot be re-verified, so
`save_pdf` publishes them `incomplete`; apply those edits as separate transactions.

## Sessions and events

`PdfEditSession` keeps one document's revisions with undo and redo. Undo
reopens a kept revision byte for byte; there is no operation-level inverse.
`PdfSessionLimits::default()` keeps 32 undo steps within 128 MiB, and
`history_truncated()` says when the limits dropped old revisions
(`session::tests::the_limits_drop_the_oldest_revisions_and_say_so`).
`apply_if` lets a host refuse an apply (its own budget) atomically with the
commit. `verify_current` re-verifies the current revision from its kept
base, with the session's password.

`apply`, `undo` and `redo` return a `PdfEvent` value (`applied`, `undone`,
`redone`, each naming the revisions it moved between). There is no
subscription: events are values a caller receives, and nothing in GlassWork
or MCP needs pushed events today.

## Hooks: cancellation, progress, clock, ids, assets

`PdfHooks` has defaults for every method (`SystemHooks`):

- `is_cancelled` is asked before each page of every page walk, before each
  verification render and before each edit of a transaction. A stop returns
  `Cancelled` and writes nothing. One page, or one PDFium call (a render, a
  save), is never interrupted mid-way: a 1,000-page walk stops within one page
  (`hooks::tests::a_stop_interrupts_every_page_walk_of_a_thousand_page_document_within_one_page`).
- `progress` reports each finished page and edit.
- `now` and `new_annotation_id` supply the `/CreationDate`, `/M` and `/NM` a
  write stamps, so a host can replay a write deterministically
  (`hooks::tests::host_clock_and_ids_make_annotation_and_field_stamps_replay`).
- `resolve_asset` returns the bytes of the image a `stamp_image` names. The
  default refuses.

GlassWork binds Stop to `is_cancelled` (`HostHooks` in
`apps/desktop/src-tauri/src/glass_pdf/mod.rs`): pressing Stop ends a GlassPDF
call at the next page or edit.

## Errors

A failed call returns `PdfError { kind, message }`. Match on `PdfErrorKind`, not
on the message: `BackendUnavailable`, `Malformed`, `PasswordRequired`,
`PasswordIncorrect`, `InvalidRequest`, `Unsupported`, `SignedRewriteRefused`,
`EncryptedRewriteRefused`, `StaleRevision`, `LimitExceeded`, `Cancelled`,
`Io` and `Backend`. `?` into a `String` error still compiles. The agent crate
maps each kind to a snake_case error code; its lock derives the codes from
the enum.

## Limits

`PdfLimits::CURRENT`, reported to every caller so it can plan around them. A
request past a clamp is served at the clamp; one past a refusal limit fails
with `LimitExceeded` and writes nothing.

| Limit | Value | Kind |
|---|---|---|
| `min_render_width_px` / `max_render_width_px` | 160 / 3200 | Clamp |
| `max_render_pixels` | 20,480,000 (3200 × 3200 × 2) | Refusal |
| `max_search_results` | 500 | Clamp |
| `max_transaction_edits` | 128 | Refusal |
| `max_drawn_text_chars` | 2,000 | Refusal |
| `max_inserted_pages` | 1,000 | Refusal |
| `max_redact_areas` | 1,000 | Refusal |
| `max_image_bytes` | 8 MiB | Refusal |
| `max_image_pixels` | 25,000,000 | Refusal |

## No PDFium escape hatch

PDFium stays private. The crate owns the process's one binding and the one
lock every call takes. No public signature names a pdfium-render type
(`core_public_signatures_name_no_pdfium_type`), and every public function
that reaches PDFium takes the lock
(`public_core_functions_that_reach_pdfium_take_the_lock`). The `test-support`
feature exposes the lock to a host's tests only; it is not API. GlassWork's
Workroom extraction and citation anchors read through `text_layer`, not
through PDFium directly (`apps/desktop/src-tauri/src/document_extract/parse.rs`
in GlassWork, whose `only_glasspdf_core_depends_on_pdfium_render` lock keeps
the binding in this crate).

## Agent tools (`glasspdf-agent`)

`PdfToolServer<H: PdfToolHost>` serves five tools: `open_pdf`,
`inspect_pdf`, `apply_pdf_edits`, `verify_pdf_edits` and `save_pdf`
(`TOOL_NAMES`, contract version 1). `tool_catalog()` generates each tool's
input and output schema from the request types; `tool-catalog.json` is the
committed golden. `inspect_pdf` reads one of 16 query kinds (the `PdfQuery`
variants): `describe`, `text`, `search`, `render`, `content`, `links`,
`forms`, `annotations`, `structure`, `outline`, `metadata`, `security`,
`fonts`, `tables`, `images` and `ocr`. One call returns at most 100 records
(`MAX_INSPECT_LIMIT`; 50 by default), and a `next_cursor` bound to the
handle, revision and query fetches the rest. `ocr` is refused unless the
host advertises OCR.

Everything outside the core is a `PdfToolHost` method: `authorize` (the one
policy point, called with a typed `PdfToolIntent`), `resolve_source`,
`password`, `resolve_asset`, `write_output`, `record_trace`, `hooks`,
`advertises_ocr` and `ocr`. `save_pdf` re-derives each edit from its kept base
before it publishes: a replay that fails publishes nothing, and an incomplete
one publishes as `incomplete`.

`PdfToolLimits::default()`:

| Limit | Value |
|---|---|
| `max_documents` | 16 |
| `max_retained_bytes` | 512 MiB |
| `max_result_bytes` | 64 KiB |
| `max_render_bytes` | 2 MiB (PNG before base64) |
| `max_render_width_px` | 1,600 |
| `max_request_bytes` | 2 MiB |
| `max_operations` | 128 (the core's) |

`McpSession` serves the same tools over MCP, request and response only. The
`conformance` feature carries the keyless cassettes and their runner; every
cassette replays through the server, through `McpSession`, through the CLI's
host and through GlassWork's adapter to the same goldens
(`every_committed_cassette_replays_to_its_golden`,
`every_committed_cassette_replays_through_mcp_to_its_golden`,
`every_committed_cassette_replays_through_the_cli_host_to_its_golden`, and
GlassWork's `sdk_conformance_cassettes_replay_through_the_glasswork_host`).

## Stated limits

Each of these is a property of the current implementation, stated in the code
and the receipts:

- **Saving is a full rewrite** (`FPDF_SaveAsCopy`), not an incremental update.
  Untouched pages are preserved semantically, not byte for byte. A document
  carrying a signature value is refused (`SignedRewriteRefused`); a
  usage-rights signature (`/Perms` UR3, as on the IRS W-9) is invalidated, and
  the fill report warns that it is.
- **Annotation appearances come only from PDFium's renderer.** Each touched
  page is rendered once before the save, so PDFium writes `/AP`; there is no
  appearance-stream setter.
- **`free_text` is a Stamp** carrying a real text object, not an editable
  `/FreeText`. Its text is not in the selectable text layer.
- **Links to a page are refused.** PDFium's C API has no destination setter;
  only URL links are written. The options are under
  [internal links](#internal-links-the-open-decision).
- **Crop is not removal.** It sets `/CropBox`. PDFium and pypdf still extract
  the hidden text; Apple's PDFKit does not find it
  ([PDFKit pass 2](evidence/2026-09-28-preview-pdf-pass2.md), F7). Use
  `redact` to remove content.
- **Copying pages drops document-level structure.** `merge`, `assemble` and
  `split` build a new document: the AcroForm, outline, page labels and `/Info`
  do not come along, so widgets arrive as annotations without fields.
  `AssembleReport` counts the fields and outline entries lost. Internal link
  destinations are lost too, and no report says so
  ([PDFKit pass 1](evidence/2026-09-28-preview-pdf-writer-and-lifecycle.md),
  F1–F3).
- **Deleting a page with fields** leaves orphaned `/Fields` entries; links and
  outline entries that pointed at it resolve to nothing.
- **Page labels number positions.** After a delete, reorder or insert, a
  moved page takes its new position's label.
- **Overlay text is drawn in Inter.** A character the embedded face lacks is
  refused by name (`MISSING_GLYPH_REFUSAL`); no glyph is dropped silently.
  On a `/Rotate` page, overlay text is drawn in user-space orientation.
- **Redaction removes whole objects.** An object crossing an area's edge is
  refused by default; glyphs are not split. See [security](security.md).
- **Cancellation is between pages.** A single page's render or a save runs to
  its end.

## Internal links: the open decision

PDFium's public C API reads a link's destination (`FPDFLink_GetDest`,
`FPDFDest_GetDestPageIndex`) but writes only a URI (`FPDFAnnot_SetURI`).
`FPDFAnnot_SetStringValue` writes PDF strings, so it cannot write a `/Dest`
array or a `/GoTo` action. The pinned headers
(`vendor/pdfium-render/include/pdfium_7763/`) also have no function that
returns an object number, so a caller cannot write a page reference either.
Three gaps share this cause:

- `annotate` refuses a link with `page_target`
  (`write::annotations::tests::annotate_link_reads_back_through_page_links_and_refuses_page_targets`).
- **F1:** `merge` and `assemble` keep a copied link annotation but drop its
  `/Dest` unless the target page was copied before it from the same input
  (measured 2026-11-13: picking [2, 1] of `linked-annotated.pdf` keeps the
  link, pointing at page 1; copying [1, 2] loses it). A destination setter
  would point every such link at the target's new page.
- The outline does not survive `merge`, `assemble` or `split`. Writing it
  back needs the same writer.

**F2** does not need a setter. `split` writes one document per page, so a
link to another page has no target in its part. The same holds for an
`assemble` link whose target page was not picked. `AssembleReport` and
`SplitReport` count these links before and after the copy
(`internal_links_before`, `internal_links_after`) since 2026-11-13. HTML
export does not wait on this decision: Chromium writes the
outline itself ([accessibility](accessibility.md)).

| Candidate | Cost | Boundary impact |
|---|---|---|
| A PDF-object library that parses and writes (lopdf class), run after PDFium's save: find each new link by its `/NM`, set `/Dest [<page> 0 R /Fit]`, append an incremental update | A new dependency, in neither lockfile nor the local cargo cache, so a download. A second parser of hostile input, which the hostile-input corpus would have to cover. Encrypted files must be read through their security handler or refused. The receipt's checks must run on the post-pass output | glasspdf-core gains a second parser and writer beside PDFium. Reverses the current decision to add no second PDF-object library |
| A write-only library (pdf-writer class; 0.15.0 is in the local cache, `MIT OR Apache-2.0`) | It reads nothing, so it still needs the link's and the target page's object numbers, which PDFium does not expose. It needs a parser too, so it costs at least the row above | As above |
| Patch PDFium: a public function that sets a link's destination | GlassWork builds PDFium for every platform it ships (`scripts/vendor-pdfium.sh` downloads prebuilt `chromium/7934` binaries today), or waits for upstream review of a new public API. One more pdfium-render fork change binds it | No new Rust library; the core keeps one parser. The binary supply chain changes: build, license files, signing |
| Stay refused (current) | F1 stays an unreported loss until a report counts it; `page_target` stays refused | None |

Any candidate but the last must make this test pass. It fails today:
`annotate` refuses `page_target` as `Unsupported`.

```rust
// write/annotations.rs tests. The corpus fixture has two pages.
#[test]
fn annotate_link_to_a_page_writes_a_destination_that_reads_back() {
    let Some(document) = corpus::open_fixture("linked-annotated.pdf") else {
        return;
    };
    let ops = vec![AnnotationOp::Link(LinkOp {
        page: 1,
        rect: [72.0, 560.0, 200.0, 580.0],
        url: None,
        page_target: Some(2),
    })];
    let (output, report) = document.annotate(&ops).unwrap();
    let target = PdfLinkTarget::InternalPage { page_number: 2 };
    assert_eq!(report.annotations[0].link_read_back, Some(target.clone()));
    assert!(output.page_content(1).unwrap().links.iter().any(|l| l.target == target));
    // The saved link dictionary holds /Dest [<page 2> 0 R /Fit] and no /A.
}
```

The viewer half: add the same op to `native_bundle.rs`'s annotate probe, and
have the PDFKit pass's compare script require PDFKit's `destination_page` for
that link to be 2. The pass's PDFKit observer already reports it (both
scripts stay with GlassWork's local run records). The same two checks, run on
a `merge` output, close F1.
