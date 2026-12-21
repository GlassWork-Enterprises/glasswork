# API and contracts

`DocxDocument::open(Vec<u8>)` owns one retained package. `descriptor`, `search`,
`resolve_anchor`, `table_candidates`, `capture_table`, `image_placements`, `sections`,
`notes`, `bookmarks`, and `fields` are reads. `create` is
the only writer for new documents. `apply(&DocxTransaction)` returns a new document
and `DocxEditReceipt`; a failed transaction leaves the original handle untouched.

Use the exact `base_revision` reported by inspection. The hash covers all source
bytes. Write anchors use the inspected paragraph identity; no fallback may redirect
a stale identified paragraph. Character ranges are half-open Unicode scalar
positions in retained run text, require exact `expected_text`, and preserve safe
formatting outside the selection. A UTF-16 or byte offset is not interchangeable.

An exact revision identity includes the source revision, part, and physical
revision members. Word revision IDs alone are insufficient because they can repeat.
Grouped moves disclose every member. Resolving a destructive outer change refuses
if it would silently consume an unselected nested revision.

A text box Word saved twice (`mc:AlternateContent`: DrawingML in `mc:Choice`,
VML in `mc:Fallback`) keeps both copies in `paragraphs` at their usual ordinals;
`DocxParagraph.alternate` names the branch and the twin's ordinal.
`search`, `plain_text`, text-only anchor resolution and the `find` query read
the `choice` copy only. `apply` applies a text or formatting edit to both copies
in one step (one receipt outcome, checked against both) and refuses every edit
that cannot reach both, including any edit addressed to the `fallback` copy and
any edit once the copies differ in runs (text, formatting, revisions, links),
style, alignment or numbering; the refusal names what differs. A twice-saved box
nested inside another has four copies of each line: they carry
`twin_ordinal: null`, only the outermost-choice copy is read, and edits to any
of them refuse.

Agent contract version 2 (2026-09-28) adds `DocxParagraph.alternate` and changes
what operations do on a twice-saved text box: the same text and formatting
operations now write both copies, and every other operation there refuses. A
version 1 transcript that edited such a box does not replay to the same bytes.

Agent contract version 3 (2026-09-28) adds the `sections`, `notes`, `bookmarks`
and `fields` inspect queries. A version 2 request returns the same result apart
from `contract_version`; a transcript that uses the new queries needs version 3.

Agent contract version 4 (2026-09-29) adds `limitations` to the `open_docx`
result. No request or operation changes meaning; a version 3 transcript replays to
the same bytes, and its `open_docx` results lack only that field.

Agent contract version 5 (2026-09-29) adds five `format_text_range` format
fields — `font_family`, `font_size_half_points`, `color`, `highlight` and
`vertical_align` — and the same five on `DocxRun` (left out of the JSON when the
run sets none). A run's formatting fields are its direct
formatting: a size or font its style gives it reads as `null`, and so does a
theme font or theme colour, which the core does not resolve. The existing
fields keep their meaning, and a version 4 transcript replays to the same bytes
with one exception: a twice-saved text box whose two copies differ only in
these five now refuses the text and formatting edits version 4 mirrored into
both copies, and the refusal names "character formatting". A transcript that
uses the new fields needs version 5. The core descriptor also gains `fonts`
(the font table's names) for hosts; no agent tool serves it yet. A font replaces the Latin,
high-ANSI and complex-script fonts (and their theme fonts) and keeps East Asian
ones; a colour replaces any theme colour. Core and LibreOffice checked; Word
round pending.

Agent contract version 6 (2026-09-29) adds five `format_paragraph` format
fields — `indent` (`left_twips`, `right_twips`, `first_line_twips`, each -31680
to 31680; a negative first line hangs), `spacing` (`before_twips` and
`after_twips`, 0 to 31680, and `line`: `{kind:"multiple",lines_x100}` from 50
to 1000, or `exact`/`at_least` with `twips` from 1 to 31680), `keep_with_next`,
`keep_lines` and `page_break_before` — and the same as `DocxParagraph.layout`,
left out of the JSON when the paragraph sets none. The layout is the
paragraph's direct formatting: an indent or spacing its style or list level
gives reads as absent, and so does a value the schema says another attribute
overrides (character-unit indents, line-unit or automatic spacing). Indents
and spacing merge into the paragraph's `w:ind` and `w:spacing` attribute by
attribute: a set left or right replaces `w:start`/`w:end` and their character
units, a set first line replaces `w:firstLine`/`w:hanging`, and a set before or
after ends automatic and line-unit spacing on that side; every other attribute
is kept. A multiple is written in 240ths of a line, rounded, and read back to
the nearest hundredth. `false` writes an explicit off, as the run toggles do.
The existing fields keep their meaning, and a version 5 transcript replays to
the same bytes with one exception: a twice-saved text box whose two copies
differ only in paragraph layout now refuses the edits version 5 mirrored into
both copies, and the refusal names "paragraph layout". Core and LibreOffice
checked; Word round pending.

Agent contract version 7 (2026-09-29) adds the `format_paragraph` field
`list_level` (0 to 8; 0 is the top level). It puts the paragraph at that level
of its list: the list it is in, or, with `list`, the list that field picks (the
paragraph's own, else the same-kind list beside it, else a new one). The list
must define the level, in its abstract definition or an override; otherwise
the operation is refused before anything is written, and the refusal names
the list and the levels it defines. `list_level` without a list, or with
`list: "none"`, is refused too. A list started with a `list_level` defines all
nine levels as Word's own lists do: bullets •, o and ▪, numbers 1., a. and i.,
repeating, each level half an inch deeper with a quarter-inch hanging label.
A list started without one still defines level 0 only, byte for byte as
version 6 wrote it, so a version 6 transcript replays to the same bytes. The
level is written into the paragraph's own `w:numPr` (`w:ilvl` with the list's
`w:numId`), so a list its style gives becomes direct formatting; tracked, it
is a `w:pPrChange` like any paragraph formatting. In a text box saved twice,
`list_level` is refused as `list` is. `DocxParagraph.numbering_level` and
`list_label.level` read it back. A list whose levels come from a numbering
style (`w:numStyleLink`) reads as defining none, so every level is refused
there. Only `w:ilvl` changes: an indent the paragraph sets itself (a `w:ind`
in its own properties) still overrides the new level's, so the label changes
and the text stays where it was; send `indent` in the same format to move
it. Core and LibreOffice checked; Word round pending (it also records whether
Word's own Tab drops such an indent).

Agent contract version 8 (2026-09-29) adds the `edit_table` operation and three
read-model fields. `{op:"edit_table", anchor, action}` takes a paragraph placed
directly in a cell of a main-body table; `action` is tagged by `kind`:
`insert_rows` (`position`: `above`|`below`, `count` 1 to 50), `delete_rows`
(`count`, from the anchored row down; every row refuses, use `delete_table`),
`delete_table`, `set_header_rows` (`count`, 0 to the row count) and
`set_column_widths` (`widths_twips`, one per grid column, each at least 1 and
together at most 31680). Tracked, inserted and deleted rows are written as Word
writes them (a `w:ins`/`w:del` in `w:trPr`, and each cell paragraph's mark, and
a deleted row's text, as insertions or deletions) and a deleted table is every
row deleted; header rows and widths are written directly with a receipt
warning. `DocxTable` gains `header_rows` and `column_widths_twips`, and
`DocxTableCell` gains `vertical_merge` (`restart`|`continue`, left out when
absent). One reader change: a `w:gridSpan` inside a `w:tcPrChange` (the
properties before a tracked change) no longer sets `column_span`; the
current `w:tcPr` does. Every earlier operation keeps its meaning, and all 32
earlier native outputs regenerate byte-identical. Each step's receipt check
reads back only what its action changed (the rows, the header count, the
grid, or for an untracked `delete_table` the part's paragraph and table
counts), so a later step may edit text in the table, but a second row edit of
the same table in one transaction fails the first step's check. Core, Word's
own tracked shapes and LibreOffice checked; Word for Mac opened and saved the
outputs by script, unattended (repair prompts unobserved), with one reader
gap: an empty cell paragraph Word saves as `<w:p/>` had no anchor (closed by
contract 29).

Agent contract version 9 (2026-09-29) adds four `edit_table` actions, all
untracked: with `track_changes` each refuses by name, because Word records none
of them as a change that rejecting could undo (Word for Mac 16.113, asked to
make each with Track Changes on, recorded a merge or split not at all and a
column only as cell and grid property changes). `insert_column` (`position`:
`left`|`right` of the anchored cell) adds an empty grid column whose cells copy
the column it pushes right (at the table's end, the last column): its width,
cell properties and first paragraph's formatting, as Word does. `delete_column`
removes the grid columns under the anchored cell (each one a merged cell spans)
from every row; the last column refuses, use `delete_table`. Both keep a fixed
(`dxa`) table width equal to the grid's total and refuse a row whose merged
cell spans the edge, a row with `w:gridBefore`/`w:gridAfter`, a grid total over
31680 twips (insert, or delete where the table width is fixed), and 63 grid
columns (insert) or removing a comment or note anchor (delete). `merge_cells`
(`rows` 1 to 50 from the anchored row down, `columns` 1 to 63 cells of the
anchored row from the anchored cell rightwards; two cells at least) makes the
first cell span the rectangle's grid columns (`w:gridSpan`) and, over several
rows, starts a vertical merge (`w:vMerge` restart, then continue cells holding
an empty `<w:p/>`, anchored from contract 29). Every merged cell's paragraphs join
the first cell in reading order, except that a cell holding only one paragraph
without content adds nothing, the first included, as in Word. It refuses a cell
across the rectangle's edge, a rectangle that starts inside a vertical merge or
whose last row continues into the next, a tracked row in the rectangle, and a
merged cell wider than 31680 twips. Where a merge covers whole rows, Word
collapses the continue rows into one taller row on its own save; GlassDocx
keeps them as continue rows, and how Word opens such a merge is unverified
(none has been through a Word round yet). `split_cell` splits a cell merged
across grid columns into one cell per column (the first keeps its paragraphs,
each as wide as its column); a cell also merged down refuses. All four refuse a
table with tracked cell or grid changes (`w:tcPrChange`, `w:tblGridChange`,
`w:cellIns`, `w:cellDel`, `w:cellMerge`) or Word 97's `w:hMerge`. Each step's
receipt check reads back the grid and every cell's `column_span` and
`vertical_merge`, and each written cell's paragraph texts in order; a moved
paragraph counts as removed where it was, so a step pinned to it earlier in the
transaction fails by name. Because that check covers the whole table, another
edit of the same table's rows, columns, merges or widths in one transaction can
fail it: make the second in a new transaction. The five earlier actions keep
their meaning and bytes. Core, Word's own untracked edits (compared row by row)
and LibreOffice checked; Word for Mac opened and saved GlassDocx's outputs by
script, unattended (repair prompts unobserved), with every table reading back
the same.

Agent contract version 10 (2026-09-29) edits existing pictures by their
`image_placements` index. `set_image_properties {anchor, placement_index,
size_twips, alt_text, offset_twips}` resizes a picture (`size_twips`, 1 to
31680 twips a side, written to `wp:extent` and the picture's own `a:ext`),
rewrites its alt text (`wp:docPr/@descr` and `pic:cNvPr/@descr`) or sets a
floating picture's `offset_twips` (±31680 on each axis) from the frames its
`relativeFrom` already names, an aligned axis becoming an offset from the same
frame; an absent property is left alone and one at least is required.
`replace_image` gains `placement_index`: given, it swaps that picture's image
inside its own frame (a floating picture keeps its position and wrap, the
drawing's identity and effects stay, the old crop goes, the frame takes the
spec's size and alt text), in any main-body, header or footer paragraph, even
one holding text, and stages the image in the owning part's relationships.
It also removes every other image the old `a:blip` names, which Word would
draw in place of the new one: the SVG Word saves beside a PNG fallback
(`asvg:svgBlip`) and an artistic effect's source layer (`a14:imgLayer`), each
with a step warning; it refuses a linked picture (`r:link`, even beside an
`r:embed`). Alt text written to a picture marked decorative clears the mark,
with a warning, because Word and screen readers skip a decorative picture's
alt text. The agent's `replace_image_from_asset` with a `placement_index` and
both sizes omitted takes the old picture's width, as inspected at
`base_revision`, at the new image's shape (`DocxImageSpec::fitted_within`,
as Change picture sizes it); without the index, omitted sizes still mean the
image's pixel size. A replacement uses the body bounds in headers and footers
too: the smaller header bound sizes the top margin `create` reserves, and an
existing header already has its margins.
Both take the placement's paragraph as `anchor` and refuse when it is not the
placement's, because an index shifts whenever a picture before it is added or
removed; both refuse text boxes, notes, comments and drawings that are not one
simple picture. Track Changes does not record `set_image_properties`: it writes
directly and warns (Word for Mac 16.113 recorded no revision for the same
resize, alt text and moves); `replace_image` is tracked since contract
version 15 (below). Each
step's receipt check reads the picture back through `image_placements` on the
reopened document (the paragraph's own nth picture, so an earlier picture
added in the same transaction does not move it): its size, alt text, offsets
and frames, image hash, kind, and the paragraph's unchanged run text; a
replacement also fails it if the `a:blip` still names another image, and alt
text if the picture is still marked decorative. A verified replacement's step
detail names the stored image's SHA-256 and media part, as an insertion's
does, so a ledger row that drops the image bytes still records which image
went in.
`DocxImagePlacement` gains `position` (for a floating picture, each axis's
`relative_from`, `offset_twips` and `align`). `replace_image` without
`placement_index` keeps its meaning and serializes as before (the field is
left out), so every earlier transcript replays to the same bytes, and all 34
earlier native outputs regenerate byte-identical. Core, LibreOffice and Word
checked ([compatibility.md](compatibility.md)).

Agent contract version 11 (2026-09-29) adds Find and Replace.
`replace_all_text {find, replace, match_case, whole_word, scope,
max_replacements}` replaces every match of `find` (1 to 512 characters; tabs
and line breaks allowed, other control characters not) in the main document
body with `replace` (at most 512 characters, no line break), or only in the
`scope` paragraph, as one step, and must be its transaction's only edit (a
transaction cannot address a paragraph twice). It needs `base_revision`.
Matches are found in each paragraph's run text, left to right and not
overlapping, case-insensitively unless `match_case` (a character's lowercase,
where that is one character, so offsets hold: "SS" does not match "ß");
`whole_word` needs no letter or digit on either side. `replace` is written as
given: Word's own Replace All with Match case off wrote "Dog" and "DOG" where
"Cat" and "CAT" matched a replacement typed "dog", and this writes "dog" (Word
for Mac 16.113, 2026-09-29). Text a reader does not show is not searched: a tracked
deletion, a tracked move's old place and a field's instruction (`w:instrText`).
Each match is written by the `replace_text_range` primitive, right to left, so
a match that rule refuses (a field's result, a run across a link boundary,
someone's tracked change, a picture, a note or comment reference inside a link
or tracked change) or one that runs across hidden text is skipped and named in
a warning (the first 20, then a count). A note or comment reference between a
match's runs moves after the replacement (before it when tracked), as
`replace_text_range` moves it, with a warning (the first 20, then a count).
Track Changes records
each replacement as a deletion and an insertion by the author, as Word does.
Both copies of a text box Word saved twice take the same replacements, or
neither does. The step refuses, writing nothing, when the matches outnumber
`max_replacements` (1000 when absent, at most 10000) or none can be
replaced; headers, footers, notes and comments are not searched, and a
`scope` outside the body is refused. `DocxOperationOutcome.replacements`
(`{replaced, skipped}`) counts the step; it is absent on every other
operation. The receipt check reads every touched paragraph's run text on
reopen, each replacement as plain text (or a deletion and an insertion by the
author), and a text box's legacy copy alike.

Agent contract version 12 (2026-09-29) adds rich headers and footers.
`set_header_footer` gains four fields, each omitted on older rows, which then
write the bytes they always wrote (the first section's default header or
footer): `variant` (`default`, `first` or `even`), `section` (a zero-based
ordinal from the `sections` query; it needs `base_revision`), `lines` (up to
eight, one paragraph each; `text` must then be empty, and a line holds no line
break, unlike `insert_text`'s `\n`) and `page_count` (after the page number,
" of " and a live `NUMPAGES` field: Page X of Y; it needs `page_number`). A
`first` variant turns on that section's different first page (`w:titlePg`);
`even` turns on different odd and even pages (`w:evenAndOddHeaders`) for the
whole document and needs a settings part. Either may be set blank (no text,
lines or page number), the usual way to leave a title page without a header.
A blank default clears the text of a part the section declares (Word's Remove
Header; a leading picture stays), creates one empty paragraph's part where the
section shows none, and refuses where the section inherits one.
A section that does not declare the slot gains a part, and later sections that
declare none inherit it (Word's Link to Previous); a declared part is rewritten
in place when it holds only paragraphs of text, PAGE and NUMPAGES fields and at
most one leading inline picture, and keeps the picture. Anything else (a
table, a floating shape or text box, a second picture, text beside the
picture, another field) refuses. `set_header_footer_image {kind, variant,
section, image}` places a picture, at most one inch tall, as the first
paragraph of the same slot, or replaces the one there (with a new paragraph,
dropping the old one's properties, such as its alignment), keeping the text; the
agent's `set_header_footer_image_from_asset` sizes a sizeless logo from its
pixels, scaled down to that height, and a host handed a file does the same
with `DocxImageSpec::fitted(bytes, alt_text)?.within_header()`. The cap holds in a header that already
exists too: this operation adds height to every page the slot shows, and the
cap bounds that. `replace_image` applies the body bounds to a header picture
instead: swap a taller logo Word placed with it, by its `placement_index`. Neither is tracked (with Track Changes the
receipt says so). Receipts warn where a default does not show, now for any
section (a later section's first page or even pages may show an earlier
section's variant), and what a switch the step turned on changed: the other
kind's first page (blank where no section up to it defines one) or every even
page in the document (listing where each kind is blank). A part two slots
share is named as changed in both. The receipt check reads the saved package:
the slot wired to the part, its switch on, the text paragraphs as the reader
reads them and the picture's own bytes; a text step also requires the logo it
kept, or the one a later step of the transaction put in its place. Core, LibreOffice 26.8 and Word for
Mac 16.113.2 checked (2026-09-29; repair prompts unobserved): see
[compatibility.md](compatibility.md).

Agent contract version 13 (2026-09-29) adds breaks and one section's page
setup. `insert_break {anchor, offset, kind}` works at a caret (`offset` as
`insert_text`'s; it needs `base_revision`) in main-body text outside tables and
text boxes. `page` and `column` place one run holding `w:br w:type="page"` or
`"column"` there; the reader reads it as `\n`, like a line break, and a page
break adds one to `explicit_page_breaks`. Tracked, the run is the author's
insertion (`w:ins`), the shape Word writes; accepting keeps the break,
rejecting removes it. `insert_text` at the offset just after the break
places its run beside the break run, the way typing after Ctrl+Enter does. A
paragraph holding a page break is then refused by `set_paragraph_text`, which
would turn it into a line break. The four
`section_*` kinds (`section_next_page`, `section_continuous`,
`section_even_page`, `section_odd_page`) split the paragraph at the caret, as
`split_paragraph` does: the first half's mark ends a new section with a copy
of the section properties that governed the paragraph (page, start, first-page
switch, header and footer references; not their revision history), and the
original properties, now ending the section after it, lose the references
(it draws the same headers and footers by inheritance, Word's Same as
Previous) and take the requested start as `w:type`. A section break is never
tracked (Track Changes refuses it by name) and is its transaction's only
section edit: with `set_page_setup`, `set_header_footer`,
`set_header_footer_image` or another section break it refuses, because it
renumbers the sections after it. `set_page_setup` gains `section` (a
zero-based ordinal from `sections`; it needs `base_revision`): only that
section's page changes, and its check reads every other section's page as it
was. A row without `section` changes every section and writes the bytes
version 12 wrote. The receipt check reads the saved package: for a page or
column break, the paragraph's text, its page-break count and the run's own
`w:br` type and insertion author; for a section break, both halves' text, the
section the first half ends and the one after it, their starts, pages,
first-page switches and the header and footer parts each draws. Core,
LibreOffice 26.8 and Word for Mac 16.113.2 checked (2026-09-29): see
[compatibility.md](compatibility.md).

Agent contract version 14 (2026-09-29) adds `insert_field {anchor, offset,
field}`, Word's Insert > Field, at a caret (`offset` as `insert_text`'s; it needs
`base_revision`) in main-document text, a table cell's included; a header,
footer, note or comment refuses (page numbers are `set_header_footer`'s).
`field` (`DocxFieldSpec`, tagged by `kind`) is one of three. `date {format,
result}` writes `DATE \@ "format"`: `format` is a Word date picture (`d` to
`dddd`, `M` to `MMMM`, `yy`, `yyyy`, `h`/`hh`, `H`/`HH`, `m`/`mm`, `s`/`ss`,
`AM/PM`, `am/pm`, the separators space `,` `.` `-` `/` `:` and 'quoted' text;
anything else refuses, naming it), and `result` is the date the host formatted
with it, since the core has no clock. `doc_property {name}` writes
`DOCPROPERTY Name` for `title`, `subject`, `author` (`dc:creator`),
`keywords`, `comments` (`dc:description`) and `category` from
`docProps/core.xml`, and `company` and `manager` from `docProps/app.xml`; the
core reads the result and refuses a missing or blank property by name.
`ref {bookmark}` writes `REF bookmark \h`, and its result is the text the
bookmark marks: one main-document paragraph of plain text (a field, tracked
change, note reference or picture inside refuses, as does a bookmark across
paragraphs, between them or marking nothing), with the caret outside it and
off its edges. PAGE, NUMPAGES, PAGEREF, TOC and every other kind do not
deserialize. The field is complex, as Word writes REF: a begin run, the
instruction in `w:instrText` (a space either side), a separate run, the result
and an end run, each in the face of the character left of the caret. The
reader counts `w:instrText` as run text, so the paragraph's run text reads the
text before, the instruction, the result and the text after (`Dated  DATE \@
"yyyy-MM-dd" 2026-09-29.`), and later offsets count it. The result is a cached
value: GlassDocx never recomputes it and never sets `w:updateFields`, and each
step's receipt warns so. Word's save carries the current date in a DATE field,
and LibreOffice draws it. Tracked, one `w:ins` by the author holds all five
runs; accepting keeps the field and rejecting removes it whole, as Word for Mac
does with that shape (one revision; its accepted and rejected saves,
`native-word/field-tracked-accepted.docx` and `field-tracked-rejected.docx`,
hold the runs the core's own accept and reject leave). Word's own tracked field
is two insertions around an untracked separate run, which the resolver still
refuses ("unbalanced complex field"). The receipt check reads the saved
package: the paragraph's run text, the five runs in order with the instruction
and result, the one insertion's author, `fields()` listing a complex field of
that kind, instruction and cached result that is not layout-dependent, and,
for `doc_property` and `ref`, the property or bookmarked text read again, so
a later step in the same transaction that changes it (typing in the bookmarked
text, deleting its paragraph) fails verification rather than saving a stale
result. Core,
LibreOffice 26.8 and Word for Mac 16.113.2 checked (2026-09-29): see
[compatibility.md](compatibility.md).

Agent contract version 15 (2026-09-30) records `insert_image`, `replace_image`
and `insert_table` with `track_changes`, which version 14 refused by name, in
the shapes Word for Mac 16.113.3 wrote for the same edits
(`fixtures/docx/native-word/picture-tracked-insert.docx`,
`picture-tracked-change.docx`, `table-tracked-insert.docx`; a core test
compares each element by element). The picture oracles are Word's scripted
insertion and deletion of a picture; its Insert Picture and Change Picture
commands, which its scripting dictionary lacks, are unchecked. No field was added, and untracked, all
three write the bytes version 14 wrote. A tracked `insert_image` is a new
paragraph whose mark (`w:pPr/w:rPr/w:ins`) and picture run (`w:ins`) are the
author's insertions. A tracked `replace_image`, by paragraph or by
`placement_index`, wraps the picture's whole run in `w:del` and follows it
with a copy holding the new picture in `w:ins`; the copy's frame takes a fresh
`wp:docPr` id and loses Word's `wp14:anchorId`/`wp14:editId`, and its run
properties lose any tracked formatting change (`w:rPrChange`), which stays
with the deleted run. The run must hold
nothing but its properties and the picture, directly in the paragraph: a run
holding text or another object, or one inside a link, a content control or
another tracked change (a picture already tracked as inserted, for one), is
refused by name. `image_placements` excludes deleted pictures, so a changed
picture keeps its index and the new one is what it names. A tracked
`insert_table` puts `w:ins` in every row's `w:trPr`, marks every cell
paragraph's mark inserted and wraps every non-empty cell's text run in
`w:ins`; a separator paragraph beside an adjacent table stays untracked, so
rejecting the table (which removes every row and so the table) cannot join its
neighbours and leaves that empty paragraph behind. Accept and reject resolve both writers' shapes through the
existing resolver; a rejected picture's image part stays in the package and in
`images`. Each receipt check reads the saved package: the new picture's
`r:embed` inside an insertion by the author, a replaced picture's old element
inside a deletion by them, a new picture paragraph's mark inserted by them,
and a table's markup exactly as written. Core, LibreOffice 26.8 and Word for
Mac 16.113.3 checked (2026-09-30): see [compatibility.md](compatibility.md).

Agent contract version 16 (2026-09-30) records `insert_note` with
`track_changes`, which version 15 refused by name, in the shape Word for Mac
16.113.3 wrote for the same edit (`fixtures/docx/native-word/
footnote-tracked-insert.docx`, `endnote-tracked-insert.docx`: its scripted
`make new footnote` and `make new endnote`; its Insert Footnote and Insert
Endnote commands are unchecked). No field was added, and untracked it writes
the bytes version 15 wrote. The reference run sits in `w:ins` in the body; in
the notes part the note's number-mark run and text run sit in one `w:ins` and
its paragraph mark stays untracked. The body's insertion takes the next
revision id past every id in the body and both notes parts, and the note's the
one after. Notes are renumbered in reference order as before, so a note added
ahead of another takes the lower id. The receipt check follows the
paragraph's references to the notes that read the text and requires, of one of
them, the reference and every run of the note to sit in insertions by the
author, so an earlier untracked note with the same text ("Ibid.") does not
fail it.
Rejecting the reference removes the note with it, as the resolver already did
for a whole-document or paragraph review; an exact `resolve_change` of the
reference now does too, taking the note's own inserted text (insertions by
the reference's author) along and still refusing a note that holds any other
change; an exact accept of a deleted reference still refuses a note that holds
any change. Whenever a review removes a note
from a notes part it did not walk (a paragraph or exact review), the note's
tracked changes now count in `removed_with_content`, where they used to go
uncounted.
Accepting the reference leaves the note's text a separate insertion. A
rejection leaves the remaining notes' ids as they were, still in reference
order, which is what LibreOffice pairs notes by; Word renumbers them on its
next save. `insert_hyperlink` still refuses `track_changes`, now with the
reason: Word records a link on existing text as one `w:ins` holding a complex
HYPERLINK field whose result is that text, with no deletion
(`hyperlink-tracked-insert.docx`), and Word's own `reject all revisions`
deletes the text, so that shape cannot reject back to the original. Core,
LibreOffice 26.8 and Word for Mac 16.113.3 checked (2026-09-30): see
[compatibility.md](compatibility.md).

Agent contract version 17 (2026-09-30) adds typing across paragraphs.
`replace_text_span {start, end, expected_text, text}` takes two
`DocxTextPoint`s (`{anchor, offset}`: a whole-paragraph anchor with its
`paragraph_id` and a caret in Unicode scalars of its run text), the start in
an earlier main-body paragraph than the end, and needs `base_revision`.
`expected_text` is the selection verbatim, paragraphs joined with "\n" (the
first paragraph's tail, each middle paragraph, the last paragraph's head);
`text` holds no line break or control character but a tab. It is one
operation because a transaction cannot address one paragraph twice and a
generated paragraph id changes with its text, so a chain of range, delete and
join steps could not be verified. Untracked, what is left becomes one
paragraph, the first paragraph's element: its head, `text` (over the first
paragraph's selected tail, else the last one's head, else at the caret, so it
takes the face of the first selected character or the one before the caret),
and the last paragraph's tail. It takes the first paragraph's paragraph
properties and the last paragraph's mark formatting (`w:pPr/w:rPr`), what
Word for Mac 16.113.3 left when a person's typing replaced such a selection
(`fixtures/docx/native-word/span-type.docx`); `join_paragraph` keeps the
paragraph above whole, mark included, and is unchanged. Tracked, it writes
Word's shape (`span-tracked-type.docx`, compared paragraph by paragraph): the
first paragraph's selected tail and its mark, and each middle paragraph's text
and mark, are deletions; the last paragraph takes the first one's properties
with a `w:pPrChange` holding its own (none when they are the same), and its
selected head is a deletion followed by `text` as an insertion. Accepting all
gives the untracked result, rejecting all the paragraphs as they were, for
Word's save and the core's alike. Word's untracked Backspace over the same
selection left the last paragraph's tail a paragraph of its own
(`span-delete.docx`); this operation always joins, as Word's typing does and
Word's tracked Backspace does once accepted. Refused, by name: both ends in
one paragraph (use `replace_text_range`), the end before the start, the ends
in different parts or outside the main body, any paragraph of the span in a
table, a text box or holding one, paragraphs not directly adjacent (a table,
cell or content-control boundary, or any body-level element, between them), a
section break or another pending tracked mark on any of them, a tracked
formatting change on the first or last, a middle paragraph holding a picture,
break, field, link, tracked change or content control, and, untracked, a
middle paragraph holding a note or comment reference or anchoring a comment
(tracked, the reference stays outside the deletion). The first paragraph's
tail and the last one's head follow `replace_text_range`'s rules, which name
their refusals and move a note or comment reference with a warning. Untracked,
the step removes the paragraphs after the first, so an earlier step's check
follows them, and a step on one of them fails by name. A bookmark,
comment-range or permission start or end in a removed middle paragraph whose
other end lies outside the removed paragraphs is kept where the span joins,
so the range still opens and closes; a range wholly inside them goes with
their text. A later step that adds or removes a main-body paragraph moves
this step's check with it (the body's paragraph count too, as it does for
`join_paragraph`'s); one that adds or removes a paragraph the check reads
(the joined paragraph, or one inside a tracked span) fails it by name. The receipt check
reads, untracked, the joined paragraph's run text, the body's paragraph count
and the first paragraph's style, list, alignment and layout on it; tracked,
every paragraph's run text, each deletion and the insertion by the author,
every deleted mark, the last paragraph's formatting and its `w:pPrChange`.
The step's anchor is the joined paragraph, or tracked the last one (where the
caret ends). Older operations keep their meaning and bytes.

Agent contract version 18 (2026-09-30) adds `insert_text`'s `after_objects`.
A note reference or a picture is no text, so a caret offset beside one names
both of its sides: "Claim.¹" reads as "Claim.", and offset 6 is before the
mark and after it. `after_objects: n` puts the typed run after the first `n`
of the inline objects at `offset`, in document order (0: before them all),
where an inline object is a run holding a footnote or endnote reference, a
DrawingML picture or a VML shape, the things a reader draws beside the text
(an embedded OLE object is not one). A count the caret does not have is
refused, and so is a count at an offset with no object. An object inside a
link, a tracked change or a content control has the run placed outside that
container, at paragraph level, when nothing else of it lies on the side the
run passes; otherwise the run would join the container, and that is refused
by name. So typing after a note inserted with Track Changes on goes after
that insertion. An object inside a complex field's result is refused as field
content, since Word overwrites the result when it updates the field. The run
takes the face of the text to its left, else to its right, else the
paragraph mark's, and the landing is read back from the
written paragraph before the step is accepted. Absent, `insert_text` keeps
its rule: the text follows the text to its left, so before any object there,
or with no text to its left goes before the text to its right; a row without
it writes the bytes version 17 wrote. GlassWork's reader sends it when typing
lands beside a note mark or picture it shows.

Agent contract version 19 (2026-09-30) adds `insert_formatted_text {anchor,
offset, runs, after_objects}`, a paste that keeps its formatting as one
verified step. `runs` is 1 to 200 `DocxTextRun {text, format}`, 20,000
Unicode scalars in all; `text` is non-empty and may hold tabs and line
breaks (written `w:tab` and `w:br`, as `insert_text` writes them) but no
other control character (Unicode's Cc: C0, DEL and C1, as `replace_all` and
`replace_text_span` count them; `insert_text` refuses only the C0 controls
XML cannot hold (version 20) and a carriage return (version 21), so the two
disagree on DEL and C1, and
GlassWork's reader strips them from a formatted paste), and `format` is a
`DocxRunFormat`, validated as
`format_text_range` validates it (absent means `{}`). The runs go at the
caret by `insert_text`'s rules, `after_objects` included, one after another,
each in the face of the character to the left of the caret (`w:rPr` without
its change record) with its `format` written over that face as direct
formatting: a property the format sets or switches off is written, one it
leaves out keeps the face's. That is Word's Merge Formatting paste for the
properties the format names. Tracked, one `w:ins` holds every run and no
`w:rPrChange` is written, the shape Word for Mac 16.113.3 wrote when it
inserted a fragment of bold, italic, underlined and struck HTML with Track
Changes on (2026-09-30);
accepting keeps the formats and rejecting removes the paste whole. The
receipt reads each pasted run back as a run of its own with its text and
format, attributed to the step's author when tracked and to no change
otherwise, and the paragraph's text with the paste at the caret. Older
operations keep their meaning and bytes. GlassWork's reader sends it for a
paste whose HTML marks bold, italic, underline or strike (see
[viewer.md](viewer.md)).

Agent contract version 20 (2026-10-01) refuses text XML 1.0 cannot hold: a
C0 control other than tab, line feed and carriage return, U+FFFE or U+FFFF.
Before writing anything, `apply` checks every free-text field: each
operation's `text`, `replace_all_text`'s `replace`, each
`insert_formatted_text` run's `text` and `font_family`,
`format_text_range`'s `font_family`, alt text, `insert_hyperlink`'s `url`, a
date field's `format` and `result`, `set_header_footer`'s `text` and `lines`,
`insert_table`'s cells, and the transaction's `author` and `date`, even when
no step writes them. `create` checks `title`, `creator`, `created`, every
paragraph's `text`, the first-page header's `text` and every alt text. The
refusal names the edit, the field and the character: `edit 2 of 3
(insert_text): text holds U+0001, a character XML 1.0 cannot hold, so the
saved file would not open; remove it`. Fields matched against the document
(`expected_text`, `find`, styles, bookmark names, comment ids, `by_author`)
are not checked, so a file an older version wrote such a character into can
still be repaired by matching it. Version 19 wrote these characters into the
part as given, because the writers escape markup only: `apply` returned a
receipt whose verification passed, the core reopened the file, and
LibreOffice could not load it. A version 19 transcript that wrote one now
refuses; every other transcript replays to the same bytes. C1 controls, DEL
and carriage return are legal XML, so `insert_text`, `set_paragraph_text` and
the other older operations still write them; `insert_formatted_text`,
`replace_all_text`, `replace_text_span` and a date field's `result` still
refuse every control character but tab (and line feed where they take one).
A carriage return reads back from the core as written, but an XML reader turns
it into a line feed, which LibreOffice draws as a space; `insert_table`
refuses it for that reason, and the older text operations still write it.

Agent contract version 21 (2026-10-01) refuses a carriage return (U+000D) in
the same fields, by the same check, before anything is written: `edit 1 of 1
(insert_text): text holds a carriage return (U+000D), which Word and
LibreOffice show and save as a space; remove it, and send \n where a line
break is meant`. XML allows a raw carriage return, but every XML reader turns
it into a line feed, and in an attribute (`author`, `date`, alt text) into a
space. Version 20 wrote it raw from `insert_text`, `set_paragraph_text`,
`insert_paragraph`, `replace_text_range`, `insert_note`,
`set_header_footer`'s `text`, `add_comment`, `add_comment_text_range`,
`reply_comment`, `create`, an inserted picture's alt text, `author` and
`date`: the core read `\r` back and the receipt passed, while Word for Mac
16.113 and LibreOffice 26.8 showed a space and saved the space (2026-10-01). The
character reference `&#13;` keeps the carriage return for an XML reader, but
Word still shows a space and LibreOffice starts a new paragraph, so neither
writing is kept. `set_image_properties` wrote alt text's carriage return as
`&#13;` and refuses it too. A line feed is the line break every operation
that takes one writes (`w:br`); GlassWork's reader already sends a typed or
pasted carriage return as a line feed. A version 20 transcript that wrote a
carriage return now refuses; every other transcript replays to the same
bytes. Matched fields stay unchecked, so `replace_text_range` with
`expected_text` holding a carriage return still replaces one an older version
wrote.

Agent contract version 22 (2026-10-01) reads a carriage return (`w:cr`,
ECMA-376 17.3.3.4) as "\n" wherever it reads a line break (`w:br`) so: the
run and paragraph text of every part, table cell text, note text and field
results. Version 21 dropped it, so "Alpha", a carriage return and "Bravo"
read "AlphaBravo" where LibreOffice 26.8 draws two lines; comments already
read it as "\n". A run holding only a carriage return is now a run of its
own, with a run index, and a paragraph without a Word id that holds one
takes a new generated id. The run walk the operations use counts the
character as the reader does, so offsets and run indices agree with what
`inspect_docx` reports. A rewrite of a run holding one still refuses ("holds
a carriage return"), so no operation writes a `w:br` in its place.
No writer changed, but a version 21 row that reads a paragraph holding a
carriage return can resolve differently: an `offset` past it counts one
more character, a run index past a run holding only one names the run
before the one it named, `replace_all_text` no longer matches across one
and with `whole_word` takes it as a word boundary, and the paragraph's
generated id changes, which also moves the generated id of a later id-less
paragraph in that part whose text equals what version 21 read for it.
Against the same base revision, such an `insert_text`, a run-range
`set_paragraph_text` and a whole-word `replace_all_text` wrote different
bytes (the first two with verified receipts; version 21 found no match for
the third), and a row naming the old generated id landed on that later
paragraph (it refuses when there is none). Every other row replays to the
same bytes.

Agent contract version 23 (2026-10-02) edits a carriage return as the line
break it is: ECMA-376 17.3.3.4 makes `w:cr` behave as a `w:br` with no type.
Version 22 kept the "a carriage return" hold, so a run holding one refused
every edit that splits or rewrites it (`insert_text`,
`insert_formatted_text`, `split_paragraph`, `insert_break`, `insert_field`,
`insert_note`, `replace_text_range`, `replace_text_span`,
`format_text_range`, `insert_hyperlink`, `add_comment_text_range`) and
typing right after a run holding only one, and `replace_all_text` skipped
its matches. Now such a run splits as one holding a `w:br` does, and every
split keeps the `<w:cr/>` bytes; tracked, a deleted return moves into the
`w:del`. A rewrite that spans the return (`set_paragraph_text`, or a range
whose replacement covers it) writes `<w:br/>` in its place, as LibreOffice
26.8 does when it saves the file. A version 22 row that refused for the
return now applies, and a version 22 `replace_all_text` that skipped a match
in such a run now replaces it. Every other row replays to the same bytes.

Agent contract version 24 (2026-10-02) splits a non-breaking hyphen
(`w:noBreakHyphen`), a soft hyphen (`w:softHyphen`) and a positional tab
(`w:ptab`) with their run. The reader still reads each as nothing, though
Word reads each as a character. Version 23 refused every edit that splits
or rewrites a run holding one beside text, the same operations as for a
carriage return above. Now each split puts the element in exactly one part:
a caret at it splits the run before it, as if the run began there (Word
saves these elements at the start of a run), so typed text goes before it
and `split_paragraph` carries it into the new paragraph; a range's start and
end never take one, even where the range takes all of a run's text. An
element strictly inside a range belongs to it: `replace_text_range`,
`replace_text_span`'s first and last paragraph and `set_paragraph_text` with
a run range remove it, and runs holding only such elements between the
range's runs, and add the step warning "a non-breaking hyphen inside the
range was removed with its text" (tracked: "marked deleted", the element
kept inside the `w:del`); formatting, a comment or a link covers it.
`replace_all_text` skips a match that runs across one. `set_paragraph_text`
without a run range, a middle paragraph of `replace_text_span` and a tracked
`delete_paragraph` still refuse a paragraph holding one. A version 23 row
that refused for one of these elements now applies. A version 23
`replace_all_text` that skipped a match inside such a run now replaces it,
and a version 23 `format_text_range` whose range took all of a run's text no
longer formats an element at that run's start or end, so those rows write
different bytes. Every other row replays to the same bytes.

Agent contract version 25 (2026-10-02) counts `w:noBreakHyphen` as U+2011,
`w:softHyphen` as U+00AD and `w:ptab` as one tab scalar in runs, paragraphs,
search and every character offset. A range selects these characters normally;
unchanged token XML stays intact. Replacing a positional tab warns that its
positioning is removed; whole-paragraph replacement still refuses it. Paragraphs
containing native tokens carry `anchor.text_version: 2`. Writes with a missing
or different marker refuse and require reinspection, preventing version 24
anchors with stable Word paragraph IDs from silently using shifted offsets.
Copy the whole inspected anchor, including its literal `kind: "docx"` and marker.
Read-only anchor resolution remains compatible and returns the current marker.
Earlier transcripts using these paragraphs need fresh anchors and offsets.
Repeated table row insertions now compose their verification promises against
the final table. Other unsupported combinations keep their precise refusal.
An unchanged handle reuses successful independent replay between verify and save;
a committed edit invalidates it. Host authorization and source guards always run.

List labels (2026-09-29, contract version unchanged): `DocxParagraph.list_label`
now carries `text` for the `ordinal`, `cardinalText`, `ordinalText`, `chicago`,
`decimalEnclosedCircle`, `decimalEnclosedParen`, `decimalFullWidth` and `hex`
formats, where it used to be null with a warning. No operation reads a label,
so every transcript replays to the same bytes. A label can now carry `text` and
a `warning` together: an enclosed number past 20 reads as plain digits, and a
spelled number reads in English where the document declares no language. Null
`text` still means preserved but not calculated. The ranges and the language
rule are in [compatibility.md](compatibility.md).

Comment inspection retains current text, attributed paragraphs, parent links and
resolve state. Unsupported thread graphs remain readable with an explicit warning;
mutations fail closed. Deleting a parent with replies requires resolving its replies
first rather than silently discarding a thread.

`EditSession<D>` is the format-neutral session behind the document tools: a
small document trait (`revision`, `apply`, `byte_len`) plugs a surface in, and the
session supplies revision-guarded apply, bounded snapshot history with multi-level
undo/redo, a cursor-based revision-stamped event journal, and retention of the last
transaction and receipt so a host can independently replay what it retained.
`DocxSession` is the DOCX instantiation (`EditSession<DocxDocument>`); PDF and
slides can follow without changing the mechanics. Limits (history revisions,
history bytes, journal length) are configurable per surface. Each history frame
keeps the transaction and receipt that produced it; `apply_if` lets a host admit
or refuse an apply (e.g. its own byte budget) atomically with the commit, so a
refusal leaves no ghost `Applied` event and no retained edit pointing at a
rolled-back document. New edits invalidate redo; evicted history is reported as
a gap rather than a silently incomplete stream. `dispose` releases the document
and retained history.

`verify_transaction(base, transaction, output)` independently replays the operation
and compares actual bytes. It does not trust a supplied receipt's boolean fields.
`DocxVerification.passed` is the one boolean hosts read: it folds the per-step
post-state checks, the untouched-parts byte-preservation check, and the no-op
gate — a transaction that patched nothing fails verification with a named
"changed nothing" reason instead of shipping a version for an empty edit.
Verification reports must distinguish semantic/package checks from page rendering.
The core does not claim Microsoft Word-identical pagination.

`image_placements()` returns retained DrawingML occurrences independently of the
unchanged media catalog. Each occurrence identifies its containing paragraph and
source part, relationship, retained media (if resolved), observed alternative text,
and inline/floating and table/nested-paragraph context. Geometry preserves raw
EMU attribute strings and projects checked `edit_size_twips` using `EMU_PER_TWIP`,
with explicit rounding and insertion-size-limit flags. Missing, invalid and
unsupported geometry has no projected size. `position` reports a floating
picture's frames and offsets or alignments. `paragraph_image_only` reports whether
the paragraph shows nothing but that picture: the precondition of the
`replace_image` operation without a `placement_index`, which swaps an inline
main-body picture in place and refuses every other paragraph. This is not a rendering claim; an anchor names the
whole paragraph, so deleting it removes whatever else it holds. Deleted/move-source content and
property history are excluded; VML and AlternateContent branches are omitted with
warnings. The SDK exposes this accessor through `inspect_docx` query
`{"kind":"image_placements"}` with existing record/byte limits and revision-bound
cursors. `images` and `DocxDescriptor` are unchanged by it. `glassdocx inspect`
prints the placements beside the descriptor (`image_placements`, `null` when they
cannot be read), and the sections the same way (`sections`), and
`@glasswork/glassdocx/types` types them (`DocxImagePlacement`, `DocxSection`).
A host that swaps a picture for a file sizes the new one with
`DocxImageSpec::fitted_within(bytes, alt_text, width_twips)`: the width the old
picture's `edit_size_twips` reports (at most the text column), the height from the
new image's pixel aspect, and both scaled down together when that height would
exceed `MAX_CREATE_IMAGE_HEIGHT_TWIPS`. It refuses a zero width and an image with
no pixels.

`DocxDescriptor.limitations` lists, before any edit, what this document refuses
or where an edit reaches less or more than it names. Each entry has a `code` and a
`detail` a person or agent can act on. `digitally_signed`, the `rich_*` codes and
`legacy_comment_compatibility` restate a refusal or warning through the refusing
operation's own check. `first_page_header_footer`, `even_page_header_footer` and
`multiple_sections` read the same section and settings flags as `set_header_footer`'s
scope warnings, but state the document's facts, while the receipt warns only about
pages its edit reaches:

| Code | When | What it means for an edit |
|---|---|---|
| `digitally_signed` | A package relationship of type `digital-signature/origin` | Saving any edit breaks the signature; `detail` is the receipt's own warning. Presence only: the signature is never checked |
| `rich_default_header`, `rich_default_footer` | The first section's default header (or footer) holds more than paragraphs of text, PAGE and NUMPAGES fields and one leading inline picture | `set_header_footer` and `set_header_footer_image` refuse that kind; `detail` quotes the refusal |
| `first_page_header_footer` | A section has `w:titlePg` | Those first pages show the first-page header and footer, not the default ones; `set_header_footer` reaches them as `variant: first` |
| `even_page_header_footer` | The settings have `w:evenAndOddHeaders` | Even pages show the even-page header and footer; the default ones show on odd pages |
| `multiple_sections` | More than one `w:sectPr` | `set_page_setup` changes every section and `set_header_footer` sets section 1's, each unless it names a `section` |
| `legacy_comment_compatibility` | Compatibility mode is not 15 | `reply_comment` and `set_comment_resolved` refuse; `detail` quotes the refusal. Adding and deleting comments still work |

`DocxDocument::open` reads the list once, so every opened or edited document
carries its own; the descriptor an edit step rebuilds mid-transaction leaves it
empty. Each check runs on its own. When one cannot read its part, the document
still opens with every entry the other checks found, a `review_warnings` entry
`limitation "<code>" could not be checked: …` for each check that failed, and
`limitations_complete` false. Read a code missing from an incomplete list as
unknown, not absent. The `open_docx` result carries both as `limitations` and
`limitations_complete`.

`sections()`, `notes()`, `bookmarks()` and `fields()` read typed objects on demand,
like `image_placements`, and stay out of `DocxDescriptor`, which every edit
rebuilds. OOXML gives a section no id, so a section is its zero-based ordinal under
the inspected revision. A `DocxSection` names its main-document paragraph range
(reader ordinals, text-box paragraphs included), its start (`w:type`), the page it
declares in the `DocxPageSetup` shape `set_page_setup` takes (an absent field is
undeclared; the size is `w:pgSz` as declared, so a landscape page reads wider than
tall, and the orientation is `w:orient`, portrait when absent even on a
wider-than-tall page, per ECMA-376 17.6.13), `title_page`, and one header and one
footer reference per variant (`default`, `first`, `even`). A reference says whether the section shows the
variant, which part it draws — the section's own, else the nearest earlier
section's (`inherited_from`) — and whether that part is `replaceable`:
paragraphs of text with PAGE and NUMPAGES fields and at most one leading inline
picture, what `set_header_footer` and `set_header_footer_image` write back.
`part: null` on a shown variant is ECMA-376's blank state: no section up to that
one declares the variant, and Word draws nothing. Inheritance follows ECMA-376
17.10; LibreOffice 26.8 shows the previous section's default on a later section's
different first page instead. A document with no `w:sectPr` reads as one section
that declares nothing, as `structure.section_count` does. Paragraphs after the last
paragraph-level `w:sectPr`, when no body `w:sectPr` follows, also form a final
section that declares nothing; only then does `sections()` hold one more section
than `structure.section_count` (a count of `w:sectPr` elements).

`notes()` lists footnotes and endnotes, never the separators, with the first
paragraph's anchor, the paragraph ordinals, the reader's text and the paragraph
holding the first reference. `bookmarks()` lists every named `w:bookmarkStart`
with its id and the paragraph its range starts in, hidden `_Toc` and `_GoBack`
names included; a start between paragraphs belongs to the next paragraph and is
one `structure.bookmark_count` does not count. `fields()` lists simple and complex
fields in the order they begin: form, trimmed instruction, a kind from the
instruction's first word, the result the saving application cached (nested
results, tabs, breaks and each paragraph end as "\n"; `null` when none is stored),
and `layout_dependent` for PAGE, NUMPAGES, SECTIONPAGES, PAGEREF, TOC, TOA, INDEX
and STYLEREF, and for any field whose code or result nests one (an IF over a PAGE).
GlassDocx never recomputes a field. The reader is unchanged beside them:
`DocxParagraph.text` still counts a complex field's `w:instrText` as run text, and
edits count those offsets. Fields in deleted or move-source content, fields and
bookmarks in the legacy copy of a twice-saved text box, and anything in comments
are left out. The SDK serves these as the `sections`, `notes`, `bookmarks` and
`fields` inspect queries, paged like the others; a single record larger than the
result budget refuses as every query's does.

OPC failures are typed (`OpcError`/`OpcErrorKind`): a host that calls glass-opc
directly, or GlassSlides through `SlidesErrorKind::Opc`, matches on the kind
(`too_many_parts`, `unsafe_part_path`, `part_too_large`, …) instead of message
substrings. Typing left each kind's human-readable message unchanged, and every
`?` into a `String` error still compiles. The kind enum is the stable retry
signal — a caller that retries matches on the kind itself; no separate retry
predicate is provided.

A compound (OLE) file is refused before any zip read: `encrypted_package` when
it holds an `EncryptedPackage` stream (a password- or rights-protected Office
document) and `legacy_compound_file` otherwise (a legacy binary .doc, .xls or
.ppt). `DocxDocument::open` returns a `String` error, so a DOCX host sees these
two as Word-specific prose, not as kinds; every other package failure keeps
glass-opc's message.

## Agent hosts

`DocxToolServer<H>` owns isolated document handles. `new` gives each server a unique
handle namespace. Hosts may instead use `with_session_id(host, limits, run_id)` with
a unique live run id. For deterministic isolated trace replay, reconstruct the same
sources and use the original `session_id()`; never reuse that namespace across
independent live sessions. Implement `DocxToolHost` to
resolve source references, authorize each intent, publish bytes, and persist traces.
On save, validate the originally opened source revision before writing a new output.
A host returning a different output hash fails verification. An audit failure after
publication returns the actual output reference with `completion_state: audit_failed`.

The tool names are `open_docx`, `inspect_docx`, `apply_docx_edits`,
`verify_docx_edits`, and `save_docx`. JSON Schemas are generated from their Rust
requests, including the core operation enum. Wire fields use snake_case. Inspection
is revision-bound, paginated, and limited by record and byte budgets. Omit `cursor`
for a first page; pass the returned `next_cursor` string verbatim for continuation.
Tokens bind the handle, revision and complete query; changing any of them requires
a new first page. Page size may change between calls. The retained-byte budget counts
each handle's live document — source bytes *and* the parsed descriptor the handle
owns — plus its bounded session history (the same per snapshot, with retained
transaction/receipt metadata) and the pinned pre-edit base kept for independent
replay. The tool server retains one prior revision, the one replay needs, because
these five tools expose no undo. The budget bounds retained data, not process RSS or
the host's separately owned audit storage.
Applying edits changes retained session state; publication is a separate save capability. Hosts may
release a handle with `close`; MCP clients start a new session when its document cap
is reached. Source/destination and published output references must fit 4096 JSON-encoded
bytes. Hosts must validate that bound before publication.

`open_docx.create` accepts text metadata and paragraphs, plus optional
`first_page_header: {text}`. Images use `create_assets`, never inline byte arrays:

```json
{
  "create": {"paragraphs": [{"text": "Investor letter"}]},
  "create_assets": [
    {"placement": {"kind": "first_page_header"}, "source_ref": "logo.png",
     "format": "png", "width_twips": 1440, "height_twips": 720, "alt_text": "Fund logo"},
    {"placement": {"kind": "body", "after_paragraph": 0}, "source_ref": "chart.png",
     "format": "png", "width_twips": 8640, "height_twips": 4320, "alt_text": "Revenue by year"}
  ]
}
```

Body indices address `create.paragraphs`, excluding the optional title. Each
placement embeds its own image; one header image is allowed. Limits are the core
`MAX_CREATE_IMAGE*` constants, which the `open_docx` description states. Formats
are PNG and JPEG. The SDK first authorizes
all `DocxToolIntent.asset_sources`, then calls `resolve_asset(reference, max_bytes)`;
hosts must enforce the byte allowance before loading and during bounded reads.
The default trait implementation refuses asset resolution. References are subject
to the same 4096-byte limit as document references. The open result and durable
trace include each resolved asset's SHA-256 and byte count. Subsequent operations
use the embedded retained bytes, without rereading mutable asset files. The core's
`DocxCreateSpec` remains an owned-byte API with no file access.

MCP implements the [2025-06-18 lifecycle](https://modelcontextprotocol.io/specification/2025-06-18/basic/lifecycle)
and [newline-delimited stdio transport](https://modelcontextprotocol.io/specification/2025-06-18/basic/transports).
It has no HTTP listener. Initialize before calling tools. The CLI limits each request
and JSON specification to 2 MiB and transactions to 128 operations. Direct apply
rereads the guarded source immediately before exclusive publication and preserves the
DOCX/DOCM extension. MCP mode writes only protocol messages to stdout.

Agent contract version 26 (2026-10-03) adds `text_scalar_count` to
`inspect_docx` paragraph and find records: the Unicode-scalar length of their
exact `text`, matching character-edit coordinates. For whole-paragraph font
formatting, use `format_text_range` with `start: 0`, `end: text_scalar_count`,
and `expected_text` copied verbatim; skip empty text. Core write semantics and
replay are unchanged.

Agent contract version 27 (2026-10-04) lets a whole paragraph holding a
positional tab (`w:ptab`) go with its text. Version 26 refused it as a middle
paragraph of `replace_text_span` ("paragraph 2 of the span holds a positional
tab, which this edit would remove with it"; tracked, "cannot be expressed as a
tracked deletion"), and refused a tracked `delete_paragraph` of it and a
tracked `edit_table` `delete_rows` or `delete_table` of a row holding one. Now
each removes the tab with the paragraph; tracked, the tab stays inside the
paragraph's `w:del`, so rejecting the deletion restores it. A span adds the
step warning "a positional tab in paragraph 2 of the span was removed with its
text" (tracked: "marked deleted") for each middle paragraph holding one, as a
range that replaces a tab warns; a deletion adds none, as an untracked deletion
never did. `set_paragraph_text` without a run range still refuses such a
paragraph. A run holding a tab beside a note or comment reference still refuses
by naming the tab, and one holding a tab beside content no rewrite keeps (a
symbol, a picture, a page break) now refuses by naming that content. A version
26 row that refused for a positional tab now applies. Every row that applied
replays to the same bytes.

Agent contract version 28 (2026-10-04) edits headers and footers as body text
is edited, as Word's ribbon does with the caret there. `insert_image` takes an
anchor in a header or footer paragraph, and a new `before` anchor in place of
`after` (refused together), which puts the picture paragraph ahead of a body,
header or footer paragraph; in a header or footer the picture is at most 1440
twips tall, is related from that part's own relationships, and takes a
`wp:docPr` id no body, header or footer drawing holds. `insert_hyperlink` and
`insert_field` take header and footer anchors; a link is related from the
part's own relationships, and a REF field still repeats a main-body bookmark.
`insert_field` gains the kind `page_number {page_count}`: `PAGE`, and with
`page_count` then " of " and `NUMPAGES`, in the caret's face and one step (one
insertion when tracked), each result cached as "1", since a paragraph holding a
field is read-only to GlassWork's typing. The new operation
`set_header_footer_options {section, different_first_page,
different_odd_even}` turns a section's `w:titlePg` and the document's
`w:evenAndOddHeaders` on or off and touches no header or footer part, so a
first-page or even-page header turned off shows again when turned back on;
it refuses when neither option is given or neither would change, is never
tracked, is a section edit beside a section break, and needs `base_revision`
with a `section`. A blank default `set_header_footer` (no text, no page number)
now leaves one empty paragraph to type into: it clears the text of a part the
section declares, page numbers included, keeping a leading picture (Word's
Remove Header), creates one where the section shows none, and still refuses
where the section inherits one ("section 2 inherits its default header from
section 1: clear it there"). `delete_paragraph`
refuses a header's or footer's only paragraph ("a header keeps at least one
paragraph; clear its text instead"). Character and paragraph formatting in
headers and footers already applied and is now pinned by tests. A version 27
row that refused for a header or footer anchor, or a blank default header, now
applies. Every row that applied replays to the same bytes, except a body
`insert_image` in a document whose header or footer holds a larger drawing id
than its body: the picture now takes the next id across all three.

Agent contract version 29 (2026-11-13) counts a self-closed `<w:p/>` as a
paragraph. Word writes every empty paragraph without properties that way
(an empty table cell, the paragraph it adds after a table, a cleared first-page
header), and no walk counted it, so after a Word save those paragraphs had no
anchor: `inspect` did not list them, `structure.paragraph_count` and a cell's
`paragraph_ordinals` left them out, and an agent asked to fill the cell had
nothing to address. Now the reader, `paragraph_spans`, the review index and
the resolver number it where it stands, with Word's own `w14:paraId` as its
anchor id when it carries one, and it reads as a paragraph with empty `text`
and no runs. An operation that writes inside it (`insert_text`,
`set_paragraph_text`, `split_paragraph`, formatting, a link, a field, a
comment, a tracked `delete_paragraph`) opens the tag to `<w:p …></w:p>`,
attributes kept; a paragraph left alone saves byte for byte. `edit_table`'s
tracked row deletion marks it deleted like the row's other paragraphs, a
`merge_cells` continue cell promises its one empty paragraph, and accepting a
deleted paragraph mark joins the content into a following `<w:p/>` rather than
past it. Ordinals shift by one per such paragraph: a `paragraph_ordinal`
recorded under contract 28 against a document that holds one names a
different paragraph now; anchors by `paragraph_id` do not change. Every
version 28 row that did not touch such a document replays to the same bytes.

Agent contract version 30 (2026-11-18) binds an anchor to the revision it was
read from. Every anchor `inspect_docx` and a receipt return carries
`anchor.revision`, the first 16 hex digits of that revision's content hash.
`apply_docx_edits` refuses an anchor whose `revision` is neither the
document's own nor one that a run of the same transaction's first steps
produces (a preview of those steps); the refusal says to inspect again or to
take the anchor from `receipt.steps[].anchor`. So after any edit that changes
the bytes, every anchor read before it is refused, including one whose
paragraph did not move: nothing short of reading again says which moved.
Before this, an anchor read before an earlier edit could write into the
paragraph that had since taken its id (a repeated `w14:paraId` whose first
holder was deleted, or a generated id, which follows a paragraph's text and
its place among the paragraphs sharing that text), and verification passed.
An anchor without `revision`, from a version 29 transcript or a stored
citation, still parses and is not checked this way: it keeps the version 29
rules, under which that wrong write remains possible when the two paragraphs'
texts are alike. Read-only resolution takes any anchor and returns the
current `revision`. Undo restores earlier bytes, so anchors read from them
are good again. Version 29 rows replay to the same bytes.
