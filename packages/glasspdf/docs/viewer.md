# Viewer packages

Two framework-free TypeScript packages hold the geometry GlassWork's PDF
reader (`apps/desktop/src/components/workbench/PdfReaderWorkspace.tsx`) draws
GlassPDF pages with. The reader imports them directly. Neither renders
anything nor calls a host: the host supplies the core's page renders and
`PdfPageContent` and lays them out.

There is no viewer class. The packages export only what the reader uses, so
there is no second viewer to keep working.

## `@glasswork/paged-surface`

Format-neutral page layout, shared with the DOCX reader: `PagedZoomMode`
(`custom`, `fit_width`, `fit_page`), `PagedViewMode` (`continuous`,
`single_page`), `normalizedRotation`, `rotatedPageSize`, `pagedSurfaceScale`
and `clampScale`. It imports nothing. It shares viewport mechanics only; PDF
geometry stays in the viewer package.

## `@glasswork/glasspdf-viewer`

PDF geometry and text selection, typed with `@glasswork/glasspdf/types`:

| Export | What it does |
|---|---|
| `positionPdfBox(bbox, page)` | Maps a content box in unrotated user space (bottom-left origin) to CSS percentages of the displayed page |
| `pdfPointFromClient(event, rect, page, scale, viewRotation)` | Maps a pointer back to a PDF point in user space, the frame every edit takes, through a CSS view rotation |
| `textSpanStyle(bbox, page, scale)` | Sizes a span's transparent text to the glyph height and turns it with the page, so a drag along the glyphs selects from the run's start |
| `spanBboxAttribute`, `selectedPageRects(selection, spans)` | Tag each span with its box; read back the whole spans a browser selection touches, on the page holding most of them |
| `PdfRect`, `PdfPageFrame`, `PdfViewRotation`, `PdfTextSelection`, `PdfTextSpanStyle` | The types those take |

## Limits

- The page box is assumed to start at the origin.
- Text runs are assumed horizontal in user space.
- A selection returns whole spans, not characters inside a span.
- Selection and hit-testing on `/Rotate` 0, 90, 180 and 270 pages are
  browser-tested against the core's own renders
  (`tests/browser/viewer.spec.ts`: boxes at three zooms, boxes on the ink the
  core rendered, a click mapped back at every view rotation, a drag along a
  run, a drag over two lines, a selection across pages).
- The reader's form-badge order uses user-space y, so on a rotated page it may
  not follow reading order.

## Tests

`pnpm --dir packages/glasspdf-viewer test` runs the geometry tests and the
import-boundary check. `test:browser` writes its fixtures with the `glasspdf`
CLI (set `GLASSPDF_PDFIUM_LIB_DIR`) and runs the Playwright specs.
`test:package` packs both packages and imports them from a clean consumer.
The SDK workflow runs all three in CI; locally they ran on 2026-10-01.
