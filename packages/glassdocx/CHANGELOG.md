# Changelog

This file records changes to the five GlassDocx crates and the three npm
packages, which share one version. The format follows
[Keep a Changelog 1.1.0](https://keepachangelog.com/en/1.1.0/), and versions follow
[Semantic Versioning 2.0.0](https://semver.org/spec/v2.0.0.html). Before 1.0, a
minor release may change the public Rust API or the wire contract, but only with
an entry here and migration notes ([support policy](docs/support.md)).

Until 0.1.0 is published, record changes in its section below; after that, add
an `## [Unreleased]` section above it. `scripts/release-gates.py` fails a
release whose version has no section here, and fails a publish until that
section's heading carries the release date in place of `Unreleased`.

## [0.1.0] - Unreleased

The first release of the engine that GlassWork carried in-tree until
2026-09-19.

### Security

- `glass-opc` and the engine take zip 9, which fixes RUSTSEC-2026-0367, -0368
  and -0369 (zip < 9 `extract()` keeps SUID bits and follows symlinks out of
  its destination; nothing here extracts to disk). Callers see three changes:
  a part that inflates past its declared size fails as `PartUnreadable`, not
  `PartTooLarge` or `ExpandedTooLarge`; a save copies each untouched entry's
  attribute bytes from the source; and a package with bzip2 entries no longer
  opens. Office writes no bzip2.
- The engine reads XML with quick-xml 0.41, which fixes RUSTSEC-2026-0194 (a
  tag with many attributes cost time quadratic in their number) and
  RUSTSEC-2026-0195 (namespace declarations allocated without bound). Text
  and attribute values read as before; a bare `&` in text (not well-formed
  XML) now fails the read wherever it appears, not only in text the engine
  collects.

### Fixed

- Opening a document with many tracked moves now indexes body paragraphs once
  and reuses one date formatter per render. Split paragraphs still retain their
  original markup, and change tooltips retain their author and UTC date.

- A refused text range names what it held and where `expected_text` is.
  `replace_text_range`, `format_text_range`, `insert_hyperlink` and
  `add_comment_text_range` said "selected text changed" when only the offsets
  were wrong (one scalar off around a non-breaking or soft hyphen, or an
  earlier edit in the same transaction). The refusal now quotes
  `expected_text` and the selected text as JSON strings, writing each scalar
  that is neither printable ASCII nor alphanumeric as a `\u` escape (a
  non-breaking hyphen reads `\u2011`), then gives the offsets where
  `expected_text` occurs once, says it does not occur, or counts its
  repeats, overlapping ones included; an end past the paragraph gets the
  same hint. `replace_text_span` quotes both texts. No wire contract changes.

- The `apply_docx_edits` description says edits apply in order, each seeing
  the earlier ones, so a later edit's offsets and `expected_text` must match
  the paragraph as the earlier edits left it.

- The `open_docx` description and the `create` schema say every creation
  field (`title`, `creator`, `created`, `paragraphs`, `first_page_header`)
  goes inside `create`, and that `create.title` already inserts the Title
  paragraph. The `inspect_docx` description says it needs the `docx_id` and
  `revision` that `open_docx` returned: a file path is not a handle.

- A write whose `paragraph_id` is not in its part names both causes: the
  paragraph changed (take its new anchor from `receipt.steps[].anchor`) or
  the id was inspected from another document's handle. The `tables` query's
  schema says its records carry `paragraph_ordinals`, not anchors, and that
  a cell's anchor comes from the `paragraphs` or `find` record with that
  ordinal.

- The viewer types in every page's copy of a header or footer, not only the
  first. The copy typed in holds its part: the part's other copies are
  read-only, and say so when a key lands there, until the host lays the pages
  out again (or the typing is taken back before a capture took it), so two
  copies never save over each other. `DocxCaret` and `DocxSelectionRange`
  gain an optional `page`, which `caret()` and `selection()` set in a header
  or footer and `placeCaret`/`placeSelection` honour, so a caret put back
  after a re-render stays on the page it was typed on. `selectionToRestore()`
  also keeps a caret clicked into a held copy, moved past the typing that copy
  does not show, so the new pages put it back there instead of dropping it.
  A section with a
  different first page and no first-page header or footer of its own now
  draws an earlier section's, or a blank one, as Word does; docx-preview drew
  the default one there. No wire contract changes.

- Contract 29 counts a self-closed `<w:p/>` as the paragraph it is. Word saves
  every empty paragraph without properties that way: an empty table cell, the
  paragraph it adds after a table, a cleared header. The reader gave it no
  anchor, so after a Word save an agent could not fill such a cell, and the
  review walks, `edit_table` and the viewer's gap pairing each special-cased
  it. Now every walk numbers it, it keeps Word's own `w14:paraId`, and any edit
  that writes inside it opens the tag (`<w:p …></w:p>`) first; an untouched one
  saves as it was. A tracked row deletion marks its paragraph like any other,
  a merge's continue cell promises one empty paragraph, and accepting a
  deleted paragraph mark joins into it instead of past it. Paragraph ordinals,
  `structure.paragraph_count` and table cell `paragraph_ordinals` grow by one
  per such paragraph, so an anchor recorded by ordinal under contract 28
  against a document holding one no longer names the same paragraph. An anchor
  by paragraph id issued under contract 28 still names its paragraph on the
  same bytes: a `<w:p/>` takes no id an earlier reader gave another paragraph.
  It keeps its Word id only when no paragraph with content markup in the part
  carries the same one, and otherwise takes a generated id counted among the
  part's `<w:p/>` paragraphs alone (`anchor_compat_tests`).

- A transaction refuses a step anchored on a paragraph id that an earlier
  step of the same transaction re-pointed. A paragraph without a Word id is
  named by its text and its place among paragraphs with that text, so filling
  the first of three empty paragraphs hands the third's id to the second; and
  when paragraphs repeat one Word id the first keeps it, so deleting the first
  hands the id to the next. A later step holding such an id wrote into the
  other paragraph and verified there. It is now refused with the step named;
  apply the earlier edits first, or order the steps last to first. This
  covers an id taken from a preview of the earlier steps too: once a later
  step re-points it, a step after that is refused, so apply the steps and
  anchor on the result. After a `patch_part` that adds or drops paragraphs, a
  later step cannot hold an id from the patched part; after any `patch_part`,
  it cannot hold a Word id the part carried more than once. No wire shape changes.

- A write refuses an anchor whose text its paragraph never held. A caller
  that inspects, edits, and then sends an anchor from the first inspection
  with the new revision could reach another paragraph: when two paragraphs
  repeated one Word id and the first was deleted, the old anchor wrote into
  the second and verified there. An anchor's `text` is its paragraph's text or
  an excerpt of it, so a step is refused when that text is in neither the
  paragraph its id named when the transaction began nor the one it names at
  the step; inspect again, or take the anchor from the receipt. This is a
  partial check, not protection. The stale anchor still writes into the
  other paragraph, verified, when its text is an excerpt of that paragraph
  ("Total" against "Total liabilities"; case is not compared), when both
  hold the same text (empty paragraphs and repeated lines, so every
  generated id), or when the anchor carries no `text`.
  Contract 30 closes these for an anchor that carries its revision.

- Contract 30 binds an anchor to the revision it was read from. `DocxAnchor`
  gains an optional `revision` (`anchor_revision`: the first 16 hex digits of
  the revision's content hash), set on every anchor a document hands out. A
  write refuses an anchor read from a revision that is neither the
  transaction's base nor one a run of its first steps produces, so an anchor
  from before an earlier edit no longer writes into the paragraph that took
  its id, whatever the two paragraphs' texts. Migration: after an edit, read
  anchors again or take them from the receipt; an anchor from before it is
  refused even when its paragraph did not move. Compare anchors across
  revisions by their fields, not whole: `revision` differs. An anchor without
  `revision` still parses and keeps the text check above with its misses
  (`a_stale_anchor_without_a_revision_still_reaches_the_paragraph_that_took_its_id`
  measures them); refusing those anchors outright is a separate decision. The
  TypeScript `DocxAnchor` and the desktop wire anchor carry the field.

- Contract 28 edits headers and footers as body text is edited, so a reader
  can drop a separate header panel for Word's in-place editing. `insert_image`
  (with a new `before` anchor, so a logo can go above the first line),
  `insert_hyperlink` and `insert_field` take header and footer anchors and
  relate pictures and links from that part; a header picture is at most one
  inch tall and every new picture takes a drawing id unique across the body,
  headers and footers. `insert_field` gains `page_number {page_count}`: Page X
  or Page X of Y at the caret in one step. The new `set_header_footer_options`
  turns Different First Page and Different Odd & Even Pages on and off without
  touching a part; nothing could turn them off before. A blank default
  `set_header_footer` leaves one empty paragraph to type into: it clears a
  declared header's or footer's text, page numbers included (Word's Remove
  Header; a leading picture stays), creates one where the section shows
  none, and refuses where the section inherits one. `delete_paragraph`
  keeps a header's or footer's last paragraph.

- Contract 27 lets a whole paragraph holding a positional tab (`w:ptab`) go
  with its text. A `replace_text_span` whose middle paragraph held one
  refused, untracked and tracked, and so did a tracked `delete_paragraph` of
  one and a tracked `edit_table` `delete_rows` or `delete_table` of a row
  holding one, so a delete across such a paragraph in GlassWork's reader
  showed "Edit could not be saved", reloaded the page and lost the typing.
  Now each removes the tab with the paragraph (tracked: inside the
  paragraph's `w:del`). A span warns for each middle paragraph holding one
  ("a positional tab in paragraph 2 of the span was removed with its text");
  a deletion does not, as an untracked one never did. `set_paragraph_text`
  still refuses such a paragraph.

- Contract 26 adds `text_scalar_count` to paragraph and find inspection records.
  Whole-paragraph formatting uses the returned count and exact text instead of
  caller arithmetic; writes and replay are unchanged.

- Contract 25 exposes native non-breaking hyphens, soft hyphens and positional
  tabs as one Unicode scalar each. Inspection, search, character edits and the
  workspace renderer agree; anchors on these paragraphs carry `text_version: 2`
  so old offsets cannot silently edit a different character. Copy whole anchors.
- Anchor schemas constrain `kind` to `docx`, and malformed kinds name the fix.
  Batched row insertions verify their combined final table, including tracking.
  Verification failures keep the substrate's actionable reason. Repeated verify
  and save reuse one successful replay only while its immutable revision remains.

### Added

- `GlassDocxViewerSession.patchParagraphs(source, descriptor, isCurrent?)`
  shows a save by redrawing only the plain body paragraphs it changed, and
  answers `false`, the pages untouched, whenever it is not sure that equals a
  full render ([viewer.md](docs/viewer.md)). `locateDocxOffset`, the DOM
  position of a text offset in a paragraph, is exported.
- `glass-opc`: format-neutral OPC containers with bounded reading and surgical
  saving. `glassslides-core` depends on it too.
- `glass-tabular`: the small captured-table transfer contract.
- `glassdocx-core`: the retained DOCX/DOCM engine. It takes owned bytes and
  returns verified retained bytes, with structural anchors, search, comments,
  tracked-change review, typed reads (sections, notes, bookmarks, fields, image
  placements), a per-document list of limitations (`DocxDescriptor.limitations`,
  with `limitations_complete`), the font table's names (`DocxDescriptor.fonts`),
  each run's direct font, size, colour, highlight and vertical alignment,
  each paragraph's direct indents, spacing and pagination
  (`DocxParagraph.layout`), list levels (a new list started with a level
  defines all nine), list labels in the `ordinal`, `cardinalText`,
  `ordinalText`, `chicago`, `decimalEnclosedCircle`, `decimalEnclosedParen`,
  `decimalFullWidth` and `hex` formats as well as decimal, letters and Roman
  (the three spelled in English only), each table's header rows, grid widths
  and vertical merges, each floating picture's position, 32 wire operations
  (`insert_formatted_text` pastes up to 200 runs at a caret as one verified
  step, each in the face of the text at the caret with its own format over
  it, tracked as one insertion as Word records formatted text it inserts;
  `replace_text_span` types over, deletes or pastes across paragraphs as one
  verified step, joining what is left under the first paragraph's properties
  and the last one's mark formatting as Word's typing does, and tracked in
  Word's shape; `insert_field` places a DATE, DOCPROPERTY or REF field at a caret with its
  result cached, never asking Word to update fields, and its receipt fails
  when a later step changes the property or bookmarked text it repeats;
  `insert_break` places a page or column break at a caret, or splits the
  paragraph there into a new section that keeps the page and headers and
  starts on the next page, the same page, an even or an odd page, and
  `set_page_setup` can target one section; `set_header_footer` sets one section's default, first-page or even-page
  header or footer, blank or as up to eight lines with Page X of Y, and keeps
  a leading logo, which `set_header_footer_image` places or replaces;
  `replace_all_text` replaces every match of a text in the main document
  body, or in one paragraph, as one verified step; `edit_table` adds and removes rows and columns, deletes a table, sets
  header rows and column widths, merges a rectangle of cells and splits a
  merge across columns, tracking row changes as Word does;
  `set_image_properties` resizes, describes or moves one picture, and
  `replace_image` with a `placement_index` swaps any body, header or footer
  picture inside its frame, its receipt step naming the stored image's
  SHA-256; `insert_image`, `replace_image`, `insert_table` and `insert_note`
  record Track Changes as Word does, while `insert_hyperlink` refuses it) and a
  styled `create`. `DocxImageSpec::fitted` sizes a new
  picture from its pixels; `DocxImageSpec::fitted_within` sizes one that replaces
  another to the old picture's width and its own shape; `within_header` scales
  a fitted logo down to `set_header_footer_image`'s one-inch height, shape
  kept, as the agent and GlassWork's reader both size one.
- `glassdocx-agent`: the five canonical tools (`open_docx`, `inspect_docx`,
  `apply_docx_edits`, `verify_docx_edits`, `save_docx`) behind
  `DocxToolServer<H>`, and a transport-neutral MCP session. Agent contract
  version 24.
- `glassdocx-cli`: the `glassdocx` binary, an explicit filesystem host and a
  newline-delimited stdio MCP server confined to one `--root` directory.
  `glassdocx inspect` prints the revision, the descriptor, the image
  placements and the sections (each `null` when the core cannot read it).
- A conformance kit ([docs/conformance.md](docs/conformance.md)):
  `glassdocx_agent::conformance::run_conformance` behind the off-by-default
  `conformance` feature, `glassdocx conformance`, and
  `scripts/conformance-mcp.py` for any MCP server. All three report the same
  named cases in one JSON schema.
- `@glasswork/glassdocx`: TypeScript contracts at `@glasswork/glassdocx/types`.
- `@glasswork/glassdocx-viewer`: a framework-independent browser viewer built on
  docx-preview 0.4.0. A click selects a body picture, and `pictureParagraphAt`
  names the paragraph of a picture that stands alone in it. While editing, Tab
  and Shift+Tab at a list item's start ask the host's optional `onListLevel`
  to move the item a level, once the caret was placed in the page; otherwise
  Tab moves focus as before. Ctrl+Enter (Cmd+Enter) at a caret asks the
  host's optional `onBreak` for a page break, shown as the line break the
  model reads until the host lays the pages out again; without it the key
  splits, as Enter does. Typing, deleting, cutting or pasting over a
  selection that runs across paragraphs asks the host's optional
  `onReplaceSpan` (both carets, what the selection reads, the text, and
  whether a paste's further lines follow as new paragraphs); optimistic, the
  page joins the paragraphs at once; deferred (a tracked change), it keeps
  them, shows the typed text where the saved file puts it (after the last
  paragraph's selected head) and puts the caret after it, so typing on is
  saved in order. Without it such a selection is refused, as before, and a
  selection reaching a table, a text box, a page break or the end of a drawn
  page is refused by name. Undo and redo stay the browser's for typing inside
  a paragraph; after a structural change since the page was drawn, or once
  the page reads as drawn with nothing typed on it or after the browser's
  own undo (typing deleted back by hand stays the browser's), the keys and
  Edit > Undo/Redo go to the host's
  optional `onUndo`/`onRedo` with the origin (`structural` or `drawn`), and
  `historyStep` does the same for a toolbar button. Without them undo after
  a structural change is refused, as before. A paragraph with a footnote or
  endnote mark or a picture in it is typable on either side of them: the
  viewer marks each such run on docx-preview's parsed model
  (`glassdocx-object`), reads it as no text and keeps it uneditable, and a
  dirty paragraph reports what it reads between them (`segments`) and the one
  segment changed since the last capture (`segment`); before typing lands on
  another side of one, it asks the host's optional `onCapture` to take what
  is typed so far. Without `onCapture` such a paragraph stays read-only.
  Deleting or typing over a mark is refused by name, and so are Enter right
  before one, Enter right after one that opens a tracked change or link going
  on past the caret (the core moves that container to the new paragraph
  whole), and a page break beside one. Every drawn copy of each header and
  footer paragraph is typable, an editing host of its own that takes the
  focus when a caret is placed in it; once one copy is typed in, the part's
  other copies are read-only until the pages are laid out again. Notes parts stay read-only. A paste whose HTML marks bold, italic,
  underline or strike inside one paragraph goes to the host's optional
  `onFormattedPaste` as runs (the viewer reads the HTML inert, takes only
  those four properties from tags and inline styles, leaves out pictures and
  says so, and pastes a table as plain text), one call per line with an Enter
  between; without it, or across paragraphs, a paste stays plain text.
- `@glasswork/glassdocx-editor`: transaction builders and comment and revision
  review models. `planSegmentedTextEdit` plans typing from a paragraph's
  segments and names the side of a note mark or picture it lands on
  (`afterObjects`, which `inlineTextOperation` sends as `insert_text`'s
  `after_objects`). `replaceTextSpanOperation` builds `replace_text_span`,
  `breakTransaction` builds `insert_break`, `formattedTextOperation` builds
  `insert_formatted_text`,
  `fieldTransaction` builds `insert_field`, and `pageSetupTransaction` takes
  a `section`.

The crates declare `rust-version = "1.88"`. The npm packages declare Node
22.11.0 or later and ship compiled ES modules with declarations.

### Fixed

- `glassdocx-core`: `apply` and `create` refuse text XML 1.0 cannot hold (a C0
  control other than tab, line feed and carriage return; U+FFFE; U+FFFF) in
  any free-text field before they write anything, naming the edit, the field
  and the character. The writers escape markup only, so such a character went
  into the part as given: `apply` returned a receipt whose verification
  passed, but the saved file was not XML and LibreOffice could not load it.
  Fields matched against the document (`expected_text`, `find`, styles,
  bookmark names, ids, `by_author`) stay unchecked, so a file an older build
  wrote such a character into can still be repaired by matching it. C1
  controls and DEL are legal XML, and the older text operations still write
  them. Agent contract version 20.
- `glassdocx-core`: `apply` and `create` refuse a carriage return (U+000D) in
  any free-text field, by the same pre-flight, naming the edit and the field.
  The older text operations (`insert_text`, `set_paragraph_text`,
  `insert_paragraph`, `replace_text_range`, `insert_note`,
  `set_header_footer`'s `text`, `add_comment`, `add_comment_text_range`,
  `reply_comment`), `create`'s text, an inserted picture's alt text, `author`
  and `date` wrote it raw. XML allows a raw carriage return, but every XML
  reader turns it into a line feed (in an attribute, a space): the core read
  `\r` back and its receipt passed, while Word for Mac 16.113 and LibreOffice
  26.8 showed a space and saved the space. Writing it as `&#13;` does not
  help: Word still shows a space, and LibreOffice starts a new paragraph.
  `set_image_properties`, which wrote alt text's carriage return as `&#13;`,
  refuses it too, so one rule covers every field. Send `\n` for a line break
  (written `w:br`) or a separate paragraph. Matched fields stay unchecked, so
  a carriage return an older build wrote can still be matched and replaced.
  Agent contract version 21.
- `glassdocx-core`: the reader reads a carriage return (`w:cr`, ECMA-376
  17.3.3.4) as "\n", as it reads a line break (`w:br`), in body, table,
  text-box, header, footer and note paragraphs and in field results. It
  dropped it, so "Alpha", a carriage return and "Bravo" read "AlphaBravo" where
  LibreOffice 26.8 draws two lines and saves a `w:br`. Comments already read
  it as "\n". A run holding only a carriage return is now a run of its own in
  `DocxParagraph.runs`, as one holding only a line break is. Rewriting a run
  that holds one still refuses. Agent contract version 22.
- `glassdocx-core`: a carriage return edits as the line break ECMA-376
  17.3.3.4 says it is (a `w:br` with no type). A run holding one refused
  typing, deleting, Enter, formatting, links, comments, notes, fields and
  breaks anywhere inside it, and typing right after a run holding only one,
  so where a return shared a run with text only the run's two ends took
  typing; GlassWork's reader then reloaded the page and lost the typing.
  Such a run now splits like one holding a `w:br` and keeps its `<w:cr/>`
  bytes (tracked, a deleted return moves into the deletion); a rewrite that
  spans the return writes `<w:br/>` in its place, as LibreOffice 26.8's own
  save does. Agent contract version 23.
- `glassdocx-core`: a non-breaking hyphen, a soft hyphen and a positional
  tab split with their run. The reader reads each as nothing, but a run
  holding one beside text refused every edit inside it (LibreOffice 26.8
  writes them inside the text run, so whole paragraphs took typing at their
  ends only; Word for Mac at the start of the run after them), and
  GlassWork's reader then reloaded the page and lost the typing. Now a caret
  at an element splits the run before it, as at the start of Word's run:
  typed text goes before it and Enter carries it into the new paragraph. A
  range's start and end never take one, even where the range takes all of a
  run's text. A rewrite strictly across one removes it (tracked: deletes it
  in place) and warns, and `replace_all_text` skips a match across one,
  since Word reads the element as a character. `set_paragraph_text` without
  a run range, a span's middle paragraph and a tracked `delete_paragraph`
  still refuse a paragraph holding one. Agent contract version 24.

### Migrating to 0.1.0

These notes cover code written against the engine while it lived inside
GlassWork.

- **Rust imports.** The GlassWork host module `glass_docx` is now
  `pub use glassdocx_core::*;`, and the host's `glass_tabular` module re-exports
  `glass_tabular`. Host code that imports through them still compiles. New code
  should depend on `glassdocx-core`, `glass-opc` and `glass-tabular` directly.
- **Agent tools.** The five canonical tools replace the single `docx_edit` tool.
  GlassWork no longer registers `docx_edit`; a saved tool list that names it
  loads as the five tools. Callers open a document, inspect it, apply a
  revision-bound transaction, verify it and then save, instead of sending one
  find-and-replace request.
- **Operations.** A transaction's `edits` take the 32 wire operations that
  `DocxOperation` serializes as `op` tags, from `set_paragraph_text` to
  `reject_changes`. `patch_part` exists only in the Rust API: it never
  deserializes from wire input, so an agent cannot send it. `apply_docx_edits`
  also takes `insert_image_from_asset`, `replace_image_from_asset` and
  `set_header_footer_image_from_asset`, which the agent resolves through host
  capabilities into `insert_image`, `replace_image` and
  `set_header_footer_image`. `DocxOperation::SetHeaderFooter` gained four
  fields in contract version 12 (`variant`, `section`, `lines`, `page_count`);
  Rust code that builds it names them (`Default::default()`, `None`,
  `Vec::new()`, `false` keep the old meaning), while wire rows that omit them
  deserialize unchanged. `DocxOperation::SetPageSetup` gained `section` in
  version 13; `None` keeps every section, as before.
- **Contract versions.** Tool results carry `contract_version` 27. Version 2 made
  text and formatting edits write both copies of a text box Word saved twice,
  and made every other operation there refuse, so a version 1 transcript that
  edited such a box does not replay to the same bytes. Version 3 added the
  `sections`, `notes`, `bookmarks` and `fields` inspect queries. Version 4 added
  `limitations` and `limitations_complete` to the `open_docx` result. Version 5
  added the `format_text_range` fields `font_family`, `font_size_half_points`,
  `color`, `highlight` and `vertical_align`, and the same five on `DocxRun`.
  Older operations keep their meaning, except that a twice-saved text box whose
  copies differ only in those five now refuses the edits version 4 mirrored
  into both copies. The core's `DocxDescriptor.fonts` arrived with it as a host
  read model; no agent tool serves it yet. Version 6 added the
  `format_paragraph` fields `indent`, `spacing`, `keep_with_next`, `keep_lines`
  and `page_break_before`, and the same as `DocxParagraph.layout`. Older
  operations keep their meaning, except that a twice-saved text box whose copies
  differ only in paragraph layout now refuses the edits version 5 mirrored.
  Version 7 added the `format_paragraph` field `list_level` (0 to 8). A new
  list started with a level defines all nine levels; one started without a
  level still defines level 0 only, so a version 6 transcript replays to the
  same bytes. Version 8 added the `edit_table` operation and the table fields
  `header_rows`, `column_widths_twips` and `vertical_merge`; it also stopped
  reading a `w:gridSpan` inside a `w:tcPrChange` as the cell's span. Older
  operations keep their meaning. Version 9 added four `edit_table` actions,
  `insert_column`, `delete_column`, `merge_cells` and `split_cell`, which
  refuse Track Changes; the five earlier actions keep their meaning and
  bytes. Version 10 added `set_image_properties`, `replace_image`'s (and
  `replace_image_from_asset`'s) `placement_index`, and `position` on each
  image placement. A `replace_image` without `placement_index` keeps its
  meaning and its serialized shape, so a version 9 transcript replays to the
  same bytes. A replacement by index removes the old picture's SVG and
  artistic-effect layers, which Word would otherwise draw, and refuses a
  linked picture; alt text clears a decorative mark; both warn. With the
  index and no sizes, `replace_image_from_asset` keeps the old picture's
  width at the new image's shape. Version 11 added `replace_all_text` and
  `DocxOperationOutcome.replacements` (its replaced and skipped counts, absent
  on every other step); older operations keep their meaning and bytes.
  Version 12 added `set_header_footer`'s `variant`, `section`, `lines` and
  `page_count`, the `set_header_footer_image` operation and
  `set_header_footer_image_from_asset`. A row without the new fields writes
  the bytes version 11 wrote (a golden test replays ten such rows). What
  `set_header_footer` refuses narrowed: a part of several text paragraphs,
  PAGE and NUMPAGES fields and one leading inline picture is now set, keeping
  the picture, where version 11 refused it; `DocxHeaderFooterRef.replaceable`
  and the `rich_default_header`/`rich_default_footer` limitations follow.
  Version 13 added the `insert_break` operation and `set_page_setup`'s
  `section`. A `set_page_setup` row without `section` changes every section
  and writes the bytes version 12 wrote; older operations keep their meaning
  and bytes. A tracked page or column break is an insertion; a section break
  refuses Track Changes and any other section edit in its transaction.
  Version 14 added the `insert_field` operation (`DocxFieldSpec`: `date`,
  `doc_property`, `ref`); older operations keep their meaning and bytes. The
  paragraph's run text gains the field's instruction and its result, as it
  reads any complex field. A tracked field is one insertion holding all five
  runs; Word's own tracked field splits into two insertions around an
  untracked separator, which the resolver still refuses to resolve.
  Version 15 records `insert_image`, `replace_image` and `insert_table` with
  Track Changes on, where version 14 refused them, in the shapes Word for
  Mac wrote for the same edits (for pictures, Word's scripted insertion and
  deletion of a picture; its Change Picture command is unchecked): a new
  picture's paragraph mark and run are insertions; a changed picture's old
  run is a deletion followed by the new run as an insertion, which keeps the
  run's formatting but not its tracked formatting change (refused when the
  run holds more than the picture or sits inside a link, content control or
  another change); every row, cell mark and cell text of a new table is an
  insertion, and a separator paragraph beside an adjacent table stays
  untracked. Untracked, all three write the bytes version 14 wrote.
  Version 16 records `insert_note` with Track Changes on, where version 15
  refused it, in the shape Word for Mac wrote for the same edit (its
  scripted `make new footnote` and `make new endnote`): the reference run is
  an insertion in the body, and the note's number mark and text are one
  insertion in the notes part, its paragraph mark untracked. Untracked, it
  writes the bytes version 15 wrote. Rejecting the reference removes the
  note: a whole-document or paragraph review as before, and now also an
  exact `resolve_change` that rejects the reference, which takes the note's
  own inserted text (insertions by the reference's author) with it and still
  refuses a note holding any other change; an exact accept of a deleted
  reference still refuses a note holding any change, as in version 15. A
  paragraph or exact review that removes a note from a notes part it did not
  walk now counts the note's tracked changes in `removed_with_content`, where
  version 15 left them uncounted (the written bytes are the same). A rejection leaves the other notes' ids
  as they were, in reference order; Word renumbers them when it saves.
  `insert_hyperlink` still refuses Track Changes, now saying why: Word
  records a link on existing text as one insertion of a HYPERLINK field
  holding that text, with no deletion, and its own reject deletes the text.
  Version 17 added the `replace_text_span` operation (`DocxTextPoint`: an
  `anchor` and an `offset`); older operations keep their meaning and bytes.
  Version 18 added `insert_text`'s `after_objects`: the typed run goes after
  that many of the note references and pictures at the caret (0: before them
  all), which a caret offset alone cannot tell apart; an object in a field's
  result is refused as field content. A row without it writes the bytes
  version 17 wrote.
  Version 19 added the `insert_formatted_text` operation (`DocxTextRun`:
  `text` and `format`); older operations keep their meaning and bytes.
  Version 20 refuses text XML 1.0 cannot hold (C0 but tab, line feed and
  carriage return; U+FFFE; U+FFFF) in every free-text field of every
  operation, in the transaction's `author` and `date` even when no step
  writes them, and in a `create` spec. A version 19 transcript that wrote such
  a character produced a file no XML reader opens, and now refuses; every
  other transcript replays to the same bytes.
  Version 21 also refuses a carriage return in those fields. A version 20
  transcript that wrote one produced a file Word and LibreOffice show and
  save with a space in its place, and now refuses; every other transcript
  replays to the same bytes.
  Version 22 reads a carriage return (`w:cr`) as "\n", where version 21 read
  nothing. No writer changed, but operations address text by what the reader
  reports, so a version 21 row that reads a paragraph holding one can resolve
  differently: an `offset` past it counts one more character; a run index
  past a run holding only one names the run before the one it named;
  `replace_all_text` no longer matches across one, and with `whole_word`
  takes it as a word boundary; and a paragraph without a Word id takes a new
  generated id, which also moves the generated id of a later id-less
  paragraph in that part whose text equals what version 21 read for it.
  Against the same base revision, such an `insert_text`, a run-range
  `set_paragraph_text` and a whole-word `replace_all_text` wrote different
  bytes (the first two with verified receipts; version 21 found no match for
  the third), and a row naming the old generated id landed on that later
  paragraph (it refuses when there is none). Every other row replays to the
  same bytes.
  Version 23 edits a carriage return as a line break. A version 22 row that
  refused because a run held one ("holds a carriage return", "contains
  w:cr") now applies, and a version 22 `replace_all_text` that skipped a
  match in such a run now replaces it, so that row writes different bytes. A
  rewrite spanning a return (`set_paragraph_text`, or a range whose
  replacement covers it) writes `<w:br/>` where version 22 refused. Every
  other row replays to the same bytes.
  Version 24 splits a non-breaking hyphen, a soft hyphen or a positional
  tab with its run. A version 23 row that refused because a run held one
  ("holds a non-breaking hyphen", "contains w:noBreakHyphen") now applies; a
  run-range rewrite that takes one also warns. A version 23
  `replace_all_text` that skipped a match inside such a run now replaces it,
  and a version 23 `format_text_range` whose range took all of a run's text
  no longer formats an element at that run's start or end, so those rows
  write different bytes. Every other row replays to the same bytes.
  Version 25 reads those three elements as one Unicode scalar each and marks
  anchors on paragraphs holding one `text_version: 2`; a version 24 write
  anchor on such a paragraph refuses, and its offsets need reinspection.
  Version 26 adds `text_scalar_count` to inspection records; writes replay
  unchanged. Version 27 lets a whole paragraph holding a positional tab go
  with its text: as a middle paragraph of `replace_text_span`, and by a
  tracked `delete_paragraph`, `delete_rows` or `delete_table`. A version 26
  row that refused for such a paragraph ("paragraph 2 of the span holds a
  positional tab", "contains a positional tab, which cannot be expressed as
  a tracked deletion") now applies, and a span that takes one also warns. A
  run holding a tab beside a symbol, a picture or a page break now refuses by
  naming that content. Every row that applied replays to the same bytes.
  Do not replay a transcript under a contract version you do not recognize ([API guide](docs/api.md)).
- **Field names.** The JSON wire (Rust serde, the agent tools, the CLI and MCP)
  names fields in snake_case, such as `base_revision` and `paragraph_id`. The
  TypeScript contracts name the same fields in camelCase, such as `baseRevision`
  and `paragraphId`. Operation tags and enum values stay snake_case in both. The
  npm packages hold no converter: a host adapter maps each field, as GlassWork's
  `glassDocxService.ts` does.
- **Publishing.** Pack the npm packages with pnpm, never npm. Only pnpm
  replaces `workspace:` ranges and applies `publishConfig.exports`. The release
  publishes the pnpm-packed tarballs that the packed-package gate checked
  ([support policy](docs/support.md)).
