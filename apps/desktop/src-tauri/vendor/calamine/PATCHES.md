# Local Calamine safeguards

This directory contains published calamine 0.38.0 under its MIT license.
The crate archive matches crates.io SHA-256
`f431b67cba6122a1f7d26b7adafc71bbdf07026095fe811f5efc025d8748e1d8`.
UPSTREAM-SHA256SUMS records every published file except generated Cargo.lock.

GlassWork retains two BIFF safeguards in src/xls.rs: token 0x0C means >= and
0x0D means >; unsupported PtgExp shared/array formulas return an explicit
error instead of being discarded. Upstream still reverses those comparison
tokens and ignores PtgExp. The host refuses unsupported formula conversion
before publication rather than silently exporting cached values. Shared BIFF
formula expansion is not implemented.

Upstream CFB fixes for RUSTSEC-2026-0436 are included in the actual release;
commit b8ec4f09cba6aea7d8359ababc240c9ed064751b identifies the advisory fix.
No parser backport or version relabeling is applied. ZIP 9 / MSRV 1.88 are
upstream; old 0.24 boxed-reader adapter edits are no longer carried. Runtime
compatibility and bounded malformed-input checks remain unverified here.

## Files that differ from 0.38.0

- `src/xls.rs` — comparison tokens, explicit PtgExp refusal and modification notice.
- `PATCHES.md` — this modification record.
- `UPSTREAM-SHA256SUMS` — published-crate baseline hashes.

- `src/xlsx/mod.rs` — authored-text compatibility and modification notice.

## Authored-text compatibility

GlassWork retains leading/trailing run text even when xml:space is absent or
explicitly default. This intentionally differs from upstream 0.38.0 trimming
and preserves the established streaming/compatibility importer contract.
Shared and inline strings use the same boundary. Entity and OOXML escape
decoding, CDATA and phonetic-run exclusion are unchanged. This is a local
compatibility policy, not a claim that upstream's XML interpretation is invalid.

