# Changelog

Changes to the GlassSlides workspace. No release has been published to a
registry.

## 0.1.0-alpha (unreleased)

The crates carry version `0.1.0`. "Alpha" means any 0.x release may change
the Rust API and the wire form of operations, receipts and descriptors
([support policy](docs/support.md)).

### glassslides-core

- Opens PPTX and PPTM packages (POTX through the same reader, unverified in
  the core: [formats](docs/support.md)) from owned bytes into a retained
  descriptor: slides, shapes with stable part/shape anchors, layouts and
  their placeholder slots, notes, images, tables, groups, charts drawn as
  shapes, deck assertions, and review comments (read-only). Legacy `.ppt`
  is refused.
- Resolves inherited text size, colour and placeholder geometry through the
  slide, layout, master and theme, and reports where each value came from.
- Applies typed, revision-bound transactions (`SlidesOperation`): text,
  notes, font size and format, geometry, z-order, layouts and placeholders,
  slide insert, duplicate, delete and move, text boxes, preset shapes,
  pictures, tables, shape-drawn charts and deck assertions. Each apply
  returns a preservation report and a verification receipt built by
  reopening and replaying the edit; a transaction that changes nothing fails
  verification.
- `SlidesSession`: bounded exact-byte undo and redo, revision guards,
  byte-budget admission and an event journal, shared with GlassDocx through
  `glass-opc`.
- `SlidesDocument::create` writes a 16:9 deck from the bundled template.
- Renders slide previews to SVG and PNG with bundled faces only (Inter, and
  Carlito, Caladea and Liberation as metric-compatible stand-ins for
  Calibri, Cambria, Arial, Times New Roman and Courier New).
- The optional `schema` feature generates the operations' JSON Schema.
- An edit whose `shape_id` no object on its slide carries is refused with
  the slide's real ids and names (at most 32), not only "Slide shape anchor
  is stale", so the next call can copy an anchor. The refusal stays
  `StaleAnchor`.
- Takes zip 9 through `glass-opc` (RUSTSEC-2026-0367, -0368, -0369). A save
  copies each untouched entry's attribute bytes from the source, so the
  breadth corpus, tool traces and native PowerPoint bundle were regenerated;
  their parts, CRCs and compressed streams did not change.
- Reads slide XML with quick-xml 0.41 (RUSTSEC-2026-0194, -0195). Text and
  attribute values read as before; a bare `&` in text (not well-formed XML)
  now fails the read.

### glassslides-cli and glassslides-agent

- Internal and unpublished: a `glassslides` command, five agent tools
  (`open_pptx`, `inspect_pptx`, `apply_pptx_edits`, `verify_pptx_edits`,
  `save_pptx`) and an MCP server confined to one directory. Native
  PowerPoint rendering is unverified.

### Release readiness

- An independent consumer (`examples/consumer`) exercises the public API
  from its own workspace.
- `scripts/dependency-audit.py`, `scripts/isolation-check.py` and
  `scripts/package-check.py` check dependency and font licences, a
  relocated build with only `glass-opc` beside the workspace, and the file
  set a published core would ship.
- Publication is blocked: `glass-opc` must reach a registry first, and
  publishing is an owner decision. Native PowerPoint checks are NOT RUN
  ([checklist](docs/native-powerpoint.md)).
- The native PowerPoint bundle covers find-and-replace, object deletion, a
  macro-enabled deck and both comment formats. `tests/bundle_fresh.rs` fails
  when a committed bundle file, the manifest or the checklist's table
  differs from what the engine writes, and `scripts/native-powerpoint-bundle.py`
  and `scripts/macos-powerpoint.sh` prepare the macOS PowerPoint run, which
  has not happened: PowerPoint is not installed on the validation Mac.
- `scripts/interop-check.py` checks every bundle and corpus deck with
  readers other than PowerPoint: LibreOffice's PDF and PPTX saves, pdfium,
  `glassslides inspect` and a standard-library reader. It also checks each
  edited bundle file's changed parts against the receipts the manifest now
  records. Its scope is non-PowerPoint, so it does not close the PowerPoint
  gate.
