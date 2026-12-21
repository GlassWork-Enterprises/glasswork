# pdf
> Edit PDFs with open_pdf, inspect_pdf, apply_pdf_edits, verify_pdf_edits, save_pdf; make them with pdf_export. Sources are never rewritten.

## Open and inspect

`open_pdf {source:"form.pdf"}` returns `pdf_id` and `revision`; copy both into later calls. Relay `fidelity_warnings`. `password_required`: tools take no passwords and the reader's unlock does not reach them; ask the user for an unprotected copy, never for the password.

`inspect_pdf {pdf_id,revision,query:{kind:"forms"}}` reads one revision. Kinds: `forms` (name, kind, page, rect, value, `fillable`, `max_length`, `nearby_text`), `content{page}` (text boxes in points, origin bottom-left; `y` is the baseline), `annotations{page?}` (id, index, rect, `has_appearance`), `images{page}`, `text{page?}`, `search{query}`, `links{page}`, `describe`, `security`, `fonts`, `outline`, `tables`, `render{page,width_px}`, `ocr{pages}` when `capabilities.ocr`. Citing via `inspect`: non-null `ocrConfidence` means OCR ran; recheck figures.

Preserve layout. White covers, stamps and crops retain text, images and signatures; never call them redaction.

## Edit

`apply_pdf_edits {pdf_id,transaction:{base_revision:revision,edits:[...]}}` is atomic and unpublished; a stale revision refuses. Read `receipt.verification`; `incomplete` never passes.

- `fill_form {fields:{name:value}}`: string, boolean, `{choice}` or `{group_option}`. Pick fields by `nearby_text`, never by name order. Check each `read_back` and `visible_in_render`; relay `warnings`. Overlays do not update fields.
- `overlay {operations:[{kind:"text",page,x,y,text,size?,align?} | {kind:"rect",page,rect:[l,b,r,t],stroke_width?,fill?,color?}]}`: `fill` is BOOLEAN, `color` RGB 0-255. Check `collision_count`, `texts_missing`, `visible_in_render`. Keep curly quotes: `’`/`”` extract as `ʼ`/`ˮ` into `texts_missing`; say so.
- `annotate {annotations:[...]}`: notes, markup (`text` plus `occurrence`, or rects), boxes, links. Check `has_appearance`, `visible_in_render`, `text_fits`.
- `remove_annotations`/`update_annotations` target `{id}` or `{page,index}`; widgets refuse.
- Pages: `rotate`, `delete_pages`, `reorder_pages`, `insert_blank_pages`, `crop` (hides, removes nothing); labels stay by position.
- `watermark` is selectable text (opaque images hide `background`); `stamp_image {page,rect,asset:"seal.png"}` is not a digital signature; relay `covered_text`.
- `flatten` bakes in fields/annotations; links die; not redaction.
- `redact {areas:[{page,rect}]}` (last edit; flatten forms first) removes objects, rebuilding the file; relay `collateral_text`, `document_level_dropped`, `fonts_keeping_removed_glyphs`. Deliver only `passed`.

## Save

`verify_pdf_edits {pdf_id,revision}` replays the edit: `verified`, `incomplete`, `failed` or `unedited`. `save_pdf {pdf_id,revision,destination?}` re-verifies and publishes a new file (default: next `_vNN`); report its `path` and `completion`; `incomplete` still publishes, so relay `warnings`.

## Make

- `create_pdf_from_html {outputPath,html,assets?:[{name,path}],textMode?,imagePages?:[n]}`: self-contained HTML/CSS with `@page`: inline CSS/scripts, fonts as data URIs, PNG/JPEG via `asset:name` or data URIs; file/http assets and broken assets refuse. Set a title; check `pageCount`. Every mode refuses a blank page (overflow: fix the HTML); `selectable` refuses textless pages not in `imagePages`; use `"image"` plus OCR for raster artwork. Never fake extraction with invisible/tiny duplicates; extraction does not prove images loaded. Relay `warnings`.
- `create_text_pdf` (Helvetica/WinAnsi), `split` (new page-N.pdf only), `merge` (relay what it dropped), `extract_image {path,page,index,outputPath:.png}` (`index` from `images`), `ocr {path,outputPath:.txt|.md}`, `runtime_info` (never retry unavailable renderers).

## Verify and deliver

1. `inspect {target:path,request:{type:"verify",expectedText:[...],render:true}}` checks one saved file (takes the saved path, not an `inspect_pdf` handle); `textSource:"ocr"` (also per batch member) for pixel text. Success does not prove layout or removal; look at renders.
2. Batches: `pdf_export {action:"publish_manifest",manifestPath:"manifest.json",batch:[{clientId:"A",path:"a.pdf",expectedText:["Account-A","25"],render:true}]}`. Include EVERY client with identity/value checks; IDs are only labels. Require `published:true`. Later writes invalidate it.
3. `artifact_outputs`: reselect corrected versions; never recreate discarded files.
