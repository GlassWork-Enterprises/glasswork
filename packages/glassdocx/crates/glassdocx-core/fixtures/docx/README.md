# GlassDocx conformance corpus

Real packages the reader and editor are proven against in
`src/glass_docx/conformance_tests.rs`. Regenerate with:

```bash
python3 generate.py
```

`generate.py` needs `python-docx` 1.x. It builds each file from
python-docx's Word-derived default template — a real `styles.xml`, theme,
numbering, fontTable, settings and docProps inventory — then splices in the
WordprocessingML python-docx cannot author. Zip timestamps are fixed, so a
regeneration only changes bytes when content does. With python-docx 1.2.0
every file regenerates byte-identically (checked 2026-09-28); other versions
may not. It writes the directory it sits in. GlassWork keeps two copies of
this corpus, the SDK's (`packages/glassdocx/crates/glassdocx-core/fixtures/docx/`)
and the host's (`apps/desktop/src-tauri/fixtures/docx/`). A contract lock
requires both to hold the same `.docx`, `.docm`, `.json`, `.py` and `.md`
files, byte for byte (the host's gitignored `private/` aside): run
`generate.py` in either copy, then copy the changed files to the other.

| File | Carries |
|---|---|
| `report.docx` | Title/heading/list styles, bold/italic/underline runs, curly quotes and non-ASCII text, a 4×3 table with a merged cell, a 1×1 PNG, an external hyperlink, header, footer with a `PAGE` field, a comment, a tracked deletion + insertion, a footnote, a bookmark, a Word `w14:paraId` on the first paragraph, and an explicit page break. Mixed stored/deflated entries so a surgical save must keep each entry's method. |
| `report.docm` | The same, as a macro-enabled container with the standard `application/vnd.ms-word.document.macroEnabled.main+xml` content type. No VBA project is embedded; the licensed macro fixture is `upstream/apache-poi/SimpleMacro.docm`. |
| `nested-textbox.docx` | A VML text box with two nested paragraphs, enclosing paragraph text before/after the shape, and following body content. Word-format fixture for nested text-box anchors; opens cleanly in Word for Mac 16.113 (2026-09-18). |
| `alternatecontent-textbox.docx` | A text box as Word 2010+ saves one: `mc:AlternateContent` holding a DrawingML (`wps`) shape in `mc:Choice` and the same four-paragraph story (one bold run) in a VML shape in `mc:Fallback`, anchored mid-paragraph between two body paragraphs. The markup follows Word's own (the `_x0000_t202` shapetype, `txBox="1"`, the `noProof` run, as in the Cover Pages and Headers building blocks Word for Mac ships), but the file is generated, not a Word save. LibreOffice 26.8 opens it and shows each line once (2026-09-28); Word opening is unverified. |
| `long.docx` | 200 sections separated by explicit page breaks, ~1,200 paragraphs, for bounded open/search/edit timing. |
| `review.docx` | Run-level structure, one named paragraph each: a tab stop in `w:pPr/w:tabs` beside a real tab character in a run; a complex `PAGE` field (`fldChar` begin / `instrText` / separate / result / end); a `w:del` by Reviewer nested inside a `w:ins` by Editor; a run-level content control (`w:sdt`); two adjacent hyperlinks (external, then a bookmark anchor); a tracked deletion by Reviewer containing a bookmark; an insertion inside a hyperlink; a first run carrying `w:rPrChange`; the `terms` bookmark the anchor link points at; a phonetic guide (`w:ruby`, runs nested inside a run). Then every shape accept/reject resolves: a paragraph-mark deletion in Word's shape ("Joined first"); a paragraph split with `w:ins` on the first mark ("Split first"); a `pPrChange`; a `moveFrom`/`moveTo` pair with its four range markers by Reviewer; a table with a tracked-deleted row (Reviewer, `delText` cells), a tracked-inserted row (Editor), `tblPrChange` and the author-less `tblGridChange`; a `sectPrChange` on the body `sectPr`; a deletion swallowing a footnote reference (the cascade); a deletion swallowing a comment reference and a `numberingChange`, both by Commenter, so whole-document accept and reject each refuse exactly one change by name; `comments.xml` whose comment text carries a `w:del` + `w:ins`; `footnotes.xml`. 24 counted revisions in the body; 2 more in the comment text. |
| `sections.docx` | Three sections, each on its own paper: Letter portrait (three pages, a different first page, first/default/even headers, `w:evenAndOddHeaders` in settings), A4 landscape after a next-page break (no `w:type`, Word's default), Legal portrait after a continuous break (`w:type="continuous"`; the paper change still starts a page). Only section one declares headers; only section three declares a footer, so section one's first and even pages have none. Two explicit page breaks; python-docx puts each section break in an empty paragraph. |
| `notes-fields.docx` | Two footnotes and an endnote, each notes part with Word's two separator notes; `_Toc100`/`_Toc101` bookmarks on two headings and a `total` bookmark; fields with cached results in both forms — complex `REF total \h`, `DATE`, `DOCPROPERTY Title`, `SEQ Figure` and a footer `PAGE` of `NUMPAGES`; simple `DATE` and `DOCPROPERTY Title`; a table of contents (`TOC` field, `PAGEREF`s, links to the `_Toc` bookmarks) in a Table of Contents content control; a plain-text content control bound (`w:dataBinding`) to a second custom XML part (`customXml/item2.xml`, `itemProps2.xml` and its rels). |
| `drawings.docx` | An inline picture alone in its paragraph; a floating picture placed by `wp:posOffset` and one by `wp:align` (right and top, relative to the margin), each anchored at the start of a text paragraph and carrying alt text; three distinct one-pixel PNG media parts; the `alternatecontent-textbox.docx` text box anchored mid-paragraph; an inline OMML equation between text, and a display equation (`m:oMathPara`) alone in its paragraph. |
| `scripts-lists.docx` | A three-level list (`decimal` `%1.`, `lowerLetter` `%2)`, `lowerRoman` `%3.`) that steps down and back up; single-level `ordinal`, `cardinalText` and `chicago` lists (1st, 2nd; One, Two; *, †); Hebrew and Arabic paragraphs with `w:bidi`, `w:rtl` runs and a bidi language; Japanese (`ＭＳ 明朝`) and Chinese (`SimSun`) text with an `eastAsia` font, hint and language. |
| `moves.docx` | Two paragraphs moved whole in Word's shape — the mark carries `w:moveFrom`/`w:moveTo` and every run sits inside the move between named range markers — so nothing of either paragraph is left outside the move: Editor's from the first paragraph (a document edge) to just above the plain closing paragraph, Reviewer's down past a plain paragraph and a blank one that carries a spacing property (the reader does not count a bare `<w:p/>`). 8 counted revisions. The browser viewer draws each end from the model (`docx-preview` draws nothing for a move). |
| `letterhead.docx` | A default header holding a one-pixel logo picture alone in its paragraph (python-docx's inline picture markup) above an "Acme Holdings" line: what `set_header_footer_image` and `set_header_footer` write back, so either replaces its half and keeps the other. A default footer holding a line, a two-cell table and an empty closing paragraph: more than they write back, so setting the footer refuses and the document lists `rich_default_footer`. |
| `numbering-formats.docx` | One single-level list per number format GlassDocx calculates beyond decimal, letters and Roman — `ordinal`, `cardinalText`, `ordinalText`, `chicago`, `decimalEnclosedCircle`, `decimalEnclosedParen`, `decimalFullWidth`, `hex` — each started (`w:startOverride`) at 0, 1, 2, 20, 21, 100, 101 and 1000, one paragraph per start reading “&lt;format&gt; from &lt;start&gt;”; then `cardinalText` from 21 twice more, its paragraph mark and run in German (`de-DE`) and in British English (`en-GB`). The document default language is `en-US`. |
| `running-header.docx` | One section of three pages, split by explicit page breaks, under one plain default header ("Running header") and one plain default footer ("Running footer"), no field in either and no first-page or even-page part: every page draws the same two parts, so each page's copy can be typed in, and Different First Page can be turned on from a document with no first-page part. |
| `contained-note-marks.docx` | Three footnote marks inside containers that hold text: one opening a tracked insertion (Editor) that also holds the text after it; one opening an internal hyperlink (to the `sources` bookmark) that goes on past it; and one closing a tracked insertion, plain text after it. A split right after the first two moves the container, mark included, to the second paragraph, so GlassWork's reader refuses that Enter by name; after the third the mark stays in the first. |

Every fixture must open in GlassDocx. Text-box paragraphs read as their own
anchors under the paragraph that holds the box (a prior reader silently dropped
that enclosing paragraph), and a box Word saved twice reads once.

The five rows from `sections.docx` to `moves.docx` (2026-09-28) are generated,
not Word saves. LibreOffice 26.8 renders each as the table says: every page size and header variant of
`sections.docx`, both footnotes and the endnote, the field results and the
bound control, three pictures and each text-box line once, every list label,
and both ends of each move in `moves.docx` as a change by its author.
The one exception is the Japanese and Chinese text, which it drew as
missing-glyph boxes for want of a font on the test Mac. Word has
not opened these five files; the native Word round records that, and any
construct Word repairs comes out of the corpus.

`letterhead.docx` (2026-09-29) is generated too; the header/footer evidence
of that date records LibreOffice's reading, and Word has not opened it.

`numbering-formats.docx` (2026-09-29) is generated too. LibreOffice 26.8 draws
the label GlassDocx reads wherever it implements the format (`ordinal`,
`cardinalText`, `ordinalText`, `chicago`, and `decimalEnclosedCircle` from 1
to 20) and spells the German paragraph in German; it has no `hex`,
`decimalEnclosedParen` or `decimalFullWidth` and draws those as plain
numbers. Word has not opened it.

`contained-note-marks.docx` (2026-09-30) is generated too. LibreOffice 26.8
draws each claim with its note number where the file puts it and all three
notes; its own DOCX save writes the two insertions as four `w:ins`, one per
run. Word has not opened it.

`running-header.docx` (2026-10-07) is generated too, from python-docx's own
header and footer markup with no splice. Neither Word nor LibreOffice has
opened it.

Nothing in this corpus is here to be unreadable. Every file must open in
Microsoft Word with no repair prompt — that is the whole basis on which the
conformance gates mean anything. A synthetic opaque part used to be spliced
into the first three files and Word refused `report.docx` because of it; it is
gone, and the preservation claim it carried now lives in a synthetic package
test (see "Word repaired the corpus" below).

Regenerate one file at a time (`python3 generate.py review.docx`) when only
it changed: tests pin bytes of the others, and python-docx's output is not
stable across its versions.

Hand-test that no test can run: open each file — and an output of
`save_docx` — in Microsoft Word on macOS and Windows and confirm Word raises
no repair prompt. `GLASSDOCX_DUMP_DIR=<dir> cargo test --lib conformance_tests`
writes `created.docx` and `edited.docx` there for exactly that.

## Hand-test checklist

What the automated gates prove is that GlassDocx reads back what it wrote.
What only Word can prove is that Word agrees. Each row below is a shape the
writer emits whose Word behaviour is UNVERIFIED until someone records a run
here: fill in the date, OS, Word version, the file opened and what Word
showed, and keep the row when it fails.

Generate every file below into a folder with:

```bash
GLASSDOCX_HAND_TEST_DIR="$HOME/Desktop/GlassDocx hand-test" \
  cargo test --lib hand_test_artifacts
```

Each row gets its own subfolder holding the SOURCE and what GlassDocx produced
from it, so the question "does Word agree?" is answered by resolving the change
both ways and comparing. The generator asserts each artifact is the shape its
row names before writing it. A click-by-click script is written beside them.

| Shape | How to produce it | Date | OS | Word version | File | Result |
|---|---|---|---|---|---|---|
| Paragraph-mark merge: the FOLLOWING paragraph's `w:p`, attributes and `w:pPr` survive (ECMA-376 §17.13.5.15 reading; Word's choice of surviving properties is not verified) | `01-merge/`: three unmarked control lines answer "does Word bind our styles" on the same page; PAIR A's mark is DELETED (Accept All merges Heading 1 into Quote) and PAIR B's is INSERTED (Reject All merges the same way) | 2026-09-10 | macOS | Word 365 | 01-merge/ | PASS (round 2) — the controls rendered as their styles, and both merged lines came out as the Quote: the FOLLOWING paragraph's properties, in Word's markup view, after Accept All on the deleted mark and after Reject All on the inserted one. No character is inserted at the join in Word either. Round 1 was inconclusive because nothing proved Word had applied our Heading 1 |
| `w:delText` → `w:t` rename on a rejected deletion | `02-reject/`: reject every change in `report.docx`; the original figure must read as plain text with no residual strike-through | 2026-09-10 | macOS | Word 365 | 02-reject/ | PASS on the shape. The SOURCE prompt is RESOLVED — the synthetic unknown part is out of the corpus; see "Word repaired the corpus" below. Re-run this row against the regenerated `report.docx` |
| Per-run `w:del` blocks split by a marker | `03-split-deletion/`: accept `report.docx`, then a tracked run-range rewrite spanning the comment's range start | 2026-09-10 | macOS | Word 365 | 03-split-deletion/ | PASS — one coherent deletion attributed to Analyst, the insertion beside it, the comment still anchored, and accepting leaves only the new sentence. Source prompt RESOLVED with row 2's; re-run against the regenerated `report.docx` |
| Comment range inside a hyperlink | `04-comment-in-link/`: `add_comment` on `docx.links[].anchor` of `report.docx`; the balloon must attach to the link text only | 2026-09-10 | macOS | Word 365 | 04-comment-in-link/ | PASS |
| A `_vNN` written by the reader facade (Workbench "Accept all" / "Reject all") | `05-reader-facade/`: open `review.docx` in Workbench, accept all, open the `_v02` in Word | 2026-09-10 | macOS | Word 365 | 05-reader-facade/ | PARTIAL — "Accept all" refuses correctly (one deletion holds a comment reference) and round 2 confirmed the amber banner in the app, offering "Accept all by Reviewer (10)" and "Accept all by Editor (6)". Still owed: click one of those, then open the `_vNN` it writes in Word |

### Corpus corrections (2026-09-17)

All four referenced built-in styles now have explicit definitions: `Hyperlink`,
`CommentReference`, `FootnoteReference` and `FootnoteText`. A conformance gate
checks every paragraph, character and table style reference in semantic parts.
The bisection ladder uses the same definitions and still proves p11 equals the
current `report.docx` bytes.

The fake ASCII `vbaProject.bin` was removed and the DOCM main content type was
corrected to the Microsoft-specified `application/vnd.ms-word.document.macroEnabled.main+xml`.
A macro-enabled document may have no VBA project ([MS-OFFMACRO2 main document](https://learn.microsoft.com/en-us/openspecs/office_standards/ms-offmacro2/ec97c690-7a7e-422f-8af0-d5baa7c9e385)).
The descriptor now distinguishes a DOCM container from actual macro presence.
Opaque VBA retention is tested on a clearly synthetic package; it does **not**
certify native macros. A licensed macro corpus and a native Word round trip were
still owed on that date; both now exist (see "Native macro round trip" below). A
corpus guard rejects non-CFB VBA payloads if a macro is added.

On 2026-09-18 Word for Mac opened the corpus as it then stood and two GlassDocx
outputs, as recorded below; `alternatecontent-textbox.docx` and the four
2026-09-28 files came later, and Word has not opened them. Word save/reopen
round trips of GlassDocx outputs, the edited macro fixture among them, followed
the same day. Windows remains a separate
requirement. `long.docx` still carries unused comments/footnotes parts; Word
opened the current package cleanly.

### Native opening checks (2026-09-18)

Observed through Microsoft Word's macOS UI: **Word for Mac 16.113 (26091433),
Microsoft 365, macOS 15.7.7**. Each file was opened individually by its explicit
local path, reached its document window with content visible, and closed without
saving. No repair/error prompt appeared; no content or macros were enabled.

| File | Result and observed scope |
|---|---|
| `report.docx` | PASS — current corpus opens without repair; body, table, hyperlink, footnote, Reviewer comment and tracked-change text are present. This closes the outstanding current-source opening recheck. |
| `report.docm` | PASS — corrected macro-enabled container opens without repair or macro prompt. It contains no VBA; this does not certify real macro preservation. |
| `review.docx` | PASS — current corpus opens without repair; tracked review content, table and comment appear. |
| `long.docx` | PASS — opens without repair; Word exposes its 200-page document. This is an opening check, not a page-by-page visual comparison. |
| `nested-textbox.docx` | PASS — opens without repair; Word exposes both nested paragraphs and enclosing before/after text. GlassDocx reads and edits its nested paragraphs too. |
| `created.docx` | PASS — generated by `created_documents_carry_real_styles_and_reopen_deterministically`; opens without repair and shows the Q3 memo, styled sections and list content. |
| `edited.docx` | PASS — generated by `every_operation_keeps_untouched_parts_byte_identical_and_verifies_on_reopen`; opens without repair and shows the rewritten bookmark paragraph, inserted heading, original Reviewer comment and added Analyst comment. |

The two exact conformance tests passed with `GLASSDOCX_DUMP_DIR` set to
`/tmp/glassdocx-native-20260918`; their outputs were opened from that directory.
No Word save, accept/reject action, or Windows validation was performed. The
reader-facade row 5 remains separate; these output checks do not complete it.

One new observation changes the remaining reader work: Word's current markup
mode exposed the review comment as **"Comment oldnew"**. GlassDocx deliberately
returns current comment text (**"Comment new"**), excluding deleted content.
That is a current-text inspection contract, not Word-identical review markup.
The revisions are exposed beside it: `DocxComment.paragraphs` carries the
comment's runs with each change attributed (here "old" deleted and "new"
inserted, both by Reviewer), and GlassWork's review panel lists them under
"Comment revision history".

### Native macro round trip (2026-09-18)

Word for Mac 16.113 opened `upstream/apache-poi/SimpleMacro.docm` and
GlassDocx's body-edited copy with macros disabled and no repair prompt. Word
saved the edited copy as DOCM and reopened it without repair, edited body text
intact. The saved VBA project is not the same file (Word rewrote timestamps and
unused padding), but each of its ten logical streams and both module sources
match the source. No macro was run. The same day Word also saved and reopened
copies of the nested text box, lists, tracked and accepted selection, table and
comment-thread outputs. Windows remains open.

### Word repaired the corpus: CLOSED 2026-09-10

**Symptom.** Microsoft Word 365 on macOS opened `report.docx` with *"Word found
unreadable content … Do you want to recover the contents of this document?"*,
recovered it, and then showed a document that looked correct. Every static audit
was clean — schema child order, relationship targets and ids, content types,
reference ids, balanced ranges, unique revision ids, `[Content_Types].xml` first
in the zip — so nothing but a closed-source consumer could answer it.

**How it was bisected.** The ladder in `repair_probes.py` builds the fixture one
feature at a time, each rung adding exactly one thing to the one before it, and
was walked rung by rung in Word 365 on macOS. **p01 through p11 opened cleanly;
the first rung to prompt was the one that added the synthetic unknown part** —
`word/glasswork-unknown.xml`, an `application/xml` content-type override for it,
and a `urn:glasswork:fixture/unknown` relationship reaching it from the main
document part's rels. Everything else in the corpus is exonerated by name:
python-docx's template, our zip writer, styled text, the header/footer field,
the merged-cell table, the image, the hyperlink, the `w14:paraId`, the tracked
changes and bookmark, the comments part and the footnotes part.

**The answer.** The synthetic unknown part — in EITHER placement. The first
reading was "Word polices its own `word/` part space", so the part was moved to
package level (`glasswork/unknown.xml`, reached from `_rels/.rels`) and the
corpus regenerated. Word prompted on the regenerated `report.docx` too. The
placement is not the variable; the construct is. Word refuses a package carrying
a part it cannot read, wherever it sits.

**Resolution.** The part is REMOVED from the corpus. These files exist to be
real Word documents, and every conformance gate that reads them claims meaning
only on that basis; a construct Word rejects destroys the premise. Three things
carry the knowledge forward instead:

- The preservation gate — an opaque part with an unknown content type and an
  unknown relationship type survives an edit byte for byte — moved to a
  SYNTHETIC package test,
  `glass_docx::tests::an_edit_preserves_an_unrecognised_part_byte_for_byte` in
  `src/glass_docx/mod.rs`. That claim is about our zip machinery, not about
  Word interop, so it never needed a real Word document.
- `no_fixture_carries_a_part_word_cannot_read` in `conformance_tests.rs` keeps
  it from coming back.
- `repair_probes.py` keeps the evidence. Its last two rungs are recorded
  NEGATIVES, outside the corpus: p12 adds the part at package level, p13 adds
  it inside `word/`. Both prompted on 2026-09-10; expect them to prompt.

`report.docx`, `report.docm` and `long.docx` were regenerated. `review.docx`
never carried the part and was byte-identical in that historical regeneration
(`728a4074244d9502fef8d93030ee09c6adbe1314d29248848e10f3af5cc19338`). The 2026-09-17
style correction intentionally regenerates it. The ladder now ends at the fixture at
**p11**, which `repair_probes.py` asserts is `report.docx` byte for byte.

**The one click that confirms it.** Double-click the regenerated
`report.docx` (equivalently `00-repair-probes/p11 — footnotes part.docx`, the
same bytes). It must open with no prompt. If it still prompts, the unknown part
was not the only cause: walk p01..p11 in order and the first rung that prompts
names what else is wrong. `report.docm` must be checked separately; its former fake macro part has now
been removed, without claiming native macro interoperability.

Do not put client or fund documents here. Sanitize in place if a real-world
file must join the corpus; never sanitize by round-tripping through another
writer, which destroys the long tail being tested.
