# GlassWork's copy of the GlassPDF corpus

The corpus, its generator, its README and the render goldens live with the
GlassPDF SDK in `packages/glasspdf/crates/glasspdf-core/fixtures/pdf/`. This
directory holds the copy GlassWork's own tests read (the handle registry,
the reader commands, artifact verification, the agent's PDF tools and
Workroom citation anchors):

- `generated/`: written by the SDK's `generate.py` together with the SDK copy.
- `real/fw9.pdf`: the committed IRS W-9, copied byte for byte.
- `one-off/`: the self-signed CMS probe, the LibreOffice Arabic/Hebrew
  export and their manifest, written by the SDK's `one-off/make.py` together
  with the SDK copy (made once, never regenerated).

`tests/contract_locks.rs::independent_pdf_corpus_matches_host_corpus` fails
when this copy and the SDK's differ in any file or byte. Regenerate both with
`python3 packages/glasspdf/crates/glasspdf-core/fixtures/pdf/generate.py`;
copy a changed `real/` file to both places. Donated files go in the SDK's
`fixtures/pdf/private/` (ignored), where its donated-corpus test reads them.
