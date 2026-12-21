# GlassSlides conformance corpus

Three sources, no customer data:

- `generate.py` and python-pptx 1.x, from its Office-derived default
  presentation template: `report.pptx`, `reordered.pptx` and the creation
  template. ZIP timestamps are fixed.
- The `generate_breadth` example (`glassslides-core/examples/generate_breadth/`):
  the breadth decks below, one per object class, each built from the creation
  template by part patches. It uses only the standard library and `glass-opc`,
  so the workspace's `Cargo.lock` pins every byte, and
  `the_breadth_corpus_regenerates_byte_for_byte_and_lists_every_deck` rebuilds
  each deck and fails when a committed one differs or when a deck in this
  directory is neither generated nor listed as captured.
- One capture: `reordered.libreoffice.pptx`, LibreOffice's save of
  `reordered.pptx` (below).

The SDK corpus lives in `packages/glassslides/crates/glassslides-core/fixtures/slides/`.
Each deck's host copy in `apps/desktop/src-tauri/fixtures/slides/` must match
it byte for byte, as must the copies of `generate.py` and this README
(`slides_contract_locks.rs` lists the decks from this directory).

- `template.pptx` (host copy only): the creation template. The core ships it as
  the product asset `glassslides-core/assets/template.pptx`, which
  `SlidesDocument::create` builds every new deck from. One title/body slide with
  explicit geometry, real master, layouts, theme and a speaker-notes part. Its
  16:9 slide (`screen16x9`, 10 x 5.625 in) carries a 16:9 master: every master
  and layout placeholder lies inside the slide. The slide's title uses the
  master's title box, so the 44 pt it inherits from the master fits.
- `report.pptx`: actual title and body text, local geometry, rounded shape,
  embedded PNG, a two-by-two table, hyperlink, two speaker-notes parts,
  unknown binary part and an inert `ppt/vbaProject.bin` marker. Nothing
  references the marker, so the deck has no macros (`has_macros` is false,
  with a warning). Mixed ZIP compression methods.
  It models an imported deck, so it keeps python-pptx's 4:3 master on purpose:
  generate.py resized the slide to 16:9, and python-pptx never rescales the
  master when a script changes the slide size. The master body ends near 482 pt on a
  405 pt slide, and the date, footer and slide-number placeholders start near
  500 pt. Any slide that inherits them lands off the slide.
- `reordered.pptx`: same source with presentation order reversed independently
  of ZIP entry and slide-part filename order.
- `search_golden.json` (host copy only): the hits the core's `search` returns
  in `report.pptx`, with slide 1's body rewritten to reach the excerpt cap,
  and the descriptor fields search reads. `slides_contract_locks.rs` checks it
  against the core, and `glassSlidesService.test.ts` runs the workspace's own
  search over it. That lock's failure message prints the replacement.

`creation_template_master_and_layout_placeholders_lie_inside_the_slide` locks
both facts: the creation template fits its slide, and `report.pptx` and
`reordered.pptx` keep their 4:3 master.

## Breadth decks

Each is the creation template with slide 1 replaced, and `corpus_tests.rs`
checks its class: the deck opens, reads as that class, and keeps the parts
holding it byte-identical through an edit. Payloads a real application would
author (VBA, media, workbooks, fonts, OLE objects) are inert text saying they
are synthetic, so these decks test package wiring and retention, never the
payloads. Each says what is synthetic:

- `animations.pptx`: a fade transition and a click entrance on the body
  (`p:transition`, `p:timing` naming the body's id).
- `charts.pptx`: native bar and pie charts (`c:chart` frames) with chart parts
  and cached data; each embedded workbook is inert bytes, not a workbook.
- `cjk-rtl.pptx`: a Japanese title; Simplified Chinese and Korean runs naming
  East Asian typefaces; Arabic and Hebrew right-to-left paragraphs.
- `comments-legacy.pptx`: two authors, a comment and its threaded reply.
- `comments-modern.pptx`: PowerPoint 365 comments, one on the slide with a
  reply and one, resolved, on the title.
- `embedded-font.pptx`: an embedded-font list whose regular face is inert
  bytes, not a font, and a title asking for that typeface.
- `groups-connectors.pptx`: a two-shape group, a mirrored shape (`flipH`), a
  shape turned 45 degrees, and an arrow connector joining them.
- `inherited.pptx`: placeholders without transforms; a body that shrinks on
  overflow (`normAutofit`), a scheme-coloured bullet, reduced line spacing, a
  line break inside a paragraph, a second level with space before, and text
  long enough to wrap.
- `large-deck.pptx`: 300 title-only slides sharing one layout.
- `macro-wired.pptm`: a macro-enabled content type and a `vbaProject`
  relationship reaching an inert part. It is synthetic wiring, not VBA: no
  real VBA project is in the corpus.
- `media.pptx`: a video and an audio clip wired as PowerPoint 2010 and later
  write them (`a:videoFile`/`a:audioFile` beside `p14:media`), with a 1x1
  poster; the media parts are inert bytes.
- `ole-smartart.pptx`: a SmartArt diagram (data, layout, style and colour
  parts, no drawing part) and an OLE object with an inert payload, on a slide
  with no text. The round-trip goldens skip its text edit, saying why.
- `sections.pptx`: three slides in two named sections (`p14:sectionLst`).
- `template.potx`: the template declared as a PowerPoint template.

The decks are generated, so they need no download permission. From
`packages/glassslides`:

```sh
cargo run --locked -p glassslides-core --example generate_breadth -- \
    crates/glassslides-core/fixtures/slides \
    ../../apps/desktop/src-tauri/fixtures/slides
cargo run --locked -p glassslides-core --example native_bundle
```

`native_bundle` runs second because the native PowerPoint bundle copies three
breadth decks (`macro-wired.pptm`, `comments-legacy.pptx`,
`comments-modern.pptx`).

## A third-party save

`libreoffice_resave_probe.py` asks whether GlassSlides anchors (a slide part
and an object's `cNvPr` id) survive another application's save. LibreOffice,
headless on a private profile, saves each deck as PPTX; the probe reads both
packages directly and reports each slide's part, `p:sldId` and objects, and
the source parts the save holds under no part of that name (dropped, or
renamed). `--keep DIR` keeps the saved decks.

`reordered.libreoffice.pptx` is LibreOffice 26.8.0.3's save of
`reordered.pptx` (SHA-256
`c7264e8bd739fb384359529291dfbe35805a06ad4f6bc2cd919b53dbf1b6e3f6`), made with

```sh
python3 libreoffice_resave_probe.py --keep . reordered.pptx
cp reordered.libreoffice.pptx ../../../../../../apps/desktop/src-tauri/fixtures/slides/
```

It is not reproducible: LibreOffice stamps the save time. It renamed the
slides into presentation order, renumbered every object from 65 and renamed
every placeholder, so no anchor GlassSlides gave the source reaches an
object in the save (`a_libreoffice_save_keeps_slide_text_but_no_object_anchor`).

## Upstream decks (not yet approved)

Third-party decks need the owner's permission to download, which has not been
given. An approved deck goes in `upstream/`, which the round-trip goldens will
need to scan, with one row here:

| File | Source URL | Licence | Provenance (project, commit or release) | SHA-256 |
| --- | --- | --- | --- | --- |

## Regenerating

`generate.py` needs python-pptx, which is not installed here. Its raw
`template.pptx` keeps the 4:3 master, so pass it through the standard-library
`normalize_template.py` before it becomes the asset. From the SDK directory:

```sh
python3 generate.py
python3 normalize_template.py template.pptx ../../assets/template.pptx
rm template.pptx
cp report.pptx reordered.pptx ../../../../../../apps/desktop/src-tauri/fixtures/slides/
cp ../../assets/template.pptx ../../../../../../apps/desktop/src-tauri/fixtures/slides/
cd ../../../..
cargo run --locked -p glassslides-core --example generate_breadth -- \
    crates/glassslides-core/fixtures/slides \
    ../../apps/desktop/src-tauri/fixtures/slides
cargo run --locked -p glassslides-core --example native_bundle
```

A new creation template changes every breadth deck, so `generate_breadth`
runs before `native_bundle`.

`normalize_template.py` rescales every master and layout transform from the
4:3 design height to the slide height (x is unchanged: both are 10 in wide),
sets `type="screen16x9"`, widens the notes master's slide image to the slide's
aspect ratio, updates `docProps/app.xml`'s presentation format, and moves the
slide's title from generate.py's 0.7 in box into the master's title box. Every
other part keeps its bytes. It refuses input that is already normalized, and it
checks its own output before writing.

`libreoffice_reopen_probe.py` reuses that probe's private-profile conversion to
report the title and speaker notes of every page LibreOffice reads, in page order,
and fails when a stated title or note differs. It checks slide deletion and moves, slide insertion and duplication, and
added speaker notes. LibreOffice
renders a slide reference whose part is missing as an empty page, so a deck that
converts is not evidence; the title order is.

`libreoffice_geometry_probe.py` asks an independent reader the same question:
it converts decks to ODP with a private-profile headless LibreOffice and reports
where each master frame and each unrotated slide object lands. It checked the
creation template's masters and inherited placeholder boxes on 2026-09-28.

`libreoffice_shape_probe.py` reports, for each object on a deck's first slide
that is not a placeholder, the preset, fill, outline stroke, auto-grow, vertical
anchor and each paragraph's alignment, text and font sizes LibreOffice imported.
It checks added text boxes and shapes.

`libreoffice_picture_probe.py` lists each slide's objects in the order
LibreOffice stacks them and, for each picture, the SHA-256 of the image bytes
LibreOffice kept and the description it imported, beside the SHA-256 of each
`ppt/media/` part of the source. It checks added pictures and restacked objects.

`libreoffice_format_probe.py` reports, for every object with text on each
slide, each paragraph's alignment and each span's weight, style, colour and
the hyperlink it sits in, as LibreOffice imports them. It checks text
formatting.

`libreoffice_table_probe.py` reports every table as LibreOffice imports it:
the frame box, column widths, row heights, and each cell's text, spans,
covered state, fill, anchor, padding, edges and run sizes and colours. With
`--compare` it checks GlassSlides' reading of each deck (`<deck>.tables.json`)
field by field, including decks `set_table_cell_text` wrote and tables
`insert_table` added.

`libreoffice_group_probe.py` reports, for every group on a deck's first page,
each member's centre, size, clockwise turn and mirroring as LibreOffice places
it, a nested group's members in its place. With `--compare` it checks where
GlassSlides places each member (`<deck>.groups.json`).

`libreoffice_chart_probe.py` checks charts GlassSlides drew as shapes. It
reuses the group probe's private-profile conversion to read where LibreOffice
places every member of each chart group, and has LibreOffice render the first
slide to PNG; it compares each member's box with GlassSlides' reading
(`<deck>.charts.json`) and, at a point inside each bar, legend key and pie
wedge, the colour LibreOffice and GlassSlides (`<deck>.png`) each draw with
the member's fill.

`libreoffice_assertion_probe.py` checks decks holding GlassSlides assertions.
It has LibreOffice reopen each deck to ODP and compares the slide titles with
GlassSlides' reading (`<deck>.assertions.json`), then has LibreOffice save the
deck as PPTX and lists every tag the saved package keeps: LibreOffice drops the
assertions tag.

`libreoffice_comment_probe.py` reports every review comment LibreOffice reads
on each page: author, initials, date and text. With `--compare` it matches each
legacy comment and reply GlassSlides reads (`<deck>.comments.json`) by text,
compares author and date, and lists what only LibreOffice reads; LibreOffice
reads no modern comments, so it cannot check those.

Rust tests prove source text and geometry inspection, relationship order,
search/anchors, measured SVG overflow, injection safety, revision refusal,
atomic transaction refusal, deterministic replay, reopened edit post-state and
byte-identical untouched compressed parts. They do not prove PowerPoint's layout.

Required external checks before native-fidelity claims: open source and edited
copies in PowerPoint on macOS and Windows, confirm no repair prompt, compare
text wrapping, notes, masters, unsupported objects and font substitutions.
Current PowerPoint hand-test status: not yet run on either platform.
