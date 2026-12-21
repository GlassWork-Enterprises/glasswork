# docx
> Inspect, edit and publish Word documents through the retained GlassDocx engine.

Preserve imports; never rebuild them. Tool schemas carry the fields; this skill teaches the traps.

## Open and inspect

`open_docx` opens DOCX/DOCM, or creates from `create:{title,paragraphs:[{text,style}]}`. Copy `docx_id`/`revision`.

Creation `style` is an id: `Heading1`, not `Heading 1`. `create.title` adds the title; don't repeat it.

`create_assets` places PNG/JPEG refs, not bytes, sized by required `width_twips`/`height_twips`: placement `{kind:"body",after_paragraph:0}` counts `create.paragraphs`, not the title; `{kind:"first_page_header"}` beside `create.first_page_header:{text}`.

`inspect_docx` `query.kind`: `paragraphs`, `structure`, `find` (with `text`), `tables`, `images`, `image_placements`, `links`, `comments`, `tracked_changes`, `sections` (pages, headers/footers), `notes`, `bookmarks`, `fields`. Pass `next_cursor` until `complete`. Read warnings.

Copy complete anchors/change identities. Anchor `kind` is always `docx` (also for tables), never `paragraph` or `table`; preserve `text_version` when present. Run indices count text-less references. Reopen paths after each run.

## Apply edits

`apply_docx_edits` with `base_revision:revision` is atomic, unpublished; read revision/receipt. Offsets are Unicode scalars, not UTF-16/bytes; `expected_text` must match. Line breaks are `\n`; `\r` refuses. Native non-breaking hyphens (U+2011), soft hyphens (U+00AD) and tabs each count as one scalar: use the exact inspected text, including these characters, when locating a range.

- `set_paragraph_text` keeps paragraph properties; `run_start`/`run_end` narrow it.
- `replace_text_range`: nonempty half-open range of run text, no run bounds.
- `replace_all_text` edits every body match (or `scope`'s), sent alone.
- Typing: `insert_text` (`insert_formatted_text` takes `runs`), `split_paragraph` (Enter), `join_paragraph` (Backspace), `replace_text_span` (ends `{anchor,offset}`; across paragraphs, `\n`-joined), `insert_break` (`page`, `column` read `\n`; `section_*` splits, untracked, sole section edit), `insert_field` (`date`: you format `result`; `doc_property`; `ref` to a bookmark; `page_number`, `page_count:true` = Page X of Y; text gains code).
- `format_text_range`: for an entire paragraph, use `start:0`, `end:text_scalar_count` from its inspected `paragraphs` or `find` record, and copy `text` verbatim into `expected_text`; skip empty text. Do not estimate character counts. Omit format properties to keep; `font_size_half_points` 24=12pt; `color` `RRGGBB`|`auto`. `format_paragraph`: `style` is a `paragraph_styles` id; `list` `bullet|numbered|none`; `list_level` 0-8, list-defined; spacing twips; negative `first_line_twips` hangs; `lines_x100:150`=1.5 lines.
- `insert_paragraph` (`after:null` appends; existing style). `delete_paragraph` keeps a cell's, header's or footer's last paragraph; untracked, drops its notes; refuses anchored comments.
- `insert_table`. `edit_table`, anchor in a cell: `insert_rows`/`delete_rows`/`delete_table` track; `set_header_rows`/`set_column_widths` don't; `insert_column`/`delete_column`/`merge_cells`/`split_cell` refuse tracking.
- `insert_note` tracks; `insert_hyperlink` (http(s), mailto) refuses tracking.
- Header/footer anchors take formatting, typing, `insert_hyperlink`, `insert_field` and pictures as body ones do.
- Pictures, twips not EMU: `insert_image_from_asset` adds a PNG/JPEG paragraph `after` or `before` one (no sizes: pixels; header/footer: at most 1440 tall). `replace_image_from_asset` swaps an `image_placements` item (unindexed: `paragraph_image_only` only); indexed, omitted sizes keep its width. `set_image_properties`, untracked, resizes/describes a placement, moves a floating one.
- `set_header_footer` (`section` 0-based; receipts 1-based) replaces a slot's text: `first`/`even` turn on (even doc-wide); keeps a logo, richer refuses; blank default clears its text (creates one where none shows; inherited refuses). `set_header_footer_image_from_asset` sets it. To edit an existing header, use the body ops on its anchors (page numbers: `insert_field` `page_number`). `set_header_footer_options` turns `different_first_page`/`different_odd_even` on or off; parts kept. `set_page_setup`: twips; no `section`: all; keep Word's 1440 margins unless the user asks. None tracked.
- `add_comment`: paragraph/run bounds; `add_comment_text_range`: exact range. `reply_comment`. `set_comment_resolved` (root thread). `delete_comment` (replies first).
- `resolve_change` takes one whole inspected identity (moves travel together) before other edits there; destructive ones refuse unselected nested/structural revisions: resolve those, reinspect.
- `accept_changes`/`reject_changes`: null `scope`/`by_author` = all, else that paragraph/author.

`track_changes:true` records native revisions; fields, controls, nested edits and partial selections refuse. Never broaden an edit to pass.

## Verify and publish

`verify_docx_edits` independently verifies the last transaction: read steps, warnings, preservation, changes (layout unverified).

`save_docx` writes a sibling version. Creation needs `destination`. Never overwrite. Use returned `output.reference`/`path`; DOCM stays DOCM. Report `audit_error` even after publishing.

Verify the saved file with `inspect {target:path,request:{type:"verify",render:true}}` (the saved path, not an `inspect_docx` handle); review; disclose layout limits.
