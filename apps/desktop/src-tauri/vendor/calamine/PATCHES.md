# Local Calamine safeguards

This directory contains published calamine 0.40.0 under its MIT license.
The crate archive matches crates.io SHA-256
`553a225397137420dc7aac65d854e91063d61a311e642b5ab1ab65e4219418cb`.
UPSTREAM-SHA256SUMS records every published file except generated Cargo.lock.

0.39.0 fixes RUSTSEC-2026-0628: crafted .xls, .xlsb and .ods files could panic
the reader or make it allocate without limit. 0.40.0 fixes more of the same
kind, including truncated formula tokens and large ODS space counts. GlassWork
release builds abort on a panic, so each of these closed the app.

GlassWork keeps one BIFF safeguard in src/xls.rs. Upstream now expands shared
and array formulas, but leaves a formula empty when it cannot find or decode
the shared one, and skips a PtgExp inside a longer formula. GlassWork reports
"Unrecognised formula" instead, so the host refuses the conversion rather than
silently exporting the cached value. It reports array formulas the same way:
upstream returns them as ordinary formula text, which can calculate a different
value once it is written to XLSX. The earlier fix for the reversed >= and >
tokens is upstream since 0.39.0 and no longer carried.

## Files that differ from 0.40.0

- `src/xls.rs` — refusal of array, unresolved shared and malformed embedded formula tokens; modification notice.
- `src/xlsb/mod.rs` — explicit unsupported-formula errors and rejection of embedded PtgExp; modification notice.
- `src/xlsb/cells_reader.rs` — array/invalid shared formula and invalid-row refusal; modification notice.
- `PATCHES.md` — this modification record.
- `UPSTREAM-SHA256SUMS` — published-crate baseline hashes.

- `src/xlsx/mod.rs` — authored-text compatibility and modification notice.

XLSB editable import uses the same safety boundary. Array records are refused
rather than converted to independent ordinary formulas, and unreadable or
missing or incorrectly anchored shared definitions and empty formula streams
are refused rather than silently replaced by cached values. Out-of-range row records fail explicitly instead of silently
ending a sheet scan. Read-only cell values remain available for valid files.

## Authored-text compatibility

GlassWork retains leading/trailing run text even when xml:space is absent or
explicitly default. This intentionally differs from upstream 0.40.0 trimming
and preserves the established streaming/compatibility importer contract.
Shared and inline strings use the same boundary. Entity and OOXML escape
decoding, CDATA and phonetic-run exclusion are unchanged. This is a local
compatibility policy, not a claim that upstream's XML interpretation is invalid.
