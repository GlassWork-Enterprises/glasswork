# glassslides-core

The GlassSlides engine: owned, retained PPTX/PPTM structure with typed edits,
render/inspect, and verified surgical saving.

- `SlidesDocument` owns the source bytes, a semantic descriptor (slides,
  shapes with stable part/shape anchors, layouts, notes, images, media,
  placeholders), and a content-addressed revision.
- `EditSession<SlidesDocument>` (also usable as `SlidesSession`) adds bounded
  exact-byte undo/redo, a revision-stamped event journal, revision-guarded
  apply, atomic host byte-budget admission via `apply_if`, and retention of
  the transaction and receipt behind each edit for independent replay. The
  mechanics are generic (`SessionDocument` in `glass-opc`); DOCX is the first
  surface, slides the second.
- Typed wire operations ([`SlidesOperation`](src/glass_slides/operations/mod.rs))
  compile both human and agent edits through one mutation model. Font-size
  edits and notes replacements preserve text runs, other formatting, fields,
  and hyperlinks; `set_notes` adds a notes slide (and, when a deck has none,
  the creation template's notes master) to a slide without notes.
  Every apply returns a preservation report plus a reopened,
  independently replayed verification receipt. A transaction that changes
  nothing fails verification with a named reason instead of shipping a
  version for an empty edit — and the session refuses it before anything
  commits.
- Text runs resolve their size, weight, style, typeface and colour through
  the slide, layout, master, theme and presentation styles, and report
  where each size and colour came from (`size_source`, `color_source`);
  colour also follows a shape style's font colour, a link's theme
  hyperlink colour and the `lumMod`, `lumOff`, `tint` and `shade`
  transforms, as LibreOffice reads them. A placeholder without a transform
  takes its layout's or master's box (`geometry_source`), and `set_geometry`
  gives it its own. `set_geometry` keeps flips (`flip_h`, `flip_v`,
  read-only) and moves a group's members with it; `geometry_editable` says
  which objects it can move. A colour the reader cannot resolve is
  `unresolved`, with a warning naming why. A master or theme that cannot be
  read drops its level with a descriptor warning.
- Failures are typed (`SlidesError` / `SlidesErrorKind`): stale anchors,
  stale revisions, malformed input, exceeded limits, refused edits, failed
  verification, and preserved OPC kinds. Package-level failures reuse the
  shared typed OPC errors instead of rewording them.
- Bytes at the boundary: the core never opens a path and never touches the
  host (see `tests/boundary.rs`). Saving returns bytes plus the verification
  report.

Part of the [GlassSlides](../../README.md) workspace. Apache-2.0.
Native PowerPoint validation is machine-gated; see
`../../docs/native-powerpoint.md` (currently NOT RUN).
