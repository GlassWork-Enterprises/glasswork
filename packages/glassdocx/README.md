# GlassDocx

An Apache-2.0 retained DOCX/DOCM engine for applications and agents. The engine
accepts owned bytes, exposes structural anchors, applies typed transactions, and
returns verified retained bytes. It does not open paths, publish versions, run
macros, or depend on Tauri or React.

This directory is an independently buildable Rust workspace. GlassWork consumes
its versioned packages by path while the 0.1 alpha is developed. Registry and
standalone repository publication are release actions, not implied by local tests.

```sh
cargo test --workspace
cargo clippy --workspace --all-targets -- -D warnings
cargo run -p glassdocx-cli -- inspect report.docx
cargo run -p glassdocx-cli -- tools
cargo run -p glassdocx-cli -- mcp --root ./documents
cargo run -p glassdocx-cli -- conformance --report report.json
```

Packages:

- `glassdocx-core`: retained structure, typed edits, exact review, comments,
  source-preserving save, bounded session history and replay verification.
- `glassdocx-agent`: five canonical tools and a transport-neutral MCP lifecycle;
  all file access, authorization, publication and audit are host capabilities.
- `glassdocx-cli`: explicit filesystem host and bounded stdio MCP transport.
- `glass-opc`: format-neutral bounded OPC reading and surgical saving.
- `glass-tabular`: the small captured-table transfer contract shared with other engines.

This directory is also the npm package `@glasswork/glassdocx`, which ships this
README: the host-neutral TypeScript contracts, imported from
`@glasswork/glassdocx/types`. The browser viewer and the transaction builders are
the sibling packages `@glasswork/glassdocx-viewer` and `@glasswork/glassdocx-editor`.
The Rust crates and the npm packages share one version.

Read [the API guide](docs/api.md), [the conformance kit](docs/conformance.md),
[compatibility and fidelity](docs/compatibility.md),
[performance](docs/performance.md), [security](docs/security.md),
[release/support policy](docs/support.md), and [the changelog](CHANGELOG.md). `bash scripts/release-dry-run.sh` rehearses a release
without publishing anything.
`examples/consumer` uses only public crate APIs. Repository-owned examples are
conformance consumers; they do not establish unrelated external adoption.
