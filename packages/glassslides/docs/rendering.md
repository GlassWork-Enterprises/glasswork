# GlassSlides rendering and text fit

How the preview is drawn, what it draws, what a text fit means, and one row
per capability flag. The preview is a supported-objects approximation, not
PowerPoint's rendering: `native_powerpoint_rendering` is `false`, and no
check below compares against PowerPoint
([native-powerpoint.md](native-powerpoint.md), NOT RUN). Citations such as
`test:render_and_search_bounds_hold_at_their_limits` name `glassslides-core`
test functions; `tests/docs_claims.rs` locks every citation, every flag row
and its value.

## How a slide is drawn

- `render(slide)` returns an SVG stage the size of the slide, in points: the
  background, then the layout and master artwork, then the slide's own
  objects in shape-tree order, with each text object's measured fit. The
  core lays out text itself, shaping with rustybuzz as resvg does, and
  places each line as its own `<text>`, unclipped, so an overflow stays
  visible — `test:resvg_draws_each_line_at_its_computed_position_and_width`.
- Fonts are the bundled faces in `assets/fonts` only; the core never loads
  system fonts. The SVG embeds the faces it draws with, or, with
  `SlideFaceEmbedding::Referenced`, leaves them for the caller to supply
  once — `test:a_referenced_render_is_the_inline_render_without_its_faces`.
- The SVG fetches nothing and carries no script: text is escaped, and
  pictures travel as data URLs —
  `test:malicious_text_cannot_create_svg_markup_or_external_resource`.
- `render_png(slide, width)` rasterises that SVG with resvg 0.47 at a width
  clamped to 320–1920 px, refusing a raster taller than 4096 px —
  `test:render_and_search_bounds_hold_at_their_limits`. GlassWork shows the
  SVG in its webview, not the PNG.

## What the preview draws

| Object | Drawn as | Tested |
| --- | --- | --- |
| Text | One `<text>` per laid-out line: insets, vertical anchor, alignment, paragraph margins, line and paragraph spacing, bullets and arabic, alphabetic and roman numbers, at the scale `normAutofit` stores | `test:a_long_paragraph_wraps_inside_its_frame_and_fits`, `test:line_spacing_sets_each_lines_pitch_and_the_room_above_its_text`, `test:stored_autofit_scales_size_and_spacing_and_is_reported` |
| Rectangle, rounded rectangle, ellipse | Its solid fill, own or from the shape style; no outline | `test:slide_object_fills_resolve_theme_colours_or_say_why_not` |
| Picture | Its PNG or JPEG stretched to its box; past the preview's image limits, a retained box | `test:real_corpus_png_has_bounded_dimensions_and_measured_preview`, `test:oversized_image_bytes_keep_the_original_and_quote_the_preview_limits` |
| Table | Each cell's own fill, text and solid edges; unset edges as thin grey lines; table styles not applied | `test:report_table_draws_its_cells_text_and_grid_not_a_retained_box`, `test:merged_cells_hide_their_continuations_and_cells_keep_their_own_fills_and_edges` |
| Group | Its members, placed through the group's transform | `test:a_grouped_shapes_fixture_renders_its_children` |
| Chart GlassSlides drew as shapes | Bars, lines, pie wedges with their arcs, and labels | `test:each_chart_kind_previews_its_shapes_and_no_retained_box` |
| Any other object | A grey dashed box labelled with its name and kind, such as "Table 2 (Table, retained)" | `test:tables_the_reader_cannot_map_stay_retained_and_say_why`, `test:a_grouped_shapes_fixture_renders_its_children` |
| Background | Solid, linear gradient or stretched picture; any other fill draws white with a warning | `test:slide_and_layout_backgrounds_win_over_the_master`, `test:a_stretched_picture_background_is_encoded_once_and_drawn_full_stage`, `test:unsupported_and_hostile_backgrounds_draw_white_with_a_reason` |
| Layout and master artwork | Beneath the slide's objects unless `showMasterSp` hides it; retained artwork left undrawn | `test:master_logo_and_gradient_draw_beneath_every_slide`, `test:show_master_shapes_off_hides_artwork_on_a_slide_or_through_its_layout` |
| Effects | Not drawn; artwork effects carry a warning | `test:artwork_preview_limits_are_named_objects_and_text` |
| Outlines | Not drawn, except a chart's lines and wedge outlines | unverified: no test asserts that a slide object's outline is left undrawn |
| Flips | Not drawn: a flipped object draws unmirrored | unverified: no test asserts the unmirrored drawing |
| Tab stops | Not applied: a tab previews as a space | unverified: no test covers tabs |
| Comment markers | Not drawn | unverified: no test asserts their absence |

## Text fit

`render` reports a fit for each text object on the slide (not for artwork
or group members). A fit is the preview's layout in the faces it names, not
PowerPoint's: wrapping breaks after spaces and hyphens and around CJK
ideographs, never by PowerPoint's own rules.

| Status | Meaning | Tested |
| --- | --- | --- |
| `fits_preview` | Every line fits the box's inner width and the lines fit its inner height | `test:a_long_paragraph_wraps_inside_its_frame_and_fits` |
| `shrunk_by_autofit` | Fits only at the font scale and spacing reduction `normAutofit` stores; the scale is never recomputed | `test:stored_autofit_scales_size_and_spacing_and_is_reported`, `test:autofit_inherits_and_an_unscaled_fit_is_not_shrunk` |
| `overflow` | A line is wider than its room, or the lines are taller than the box | `test:rendering_uses_source_content_and_reports_measured_overflow` |
| `unmeasured_glyphs` | A preview face lacks a glyph, so the extent is unknown; never a fit | `test:text_a_preview_face_cannot_draw_is_never_a_fit` |
| `unsupported_layout` | Laid out but not measured: vertical or multi-column text, or a bullet or number the preview cannot place | `test:vertical_and_multi_column_text_is_previewed_but_not_measured`, `test:a_mark_the_preview_cannot_place_leaves_the_fit_unmeasured` |

Each fit names its measuring faces. A deck typeface with a bundled
metric-compatible face is measured in it; every other typeface is measured
in Inter and labelled `inter_substitute`.

| Deck typeface | Preview face | Tested |
| --- | --- | --- |
| Calibri | Carlito, metric-compatible | `test:a_long_paragraph_wraps_inside_its_frame_and_fits`, `test:resvg_draws_each_line_at_its_computed_position_and_width` |
| Cambria | Caladea, metric-compatible | `test:resvg_draws_each_line_at_its_computed_position_and_width` |
| Arial | Liberation Sans, metric-compatible | `test:resvg_draws_each_line_at_its_computed_position_and_width` |
| Times New Roman | Liberation Serif, metric-compatible | `test:resvg_draws_each_line_at_its_computed_position_and_width` |
| Courier New | Liberation Mono, metric-compatible | `test:resvg_draws_each_line_at_its_computed_position_and_width` |
| Any other | Inter, substitute metrics | `test:text_a_preview_face_cannot_draw_is_never_a_fit`, `test:a_symbol_font_bullet_is_named_as_an_inter_substitute` |

GlassWork separately compares each line's width with the pinned Chromium's
layout of the same text in the same bundled faces (`glass_slides_layout_oracle`,
a host command); the core reports no browser agreement.

## Capability flags

Each flag describes the core only. A host reports its own abilities (file
versioning, PDF export, external apps) itself. The rustdoc on
`SlidesCapabilities` states each flag's limits in full.

| Flag | Value | Covers | Tested |
| --- | --- | --- | --- |
| `retained_package` | `true` | Parts an edit does not name stay byte-identical | `test:source_part_boundaries_are_measured_not_assumed`, `test:text_geometry_and_notes_share_verified_surgical_transaction_and_replay` |
| `semantic_inspection` | `true` | The descriptor: slides, objects, text, notes, layouts, warnings | `test:reads_real_office_template_layout_notes_images_and_tables` |
| `search` | `true` | `search` over object text, table cells and retained text; `resolve_anchor` | `test:search_finds_table_cells_on_their_frame_and_anchors_resolve`, `test:search_finds_table_cells_by_row_and_column_and_skips_hidden_merged_text` |
| `stable_anchors` | `true` | `{part, shape_id}` anchors survive edits to other objects and slides | `test:moving_a_slide_rewrites_only_the_slide_list_and_keeps_anchors`, `test:reordered_deck_insertions_keep_existing_anchors_stable` |
| `text_edits` | `true` | `set_text` | `test:text_geometry_and_notes_share_verified_surgical_transaction_and_replay`, `test:slides_text_edits_preserve_default_and_paragraph_local_namespaces` |
| `geometry_edits` | `true` | `set_geometry`, inherited boxes and flips included | `test:set_geometry_on_an_inherited_box_writes_the_placeholder_own_transform`, `test:a_flipped_object_moves_and_keeps_its_flips` |
| `speaker_notes` | `true` | Reading notes, `set_notes`, `replace_notes_text` | `test:replace_notes_text_keeps_a_hyperlink_run_and_fields`, `test:notes_transactions_replay_to_identical_bytes` |
| `versioned_saving` | `false` | The core returns bytes and never names or writes files | `test:no_host_imports_in_core_sources` |
| `native_powerpoint_rendering` | `false` | Nothing is verified against PowerPoint | not run: PowerPoint is not installed, and Windows validation is out of scope ([native-powerpoint.md](native-powerpoint.md)) |
| `font_size_edits` | `true` | `set_font_size` on every run of a text object | `test:font_size_preserves_mixed_runs_fields_links_and_untouched_package_parts`, `test:font_size_already_on_every_run_never_ships_a_reordered_tag` |
| `shape_deletion` | `true` | `delete_shape`; animated slides refuse | `test:delete_and_layout_binding_preserve_package_inventory`; the animated-slide refusal is unverified |
| `layout_binding` | `true` | `set_layout` to a layout in the package, `reset_placeholders` | `test:rebinding_keeps_an_inherited_box_the_new_layout_has_no_slot_for`, `test:reset_placeholders_restores_the_inherited_box_a_geometry_edit_pinned` |
| `creation` | `true` | `SlidesDocument::create` from the bundled 16:9 template | `test:creation_has_real_layouts_notes_and_reopens_through_the_same_core`, `test:creation_template_master_and_layout_placeholders_lie_inside_the_slide` |
| `png_render` | `true` | `render_png` | `test:real_corpus_png_has_bounded_dimensions_and_measured_preview`, `test:render_and_search_bounds_hold_at_their_limits` |
| `measured_text_fit` | `true` | Each text object's lines, extent, fit status and measuring faces | `test:rendering_uses_source_content_and_reports_measured_overflow`, `test:a_created_title_fits_its_box_at_the_inherited_size` |
| `edit_session_history` | `true` | `SlidesSession`'s bounded undo and redo | `test:apply_if_admits_within_budget_and_tracks_history` |
| `text_wrapping` | `true` | Wrapping, line breaks, spacing, bullets and numbers in the preview | `test:a_long_paragraph_wraps_inside_its_frame_and_fits`, `test:a_hyphen_breaks_a_line_except_before_a_digit`, `test:automatic_numbers_count_per_level` |
| `resolved_typography` | `true` | Size, face, weight, colour and spacing resolved through the style chain, with their sources | `test:report_typography_resolves_through_the_master_and_theme`, `test:report_text_colours_resolve_through_the_master_style_and_hyperlink` |
| `master_artwork_rendering` | `true` | Backgrounds and layout and master artwork | `test:master_logo_and_gradient_draw_beneath_every_slide`, `test:slide_and_layout_backgrounds_win_over_the_master` |
| `slide_structure_edits` | `true` | `delete_slide`, `move_slide` | `test:deleting_a_slide_removes_it_its_notes_and_their_wiring_only`, `test:moving_a_slide_rewrites_only_the_slide_list_and_keeps_anchors` |
| `slide_insertion` | `true` | `insert_slide`, `duplicate_slide` | `test:inserting_a_title_only_slide_after_slide_one_inherits_the_master_title_box`, `test:duplicating_a_slide_shares_its_media_and_copies_its_notes` |
| `speaker_notes_creation` | `true` | A notes page, and a notes master when missing, for a slide without notes | `test:set_notes_gives_a_slide_without_notes_a_notes_part_that_reopens`, `test:a_deck_without_a_notes_master_gets_the_templates_once` |
| `shape_authoring` | `true` | `insert_text_box`, `insert_shape`, `insert_image`, `set_z_order` | `test:a_text_box_on_report_slide_one_is_added_on_top_with_the_next_id`, `test:a_picture_on_report_slide_one_lands_on_top_with_its_own_media_and_relationship`, `test:each_stacking_move_changes_only_the_moved_elements_place` |
| `text_formatting` | `true` | `set_text_format`: bold, italic, colour, alignment on a whole object | `test:text_format_writes_every_run_paragraph_and_end_mark_of_one_object` |
| `table_editing` | `true` | `set_table_cell_text`, `insert_table`, `insert_table_row`, `insert_table_column` | `test:a_cell_edit_rewrites_only_that_cell_of_the_slide`, `test:a_table_on_report_slide_one_reopens_as_a_table_on_top`, `test:insert_row_and_column_preserve_existing_cells_and_frame` |
| `group_rendering` | `true` | Group members drawn through the group's transform | `test:a_grouped_shapes_fixture_renders_its_children`, `test:members_follow_the_group_scale_quarter_turns_mirrors_rotation_and_nesting` |
| `comments` | `true` | Legacy and modern review comments, read-only | `test:legacy_comments_read_with_authors_dates_text_and_threaded_replies`, `test:modern_comments_read_with_replies_state_and_the_object_they_are_on` |
| `charts` | `true` | `insert_chart`, `update_chart_data`: charts drawn as shapes, not native charts | `test:a_column_chart_on_report_slide_one_reopens_as_a_chart_with_its_table`, `test:updating_chart_data_rewrites_only_the_slide_and_its_tag_part` |
| `deck_assertions` | `true` | Assertions kept in the deck and evaluated against a revision | `test:added_assertions_are_stored_in_a_presentation_tags_part_and_reopen`, `test:no_predicate_reports_pass_without_computing_it` |
