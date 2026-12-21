# GlassDocx performance

What the core costs, what guards it, and what is not measured. Times are
observations on one machine, not guarantees; the ratios are the robust
figures.

## Measured

The bench prints this table. It calls the core through its public API, in a
release build with the profile GlassWork ships.

```sh
cargo run --release --locked --manifest-path bench/Cargo.toml
```

Run on 2026-12-04 on a MacBook Pro (Apple M4, 10 cores, 16 GB, macOS
15.7.7) with one other build running. Open and one edit are medians of at
least seven runs; the ten edits are one run.

| Document | Bytes | Paragraphs | Open | One typing edit (`apply`) | 10 edits in a row | Descriptor as JSON |
|---|---:|---:|---:|---:|---:|---:|
| memo, 10 pages | 14,992 | 163 | 1.2 ms | 3.1 ms | 33 ms | 254,301 bytes |
| memo, 100 pages | 100,352 | 1,678 | 12.2 ms | 31.0 ms | 313 ms | 2,483,785 bytes |
| memo, 300 pages | 288,835 | 5,057 | 37.1 ms | 94.6 ms | 960 ms | 7,433,818 bytes |

- **Every cost grows with the whole document.** Open costs about 7
  microseconds a paragraph at each length.
- **One typing edit costs about 2.5 opens of the same document.** An apply
  inflates the package, edits one part, saves, then reopens and verifies its
  output.
- **Nothing is kept between edits.** Ten edits in a row, each applied to the
  previous output, cost ten applies.
- **The descriptor is 26 times the file at 300 pages**: 7.4 MB of JSON for a
  289 KB document.

The bench generates its memos (`bench/src/memo.rs`); nothing is committed,
and equal arguments give equal bytes. They repeat, paragraph for paragraph,
the python-docx memos of GlassWork's first latency measurement. The same
day, those memos measured:

| Document | Bytes | Paragraphs | Open | One typing edit (`apply`) | 10 edits in a row | Descriptor as JSON |
|---|---:|---:|---:|---:|---:|---:|
| memo-10p.docx | 47,819 | 163 | 3.0 ms | 6.9 ms | 69 ms | 255,671 bytes |
| memo-100p.docx | 133,657 | 1,678 | 14.4 ms | 35.2 ms | 354 ms | 2,485,154 bytes |
| memo-300p.docx | 323,054 | 5,057 | 41.0 ms | 101.3 ms | 1,020 ms | 7,435,186 bytes |

python-docx writes about 33 KB more package around the same paragraphs.
Its memos cost 2 to 4 ms more per open and 4 to 7 ms more per edit.

Name files to measure them instead of the memos:
`cargo run --release --locked --manifest-path bench/Cargo.toml -- report.docx`.
`--json` prints the raw samples.

## Guarded in every `cargo test`

`costs_keep_their_growth_class` (`crates/glassdocx-core/tests/perf.rs`)
divides one timing by another taken in the same run, so it holds on any
machine and in debug builds:

| Guard | Bound |
|---|---|
| Open at 4,000 paragraphs against 1,000 | 8x |
| One typing edit at 4,000 paragraphs against 1,000 | 8x |
| One typing edit against opening the same 1,000 paragraphs | 2.7 opens |

The first two fail a cost that changes growth class: 8x is the geometric
midpoint of linear (4x) and quadratic (16x). A growth ratio cannot see a
cost that rises alike at both lengths, so the third bounds an apply in opens
of the same document. On the guard's fixture, 1,000 plain paragraphs, an
edit measured 1.5 to 2.4 opens across eight runs, in release and in debug,
on a loaded machine; 2.7 is the geometric midpoint of 1.9 and twice it.

Each guard keeps the fastest of up to three interleaved rounds and stops at
the first round that fits. A guard whose first small sample is under the
10 ms noise floor is not judged; once judged, it passes only by fitting its
bound (`a_judged_guard_never_becomes_unjudged`).

Each guard was seeded with a regression on 2026-12-04, shown to fail, and
the seed removed:

| Seed | Guard that fails | Measured |
|---|---|---|
| None | None | 3.93x, 3.90x and 1.84 opens |
| `apply` opens its source twice more | One typing edit against opening the same paragraphs | 3.84 opens, 2.7 allowed |
| `open` compares 64 bytes of every paragraph with every other | Open at 4,000 paragraphs against 1,000 | 15.5x, 8x allowed |

A lighter quadratic pass in `open`, one comparison a pair, grew 5.79x and
passed: the guards fail a change of growth class, not every slowdown.

## Not measured

- Memory.
- Linux and Windows: every number above is macOS arm64.
- Real documents: the memos are synthetic.
- The reader in a webview. GlassWork measures that with its browser probe
  (`docs/latency.md` in the GlassWork repository).
