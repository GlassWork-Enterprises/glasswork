# GlassSlides native PowerPoint validation — macOS and Windows

> Status: **NOT RUN.** The bundle below is generated and engine-verified
> (each output is reopened and its transaction independently replayed by the
> core), but no copy has been opened in PowerPoint yet. Nothing in this
> document certifies PowerPoint behavior. Do not claim native rendering
> fidelity until every check below is recorded with a real result.
> PowerPoint is not installed on the validation Mac, and Windows validation
> is out of scope for this build.

## The bundle

`native-powerpoint/bundle/` holds engine-verified outputs and the untouched
sources they came from. Each `source-manifest.json` entry gives a file's
name, SHA-256 and `expected`: what PowerPoint should show, word for word as
the table below gives it. An edited file also carries `edit`: the bundle
file it was edited from (`base`) and each transaction's preservation
report, in order, which `scripts/interop-check.py` checks against the two
packages.

Regenerate it from `packages/glassslides`, or write it to another directory:

```sh
cargo run --locked -p glassslides-core --example native_bundle [-- DIRECTORY]
```

`test:bundle_is_current` rebuilds every file in memory and fails when a
committed file or the manifest differs from what today's engine writes, or
when the directory holds a file the example does not write. It runs in
`glassslides-sdk.yml`, so an edit that changes a bundled output's bytes
regenerates the bundle in the same change.
`test:every_bundle_file_has_its_doc_row_and_checklist_rows` fails when this
table's text differs from a file's `expected`, or when a file lacks its
macOS or Windows checklist row.

| File | What PowerPoint should show |
|---|---|
| `source-report.pptx` | The untouched source deck: title/body text, rounded shape, embedded PNG, a two-by-two table, hyperlink, speaker notes. No repair prompt. |
| `source-reordered.pptx` | Same content with presentation order reversed from ZIP order. Slides appear in presentation order. |
| `source-template.pptx` | The creation template (`glassslides-core/assets/template.pptx`): a 16:9 slide. Every layout's title, body, date, footer and slide-number placeholder sits on the slide (View > Slide Master). |
| `edited-text.pptx` | Slide 1 title reads “Native validation title”; first paragraph/run formatting kept. |
| `edited-font-size.pptx` | Slide 1 title is 32.25 pt; text, other formatting and slide objects are unchanged. |
| `edited-geometry.pptx` | Slide 1 title shifted right/down; no overlap repair. |
| `edited-notes.pptx` | Slide 1 speaker notes read “Native validation note. Review in PowerPoint.” |
| `edited-layout.pptx` | Slide 1 bound to the deck's first layout; placeholders intact. |
| `edited-delete-shape.pptx` | Slide 1 without the blue rounded rectangle “Retained geometry”; its title, bullets and picture are unchanged, and so is slide 2. No repair prompt. |
| `edited-replacement.pptx` | Slide 1's first bullet reads “Revenue increased 15%” where it read “Revenue increased 12%”, in the same formatting; everything else is unchanged. No repair prompt. |
| `edited-delete-slide.pptx` | One slide, “Table and link”, with its note “Second note”. The deleted slide's picture stays in the package, unreferenced; record whether PowerPoint drops it on save. |
| `edited-move-slide.pptx` | “Table and link” is slide 1 and “Quarterly results — actual source” slide 2; each keeps its notes. |
| `edited-insert-slide.pptx` | Three slides; slide 2 is a new Title Only slide titled “Appendix” with the note “Appendix notes”. Its title box comes from the deck's master. |
| `edited-duplicate-slide.pptx` | Three slides; slides 1 and 2 are both “Quarterly results — actual source” with the same text, picture and note. Editing one leaves the other. |
| `created.pptx` | Born-native 16:9 deck: title, two bullets, speaker note. A new slide from any layout places its placeholders on the slide. |
| `created-insert-slide.pptx` | `created.pptx` plus a Title and Content slide 2, “Inserted slide”, with two bullets and the note “Inserted by the GlassSlides core.”; both placeholders sit on the slide. |
| `created-layout-remap.pptx` | `created.pptx` plus slide 2, “Section slide”, inserted from Section Header and then bound to Title Only. Its body, which Title Only has no slot for, stays in the Section Header body box (56.9, 171.7 pt; 612 × 88.6 pt); its title sits in the master's title box. No repair prompt. |
| `created-reset-slide.pptx` | `created.pptx` with slide 1's title and body reset: both follow the master's boxes; the body now starts at 94.5 pt. Text and bullets unchanged. Record whether Home > Reset in PowerPoint leaves it the same. |
| `created-notes-added.pptx` | `created.pptx` plus a Section Header slide 2, “Section slide”, inserted without notes; `set_notes` then gave it a notes page with the note “Notes added to a slide that had none.” View > Notes Page shows the slide image and the note. |
| `source-report-no-notes.pptx` | `source-report.pptx` without any notes pages, notes master or the master's theme: two slides, no speaker notes. The source for the next file. |
| `edited-notes-master-added.pptx` | `source-report-no-notes.pptx` given GlassSlides' default notes master: slide 1's note reads “Final notes under the template notes master.” and slide 2's “Second slide notes.” View > Notes Master opens without a repair prompt; its slide image box is 16:9. |
| `edited-insert-objects.pptx` | Slide 1 gains, on top: a text box at 80, 300 pt reading “Source: company filings” in 14 pt with no fill or outline; a #1F4E79 rectangle “Rect”, a rounded rectangle “Round” in the theme's accent 1 (#4F81BD) and a #00B050 oval “Oval”, each 90 × 60 pt at y 290 with centred text and no outline. Everything else is unchanged. No repair prompt. |
| `created-insert-objects.pptx` | `created.pptx` with a text box “Created-deck note” at 60, 340 pt in the deck's default size, and a rectangle “Theme accent” in the accent 1 colour at 480, 300 pt. No repair prompt. |
| `edited-insert-image.pptx` | Slide 1 gains a picture, red on its left half and green on its right, at 400, 200 pt, 160 × 80; the blue rounded rectangle “Retained geometry” is drawn in front of it. Its alt text (Format Picture > Alt Text) reads “Red and green halves”. Slide 2 gains a purple 120 × 120 pt square picture in the middle of the slide, alt text “Purple square”. No repair prompt. |
| `created-insert-image.pptx` | `created.pptx` with a red-and-green picture, 180 × 90 pt, in the middle of the slide, alt text “Natural-size halves”. No repair prompt. |
| `edited-text-format.pptx` | Slide 1: both body bullets are bold, italic, dark red (#C00000) and centred; the title is dark blue (#1F4E79) and right-aligned, not bold; “Retained geometry” in the blue rounded rectangle is bold and yellow (#FFFF00). Slide 2: “Source link” is italic, centred and green (#00B050), not the theme’s hyperlink colour, and still opens https://example.com/report. No repair prompt. |
| `created-text-format.pptx` | `created.pptx` with the title bold, italic, purple (#7030A0) and left-aligned, and both body bullets justified (each one line, so they sit at the left). No repair prompt. |
| `edited-table-cells.pptx` | Slide 2's table reads “Metric” over “FY26” (two paragraphs in one cell) in its top-left cell and “125” where it read “120”; “Value” and “Revenue” are unchanged, and the table keeps its style, two columns and two rows (PowerPoint may grow the first row to fit its two lines). No repair prompt. |
| `edited-insert-table.pptx` | Slide 1 gains, on top, a three-column table at 72, 200 pt, 432 × 90 pt: “Metric, Q3, Q4” / “Revenue, 120, 125” / “Margin, 41%, 43%”, each column 144 pt and each row 30 pt. Table Design shows Medium Style 2 - Accent 1 with Header Row and Banded Rows ticked: a blue header row with white text over light banded rows. Everything else is unchanged. No repair prompt. |
| `created-insert-table.pptx` | `created.pptx` with a three-column, two-row table at 72, 250 pt, 576 × 58.4 pt: “North, 12, 14” / “South, 9, 11”. Table Design shows Medium Style 2 - Accent 1 with Banded Rows ticked and Header Row not ticked: no blue header row. No repair prompt. |
| `edited-insert-chart.pptx` | Slide 1 gains, on top, a group “Chart 6” at 60, 150 pt, 420 × 230 pt: a column chart titled “Revenue by region”, blue FY24 and red FY25 bars for North, South, East and West (West's FY25 bar below the zero line), gridlines, value labels from -$50 to $150 and a legend. It is shapes, not a chart: selecting it selects a group, and Chart Design and Edit Data do not appear. Record whether PowerPoint keeps the group's tag (File > Save As, then reopen in GlassSlides: the object still reads as a chart). No repair prompt. |
| `created-update-chart.pptx` | `created.pptx` with a pie chart “Share” at 160, 150 pt, 400 × 240 pt, redrawn by `update_chart_data`: North 20%, South 30%, East 50%, clockwise from twelve o'clock, with a legend. No repair prompt. |
| `edited-assertions.pptx` | `report.pptx` unchanged on every slide: its three deck assertions (text fits, an 18 pt safe margin on slide 1, titles present) live in a new presentation tags part `ppt/tags/tag1.xml` that no slide names, so nothing shows in PowerPoint. Record whether PowerPoint keeps the tag on save (File > Save As, then reopen in GlassSlides: Review > Checks still lists the three). LibreOffice drops it. No repair prompt. |
| `source-macro-wired.pptm` | A macro-enabled presentation, one slide titled “Macro wiring”, from the breadth corpus: its `ppt/vbaProject.bin` is inert text standing in for a VBA project, not VBA. Record exactly what PowerPoint says about the macros and the project (a damaged-project message names the synthetic payload, not GlassSlides), and whether Save As > PowerPoint Macro-Enabled Presentation keeps the project part. |
| `edited-macro-wired.pptm` | `source-macro-wired.pptm` with its title reading “Macro wiring kept”; the macro-enabled content type, the `vbaProject` relationship and the project part are the source's, byte for byte. PowerPoint should treat its macros exactly as it treats the source's, with no repair prompt the source does not also give. |
| `source-comments-legacy.pptx` | One slide, “Legacy comments”, with one legacy comment: Ada Reviewer's “Check the quarter totals.” and Bo Editor's reply “Totals checked against the model.” The comments pane shows that thread, as GlassSlides reads it. Record whether PowerPoint offers to convert it to a modern comment. No repair prompt. |
| `source-comments-modern.pptx` | One slide, “Modern comments”, with two modern comments: Ada Reviewer's “Check the quarter totals.” on the slide, with Bo Editor's reply “Totals checked against the model.”, and Bo Editor's resolved “Shorten the title.” on the title. The comments pane shows both, the second resolved, as GlassSlides reads them; no other reader here reads modern comments, so this is the first independent check. No repair prompt. |

Comments are read-only: GlassSlides reads legacy and modern comments and
writes none, so the bundle carries the two comment sources, not edits. No
independent reader here reads the modern format (LibreOffice ignores it), so
PowerPoint's agreement with GlassSlides' reading of a modern comment deck is
unverified until the `source-comments-modern.pptx` row runs.

## Running it on a Mac

From `packages/glassslides`, pack a freshly generated bundle, the runner and
this document (as `README.md`) into a new ZIP. It refuses an existing path
and checks every file against the manifest and this table:

```sh
python3 scripts/native-powerpoint-bundle.py ~/GlassSlides-macOS-PowerPoint.zip --platform macos
```

`--platform windows` is reserved: there is no Windows runner yet. On a Mac
with PowerPoint, unzip it and run:

```sh
./macos-powerpoint.sh --bundle ./bundle --pause-for-review --round-trip
```

The runner (`scripts/macos-powerpoint.sh`):

- writes nothing until its preflight passes: every manifest file present with
  its SHA-256 and no unlisted deck beside them,
  `/Applications/Microsoft PowerPoint.app` present and answering AppleScript,
  and a results directory that does not exist yet. Without PowerPoint it
  stops there.
- tells you how to set PowerPoint's macro security first: with
  `--pause-for-review`, Disable all macros with notification, so PowerPoint
  says what it does with each `.pptm`'s macros; unattended, Disable all
  macros without notification, so no macro dialog blocks the run.
- opens each file and counts its slides. A repair prompt or macro dialog
  holds the open until you answer it: 120 s unattended, 600 s with
  `--pause-for-review`, so copy its exact text before you answer. Past that
  the open fails and the row records the timeout.
- with `--pause-for-review`, prints each file's expected observation and any
  error, and records what you type, even when the open failed.
- with `--round-trip`, saves each `.pptx` into the results directory and
  reopens the copy; with `--pause-for-review` it asks what PowerPoint changed
  on save while the copy is open. Save each `.pptm` by hand (File > Save As >
  PowerPoint Macro-Enabled Presentation) when it asks: a `.pptx` save would
  drop the project under test.
- never writes to the bundle: it closes every presentation without saving
  and re-hashes each source after handling it, stopping if a byte changed.
- writes `results.json` in the results directory, one row per file:
  PowerPoint's version and build (from its `Info.plist`), the macOS version,
  source and saved-copy SHA-256, slide counts, `expected`,
  `operator_observations` and `round_trip_observations` (each null until
  you type one) and any `error`.

A row is not a pass. It holds what the script measured and what you typed;
the checklist below changes only after you compare each observation with
`expected`. The runner's AppleScript has never run against PowerPoint: a
term a PowerPoint build rejects becomes that row's `error`, to fix before the
evidence counts.

## Procedure (each machine)

1. Copy the bundle folder to the Mac or Windows machine. On a Mac the runner
   verifies every file against `source-manifest.json` (SHA-256) before
   opening anything; elsewhere, check the hashes by hand first.
2. Open each file in PowerPoint (current Microsoft 365 build; record the
   exact version/build). Opening must not produce a repair prompt. A repair
   prompt is a failure — record the exact message.
3. For each file, confirm the expected observation in the table and that
   untouched content (images, table, hyperlink, notes, other slides) is
   intact.
4. Save a copy of each file from PowerPoint into the results folder, never
   over the source (the runner's `--round-trip` does this on a Mac). Record
   whether PowerPoint normalized anything on save.
5. Return the results folder with the saved copies and a filled checklist.

## Checklist

- [ ] macOS PowerPoint (version/build: ___): all files open, no repair — NOT RUN
- [ ] macOS: `source-report.pptx` observation confirmed — NOT RUN
- [ ] macOS: `source-reordered.pptx` observation confirmed — NOT RUN
- [ ] macOS: `source-template.pptx` observation confirmed — NOT RUN
- [ ] macOS: `edited-text.pptx` observation confirmed — NOT RUN
- [ ] macOS: `edited-font-size.pptx` observation confirmed — NOT RUN
- [ ] macOS: `edited-geometry.pptx` observation confirmed — NOT RUN
- [ ] macOS: `edited-notes.pptx` observation confirmed — NOT RUN
- [ ] macOS: `edited-layout.pptx` observation confirmed — NOT RUN
- [ ] macOS: `edited-delete-shape.pptx` observation confirmed — NOT RUN
- [ ] macOS: `edited-replacement.pptx` observation confirmed — NOT RUN
- [ ] macOS: `edited-delete-slide.pptx` observation confirmed — NOT RUN
- [ ] macOS: `edited-move-slide.pptx` observation confirmed — NOT RUN
- [ ] macOS: `edited-insert-slide.pptx` observation confirmed — NOT RUN
- [ ] macOS: `edited-duplicate-slide.pptx` observation confirmed — NOT RUN
- [ ] macOS: `created.pptx` observation confirmed — NOT RUN
- [ ] macOS: `created-insert-slide.pptx` observation confirmed — NOT RUN
- [ ] macOS: `created-layout-remap.pptx` observation confirmed — NOT RUN
- [ ] macOS: `created-reset-slide.pptx` observation confirmed — NOT RUN
- [ ] macOS: `created-notes-added.pptx` observation confirmed — NOT RUN
- [ ] macOS: `source-report-no-notes.pptx` observation confirmed — NOT RUN
- [ ] macOS: `edited-notes-master-added.pptx` observation confirmed — NOT RUN
- [ ] macOS: `edited-insert-objects.pptx` observation confirmed — NOT RUN
- [ ] macOS: `created-insert-objects.pptx` observation confirmed — NOT RUN
- [ ] macOS: `edited-insert-image.pptx` observation confirmed — NOT RUN
- [ ] macOS: `created-insert-image.pptx` observation confirmed — NOT RUN
- [ ] macOS: `edited-text-format.pptx` observation confirmed — NOT RUN
- [ ] macOS: `created-text-format.pptx` observation confirmed — NOT RUN
- [ ] macOS: `edited-table-cells.pptx` observation confirmed — NOT RUN
- [ ] macOS: `edited-insert-table.pptx` observation confirmed — NOT RUN
- [ ] macOS: `created-insert-table.pptx` observation confirmed — NOT RUN
- [ ] macOS: `edited-insert-chart.pptx` observation confirmed, tag kept on save — NOT RUN
- [ ] macOS: `created-update-chart.pptx` observation confirmed — NOT RUN
- [ ] macOS: `edited-assertions.pptx` observation confirmed, tag kept on save — NOT RUN
- [ ] macOS: `source-macro-wired.pptm` observation confirmed, project kept on save — NOT RUN
- [ ] macOS: `edited-macro-wired.pptm` observation confirmed — NOT RUN
- [ ] macOS: `source-comments-legacy.pptx` observation confirmed — NOT RUN
- [ ] macOS: `source-comments-modern.pptx` observation confirmed — NOT RUN
- [ ] macOS: PowerPoint-saved copies returned — NOT RUN
- [ ] Windows PowerPoint (version/build: ___): all files open, no repair — NOT RUN
- [ ] Windows: `source-report.pptx` observation confirmed — NOT RUN
- [ ] Windows: `source-reordered.pptx` observation confirmed — NOT RUN
- [ ] Windows: `source-template.pptx` observation confirmed — NOT RUN
- [ ] Windows: `edited-text.pptx` observation confirmed — NOT RUN
- [ ] Windows: `edited-font-size.pptx` observation confirmed — NOT RUN
- [ ] Windows: `edited-geometry.pptx` observation confirmed — NOT RUN
- [ ] Windows: `edited-notes.pptx` observation confirmed — NOT RUN
- [ ] Windows: `edited-layout.pptx` observation confirmed — NOT RUN
- [ ] Windows: `edited-delete-shape.pptx` observation confirmed — NOT RUN
- [ ] Windows: `edited-replacement.pptx` observation confirmed — NOT RUN
- [ ] Windows: `edited-delete-slide.pptx` observation confirmed — NOT RUN
- [ ] Windows: `edited-move-slide.pptx` observation confirmed — NOT RUN
- [ ] Windows: `edited-insert-slide.pptx` observation confirmed — NOT RUN
- [ ] Windows: `edited-duplicate-slide.pptx` observation confirmed — NOT RUN
- [ ] Windows: `created.pptx` observation confirmed — NOT RUN
- [ ] Windows: `created-insert-slide.pptx` observation confirmed — NOT RUN
- [ ] Windows: `created-layout-remap.pptx` observation confirmed — NOT RUN
- [ ] Windows: `created-reset-slide.pptx` observation confirmed — NOT RUN
- [ ] Windows: `created-notes-added.pptx` observation confirmed — NOT RUN
- [ ] Windows: `source-report-no-notes.pptx` observation confirmed — NOT RUN
- [ ] Windows: `edited-notes-master-added.pptx` observation confirmed — NOT RUN
- [ ] Windows: `edited-insert-objects.pptx` observation confirmed — NOT RUN
- [ ] Windows: `created-insert-objects.pptx` observation confirmed — NOT RUN
- [ ] Windows: `edited-insert-image.pptx` observation confirmed — NOT RUN
- [ ] Windows: `created-insert-image.pptx` observation confirmed — NOT RUN
- [ ] Windows: `edited-text-format.pptx` observation confirmed — NOT RUN
- [ ] Windows: `created-text-format.pptx` observation confirmed — NOT RUN
- [ ] Windows: `edited-table-cells.pptx` observation confirmed — NOT RUN
- [ ] Windows: `edited-insert-table.pptx` observation confirmed — NOT RUN
- [ ] Windows: `created-insert-table.pptx` observation confirmed — NOT RUN
- [ ] Windows: `edited-insert-chart.pptx` observation confirmed, tag kept on save — NOT RUN
- [ ] Windows: `created-update-chart.pptx` observation confirmed — NOT RUN
- [ ] Windows: `edited-assertions.pptx` observation confirmed, tag kept on save — NOT RUN
- [ ] Windows: `source-macro-wired.pptm` observation confirmed, project kept on save — NOT RUN
- [ ] Windows: `edited-macro-wired.pptm` observation confirmed — NOT RUN
- [ ] Windows: `source-comments-legacy.pptx` observation confirmed — NOT RUN
- [ ] Windows: `source-comments-modern.pptx` observation confirmed — NOT RUN
- [ ] Windows: PowerPoint-saved copies returned — NOT RUN

Private hedge-fund Office files stay local to those machines; only this
aggregate checklist (pass/fail plus the returned saved copies of THESE
fixtures) leaves them.
