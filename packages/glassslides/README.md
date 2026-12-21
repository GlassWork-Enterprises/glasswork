# GlassSlides

An Apache-2.0 retained PPTX/PPTM engine for applications and agents. The engine
accepts owned bytes, exposes stable part/shape anchors, applies typed
revision-bound transactions, and returns verified retained bytes. It does not
open paths, publish versions, run macros, or depend on Tauri or React.

This directory is a Rust workspace. `glassslides-core` depends on
`glass-opc` by path, and glass-opc inherits its version, license and
dependencies from the GlassDocx workspace manifest
(`packages/glassdocx/Cargo.toml`). The workspace builds inside this
repository, or relocated with only glass-opc and that manifest beside it
(`scripts/isolation-check.py`); it does not build alone. Standalone
publication needs glass-opc on a registry first, and publication is an
owner decision that no local test implies. GlassWork consumes the core by
path while the 0.1 alpha is developed ([CHANGELOG](CHANGELOG.md)).

```sh
cargo test --workspace
cargo clippy --workspace --all-targets -- -D warnings
cargo run -p glassslides-cli -- inspect report.pptx
cargo run -p glassslides-cli -- tools
cargo run -p glassslides-cli -- mcp --root ./decks
```

Release checks, run by GlassWork's `glassslides-sdk.yml`; none publishes:

- `cargo run --locked --manifest-path examples/consumer/Cargo.toml`: a crate
  in its own workspace creates, inspects, edits, verifies, undoes, redoes and
  reopens a deck through the public API alone.
- `python3 scripts/dependency-audit.py`: every resolved crate's license is on
  GlassDocx's allowlist, and every bundled font sits beside a license file
  the core NOTICE names.
- `python3 scripts/isolation-check.py`: copies this workspace, glass-opc and
  the GlassDocx workspace manifest, and nothing else, to a temporary
  directory, then runs the tests and the consumer there. glass-opc is the
  only path dependency allowed outside this workspace
  (`scripts/relocate.py`).
- `python3 scripts/package-check.py`: lists what a published core would ship
  (`cargo package --list`, offline), requires the legal files and each
  license file the NOTICE names, refuses fixtures, tests and examples, and
  builds the library from that file set with nothing else of this workspace
  beside it but its manifest and lockfile (glass-opc stays, as the build
  needs it). A verifying `cargo package` fails until glass-opc is on a
  registry, so the script never runs one.
- `python3 scripts/test_interop_check.py`: tests `scripts/interop-check.py`
  with stand-ins for LibreOffice and pdfium.

Packages:

- `glassslides-core`: retained slide structure, typed edits, render/inspect,
  surgical save, layout inventory, and the generic `EditSession` (shared with
  GlassDocx via `glass-opc`) for bounded history, revision guards, atomic
  byte-budget admission, and replay verification.
- `glassslides-cli`: an internal, unpublished `glassslides` command that
  inspects, creates, applies, verifies, renders and searches decks on disk,
  prints the agent tool catalog (`tools`), and serves those tools to any MCP
  client over stdio, confined to one directory (`mcp --root`). See its
  [README](crates/glassslides-cli/README.md). Native PowerPoint rendering is
  unverified.
- `glassslides-agent`: the internal, unpublished agent tool contract
  (`open_pptx`, `inspect_pptx`, `apply_pptx_edits`, `verify_pptx_edits`,
  `save_pptx`) with host-injected authorization, IO and audit, and a
  transport-neutral MCP lifecycle (`McpSession`). See its
  [README](crates/glassslides-agent/README.md). GlassWork's agent uses it
  in place of `pptx_edit`.
- `glass-opc`: the shared format-neutral bounded OPC reader and surgical
  writer (owned by the GlassDocx workspace; reused here by path, never forked).

Docs:

- [API guide](docs/api.md)
- [Support policy](docs/support.md): formats, platforms, alpha status
- [Compatibility and fidelity](docs/compatibility.md): what is retained,
  previewed and editable, and the test behind each claim. Its non-PowerPoint
  interoperability results come from `scripts/interop-check.py`, run by hand
  because it needs LibreOffice and pdfium.
- [Rendering and text fit](docs/rendering.md), with one row per capability
  flag
- [Accessibility](docs/accessibility.md)
- [Performance](docs/performance.md): measured costs and growth guards
- [Viewer](docs/viewer.md): why there is no host-free viewer package yet
- [Security](docs/security.md)
- [Native PowerPoint checklist](docs/native-powerpoint.md): machine-gated,
  every check NOT RUN until it runs on real Mac and Windows hardware.
  `tests/bundle_fresh.rs` keeps its bundle what today's engine writes, and
  `scripts/native-powerpoint-bundle.py` packs it with the prepared macOS
  runner, `scripts/macos-powerpoint.sh`.

A doc cites a test as `test:<name>`; `tests/docs_claims.rs` fails when the
test does not exist.
