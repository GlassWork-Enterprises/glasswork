# glassdocx-agent

The canonical GlassDocx tool surface for applications and AI agents:
revision-bound document tools with explicit host capabilities.

- Five tools — `open_docx`, `inspect_docx`, `apply_docx_edits`,
  `verify_docx_edits`, `save_docx` — behind one `DocxToolServer<H>`.
- Each open document owns a bounded `EditSession`; apply runs retained-byte
  and result-byte admission atomically with the commit, so a refused edit
  leaves no trace. Verify and save independently replay the retained transaction
  against the pinned pre-edit base once per immutable revision. A committed edit
  clears that proof; authorization and source guards still run on every call.
- Hosts may implement `DocxToolHost::retain_draft` to durably retain private
  working bytes before newly created content or a changed edit is acknowledged. It runs inside atomic
  apply admission: failure leaves the document and history unchanged. A true
  return sets `recovery_available` on the edit receipt. The default opts out;
  this is neither publication nor permission to replay a transaction.
- Hosts implement `DocxToolHost` to resolve sources, authorize intents,
  publish bytes, and persist traces. Tool schemas are generated from the
  actual Rust request types, and an MCP adapter is included.

An existing PNG/JPEG can be inserted into an open document without sending
inline image bytes. Add this operation to a revision-bound `transaction.edits`:

```json
{"op":"insert_image_from_asset","source_ref":"charts/revenue.png","format":"png","width_twips":8640,"height_twips":4860,"alt_text":"Quarterly revenue through Q2 2026","after":null}
```

The host authorizes every `source_ref` before reading any asset. The count and
byte limits are the core `MAX_CREATE_IMAGE*` constants, which the
`apply_docx_edits` description states. The core validates the declared format,
image decode, dimensions and accessible text. `after:null` appends; use an
inspected paragraph anchor for placement, or `before` in place of `after` to put
the picture ahead of that paragraph, in the body, a header or a footer. Omit
both twip sizes to size the image from its pixels (in a header or footer, at
most one inch tall). `replace_image_from_asset` takes the same fields with
an `anchor` instead of `after` and swaps the picture of a paragraph that
`image_placements` reports as `paragraph_image_only`, keeping the paragraph; the
core refuses any other paragraph. With a `placement_index` from
`image_placements` (and that placement's `anchor`), it swaps that one picture in
any main-body, header or footer paragraph inside its own frame, so a floating
picture keeps its position and the paragraph's text stays byte for byte. Failed
resolution or validation leaves the
whole document unchanged. Both require `track_changes:false`. The `edit_assets`
receipt records operation indices, source references, byte counts and hashes.
Verification and save replay owned hydrated bytes, so a later asset-file change
does not silently change the document. Existing `insert_image` byte payloads
remain supported. Each asset operation hydrates into the core operation of the
same name without `_from_asset`; no file publication or filesystem policy is
introduced by these agent operations.

Inspect `{"kind":"image_placements"}` before choosing dimensions. Each retained
DrawingML occurrence reports a paragraph `anchor`, `paragraph_image_only`,
relationship/media identity, observed `alt_text`, context, and
`geometry.edit_size_twips`. Copy those explicitly named twip dimensions into image
edits; `geometry.width_emu`/`height_emu` preserve raw OOXML units (`EMU_PER_TWIP`
per twip) and are not edit inputs. Missing, invalid or ambiguous extents return a
named status with no edit dimensions. Nonintegral twips are explicitly rounded to
the nearest whole twip; oversized values are disclosed, never clamped. The
`images` query remains the media catalog, including unused parts.

Placements are retained structure, not rendered visibility. VML and compatibility
branches are omitted with warnings. Deleting a paragraph also removes any text or
other drawings it holds; replacement refuses floating, header and text-box
pictures. Pagination and cursor binding use the existing revision-bound inspection
contract.

`sections`, `notes`, `bookmarks` and `fields` return typed objects at the
inspected revision. A section is addressed by ordinal and reports its paragraph
range, start, declared page and the header and footer each variant draws: its
own, inherited from an earlier section, or blank (`part: null` where `shown`).
Field results are what the saving application cached; nothing is recomputed, and
`layout_dependent` marks results that change with pagination, nested ones
included. These queries arrived in contract version 3.

`open_docx` also returns the document's `limitations`: what it refuses, or where
an edit reaches less or more than it names (a signature an edit breaks, a header
`set_header_footer` refuses, a different first page, several sections, a
comment format that refuses replies). `limitations_complete` is false when a
check could not run; the warnings name it. They arrived in contract version 4.

Paragraph and find records include `text_scalar_count` (contract 26). To format
a whole paragraph, copy its `anchor`, set `start: 0`, copy the count into `end`,
and copy `text` verbatim into `expected_text`; skip empty text.

`format_text_range` sets a font, a size in half-points, a colour, a highlight
and superscript or subscript beside the four toggles, and every run reports the
same five as its direct formatting. They arrived in contract version 5. The
core's `DocxDescriptor.fonts` (the font table's names) is a host read model:
`glassdocx inspect` prints it, but no tool serves it yet.

`format_paragraph` sets indents, spacing (including line spacing) and the keep
and page-break settings beside style, alignment and list, and every paragraph
reports the same as its direct `layout`. They arrived in contract version 6.

`format_paragraph` takes a `list_level` (0 to 8) that moves a paragraph within
its list, which must define the level; a new list started with a level
defines all nine. It arrived in contract version 7.

`edit_table` adds or removes rows from the anchored row, deletes a table, and
sets its header rows or grid column widths; `tables` reports each table's
`header_rows`, `column_widths_twips` and each cell's `vertical_merge`. They
arrived in contract version 8.

`edit_table`'s `insert_column`, `delete_column`, `merge_cells` and
`split_cell` insert or remove grid columns, merge a rectangle of cells and
split a merge across columns, untracked only. They arrived in contract
version 9.

`set_image_properties {anchor, placement_index, size_twips, alt_text,
offset_twips}` resizes a picture (both of its extents), rewrites its alt text,
or sets a floating picture's offsets from the frames it already names; it
needs no asset and Track Changes does not record it. A
`replace_image_from_asset` with a `placement_index` and no sizes keeps the old
picture's width at the new image's shape. `image_placements` reports
each floating picture's `position` (each axis's `relative_from`, `offset_twips`
or `align`). `replace_image_from_asset`'s `placement_index`, the operation and
`position` arrived in contract version 10.

`replace_all_text {find, replace, match_case, whole_word, scope,
max_replacements}` replaces every match in the main document body (or the
`scope` paragraph) as one step, and must be its transaction's only edit. Its
receipt step's `replacements` counts what it replaced and skipped; each skip is
a warning naming why, and so is each replacement that moved a note or comment
reference (the first 20 of each, then a count). It arrived in contract version 11.

`set_header_footer` takes a `variant` (`first` or `even` turns that on; even
pages for the whole document), a `section` ordinal, up to eight `lines` and
`page_count` (Page X of Y), and keeps a leading logo, which
`set_header_footer_image_from_asset` places or replaces. They arrived in
contract version 12.

`insert_break {anchor, offset, kind}` places a `page` or `column` break at a
caret, or splits the paragraph there into a new section (`section_next_page`,
`section_continuous`, `section_even_page`, `section_odd_page`) that keeps the
page and the headers; a section break is never tracked and is its
transaction's only section edit. `set_page_setup` takes a `section` ordinal to
change one section only. Both arrived in contract version 13.

`insert_field {anchor, offset, field}` places a `date` (`format`, and the
`result` you formatted), `doc_property` (`name`) or `ref` (`bookmark`) field at
a caret in main-document text, its result cached and never recomputed; the
paragraph's run text gains the field's instruction and result. Layout-dependent
kinds (PAGE, PAGEREF, TOC) are not offered. It arrived in contract version 14.

With `track_changes`, `insert_image_from_asset`, `replace_image_from_asset` and
`insert_table` are recorded as Word records them: a new picture's paragraph
mark and run are insertions, a changed picture is the old run deleted and the
new run inserted (its run must hold only the picture, directly in the
paragraph), and every row, cell mark and cell text of a new table is an
insertion. Version 14 refused all three tracked. This arrived in contract
version 15.

With `track_changes`, `insert_note` is recorded as Word records a new note:
the reference run is an insertion in the body, and the note's number mark and
text are one insertion in the notes part. Rejecting the reference removes the
note. `insert_hyperlink` still refuses tracking: Word records a link on
existing text as an inserted field holding that text, and rejecting it
deletes the text. This arrived in contract version 16.

`replace_text_span {start: {anchor, offset}, end: {anchor, offset},
expected_text, text}` types over, deletes or pastes across main-body
paragraphs: the selection from the `start` caret to the `end` caret in a later
paragraph becomes `text` (no line break), and what is left is one paragraph
with the first paragraph's properties and the last one's mark formatting, as
Word leaves it after typing. `expected_text` is the selection, paragraphs
joined with "\n". Tracked, it is written in Word's shape and rejecting
restores every paragraph. It arrived in contract version 17.

`insert_text`'s `after_objects` says which side of a note mark or picture
the text goes: a caret offset names both, since neither is text. `n` puts the
text after the first `n` of those at the caret (0: before them all); absent,
the text follows the text to its left, as before. It arrived in contract
version 18.

`insert_formatted_text {anchor, offset, runs: [{text, format}], after_objects}`
pastes formatted text at a caret as one step: 1 to 200 runs, 20,000
characters in all, each in the face of the text to the caret's left with its
own `format` (the `format_text_range` fields) written over it, so a property
it leaves out keeps the face's. Tracked, one insertion holds every run, as
Word records formatted text it inserts. It arrived in contract version 19.

The `conformance` cargo feature adds `conformance::run_conformance`, which runs
the canonical workflow as named cases against your own `DocxToolHost` and
returns a JSON-serializable report (`docs/conformance.md` in the workspace
root). It is off by default.

Part of the [GlassDocx](../../README.md) workspace. Apache-2.0.
See `docs/api.md` in the workspace root.
