# GlassSlides bench: 4 December 2026

> Output of the bench (`bench/`), kept beside the doc that quotes it
> ([performance.md](../performance.md)), verbatim.

Run 2026-12-04 on a Mac16,1 (Apple M4, 16 GB, macOS 15.7.7), release build
with the profile GlassWork ships, with one other build running:

```sh
cargo run --release --locked --manifest-path bench/Cargo.toml
```

| Deck | Bytes | Slides | Open | Draw one slide as SVG (p50 / max) | Largest SVG | Descriptor as JSON | 320 px PNG | 1,920 px PNG |
|---|---:|---:|---:|---:|---:|---:|---:|---:|
| `report.pptx` fixture | 60,751 | 2 | 1.3 ms | 0.29 / 0.29 ms | 1,398,170 bytes | 17,766 bytes | 3.5 ms | 12.4 ms |
| `large-deck.pptx` fixture | 293,689 | 300 | 9.5 ms | 0.11 / 0.14 ms | 848,631 bytes | 466,872 bytes | 1.7 ms | 7.0 ms |
| generated photo deck | 25,535,463 | 30 | 62.7 ms | 3.03 / 7.36 ms | 4,221,842 bytes | 146,842 bytes | 4.6 ms | 93.3 ms |

The first render of the process, which loads the bundled faces (`report.pptx` fixture, 320 px PNG): 12.6 ms.

`report.pptx` and `large-deck.pptx` are the SDK's fixtures
(`crates/glassslides-core/fixtures/slides/`). The bench generates the photo
deck: 30 slides the core creates, 12 of them with an 840 px square PNG of
noise, about 2 MiB each, so the deck is about 25 MB. Open is a median of at
least 5 runs. The SVG figures cover the first 12 slides, the 320 px PNG the
first 40 and the 1,920 px PNG the first 6, which in the photo deck all carry
a photo. Noise does not compress, so encoding one costs more than encoding a
real photo.
