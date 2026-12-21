# Local pdfium-render patches

This directory is pdfium-render 0.9.1. Upstream offers it under "MIT OR
Apache-2.0"; GlassWork **elects MIT** and redistributes this fork under MIT
alone, for the reason recorded in GlassWork's
`apps/desktop/src-tauri/vendor/ironcalc_base/PATCHES.md`: Apache-2.0
§4(b) obliges prominent change notices on every modified file, a standing
burden on a fork that tracks upstream, while MIT asks only that the notice
travel with the code. The election is declared in this directory's
`Cargo.toml`, marked at the top of each modified source file, and attributed
in the repository `NOTICE`. The upstream `LICENSE.md` is retained unmodified.

GlassWork carries nine intentionally narrow API additions and three fixes:

- `PdfPage::form_field_click_at(x, y)` delivers a left click to pdfium's
  form-fill environment at a page-space point, opening and closing the
  form-fill page view around the click.
- `PdfPage::form_field_regenerate_appearance_at(x, y, name)` drops the
  normal appearance of the form field widget at a page-space point, when it
  has one and its field is named `name`, and also creates a missing text
  appearance. It opens and closes the form-fill
  page view, which regenerates the appearance from the widget's current
  value.
- `PdfPageAnnotationCommon::set_name(name)` writes an annotation's `/NM`
  entry through the crate's own `set_string_value`, which is `pub(crate)`.
- `PdfPageAnnotationCommon::close(self)` calls `FPDFPage_CloseAnnot` on the
  annotation's handle and forgets the value, so the typed annotation structs
  can release their native context.
- `PdfFormTextField::max_length()` reads the widget's `/MaxLen` through
  `FPDFAnnot_GetNumberValue`, which the crate binds but never calls for fields.
- `PdfPage::form_field_select_option_at(x, y, option_index)` selects an
  option of the single-select combo box or list box at a page-space point
  through the form-fill environment, which commits `/V` and regenerates the
  appearance; it refuses a multi-select list box.
- `PdfPages::move_pages(page_indices, dest_index)` reorders pages in place
  through `FPDF_MovePages` and re-indexes the crate's page index cache.
- `PdfPage::structure_elements(max)` lists the page's tagged structure tree
  pre-order as `PdfStructElementInfo` values, which the prelude exports.
- `PdfPageAnnotations::linked_annotation_index(index, key)` returns the
  `/Annots` index of the annotation that the annotation at `index` links to
  under `key` (`Popup`, `Parent`, `IRT`), or `None`.
- `PdfFormCheckboxField::is_checked()` reads any appearance state other than
  `Off` as checked; upstream reads only `Yes`.
- `PdfFormRadioButtonField::is_checked()` reads an `Off` appearance state as
  unchecked; upstream reads a widget as checked whenever `/V` equals `/AS`,
  both `Off` included.
- `PdfMetadata::get(ModificationDate)` reads the `/ModDate` key; upstream
  looks up `ModificationDate`.

Why it exists (measured 2026-09-06): `PdfFormCheckboxField::set_checked` and
`PdfFormRadioButtonField::set_checked` write `/V` and `/AS` through
`FPDFAnnot_SetStringValue`, which can only produce PDF *strings*. The PDF
specification requires *names* there (`/Yes`, `/Off`), so no viewer matches
the appearance state: the box renders empty and the stored value is malformed.
Pdfium's public C API has no name setter. The correct route is the one an
interactive viewer takes — `FORM_OnLButtonDown`/`FORM_OnLButtonUp` — whose
widget code writes proper names and regenerates the appearance stream. The
crate binds those functions but keeps every handle needed to call them
`pub(crate)`, so the contract cannot be implemented in an adapter.

Why `set_name` exists (measured 2026-09-07): the crate reads `/NM` through
`name()` but never writes it, and `create_*_annotation` sets only `/Subtype`
and `/CreationDate`. GlassPDF keys every annotation it creates by
`/NM = "glasswork-<uuid>"` so the receipt can find each one again in the
reopened saved bytes and a reader can address it after other annotations are
deleted; an `/Annots` index shifts, a name does not. The write is one call to
`FPDFAnnot_SetStringValue`, which the crate already wraps, but only behind a
crate-private trait. No appearance-stream setter is patched in: pdfium's own
render-time generator writes `/AP` for the annotation kinds GlassPDF creates
(measured in `annotation_appearance_matrix_is_measured`), so the annotate
path renders each touched page once before saving instead.

Why `close` exists (measured 2026-09-07): only the `PdfPageAnnotation` enum
implements `Drop` (it calls `FPDFPage_CloseAnnot`); the typed structs that
`create_text_annotation`, `create_stamp_annotation` and the other
`create_*_annotation` functions return have no `Drop`, so every annotation
created through them leaks its `CPDF_AnnotContext` when the struct goes out
of scope. For a bare dictionary that context is small (sticky note, highlight
and square measured 0 KB per call), but a stamp carrying a text object owns
the form, the text object, its `CPDF_Font` and the 411,640-byte embedded
Inter face: GlassPDF's `free_text` leaked 316–376 KB per `annotate` call at
steady state (proc_pid_rusage phys_footprint, 6 rounds × 40 calls), about
100 MB retained after 300 free-text annotations in one agent session, with
nothing bounding it. Closing the handle at the end of each creation arm
brings the same loop to 0–86 KB per call. The method consumes `self` and
calls `std::mem::forget`, so it never double-closes an enum value whose
`Drop` would close the handle again; the typed structs own only handles, a
`Copy` ownership marker and `PhantomData`, so forgetting them leaks nothing.

Why `max_length` exists (measured 2026-09-28 on the IRS W-9): comb fields
such as the SSN boxes carry `/MaxLen` (3, 2, 4), and `FPDFAnnot_SetStringValue`
stores a longer value without truncating it, so the saved field holds text no
conforming viewer will show in full. GlassPDF refuses such a value up front,
which needs the limit; the crate reads numbers only through a crate-private
path. Upstream `FPDFAnnot_GetNumberValue` reads the widget dictionary alone,
so an inherited `/MaxLen` stays unknown rather than guessed.

Why `is_checked` is fixed (measured 2026-09-28 on the IRS W-9): whenever a
widget has `/AS`, upstream returns `AS == "Yes"`. The PDF specification names
only the off state (`Off`); the on state is the widget's own appearance name,
and the W-9's checkboxes use `/1` through `/7`. Upstream therefore read every
ticked W-9 box as unchecked, and GlassPDF's fill — which clicks only when
the current state differs from the requested one — would have *unticked* a
ticked box asked to be ticked. The click itself was correct (`/V /1`,
`/AS /1` in the saved bytes, read with pypdf 6.14.2).

Why the radio `is_checked` is fixed (measured 2026-09-30 on the corpus probe
`choice-form.pdf`): when PDFium's `FPDFAnnot_IsChecked` answers false,
upstream falls back to comparing the group value `/V` with the widget's
`/AS`. A radio group with nothing selected has `/V /Off` and every widget
`/AS /Off`, so upstream read all three `Plan` widgets as checked. GlassPDF's
radio fill clicks a widget only when it reads unchecked, and verifies that
exactly the requested widget reads checked afterwards, so it needs the off
state read as off. The fix answers false for an `Off` appearance state before
that comparison; an on state still compares as upstream does
(`write::forms::tests::fill_form_sets_choice_form_combo_list_and_radio_group`
reads the three widgets as unchecked before the fill).

Why the `/ModDate` key is fixed (measured 2026-09-29 on the corpus probe
`outline-metadata.pdf`): the `/Info` dictionary names the modification date
`/ModDate` (PDF 32000-1:2008 Table 317), and `FPDF_GetMetaText` looks the
tag up by that literal key. Upstream passes `"ModificationDate"`, so every
file read back no modification date — `None`, indistinguishable from a file
that has none — while its `/CreationDate` read correctly. The fix passes the
spec's key; `corpus_outline_and_metadata_read_back` fails without it.

Why `form_field_select_option_at` exists (measured 2026-09-29 on the corpus
probe `choice-form.pdf`): the crate reads a combo or list box's `/Opt` and
value but has no setter, and `FPDFAnnot_SetStringValue` on `/V` would leave
the widget's appearance showing the old choice. PDFium's own route is
`FORM_SetIndexSelected` on the focused widget, which the crate binds but
cannot call from outside: the form handle and page handle are crate-private.
The method mirrors `form_field_click_at` — open the form-fill page view,
focus the widget with a click, select, `FORM_ForceToKillFocus` to commit,
close the view on every path — and first checks that the point holds a
combo or list box, so a stray point clicks nothing. After save and reopen
the combo reads `Green` and its widget draws new ink
(`fork_patches::select_option_commits_a_choice_that_reads_back_and_draws`).
A multi-select list box (`/Ff` bit 22, read with
`FPDFAnnot_GetFormFieldAtPoint` and `FPDFAnnot_GetFormFieldFlags` in the
private helper `form_field_is_multi_select_at`) is refused the same way,
`Ok(false)` with nothing clicked: there the focusing click toggles the option
under the point, so the selection would add a second value and still return
success (`fork_patches::select_option_refuses_a_multi_select_list_box`).

Why `form_field_regenerate_appearance_at` exists (measured 2026-10-09 on the
IRS W-9): `PdfFormTextField::set_value` writes `/V` (and `/M`) only. The W-9's
text widgets carry no `/AP`, but once a fill clicks a checkbox, the click's
form-fill page view gives every text widget on the page an appearance for
its value then. A later text fill of that saved file kept the stale
appearance: the page still drew `New York` after `/V` became
`New York, NY 10001`, and GlassPDF's render check refused the fill. The
method drops the widget's `/AP` with `FPDFAnnot_SetAP` (a null value removes
it) and cycles the page view, whose widget load regenerates a missing
appearance from `/V`. A widget with no `/AP` is left alone and no page view
opens, so a form a viewer draws from `/V` keeps its bytes. The form and page
handles it needs are crate-private
(`write::forms::tests::a_text_refill_after_a_checkbox_fill_redraws_the_new_value`,
`fork_patches::regenerate_appearance_at_redraws_a_stale_widget_and_skips_an_ap_less_one`).

Why it takes the field's name (measured 2026-10-10 on a hand-built page):
`FPDFAnnot_GetFormFieldAtPoint` returns the topmost widget whose rectangle
holds the point, whatever its name, hidden flag or size. With a checkbox
later in `/Annots` over a text field's centre, the redraw stripped the
checkbox's `/AP` and left the text field drawing its old value, and
GlassPDF's render check passed the text field on the checkbox's lost ink.
A misdirected click or option selection is caught by reading `/V` back; a
misdirected redraw is not, because the field API already set `/V`. The
method therefore reads the hit widget's field name with
`FPDFAnnot_GetFormFieldName` and changes nothing unless it equals `name`;
the text field then keeps its stale appearance and the render check reports
it (`write::forms::tests::a_text_redraw_leaves_a_widget_over_its_centre_alone`).

Why `move_pages` exists (measured 2026-09-29 on `long.pdf` and
`outline-metadata.pdf`): the crate's only reordering route copies pages
into a new document, which has a new catalog of its own. `FPDF_MovePages`
moves the page tree entries in place, so the catalog stays and the outline
keeps targeting the moved pages
(`fork_patches::move_pages_keeps_the_outline_on_its_pages`). The crate binds
it but keeps the document handle crate-private. It also caches, per open `PdfPage`, the index it was loaded
at, and `PdfPage::delete` deletes by that cached index: a page held across a
move that only called `FPDF_MovePages` would delete whatever page now sits
at its old index. The added `PdfPageIndexCache::move_pages` (in
`page/index_cache.rs`) re-indexes every cached page of the document by the
move's permutation; the test deletes a held page after the move and checks
that its own page went (`fork_patches::move_pages_reorders_in_place_and_reindexes_pages_held_across_the_move`).
The re-index runs in two phases, every cached page removed before any is set
at its new index: the cache keeps one index-to-page entry per index, and
removing a page drops the entry at its old index, so a page-at-a-time
re-index erased the entry of a held page that had just taken another held
page's old index. That happens whenever held pages trade places; later
deletes then shifted past the page and deleted the wrong one
(`fork_patches::move_pages_reindexes_held_pages_that_trade_places`, red in
six of six runs against the one-phase loop, measured 2026-09-29).

Why `structure_elements` exists (measured 2026-09-29 on `tagged.pdf`): the
crate binds every `FPDF_StructTree_*` and `FPDF_StructElement_*` function but
wraps none of them, and each needs the crate-private page handle. The method
returns plain values — depth, type, title, alt text, actual text, language,
id, marked-content ids — and closes the tree before returning, so no native
handle escapes. Each element is listed once and the walk stops at `max`. The
document's tagged flag comes from `FPDFCatalog_IsTagged`: this PDFium returns
no tree at all for an untagged document. `lib.rs` exports the value type from
the prelude, the only public path to it (the `pdf` module is private).

Why `linked_annotation_index` exists (measured 2026-09-29 on hand-built
pages in `write/annotation_edits.rs`): removing a markup annotation from
`/Annots` alone would leave its pop-up listed, pointing through `/Parent` at
a dictionary no page lists, as Preview and Acrobat write notes with pop-ups.
GlassPDF removes the pop-up with its parent and refuses to remove a pop-up
whose parent is still on the page, so it needs both links. The crate binds
`FPDFAnnot_GetLinkedAnnot` and `FPDFPage_GetAnnotIndex` but wraps neither,
and the page handle both need is crate-private. The method opens the
annotation at `index`, follows `key`, finds the linked dictionary's position
on the same page by identity, and closes both native handles before
returning. PDFium follows a link only to a dictionary whose `/Type` is
`/Annot`; an untyped pop-up therefore reads as `None` and stays listed after
its parent goes. Refusing a pop-up target asks both ways: the pop-up's
`/Parent`, then any annotation on the page whose `/Popup` names it, so either
side typed `/Annot` is enough. A pair with neither side typed is not linked,
and its pop-up is removed alone. The removal note states both limits and
`a_note_is_removed_with_its_popup_and_a_parented_popup_is_refused` measures
all four typings.

Upstream's own `.github/` (its CI workflow and API-coverage scripts) is not
vendored: it describes building the upstream crate and is inert here. Nor are
cargo's packaging files `Cargo.toml.orig`, `.cargo_vcs_info.json` and the
root `Cargo.lock`; the IronCalc fork sets the same precedent. The list below
names every pruned file except `Cargo.lock`, which the lock's walker skips
(as it skips `target/`) and the manifest therefore omits.

Keep this fork's Rust source identical to 0.9.1 outside the documented
methods. Prefer upstreaming a name-correct `set_checked` (or the click method),
an appearance regeneration for a text value, `set_name`, a `Drop` for the
typed annotation structs, the `/ModDate` key, the radio off-state read, a
choice setter, an in-place page move, a structure-tree read and a
linked-annotation lookup, and removing each crate
patch when a compatible release contains it. `upstream/` holds one draft
patch per change against the published 0.9.1 crate and the pull-request text
(`upstream/UPSTREAMING.md`); none has been sent.

## Files that differ from 0.9.1

`UPSTREAM-SHA256SUMS` records the published crate's bytes, generated from the
cargo-cached `pdfium-render-0.9.1.crate` with no download (the command is in
the manifest's header). `crates/glasspdf-core/tests/vendor_lock.rs` in the
GlassPDF workspace fails when a file differs from it without being listed here, when a modified Rust source
does not open with a `// GlassWork patch:` notice that points to this file, or
when a listed file no longer differs.

- `src/lib.rs` — the prelude exports `PdfStructElementInfo`.
- `src/pdf/document/page.rs` — `PdfPage::form_field_click_at`,
  `PdfPage::form_field_regenerate_appearance_at`,
  `PdfPage::form_field_select_option_at`, `PdfPage::structure_elements`,
  their private helpers `form_field_is_multi_select_at` and
  `struct_element_text`, and the `PdfStructElementInfo` value
  `structure_elements` returns.
- `src/pdf/document/pages.rs` — `PdfPages::move_pages`.
- `src/pdf/document/page/index_cache.rs` — `PdfPageIndexCache::move_pages`,
  the cache re-index `PdfPages::move_pages` calls.
- `src/pdf/document/page/annotation.rs` — `PdfPageAnnotationCommon::set_name`
  and `PdfPageAnnotationCommon::close`.
- `src/pdf/document/page/annotations.rs` —
  `PdfPageAnnotations::linked_annotation_index`.
- `src/pdf/document/page/field/text.rs` — `PdfFormTextField::max_length`.
- `src/pdf/document/page/field/checkbox.rs` — `PdfFormCheckboxField::is_checked`
  reads every non-`Off` appearance state as checked.
- `src/pdf/document/page/field/radio.rs` — `PdfFormRadioButtonField::is_checked`
  reads an `Off` appearance state as unchecked.
- `src/pdf/document/metadata.rs` — `PdfMetadata::get` reads the modification
  date from `/ModDate`.
- `Cargo.toml` — `license = "MIT"`, the license election; and
  `crate-type = ["lib"]` where upstream also builds `staticlib` and `cdylib`
  (for C and WASM consumers). GlassPDF links only the Rust library. Cargo
  names a crate that builds a `staticlib` or `cdylib` without its metadata
  hash, so every build sharing a target directory wrote the same
  `libpdfium_render.rlib`: a build of another checkout's fork replaced this
  one's, and the next GlassPDF compile failed on a patched method it could
  not find (measured 2026-09-29 in a shared `CARGO_TARGET_DIR`). A plain
  `lib` gets a hashed file name, and skips a ~96 MB static archive per build.
- `PATCHES.md` — added: this file.
- `UPSTREAM-SHA256SUMS` — added: the upstream manifest.
- `upstream/UPSTREAMING.md` — added: the pull-request drafts and how the patches were checked.
- `upstream/DRAFTED-FROM-SHA256SUMS` — added: the SHA-256 of each patched Rust source as the drafts were cut; the vendor lock fails when the fork moves past it.
- `upstream/0001-page-form-field-click-at.patch` — added: an upstream draft of one change.
- `upstream/0002-annotation-set-name.patch` — added: an upstream draft of one change.
- `upstream/0003-annotation-close.patch` — added: an upstream draft of one change.
- `upstream/0004-text-field-max-length.patch` — added: an upstream draft of one change.
- `upstream/0005-page-form-field-select-option-at.patch` — added: an upstream draft of one change.
- `upstream/0006-pages-move-pages.patch` — added: an upstream draft of one change.
- `upstream/0007-page-structure-elements.patch` — added: an upstream draft of one change.
- `upstream/0008-annotations-linked-annotation-index.patch` — added: an upstream draft of one change.
- `upstream/0009-checkbox-is-checked-any-on-state.patch` — added: an upstream draft of one change.
- `upstream/0010-radio-is-checked-off-state.patch` — added: an upstream draft of one change.
- `upstream/0011-metadata-moddate-key.patch` — added: an upstream draft of one change.
- `upstream/0012-page-form-field-regenerate-appearance-at.patch` — added: an upstream draft of one change.
- `.github/scripts/api_coverage_test.sh` — not vendored.
- `.github/scripts/wasm_api_compat_test.sh` — not vendored.
- `.github/workflows/build_test.yml` — not vendored.
- `Cargo.toml.orig` — not vendored (cargo packaging file).
- `.cargo_vcs_info.json` — not vendored (cargo packaging file).

2026-11-01: text widgets without an appearance now regenerate one before save.
QuickLook and PDF Reader Pro do not synthesize these from `/V`; exact saved
bytes are covered by a native-backed core regression and independent renders.
