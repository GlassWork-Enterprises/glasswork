# GlassSlides support policy

`glassslides-core` is a 0.1 alpha under Apache-2.0. Any 0.x release may
change the Rust API or the wire form of operations, receipts and
descriptors. Nothing is published to a registry; GlassWork consumes the core
by path. The workspace builds inside this repository, or relocated with
only `glass-opc` and the GlassDocx workspace manifest beside it; a
standalone build needs `glass-opc` published first ([README](../README.md)).

## Formats

| Format | Support | Tested |
| --- | --- | --- |
| PPTX | Opens, edits and saves to bytes in the same format | `test:reads_real_office_template_layout_notes_images_and_tables`, `test:text_geometry_and_notes_share_verified_surgical_transaction_and_replay` |
| PPTM | Opens and edits like PPTX; the VBA project is kept byte for byte and never runs; `has_macros` reads the package wiring, not the file name | `test:macros_are_detected_from_package_wiring_not_file_names`, `test:editing_a_macro_enabled_deck_keeps_its_vba_project_byte_identical`; tested with placeholder project bytes, so retention of a real VBA project is unverified |
| POTX | Opens and edits through the same reader, which does not branch on the main content type | unverified in the core: no core test opens a template content type; GlassWork's `save_pptx` format test opens one |
| PPT (legacy binary) | Refused: it is not a ZIP package, so `open` fails with an OPC or malformed error | `test:stale_anchor_malformed_and_opc_failures_keep_their_kinds` |
| Creation | `SlidesDocument::create` writes a 16:9 PPTX from the bundled template | `test:creation_has_real_layouts_notes_and_reopens_through_the_same_core` |

The core never chooses file names. A host must save each output under the
extension its main content type requires; GlassWork's `save_pptx` refuses a
mismatch.

## Platforms

The Rust toolchain floor is 1.88 (`rust-version` in the workspace
manifest). Automated CI runs `cargo fmt --check`, Clippy with warnings as
errors, `cargo test --workspace --all-features` and the README's release
checks on each platform below (`.github/workflows/ci.yml`, mirrored by
GlassWork's `glassslides-sdk.yml`).
CI results are automated tests only; none is a PowerPoint compatibility
claim.

| Platform | Automated CI | Native PowerPoint check |
| --- | --- | --- |
| Linux (`ubuntu-latest`) | Configured | Not applicable: PowerPoint has no Linux build |
| macOS (`macos-latest`) | Configured; the local evidence runs were on macOS arm64 | not run: PowerPoint is not installed on the validation Mac |
| Windows (`windows-latest`) | Configured | not run: Windows validation is out of scope for this build |

"Configured" means the workflow runs these commands; this document records
no CI result. [native-powerpoint.md](native-powerpoint.md) holds the
PowerPoint checklist, every row NOT RUN.

## What a 1.0 would need

Native PowerPoint round trips on macOS and Windows, a measured performance
record on real decks, external consumers, and a published `glass-opc`.
Internal consumers (GlassWork, the conformance tests) do not count as
adoption.
