# Rendering

GlassPDF renders through PDFium. A render is a PNG of one page at a requested
width; the core never sniffs or re-encodes what a host displays.

## Width clamp and pixel budget

`render_page(page, width_px)` clamps the width to 160–3200 px
(`PdfLimits::min_render_width_px`, `max_render_width_px`). The width already
includes the device pixel ratio: 3200 px is a 1600 px page at 2x.

A render whose raster would pass `max_render_pixels`, 20,480,000 pixels
(3200 × 3200 × 2), is refused with `LimitExceeded` before PDFium allocates it.
The budget fits every standard paper size at the widest width and refuses a
hostile page instead of allocating gigapixels:

| Page | Width | Pixels | Result |
|---|---|---|---|
| US Legal | 3200 px | 3200 × 5271 = 16,867,200 | Renders |
| 612 × 1400 pt | 3200 px | 3200 × 7320 = 23,424,000 | Refused |
| 612 × 1400 pt | 2976 px | 2976 × 6808 = 20,260,608 | Renders |

GlassWork's reader asks a tall page for the widest 32 px step inside the
budget: a 612 × 6000 pt page renders at 1440 px. Tests:
`pdfium::tests::render_budget_admits_standard_pages_at_the_widest_request_and_refuses_more`
and `pdfium::tests::render_budget_refuses_a_tall_page_through_pdfium_and_renders_it_narrower`.

The same budget bounds the renders a write's verification makes. When a
verification render would pass it, the check reports `incomplete`, not
`passed` (`verify::tests::a_render_check_that_cannot_run_is_incomplete`: an
overlay on a 612 × 14400 pt page).

## Encoder

Renders are PNG. PNG is lossless, which text needs, and in this stack it is
also the faster encoder. `tests::the_display_encoder_is_the_cheaper_of_the_two`
encodes the same page both ways on every test run and fails if JPEG wins.
On 2026-10-01, for one 1700 px text page, a release build printed PNG
6.72 ms (643,377 bytes) against JPEG 21.79 ms (392,415 bytes), and the debug
test profile 141.9 ms against 1,043.6 ms, on a 10-core machine with a load
average of 20 to 31 from other builds
([pdf-32 record](evidence/2026-09-28-pdf-32-docs-matrices-publication-prep.json)).
Only the ordering is asserted. PDFium rasterizes under the process lock; the
encode runs outside it.

## Goldens

`corpus::corpus_render_goldens_hold` pins four renders
(`crates/glasspdf-core/fixtures/pdf/README.md`, Render goldens): plain text,
a `/Rotate 90` page, overlapping mixed-font text, and a scan after GlassPDF
adds a sticky note, a highlight and a square. Each golden stores the raster
size, compared exactly, and a 16 × 16 grid of per-channel (R, G, B) block
means with a tolerance of 12. The test proves the goldens see a yellow
highlight on every run: without it, the blue channel of the 12 blocks it
touches moves by 29 to 156, while the luma of 8 of them moves by only 3 to 9,
inside the tolerance.

The goldens record the SHA-256 of the PDFium library that rendered them,
`df568fcd…` (the macOS arm64 dylib; it carries no version string), not a
release name. Linux PDFium has not rendered them: the SDK workflow runs that
job in CI only, and it has not run for this branch. If Linux drifts past
tolerance, add per-platform goldens rather than loosening the tolerance.

## What a write's receipt measures in pixels

Every write that draws reports what the saved page shows, computed by
rendering it and comparing against the source render:

- `overlay`: each text must be extracted from the saved page and change
  pixels in its box.
- `fill_form`: each widget's box must agree with the request
  (`visible_in_render`): ink added for a written value, removed for a
  cleared one, changed for a changed one. PDFium redraws a text field only
  when the form sets `NeedAppearances`, so this is measured, not assumed.
  Ink lost alone passes a changed value, since "8" to "3" draws inside the
  8; a new value PDFium draws as nothing therefore passes too. A changed
  text value whose widget keeps the appearance stream it had fails, whatever
  ink changed in its box: another widget over its centre, redrawn by the
  same fill, changes ink there.
- `annotate`: each annotation needs an appearance stream (`has_appearance`)
  and changed pixels. Links have no appearance and are checked by reading
  them back.
- `watermark` and `stamp_image`: the bounds must change, and on
  verification must render alike in the supplied output and the replay.
- `redact`: 99% of each area's inner pixels must render in the fill colour,
  and nothing outside the areas may change (see [security](security.md)).

A check that cannot run (an off-page box, a render past the budget) reports
`incomplete`.

## Rotated pages

Content boxes (text spans, links, annotations, search hits) are in the page's
unrotated user space, bottom-left origin. `@glasswork/glasspdf-viewer` maps
them onto the displayed page for `/Rotate` 0, 90, 180 and 270; browser tests
check selection and hit-testing on all four against the core
(`packages/glasspdf-viewer/tests/browser/viewer.spec.ts`). Its stated
assumptions: the page box starts at the origin, and text runs are horizontal
in user space. Overlay text on a 90 or 270 page is drawn in user-space
orientation, so it reads sideways.

## Other viewers

GlassPDF's renders are PDFium's. How Apple's PDFKit draws the same outputs is
in [compatibility](compatibility.md). One measured difference: PDFKit draws a
sticky note's icon at 48 px where GlassPDF draws it at 40 px, the size of its
`/Rect` ([PDFKit pass 1](evidence/2026-09-28-preview-pdf-writer-and-lifecycle.md), F6).
