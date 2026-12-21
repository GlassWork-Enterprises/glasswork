# GlassPDF conformance corpus

Four corpora live here. `generated/` is committed, original
Apache-2.0 test data produced by the standard-library-only `generate.py`.
`real/fw9.pdf` is one committed public-domain real form (see Real forms).
`one-off/` holds two files made once by outside software, a self-signed CMS
probe and a LibreOffice Arabic/Hebrew export (see One-off files).
Everything else outside `generated/`, `goldens/`, `one-off/`, this README and the
generator remains ignored: donated forms, scans and signed documents stay on the machine that
donated them (the same rule as GlassWork's `fixtures/roundtrip/private/`).

## Committed parser probes

Run `python3 fixtures/pdf/generate.py` from `crates/glasspdf-core` to reproduce
the bytes and SHA-256 manifest. Inside a GlassWork checkout it also writes the
host copy, `apps/desktop/src-tauri/fixtures/pdf/generated/`, which GlassWork's
own tests read; its contract lock `independent_pdf_corpus_matches_host_corpus`
fails when either copy of `generated/` or `real/` drifts from the other. The
`corpus` tests read these saved files rather
than round-tripping through GlassPDF's writer. The suite covers:

- page labels, rotation, internal/external links, sticky-note metadata and anchors;
- a prefilled text form, empty versus populated signature widgets, and a signed
  value following an empty widget (PDFium's signature iterator stops at the empty one);
- image-only pages with an exact four-color render golden and no invented text;
- overlapping mixed-font text rectangles with source-ordered, nonduplicating
  positioned text, repeated words, signs, table cells, search and rotated anchors;
- a 120-page document with bounded search and last-page render, which the
  fork's in-place page move also reorders (`fork_patches::move_pages_*`);
- malformed bytes and invalid page requests;
- V=1 / R=2 (RC4, 40-bit) encrypted documents, with and without a user password,
  and two owner-restricted permission sets (printing denied; every write denied);
- V=2 / R=3 (RC4, 128-bit) documents that each grant exactly one permission bit
  (form filling, annotating, assembling), the bits R=2 does not read;
- WinAnsi-encoded text with no ToUnicode CMap, and a minimal Type3 font;
- a minimal image-only page with no text operators;
- a valid document with zeroed xref offsets, and a valid document cut mid-object;
- combo box, list box and radio group widgets, and a tagged page with a
  structure tree (`choice-form.pdf`, `tagged.pdf`).

Every probe in `generated/` is read by at least one test; the table below
names the test for each newer probe.

The signature-value probe has an intentionally invalid placeholder CMS value:
it proves signature **presence detection**, not cryptographic verification.
`one-off/self-signed-cms-probe.pdf` carries a signature OpenSSL verified (see
One-off files).
The scan is an authored image-only page, not a native scanner export. These
small fixtures do not replace the real-file, native-viewer, encryption, font,
or large-image memory gates below. PDFium absence prints `UNVERIFIED`.

`overlapping-text.pdf` also checks that positioned-text reads leave source bytes
and rendered pixels unchanged. Spans follow PDFium character order and use
axis-aligned glyph bounds; they do not infer semantic reading order or recreate
font/rotation shaping in the transparent selection layer. Whitespace at layout
boundaries has no rectangle. Words with no usable glyph bounds cannot be
positioned; full-page text extraction remains available separately. This is not
an OCR or accessibility conformance certification.

## New probes: encryption, fonts, image-only, malformed

`generate.py` hand-builds every byte, including the encryption: a pure-Python
RC4 plus the PDF 32000-1:2008 password algorithms (Algorithm 2 file key,
Algorithm 3 O value, Algorithm 4 U value for R=2, Algorithm 5 U value for R=3,
Algorithm 1 per-object keys). The implementation is cross-checked against
pypdf (an independent implementation) for open-with-password, wrong-password
rejection, text extraction and the P flag; for the R=3 probes pypdf 6.14.2
also authenticated the owner password — but that is not native-viewer
certification. The encryption is 40- or 128-bit RC4 by design: deliberately
weak, fine for fixtures, never a model for real document protection. No probe
uses AES (R=4 with AESV2, or R=5/R=6): `generate.py` is standard-library only,
and Python's standard library has no AES. A one-off measurement on pypdf-made
AES copies of `filled-form.pdf` found AES-128 R4 annotate and fill keep `/Encrypt` and `/P`, and AES-256 R6
permissions unreadable, so every write refuses; no committed test repeats it.

Fixture passwords are **not secrets**. They are committed constants so the
encrypted-open path has something deterministic to exercise:

| File | Passwords | What it is for (consuming gate) |
|---|---|---|
| `encrypted-user.pdf` | user `glasspdf`, owner `glass-owner-probe` | The encrypted-open path, with the host's password (`PdfDocument::open_with_password` / `open_reader_with_password`; never one from tool input). `corpus::corpus_encrypted_user_password_opens_only_with_the_host_password` asserts: no password is `PasswordRequired` (a refusal of this file, not a missing library) and a wrong one `PasswordIncorrect`, from bytes and from a reader; `glasspdf` and the owner password both open it and extract `GlassPDF encrypted user probe`, which is absent from the raw bytes; `/P` (-4) grants every write, so annotate, overlay, rotate and a transaction run and each output keeps `/Encrypt`, needs `glasspdf` to reopen and carries it to the next write, while split and merge refuse; and no error, value, report or receipt prints a password. `corpus::encrypted_save_behavior_is_measured` records what PDFium's save does to each encrypted probe (2026-09-29). Preview prompts for the password and opens with `glasspdf` (hand-test row below). |
| `encrypted-owner-only.pdf` | user empty, owner `ownerpass` | Owner-restricted permissions: opens **without** a password and reports printing denied (`P=-8`). Overlay, annotate and rotate succeed and their outputs keep the encryption and `P=-8`; split and merge refuse, since their new document would drop `/P`. Consumed by `corpus::corpus_permissions_are_reported_and_denied_writes_refuse`. |
| `encrypted-no-changes.pdf` | user empty, owner `ownerpass` | Printing and copying allowed; modifying, assembling, annotating and form filling denied (`P=-44`). Opens and reads, reports `edits:false`, and every GlassPDF write (overlay, fill_form, annotate, rotate, split, merge, a transaction, the path adapter) refuses naming the denied permission and writes nothing. Consumed by the same corpus permissions test. |
| `encrypted-r3-fill-only.pdf` | user empty, owner `ownerpass` | R=3, only bit 9 (fill form fields) set (`P=-3648`): reports `fill_forms` alone, `edits:true`, `annotations:false`; fill_form passes the permission check, every other write refuses. Consumed by `corpus::corpus_r3_permissions_read_bits_6_9_and_11`. |
| `encrypted-r3-form.pdf` | user empty, owner `ownerpass` | The fill-only probe's `/P` (`P=-3648`) with one text field `Name` holding `Encrypted Person`, its strings and appearance stream encrypted. Opened with no password, `fill_form` writes `Name`; the output keeps `/Encrypt` and the source `/P`, holds neither value nor the page text in plaintext, reads the new value back after a reopen, and still refuses annotate, overlay and rotate. Consumed by `corpus::corpus_encrypted_form_fills_and_stays_encrypted`. |
| `encrypted-r3-annotate-only.pdf` | user empty, owner `ownerpass` | R=3, only bit 6 (annotate) set (`P=-3872`): reports `annotate` and `fill_forms` (bit 6 grants filling too, which pdfium-render's R3 reading misses); an annotation saves and keeps the encryption and `/P`. Same test. |
| `encrypted-r3-assemble-only.pdf` | user empty, owner `ownerpass` | R=3, only bit 11 (assemble) set (`P=-2880`): reports `assemble` alone and `edits:false`; rotate saves and keeps the encryption, split refuses. Same test. |
| `font-no-tounicode.pdf` | — | Text extraction must fall back to the declared `WinAnsiEncoding` when a font carries no ToUnicode CMap. `corpus::corpus_font_without_tounicode_extracts_through_winansi` asserts the exact string `No ToUnicode probe`, a search hit, and Helvetica reported as not embedded. |
| `font-type3.pdf` | — | A minimal Type3 font (two glyph CharProcs: stroked triangle, filled rectangle; `Differences` encoding) must parse without crashing and resolve glyph widths. `corpus::corpus_type3_font_parses_and_renders` asserts the glyphs render (the rectangle solid black), the text reads `ABAB` through the glyph names (measured), and the span runs 30–126 pt: four 24 pt glyphs. |
| `image-only.pdf` | — | A 2×2 RGB image XObject as the entire page content, no text operators: the no-text-layer path in miniature. `corpus::corpus_image_only_has_no_text_layer` asserts zero extractable characters, no spans, search hits, tables or fonts, and a render of the image's four colors; `corpus_capabilities_compute_the_text_layer_instead_of_assuming_it` asserts `textSelection:false` and `search:false`. The manifest's "the image XObject is enumerable" is asserted too: `images(1)` lists exactly one 2×2 image. |
| `malformed-bad-xref.pdf` | — | Valid objects, every in-use xref offset zeroed. Readers with xref recovery still open it; strict parsers must fail cleanly. PDFium rebuilds the table by scanning (measured 2026-09-28): `corpus::corpus_bad_xref_recovers_or_fails_cleanly` asserts the file reads exactly as `linked-annotated.pdf` does — pages, labels, rotation, links, annotations, text spans, search and renders. |
| `malformed-truncated.pdf` | — | The 120-page document cut at two-thirds: mid-object, no `%%EOF`. Open must fail cleanly or recover partial pages — never hang. `corpus::corpus_truncated_file_never_hangs` opens it in a child process that is killed if it has not ended within 20 s; PDFium refuses it with `FormatError` and recovers no pages (measured 2026-09-28). `test_support::tests::child_runner_reports_a_stalled_child_as_a_hang` proves the deadline: a child told to sleep past it through `GLASSPDF_TEST_CHILD_STALL_SECS` is killed and reported as hung. |

The owner password grants every permission to the handle it opens, and a
write's output keeps the source's `/Encrypt` and `/P` for every reader
without it (measured by `corpus::encrypted_save_behavior_is_measured` on
R2 and R3). A password with a NUL character is refused before it reaches
PDFium.

| File | What it is for (consuming gate) |
|---|---|
| `outline-metadata.pdf` | Three pages, a nested outline (Chapter 1 > Section 1.1 by `/Dest`, Chapter 2 by a GoTo action, a UTF-16BE `Résumé` entry with no destination) and an `/Info` dictionary with every standard key. `corpus::corpus_outline_and_metadata_read_back` asserts the outline depth first with depths 0, 1, 0, 0 and pages 1, 2, 3 and none, a cap of 1 reporting `truncated`, and every `/Info` value, `/ModDate` included (upstream pdfium-render read no modification date until the fork's `/ModDate` fix). |
| `choice-form.pdf` | A combo box `Color` (Red, Green, Blue; value Red), a list box `Size` (Small, Medium, Large; value Medium), both without `/AP` under `NeedAppearances true`, and a radio group `Plan` of three widgets under one parent (`/V /Off`; on-states `Basic`, `Plus`, `Pro`, each with its own `/AP` and an `/MK` border — PDFium regenerates radio appearances under `NeedAppearances`, and without `/MK /BC` drew them blank). `fork_patches::select_option_commits_a_choice_that_reads_back_and_draws` selects `Green` and `Large` through the fork's `PdfPage::form_field_select_option_at`: both read back after save and reopen and their widgets draw new ink (592 and 15,339 changed pixels at 600 px, measured 2026-09-29), an index past the options is refused, and a point on a label or a radio selects nothing. Upstream read every `Plan` widget as checked while `/V` and `/AS` are both `Off` (`PdfFormRadioButtonField::is_checked` compares the two); the fork reads `Off` as unchecked (pdf-22), and `write::forms::tests::fill_form_sets_choice_form_combo_list_and_radio_group` fills Green, Large and `Plan` option 2 through `fill_form` and flattens the result in `write::flatten`. |
| `tagged.pdf` | A tagged page (`/MarkInfo /Marked true`): a `Document` element holding an `H1` (`/T`, `/ID`), a `P` (`/ActualText`, `/Lang en-GB`) and a `Figure` (`/Alt`), each owning one marked-content sequence (MCID 0, 1, 2) through a `ParentTree`. `fork_patches::corpus_tagged_structure_reads_elements_with_depth_and_alt_text` asserts `PdfDocument::structure(1, …)` lists all four pre-order with depths 0, 1, 1, 1 and every entry, a cap of 2 reports `truncated`, page 2 is `InvalidRequest`, and untagged `long.pdf` reads `tagged:false` with no elements. |

## Hostile-input corpus

`hostile_input::hostile_inputs_never_crash_or_hang` also reads six
probes, `linked-annotated.pdf`, `filled-form.pdf`, `scan.pdf`,
`overlapping-text.pdf`, `font-type3.pdf` and `long.pdf`, as seeds for 240
deterministic mutants: byte flips, truncation, `startxref` digits, a
`/Length` value, a deleted `obj` or `endobj` keyword, and splices. Child
processes run every read and one apply + save on each mutant, and each child
is killed after 20 s without a case line. A crash, a hang, or a broken
promise (a page count that disagrees with PDFium's, an apply that changes the
page count or returns a receipt for other bytes) fails the test and leaves the
mutant's bytes in `$TMPDIR/glasspdf-hostile/`. Changing one of these probes changes every
mutant built from it, so re-run the test and record the new case-list hash
it prints.

## Render goldens

`goldens/*.json` pins how four pages render, so a PDFium upgrade or a writer
change that moves pixels fails `corpus::corpus_render_goldens_hold`:

| Golden | Page rendered | Width |
|---|---|---|
| `long-p1` | `long.pdf` page 1: plain text | 600 px |
| `linked-p2-rotated` | `linked-annotated.pdf` page 2 (`/Rotate 90`); the test also asserts the raster is landscape, 400 × 300 | 400 px |
| `overlapping-p1` | `overlapping-text.pdf` page 1 | 600 px |
| `annotated-scan-p1` | `scan.pdf` after GlassPDF's `annotate` adds a sticky note (red quadrant), a highlight (blue quadrant) and a square (yellow quadrant) | 300 px |

Each golden stores the raster size, compared exactly, and a 16 × 16 grid of
per-channel (R, G, B) block means, each allowed to drift by `tolerance`
(12). Per channel, not luma: the multiply-blended yellow highlight turns
blue black, and dropping it moves the blue channel of the 12 blocks it
touches by 29–156, but the Rec. 601 luma of 8 of them by only 3–9, inside
the tolerance. The test proves the goldens see it on every run: the
annotated scan rendered without its highlight drifts past tolerance in those
12 blocks and nowhere else.

Provenance is `dylib_sha256`, the SHA-256 of the PDFium library the binding
loaded (the local dylib has no version string, so a release name cannot be
computed), and `generated_on`. The goldens were generated on macOS arm64 with
`resources/pdfium/aarch64-apple-darwin/libpdfium.dylib` (`df568fcd…`). CI's
Linux PDFium has not rendered them yet. If it drifts past tolerance, add
per-platform goldens rather than loosening the tolerance.

To regenerate after an intended change, run from `packages/glasspdf`:

```bash
GLASSPDF_UPDATE_GOLDENS=1 GLASSPDF_PDFIUM_LIB_DIR=<dir with libpdfium> \
  cargo test -p glasspdf-core --lib corpus::corpus_render_goldens_hold -- --nocapture
```

It rewrites every golden from that run, prints each block that moved against
the old file, and refuses to write when the bound library's path is unknown.
Review the printed blocks and the JSON diff before committing.

## Real forms (committed)

`real/` holds real-world files that are safe to publish, committed byte for
byte — never re-saved, since a re-save through any writer destroys the long
tail they exist to test. Everything else in `real/` stays ignored.

| File | Form (revision printed on it) | Source | Fetched | SHA-256 | Licence basis |
|---|---|---|---|---|---|
| `real/fw9.pdf` (140,815 bytes) | Form W-9 (Rev. March 2024) | <https://www.irs.gov/pub/irs-pdf/fw9.pdf> | 2026-09-28 | `2d420cbb4123dcf1fb82595b2359cfbb5d81f00b9df9d359fcc7af361d093f53` | A work of the US Government, public domain under 17 U.S.C. §105 |

What the W-9 probes that no generated probe does (read with PDFium, and with
pypdf 6.14.2 for the dictionary keys PDFium has no API for):

- 6 pages, 23 widgets, all on page 1: 15 text fields and 8 checkboxes, named
  like `topmostSubform[0].Page1[0].f1_01[0]` and
  `topmostSubform[0].Page1[0].Boxes3a-b_ReadOrder[0].c1_1[0]`.
- **Hybrid AcroForm + XFA** (`/XFA` in the AcroForm, no `NeedsRendering`):
  PDFium reports `FORMTYPE_XFA_FOREGROUND`, surfaced as `xfa: hybrid`.
- **A usage-rights signature** (`/Perms` with `/UR3` in the catalog) and
  **`/SigFlags 2`** (AppendOnly), inside a compressed object stream.
- **No `NeedAppearances`**; PDFium still draws every filled value
  (`visible_in_render` true for text, comb and checkbox widgets).
- **Comb fields with `/MaxLen`**: the SSN is `f1_11`–`f1_13` (3, 2, 4), the
  EIN `f1_14`–`f1_15` (2, 7), and `f1_03` takes 1.
- **Checkbox on-states named `/1`–`/7`**, not `/Yes`. pdfium-render 0.9.1
  read every such ticked box as unchecked, which would have made a second
  fill untick it; the fork's `is_checked` fix (`vendor/pdfium-render/PATCHES.md`)
  reads any state other than `Off` as checked.

GlassPDF does not strip `/XFA` or `/Perms`. `form_traits` detects them and
`fill_form`'s report carries three warnings: XFA-aware viewers may show the XFA
data instead of the filled values, the full rewrite invalidates the `/Perms`
UR3 signature, and AppendOnly is not honored. They are warnings, not
refusals: the form has no signed signature field. A text value longer than a
field's `/MaxLen` is refused before anything is written. Consumed by
`corpus::real_w9_fields_and_form_traits_are_read`,
`real_w9_fills_text_and_a_checkbox_visibly_and_warns_what_the_rewrite_breaks`
and `real_w9_refuses_a_value_longer_than_the_fields_max_len`; the tests pin
the SHA-256 above.

## One-off files (committed)

`one-off/` holds files that outside software made once. They are not
reproducible byte for byte (an ephemeral signing key, LibreOffice's
timestamps), so the committed bytes and `one-off/manifest.json` are the
record: each entry carries `bytes`, `sha256` and a `provenance` object naming
the software, its version and how the file was made. `generate.py` never
touches them. `one-off/make.py signed|rtl` made them, and it refuses to
replace a committed file unless `--replace` is passed, printing the old and
new SHA-256; a replacement is a reviewed change. Like `generate.py`, it also
writes GlassWork's host copy (`apps/desktop/src-tauri/fixtures/pdf/one-off/`),
which `independent_pdf_corpus_matches_host_corpus` locks byte for byte.
`corpus::committed_one_off_corpus_matches_its_manifest` holds the directory
to its manifest in both directions.

| File | What it is | Made with | SHA-256 | Licence basis |
|---|---|---|---|---|
| `one-off/self-signed-cms-probe.pdf` (9,677 bytes) | A **self-signed CMS probe**: a PDF hand-built by `make.py` (a Letter page with `Name:`, a text field `name`, and an invisible `/Sig` field), signed over its `/ByteRange` with a detached CMS SignedData (SHA-256, no signed attributes). Not a file from signing software. | OpenSSL 3.0.15 CLI (`~/miniconda3/bin/openssl`), 2026-09-29; `openssl cms -verify -noverify` printed `CMS Verification successful` on the committed bytes | `a17824fd7a5621de5a675dea22611ec07c2d6c492f27f1fba0153fba7ad320c3` | Original, Apache-2.0 |
| `one-off/rtl-arabic-hebrew.pdf` (21,903 bytes) | LibreOffice's own PDF export of `one-off/rtl.fodt`: one Hebrew paragraph (`שלום עולם`) and one Arabic paragraph (`مرحبا بالعالم`), right-to-left | LibreOffice 26.8.0.3 headless, `--convert-to pdf`, private `-env:UserInstallation` profile, 2026-09-29 | `45cd2319cc65349569b558a7049b9bc15543f49c4e0578527089548a2509330b` | Text original, Apache-2.0; embeds subsets of Noto Sans Hebrew and Noto Sans Arabic (SIL OFL 1.1) |

**The signed probe.** The signing key was an ephemeral RSA-2048 pair made in
a temporary directory outside the repository and deleted with it; the file
carries only the public certificate inside the CMS blob, and no `.pem`,
`.key` or `.p12` is committed. `python3 one-off/make.py verify` repeats the
OpenSSL check on the committed bytes. It proves GlassPDF refuses every
rewrite of a **cryptographically valid** signature, where
`generated/signature-value.pdf` proves only presence detection:
`corpus::a_cryptographically_signed_pdf_refuses_every_rewrite` checks that
the `/ByteRange` covers every byte but `/Contents`, that PDFium reads the
DER SignedData there, and that every op kind
(`testing::representative_edits`), through its own method and through a
transaction, and split and merge in either input order, refuse with
`SignedRewriteRefused` and write nothing. Its control renames the widget's
`/V` in place and shows every one of those edits then applies, so the
signature is the only reason they refuse. GlassWork's
`glass_pdf::paths::tests::a_signed_pdf_is_refused_by_split_and_merge_and_nothing_is_written`
drives the host's split and merge adapters over the same file (its per-op
path adapters retired with `pdf_edit`). Interoperability
with signing software (row 5 below, an Acrobat-signed PDF) is **not run**.

**The RTL export.** Measured 2026-09-29 against the local PDFium (sha256
`df568fcd…`) by
`corpus::a_real_rtl_export_reads_in_logical_order_and_refuses_overlay_it_cannot_draw`:

- `fonts()` reports `LiberationSans`, `NotoSansArabic-Regular` and
  `NotoSansHebrew-Regular`, all embedded (subset tags removed).
- The text layer is in **logical order**, the order the words are typed and
  read, not visual order: `GlassPDF RTL probe\r\nשלום עולם\r\nمرحبا بالعالم`.
  Arabic comes back as its base letters (U+0621–U+064A), not presentation
  forms. The reader's spans are the words, in the same order.
- The layout is visual right-to-left: each line's first word is drawn right
  of its second (`שלום` at x 509.5–539.1, `עולם` left of it).
- `search("שלום")` and `search("مرحبا")` each find 1 hit; the reversed
  spellings find none. Page 1 renders with ink.
- An overlay of either word is refused as `Unsupported`, naming each
  character (`'ש' (U+05E9)` …): the embedded Inter face has neither script.
  With that refusal removed, the Hebrew overlay reported
  `visible_in_render: true` and no missing text, the silent drop pdf-12's
  check exists to stop.

GlassWork's Workroom citation test
(`glass_pdf::tests::citation_anchors_from_extraction_are_the_readers_spans_on_the_corpus`)
reads the host copy of both files with the rest of the corpus.

## Donated real-world corpus

Two consequences follow from that, and both are deliberate:

- **CI never sees donated files.** Generated fixtures must keep covering every
  path in CI, and a test over these files must report their absence and
  pass, never fail.
- **A green local run is stronger evidence than a green CI run** for
  anything in this list, so record what a run measured rather than assuming
  the next machine reproduces it.

Drop files straight into this directory. Put anything confidential, or any
file whose licence is unclear, in `private/` — both are ignored, so the split
is about intent rather than safety.

`corpus::corpus_donated_files_read_without_panicking` runs every
`*.pdf` in this directory and in `private/` through open, pages, a page-1
render and page content, a search for `the`, form fields, annotations, the
text census and table candidates. A file PDFium refuses to open is reported
as refused; once a file opens, every read must succeed. Each file prints one
line (`DONATED <file>: pages= chars= fields= annotations= page1_spans=
the_hits= tables= open_ms=`), and its bytes on disk must not change. It
binds PDFium and opens a committed form first, so `open_ms` excludes
PDFium's one-time setup. With no donated files it prints
`DONATED CORPUS ABSENT: …` and passes; the wording avoids the words CI's
PDF gates fail on.

## What the corpus needs

Each row is a defect class the generated fixtures cannot reach. Each file
column names the file or says `not run` and why; a row stays an untested
class until a file arrives.

| # | Wanted | Why a generator cannot replace it | File |
|---|---|---|---|
| 1 | A real filled-in broker or government form (W-9, W-8BEN, a brokerage form) | The appearance-flag trap: without `NeedAppearances` a field's value reads back correctly while the page renders blank. Only a form built by real software carries the flag combinations that occur in practice. | `real/fw9.pdf` (blank, committed; see Real forms) |
| 2 | A flat brokerage-form example | The origin case. It is **flat** — zero AcroForm fields — so its answer is overlay, not fill. Pins the regression that produced the original unstyled output. | none: not run. Its download was not approved, and no copy was donated to `private/`. The generated flat form stands in for overlay placement |
| 3 | A scanned document, no text layer | DCTDecode imagery, no extractable text, real scanner artefacts. Drives the reader's no-text-layer path and the memory gate. | none: not run. It needs a real scanner export. The authored `scan.pdf` and `image-only.pdf` cover the code path, not scanner artefacts |
| 4 | A PDF annotated in Acrobat or Preview | The only way to check our appearance streams against what other writers produce, and the only evidence for viewer parity. | none: not run. Annotating in Preview needs GUI scripting, whose macOS grants were not given; Acrobat is not installed |
| 5 | A digitally signed PDF | Writes must refuse or warn rather than silently invalidating the signature. | `one-off/self-signed-cms-probe.pdf` covers refusal on a valid CMS signature (OpenSSL, not signing software); a file signed in Acrobat or other signing software is still wanted |
| 6 | A password-protected PDF (record the password below) | The encrypted open path. | none: not run, no file in `private/` (2026-10-01). The generated RC4 probes cover the path; AES files have only the one-off pypdf measurement (see New probes) |
| 7 | Non-Latin text: CJK, Arabic or Hebrew | Embedded subset fonts, CID encodings and right-to-left runs. The in-tree writer is WinAnsi and fails by name outside it. | `one-off/rtl-arabic-hebrew.pdf` (LibreOffice, Noto subsets; text extracts in logical order, see One-off files). CJK: none (Noto CJK download declined) |
| 8 | A long file, 100+ pages | Bounded open, search and render timing. | none: not run, no file. The generated 120-page `long.pdf` and the growth gates cover bounded reads |
| 9 | A deliberately damaged file | Truncated xref, broken startxref. `generate.py` can also produce these. | none: not run, no file. The generated `malformed-*.pdf` probes and the 240-case hostile corpus cover the class |

Passwords for row 6, if any: _none yet_.

Rows 6, 8 and 9 were due a local run in pdf-31 (2026-10-01). None ran:
`private/` held no file, and the donated-corpus test printed `DONATED CORPUS
ABSENT`.

## Rules

- **Never sanitize by round-tripping through another writer.** Re-saving
  through a different tool destroys exactly the long tail the fixture exists
  to test. Redact in place or do not include the file.
- **Keep files small** where the class does not require size. Row 3 and row 8
  are the exceptions.
- Prefer blank public forms over anything carrying real account data, even
  though this directory is ignored: a file that is safe to publish is one
  fewer thing to think about if the corpus is ever shared with a contributor.

## Native-viewer bundle

The hand-test rows below need GlassPDF's writer outputs in another viewer.
`native_bundle::native_preview_bundle` writes them. It is an
opt-in `#[ignore]` test, and the SDK workflow (`glasspdf-sdk.yml`) lists it
under `expected_ignored`:

```bash
GLASSPDF_NATIVE_OUT=<empty dir> GLASSPDF_PDFIUM_LIB_DIR=<dir with libpdfium> \
  cargo test -p glasspdf-core --lib native_bundle -- --ignored --nocapture
```

It copies the fixtures it needs into the bundle, so a viewer never opens a
committed file. It then writes one output per writer: the seven annotation
kinds on `linked-annotated.pdf` and `scan.pdf`, `fill_form` on the AcroForm
fixture (NeedAppearances true and false) and on `real/fw9.pdf`, an overlay,
rotate (every page, and one page), split and merge, a sticky note on
`encrypted-owner-only.pdf` and on `encrypted-user.pdf` (written with its
password, which the bundle plays the host to hold), reorder, delete and
insert-blank page ops, a crop, a foreground and a background watermark, a
PNG stamp, the fixture note removed and re-worded, combo, list and radio
fills on `choice-form.pdf` and that output flattened, and two redactions: a
Helvetica/WinAnsi line and an overlaid Inter (CID, Identity-H) line.
Beside each output go GlassPDF's page renders and an `index.json` holding
the output's sha256, its edit, its receipt, the receipt's predictions and,
for redaction and crop, the strings a viewer's Find and selection must
return. The test asserts nothing about any viewer: the evidence file
records what the viewer showed.

## Hand-test checklist

What an automated gate proves is that GlassPDF reads back what it wrote. What
only another viewer can prove is that the rest of the world agrees. Each row
is UNVERIFIED until someone records a run: fill in the date, OS, viewer and
version, and keep the row when it fails.

| Shape | How to produce it | Date | OS | Viewer | Result |
|---|---|---|---|---|---|
| Sticky note, highlight, underline, strikeout and square appearances written by pdfium render as intended | `apply_pdf_edits` `annotate` each type, open the output in Preview and in Acrobat | 2026-09-29 | macOS 15.7.7 | PDFKit 1332.5.3 (Preview 11.0's framework) | Preview: not observed (Automation and Screen Recording not granted). Acrobat: not run. PDFKit: all five render on a text and a scan page. PDFKit draws GlassPDF's `/AP` for sticky note, highlight, underline and strikeout, and a different synthesis without it; square's synthesis matches its `/AP`, so the render cannot tell which PDFKit used |
| A free-text annotation (written as a Stamp carrying a real text object) shows its text | `apply_pdf_edits` `annotate` free text; confirm the text is visible and not selectable | 2026-09-29 | macOS 15.7.7 | PDFKit 1332.5.3 (Preview 11.0's framework) | Preview: not observed, mouse selection included (permissions). Acrobat: not run. PDFKit: text visible, and absent from its page text; with the `/AP` deleted PDFKit draws an empty crossed box, so the text is GlassPDF's appearance |
| A filled text field renders its value in a third-party viewer | `apply_pdf_edits` `fill_form` on row 1's form | 2026-09-29 | macOS 15.7.7 | PDFKit 1332.5.3 (Preview 11.0's framework) | Preview: not observed (permissions). Acrobat (XFA): not run. PDFKit: W-9 text, comb value and `/1` checkbox render and read back; so do both NeedAppearances variants of the generated form |
| An overlay on a flat form lands where the reader's geometry said it would | `apply_pdf_edits` `overlay` on row 2 | 2026-09-29 | macOS 15.7.7 | PDFKit 1332.5.3 (Preview 11.0's framework) | Preview: not observed (permissions). Row 2: not run, since it is still missing. PDFKit, on a generated flat form: text and box render right of the label, and the text is in PDFKit's page text |
| Writes to row 5 refuse, or warn that the signature is invalidated | any `apply_pdf_edits` op, or `pdf_export` `split`/`merge`, on the signed file | 2026-09-29 | macOS 15.7.7 | none (automated) | Self-signed CMS probe: every op kind, split and merge refuse through the core and GlassWork's path adapters, writing nothing (see One-off files). A file from signing software (Acrobat): not run |
| `encrypted-user.pdf` prompts for a password and opens with `glasspdf` | open `generated/encrypted-user.pdf` in Preview and in Acrobat | 2026-09-26 | macOS 15.7.7 | Preview 11.0 (1069.7.1) | passed in Preview; Acrobat not run |
| A GlassPDF write into `encrypted-user.pdf` stays locked and opens with `glasspdf`; the GlassWork reader opens the probe after its prompt | the bundle's `annotate-sticky_note-encrypted-user.pdf`; the reader through the real-core e2e bridge | 2026-10-01 | macOS 15.7.7 | PDFKit 1332.5.3 (Preview 11.0's framework); GlassWork reader (Chromium, real core via the CLI) | Preview: not observed (Automation prompt unanswered, Screen Recording and Accessibility not granted). PDFKit: the probe and GlassPDF's annotated copy are both locked at open, `glasspdf` unlocks both, and the note renders. Reader: `pdf-reader-real-core.spec.ts` (the password test) shows the prompt, says `Incorrect password.` to a wrong one, then shows the core's text spans and an Encrypted badge listing every permission; the source's bytes are unchanged |
| Page ops: reorder, delete, insert blank, rotate one page, crop | the bundle's page-op outputs | 2026-10-01 | macOS 15.7.7 | PDFKit 1332.5.3 (Preview 11.0's framework) | Preview: not observed (permissions). PDFKit: page count, page text, outline entries and internal links follow each receipt's `page_map`, a deleted page's outline entry resolves to none, only page 2 turns, and the crop box is the receipt's rect. PDFKit's Find does not find the text the crop hides; PDFium and pypdf extract it |
| A watermark is translucent; a background one hides under an opaque image; a PNG stamp shows | the bundle's watermark and stamp outputs | 2026-10-01 | macOS 15.7.7 | PDFKit 1332.5.3 (Preview 11.0's framework) | Preview: not observed (permissions). PDFKit honours the 20% alpha: moved pixels over white average 231.7 and 231.9 (expected 229.6; GlassPDF 230.1 and 230.3; opaque would be 128). The background watermark moves 0 px. The stamp's halves read dark blue and orange |
| A removed annotation is gone; an updated one reads its new contents and author | the bundle's `remove-note-linked.pdf` and `update-note-linked.pdf` | 2026-10-01 | macOS 15.7.7 | PDFKit 1332.5.3 (Preview 11.0's framework) | Preview: not observed (permissions). PDFKit lists no note at the removed rect and its icon's pixels go (1,635 px); the updated note reads `Native updated note` by `Native Bundle` |
| Combo, list and radio fills show; flatten bakes them | the bundle's `fill-choice-radio.pdf` and `flatten-choice-radio.pdf` | 2026-10-01 | macOS 15.7.7 | PDFKit 1332.5.3 (Preview 11.0's framework) | Preview: not observed (permissions). PDFKit reads `Green`, `Large` and only the third `Plan` widget on, and the Color, Size and picked Plan widgets' pixels change (the unpicked Plan widgets move too: the fill redraws all three, so the fixture's squares become circles); after flatten it lists no widget, its page text holds `Green` and `Large`, and its render equals its render of the filled form (mean difference 0.0; the check fails above 1.0, which a flatten that leaves the fields unbaked exceeds at 6.95, 6.15, 5.19) |
| Redacted text is not found by Find nor taken by a selection over the area, for WinAnsi and CID text | the bundle's `redact-winansi.pdf` and `redact-cid.pdf` | 2026-10-01 | macOS 15.7.7 | PDFKit 1332.5.3 (Preview 11.0's framework) | Preview's own Find and Copy: not observed (permissions). PDFKit (`findString`, `selection(for:)`): the removed `431-78-2290` and `SSN`, and `Confidential` and `7731`, are found 0 times (once each in the sources), kept lines are still found, the selection inside each area is empty (the source's reads the line), and each area renders black. The receipts say `passed` (WinAnsi) and `incomplete` (CID: the raw-byte check cannot read glyph codes) |
| `encrypted-owner-only.pdf` opens with no prompt and reports printing restricted | open `generated/encrypted-owner-only.pdf` in Preview and in Acrobat; check the document security properties | 2026-09-29 | macOS 15.7.7 | PDFKit 1332.5.3 (Preview 11.0's framework) | Preview: prompt behavior and Inspector text not observed (permissions). Acrobat: not run. PDFKit: opens a copy without a password, with printing denied and every other permission granted; a GlassPDF annotation written into it keeps that |
| External-app lifecycle on Windows | open row 1 through the reader's external-app path on Windows | not run | Windows | Acrobat on Windows | not run: Windows is out of scope (2026-09-26 directive) |
| External-app lifecycle on macOS (Journey M) | open row 1 through the reader's external-app path in Preview, fill two fields, save, return | not run | macOS 15.7.7 | Preview 11.0 | not run: needs a packaged build of this branch and GUI scripting of GlassWork and Preview, whose grants were not given |
