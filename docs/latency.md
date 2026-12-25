# Latency

GlassWork measures what its four substrates cost with four instruments: a
bench for each core, the GlassSheet latency tables, a browser probe, and
timings the app records as it runs. Gates hold each cost's growth in pull
requests. No instrument changes what the app does, and no measurement leaves
the machine.

## Commands

Run each from the repository root. Each prints markdown tables.

| Substrate | Command | Prints |
|---|---|---|
| GlassDocx | `cargo run --release --locked --manifest-path packages/glassdocx/bench/Cargo.toml` | Core: open, one typing edit and ten edits in a row, by document length |
| | `corepack pnpm --dir apps/desktop latency:probe docx` | Reader: open, Bold, autosave and typing, by document length |
| GlassPDF | `cargo run --release --locked --manifest-path packages/glasspdf/bench/Cargo.toml` | Core: open, lazy open, page walk, text, first frame, page render and search, by page count |
| | `corepack pnpm --dir apps/desktop latency:probe pdf-decode` | Webview: decoding a rendered page, by width |
| GlassSlides | `cargo run --release --locked --manifest-path packages/glassslides/bench/Cargo.toml` | Core: open, slide draw and PNG render, by deck |
| GlassSheet | `(cd apps/desktop/src-tauri && cargo test --release --lib -- --ignored --nocapture --exact spreadsheet::performance::print_latency_tables)` | Lifecycle, a steady-state edit by stage, other edits and reads, and column-width changes, by workbook |
| | `corepack pnpm --dir apps/desktop latency:probe grid` | Grid: click, arrow keys, typing and scroll, by visible cells |
| Every gate | `corepack pnpm --dir apps/desktop latency:gates` | Each gate's two timings, and pass or fail |

- A bench measures your own files when you name them: `... -- report.docx`.
  `--json` prints its raw samples.
- The GlassPDF bench and the PDF decode probe need
  `GLASSPDF_PDFIUM_LIB_DIR`, the directory that holds `libpdfium`
  ([resources/pdfium/README.md](../resources/pdfium/README.md)). Without it
  the probe skips its PDF test.
- The GlassSheet command builds the desktop crate's tests in release, about
  nine minutes on the reference machine, and needs `apps/desktop/dist`
  (`corepack pnpm build`, or `mkdir -p apps/desktop/dist`).
- `latency:probe` with no name runs every probe. It builds the production
  bundle, the benches and a release CLI for each core it drives, then runs
  in Chromium and in WebKit (`--project=chromium` for one engine;
  `corepack pnpm --dir apps/desktop exec playwright install chromium webkit`
  once). Each test also writes its raw samples to
  `apps/desktop/test-results/<test>/latency.json`.
- Nothing is committed: each bench generates its documents, and equal
  arguments give equal bytes.

## Reading the numbers

- **Rust numbers** are release builds with the desktop's release settings,
  through each core's public API, so a bench prints the cost the app pays.
  A time is a median unless its table says it is one run.
- **Browser numbers** come from the production bundle (`vite build`, served
  by `vite preview`) in headless Chromium and in Playwright's WebKit, with
  Tauri mocked. They time webview work only: IPC and Rust come on top. The
  DOCX reader runs against the real core through a bridge that starts the
  CLI once per command, so a wall time that spans a command overstates the
  app. Frame gaps, per-key costs and the viewer's own render time do not
  depend on the bridge.
- **Playwright's WebKit is not the app's WKWebView.** It is the same engine
  family at another revision. Its numbers rank changes; they do not predict
  the app.
- **Blocked and dropped time.** A probe samples every frame gap. *Blocked*
  time is the sum of the gaps over 50 ms. *Dropped* time is, for each gap of
  two frames or more, the part beyond one frame; a gate compares it, because
  it moves smoothly where blocked time jumps from zero at 50 ms.
- **Machine state moves a short burst about threefold.** An arrow key is
  a burst of work after an idle gap, and it ran faster on a busy machine:
  2.2 ms beside eight busy loops against 6.1 to 6.2 ms without them, in
  Chromium at 322 cells, on one bundle minutes apart (WebKit: 2.8 ms against
  6.1 to 7.6 ms). The ratio between two window sizes held: 1.56x busy, 1.44x
  to 1.63x quiet. A freeze of a second or more read the same beside the
  busy loops, and stretched up to twofold while another build and test run
  shared the machine (the 300-page Bold in WebKit: 9.5 s against 4.6 s).
  Compare absolute numbers within one run only. Each report carries `calibrationMs`, a fixed
  loop timed as its window opens: 6 to 7 ms busy and 9 to 13 ms quiet in
  Chromium.
- **A probe costs what it observes.** A document-wide `MutationObserver`
  doubled WebKit's freeze on one Bold in the 300-page memo: 4,883 ms blocked
  without it and 10,276 ms with it, in one run on 2026-12-04 (Chromium:
  1,675 ms and 1,450 ms, no effect). The probe observes the thumbnail
  sidebar only, to count its refreshes.

## Recorded numbers

Recorded on 2026-12-04 at commit `49390bb8`, on one machine: a MacBook Pro
(Apple M4, 10 cores, 16 GB, macOS 15.7.7), release builds, load average 3 to
6. Each table comes from the command named above it. Times are observations,
not guarantees.

### Cores

Each core's doc holds its bench table:
[GlassDocx](../packages/glassdocx/docs/performance.md),
[GlassPDF](../packages/glasspdf/docs/performance.md#reader-costs-by-page-count),
[GlassSlides](../packages/glassslides/docs/performance.md#bench).

### GlassSheet

`print_latency_tables`, one run of five generated workbooks, 80 s. The
steady-state edit is the median of 60 value edits to distinct cells after
warm-up, each writing a value the cell does not hold. Each workbook is then
exported and reopened, so the second row of a pair has a retained source
package.

#### Lifecycle

| Workload | Import | Warm | First fetch (one row) | Single-cell edit | Undo | Export | Reopen |
|---|---:|---:|---:|---:|---:|---:|---:|
| F-small-finance: 50,000 cells, 10,000 formulas | 366 ms | 302 ms | 18.7 ms | 25.6 ms | 10.6 ms | 190 ms | 406 ms |
| F-formula-100k: 120,000 cells, 100,000 formulas | 903 ms | 668 ms | 19.2 ms | 28.6 ms | 25.6 ms | 447 ms | 1037 ms |
| D-dense-1m: 1,000,000 cells, 0 formulas | 5289 ms | 5.0 ms | 20.3 ms | 14.8 ms | 13.4 ms | 1581 ms | 6125 ms |
| S-sparse-1m: 100,000 cells, 0 formulas | 573 ms | 251 ms | 20.3 ms | 11.9 ms | 8.7 ms | 266 ms | 679 ms |
| M-mixed-large: 1,100,000 cells, 100,000 formulas | 6167 ms | 1001 ms | 23.2 ms | 30.2 ms | 23.1 ms | 2083 ms | 7200 ms |

#### Steady-state edit, by stage (p50)

| Workbook | Retained file | Edit p50 / p95 | Projection statements | of which cell upsert / dependency rewrite | Commit | Session (`require_model`) | Cold formula island | Cell styles read | Ledger append |
|---|---:|---:|---:|---:|---:|---:|---:|---:|---:|
| F-small-finance: 50,000 cells (full-engine) | none | 9.9 / 10.8 ms | 7.72 ms | 5.28 ms / 2.28 ms | 0.45 ms | 0.03 ms | n/a | 0.89 ms | 0.05 ms |
| F-small-finance: 50,000 cells (full-engine) | 314,315 bytes | 10.5 / 11.2 ms | 7.59 ms | 5.25 ms / 2.23 ms | 0.46 ms | 0.85 ms | n/a | 0.87 ms | 0.05 ms |
| F-formula-100k: 120,000 cells (cold-value-island) | none | 25.1 / 26.3 ms | 10.69 ms | 5.97 ms / 4.51 ms | 0.82 ms | 0.03 ms | 10.51 ms | 0.35 ms | 0.06 ms |
| F-formula-100k: 120,000 cells (cold-value-island) | 795,426 bytes | 26.1 / 28.0 ms | 10.06 ms | 5.65 ms / 4.25 ms | 0.78 ms | 1.96 ms | 10.34 ms | 0.32 ms | 0.05 ms |
| D-dense-1m: 1,000,000 cells (cold-value-island) | none | 13.6 / 14.6 ms | 8.94 ms | 8.03 ms / 0.70 ms | 0.26 ms | 0.03 ms | n/a | 0.34 ms | 0.05 ms |
| D-dense-1m: 1,000,000 cells (cold-value-island) | 3,003,581 bytes | 20.0 / 20.7 ms | 8.48 ms | 7.62 ms / 0.69 ms | 0.26 ms | 7.15 ms | n/a | 0.34 ms | 0.05 ms |
| S-sparse-1m: 100,000 cells (full-engine) | none | 8.3 / 9.4 ms | 6.02 ms | 5.02 ms / 0.69 ms | 0.75 ms | 0.02 ms | n/a | 0.38 ms | 0.04 ms |
| S-sparse-1m: 100,000 cells (full-engine) | 689,603 bytes | 10.3 / 11.1 ms | 6.03 ms | 4.98 ms / 0.73 ms | 1.07 ms | 1.89 ms | n/a | 0.35 ms | 0.04 ms |
| M-mixed-large: 1,100,000 cells (cold-value-island) | none | 23.1 / 25.6 ms | 12.37 ms | 8.17 ms / 4.05 ms | 0.59 ms | 0.03 ms | 5.52 ms | 0.80 ms | 0.05 ms |
| M-mixed-large: 1,100,000 cells (cold-value-island) | 4,114,185 bytes | 33.7 / 35.4 ms | 12.63 ms | 8.36 ms / 4.15 ms | 0.66 ms | 9.74 ms | 5.70 ms | 0.83 ms | 0.06 ms |

#### Other edits and reads (p50)

| Workbook | Retained file | Edit after a formula edit | Edit after that | Dependency-index rebuild | Warm 256 x 64 fetch p50 / p95 (cells returned) | `require_model` alone | Edit that changes nothing |
|---|---:|---:|---:|---:|---:|---:|---:|
| F-small-finance: 50,000 cells (full-engine) | none | 23.3 ms | 9.5 ms | 13.2 ms | 4.1 / 5.7 ms (1,280) | 0.01 ms | 0.8 ms |
| F-small-finance: 50,000 cells (full-engine) | 314,315 bytes | 25.2 ms | 11.0 ms | 13.6 ms | 4.1 / 5.5 ms (1,280) | 0.78 ms | 1.6 ms |
| F-formula-100k: 120,000 cells (cold-value-island) | none | 25.1 ms | 25.3 ms | n/a | 5.2 / 6.3 ms (1,536) | 0.00 ms | 13.2 ms |
| F-formula-100k: 120,000 cells (cold-value-island) | 795,426 bytes | 26.0 ms | 26.1 ms | n/a | 4.9 / 5.9 ms (1,536) | 1.90 ms | 14.8 ms |
| D-dense-1m: 1,000,000 cells (cold-value-island) | none | 14.1 ms | 14.5 ms | n/a | 8.0 / 8.5 ms (5,120) | 0.00 ms | 4.1 ms |
| D-dense-1m: 1,000,000 cells (cold-value-island) | 3,003,581 bytes | 20.4 ms | 20.3 ms | n/a | 7.7 / 8.3 ms (5,120) | 6.96 ms | 11.0 ms |
| S-sparse-1m: 100,000 cells (full-engine) | none | 10.6 ms | 9.2 ms | 1.2 ms | 4.7 / 5.2 ms (25) | 0.00 ms | 1.2 ms |
| S-sparse-1m: 100,000 cells (full-engine) | 689,603 bytes | 12.1 ms | 10.9 ms | 1.2 ms | 4.8 / 5.4 ms (25) | 1.79 ms | 3.0 ms |
| M-mixed-large: 1,100,000 cells (cold-value-island) | none | 23.8 ms | 23.7 ms | n/a | 7.9 / 11.7 ms (5,632) | 0.00 ms | 9.2 ms |
| M-mixed-large: 1,100,000 cells (cold-value-island) | 4,114,185 bytes | 34.8 ms | 34.5 ms | n/a | 8.2 / 9.9 ms (5,632) | 9.48 ms | 19.5 ms |

#### Column-width changes

| Workbook | First, then the next two | of the first: hydrating the engine |
|---|---:|---:|
| F-small-finance: 50,000 cells | 2.1 ms, 1.6 ms, 1.6 ms | 0 ms |
| F-formula-100k: 120,000 cells | 782.1 ms, 1.9 ms, 2.1 ms | 780 ms |
| D-dense-1m: 1,000,000 cells | 2561.9 ms, 1.8 ms, 1.6 ms | 2559 ms |
| S-sparse-1m: 100,000 cells | 2.2 ms, 2.3 ms, 1.9 ms | 0 ms |
| M-mixed-large: 1,100,000 cells | 7838.0 ms, 1.8 ms, 1.7 ms | 7835 ms |

- **The projection write is the largest stage of every edit**: 43% to 78%
  of the steady-state p50. It is the statements, not the commit, which
  costs 0.26 ms to 1.07 ms.
- **The session check grows with the retained file**: 0.85 ms at 314 KB and
  9.74 ms at 4.1 MB, 2.4 to 2.7 ms a megabyte, on every edit.
- **A first edit hides the steady state.** On F-small-finance the first
  edit costs 25.6 ms and a steady-state one 9.9 ms: the first builds the
  dependency index, as the edit after a formula edit does (13.2 ms of
  23.3 ms).
- **The first column-width change on a cold workbook hydrates the engine**:
  0.8 s at 120,000 cells and 7.8 s at 1,100,000. The next costs 2 ms.
- **An edit that changes nothing is not an edit**: 0.8 ms against 9.9 ms.
  The harness fails a measured edit that changes no cell.

### DOCX reader in the webview

`latency:probe docx`: each memo opened once, six keys typed, the autosave
they start waited out, then one word made Bold. Times in milliseconds; one
run per row, so read a difference under a fifth as noise.

| Document | Sections / thumbnails | Engine | Open: blocked (longest gap) | Bold: blocked (longest gap) | Bold: thumbnail refreshes | Bold: viewer render | Autosave: longest gap | Typing: per key (p50) |
|---|---:|---|---:|---:|---:|---:|---:|---:|
| memo-10p | 1 / 1 | chromium | 0.0 (33.3) ms | 0.0 (16.7) ms | 2 | 12.6 ms | 10.3 ms | 5.8 ms |
| memo-100p | 1 / 1 | chromium | 275 (275) ms | 358 (217) ms | 2 | 94.0 ms | 25.0 ms | 14.0 ms |
| memo-300p | 1 / 1 | chromium | 808 (808) ms | 1,100 (667) ms | 2 | 294 ms | 66.6 ms | 45.8 ms |
| memo-10p-paged | 8 / 8 | chromium | 0.0 (33.3) ms | 0.0 (25.0) ms | 16 | 14.5 ms | 10.4 ms | 4.5 ms |
| memo-100p-paged | 69 / 69 | chromium | 275 (275) ms | 325 (225) ms | 138 | 133 ms | 16.6 ms | 12.3 ms |
| memo-300p-paged | 201 / 201 | chromium | 908 (908) ms | 1,317 (975) ms | 402 | 618 ms | 58.4 ms | 26.5 ms |
| memo-10p | 1 / 1 | webkit | 131 (79.0) ms | 141 (88.0) ms | 2 | 43.0 ms | 51.0 ms | 4.0 ms |
| memo-100p | 1 / 1 | webkit | 842 (513) ms | 1,092 (790) ms | 2 | 406 ms | 53.0 ms | 12.0 ms |
| memo-300p | 1 / 1 | webkit | 2,496 (1,522) ms | 3,168 (2,413) ms | 2 | 1,233 ms | 182 ms | 36.0 ms |
| memo-10p-paged | 8 / 8 | webkit | 88.0 (88.0) ms | 94.0 (94.0) ms | 16 | 47.0 ms | 40.0 ms | 6.0 ms |
| memo-100p-paged | 69 / 69 | webkit | 974 (648) ms | 1,241 (864) ms | 138 | 453 ms | 54.0 ms | 8.0 ms |
| memo-300p-paged | 201 / 201 | webkit | 3,819 (2,416) ms | 4,486 (2,949) ms | 402 | 1,318 ms | 181 ms | 17.0 ms |

A memo without page breaks renders as one tall page section; a "paged" memo
starts a new page about every 500 words, so the reader builds one section
and one sidebar thumbnail a page.

The table predates `patchParagraphs`: every Bold in it laid the whole
document out again. A Bold in a few plain body paragraphs now redraws those
alone. Before and after, on 2026-12-23, in Chromium on a 4-core Linux
container (another machine than the table's, so compare within this table
only; one run per side, `latency:probe docx`; WebKit not measured):

| Document | Bold: blocked (longest gap), before | After | Viewer, before | After |
|---|---:|---:|---:|---:|
| memo-10p | 0.0 (50.0) ms | 0.0 (49.9) ms | 41.9 ms | 20.3 ms |
| memo-100p | 800 (333) ms | 517 (283) ms | 208 ms | 100 ms |
| memo-300p | 2,300 (1,000) ms | 1,867 (917) ms | 697 ms | 167 ms |
| memo-10p-paged | 0.0 (33.3) ms | 0.0 (33.3) ms | 30.5 ms | 18.9 ms |
| memo-100p-paged | 217 (217) ms | 83.3 (83.3) ms | 222 ms | 98.9 ms |
| memo-300p-paged | 800 (633) ms | 400 (233) ms | 572 ms | 226 ms |

- **A patched Bold still grows with the document**: the saved file is parsed
  whole, and typing is switched on again over every paragraph.
- **A memo without page breaks gains least**: it is one page section, so its
  one thumbnail is a copy of the whole document (316 ms of script in one
  profile at 300 pages), and the browser lays that one page out again.
- **An edit the patch refuses costs what it did, or slightly more**: a Bold
  in a table cell at 300 pages, paged, froze 1.14x as long as on the base in
  one paired run (683 ms against 600 ms), just past the 1.09x that two builds
  of one tree have measured.
- **A key costs more in a longer document**: 4.5 ms at 10 pages and 26.5 ms
  at 300 in Chromium, paged.

### Grid in the webview

`latency:probe grid`: 20 clicks, 32 arrow keys, 8 typed-and-committed
edits and 24 wheel steps in each window. The mock answers IPC at once, so
these are frontend costs. A 1440 x 900 window shows 322 cells and a
2560 x 1400 one 851.

| Cells | Engine | Click: dispatch p50 / p95 | Arrow: dispatch p50 / p95 | Arrow: per-key work p50 | Typing: `input` dispatch p50 | Edit start or commit: `keydown` dispatch p95 / max | Scroll: work per event p50 / p95 | Scroll: frames over 33 / 50 ms of all | Scroll: frame gap p95 / worst |
|---:|---|---:|---:|---:|---:|---:|---:|---:|---:|
| 322 | chromium | 5.8 / 7.9 ms | 7.3 / 8.2 ms | 12.2 ms | 2.5 ms | 26.2 / 27.2 ms | 14.8 / 18.5 ms | 0 / 0 of 789 | 10.2 / 17.1 ms |
| 851 | chromium | 11.1 / 12.9 ms | 12.3 / 12.9 ms | 17.6 ms | 2.8 ms | 34.5 / 41.9 ms | 18.0 / 26.3 ms | 0 / 0 of 743 | 10.2 / 26.6 ms |
| 322 | webkit | 6.0 / 10.0 ms | 9.0 / 10.0 ms | 9.0 ms | 3.0 ms | 28.0 / 33.0 ms | 37.0 / 40.0 ms | 23 / 0 of 393 | 40.0 / 47.0 ms |
| 851 | webkit | 7.0 / 10.0 ms | 11.0 / 13.0 ms | 11.0 ms | 4.0 ms | 33.0 / 34.0 ms | 46.0 / 54.0 ms | 22 / 10 of 384 | 39.0 / 58.0 ms |

- **An arrow key costs what the window shows**: 1.7 times as much at 851
  cells as at 322 in Chromium, and 1.2 times in WebKit.
- **WebKit drops frames while scrolling; Chromium does not**: 22 or 23
  frames over 33 ms of about 390 in WebKit, none in Chromium.

### PDF page decode in the webview

`latency:probe pdf-decode`: one page of the generated 14-page PDF, rendered
by the GlassPDF CLI at four widths; `image.decode()` on a blank page; median
of 15.

| Width | PNG bytes | Chromium | WebKit |
|---:|---:|---:|---:|
| 224 px | 68,313 | 0.4 ms | 1.0 ms |
| 850 px | 582,037 | 2.6 ms | 5.0 ms |
| 1,700 px | 1,433,046 | 8.4 ms | 16.0 ms |
| 2,550 px | 2,238,632 | 22.3 ms | 36.0 ms |

## Timings the app records

Each Workbench surface records two User Timing measures, named
`glasswork:<surface>:<interaction>` (`apps/desktop/src/lib/latency.ts`). A
measure runs from the start of the user's wait to the first frame painted
after the result reached the page. Its `detail` holds the stages inside, in
milliseconds.

| Measure | Runs from | To the frame after | Stages |
|---|---|---|---|
| `glasswork:docx:open` | The reader asks for the document | The viewer renders it | `readMs`: opening the document and reading its bytes; `renderMs`: the viewer's render |
| `glasswork:docx:edit` | A ribbon or dialog edit starts | The page shows the edit: the paragraphs it changed are redrawn, or re-rendered pages replace the old ones | `applyMs`: the edit, its save included; `renderMs`: the viewer's patch or render |
| `glasswork:pdf:open` | The reader asks for the document | The first page image loads | `openMs`: the open command |
| `glasswork:pdf:edit` | An edit starts | The first page image of the version it wrote loads | `applyMs`; `openMs`: reopening that version |
| `glasswork:slides:open` | The reader asks for the deck | The slide image is decoded | `openMs` |
| `glasswork:slides:edit` | A batch is applied | The slide image of the result is decoded | `applyMs`; `openMs` when the batch wrote a new version |
| `glasswork:sheet:open` | The grid binds a model | Its first block of cells arrives | None |
| `glasswork:sheet:edit` | A cell commit or other model edit starts | Its result is applied | `applyMs` |

Typing in a DOCX records no measure: the reader does not re-render a
keystroke. The probe times typing by its `input` events instead.

Read the measures in the webview's console:

```js
performance.getEntriesByType('measure').filter((entry) => entry.name.startsWith('glasswork:'))
```

The page keeps at most 50 of each name.

On the Rust side every substrate command carries a `tracing` span on the
`latency` target. `RUST_LOG=latency=debug` prints one line as each command
returns, with its busy and idle time, and one `spreadsheet apply` line per
applied batch with its strategy and the duration of each stage
(`SpreadsheetApplyStages` in `apps/desktop/src-tauri/src/spreadsheet/apply.rs`).

Nothing leaves the machine. The measures live in the page's performance
timeline. The spans print to standard output, and only when asked: the log
file, which a crash report quotes, keeps nothing below info. A span records
its command's name and time, never an argument.

## Gates

Every gate divides one timing by another taken in the same run, so a slow
runner cannot fail one. None is a wall-clock budget. A growth gate times the
same work at two sizes. A paired gate times the same work on this checkout's
bundle and on another commit's. Load that changes during a run can still
stretch one side, so each gate alternates its sides or keeps the fastest of
several rounds.

| Gate | Compares | Bound |
|---|---|---|
| `docx @gate`, growth (`apps/desktop/e2e-latency/docx.spec.ts`) | Dropped-frame time of one Bold in a table cell, which is drawn by a full render, in a 300-page memo (201 page sections) against a 75-page memo (52): the fastest of up to three rounds, stopping at the first that fits | 8x |
| `grid @gate`, growth (`grid.spec.ts`) | An arrow key's dispatch in a window showing 851 cells against 322, in four alternating rounds of 12 keys | 2.0x in Chromium, 1.8x in WebKit, plus 0.5 ms |
| `docx @gate`, patch | In a 300-page memo, a Bold in the body, which redraws its paragraph alone, against one in a table cell: two alternating rounds, the faster of each side | 0.75x |
| `docx @gate`, paired | The 300-page Bold on this bundle against the base's, in the body and in a table cell: two alternating rounds, the faster of each side | 1.5x |
| `grid @gate`, paired | An arrow key at 851 cells on this bundle against the base's, in four alternating rounds of 12 keys | 1.5x plus 0.5 ms |
| `marks @gate` (`marks.spec.ts`) | Nothing: it checks the instruments | Each surface records its open and its edit, with their stages |
| `costs_keep_their_growth_class` (`packages/glassdocx/crates/glassdocx-core/tests/perf.rs`) | Open, and one typing edit, at 4,000 paragraphs against 1,000; one typing edit against opening the same document | 8x; 8x; 2.7 opens |
| `driver_edit_cost_grows_with_the_cells_it_changes` (`apps/desktop/src-tauri/src/spreadsheet/performance.rs`) | One edit of an input that feeds five formula columns, and its part before the write, at 2,000 rows against 500: the fastest of three rounds each; that part against the write | 8x; 8x; 2 writes |

The browser gates run in `.github/workflows/substrate-latency.yml`, in
Chromium on Linux and in WebKit on macOS. On a pull request the workflow
also builds the base commit's bundle for the paired gates; without a base
they skip. A paired gate also skips a base it cannot compare with: one that
does not open under this checkout's mock, or, for the DOCX gate, one built
before the reader recorded its measures. The core guard runs in every
`cargo test` of GlassDocx, and the GlassSheet one in every `cargo test` of
the desktop crate.

To run the paired gates against any other commit, build its bundle and name
the directory:

```bash
corepack pnpm --dir ../base-checkout/apps/desktop build
GLASSWORK_LATENCY_BASE_DIST="$PWD/../base-checkout/apps/desktop/dist" corepack pnpm --dir apps/desktop latency:gates
```

### What each kind sees

A growth gate fails a cost that starts to grow faster with its input. It
cannot see a change that slows both sizes alike. A paired gate sees that
change, and needs a base to compare with.

- **The DOCX growth bound is the repo's linear class**: for a 4x step, the
  geometric midpoint of linear growth (4x) and quadratic (16x). The freeze
  grows 5.6x to 6.0x in Chromium and 5.2x to 5.3x in WebKit on a quiet
  machine, so the bound sits above both and under twice either.
- **The DOCX growth gate bolds a table cell**, which still takes a full
  render. In the body the patch leaves the 75-page memo 0 to 33 ms of dropped
  frames, too few to divide by: with nothing slower, that ratio read 6.0x to
  infinity over six runs on 2026-12-23 and failed three. In a table cell it
  read 3.2x to 5.7x over five runs, so the bound stays.
- **The DOCX patch bound tells a patch from a full render.** Over three runs
  a Bold in the body froze 0.31x to 0.41x as long as one in a table cell;
  on a bundle without the patch, 1.06x.
- **The DOCX growth gate takes up to three rounds.** While another build
  and test run shared the machine, one round read up to 7.4x in Chromium
  and 6.9x in WebKit: the long document's freeze stretched more than the
  short one's. Each side keeps its fastest round, as the repo's Rust guards
  do; a real regression is there in every round.
- **The grid growth bounds are measured.** Across seven runs an arrow key
  cost 1.44 to 1.73 times as much at 851 cells as at 322 in Chromium and
  1.20 to 1.57 times in WebKit, whose clock ticks in whole milliseconds.
  Each bound sits between its engine's largest growth and what the
  size-dependent seed measured there. Work that followed only the selection
  would give 1x. Lower a bound when a change lowers the growth.
- **The paired allowance is 1.5x.** One bundle served twice measured 0.85x
  to 1.09x of itself, so 1.5x passes noise and fails an interaction made
  twice as slow.
- **The short DOCX memo is 75 pages on purpose.** A Bold in a 30-page memo
  is a burst of under 100 ms; its cost moved by a third with the machine's
  state, and the 300-to-30 ratio moved between 13x and 21x with it.

GlassSheet has no duration gate. Its launch-size run takes 80 s in release,
too long for every test run, and no ratio between two compact workbooks is
calibrated. Every desktop `cargo test` checks instead that the report holds
each stage of a steady-state edit, with and without a retained source
package (`compact_interactive_phase_reports_the_costs_a_first_edit_hides`).

### Mutation tests

Each gate was seeded with a regression, shown to fail, and the seed removed:
the grid gates on 2026-12-04, the DOCX growth and paired gates on
2026-12-19 (their Bold was in the body, and drawn in full), the DOCX patch
gate on 2026-12-23. A uniform seed makes the interaction twice as slow at every
size; a size-dependent seed makes it twice as slow at the large size and
less at the small one.

| Gate | Seed | Chromium | WebKit | Result |
|---|---|---:|---:|---|
| Grid, growth | None, seven runs | 1.44x to 1.73x | 1.20x to 1.57x | Pass |
| | Size-dependent | 2.87x | 2.14x | Fail |
| | Uniform | 1.71x | 1.53x | Pass: it cannot see it |
| Grid, paired | None, three runs | 0.85x to 1.04x | 0.99x to 1.01x | Pass |
| | Size-dependent | 2.03x | 2.10x | Fail |
| | Uniform | 2.03x | 2.15x | Fail |
| DOCX, growth | None, five runs | 5.64x to 7.42x | 5.16x to 6.94x | Pass |
| | Size-dependent | 11.77x after three rounds | 10.07x after three rounds | Fail |
| | Uniform | 7.70x | 4.46x | Pass: it cannot see it |
| DOCX, patch | None, three runs | 0.31x to 0.41x | Not measured | Pass |
| | The patch absent | 1.06x | Not measured | Fail |
| DOCX, paired | None, five runs | 0.91x to 1.09x | 0.95x to 1.01x | Pass |
| | Size-dependent | 2.28x | 2.10x | Fail |
| | Uniform | 2.46x | 2.10x | Fail |

The GlassDocx core guard's seeds are in
[its doc](../packages/glassdocx/docs/performance.md#guarded-in-every-cargo-test).

Contract locks keep the wiring (`apps/desktop/src-tauri/tests/contract_locks.rs`,
LATENCY LOCKS): every substrate command carries the span; the workflow runs
the gates in both engines through the package script and names the base
bundle to them; every latency spec is tagged `@gate` or `@probe`; the
latency specs stay out of the default `e2e` run; each command in the table
at the top names something that exists; and each bench builds with the
desktop's release settings. Each lock was seeded too.

## Not measured

- **GlassWork's own webview.** The probe runs Playwright's Chromium and
  WebKit. Nothing here ran in the packaged app's WKWebView, or in WebView2
  on Windows. The app's own measures are the instrument for that.
- **IPC and Rust inside a browser number.** The probe mocks Tauri.
- **Real documents.** Every input is generated.
- **Memory and power.**
