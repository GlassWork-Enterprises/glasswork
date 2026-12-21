# Upstreaming the fork's changes to pdfium-render

These are drafts. No pull request has been opened: opening one is an outward
act the maintainers of GlassWork decide on. Each `.patch` here carries one of
the fork's twelve changes (`../PATCHES.md`) against the published
pdfium-render 0.9.1 crate, without GlassWork's fork notices. Each applies on
its own to that crate, and the crate then compiles. Upstream's `main` has moved
past 0.9.1, so a pull request starts by rebasing the patch there.

## How the drafts were checked (2026-10-01)

For each patch, on a fresh extract of the cargo-cached
`pdfium-render-0.9.1.crate` (no download):

```sh
tar -xzf ~/.cargo/registry/cache/index.crates.io-1949cf8c6b5b557f/pdfium-render-0.9.1.crate -C "$SCRATCH"
cd "$SCRATCH/pdfium-render-0.9.1"
git apply --check <patch> && git apply <patch>
rm Cargo.lock   # the published lock pins libloading 0.9.0, which is not cached
cargo check --offline --lib
```

All eleven applied and compiled with no warning; 0012, cut 2026-10-09 and
re-cut 2026-10-10 with its field-name check, was checked the same way and
did too. Deleting the imports patch
0005 adds made that check fail (`cannot find value FPDF_FORMFIELD_COMBOBOX`),
so a draft that misses a dependency does not pass it. A token count over the
fork's diff against 0.9.1 found every changed token in some patch; only the
fork notices are missing. Not checked: the WASM build, upstream's own test
suite, and `cargo clippy`. The record is a GlassWork run record kept outside
the repository.

The patches are independent. Patches 0001, 0005, 0007 and 0012 each add an
`impl PdfPage` block at the same place in `page.rs`, and 0002 and 0003 touch
the same trait in `annotation.rs`, so applying a second one of a pair needs a
rebase on the first.

## Suggested pull requests

The text below is a starting point for each pull request. GlassPDF's test
named under each one proves the behavior against PDFium today; an upstream
test would need a fixture of its own.

### 0001: `PdfPage::form_field_click_at`

Ticking a checkbox or radio button with `set_checked` stores a broken value.
The setters write `/V` and `/AS` through `FPDFAnnot_SetStringValue`, which
writes PDF strings. The PDF specification requires names there (`/Yes`,
`/Off`), so no appearance state matches: the box renders empty, and the
stored value is malformed. PDFium's public C API has no name setter. This
method takes the route an interactive viewer takes: it opens the form-fill
page view, sends `FORM_OnLButtonDown` and `FORM_OnLButtonUp` at a page point,
and closes the view again. PDFium's widget code then writes proper names and
regenerates the appearance stream. The handles the call needs are
crate-private, so callers cannot build this outside the crate. A follow-up
could fix `set_checked` itself on top of it. Covered by
`write::forms::tests::fill_form_ticks_a_checkbox_through_pdfiums_click_path_and_it_renders`.

### 0002: `PdfPageAnnotationCommon::set_name`

The crate reads an annotation's `/NM` with `name()` but cannot write it, and
`create_*_annotation` sets only `/Subtype` and `/CreationDate`. Without a
name, a caller finds an annotation again only by its `/Annots` index, which
shifts when another annotation is deleted. The setter is one call to the
crate's existing `set_string_value("NM", ...)`.

### 0003: `PdfPageAnnotationCommon::close`

Only the `PdfPageAnnotation` enum implements `Drop`. The typed structs that
`create_text_annotation`, `create_stamp_annotation` and the other
`create_*_annotation` functions return do not, so each one leaks its
`CPDF_AnnotContext`. For a stamp carrying a text object, that context owns
the form, the font and the embedded font program. GlassPDF measured
316 to 376 KB leaked per stamp annotation with a 411,640-byte embedded face,
and 0 to 86 KB once each handle was closed (`../PATCHES.md`). The method
calls `FPDFPage_CloseAnnot` and forgets the value, so it never closes a handle
twice. A `Drop` impl on each typed struct would be the better upstream fix;
this patch is the smallest one that works today.

### 0004: `PdfFormTextField::max_length`

Comb fields such as the SSN boxes on the IRS W-9 carry `/MaxLen`, and
`FPDFAnnot_SetStringValue` stores a longer value without truncating it, so
the saved field holds text no conforming viewer shows in full. A caller that
wants to refuse such a value needs the limit. The method reads it with
`FPDFAnnot_GetNumberValue`, which the crate binds but never calls for fields.
It reads the widget dictionary only, so an inherited `/MaxLen` stays `None`
rather than guessed. Covered by
`corpus::real_w9_refuses_a_value_longer_than_the_fields_max_len`.

### 0005: `PdfPage::form_field_select_option_at`

The crate reads a combo or list box's options and value but cannot set one,
and writing `/V` with `FPDFAnnot_SetStringValue` leaves the widget's
appearance showing the old choice. PDFium's route is `FORM_SetIndexSelected`
on the focused widget, which needs the crate-private form and page handles.
The method focuses the widget with a click, selects the option, commits it
with `FORM_ForceToKillFocus`, and closes the form-fill page view on every
path. It returns `Ok(false)`, clicking nothing, when the point holds no
single-select combo or list box: on a multi-select list box (`/Ff` bit 22)
the focusing click toggles the option under the point, so a selection would
leave two values. Covered by
`fork_patches::select_option_commits_a_choice_that_reads_back_and_draws` and
`fork_patches::select_option_refuses_a_multi_select_list_box`.

### 0006: `PdfPages::move_pages`

The crate's only way to reorder pages copies them into a new document, which
loses the catalog: the outline, the AcroForm and the page labels. This method
calls `FPDF_MovePages`, which moves the page tree entries in place. The crate
caches each open `PdfPage`'s index, and `PdfPage::delete` deletes by that
cached index, so the patch also re-indexes the cache. It does so in two
phases (remove every cached page, then set each at its new index), because a
one-pass re-index loses the entry of held pages that trade places. Covered by
`fork_patches::move_pages_keeps_the_outline_on_its_pages`,
`fork_patches::move_pages_reorders_in_place_and_reindexes_pages_held_across_the_move`
and `fork_patches::move_pages_reindexes_held_pages_that_trade_places`.

### 0007: `PdfPage::structure_elements`

The crate binds every `FPDF_StructTree_*` and `FPDF_StructElement_*` function
but wraps none, and each needs the crate-private page handle. The method
returns the page's structure tree as plain values (depth, type, title, alt
text, actual text, language, id, marked-content ids), pre-order, at most
`max` elements, each element once, and closes the tree before returning. It
also reports `FPDFCatalog_IsTagged`, since PDFium returns no tree for an
untagged document. The prelude exports the new `PdfStructElementInfo`. Covered
by `fork_patches::corpus_tagged_structure_reads_elements_with_depth_and_alt_text`.

### 0008: `PdfPageAnnotations::linked_annotation_index`

Removing a markup annotation from `/Annots` leaves its pop-up listed, pointing
through `/Parent` at a dictionary no page lists. To remove both, a caller
needs the link. The method follows `key` (`Popup`, `Parent` or `IRT`) with
`FPDFAnnot_GetLinkedAnnot`, finds the linked annotation's index with
`FPDFPage_GetAnnotIndex`, and closes both handles. PDFium follows a link only
to a dictionary whose `/Type` is `/Annot`, which the doc comment states.
Covered by
`write::annotation_edits::tests::a_note_is_removed_with_its_popup_and_a_parented_popup_is_refused`.

### 0009: `PdfFormCheckboxField::is_checked` reads any on state

When a widget has `/AS`, `is_checked` returns `AS == "Yes"`. The PDF
specification names only the off state (`Off`); the on state is the widget's
own appearance name. The IRS W-9's checkboxes use `/1` to `/7`, so every
ticked box read as unchecked, and a caller that clicks only when the state
differs would untick a ticked box. The fix reads every state other than `Off`
as checked. Covered by
`corpus::real_w9_fills_text_and_a_checkbox_visibly_and_warns_what_the_rewrite_breaks`.

### 0010: `PdfFormRadioButtonField::is_checked` reads `Off` as unchecked

When `FPDFAnnot_IsChecked` answers false, `is_checked` compares the group's
`/V` with the widget's `/AS`. A radio group with nothing selected has
`/V /Off` and every widget `/AS /Off`, so every widget reads as checked. The
fix answers false for an `Off` appearance state before that comparison.
Covered by `write::forms::tests::fill_form_sets_choice_form_combo_list_and_radio_group`.

### 0011: `PdfMetadata::get(ModificationDate)` reads `/ModDate`

The `/Info` dictionary names the modification date `/ModDate` (PDF
32000-1:2008, Table 317), and `FPDF_GetMetaText` looks the tag up by that
literal key. The crate passes `"ModificationDate"`, so every file reads back
no modification date. Covered by `corpus::corpus_outline_and_metadata_read_back`.

### 0012: `PdfPage::form_field_regenerate_appearance_at`

`PdfFormTextField::set_value` writes `/V` only. A text widget that already
has an appearance stream keeps drawing its old value, so a filled form
changed through the field API shows stale text. On the IRS W-9, a click on a
checkbox gives every text widget on the page an appearance (the form-fill
page view generates the missing ones), and a later `set_value` left the page
drawing the old city. The method drops the widget's `/AP` with
`FPDFAnnot_SetAP` (a null value removes it) and opens and closes the
form-fill page view, whose widget load regenerates the missing appearance
from `/V`. A text widget without an `/AP` also opens the page view to persist its appearance; other appearance-less widget types are left alone.
`FPDFAnnot_GetFormFieldAtPoint` returns the topmost widget whose rectangle
holds the point, whatever its name, so the method takes the field's name and
changes nothing unless the widget there carries it: a checkbox over a text
field's centre would otherwise lose its own appearance. The form and page
handles it needs are crate-private. A setter that regenerates the appearance
itself, on the field's own widget, would be the better upstream fix. Covered
by `write::forms::tests::a_text_refill_after_a_checkbox_fill_redraws_the_new_value`,
`write::forms::tests::a_text_redraw_leaves_a_widget_over_its_centre_alone`
and `fork_patches::regenerate_appearance_at_redraws_a_stale_widget_and_skips_an_ap_less_one`.

## What stays in the fork

Two changes are GlassWork's own and are not upstreamed: the license election
(`license = "MIT"`) and `crate-type = ["lib"]`, which gives the rlib a hashed
file name in a shared target directory (`../PATCHES.md`). When a release
carries a patch's change, drop that change from the fork, its notice and its
`PATCHES.md` entry; the vendor lock (`crates/glasspdf-core/tests/vendor_lock.rs`)
then fails until both agree.

## Regenerating the drafts

The drafts were cut from the fork by stripping the fork's notices and every
other method from each touched file, then formatting with `rustfmt
--edition 2021`. Upstream 0.9.1 is rustfmt-clean.

`DRAFTED-FROM-SHA256SUMS` records the SHA-256 of each patched Rust source the
drafts were cut from. The vendor lock's
`upstream_drafts_match_the_fork_and_its_change_list` fails when a patched
source no longer matches it, when another source starts to differ from
upstream, or when the drafts, the `###` texts above and the change list in
`../PATCHES.md` disagree in number. After any such change, cut the affected
drafts again the same way, repeat the check above, and update the change
counts here and in the workspace's `docs/publication.md`. Then regenerate the
record from the fork root: keep its `#` header and list `shasum -a 256 <file>`
for every Rust source `../PATCHES.md` lists.
