# pptx
> Open, inspect, edit and publish presentations through the retained GlassSlides engine.

Preserve imports; never rebuild them. Native PowerPoint appearance is
unverified; say so.

## Open and inspect

`open_pptx {source:"deck.pptx"}` opens PPTX/PPTM/POTX. Copy `pptx_id` and
`revision` into later calls; each apply returns the next revision. `deck`
has `format`, `has_macros` (wired VBA), `capabilities` and `limits`;
despite `versioned_saving: false`, `save_pptx` writes a `_vNN` copy.

`inspect_pptx {pptx_id,revision,query:{kind:"slides"}}` gives each slide's
`part`, title, `layout_part` and `notes_part`. `shapes` (with `slide_part`)
gives `{part, shape_id}` anchors, text, `rect`, `geometry_source`,
`geometry_editable` and `opaque_kind`; `table` (with `anchor`) its cells;
also `find`, `layouts`, `notes`, `unmappable` and `render` (`text_fit`,
PNG). Pass `next_cursor` as `cursor` until `complete`. Group and chart
members and review comments are read-only.

## Apply edits

`apply_pptx_edits {pptx_id,transaction:{base_revision,edits}}` is atomic
and publishes nothing; a stale revision or a no-op edit applies nothing.

- `set_text {anchor, text}` rewrites the whole object in its first run's
  format (no find and replace: say when mixed formatting is lost); fields,
  links and opaque interiors refuse.
- `set_font_size {anchor, font_size}` (1–400 points with at most 2 decimal places)
  and `set_text_format {anchor, bold, italic, color: "#RRGGBB", alignment:
  left|center|right|justify}` set every run, keeping links and fields.
- `set_geometry {anchor, rect: {x,y,width,height,rotation}}` in
  points/degrees: an inherited box becomes explicit, flips stay, groups
  move whole; `geometry_editable: false` refuses.
- `delete_shape {anchor}`; animated slides refuse.
- `set_notes {part, text}` rewrites or adds notes; `notes_editable: false`
  refuses (links, fields, line breaks, or no `notes_part` possible).
  `replace_notes_text {part, find, replace, occurrence}` swaps one match,
  keeping runs; without `occurrence` (1-based) `find` must match once.
- `set_layout {part, layout_part}` binds a package layout; placeholders
  without a slot keep their box. `reset_placeholders {part}` makes them
  follow the layout again. Off-slide boxes refuse.
- `delete_slide {part}` refuses the last, custom-show and linked-to slides.
  `move_slide {part, after}` (no `after`: first).
  `insert_slide {layout_part, after, title, body, notes}` uses a `layouts`
  part.
  `duplicate_slide {part, after}` refuses charts, embeds, diagrams,
  comments and tags.
- `insert_text_box {part, rect, text, font_size}`, `insert_shape {part,
  rect, geometry: rect|round_rect|ellipse, fill: "#RRGGBB", text}` and
  `insert_table {part, rect, rows: [[text]], header}` add front-most
  objects. `insert_image_from_asset {part, rect, source_ref, alt_text}`
  adds a project PNG or JPEG by path; never send `insert_image` bytes.
- `set_z_order {anchor, position: front|back|forward|backward}`.
  `insert_table_row {anchor, row}` and `insert_table_column {anchor, column}`
  insert below or to the right of a zero-based position in an unmerged
  table. The new and old cells share the original height or width.
  `set_table_cell_text {anchor, row, column, text}` takes zero-based
  `table` cells; merged cells refuse.
- `insert_chart {part, rect, chart: {kind: bar|column|line|pie, title,
  categories, series: [{name, values}], number_format}}` draws shapes from
  a table the deck keeps; `update_chart_data {anchor, chart}` redraws it.
  Not native: no PowerPoint Edit Data; say so.
- `add_assertion {assertion: {id, scope: {kind: deck|slides|shapes},
  predicate: {kind: text_fits|within_safe_margin|fonts_within|
  colors_within|has_title}}}` keeps a deck check; `remove_assertion {id}`
  drops it. Receipts re-check those an edit touches; `stale` is never a
  pass.

Receipts give `slide_order`, `created_slides`, `created_shapes` and
`changed_slides`.

## Create, verify and publish

`open_pptx {create:{slides:[{title,bullets,notes}]}}` makes 1–32 slides
from the template; for brand fidelity, open a branded deck.
`verify_pptx_edits {pptx_id,revision}` replays the last transaction to
the same bytes. `save_pptx {pptx_id,revision}` verifies, then writes the
next `_vNN` sibling in the package's format; a created deck needs a
`.pptx` `destination`. Never overwrite. Use the returned `path`; report
`audit_error`.

Save performs the replay check itself, so an explicit verify immediately
before saving is optional. A successful replay is reused only for the same
base, transaction and output revision; source guards still run on every save.

Then verify the file, passing that `path` as `target`: `inspect {target,
request: {type: verify, expectedText, render: true}}` (the render previews
slide 1). `fits_preview` and `shrunk_by_autofit` fit in the faces
`text_fit` names, not PowerPoint's. Report unsupported objects and
unreviewed slides.

After apply, recovery_available true means an exact private checkpoint exists, not a published file or completed task. False or absent means no recovery is promised. Handles expire with the run; never offer to resume a stale handle. Use the recovery card to open or save a retained copy.
