# GlassSlides performance

What has been measured, on what, and what guards it. Every number below
comes from three recorded runs on one machine: a Mac16,1 (Apple M4, 16 GB,
macOS 15.7.7) in release builds, with other builds running alongside.
Absolute times are observations, not guarantees; the ratios are the robust
figures. A GlassWork contract lock checks that each number here appears in
the evidence it cites.

- [Costs before optimising (S25)](evidence/2026-09-28-glassslides-costs.md)
- [Cost reduction, before and after (S27)](evidence/2026-09-28-glassslides-cost-reduction.md)
- [Bench output](evidence/2026-12-04-glassslides-bench.md)

## Measured

| Cost | Measured | Evidence |
| --- | --- | --- |
| Open | 183 ms for 2,000 slides, the slide limit; 245 ms for a 101 MiB photo deck, near the 128 MiB source limit | S25 |
| Search | 1.0 ms at 2,000 slides and 7,000 shapes, for a query that matches nothing | S25 |
| Describe | 4.6 ms at 2,000 slides to serialise the descriptor | S25 |
| PNG render | 10 ms on text slides, and 20–24 ms with a photo, at 1280 px | S25 |
| One edit | 1.30–1.34 opens of the same deck, down from 3.61–3.67: 14.3 ms instead of 39.0 ms at 100 slides, 251 ms instead of 688 ms at 2,000 | S27 |
| Many edits | Each edit in a 20-edit transaction costs 1.10–1.19 opens, down from 2.32–2.34; 100 edits take 1.6–1.7 s instead of 3.2–3.5 s | S27 |
| Render payload | 3,417 bytes for report.pptx slide 1 once the webview holds its faces, instead of 1,399,210 | S27 |
| Open payload | 45,343 bytes instead of 14,165,356 for 10 slides with five photos: image previews no longer travel with the descriptor | S27 |
| Slide change on a held working version | 1.5 ms instead of 28 ms per slide change at 400 slides | S27 |

The search, describe and PNG figures were not material in S25, and S27
left those paths unchanged.

## Bench

`cargo run --release --locked --manifest-path bench/Cargo.toml` prints what
the core costs to open a deck and to draw its slides, through its public
API, in a release build with the profile GlassWork ships
([recorded output](evidence/2026-12-04-glassslides-bench.md)):

| Deck | Bytes | Slides | Open | Draw one slide as SVG (p50 / max) | Largest SVG | Descriptor as JSON | 320 px PNG | 1,920 px PNG |
|---|---:|---:|---:|---:|---:|---:|---:|---:|
| `report.pptx` fixture | 60,751 | 2 | 1.3 ms | 0.29 / 0.29 ms | 1,398,170 bytes | 17,766 bytes | 3.5 ms | 12.4 ms |
| `large-deck.pptx` fixture | 293,689 | 300 | 9.5 ms | 0.11 / 0.14 ms | 848,631 bytes | 466,872 bytes | 1.7 ms | 7.0 ms |
| generated photo deck | 25,535,463 | 30 | 62.7 ms | 3.03 / 7.36 ms | 4,221,842 bytes | 146,842 bytes | 4.6 ms | 93.3 ms |

The first render of the process, which loads the bundled faces (`report.pptx` fixture, 320 px PNG): 12.6 ms.

The photo deck is generated, so nothing is committed. Its photos are noise,
which does not compress: its large PNG figure is the cost of encoding one,
and a real photo costs less. Name decks to measure them instead:
`... -- deck.pptx`. `--json` prints the raw samples.

## Guarded in every `cargo test`

`test:costs_keep_their_growth_class` times each cost on an input and on one
4x larger, in the same run, and fails only when a cost changes growth
class: a cost linear in its input may grow 8x, a cost that should not
depend on deck size 2x. It also bounds an edit in opens of the same deck:
1.8 for one edit, 1.6 for each of 20. A guard whose first small sample is
under the 10 ms noise floor is not judged; once judged, it cannot pass by
dipping under the floor in a later round
(`test:a_judged_guard_never_becomes_unjudged`). Because every bound is a ratio within one run, the guard holds
on any machine and in debug builds. The recorder behind the numbers above,
`record_costs`, is ignored by default; `tests/perf.rs` gives its command.

## Not measured

- The webview side in GlassWork's own WKWebView: S27 timed headless
  Chromium in its place.
- One save end to end through GlassWork (apply, then open and render the
  new version).
- Memory use.
- Linux and Windows, and machines without other builds running.
- Real third-party decks: every deck measured was cloned from the fixture
  `report.pptx` or created by the core.
