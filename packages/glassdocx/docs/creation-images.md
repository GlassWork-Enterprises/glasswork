# Native images in new documents

`DocxDocument::create(&DocxCreateSpec)` remains the only new-document writer.
New documents explicitly declare Word compatibility mode 15 so modern native
comment-thread state can survive Save As; imported compatibility settings are retained.
`body_images: Vec<DocxBodyImage>` embeds each image after its zero-based index in
`paragraphs`, excluding the optional title. Images sharing an index retain input
order. Each image occupies a separate inline drawing paragraph. A paragraph must
exist at the supplied index, including for an image-only document.

`first_page_header: Option<DocxFirstPageHeader>` accepts an optional image followed
by optional plain text. At least one is required. The writer emits a native Word
first-page header reference and `titlePg`; subsequent pages have no header. Its
reserved top margin applies to the whole section. Text is rendered at 10 points,
limited to `MAX_CREATE_HEADER_TEXT_CHARS` Unicode scalars without tabs or line breaks.

`DocxImageSpec` contains owned `bytes`, `format: DocxImageFormat::{Png,Jpeg}`,
`width_twips`, `height_twips`, and nonempty `alt_text`. A twip is one twentieth of a
point; 1440 twips is one inch. Display dimensions are explicit and are not inferred
from encoded DPI. Callers preserve aspect ratio when that is desired. Alt text is
valid XML text of at most `MAX_IMAGE_ALT_TEXT_BYTES` UTF-8 bytes and is escaped into the native drawing's
accessible description.

Creation accepts at most `MAX_CREATE_IMAGES` images, each at most
`MAX_CREATE_IMAGE_BYTES` and together at most `MAX_CREATE_IMAGE_TOTAL_BYTES`.
Image signatures must match the declared format and an actual bounded decode must
succeed. Raster dimensions are limited to 10,000 pixels on either axis and 25
million pixels total. The decoder has a 100 MiB allocation budget; codec internal
allocation accounting is best effort, while pixel and dimension bounds are explicit.
The writer embeds the exact supplied PNG/JPEG bytes, without recompression.

Drawings cannot exceed the text width, `MAX_CREATE_IMAGE_WIDTH_TWIPS`. Header images
are at most `MAX_CREATE_HEADER_IMAGE_HEIGHT_TWIPS` tall. Body images must fit the
actual text height after header and inline spacing allowances;
`MAX_CREATE_IMAGE_HEIGHT_TWIPS` is the absolute upper bound, and a header reduces it. A 6-by-3-inch chart uses width 8640 and height 4320. Invalid placement,
image data, dimensions or accessible text fail before any document is returned.

The core never resolves paths or URLs. Agent requests use authorized host asset
references through `open_docx.create_assets`; see [the API guide](api.md). Subsequent
text and review transactions preserve embedded media and header parts. This feature
does not add general imported-image editing, chart data authoring, section composition,
or a Microsoft Word pagination engine.
