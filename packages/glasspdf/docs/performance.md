# Performance

GlassPDF gates performance by growth, not by wall-clock budgets. Shared CI
runners vary too much for an absolute budget to mean anything, and a growth
ratio still catches the defect that matters: work that grows faster than the
document. Every number below names its source: a test that prints it, the
code that sets it, or a GlassWork run record. The records' measurement keys
are kept verbatim in [`evidence/`](evidence/) beside these docs.
Times are observations on one machine, not guarantees.

## Growth gates

Each gate times the same work on a 120-page and a 480-page document (4x).
Work that reads every page may grow at most 8x; work that must not grow at
all may grow at most 2x. Each side keeps its fastest total over interleaved
rounds. When the smaller side takes under 10 ms, the test prints
`UNVERIFIED growth` and does not judge it, and the CI step fails on that line
([pdf-03 record](evidence/2026-09-28-pdf-03-ci-module-gates.json), `growth_ratios`).

Run on 2026-10-01, debug test profile, a 10-core Apple silicon machine with
a load average of 20.6 to 22.4 from other builds
([pdf-32 record](evidence/2026-09-28-pdf-32-docs-matrices-publication-prep.json)):

| Gate (test) | Work | 120 pages | 480 pages | Growth | Bound |
|---|---|---|---|---|---|
| `document::tests::one_handle_serves_many_pages_without_reopening` | 20 page reads through one handle | 107.9 ms | 40.5 ms | 0.38x | 2x |
| `tests::large_pdf_open_grows_linearly_and_one_page_render_not_at_all` | Page descriptor | 41.4 ms | 194.7 ms | 4.70x | 8x |
| same | One 1200 px page render | 81.8 ms | 76.2 ms | 0.93x | 2x |
| `write::tests::write_path_grows_with_the_pages_it_touches` | Text census | 400.8 ms | 532.9 ms | 1.33x | 8x |
| same | Overlay and verify one page | 163.3 ms | 181.9 ms | 1.11x | 8x |
| same | Rotate every page | 278.0 ms | 1,178.4 ms | 4.24x | 8x |
| `transaction::tests::apply_with_its_preservation_check_grows_linearly` | One overlay with the preservation check | 290.5 ms | 1,469.2 ms | 5.06x | 8x |

Contention inflates whichever side runs first, so a ratio under 1 is noise
from load, not a speed-up. On an idle run of the same gates in GlassWork's
crate (2026-09-28, before extraction), overlay grew 1.88x to 2.73x across
four runs, which is why it takes the linear bound
([pdf-03 record](evidence/2026-09-28-pdf-03-ci-module-gates.json)).

## Preservation check

Every transaction compares each page no edit touched, and each field no fill
named, between source and output. It costs about 0.75 ms per untouched page
in a debug build and 0.45 ms in release: one overlay on a 480-page document
took 53.6 ms alone and 264.9 ms with the check in release
([pdf-15 record](evidence/2026-09-28-pdf-15-verify-preservation-session.json),
`preservation_cost`).

## Encoder

PNG beats JPEG in this stack. For one 1700 px text page in a release build,
PNG took 6.72 ms and JPEG 21.79 ms on 2026-10-01
(`tests::the_display_encoder_is_the_cheaper_of_the_two`, which asserts the
ordering on every run; numbers in the
[pdf-32 record](evidence/2026-09-28-pdf-32-docs-matrices-publication-prep.json)).
See [rendering](rendering.md).

## Opening a large file

Measured on a 47.8 MiB scan in a release build
([pdf-16 record](evidence/2026-09-28-glasspdf-open-followups.json)):

- Opening grows peak memory by 0.96x to 1.08x the file size, not 2x: the
  reader-backed handle does not read the file into memory.
- GlassWork's host hashes the file with `ring`: 21.0 to 33.8 ms against 99.9 to
  154.2 ms for portable `sha2` (0.21x to 0.22x). Opening took 28.9 to 83.0 ms
  across interleaved runs, down from 113.3 to 188.7 ms. The core keeps
  portable `sha2` for `PdfRevision::of`, so the SDK takes no C or assembly
  dependency.
- The page walk at open costs 1.01x to 1.02x the file size in peak memory.
  Reading page sizes without loading pages would not lower it, because the
  text-layer check loads every page of a scan anyway; that change was refuted
  and not made.

The text-layer check behind `capabilities` stops at the first character on a
text document. On a 1,000-page image-only document it costs about one more
page walk: 0.90x to 1.04x the time of `pages()`
([pdf-W0 record](evidence/2026-09-28-pdf-w0-honesty.json), `text_layer_cost`).

## Reader costs by page count

The bench (`bench/`) prints what the core costs per reader interaction,
through its public API, in a release build with the profile GlassWork ships:

```sh
export GLASSPDF_PDFIUM_LIB_DIR=/dir/holding/libpdfium
cargo run --release --locked --manifest-path bench/Cargo.toml
```

Run on 2026-12-04 on a 10-core Apple M4 (macOS arm64) with one other build
running. Each time is a median of at least five runs; the last row is one
run:

| Step | text, 14 pages, 82,620 bytes | text, 127 pages, 744,787 bytes | text, 378 pages, 2,216,998 bytes |
|---|---:|---:|---:|
| `open(bytes)`: hash, parse, walk every page | 2.8 ms | 23.7 ms | 69.9 ms |
| `open_reader` (lazy): parse only | 0.02 ms | 0.05 ms | 0.11 ms |
| `pages()`: walk every page | 2.4 ms | 21.9 ms | 65.2 ms |
| `plain_text()`: every page's text | 9.5 ms | 85.8 ms | 253.0 ms |
| Import-like: lazy open + `pages()` + `plain_text()` | 12.3 ms | 109.3 ms | 319.4 ms |
| Reader-open-like: `open(bytes)` + capabilities + permissions + `pages()` | 5.9 ms | 46.3 ms | 132.0 ms |
| Before the first render request (the two rows above) | 18 ms | 156 ms | 451 ms |
| First frame: page 1 at 224 px on an open handle | 0.92 ms | 0.93 ms | 0.94 ms |
| One page at 1,700 px: rasterize + PNG encode | 12.1 ms | 12.6 ms | 12.5 ms |
| of which rasterize / encode | 4.9 / 7.2 ms | 5.4 / 7.1 ms | 5.4 / 7.1 ms |
| Page content (text spans, links, annotations) | 0.8 ms | 0.8 ms | 0.8 ms |
| Search, word absent (walks every page) | 9.7 ms | 85.5 ms | 254.2 ms |
| 20 pages at 1,700 px: one thread / four threads on one handle | 168 / 83 ms (14 pages) | 243 / 95 ms (20 pages) | 250 / 93 ms (20 pages) |

- **A reader-backed open walks no page**: 0.11 ms at 378 pages, against
  69.9 ms for `open(bytes)`.
- **A walk grows with the page count; one page does not.** The first frame
  and one 1,700 px page cost the same at 14 pages and at 378.
- **GlassWork passes over every page four times before its first render
  request.** Its import reads the pages and then their text; its reader's
  open walks the pages twice more. "Import-like" and "reader-open-like"
  repeat those two call sequences.
- **Four threads on one handle render 20 pages in about 0.4 of the time.**
  Only the PNG encodes overlap, because every PDFium call takes the
  process-wide guard.

The bench generates its PDFs (`bench/src/text_pdf.rs`): about 420 words a
page in one standard font. Nothing is committed, and equal arguments give
equal bytes. Name files to measure them instead (`... -- report.pdf`);
`--json` prints the raw samples. LibreOffice conversions of a memo of the
same length, with embedded fonts and tables, measured the same day:

| Step | memo-10p.pdf, 14 pages, 148,015 bytes | memo-100p.pdf, 127 pages, 1,149,011 bytes | memo-300p.pdf, 378 pages, 3,384,979 bytes |
|---|---:|---:|---:|
| `open(bytes)`: hash, parse, walk every page | 8.8 ms | 79.7 ms | 233.1 ms |
| `open_reader` (lazy): parse only | 0.10 ms | 0.29 ms | 0.84 ms |
| `pages()`: walk every page | 7.9 ms | 75.2 ms | 223.5 ms |
| `plain_text()`: every page's text | 14.3 ms | 133.1 ms | 409.4 ms |
| Import-like: lazy open + `pages()` + `plain_text()` | 23.0 ms | 212.2 ms | 626.0 ms |
| Reader-open-like: `open(bytes)` + capabilities + permissions + `pages()` | 17.8 ms | 155.8 ms | 460.5 ms |
| Before the first render request (the two rows above) | 41 ms | 368 ms | 1,086 ms |
| First frame: page 1 at 224 px on an open handle | 1.08 ms | 1.09 ms | 1.09 ms |
| One page at 1,700 px: rasterize + PNG encode | 11.7 ms | 12.8 ms | 12.7 ms |
| of which rasterize / encode | 4.9 / 6.8 ms | 5.9 / 6.9 ms | 6.0 / 6.7 ms |
| Page content (text spans, links, annotations) | 1.1 ms | 1.1 ms | 1.1 ms |
| Search, word absent (walks every page) | 14.1 ms | 135.7 ms | 399.2 ms |
| 20 pages at 1,700 px: one thread / four threads on one handle | 163 / 70 ms (14 pages) | 263 / 122 ms (20 pages) | 275 / 116 ms (20 pages) |

Their page walk costs 3.3 to 3.4 times as much, and the work before the
first render request 2.3 to 2.4 times as much.

## Memory bounds

| Bound | Value | Source |
|---|---|---|
| One render | 20,480,000 pixels | `PdfLimits::max_render_pixels` |
| One edit session's history | 32 revisions within 128 MiB | `PdfSessionLimits::default()` |
| The agent server's retained bytes | 512 MiB | `PdfToolLimits::default()` |
| GlassWork's reader: one resident file | 8 MiB, accounted at 5x | `RESIDENT_FILE_LIMIT_BYTES`, `RESIDENT_COST_MULTIPLIER` (`apps/desktop/src-tauri/src/pdf_handles.rs` in GlassWork) |
| GlassWork's reader: every resident file | 128 MiB | `RESIDENT_BUDGET_BYTES` (same file) |
| GlassWork's undo histories | 128 MiB beside the reader's, at most 8 documents | `WORKING_HISTORY_BUDGET_BYTES`, `MAX_WORKING_HISTORIES` (`apps/desktop/src-tauri/src/commands/glass_pdf.rs` in GlassWork) |

Together GlassWork's reader and its histories hold about 256 MiB of PDF
memory at most.

The fork's `close` patch stopped a leak: before it, each `free_text`
annotation leaked 316 to 376 KB (about 100 MB after 300 annotations in one
session); after it, 0 to 86 KB per call
(`vendor/pdfium-render/PATCHES.md`).

## Hostile input

The 240-case hostile corpus ran in 16.27 s; each batch of 40 child processes
peaked at 152 to 223 MiB
([pdf-05 record](evidence/2026-09-28-pdf-05-hostile-input.json)). Neither
number is asserted.

## Not measured

- Linux and Windows: every number above is macOS arm64. The SDK workflow runs
  the growth gates on Linux in CI only, and it has not run for this branch;
  Windows is out of scope.
- Real large files: the donated scan (row 3) and 100-page file (row 8) of the
  corpus are absent, so no real-world open or search time is recorded
  (`crates/glasspdf-core/fixtures/pdf/README.md`).
- The GlassWork reader's end-to-end latency (click to pixels).
