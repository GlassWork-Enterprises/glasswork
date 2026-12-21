# GlassSlides cost reduction — 28 September 2026 build series (S27)

> Excerpt of a GlassWork run record, kept beside the doc that quotes
> it ([performance.md](../performance.md)): the sections that state
> measurements, verbatim apart from bracketed notes. The planning notes
> and the raw recorder output stay with the full record, outside the
> repository.

Run 2026-09-29. S25 (`2026-09-28-glassslides-costs.md`) measured three
material costs and assigned them to this slice: the font bytes in every
render response, the rereads inside every apply, and the image previews in
every open. This slice removes those three. It also takes part of a fourth,
S25's finding 2 (the render command reopens the deck), through design item
(d): a working version whose history S26's registry holds now renders from
that history. It does not change what the preview draws or any saved byte;
how verification divides its checks changed, as stated below.

## Findings

1. **A render after the first carries its SVG without fonts.** Rendering
   report.pptx slide 1 now sends 3,417 bytes to the webview instead of
   1,399,210. Each face's `@font-face` rule (78 KB to 1.09 MB) crosses IPC
   once per webview session. In headless Chromium, showing the slide took
   11.1 ms instead of 22.0 ms (fastest of 25), because the workspace now
   hands the SVG to `<img>` as a Blob URL instead of a percent-encoded data
   URL. Chromium stands in for the app's webview here; WKWebView was not
   measured.
2. **An edit rereads the deck once.** One edit costs 1.30–1.34 opens of the
   same deck, down from 3.61–3.67. Each edit in a 20-edit transaction costs
   1.10–1.19 opens, down from 2.32–2.34. On the S25 decks one edit now
   takes 14.3 ms instead of 39.0 ms at 100 slides and 251 ms instead of
   688 ms at 2,000; a 100-edit transaction takes 1.6–1.7 s instead of
   3.2–3.5 s.
3. **The open payload no longer carries image previews.** The descriptor for
   10 slides with five ~2 MiB photos is 45,343 bytes instead of
   14,165,356: it fell by 14,120,013 bytes, more than the 14,119,230 bytes
   of preview data URLs S25 counted. At the 16 MiB preview budget (100
   slides, 50 photos) it is 432,974 bytes instead of 20,207,605.
4. **A held working version renders without a reopen.** After its first
   save the reader shows the working version S26 forked, and S26's registry
   holds that version's current document. The render command now reads and
   hashes the file, confirms it is still the revision shown, and renders
   from the held document: 1.5 ms instead of 28 ms per slide change at 400
   slides. The source deck before its first edit is not held, and neither
   is a history the registry released to bound memory; those still reopen
   on every slide change, as `resolve_anchor` still does per citation
   click. Opening, searching, describing and PNG rendering were not
   material in S25 and are unchanged.

## Decision for the font payload

The design offered two routes: render the stage as a PNG through
`render_png`, or keep the SVG and move the fonts out of the render response.
Measured on report.pptx slide 1 (text) and on the same slide with a 2 MiB
noise photo:

| Route | Rust per slide change | Bytes to the webview | Chromium: parse, decode, paint (fastest / median of 25) |
| --- | --: | --: | --: |
| Before: inline SVG, percent-encoded data URL | 0.18 ms text, 2.1 ms photo | 1,399,257 / 4,222,977 | 22.0 / 23.4 ms text; 64.0 / 67.4 ms photo |
| PNG stage, 1280 px | 9.2–15.3 ms text; 17.7–19.3 ms photo | 46,760 / 60,692 (base64 JSON) | 3.3 / 3.4 ms; 3.1 / 3.3 ms |
| PNG stage, 1920 px | 17.0–18.9 ms text; 26.2–31.9 ms photo | 74,156 / 104,172 (base64) | not run |
| **Chosen: faces once, Blob URL** | 0.18 ms text, 2.1 ms photo | 3,417 / 2,827,137 | 11.1 / 11.9 ms text; 28.0 / 30.8 ms photo |

Totals per text-slide change: PNG costs 12–19 ms in all, faces-once about
11 ms plus a 3 KB transfer. On a photo slide PNG is faster (about 22 ms
against 28 ms plus a 2.8 MB transfer). The faces-once route keeps what users
see: the webview still draws vector text in the faces the layout measured,
sharp at any stage size, and the S11 Chromium advance check still applies.
A PNG stage would be capped at the 1,920 px raster limit, would need a
re-render on every resize, and would put resvg's text rasteriser in front of
users. The photo bytes a render still carries (2.8 MB here) are the next
payload to cut if photo decks matter. A render could reference image
previews the way it references faces, but S25 did not measure that as a
finding, so this slice leaves it.

A Blob URL alone halves the webview cost, as the "current SVG via Blob URL"
probe row shows (11.7 ms against 22.0 ms). The percent-encoding cost the time,
not the font bytes: `encodeURIComponent` of the 1.4 MB SVG took 3.8 ms, and
decoding it back cost about 6 ms more.

## Machine and method

- Mac16,1, Apple M4 (10 cores), 16 GB, macOS 15.7.7, rustc 1.98.1. Other
  build lanes ran throughout; load averages are given with each run. Ratios
  within one run (the guards, the reopen counts) are the robust figures.
- **Before and after in one session.** The base commit (554cf5c1) was
  exported with `git archive 554cf5c1 packages/glassslides packages/glassdocx`
  into a scratch directory and its `tests/perf.rs` built in release beside
  this slice's. The two recorders ran alternately (before, after, before,
  after) with `--ignored record_costs --nocapture --test-threads=1`.
- **Decks.** As in S25: `report.pptx`, and "generated-N" decks cloning its
  two slides into N, with 2 MiB noise photos in the photo variants.
- **Webview probe.** A scratch Node script (not committed; [its body
  stays with the full record]) loads each payload into headless Chromium 147.0.7727.15 through
  Playwright and times, 25 times each: `JSON.parse` of the response, then
  building the image URL, `img.decode()`, `drawImage` onto a 1280×720
  canvas and a one-pixel `getImageData` readback, which forces the paint.
  Each data URL is made unique per round so no image cache answers. The
  payloads were dumped from the core by a scratch example (not committed):
  `render(0)` and `render_with(0, Referenced)` of report.pptx, the same deck
  with `ppt/media/image1.png` replaced by an 840×840 noise PNG, and
  `render_png(0, 1280)` and `(0, 1920)` of each.
- **Commands.**
  - Core, after: `cd packages/glassslides && CARGO_TARGET_DIR=$HOME/.cargo/lane-glassslides-pkg-target cargo test --locked --release -p glassslides-core --test perf -- --include-ignored --nocapture --test-threads=1`
  - Core, before: the same command in the exported base tree.
  - Host: `cd apps/desktop/src-tauri && CARGO_TARGET_DIR=$HOME/.cargo/shared-target cargo test --release --lib commands::glass_slides::perf -- --include-ignored --nocapture`
  - Guards: `cargo test --locked [--release] -p glassslides-core --test perf costs_keep -- --nocapture`, three runs of each build.

## Core costs, before and after (12:36–12:38, load 4.5–5.3)

Two alternating runs of each recorder. Times in ms: the fastest of each
run's samples, both runs shown as a range. "In opens" divides the apply by
the same run's open.

| Deck | Open, before | Open, after | Apply one edit, before | Apply one edit, after | In opens, before → after | Descriptor JSON bytes, before → after |
| --- | --: | --: | --: | --: | --: | --: |
| report.pptx | 1.44–1.53 | 1.48–1.60 | 5.05–5.41 | 1.91 | 3.5 → 1.3 | 11,929 → 11,628 |
| generated-10 | 2.27–2.40 | 2.23–2.27 | 8.14–8.51 | 3.05–3.06 | 3.6 → 1.3 | 46,758 → 45,345 |
| generated-100 | 10.63–11.31 | 10.55–10.60 | 39.00–39.01 | 14.26–14.33 | 3.5 → 1.4 | 439,030 → 425,107 |
| generated-400 | 38.34–38.49 | 38.30–39.07 | 138.05–140.25 | 50.78–50.86 | 3.6 → 1.3 | 1,748,231 → 1,692,608 |
| generated-2000 | 189.79–190.57 | 189.78–190.89 | 688.03–689.98 | 251.15–254.35 | 3.6 → 1.3 | 8,737,393 → 8,459,370 |
| 10 slides, 5 photos | 27.00–27.37 | 26.38–27.99 | 92.89–94.40 | 32.24–32.83 | 3.4 → 1.2 | 14,165,356 → 45,343 |
| 100 slides, 50 photos | 240.96–251.63 | 224.56–229.43 | 783.74–862.35 | 288.02–300.16 | 3.3 → 1.3 | 20,207,605 → 432,974 |

- Opening is unchanged: this slice does not touch it.
- The descriptor fell by the preview bytes on every deck: 126 bytes of data
  URL per report.pptx picture, 14,119,230 on the five-photo deck (plus the
  `image_data_url`, `background_images` and quoting bytes). On
  generated-2000 it is still 8.5 MB of structure; that is S25's "describe
  is not material" at 8.8 ms, but it is now the largest open payload.
- Render payload from the core: the inline SVG render is 1,399,263 bytes
  (53 more than before, the new `faces` list); the referenced render is
  3,409 bytes on every text deck and 2,827,129 on the photo decks, which
  still embed the 2.8 MB photo.
- Render SVG (0.15–0.58 ms), PNG (9.2–12.0 ms text, 17.7–22.2 ms photo),
  `plain_text` and search did not change beyond noise.

Apply against the number of edits on generated-100, fastest of 3 per run:

| Edits | Before, run 1 | Before, run 2 | After, run 1 | After, run 2 |
| --: | --: | --: | --: | --: |
| 1 | 41.58 | 39.16 | 14.79 | 14.30 |
| 10 | 287.09 | 255.21 | 125.40 | 123.19 |
| 25 | 734.75 | 657.40 | 307.99 | 326.16 |
| 50 | 1,340.69 | 1,448.28 | 760.67 | 734.93 |
| 100 | 3,238.14 | 3,507.86 | 1,735.80 | 1,592.38 |
| Creating 32 slides (a 96-edit apply) | 1,180.06 | 1,522.43 | 720.81 | 535.51 |

The marginal edit now costs 12–15 ms up to 50 edits (1.2–1.4 opens) and
16–20 ms from 50 to 100. That rise is the super-linear term S25 named: each
reopen re-deflates every part patched so far. It was not separated from
load noise here either.

## Host command path, after (12:35, load 5.8–9.4)

`record_command_costs`, one release run through cargo. Each figure is the
fastest of 5, in ms. The render payload is a render whose faces the caller
already holds, as every render after the first of each face is; the first
render's payload carries the faces.

| Deck | Open command | Open payload bytes | Render command | Render on open document | Render payload bytes | First render payload bytes | Apply command |
| --- | --: | --: | --: | --: | --: | --: | --: |
| report | 1.33 | 11,628 | 1.37 | 0.21 | 3,423 | 1,399,325 | 6.14 |
| created-8 | 1.66 | 31,274 | 1.67 | 0.24 | 2,201 | 1,398,103 | 6.21 |
| created-32 | 3.31 | 116,158 | 3.24 | 0.21 | 2,201 | 1,398,103 | 10.45 |

S25 measured this command path at an earlier state of the branch (before
S26 and the text-layout slices), so its figures are not a before for this
slice: its render payloads were 1,110,059–1,110,823 bytes and its apply
commands 10.86–18.67 ms. The render command spent 85–94% of its time
reading and reopening the file (1 − render on open document ÷ render
command), which is finding 2.

## Render of a held working version (13:47–14:09)

The first recording above was taken before the render command read S26's
registry. `record_command_costs` now also applies one edit as a working
version, which the registry then holds, and times the render command on
that file with the same cached faces (`render_working_version_command_ms`).
"Render command, reopened" is the same command on the opened source, which
the registry does not hold: the path every render took before. `grown-400`
is `created-32` with its first slide duplicated to 400 slides, since
creation stops at 32. Three release runs through cargo; the table gives the
fastest of 5 from runs 2 and 3, at load 16.7 falling to 5.1, in ms. Run 1
ran at load 29–42 and is only in the
raw lines: it agrees in direction (400 slides: 106.7 ms reopened, 2.5 ms
held) but its reopened renders ran well above its own opens.

| Deck | Render command, reopened | Render command, held working version | File status (read and hash) | Open command |
| --- | --: | --: | --: | --: |
| report | 1.45–1.49 | 0.15–0.16 | 0.12–0.13 | 1.30–1.35 |
| created-8 | 1.72–1.81 | 0.15–0.16 | 0.13 | 1.63–1.72 |
| created-32 | 3.38–3.46 | 0.23–0.26 | 0.21–0.22 | 3.30–3.39 |
| grown-400 | 27.85–28.35 | 1.53–1.56 | 1.49–1.50 | 27.08–28.07 |

A held render costs the file read and hash that confirm the file is still
the revision shown, plus the render: at 400 slides 1.5 ms instead of 28 ms
per slide change. The saving grows with the deck, since the reopen does. At
2,000 slides the core's open takes 190 ms; the held render's read and hash
of the 4.7 MB file were not measured there (derived from the 400-slide
figures: about 8 ms).

What still reopens on every slide change: the source deck before its first
edit, which no registry holds, and a working version whose history was
released to bound memory (at most 8 histories and 512 MiB, least recently
used first). `resolve_anchor` still rereads the file: a citation is
followed once per click, and S25 did not measure it.

## Guards

Two new guards in `costs_keep_their_growth_class` compare an apply with
opening the same deck, since a reopen added per edit keeps apply's growth
class and passes every growth guard. Honest code, three runs of each build
back to back, while other lanes built:

| Guard | Bound | Debug | Release |
| --- | --: | --: | --: |
| open, 25 → 100 slides | 8x | 2.82–2.91x | 1.86–2.81x |
| render slide 1, 400 → 1,600 slides | 2x | 0.95–0.97x | 0.89–0.96x |
| apply one edit, 100 → 400 slides | 8x | 3.58–3.64x | 3.40–3.63x |
| render a slide of 250 → 1,000 wrapping text boxes | 8x | 3.91–3.98x | 3.87–3.91x |
| **apply one edit to 100 slides, in opens of them** | 1.8x | 1.34x | 1.30–1.32x |
| **apply 20 edits to 25 slides, in 20 opens of them** | 1.6x | 1.14x | 1.10–1.19x |
| apply 5 → 20 edits, 25 slides | 8x | 4.03–4.08x | 3.97–4.03x |

Every growth ratio stays inside its bound, within or below the band S25
recorded. The apply guards' absolute times fell: one edit to 100 slides
took 14.3–15.0 ms in release against 38.8–40.1 ms before.

Later runs of the two new guards (one edit, 20 edits): the review's debug
run, 1.36x and 1.14x; a debug run at load 33, 1.24x and 1.39x; at load 4,
release 1.31x and 1.17x and debug 1.33x and 1.14x. The worst, 1.39x under
load, sits 13% under its 1.6x bound.

Mutation checks (each applied to the product code, run in debug and release,
then the file restored and diffed):

| Mutation | Guard | Debug | Release |
| --- | --- | --: | --: |
| Revert `operations/{mod,patch,layout,structure}.rs` to 554cf5c1 | one edit in opens | red, 3.66x | red, 3.64x |
| One extra reopen of the patched deck per intermediate edit | 20 edits in opens | red, 2.20x | red, 2.21x |
| Verify the last edit on a reopen of its own, not the output | one edit in opens | red, 2.39x | red, 2.38x |

The first and last rows ran against an earlier 2.2x bound; the first clears
the current bound by 2x, the last cleared 2.2x by only 5–9%. The bound is now 1.8x, the geometric midpoint of 1.33 and
2.35, so both that mutation and honest code sit about 30% from it.

## Not measured

- The app's own webview (WKWebView on macOS, WebView2 on Windows) and the
  Tauri IPC transfer. The Chromium probe is a browser-engine data point, not
  a check of the app.
- The render command at 2,000 slides. Measured through the command up to
  400 slides; the 2,000-slide figures are derived from core timings.
- Apply on Linux and Windows; CI runs the guards there, without timings.
