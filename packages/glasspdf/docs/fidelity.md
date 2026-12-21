# Fidelity matrix

What each read returns faithfully, and what each write changes, keeps and
loses. These are support boundaries measured on the corpus
(`crates/glasspdf-core/fixtures/pdf/`), not a promise that every PDF behaves
the same. Every write is a full rewrite (`FPDF_SaveAsCopy`): pages it does not
touch are preserved semantically, and the receipt's preservation check names
any page or field that changed, but the bytes are not kept. How another
viewer shows the outputs is in [compatibility](compatibility.md).

## Reads

| Read | Faithful to | Not covered |
|---|---|---|
| Text layer and spans | PDFium's character order, axis-aligned glyph boxes; the reader's spans and Workroom's citation anchors come from the same `text_layer` | Semantic reading order; words without usable glyph bounds have no box; whitespace at layout boundaries has no rectangle |
| Right-to-left text | Logical order, Arabic as base letters, not presentation forms (`corpus::a_real_rtl_export_reads_in_logical_order_and_refuses_overlay_it_cannot_draw`) | CJK: no committed probe (the Noto CJK download was declined) |
| Fonts without ToUnicode | Falls back to the declared `WinAnsiEncoding` (`corpus::corpus_font_without_tounicode_extracts_through_winansi`) | Not probed: a font with neither ToUnicode nor a standard or `Differences` encoding |
| Type3 fonts | Parse, render and read through glyph names (`corpus::corpus_type3_font_parses_and_renders`) | Not probed: glyph names that map to no Unicode value |
| Image-only pages | No invented text: `text_selection` and `search` false, no spans, hits, tables or fonts | No OCR in the core; a host may advertise OCR to the agent |
| Search | Over the text layer; a match that wraps returns several boxes; at most 500 hits | Never OCR |
| Links | URL and internal-page targets with boxes | A link with any other action (launch, JavaScript, named) is not listed as a link; it stays in the annotation list |
| Form fields | Text, checkbox, radio, combo and list fields with names, rects, values, `/MaxLen`; XFA, `/Perms` and `/SigFlags` traits | An inherited `/MaxLen` reads as absent; export values of radio widgets are not read |
| Annotations | Every `/Annots` entry with kind, rect, contents, author, `/NM`, appearance presence, pop-up and parent links | A pop-up without `/Type /Annot` is not linked to its parent |
| Images | Image objects (XObjects and inline images, form XObjects descended) with box, pixel size, filters; extraction as PNG | Images inside annotation appearances, patterns or Type3 glyphs are not listed; a rotated image extracts as stored, without its mask |
| Outline and metadata | Outline depth first through `/Dest` and GoTo actions; the eight standard `/Info` keys | XMP is not read |
| Structure tree | Tagged elements pre-order with type, title, alt text, actual text, language, id and marked-content ids | Untagged documents return no elements; no PDF/UA validation |
| Tables | glass-tabular candidates, conservative, with confidence disclosed | Not a table-extraction guarantee |
| Damaged files | Zeroed xref offsets recover whole; a file cut mid-object fails cleanly in a child process within 20 s | Other damage: see the hostile-input corpus ([security](security.md)) |

## Writes

| Write | Changes | Keeps | Loses or does not touch | Receipt checks |
|---|---|---|---|---|
| `overlay` | Draws text and boxes into the page content in embedded Inter | Every other object, annotation and field | A character Inter lacks is refused by name; on a `/Rotate` page the text is drawn in user-space orientation | Text extracted from the saved page; pixels changed in each box; existing text it landed on |
| `fill_form` text | `/V` through the field API; a stale widget appearance is dropped and regenerated; a widget with none is left for the viewer to draw from `/V` | Other fields' values (named in preservation); a restated value's appearance | A value past `/MaxLen` is refused; the `/Perms` UR3 signature is invalidated (warned); an XFA packet is kept, so an XFA viewer may show other data (warned); a widget whose centre another widget covers, or whose rectangle is zero, keeps a stale appearance, reported not visible (unverified for a zero rectangle) | Value read back after reopen; `visible_in_render` measured per widget |
| `fill_form` checkbox, radio | Ticks through PDFium's click path, which writes `/V` and `/AS` as names | Other widgets | A radio button can only be turned on; turning one off is refused | Read back; `visible_in_render` |
| `fill_form` combo, list | Selects one option through the form-fill environment | Other fields | A multi-select list box is refused with its rect | Read back; `visible_in_render` |
| `annotate` | Adds sticky note, highlight, underline, strikeout, square, free text or URL link, each with `/NM glasswork-<id>` | Existing annotations, semantically | `free_text` is a Stamp, not an editable `/FreeText`, and its text is not selectable; page-target links are refused; PDFium's private `/PDFIUM_HasGeneratedAP` is saved beside each generated `/AP` | `has_appearance`; pixels changed; links read back |
| `remove_annotations` | Removes the `/Annots` entry and its pop-up | Replies (`/IRT`) to a removed annotation, as their own annotations | A pop-up whose parent stays is refused | Gone from the saved page; pixels |
| `update_annotations` | `/Contents`, `/T` (author) and `/M`, in place | The appearance stream | Colour cannot change; a `free_text` or Stamp's contents are refused | Read back |
| `flatten` | Bakes fields and annotations into page content (`FPDFPage_Flatten`) | Text stays extractable; an `/XFA` packet stays | The page's whole `/Annots`: links stop working, pop-ups and hidden annotations vanish undrawn (listed); fields leave the AcroForm | Each page read back and rendered against the filled source |
| `watermark` | Draws text at a chosen opacity, foreground or behind the page | Page content | Every output embeds Inter (about 220 KB); a curly apostrophe extracts as U+02BC and fails the text check | Words extracted more often than on the source page; pixels |
| `stamp_image` | Draws a PNG or JPEG the host resolves | Page content | A JPEG with an EXIF orientation other than upright is re-encoded as Flate pixels; covered text is disclosed, not failed | Pixels; on verify, the same pixels as the replay |
| `rotate` | `/Rotate` on every page or the listed ones | Content, annotations, fields | Nothing measured beyond the full rewrite every write makes (above) | Each page's rotation and characters read back |
| `delete_pages` | Removes pages from the page tree | Every other page | Deleted pages' fields stay as orphaned `/Fields` entries; links and outline entries to them resolve to nothing; shared resources stay | `page_map`; each kept page's characters, size and rotation |
| `reorder_pages` | Moves pages in place (`FPDF_MovePages`) | Fields, outline entries and internal links follow their pages | Page labels stay by position | `page_map`; each page's characters |
| `insert_blank_pages` | Adds blank pages | Every other page | Page labels stay by position | `page_map` |
| `crop` | `/CropBox` | Everything outside the rect, still in the bytes | Not removal: PDFium and pypdf extract the hidden text | Cropped pages show the rect's size; `text_outside_crop_retained` counts the hidden characters; `content_removal_performed` is always false |
| `redact` | Removes objects inside the areas, fills each area, rebuilds the file | Objects outside the areas; annotations outside them, actions included | The outline, `/Info`, XMP, JavaScript, attachments, page labels and other catalog entries (listed); a document with fields, a page with extra entries and an object crossing an edge are refused | Extraction, raw bytes and render ([security](security.md)) |
| `split` | One new document per page | Each page's content and annotations | AcroForm, outline, page labels, `/Info`, internal link destinations; refuses encrypted input | `SplitReport` counts fields, outline entries, internal links and custom page labels before and after (`PageCopyCensus`) |
| `merge`, `assemble` | One new document from several | Pages' content, annotations and widgets | AcroForm (widgets stop being fields), outline, page labels, `/Info`; an internal link's destination unless its target page was copied before it from the same input; refuses encrypted or signed input | `AssembleReport` counts fields, outline entries, internal links and custom page labels before and after (`PageCopyCensus`) |

Sources: the receipt notes in `crates/glasspdf-core/src/write/` and the
tests beside them.

## Across every write

- Any document with a signature value is refused. Encrypted documents follow
  `/P` and keep `/Encrypt` ([security](security.md)).
- A transaction whose overlay, fill or annotation edit comes before a page
  delete, reorder or insert cannot be re-verified: those checks address pages
  by number. Apply them as separate transactions.
- A watermark's or stamp's receipt is verified against pixels only in PDFium;
  some viewers ignore text alpha, which PDFKit honors
  ([compatibility](compatibility.md)).
- The preservation check compares each untouched page's sorted characters,
  size and rotation, not their arrangement: two pages drawing the same
  characters differently would pass it.
