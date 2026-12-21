# GlassSlides viewer

There is no host-free viewer or editor package for GlassSlides yet, and
none is planned until a second consumer needs one. The only UI is
GlassWork's slides workspace, `apps/desktop/src/components/workbench/GlassSlidesWorkspace.tsx`.
A host that wants to show slides today calls the core directly: `render`
gives a self-contained SVG per slide, `render_png` a raster, and the
descriptor gives each object's box, text and anchor for overlays.

## What ties the workspace to GlassWork

- **Paths, not bytes.** Every slides command takes a file path, and the
  host reads, hashes and writes the file (`glass_slides_open`, `_render`,
  `_apply`, `_insert_image`, `_undo`, `_redo`, `_file_status`,
  `_resolve_anchor`, `_check_assertions`, `_layout_oracle` and
  `_open_external`, wrapped by `glassSlidesService.ts`). A viewer package
  would need to accept owned bytes and a descriptor instead.
- **Host sessions.** Undo, redo and rendering a held working version rely
  on GlassWork's registry of open edit sessions and its `_vNN` working
  versions. The core's `SlidesSession` holds history, but GlassWork owns
  where versions go.
- **Faces fetched once.** The workspace asks `glass_slides_render` for an
  SVG whose faces it already holds (`SlideFaceEmbedding::Referenced`) and
  fills `SLIDE_FACE_SLOT` itself, then shows the SVG through a Blob URL.
- **The layout check.** Comparing preview line widths with Chromium is a
  host command that drives GlassWork's pinned Chromium.
- **GlassWork UI.** The workspace imports the shared Workbench ribbon,
  GlassWork's button and icon components, its anchor and file helpers,
  and React.

The TypeScript types the workspace uses (`apps/desktop/src/lib/ipc/glassSlides.ts`)
mirror the core's Rust types and are locked to them by
`slides_contract_locks.rs`, but they are not published as a package.
