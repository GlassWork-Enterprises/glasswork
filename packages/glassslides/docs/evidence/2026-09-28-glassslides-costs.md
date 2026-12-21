# GlassSlides costs — 28 September 2026 (S25)

> Excerpt of a GlassWork run record, kept beside the doc that quotes
> it ([performance.md](../performance.md)): the sections that state
> measurements, verbatim apart from bracketed notes. The planning notes
> and the raw recorder output stay with the full record, outside the
> repository.

Measured before optimising anything, per the speed doctrine. This slice changes no product code. It adds a recording harness, growth guards, and the numbers below. S27 (cost reduction) and S28 (progress and cancellation) depend on these numbers.

Update (S27): findings 1, 3 and 4 are reduced; before and after numbers are in `2026-09-28-glassslides-cost-reduction.md`. Finding 2 is reduced only for a working version whose history the host holds, which renders without a reopen; the opened source before its first edit, and a history released to bound memory, still reopen on every slide change.

## Findings

1. **Every render response carries the same 1.1 MB of fonts.** 1,108,721 bytes of each text slide's 1,110,059–1,110,823-byte render payload (99.8%) is the embedded Inter `@font-face` CSS. It does not depend on the slide or the deck. The Rust side is cheap (0.36 ms to build the whole SVG); the webview side (IPC transfer, `JSON.parse`, `encodeURIComponent` into an `<img>` data URL, font decode) was **not measured**.
2. **The render command reopens the whole deck on every slide change.** On the three small decks measured through the command, reading and reopening the file took 78–95% of each `glass_slides_render` call. From the core numbers, the reopen would be about 97% of a render at 100 slides and 99.8% at 2,000 slides. These two percentages are derived from core timings, not measured through the command.
3. **Each edit in a transaction costs about three opens.** On a 100-slide deck the marginal cost was 27–33 ms per edit up to 50 edits (open: 10.2 ms). 100 edits took 3.1–4.2 s. Creating a 32-slide deck, a 96-edit transaction, took 1.4 s. One edit to a 2,000-slide deck took 0.68 s, and one edit to a 101 MiB photo deck took 0.87 s.
4. **Image previews dominate the open payload.** Base64 data URLs are 99.8% of the descriptor for 10 slides with 5 photos of about 2 MiB (14.1 MB of JSON), and 98.7% at the 16 MiB preview budget (20.0 MB of JSON, 7 previews). The budget counts raw bytes, so base64 makes the payload about a third larger. The UI opens the new version after every save, so each save pays this again.
5. **Opening is not slow at the limits measured.** 183 ms for 2,000 slides, the slide limit; 245 ms for a 101 MiB photo deck, near the 128 MiB source limit. Every multi-second path measured is an apply.
6. **Search, describe and PNG rendering are not material.** A full-deck search takes 1.0 ms at 2,000 slides and 7,000 shapes. Serialising the descriptor takes 4.6 ms at 2,000 slides. A 1280 px PNG takes 10 ms on text slides, and 20–24 ms with a photo, whatever the deck size.

## Machine and method

- Mac16,1, Apple M4 (10 cores), 16 GB, macOS 15.7.7 (24G720), rustc 1.98.1, `--release` profile.
- Other build lanes ran throughout, and load averages ranged from 6 to 30. Numbers are the fastest and the median of 3 or 5 runs in one process. Absolute times are therefore upper-ish. Ratios within one run, such as the reopen share and the growth guards, are the robust figures. Where runs disagreed, all runs are reported.
- **Decks.** The fixture `report.pptx` (2 slides). "Generated-N" decks clone its two slides alternately into N slides through `glass_opc::save_patched`, each slide with its own notes part. Odd-numbered slides clone slide 1 (title, body, a filled shape and a picture); even-numbered slides clone slide 2 (title, a table and a hyperlinked text box). The photo variants point the first 5 (or 50) picture clones at their own 840×840 deterministic-noise PNG of 2,117,868 bytes. "Created-N" decks come from `SlidesDocument::create`. See `packages/glassslides/crates/glassslides-core/tests/perf.rs`.
- **Operations.** "Open" is `SlidesDocument::open` from bytes. "Describe" is `serde_json::to_vec` of the descriptor, which is the `glass_slides_open` IPC payload, since Tauri serialises command results with serde_json. "Render SVG" is `render(0)` on an open document. "Render PNG" is `render_png(0, 1280)`. "Search scan" is a query that matches nothing, so it scans every shape. "Apply" retitles the first N slides, one real `set_text` edit per slide, and asserts the receipt passed.
- **Commands.**
  - Core: `cd packages/glassslides && CARGO_TARGET_DIR=$HOME/.cargo/lane-glassslides-pkg-target cargo test --locked --release -p glassslides-core --test perf -- --include-ignored --nocapture --test-threads=1`
  - Host: `cd apps/desktop/src-tauri && CARGO_TARGET_DIR=$HOME/.cargo/shared-target cargo test --release --lib commands::glass_slides -- --include-ignored --nocapture`, run twice through cargo and three times more through the built test binary (`glasswork_lib-* commands::glass_slides::perf --ignored --nocapture`).
  - Growth guards: `cd packages/glassslides && CARGO_TARGET_DIR=$HOME/.cargo/lane-glassslides-pkg-target cargo test --locked [--release] -p glassslides-core --test perf -- --nocapture`, which prints each guard's line to stderr.

## Core costs (run C, 20:51 EDT, load 15.3 → 13.4)

Times in ms, as fastest / median.

| Deck | Slides | Source bytes | Open | Descriptor JSON bytes | Describe | `plain_text` | Render SVG | Render PNG 1280 | Search scan | Apply one edit |
| --- | --: | --: | --: | --: | --: | --: | --: | --: | --: | --: |
| report.pptx | 2 | 60,751 | 1.32 / 1.36 | 8,009 | 0.006 | 0.31 | 0.35 | 10.45 | 0.0008 | 4.92 / 5.15 |
| generated-10 | 10 | 72,351 | 2.03 / 2.07 | 28,490 | 0.022 | 0.67 | 0.37 | 10.02 | 0.004 | 7.77 / 8.12 |
| generated-100 | 100 | 280,353 | 10.15 / 10.40 | 259,347 | 0.22 | 4.66 | 0.36 | 10.00 | 0.039 | 37.95 / 38.25 |
| generated-400 | 400 | 976,700 | 36.91 / 37.42 | 1,030,498 | 0.85 | 17.75 | 0.36 | 9.93 | 0.15 | 136.41 / 136.75 |
| generated-2000 | 2,000 | 4,700,141 | 182.80 / 183.99 | 5,150,060 | 4.65 | 92.13 | 0.36 | 10.41 | 1.02 | 676.83 / 678.61 |
| 10 slides, 5 photos | 10 | 10,663,940 | 27.78 / 28.32 | 14,147,088 | 5.31 | 3.49 | 2.70 | 19.81 | 0.004 | 97.56 / 100.59 |
| 100 slides, 50 photos | 100 | 106,196,328 | 245.16 / 247.94 | 20,027,922 | 7.38 | 33.94 | 2.84 | 23.62 | 0.040 | 869.95 / 885.21 |

- Open grows about linearly: 91 µs per slide between 10 and 2,000 slides. The descriptor is 2,575–2,593 bytes per slide without photos.
- Render payload: the SVG is 1,110,276 bytes on text slides, of which 1,108,721 are font CSS; the JSON response is 1,110,823. On a slide with a photo, the SVG is 3,933,996 bytes and the response 3,934,543.
- Image previews: the photo decks carry 5 previews (14,119,230 bytes of data URLs) and 7 previews (19,766,922 bytes). The other 43 photos stay retained without a preview, past the 16 MiB budget.
- Creating 32 slides with `SlidesDocument::create`: 1,412.36 / 1,646.05 ms.

## Apply against the number of edits (generated-100)

Fastest of 3 runs, in ms, from three separate runs.

| Edits | Run A (20:19, load 6.4 → 12.3) | Run B (20:41, load 13.5 → 10.5) | Run C (20:51) |
| --: | --: | --: | --: |
| 1 | 41.40 | 47.28 | 42.30 |
| 10 | 273.73 | 269.11 | 269.91 |
| 25 | 682.69 | 793.87 | 714.18 |
| 50 | 1,346.11 | 1,637.54 | 1,510.66 |
| 100 | 3,315.58 | 3,135.10 | 4,204.43 |

- Marginal cost from 1 to 50 edits: 26.6, 32.5 and 30.0 ms per edit, about three opens of this deck (10.2 ms each). `SlidesDocument::apply` reopens the patched deck twice per edit (before and after) and re-zips it twice (`operations/mod.rs`, `ApplyContext::patched_bytes`).
- From 50 to 100 edits the per-edit cost was 39.4, 29.9 and 53.9 ms. These runs cannot separate load noise from a mild super-linear term. One such term exists in the code: every intermediate save deflates each part patched so far afresh. It is small by estimate, but it was not measured separately. The growth guard below (5 → 20 edits) stayed within the linear bound in every run.

## Host command path (5 runs)

Each figure is the best of the 5 per-run minimums, with the range of per-run minimums in brackets, in ms. "Render on open document" is the core render alone. The reopen share per run is 1 − render on open document ÷ render command. Runs 1 and 2 went through cargo and finished at 20:41 and 20:50 (load 23.6 at the end of run 2). Runs 3–5 ran the built test binary at 20:50:54, 20:50:58 and 20:51:04 (load 22.7–24.8). Run 5 was the fastest. [The raw output of all five runs stays with the full record.]

| Deck | Open command | Open payload bytes | Render command | Render on open document | Render payload bytes | Reopen share of render | File status | Apply command |
| --- | --: | --: | --: | --: | --: | --: | --: | --: |
| report | 1.27 (1.27–1.92) | 8,009 | 1.73 (1.73–7.26) | 0.35 (0.35–1.22) | 1,110,823 | 78–90% | 0.14 (0.14–0.29) | 10.86 (10.86–19.75) |
| created-8 | 1.60 (1.60–3.62) | 17,220 | 1.91 (1.91–4.63) | 0.24 (0.24–0.71) | 1,110,059 | 85–90% | 0.14 (0.14–0.31) | 11.10 (11.10–16.38) |
| created-32 | 3.12 (3.12–4.78) | 60,872 | 3.37 (3.37–5.25) | 0.25 (0.25–0.52) | 1,110,059 | 90–95% | 0.22 (0.22–0.25) | 18.67 (18.67–52.14) |

- The apply command also writes the `_vNN` file. The UI then opens that version and renders it, so one save from the UI costs an apply, an open and a render command (`GlassSlidesWorkspace.tsx` `save`). That end-to-end chain was not timed.
- `glass_slides_file_status` runs on window focus. It reads and hashes the whole file but does not reopen it. It was measured only on decks up to 112 KB.

## Growth guards (regression guards, not targets)

`costs_keep_their_growth_class` in `tests/perf.rs` runs in every `cargo test`. The GlassSlides SDK CI job runs it in debug on Linux, macOS and Windows. Each guard times one operation on an input and on an input 4x larger. A linear cost may grow at most 8x, the geometric midpoint of linear (4x) and quadratic (16x). A cost that should not depend on deck size may grow at most 2x, the midpoint of flat and linear. Each guard keeps the fastest of up to three interleaved rounds and stops at the first round that fits. A guard whose first small sample is under 10 ms is not judged. A guard judged in round 1 passes only by fitting its bound: `a_judged_guard_never_becomes_unjudged` fails if a later sample under the floor can turn a failing guard into a pass (checked red against the earlier rule). The bounds catch a change of growth class, not a slowdown within one.

Opens (4) and renders (50) repeat within one sample. On this machine every release small case cleared the floor, the closest (open) by 1.5x at 15.1 ms, so a faster machine could leave a release guard unjudged. In debug the smallest small case took 97 ms. The whole debug test takes about 7 s here.

Guard ratios, three runs of each build (23:09–23:10, load 6.0–6.8):

| Guard | Bound | Debug | Release |
| --- | --: | --: | --: |
| open, 25 → 100 slides | 8x | 2.87–2.93x | 2.74–3.04x |
| render slide 1, 400 → 1,600 slides | 2x | 0.97–1.00x | 0.76–1.00x |
| apply one edit, 100 → 400 slides | 8x | 3.64–3.90x | 2.73–3.66x |
| apply 5 → 20 edits, 25 slides | 8x | 3.78–4.26x | 3.67–3.78x |

Mutation checks (23:10–23:16, load 6.1–9.5). Each check applied one mutation to the product code, ran the test in debug and in release, then restored the source and checked it by md5. The ratio is the guard's last one: the ratio in the failure message, or the passing ratio.

| Mutation | Guard | Debug | Release |
| --- | --- | --: | --: |
| A: `render` inflates the package (`Package::open`) on every call | render | red, 3.62x | red, 3.80x |
| B: `render` reads the zip central directory (`zip::ZipArchive::new`) on every call | render | **passes, 1.55x** | red, 2.69x |
| C: `open` inflates the package once per slide | open | red, 11.06x | red, 10.75x |
| D: `apply` inflates the package once per slide | apply one edit | red, 14.95x | red, 13.65x |
| E: `apply` reopens the deck once per earlier edit, for every edit | apply 5 → 20 edits | red, 11.89x | red, 11.28x |

**What the render guard cannot see.** It proves that render does not inflate the deck. It does not prove that render reads nothing deck-sized. Mutation B made a release render 2–9x slower (0.78–3.35 ms per call against 0.38 ms without it). Yet in three runs of each build it grew 1.52–1.55x in debug, a pass every time, and 1.89x (a pass), then 2.77x and 2.69x (red), in release. CI runs debug, so CI would not catch B.

**Why the steps are this large.** The render guard first stepped 25 → 100 slides, then 100 → 400. At 100 → 400, mutation A grew 2.24–2.29x in debug (review run, 22:50), within 15% of the bound, and an honest debug run reached 1.81x in round 1 (review run, 22:40). A debug render costs 10–40 ms against 0.4 ms in release, and that constant dilutes any whole-deck cost. At 400 → 1,600 slides, A fails in debug at 3.60x (review experiment, 22:54) and 3.62x (the run above). The apply-one guard first stepped 25 → 100 slides. There, mutation D grew 8.99x in debug (red) but 6.93x in release under load 9.9, a pass. An earlier version of this file reported D red at 8.32x in release; that margin did not hold. At 100 → 400 slides, D fails at 14.95x in debug and 13.65x in release. The open guard stays at 25 → 100, where mutation C clears its bound by 1.3x or more (11.06x and 10.75x).

## Not measured

- The webview side of any command: IPC transfer, `JSON.parse`, the SVG data-URL encoding and `<img>` decode, and the TypeScript search filter.
- Linux and Windows numbers. CI runs the growth guards there, but no absolute timings were recorded.
- The render command on decks larger than 32 slides. The 97% and 99.8% reopen shares above are derived from core open and render timings.
- `file_status` on large files, and the end-to-end UI save chain.
