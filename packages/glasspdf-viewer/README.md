# @glasswork/glasspdf-viewer

The geometry and text-selection helpers GlassWork's PDF reader draws GlassPDF pages with, typed with the public `@glasswork/glasspdf/types` contract and `@glasswork/paged-surface`. It renders nothing and calls no host: a reader supplies the core's page renders and `PdfPageContent` and lays them out.

```ts
import { pdfPointFromClient, positionPdfBox, selectedPageRects, spanBboxAttribute, textSpanStyle } from '@glasswork/glasspdf-viewer';

const box = positionPdfBox(span.bbox, page); // CSS percentages of the displayed page
Object.assign(element.style, textSpanStyle(span.bbox, page, scale)); // transparent text along the run
element.setAttribute('data-bbox', spanBboxAttribute(span.bbox)); // inside a data-page-number element
const selected = selectedPageRects(getSelection()!, root.querySelectorAll('[data-bbox]'));
const at = pdfPointFromClient(event, pageElement.getBoundingClientRect(), page, scale, viewRotation);
```

Content rects (`PdfTextSpan.bbox`, link and annotation rects, search and anchor boxes) are in the page's unrotated user space, bottom-left origin; a page's descriptor size is its displayed size, which a `/Rotate` of 90 or 270 swaps. `positionPdfBox` maps the first onto the second, and `pdfPointFromClient` maps a pointer back through a CSS view rotation into user space, the frame every edit takes. Both assume the page box starts at the origin. `textSpanStyle` sizes a span's transparent text to the glyph height and turns it with the page (vertical on a sideways page, half a turn at 180 and 270), so it stays on its own run and a drag along the glyphs selects from the run's start; it assumes the run is horizontal in user space. `selectedPageRects` returns whole spans the selection touches, on the page holding most of them.

There is no viewer class: the package exports only what GlassWork's reader uses today.

Build: `corepack pnpm build`. Geometry tests and the import boundary: `corepack pnpm test`. Real-core browser specs (writes fixtures with the `glasspdf` CLI, so set `GLASSPDF_PDFIUM_LIB_DIR`): `corepack pnpm test:browser`. Packed-tarball consumer: `corepack pnpm test:package`.
