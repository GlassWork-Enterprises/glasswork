# GlassDocx native Word validation — macOS

These are the same 59 fresh outputs from the current GlassDocx engine as the
Windows bundle (created on 2026-09-18, seventeen added on 2026-09-28, twenty
on 2026-09-29, ten on 2026-09-30, one on 2026-10-01; see
`native-word.md` for the fixture table). The automated engine verifies each edit
by reopening and independently replaying its transaction. This bundle requests a
separate Microsoft Word for Mac check; it does not assert that check already
passed. Desktop Word for Mac must be installed.

1. Extract this ZIP into a new folder on your Mac. Open Terminal there.
2. In Word, set **Settings > Security & Privacy > Macro security** to
   **"Disable all macros without notification"**. The script never enables
   macros and cannot read the setting. Word's default notifies, and its macro
   alert would stall the run at the first `.docm`, so the script will not
   start on `.docm` fixtures until you confirm the setting: at its prompt
   with `--pause-for-review`, or with `--macro-security-confirmed` for a run
   nobody watches.
3. Close any Word document named like a fixture (the script refuses to start
   beside one, because it addresses documents by name). Run:

```sh
chmod +x ./macos-word.sh
./macos-word.sh --fixtures ./fixtures --round-trip --pause-for-review
```

With `--pause-for-review` the script asks, after each open and each reopen,
whether Word reported unreadable content or offered a repair; answer `y` or
`n`. The answers become `repair_prompt` and `round_trip_repair_prompt` in
results.json. A run without it records both as null, because a script cannot
see a repair dialog, so only a watched run can show that a case opened
without one.

Word for Mac is sandboxed, and a file outside its container raises a
grant-access prompt that stalls AppleScript (the 2026-09-26 run stalled there).
The script therefore copies the fixtures into a new `GlassDocx-<timestamp>`
folder inside Word's container
(`~/Library/Containers/com.microsoft.Word/Data/Documents`; `--stage-root`
chooses another), and Word opens and saves only there. Every copy Word saved
is copied out to the results folder and hash-checked, including one Word could
not reopen, and each row of results.json names the staging folder. The first
run asks macOS once whether Terminal may control Microsoft Word; allow it, or
the pre-flight fails. When the script creates the staging folder, macOS may
also ask whether Terminal may access data from other apps; denying it stops
the run before Word opens anything. Record whether that prompt appeared.
On 2026-09-30 a scripted run of 56 cases from an automation host whose
Automation consent was already granted, opened and saved every staged copy
with no AppleEvent timeout, so no grant-access prompt blocked it; nobody
watched, so whether a prompt showed and went away is unobserved. If Word
still asks, grant access to the staging folder and record that in the
observations. The staged copies stay behind; remove
the folder after returning the results.

The script drives Word for Mac through AppleScript: it opens each staged
copy — the script never writes to a source path, closes every document with
`saving no`, and hash-verifies each source before and after, aborting the run
if a source changed — records paragraph/table/comment/revision counts, saves a
copy in the staging folder with `save as` (`format document` for `.docx`,
`format documentME` for `.docm`), reopens it, records the same counts, and
copies it to a new timestamped results folder with its SHA-256 hash. An open
counts only when Word reports the document at the staged path it was asked
to open, with four numeric counts; runs before 2026-09-30 recorded null for
every count (Word's `open` returns no reference) and 0 comments (Word's class
is `Word comment`). Word's revision count left out the tracked changes in
a text box and in notes on 2026-09-30 (it counted 0 for
`nested-textbox-split-tracked.docx` and 2 of the 4 in
`authoring-notes-tracked.docx`). At the
end it quits Word only if no document is left open, so a document of yours
open in Word keeps its unsaved changes.

The pre-flight asks Word for its `build`, which Word itself must answer
within 30 seconds, and records it in every row. It does not trust `version`:
AppleScript reads that from Word's bundle without asking Word, and on
2026-09-29 it answered while every event to Word timed out. A timeout
(-1712) may mean a dialog is waiting: macOS asking whether Terminal (or the
app running the script) may control Microsoft Word, a Word dialog, or another
app's pending prompt. Answer it and re-run. On 2026-09-29 the timeouts also
had no explained cause: macOS answered the script's permission checks in
under 30 ms and logged no Automation request, so answering a dialog may not
be enough. A refusal (-1743) is undone under System Settings > Privacy &
Security > Automation. AppleScript control of Word for Mac has also been a
broken configuration class since v16.70. Either way the script stops with no
evidence rather than producing empty rows.

4. `.docm` files are saved with `format documentME`, the macro-enabled
format in Word's own dictionary
(`/Applications/Microsoft Word.app/Contents/Resources/Word.sdef`, code
0x0231000d, present in 16.113.2). Saving a `.docm` as `format document` would
strip the VBA project under test. The returned copy shows whether the VBA
project survived.
5. Inspect each document and its reopened copy. Record the observations when
   prompted. A repair prompt, lost content, or changed thread/revision is a failure;
   record the exact message. Do not interpret merely opening as round-trip proof.
6. Return the results folder (results.json plus saved DOCX/DOCM copies). Its Word
   version, source hashes, saved hashes and counts let us re-inspect the actual
   Word output with the engine. The original source hashes must match
   source-manifest.json.

| File | Expected observation |
|---|---|
| header-and-images.docx | A small native image above “First-page header test” in a first-page-only header; title and explanatory paragraph followed by a larger native body image. Both images retain their aspect ratio, accessible descriptions, and placement without overlap or repair prompts after save/reopen. |
| lists.docx | Numbered items 1, 2, then 3 after normal text; one visible bullet. |
| exact-selection-tracked.docx | Only “café 🚀” is replaced with “café ✓”, attributed to Forecast analyst; surrounding sentence preserved. Select All Markup in Review to inspect. |
| exact-selection-accepted.docx | “Forecast café ✓ increases by 12%.” with no pending revisions. |
| native-comment-reply.docx | Analyst's “Confirm the forecast period.” has Reviewer's nested reply “Confirmed: the next fiscal year.” |
| native-comment-resolved.docx | Same conversation is resolved; show resolved comments to inspect it. |
| native-comment-reopened.docx | Same conversation is active again, with its reply retained. |
| analyst-native-table.docx | Heading and explanatory paragraph plus a 3×3 table; header Metric/2025/2026, rows Revenue/100/112 and Gross margin/45%/47%. |
| nested-textbox-edited.docx | Text box reads “Edited nested paragraph”; enclosing paragraph and second nested paragraph survive. |
| alternatecontent-textbox-edited.docx | One text box, stored twice as Word stores it (DrawingML and VML), reads Quarterly highlights / Revenue grew in **every region**. / Margins widened in both copies. / Outlook unchanged. Each line appears once; opens without repair; after Save As and reopen the box still reads so. |
| nested-textbox-split.docx | The text box (VML, saved once) reads three lines: “First” / “ nested paragraph” / “Second nested paragraph”. “Outer paragraph before” and “outer paragraph after” still sit either side of the box in the paragraph holding it; “Before the text box” and “After the text box” survive. Opens without repair; after Save As and reopen the box still reads so. |
| nested-textbox-split-tracked.docx | Same three lines in the box, with one tracked insertion by Analyst: the paragraph mark after “First” (Review > All Markup). Opens without repair. Review > Reject All restores one line “First nested paragraph” above “Second nested paragraph”; nothing else changes. |
| sections.docx | Five pages. Pages 1–3 Letter portrait under “First-page header”, “Even-page header”, “Default header”; page 4 A4 landscape under “Even-page header”; page 5 Legal portrait under “Default header” with footer “Section three footer”. Pages 1–4 have no footer. Opens without repair; after Save As and reopen the pages still read so. |
| notes-fields.docx | Contents lists “1. Notes” and “2. Fields”; two footnotes and one endnote; “As stated above, the total is 4,250.”; both title fields read “GlassDocx notes and fields”; “Figure 1: a numbered caption”; “Client: Acme Holdings” in a content control; footer “Page 1 of 1”. The date fields show Word's own date. Opens without repair; after Save As and reopen the notes, fields and control remain. |
| drawings.docx | A red square inline under the first line, a green square floating beside the offset paragraph, a blue square at the top right of the text area; one text box reading Quarterly highlights / Revenue grew in **every region**. / Margins held steady. / Outlook unchanged., each line once; “Area: A=πr²” and a display fraction x = (a+b)/2. Opens without repair; after Save As and reopen the pictures, box and equations remain. |
| scripts-lists.docx | List labels 1. a) i. ii. b) 2.; then 1st, 2nd; One, Two; *, †. The Hebrew and Arabic lines run right to left; the Japanese and Chinese lines show their characters, not boxes. Opens without repair; after Save As and reopen the labels still read so. |
| moves.docx | Review > All Markup shows two paragraphs moved whole, each at both ends: “Opening line, moved down.” first (moved from, by Editor) and again above “Closing plain paragraph.” (moved to); “A paragraph moved down.” third (moved from, by Reviewer) and again after the plain paragraph and a blank line (moved to). Word draws each pair as a move (double lines), not as a deletion and an insertion. Opens without repair; Review > Accept All leaves “GlassDocx moves corpus”, “A plain paragraph between the two ends.”, the blank line, “A paragraph moved down.”, “Opening line, moved down.”, “Closing plain paragraph.”. |
| numbering-formats.docx | Each paragraph “format from start” shows the label GlassDocx reads. ordinal: 1st, 2nd, 20th, 21st, 100th, 101st, 1000th. cardinalText: One, Two, Twenty, Twenty-one, One hundred. ordinalText: First, Second, Twentieth, Twenty-first, One hundredth. chicago: *, †, §§§§§, ******, then 25 §, 26 * and 250 § (wrapping). decimalEnclosedCircle: ①, ②, ⑳. decimalEnclosedParen: ⑴, ⑵, ⒇. decimalFullWidth: ０, １, ２, ２０, ２１, １００, １０１, １０００. hex: 0, 1, 2, 14, 15, 64, 65, 3E8. “cardinalText from 21, en-GB mark” reads Twenty-one. Record what Word shows where GlassDocx warns instead: from 0 for ordinal, cardinalText, ordinalText and chicago; from 101 and 1000 for cardinalText and ordinalText; the enclosed formats from 0 and past 20 (GlassDocx reads them as plain digits, LibreOffice encloses 21 as ㉑); and “cardinalText from 21, de-DE mark” (LibreOffice: Einundzwanzig). Opens without repair; after Save As and reopen the labels still read so. |
| authoring-exercised.docx | The 2026-09-26 Word for Mac run's twelve steps, replayed. Letter landscape, margins 0.5 in top and bottom and 0.75 in left and right. A centered Heading 1 “GlassWork Mac authoring validation”. “Formatting” bold and underlined, and “ Verified.” ending that sentence as a tracked insertion by GlassWork QA (Review > All Markup). “First list item” and “Second list item” numbered 1. and 2. A footnote mark after “Footnote” and an endnote mark after “Footnote and endnote”, reading “This is the native footnote.” and “This is the native endnote.”. “GlassWork” in the last body line links to https://glasswork.app. A 1 × 0.5 in picture, alt text “Native QA picture”, ends the body. Header “GlassWork native validation”; centered footer “Page 1”. Opens without repair; after Save As and reopen all of it remains, with one revision. |
| authoring-split-join.docx | Untracked: “Untracked split: this half stays.” and “This half moves down.” are two paragraphs; “Untracked join: this line takes the next one.” is one. Tracked by Reviewer (Review > All Markup): an inserted paragraph mark after “Tracked split: this half stays.”, and a deleted one between “Tracked join: this line” and “takes the next one too.”. Two revisions. Opens without repair. Review > Accept All leaves the tracked split as two paragraphs and joins “Tracked join: this line takes the next one too.”; Reject All instead restores “Tracked split: this half stays. This half moves down.” as one paragraph and keeps the join's two paragraphs apart. |
| authoring-formatting-tracked.docx | “Italic words” italic and “struck words” struck through, with no revision; “First bullet” and “Second bullet” each bulleted, with no revision. Tracked by Reviewer: “Bold” made bold (a formatting change) and “Centered by review, tracked.” centered (a paragraph formatting change). Two revisions. Opens without repair. Reject All removes the bold and the centering and nothing else; Accept All keeps both. |
| authoring-formatting-accepted.docx | The tracked case after GlassDocx accepted every change: no revisions; “Bold” bold, “Centered by review, tracked.” centered; italic, strike and both bullets unchanged. |
| authoring-formatting-rejected.docx | The tracked case after GlassDocx rejected every change: no revisions; “Bold” not bold, “Centered by review, tracked.” left-aligned; italic, strike and both bullets unchanged. |
| authoring-page-size.docx | Set to Letter landscape, then to A4 portrait. Layout > Size reads A4 (21 × 29.7 cm), portrait, with 2 cm margins on all four sides; nothing of the landscape step remains. Opens without repair; after Save As and reopen the page still reads so. |
| authoring-replace-image.docx | “The picture below was replaced.” above exactly one picture, 2 × 1 in, alt text “Replacement picture test pattern”; the original picture (3 × 1.5 in, “Original picture, replaced”) shows nowhere. The package still holds the original's image part, unreferenced; the returned copy shows whether Word's save drops it. Opens without repair; after Save As and reopen one picture remains. |
| authoring-header-replaced.docx | Header set twice: it reads “Final header, page 1”, right-aligned, and “Draft header, replaced” appears nowhere. Opens without repair; after Save As and reopen the header still reads so. |
| authoring-line-breaks.docx | Shift+Enter as the reader saves it. “Line one.” and “Line two.” sit on two lines of one paragraph (Show ¶ draws a line-break mark after “Line one.”); “Tracked line one.” and “Tracked line two.” likewise, the line break an insertion by Reviewer. One revision. Opens without repair. Reject All puts “Tracked line one.Tracked line two.” back on one line. |
| authoring-run-formatting.docx | “Georgia 14 pt red” in Georgia, 14 pt and red (Home > Font reads Georgia and 14 with that text selected); “highlighted” highlighted yellow; the “2” of “H2O” subscript and the “2” of “mc2” superscript; none of these is a revision. Tracked by Reviewer: “Resized” made 18 pt (a formatting change). One revision. Opens without repair. Reject All returns “Resized” to the size of the rest of its line; Accept All keeps 18 pt. |
| authoring-paragraph-layout.docx | Paragraph > Indents and Spacing shows, per paragraph: “Indented half an inch…” Left 0.5", Right 0.5", Special Hanging by 0.25"; “Twelve points before…” Before 12 pt, After 6 pt, Line spacing Multiple at 1.5; “Exactly 18 pt lines.” Exactly 18 pt; “At least 14 pt lines…” At least 14 pt, and Line and Page Breaks has Keep with next on; “Starts a new page…” starts page 2 (Page break before and Keep lines together on). None of these is a revision. Tracked by Reviewer: “Indented by review, tracked.” indented 1" (a formatting change). One revision. Opens without repair. Reject All returns it to the margin; Accept All keeps 1". |
| authoring-list-levels.docx | Two lists after the title. Bullets: “Bullet at the top level” •; “Bullet one level in” o, 0.5" further in (Word's list level 2); “Bullet two levels in” ▪, another 0.5" in (level 3); “Bullet back at the top” •; “Bullet with its own two-inch indent, moved in” o (level 2) with its text 2" from the margin, not level 2's 1": its own indent outlasts the level change. “Plain paragraph between the lists.” is in no list. Numbers: “Numbered one” 1.; “Numbered one a” a. (level 2); “Numbered one b, moved in by review” i. (level 3); “Numbered two” 2.; “Numbered two a” a. (level 2). Home > Multilevel List > Change List Level shows each item's level. None of these is a revision except one: tracked by Reviewer, “Numbered one b, moved in by review” moved from level 2 to level 3 (a formatting change). One revision. Opens without repair. Reject All draws it as b. at level 2; Accept All keeps i. at level 3. With the caret at the start of “Bullet one level in”, Tab moves it to level 3 and Shift+Tab back, drawing the same bullets. With the caret at the start of “Bullet with its own two-inch indent, moved in”, Tab moves it to level 3 (▪): record whether Word leaves its text at 2" (the indent kept) or moves it to level 3's 1.5" (the indent dropped). |
| authoring-table-rows.docx | One table after the title and a line of text, its columns 2", 1.5" and 1.5" wide (Table Properties > Column). Row 1 “Metric / 2025 / 2026” repeats as a header row (Table Properties > Row > Repeat as header row); no other row does. Rows: “Revenue / 100 / 112”; an empty row (not a revision); “Costs / 60 / 65”, deleted by Reviewer (a tracked row deletion, struck through); an empty row inserted by Reviewer (a tracked row insertion); “Gross margin / 45% / 47%”. Two revisions. Opens without repair. Reject All leaves five rows: Metric, Revenue, the empty row, Costs, Gross margin. Accept All leaves five rows: Metric, Revenue, two empty rows, Gross margin. |
| authoring-table-columns.docx | One table after the title and a line of text, its columns 2.5", 1.25" and 1.25" wide (7200 twips in all). Row 1 repeats as a header row and reads “Metric” and “2026” as two lines in its first cell, then two empty cells. Column 1 of rows 2 and 3 is one cell reading “Revenue” and “Costs” (merged down: Table > Merge Cells); beside it “112” and “65”, then an empty cell each. Row 4: “Gross margin”, then one cell across the last two columns reading “47%”. No revisions. Opens without repair; no “2025”, “100”, “60” or “45%” anywhere (that column was deleted). |
| authoring-image-properties.docx | The corpus drawings (drawings.docx) after four edits by picture. The red square under the first line is 1 × 0.5 in with alt text “Red square, resized” (right-click > Edit Alt Text). Beside “Offset picture: this paragraph anchors a picture placed by offset.” (text unchanged) a replacement test pattern stands where the green square was: 1.5 × 0.75 in, alt text “Replacement beside text”, still wrapped square, at 1" right of the column and 0.5" above the paragraph (Layout Options > See more > Position: Absolute position 1" to the right of Column, −0.5" below Paragraph). The blue square is 0.5 × 0.5 in at −0.25" to the right of Margin and 0" below Margin (no longer aligned), alt text “Blue square, moved”. The text box and both equations are unchanged. No revision. Opens without repair; after Save As and reopen the pictures still read so. |
| authoring-header-logo.docx | Page 1 has a first-page header: a 1.5 × 0.75 in test pattern with alt text “New logo, larger” above “Fund name”; the original 1 × 0.5 in logo (“Old logo”) shows nowhere. The body reads “GlassDocx header logo” and “The first-page logo was replaced, then resized.” The package still holds the old logo's image part, unreferenced. Opens without repair; after Save As and reopen the header still reads so. |
| authoring-replace-all.docx | The corpus report after two Replace All steps. Tracked by Editor, “Numbered” became “Ordered” in both numbered items: each reads “Numbered” struck through, then “Ordered” inserted, both by Editor (Review > All Markup). Then, untracked, “Bulleted” became “Dotted”: the three bullets read “Dotted alpha”, “Dotted beta” and “Dotted gamma”, not revisions. The corpus's own change by Reviewer (“the original figure” deleted, “the revised figure” inserted) is unchanged, and the header still reads “GlassDocx corpus — header”. Six revisions: four by Editor, two by Reviewer. Opens without repair. Rejecting Editor's four (Review > Show Markup > Specific People > Editor, then Reject All Changes Shown) leaves “Numbered one” and “Numbered two”; accepting them leaves “Ordered one” and “Ordered two”. |
| authoring-replace-all-textbox.docx | The twice-saved text box (alternatecontent-textbox.docx) after an untracked Replace All of “Revenue” with “Sales”: the box reads Quarterly highlights / Sales grew in **every region**. / Margins held steady. / Outlook unchanged. Each line appears once; no “Revenue” anywhere (Find). No revision. Opens without repair; after Save As and reopen the box still reads so. |
| authoring-header-variants.docx | Forty filler paragraphs over several pages. Page 1 has no header and no footer (Insert > Header shows “Different First Page” checked; the first-page header is one empty paragraph, the first-page footer is not defined). Odd pages from page 3 show “Default header”, even pages “Even-page header” (“Different Odd & Even Pages” checked) and no footer on even pages. Odd pages from page 3 show the centred footer “Confidential” above “Page N of M” with live PAGE and NUMPAGES fields (update fields to see the numbers). Opens without repair; after Save As and reopen the same. |
| authoring-header-sections.docx | The sections corpus (sections.docx) after two edits by section. Section 2 (A4 landscape) has its own default header “Section two header” (not linked to previous) and section 3 (Legal), linked to previous, shows it too; section 1 keeps “Default header”, “First-page header” and “Even-page header”, and even pages in sections 2 and 3 show section 1's “Even-page header”. Section 3's own footer reads “Appendix, page N of M” with live PAGE and NUMPAGES fields. Opens without repair; after Save As and reopen the same. |
| authoring-header-logo-lines.docx | The letterhead corpus (letterhead.docx) after its header text became “Acme Holdings” and “Est. 1901” under the logo, then the logo became a 1 × 0.5 in test pattern with alt text “Acme logo”. The footer keeps its line and two-cell table. The old one-pixel logo shows nowhere. Opens without repair; after Save As and reopen the same. |
| authoring-header-popover.docx | The sections corpus (sections.docx) after the two edits GlassWork's Header popover sends for section 2's first page. Section 2 (A4 landscape, one page) now has a different first page with its own first-page header: a 1.25 × 0.625 in test-pattern logo (alt text “Crest”) above “Board pack” and “Page N of M” with live PAGE and NUMPAGES fields; its first page shows no footer. Section 3 (Legal), linked to previous, takes that first-page header but has no different first page, so it shows “Default header”. Section 1 keeps “Default header”, “First-page header” and “Even-page header”. Opens without repair; after Save As and reopen the same. |
| authoring-breaks.docx | Title “GlassDocx breaks”, then four paragraphs. “Page one ends here.” ends page 1 and “Page two starts with this sentence.” starts page 2 (a page break inside the paragraph; Show ¶ shows “Page Break”). “Left column text.” and “Right column text.” are one paragraph with a column break between them; the section has one column, so Word moves the text after it to the next page. A next-page section break then starts section 2 on a new landscape page (“Section two is landscape.”); section 1 stays Letter portrait. A continuous section break (Show ¶ shows “Section Break (Continuous)”) starts section 3 (“Section three follows on the same page.”) on the same landscape page. Opens without repair; after Save As and reopen the same. |
| authoring-break-tracked.docx | Title “GlassDocx tracked break”, then “Before the break.” ending page 1 and “After the break.” starting page 2. The page break is a tracked insertion by “Break reviewer” (Review > Reviewing Pane lists one insertion); rejecting it puts both sentences on one page, accepting it keeps the break untracked. Opens without repair; after Save As and reopen the same. |
| authoring-section-break-headers.docx | The sections corpus (sections.docx) after an odd-page section break inside “Section one, page two”: “Section one, pag” ends section 1 on page 2 and “e two: an even page…” starts section 2 on page 3, the next odd page. Section 2 is Letter portrait with a different first page, like section 1: page 3 shows “First-page header”, page 4 (“Section one, page three”) “Even-page header”. Every section after section 1 shows “Same as Previous” in its headers. Section 3 (A4 landscape) shows “Default header”; section 4 (Legal) keeps its own footer. Opens without repair; after Save As and reopen the same. |
| authoring-fields.docx | The report corpus (report.docx) with three fields, each in a paragraph of its own. “Figure 1: quarterly figures” ends in a DATE field (`MMMM d, yyyy`) whose saved result is “January 1, 2000”: Word shows today's date there instead, because it updates DATE fields (Option+F9 shows the code). “Image above is a one-pixel PNG part.” starts with a REF field to the “terms” bookmark reading “Bookmarked terms paragraph.”. “Closing paragraph on page two…” starts with a DOCPROPERTY Title field reading “GlassDocx conformance report”. Opens without repair; after Save As and reopen the same, with today's date in the DATE field. |
| authoring-field-tracked.docx | “Prepared by Field author.”: the DOCPROPERTY Author field (the document's author, “Field author”) is a tracked insertion by “Field reviewer” (Review > Reviewing Pane lists one insertion). Rejecting it leaves “Prepared by .”; accepting it keeps the field, untracked. Opens without repair; after Save As and reopen the same. |
| authoring-pictures-tracked.docx | Title “GlassDocx tracked pictures”, “Before the pictures.”, a new picture (alt text “Inserted picture, tracked”) in a paragraph of its own, “After the pictures.”, then the original picture (“Original picture, changed tracked”) changed for a replacement (“Replacement picture, tracked”). Review > Reviewing Pane lists three changes by “Picture reviewer”: the inserted picture with its paragraph, the old picture deleted and the new one inserted. Accept All keeps the new and replacement pictures; Reject All leaves only the original picture and no empty paragraph. Opens without repair; after Save As and reopen the same. |
| authoring-table-tracked.docx | Title “GlassDocx tracked table”, “Before the table.”, a three-row, two-column table (Metric/2026, Revenue/112, Margin/empty; the first row a repeating header, 2.5 in and 1.25 in columns) tracked as inserted by “Table reviewer”, then “After the table.”. Review > Reviewing Pane lists the insertion; Accept All keeps the table; Reject All removes it and leaves the two sentences adjacent. Opens without repair; after Save As and reopen the same. |
| authoring-table-deleted-tracked.docx | Title “GlassDocx tracked table deletion”, “Before the table.”, a two-row, two-column table (Metric/2026, Revenue/112; the first row a repeating header, 2.5 in and 1.25 in columns) deleted by “Table reviewer” (each row a tracked row deletion, struck through), then “After the table.”. Review > Reviewing Pane lists the deletion; Accept All removes the table and leaves the two sentences adjacent; Reject All keeps it, untracked. Opens without repair; after Save As and reopen the same. |
| authoring-notes-tracked.docx | Title “GlassDocx tracked notes”, then “The first claim needs a source.” with footnote 1 (“Tracked source.”), “The second claim has one already.” with footnote 2 (“Existing source.”, untracked) and “The closing line cites a book.” with endnote i (“Tracked endnote.”). Review > Reviewing Pane lists the two tracked references and the two notes' text by “Note reviewer”. Accept All keeps all three notes; Reject All removes the tracked footnote and the endnote and numbers the existing footnote 1. Opens without repair; after Save As and reopen the same. |
| authoring-span.docx | Title “GlassDocx typing across paragraphs”, then “Alpha xparagraph text.” centred with 12 pt after (typing “x” over a selection from after “Alpha ” to after “Charlie ” joined three paragraphs; “Bravo paragraph text.” is gone) and “Delta paragraph text.”. Opens without repair; after Save As and reopen the same. |
| authoring-span-tracked.docx | The same edit tracked by “GlassWork QA”: “Alpha paragraph text.”, “Bravo paragraph text.”, “Charlie xparagraph text.” and “Delta paragraph text.”, with “paragraph text.” of Alpha, all of Bravo and “Charlie ” struck through and “x” underlined as an insertion; Charlie's paragraph shows centred with a formatting change (it was right-aligned and indented 0.5 in). Accept All leaves “Alpha xparagraph text.” centred and “Delta paragraph text.”; Reject All restores the four paragraphs, Charlie right-aligned and indented. Opens without repair; after Save As and reopen the same. |
| authoring-note-mark-typing.docx | The corpus report after typing beside a footnote mark and into the header. “Footnoted claim.! More.”: the “!” sits before footnote mark 1 and “ More.” after it, both plain text (no revision); footnote 1 still reads “Source: the GlassDocx corpus generator.” and clicking its mark goes to it. The header on both pages reads “GlassDocx corpus — header draft”. Opens without repair; after Save As and reopen the same. |
| authoring-picture-typing.docx | The corpus drawings after typing beside the inline picture that was its paragraph's only content: “Caption: ”, then the 0.5 × 0.5 in red square, then “ (figure)”, on one line; the picture keeps its size. Opens without repair; after Save As and reopen the same. |
| authoring-formatted-paste.docx | Title “GlassDocx formatted paste”, then “Alpha bold plain italic underlined struck paragraph text.” in dark blue 14 pt: “bold” bold, “italic” italic, “underlined” underlined and “struck” struck through, every other word plain; “Bravo paragraph text.” below it unchanged. Opens without repair; after Save As and reopen the same. |
| authoring-formatted-paste-tracked.docx | The same paste tracked by “GlassWork QA”: “bold plain italic underlined struck ” underlined as one insertion by “GlassWork QA” (Review > Reviewing Pane lists one insertion), each word keeping its format and the dark blue 14 pt. Accept All leaves the untracked paragraph above; Reject All leaves “Alpha paragraph text.”. Opens without repair; after Save As and reopen the same. |
| authoring-legal-controls.docx | Title “GlassDocx legal controls”, then “Alpha” followed by three control characters (U+0085, U+0092, U+007F) and “ paragraph text.”, and “Bravo paragraph text.” unedited. XML 1.0 holds all three, and LibreOffice 26.8 reads them back. Opens without repair; note what Word draws for each control character, before and after Save As and reopen. (A carriage return is refused since contract version 21: Word for Mac showed and saved it as a space.) |
| letterhead.docx | Generated corpus fixture, unchanged: a one-pixel logo above “Acme Holdings” in the header; “Acme Holdings”, then a two-cell table (“1 Main Street, Springfield”, “Confidential”), then an empty paragraph in the footer. Opens without repair. |
| native-macro-original.docm | Licensed upstream Word macro document opens without repair. Macros remain disabled. |
| native-macro-edited.docm | Body starts “Retained VBA project, edited body.”; remains DOCM through save/reopen. Macros remain disabled. |

The macro fixture is unmodified Apache POI source material; its license, notice,
source URL, immutable revision, original hash and static inspection notes are in
apache-poi-provenance. The edited copy retains the exact VBA project and wiring
before Word opens it. Native Word may normalize other package details on save;
we will inspect the saved result rather than requiring whole-file hash equality.

The current creation cases use modern Word compatibility mode 15. The comment
cases contain native reply anchors and consistent resolved/reopened state for
the whole thread. Bundles before v2 predate these interoperability fixes, and
v2 (2026-09-18) lacks the three text-box cases added on 2026-09-28. v3
(2026-09-28) adds the nine `authoring-*` cases: the authoring operations the
2026-09-26 Word for Mac run did not cover (split and join, italic, strike,
bullets, tracked formatting, page size, picture replacement, a replaced
header, Shift+Enter's line break) and a replay of that run. v4 (2026-09-30)
adds a case for every authoring operation built since: run formatting,
paragraph layout, list levels, table rows, columns and merges, tracked table
insertion and deletion, picture properties, rich headers and footers, breaks
and page setup per section, fields, tracked pictures and notes, Replace All,
typing across paragraphs and beside note marks and pictures, and formatted
paste. Each passed the engine's own verification when generated; generating
a bundle is not a Word pass. Return results against this bundle's own `source-manifest.json`.
