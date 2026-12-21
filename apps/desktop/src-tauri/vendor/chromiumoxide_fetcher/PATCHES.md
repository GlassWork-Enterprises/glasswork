# Chromium fetcher ZIP 9 adapter

Upstream: published chromiumoxide_fetcher0.9.1, MIT OR Apache-2.0.
The original license files and `UPSTREAM-SHA256SUMS` are retained.
As for the other library forks, the generated Cargo.lock and registry
extraction markers are excluded from the upstream/source inventory.

Modified: `Cargo.toml`, `Cargo.toml.orig`, `src/runtime/zip/zip0.rs`,
`src/runtime/zip/zip8.rs`. Added: `src/runtime/zip/security_tests.rs`.

Both historical feature names (zip0/zip8) now select ZIP9, MSRV1.88.
They stay source-compatible with chromiumoxide0.9. The private custom
extractors are replaced by the library's extractor, so symlink length,
containment and permissions have one maintained owner. This does not
add a pinned Chromium download hash or make downloaded code trustworthy.

Tests exercise a ZIP64 symlink declaring2^62 bytes, an actual oversized
target, unchanged preexisting contents and a legitimate relative framework
symlink. No provider, credentials or network are used by those tests.

## Files that differ from 0.9.1

- `Cargo.toml` — ZIP9 requirements, MSRV1.88 and test-only temporary directories.
- `Cargo.toml.orig` — keep source manifest declarations in agreement.
- `src/runtime/zip/zip0.rs` — compatibility feature delegates extraction to ZIP9.
- `src/runtime/zip/zip8.rs` — compatibility feature delegates extraction to ZIP9.
- `src/runtime/zip/security_tests.rs` — added: bounded hostile-input and legitimate-link controls.
- `PATCHES.md` — added: this file.
- `UPSTREAM-SHA256SUMS` — added: exact published upstream file hashes.
