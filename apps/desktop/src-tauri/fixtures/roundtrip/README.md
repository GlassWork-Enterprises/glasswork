# Round-trip golden fixtures (master plan SL2)

Drop real-world `.xlsx` workbooks here to add them to the donated-corpus
round-trip goldens in `tests/roundtrip_goldens.rs`
(`donated_fixture_workbooks_round_trip`). Every `*.xlsx` in this directory —
and in `private/` — is picked up automatically and driven through the REAL
app paths: calamine import → DuckDB materialization → op-ledger edit →
zip-surgery export → re-import.

Two passes per workbook:

1. **Unedited**: semantic sheet equality plus per-entry byte identity — every
   source zip entry outside the documented rebuild class (worksheet parts,
   `sharedStrings.xml`, append-only `styles.xml`) must be SHA-identical;
   `calcChain.xml` removal and the `calcPr fullCalcOnLoad` companion are the
   only tolerated deltas, and the provenance manifest the only addition.
2. **Edited**: one membership-neutral numeric ledger edit, then: package
   well-formedness, byte identity for the same untouched class, non-worksheet
   determinism between the unedited and edited exports, and per-sheet
   formula survival across re-import.

## Sanitize before a file touches this directory

Rewrite identifying strings and sensitive values **in place**, preserving
structure, formats, styles, formulas, macros, and the part inventory — never
sanitize by round-tripping through another writer, which destroys the long
tail being tested.

## `private/` — confidential corpus, never committed

`private/` is gitignored. Unsanitizable client/fund workbooks go there: the
test scans it on the donor's machine, CI never sees it. The committed corpus
runs on every push; the private corpus is a manual pre-release gate alongside
the clean-machine hand-test matrix.

Debugging a corpus failure: set `SL2_DEBUG_DIR=<dir>` to keep each
workbook's unedited/edited exports for offline diffing.
