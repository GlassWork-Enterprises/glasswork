# Accessibility

GlassPDF makes no PDF/UA claim, and no validator has run on its output. This
page says what it reads of a document's accessibility structure, what its
writes do to that structure, and what GlassWork's reader offers.

## What GlassPDF reads

| Read | What it returns | Evidence |
|---|---|---|
| `structure(page, max)` | Whether the document is tagged (`/MarkInfo /Marked true`) and the page's structure elements pre-order: depth, type after the role map, title, alt text, actual text, language, id and marked-content ids | `fork_patches::corpus_tagged_structure_reads_elements_with_depth_and_alt_text` on `tagged.pdf` |
| `outline(max)` | Bookmarks depth first, with their pages | `corpus::corpus_outline_and_metadata_read_back` |
| `metadata()` | The `/Info` title, author, subject and keywords, among others | same |
| `text_layer`, `page_content` | Text in PDFium's character order, which follows the content stream, not the structure tree | `crates/glasspdf-core/fixtures/pdf/README.md` |

The agent reads the same through `inspect_pdf` (`structure`, `outline`,
`metadata`). Untagged documents return no structure elements; PDFium loads no
tree for them.

Not covered: reading order from the structure tree, `/Lang` on the catalog,
table header associations, and any check that the tags match the content.

## What writes do to structure

- **In-place writes** (`overlay`, `fill_form`, `annotate`, the annotation
  edits, `watermark`, `stamp_image`, `rotate`, the page operations, `crop`,
  `flatten`) save the same document, so they do not drop its catalog or
  structure tree; no test reads a tree back after one of them. What they draw
  is not tagged: overlay text, watermarks and stamps carry no marked content,
  and no structure element is added for them. Whether the existing tree still
  matches the page after an edit is not measured.
- **Rebuilds** (`redact`, `split`, `merge`, `assemble`) copy pages into a new
  document, which drops the structure tree with the rest of the catalog.
  `redact` lists what it dropped.
- A `free_text` annotation's text is not in the selectable text layer, so a
  screen reader reading text does not find it.

## HTML export (GlassWork's host)

GlassWork prints HTML through its pinned Chromium (147.0.7693.0) with
`generate_tagged_pdf` and `generate_document_outline` set. Chromium tags by
default: on a two-page report, a print with neither flag was already tagged on
both pages (18 and 9 structure elements). Setting both flags added a
four-entry outline from the headings and 725 bytes; the tagging flag keeps
tagging on if Chromium's default changes (measured 2026-09-30; locked by
`headless::print_tests::print_to_pdf_outlines_the_headings_and_tags_the_pdf`).
That is Chromium's tagging; GlassPDF reads it back and does not validate it.
PDF/A and PDF/UA conformance are open product decisions.

## GlassWork's reader

The reader draws a transparent text layer over each page from the core's
spans, so the browser's own selection and copy work on it, and its controls
(search, the form panel's fields and radio options, the comment composer)
are labeled and reached by role in the end-to-end specs
(`apps/desktop/e2e/pdf-reader-editing.spec.ts`,
`pdf-reader-encrypted.spec.ts`). This is focused automated evidence, not an
accessibility audit: screen-reader speech, keyboard-only use of the whole
reader and high-contrast modes have not been checked.
