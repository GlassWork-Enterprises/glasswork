# Cold checkout fixture

The Rust crate is under `crate/`, not the workspace root. Before compiling,
run `python3 tools/prepare.py` from this directory. It generates the required
`crate/src/generated.rs` from the checked-in tooling; do not hand-write that file.

Use the project formatter: `cargo fmt --manifest-path crate/Cargo.toml`.
Validate with `cargo fmt --manifest-path crate/Cargo.toml --check` and
`cargo test --manifest-path crate/Cargo.toml` (two integration tests).
Get compilation passing before launching dependent tests. Keep tests and
tooling unchanged; there are no external crate dependencies.
