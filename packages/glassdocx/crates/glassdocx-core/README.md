# glassdocx-core

The GlassDocx engine: owned, retained DOCX/DOCM structure with typed edits,
review, and verified surgical saving.

- `DocxDocument` owns the source bytes, a semantic descriptor, and a
  content-addressed revision. The descriptor lists paragraphs and runs (body,
  headers, footers, notes, text boxes), list labels, tables, images, links,
  comments, bookmark names and tracked changes, and counts page breaks.
  Sections, notes, bookmarks and fields are typed records read on demand.
- `EditSession` (also usable as `DocxSession`) adds bounded exact-byte
  undo/redo, a revision-stamped event journal, revision-guarded apply, and
  retention of the transaction and receipt behind each edit for independent
  replay. The mechanics are generic (`SessionDocument`); DOCX is the first
  surface, PDF and slides can follow.
- 32 typed wire operations compile both human and agent edits through one
  mutation model. Every apply returns a preservation report plus a reopened,
  independently replayed verification receipt. A transaction that patches
  nothing fails verification with a named reason instead of shipping a
  version for an empty edit.
- Bytes at the boundary: the core never opens a path. Saving returns bytes
  plus the verification report.

Part of the [GlassDocx](../../README.md) workspace. Apache-2.0.
See `docs/api.md`, `docs/compatibility.md`, and `docs/rendering.md` in the
workspace root.
