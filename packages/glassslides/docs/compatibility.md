# GlassSlides compatibility and fidelity

What the engine retains, previews and edits, and what proves each claim.
Each claim cites the `glassslides-core` test function behind it, such as
`test:source_part_boundaries_are_measured_not_assumed`.
`tests/docs_claims.rs` fails when a cited test does not exist, and when a
**Tested** cell cites nothing without saying `unverified` or `not run`.
Tests run on the synthetic corpus in `fixtures/slides/` (python-pptx's
`report.pptx` and `reordered.pptx`, one generated deck per object class and
LibreOffice's save of `reordered.pptx`; see its README) and the creation
template. Nothing here has been opened in PowerPoint
([native-powerpoint.md](native-powerpoint.md), NOT RUN).

## Matrix

| Object | Retained | Previewed | Edited by | Tested |
| --- | --- | --- | --- | --- |
| Parts no edit names | Byte-identical, compressed bytes included | — | — | `test:source_part_boundaries_are_measured_not_assumed`, `test:text_geometry_and_notes_share_verified_surgical_transaction_and_replay` |
| Text boxes and text placeholders | Yes | Laid-out text in bundled faces; size, typeface, colour and box inherited through layout and master | `set_text`, `set_font_size`, `set_text_format`, `set_geometry`, `delete_shape`, `insert_text_box` | `test:report_typography_resolves_through_the_master_and_theme`, `test:a_placeholder_without_a_transform_takes_its_layout_or_master_box`, `test:text_geometry_and_notes_share_verified_surgical_transaction_and_replay`, `test:font_size_preserves_mixed_runs_fields_links_and_untouched_package_parts`, `test:text_format_writes_every_run_paragraph_and_end_mark_of_one_object`, `test:a_text_box_on_report_slide_one_is_added_on_top_with_the_next_id`, `test:an_object_added_then_deleted_nets_to_nothing_and_is_not_listed` |
| Hyperlinks and fields in text | Yes, run interiors byte-identical | Stored text; links in the hyperlink colour | Whole-text edits refuse; `set_font_size`, `set_text_format` and `replace_notes_text` keep them | `test:refusal_is_atomic_and_hyperlink_interior_is_retained`, `test:text_format_keeps_a_hyperlink_run_fields_and_other_properties` |
| Rectangles, rounded rectangles, ellipses | Yes | Solid fill; outline not drawn | `insert_shape`, `set_geometry`, `set_z_order`, `delete_shape` | `test:each_preset_shape_is_filled_centred_and_named_for_its_outline`, `test:slide_object_fills_resolve_theme_colours_or_say_why_not`, `test:each_stacking_move_changes_only_the_moved_elements_place`, `test:delete_and_layout_binding_preserve_package_inventory` |
| Other preset and custom outlines | Yes | Retained box naming its kind | `set_geometry`, `delete_shape` | `test:each_unmappable_kind_classifies_from_synthetic_xml`, `test:custom_outlines_outside_a_chart_stay_retained` |
| Pictures | Yes | PNG or JPEG within the preview's image limits; past them, a retained box | `insert_image` (with alt text), `set_geometry`, `set_z_order`, `delete_shape` | `test:real_corpus_png_has_bounded_dimensions_and_measured_preview`, `test:oversized_embedded_image_is_preserved_without_preview_decode`, `test:a_picture_on_report_slide_one_lands_on_top_with_its_own_media_and_relationship`, `test:each_stacking_move_changes_only_the_moved_elements_place` |
| Tables | Yes | Cells with their own fills and edges; table styles not applied | `set_table_cell_text`, `insert_table`, `insert_table_row`, `insert_table_column` | `test:report_table_draws_its_cells_text_and_grid_not_a_retained_box`, `test:a_cell_edit_rewrites_only_that_cell_of_the_slide`, `test:a_table_on_report_slide_one_reopens_as_a_table_on_top`, `test:insert_row_and_column_preserve_existing_cells_and_frame` |
| Groups | Yes | Members placed through the group's transform | `set_geometry` on the whole group; members read-only | `test:members_follow_the_group_scale_quarter_turns_mirrors_rotation_and_nesting`, `test:group_members_are_read_only_and_reached_only_through_the_group` |
| Charts GlassSlides draws as shapes | Yes, with their data table in a tags part | Shapes | `insert_chart`, `update_chart_data` | `test:a_column_chart_on_report_slide_one_reopens_as_a_chart_with_its_table`, `test:updating_chart_data_rewrites_only_the_slide_and_its_tag_part` |
| Native charts, SmartArt, OLE objects, equations, audio, video, 3D models, ink | Parts copied unchanged | Retained box naming its kind; a video shows its poster frame | `set_geometry` on graphic frames | Charts, SmartArt, OLE objects, audio and video in corpus decks: `test:native_chart_frames_stay_retained_charts_and_move_without_touching_their_parts`, `test:corpus_smartart_and_ole_frames_are_retained_on_a_slide_without_text`, `test:corpus_media_are_retained_video_and_audio_showing_their_poster`; their payloads are inert stand-ins, and equations, 3D models and ink are unverified retention (no corpus deck holds them). Classification: `test:each_unmappable_kind_classifies_from_synthetic_xml`; frame moves: `test:slides_graphic_frame_geometry_keeps_drawingml_children` |
| Alternate content (`mc:AlternateContent`) | Yes | Its first choice, else a retained box | Cannot be moved | `test:alternate_content_and_a_placeholder_without_shape_properties_cannot_be_moved` |
| Speaker notes | Yes | Text in the descriptor, not on the slide | `set_notes`, `replace_notes_text`; a notes page is added when missing | `test:set_notes_gives_a_slide_without_notes_a_notes_part_that_reopens`, `test:replace_notes_text_keeps_a_hyperlink_run_and_fields` |
| Slides and sections | Yes | — | `delete_slide`, `move_slide`, `insert_slide`, `duplicate_slide`, `set_layout`, `reset_placeholders` | `test:deleting_a_slide_removes_it_its_notes_and_their_wiring_only`, `test:moving_a_slide_rewrites_only_the_slide_list_and_keeps_anchors`, `test:inserting_a_title_only_slide_after_slide_one_inherits_the_master_title_box`, `test:duplicating_a_slide_shares_its_media_and_copies_its_notes`, `test:rebinding_keeps_an_inherited_box_the_new_layout_has_no_slot_for`, `test:reset_placeholders_restores_the_inherited_box_a_geometry_edit_pinned`, `test:sectioned_decks_open_and_keep_sections_in_slide_order` |
| Backgrounds | Yes | Solid, linear gradient and stretched picture; others white with a warning | Read-only | `test:slide_and_layout_backgrounds_win_over_the_master`, `test:unsupported_and_hostile_backgrounds_draw_white_with_a_reason` |
| Layout and master artwork | Yes | Beneath the slide's objects; retained artwork left undrawn | Read-only; edits naming it refuse | `test:master_logo_and_gradient_draw_beneath_every_slide`, `test:edits_naming_artwork_refuse_as_stale` |
| Review comments | Byte-identical | Not drawn; listed with the slide | Read-only | `test:legacy_comments_read_with_authors_dates_text_and_threaded_replies`, `test:edits_keep_comment_parts_byte_identical_and_receipts_leave_comments_out` |
| Deck assertions | In a presentation tags part | — | `add_assertion`, `remove_assertion` | `test:added_assertions_are_stored_in_a_presentation_tags_part_and_reopen` |
| Animations and transitions | Yes | Not drawn | `delete_shape` refuses on an animated slide; a new object never takes an id an animation names | `test:an_animation_reference_to_a_missing_shape_is_never_reused`, `test:an_animated_corpus_slide_refuses_deletes_and_keeps_its_timing_through_a_text_edit` |
| VBA projects | Opaque bytes, never run; `has_macros` read from the package wiring | — | — | `test:macros_are_detected_from_package_wiring_not_file_names`, `test:editing_a_macro_enabled_deck_keeps_its_vba_project_byte_identical`, `test:template_and_macro_wired_corpus_decks_keep_their_format_through_an_edit`; retention of a real VBA project is unverified (the corpus VBA parts are synthetic markers) |
| East Asian and right-to-left text | Yes | Laid out in the run's Latin face: CJK and Arabic draw as missing glyphs, with text fit `unmeasured_glyphs`; right-to-left paragraphs align right, bullet on the left | `set_text` and every text operation | `test:corpus_cjk_and_right_to_left_text_reads_searches_and_edits_exactly` |
| Embedded fonts | Byte-identical | Not used: the text is laid out in a bundled face | — | `test:a_corpus_embedded_font_is_retained_and_its_text_names_the_face_it_asked_for`; the corpus font part is a synthetic stand-in |

## Independent readers

| Reader | Status | Evidence |
| --- | --- | --- |
| LibreOffice 26.8, headless with a private profile | Run per feature: reading, reopening and rendering the probe decks the `*_for_the_libreoffice_probe` tests export; saving every corpus deck as PPTX (`libreoffice_resave_probe.py`). Run on every bundle and corpus deck by `scripts/interop-check.py`: a PDF save, whose pages and page text pdfium reads, and a PPTX save, which GlassSlides and the script read again | Per feature: the probe tests the notes below cite (the runs' records are not in this repository); `interop-check.py`: `evidence/2026-09-28-slides-nonpowerpoint-interop.json` |
| `interop-check.py`'s own ZIP and XML reader (standard library) | Run on every bundle and corpus deck: slide order, object ids, paragraphs and notes compared with `glassslides inspect`; each edited bundle file's changed parts compared with its receipts | `evidence/2026-09-28-slides-nonpowerpoint-interop.json` |
| PowerPoint for Mac | not run: PowerPoint is not installed on the validation Mac | [native-powerpoint.md](native-powerpoint.md) |
| PowerPoint for Windows | not run: Windows validation is out of scope for this build | [native-powerpoint.md](native-powerpoint.md) |
| Keynote | not run: not approved for this build | — |
| python-pptx | Generated `report.pptx`, `reordered.pptx` and the creation template; no reading check runs, because installing it was declined | `fixtures/slides/generate.py` |

`scripts/interop-check.py` checked the 37 bundle files and 17 corpus decks
(54 decks, 384 slides) on 2026-10-01, with LibreOffice 26.8.0.3 on a private
profile, pdfium and the internal `glassslides` CLI. Its scope, as its
evidence file states: non-PowerPoint; it does not close the PowerPoint gate.
Each line names how many of the 54 decks passed
(`evidence/2026-09-28-slides-nonpowerpoint-interop.json`):

- 54: the script's reader and GlassSlides read the same slide parts in
  order, object ids, paragraphs and notes; LibreOffice saves a PDF with one
  page per slide; LibreOffice saves a PPTX with the same slide count and the
  same paragraphs and notes on every slide, which GlassSlides reads as the
  script does.
- 29 of 29 edited bundle files: the parts that differ from the base file,
  compared on compressed bytes, are exactly those the receipts patched,
  added and removed (92 parts in all); every other part is byte-identical.
  This check needs neither LibreOffice nor pdfium, so
  `scripts/test_interop_check.py` repeats it on the committed bundle in CI.
- 53: every paragraph of a slide is in its PDF page's text, compared without
  whitespace and ignoring case (a layout's `cap="all"` draws a title in
  capitals). The failure is `cjk-rtl.pptx`: 4 of its 5 paragraphs are
  missing. Its Japanese, Chinese and Korean runs name Windows faces (Yu
  Gothic, Microsoft YaHei, Malgun Gothic) this Mac lacks, and LibreOffice
  drew them with no glyphs (the PDF names no CJK face). pdfium reads the
  Arabic line's lam-alef ligature with its two letters in the other order.
  The Hebrew line matches. A machine with those faces was not tried.
- 1 (`reordered.libreoffice.pptx`, LibreOffice's own save): the PPTX save
  keeps every object id. In the other 53 decks, the 37 bundle files among
  them, it kept 0 of 545 object ids, compared object by object in order on
  each slide. Slide parts and `p:sldId` ids survive in full in 48 decks
  (373 of 384 slides overall); the 6 that lose some do not name their
  slides `slide1.xml`, `slide2.xml` and so on in presentation order (a
  moved, inserted, duplicated or deleted slide, and both reordered
  sources). So no GlassSlides object anchor survived a
  LibreOffice save of any deck checked other than LibreOffice's own. This
  measures LibreOffice and does not fail the run.

Keynote has no mode in the script: it was not approved for this build.

## Notes

The matrix summarises these notes; each note cites the tests behind it. A
note that LibreOffice agrees cites the `*_for_the_libreoffice_probe` test
that writes the probe decks; that test does not run LibreOffice, and the
LibreOffice 26.8 runs that compared the decks are recorded outside this
repository.

**Tested:**

- Retained packages: every part an edit does not name stays byte-identical,
  measured on compressed bytes —
  `test:text_geometry_and_notes_share_verified_surgical_transaction_and_replay`,
  `test:source_part_boundaries_are_measured_not_assumed`.
- Anchors and another application's save: an anchor names a slide part and
  an object's `cNvPr` id, so it lasts only while a writer keeps both.
  LibreOffice's PPTX save renumbers every object, renames placeholders and
  renames slide parts into presentation order, so no anchor GlassSlides gave
  the source resolves in its save; an anchor held across such a save (a
  citation, for example) goes stale —
  `test:a_libreoffice_save_keeps_slide_text_but_no_object_anchor`.
- Retained content in the corpus: an embedded PNG, a table graphic frame, a
  hyperlink, an unknown binary part and an unreferenced
  `vbaProject.bin` marker survive edits unchanged —
  `test:reads_real_office_template_layout_notes_images_and_tables`,
  `test:delete_and_layout_binding_preserve_package_inventory`,
  `test:refusal_is_atomic_and_hyperlink_interior_is_retained`,
  `test:oversized_embedded_image_is_preserved_without_preview_decode`.
- Unmappable objects: every object the engine has no faithful preview for is
  `retained_opaque` with exactly one `opaque_kind` (SmartArt, chart, table,
  OLE object, equation, video, audio, 3D model, ink, connector, a group the
  reader cannot place, custom or unsupported preset geometry, alternate
  content, an unpreviewable picture, or unknown) and a warning naming that kind; the preview labels its
  placeholder with the kind. Graphic frames classify by their
  `a:graphicData` URI (Transitional or Strict), `mc:AlternateContent` by the
  object in its first choice (a wrapped shape that only its custom or
  unsupported preset outline would name is alternate content, since its text
  body is not read through the wrapper —
  `test:retained_objects_never_pass_text_predicates_they_did_not_read`), and a
  video keeps its poster frame as the
  preview; a table frame is `table` unless its grid cannot be read —
  `test:report_table_is_read_not_retained_and_its_unreferenced_vba_part_is_no_macro_project`,
  `test:each_unmappable_kind_classifies_from_synthetic_xml`. Classification never
  descends into a group or follows a nested alternate content —
  `test:inventory_input_is_bounded_and_fails_closed`. A text shape with fields or
  hyperlinks previews and stays `text`, but refuses whole-text edits. A text
  replacement that changes an object's `opaque_kind` fails verification —
  `test:text_part_replacement_refuses_a_changed_opaque_kind`.
- Tables: a table graphic frame reads into its grid — column widths, stored
  row heights, one cell per grid column with its text (resolved like a text
  box's), margins, vertical anchor, spans, own solid and theme fills and own
  edges — and is `kind` `table` —
  `test:report_table_reads_as_a_grid_of_cells_with_its_text_and_boxes`. The
  preview draws each cell at its columns and rows from the frame's corner,
  its text inset by its margins, and each shared edge once —
  `test:report_table_draws_its_cells_text_and_grid_not_a_retained_box`. A merged
  continuation (`merged`) is covered by its origin's span whatever its
  `hMerge`/`vMerge` flags, keeps its text and is never drawn; solid edges
  draw over the grey unset ones, a removed edge (`noFill`) draws nothing,
  gradient, picture and pattern fills and pattern edges warn, and a dashed
  or double edge draws as one solid line and warns —
  `test:merged_cells_hide_their_continuations_and_cells_keep_their_own_fills_and_edges`.
  A grid the reader cannot map (no `a:tbl`, no columns or rows, unreadable or
  out-of-range widths and heights, rows with the wrong cell count, spans that
  are not counts, reach past the grid or overlap) stays a retained table with
  the reason and stays searchable —
  `test:tables_the_reader_cannot_map_stay_retained_and_say_why`; so does one past
  `max_table_cells` grid slots, read at exactly the limit —
  `test:a_table_reads_at_the_cell_limit_and_stays_retained_just_past_it`. Rows
  keep their stored heights, and text overflowing them warns —
  `test:overflowing_cells_keep_stored_row_heights_and_warn`; so does an empty
  cell shorter than one line at its end mark's size plus its insets —
  `test:empty_cells_too_short_for_a_line_warn`. LibreOffice, reading
  the same decks independently, agrees on the frame box, columns, rows,
  merges, cell text, spans, margins, anchors, font sizes, own fills and own
  solid edge colours —
  `test:table_decks_export_for_the_libreoffice_probe`.
- Table cell edits: `SetTableCellText` rewrites one cell, addressed by
  zero-based row and column, and only that cell's text body in the slide
  part; the other cells, the grid and every other object reopen unchanged,
  several cells apply in one transaction, lines become paragraphs and markup
  characters stay text —
  `test:a_cell_edit_rewrites_only_that_cell_of_the_slide`,
  `test:cells_take_several_lines_and_markup_characters_in_one_batch`. Every new
  paragraph keeps the cell's first paragraph and run properties, an empty
  cell's new run takes its end mark's, and the cell's own properties stay
  byte for byte —
  `test:a_cell_keeps_its_paragraph_and_run_formatting_and_an_empty_cell_its_end_mark`;
  `set_text` and `set_notes` share that rewrite, so text typed into an empty
  paragraph takes its end mark's formatting there too —
  `test:set_text_in_an_empty_paragraph_takes_its_end_mark_formatting`;
  a cell without a text body gets one before its properties —
  `test:a_cell_without_a_text_body_gets_one_before_its_properties`. The text a
  cell already holds is a no-op — `test:a_cell_set_to_its_own_text_is_a_no_op`.
  Each cell's `editable_text` says whether it can be rewritten; a merged
  continuation (naming the cell that holds its text), a cell with a field or
  hyperlink, a cell outside the grid, an object that is not a readable
  table, a stale anchor and control characters refuse before anything is
  written — `test:merged_linked_field_outside_and_non_table_cells_refuse`; layout
  and master tables have no editable cell —
  `test:a_layout_table_draws_beneath_the_slide_and_is_not_selectable`. The
  verifier rejects an edit that changes another cell or the grid —
  `test:a_cell_edit_that_changes_another_cell_or_the_grid_fails_verification`.
  LibreOffice, reopening edited decks independently, reads the new cell
  text and font sizes as GlassSlides does —
  `test:table_decks_export_for_the_libreoffice_probe`.
- In an unmerged table, `insert_table_row` adds a blank row below the
  zero-based row and `insert_table_column` adds a blank column to the right
  of the zero-based column. The selected row or column shares its space
  with the new one, keeping the table frame and existing cell contents
  intact. See `test:insert_row_and_column_preserve_existing_cells_and_frame`.
- Table insertion: `insert_table` adds a table on top of a slide that
  reopens as a `table` object, "Table" and its id, at its box, its columns
  and rows sharing the box equally and its cells holding their text; only
  the slide part changes, by exactly the new frame, whose style
  (PowerPoint's default, by id) the reader discloses as undrawn —
  `test:a_table_on_report_slide_one_reopens_as_a_table_on_top`. A box that does
  not divide evenly gives the remainder to the first columns and rows, one
  EMU each, so they add up to the frame; cells hold several lines, empty
  lines, markup characters or nothing, and without a header only banded
  rows are named —
  `test:an_uneven_box_and_empty_or_multiline_cells_reopen_exactly`. A created
  deck takes tables too, each with the next id —
  `test:tables_on_a_created_deck_take_successive_ids`. The new table's cells are
  found by search and rewritten by `SetTableCellText` in the same
  transaction or a later one —
  `test:an_inserted_tables_cells_are_found_and_rewritten`. Empty, ragged,
  rotated, off-slide and too-small tables, more cells than
  `max_table_cells` or more text than `max_text_bytes`, control characters,
  U+FFFE and U+FFFF, and a stale slide refuse before anything is written —
  `test:malformed_or_oversized_tables_refuse`; a table of exactly
  `max_table_cells` cells is written and read into cells —
  `test:a_table_at_the_cell_limit_is_written_and_read`. Tables on one slide
  share its part's `max_xml_elements`: the table that would pass it
  refuses at apply, by name, not when the output reopens —
  `test:a_table_past_the_slides_element_budget_refuses_by_name`. The recorded operation
  replays to the same bytes and requires `header` —
  `test:a_recorded_table_insertion_replays_byte_identically`. The verifier
  rejects a table whose style, flags, grid, cells, box or name differ, or
  a slide changed around it —
  `test:a_table_written_otherwise_fails_verification`. LibreOffice, reopening
  inserted tables independently, reads their columns, rows, cells, text
  and font sizes as GlassSlides does, applies the named style (a header row
  only when `header` is set), and differs only by its 1/100 mm rounding, a
  row it grows (where the preview warns —
  `test:inserted_table_decks_export_for_the_libreoffice_probe`) and a cell of
  empty lines alone, which it reads as empty.
- Groups: a group is `kind` `group` with its `members`, each read like a
  slide object and placed on the slide through the group's transform, which
  the preview draws: rectangles, ellipses, text, a picture and a retained
  chart's box, at twice their child size —
  `test:a_grouped_shapes_fixture_renders_its_children`. The child space maps onto
  the group's box, a member turned a quarter takes the scales swapped, a
  mirrored group mirrors its members' places, reverses their turns and flips
  them, a turned group turns them about its centre, and a nested group
  places its members through both —
  `test:members_follow_the_group_scale_quarter_turns_mirrors_rotation_and_nesting`;
  a child extent of zero maps one to one —
  `test:a_group_of_level_lines_maps_its_flat_child_space_one_to_one`. Members are
  read-only: an anchor naming one refuses as stale and names its group, a
  member placeholder takes no layout box, search finds member text on the
  group, and moving the group moves the drawn members while receipts leave
  them out — `test:group_members_are_read_only_and_reached_only_through_the_group`,
  `test:moving_a_group_moves_and_scales_its_members`. The group carries its
  members' warnings, each naming its member —
  `test:a_group_names_the_member_each_carried_warning_is_about`; only an object
  with text of its own warns that a field or link stops whole-shape text
  edits, not a group or table holding one —
  `test:only_an_object_with_its_own_text_warns_that_fields_stop_whole_shape_edits`.
  A group without a readable
  transform or child space, or with a member the reader cannot read, stays a
  retained group whose warning says why —
  `test:a_group_the_reader_cannot_place_stays_retained_and_says_why`,
  `test:each_unmappable_kind_classifies_from_synthetic_xml`; members share a deck
  budget of `max_deck_shapes`, and a group refused part-way spends none of
  it — `test:group_members_share_the_deck_budget_and_a_refused_group_spends_none`;
  nesting to the XML depth bound reads level by level, a rotation that is
  not a number reads as none, and scales that place a member past
  `max_coordinate_emu` refuse the group —
  `test:hostile_group_nesting_rotations_and_scales_stay_bounded`. A group in
  layout or master artwork draws its members but not its retained ones —
  `test:a_group_in_master_artwork_draws_its_members_but_not_retained_ones`.
  LibreOffice 26.8, converting the same decks independently, places every
  member at the same centre, size and turn, with the same mirroring, except
  one centre 0.07 pt off by its 1/100 mm rounding —
  `test:group_decks_export_for_the_libreoffice_probe`.
- Comments, read-only: each slide's legacy comments (`p:cmLst` through the
  slide's `comments` relationship, authors from `commentAuthors.xml`) read
  with their author, stored date and text, a reply threaded under the
  comment its `p15:parentCm` names —
  `test:legacy_comments_read_with_authors_dates_text_and_threaded_replies`; the
  parts LibreOffice 26.8 writes read the same way —
  `test:legacy_comments_as_libreoffice_writes_them_read`. Modern comments
  (`p188:cmLst`, authors from `authors.xml`) read with their replies, state
  (active, resolved, closed) and the slide object their moniker names —
  `test:modern_comments_read_with_replies_state_and_the_object_they_are_on`, the
  outermost object when the moniker names a group's member, none when the
  object is not on the slide —
  `test:a_modern_comment_names_the_outermost_object_on_the_slide_or_none`.
  Deleting an object a modern comment is attached to leaves the comment
  on the slide, with a note in the delete's check, and a new object never
  takes an id a comment names, so the comment never moves onto it —
  `test:a_new_object_never_takes_an_id_a_comment_names`. A
  missing, unparseable or escaping comment or author part, or one that is
  not a list, warns and never refuses the open —
  `test:unreadable_comment_parts_warn_and_never_refuse_the_open`; a part two
  relationships name is read once —
  `test:a_comment_part_two_relationships_name_is_read_once`; a modern comment
  or reply whose id is not a GUID, or repeats one, is left out with a
  warning, an author id that is not a GUID or not in the list reads as no
  author, a repeated author id keeps its first name, and a date that is not
  an `xsd:dateTime` reads as none —
  `test:malicious_comment_identities_are_left_out_with_a_warning`; a legacy
  comment whose `authorId` or `idx` is not an unsigned int, or repeats
  another's, is left out, and parent cycles leave each comment its own
  thread — `test:malicious_legacy_comment_numbers_and_threads_are_contained`.
  Comments and replies past `max_deck_comments` across the deck, and text
  and author names past `max_comment_chars`, are left out or cut with a
  warning — `test:comment_bounds_hold_at_their_limits`. Edits keep comment parts
  byte-identical and leave comments out of receipts —
  `test:edits_keep_comment_parts_byte_identical_and_receipts_leave_comments_out`.
  LibreOffice 26.8, converting the same legacy decks independently, reads
  every comment and reply GlassSlides reads with the same author, date and
  text; it lists replies flat, reads the comments GlassSlides leaves out,
  and reads no modern comment at all —
  `test:comment_decks_export_for_the_libreoffice_probe`.
- Charts drawn as shapes: `insert_chart` adds a chart on report slide 1 that
  reopens as `kind` `chart` with exactly the table it was given, drawn as
  members the preview draws, adding one tags part and changing only the
  slide, its relationships and the content types —
  `test:a_column_chart_on_report_slide_one_reopens_as_a_chart_with_its_table`;
  bars, lines and pie wedges all preview as shapes, lines stroked and
  wedges filled with their arcs drawn, and nothing as a retained box —
  `test:each_chart_kind_previews_its_shapes_and_no_retained_box`; a pie's wedges
  close the circle, an empty category has none, and a wedge past a half turn
  is written and drawn as two arcs —
  `test:pie_wedges_close_the_circle_and_split_past_a_half_turn`.
  `update_chart_data` redraws the chart from a new table, changing only the
  slide and its tags part —
  `test:updating_chart_data_rewrites_only_the_slide_and_its_tag_part`; the same
  table in a chart drawn as it would be, moved or not, is a no-op —
  `test:the_same_table_in_an_unchanged_chart_is_a_no_op`; a resized chart redraws
  for its new box and a turned one keeps its turn —
  `test:a_resized_or_turned_chart_redraws_in_its_current_box`; a chart sharing its
  data part refuses, and a later group naming that part previews as a group
  with a warning, since a part backs one group —
  `test:a_chart_sharing_its_data_part_refuses_an_update`, while the same group
  read again (a master beneath each recolouring layout) keeps its chart —
  `test:a_tags_part_backs_the_group_that_named_it_again_and_no_other`. Values nearer zero than
  the labels write, down to the smallest subnormal, draw on the finest axis
  step whether inserted, updated or read from a tag —
  `test:values_down_to_the_smallest_f64_draw_on_the_finest_axis_step`. Tables and boxes past
  the chart bounds refuse, naming the bound —
  `test:chart_tables_and_boxes_out_of_bounds_refuse`, and a chart at every bound
  is written and read within `limits.max_chart_data_bytes`, its search text
  cut at `limits.max_retained_text_chars` with a warning —
  `test:a_chart_at_every_bound_is_written_and_read_within_the_data_bound`. Chart
  data over the size bound, nested JSON, unknown fields, a table past the
  series bound, a part that is not a tag list and data that is not JSON
  leave the group a group with a warning, and the deck opens —
  `test:unreadable_or_hostile_chart_data_previews_as_a_group_with_a_warning`; a
  custom outline outside a chart stays retained —
  `test:custom_outlines_outside_a_chart_stay_retained`, and inside one, a path
  naming a guide, using a command the preview does not draw or running past
  `limits.max_path_commands` stays retained with the reason —
  `test:chart_outlines_the_preview_cannot_draw_stay_retained_with_a_reason`; an
  arc sweeping the most turns the coordinate bound allows draws as at most
  four half turns, ending where it would —
  `test:an_arc_of_many_turns_draws_as_at_most_four_half_turns`. Chart data counts
  only through a group's first `p:tags` and an internal `tags` relationship —
  `test:chart_data_counts_only_through_the_first_internal_tags_relationship`, and
  200 groups naming one 8 MiB tags part open within three times the same
  deck with those groups naming nothing (debug build: 1.000× and 1.006×;
  reading the part once per group took 117× to 169×) —
  `test:many_groups_naming_one_large_tags_part_read_it_once`.
  Number formats write axis labels —
  `test:number_formats_and_axis_steps_write_value_labels`; search finds a chart's
  series and categories —
  `test:search_finds_a_charts_series_and_categories`; a recorded insertion replays
  byte for byte — `test:a_recorded_chart_insertion_replays_byte_identically`;
  verification refuses a chart drawn or redrawn otherwise —
  `test:a_chart_drawn_otherwise_fails_verification`,
  `test:a_chart_redrawn_otherwise_fails_verification`. LibreOffice, reopening
  the chart decks independently, places every member where GlassSlides
  does and draws the same colours at every bar, key and wedge sampled —
  `test:chart_decks_export_for_the_libreoffice_probe`.
- Deck assertions: `add_assertion` stores assertions in a new presentation
  tags part (a customer data list before `defaultTextStyle`), changing only
  that part, the presentation, its rels and `[Content_Types].xml`; they reopen
  as stored and replay byte for byte —
  `test:added_assertions_are_stored_in_a_presentation_tags_part_and_reopen`; later
  adds and removes rewrite the tag in place, and removing the last leaves an
  empty list — `test:assertions_are_appended_and_removed_in_the_same_tag`; a tags
  part an add-in already has keeps its tags, and one another part also names
  refuses, as do a customer data list naming a tags part the package does
  not hold and a write past the assertion data bound —
  `test:an_existing_presentation_tags_part_is_shared_not_replaced`. No predicate
  passes without checked subjects, over any scope, with no browser oracle; an
  object a shapes scope names that holds no text is stale for a text
  predicate; linked figures are always stale —
  `test:no_predicate_reports_pass_without_computing_it`. On real patched decks, a
  custom-outline text box in a typeface outside the list fails
  `fonts_within` in deck, slides and shapes scopes and is stale for
  `text_fits`; a SmartArt frame and a native chart frame are stale subjects
  for `text_fits`, `fonts_within` and `colors_within` in all three scopes; a
  readable group holding a native chart, or an outline wrapped in alternate
  content, is stale for `fonts_within` —
  `test:retained_objects_never_pass_text_predicates_they_did_not_read`.
  An overflowing `set_text` fails `text_fits` in its receipt, naming the
  anchor and the measuring face —
  `test:an_overflowing_set_text_fails_text_fits_with_the_anchor`; text the preview
  does not measure is stale (missing glyphs, a table, no box, retained text,
  `vert="vert270"` and `numCol="2"` bodies, a readable group's members and a
  GlassSlides chart's), and text an autofit shrinks passes at its stored
  scale — `test:text_fits_is_stale_where_the_preview_does_not_measure`; the safe margin
  measures the turned box — `test:within_safe_margin_measures_the_turned_box`;
  typefaces and colours fail outside the list and are stale when unresolved,
  including an `srgbClr` with a `lumMod` transform —
  `test:fonts_and_colours_fail_outside_the_list_and_are_stale_when_unresolved`;
  titles — `test:has_title_fails_a_slide_without_title_text`. Receipts re-run only
  the assertions an edit touched, and those it added —
  `test:receipts_evaluate_only_assertions_an_edit_touched`. Invalid assertions
  refuse atomically — `test:invalid_assertions_refuse`, `test:the_wire_form_is_closed`;
  unreadable or hostile stored data warns, evaluates nothing and refuses
  changes — `test:unreadable_stored_assertions_warn_and_refuse_changes`; results
  bound their subjects — `test:results_bound_their_subjects_and_keep_exact_counts`.
  LibreOffice reopens decks holding assertions with the same slide titles,
  and its PPTX save drops the tag — `test:assertion_decks_export_for_the_libreoffice_probe`.
- Search and anchors: `search` matches each slide object's text, trimmed and
  case-insensitively, then each unmerged cell of a `table` object, row by
  row, as a `table_cell` hit naming the `cell` (zero-based row and column),
  `editable` when `SetTableCellText` can rewrite it; a merged
  continuation's hidden text is not searched —
  `test:search_finds_table_cells_by_row_and_column_and_skips_hidden_merged_text`.
  Any other object without a text body of its own is searched by its
  read-only inner text (`retained_text`: a table the reader cannot map,
  group members, the first choice of alternate content, fields' stored text,
  line breaks as line feeds), anchored on the whole object with `editable`
  false.
  Objects with a text body keep theirs in their paragraphs; layout and master
  artwork is neither searched nor given retained text. Each excerpt is the
  first line holding the query, else the start of the text (a query spanning
  lines). `resolve_anchor` finds an anchored object's
  slide and refuses an anchor on no slide, artwork included, as stale —
  `test:search_finds_table_cells_on_their_frame_and_anchors_resolve`,
  `test:retained_objects_keep_their_inner_text_once_and_text_bodies_keep_theirs`,
  `test:artwork_preview_limits_are_named_objects_and_text`. Retained text stops at
  its per-object limit with a warning —
  `test:render_and_search_bounds_hold_at_their_limits`; a readable table's cells
  are searched in full past it, without that warning, and a cell edit that
  crosses it verifies —
  `test:a_cell_edit_past_the_retained_text_cap_verifies_and_stays_searchable`.
  GlassWork's workspace filters its open descriptor by the same rule, locked
  to the core by `search_golden.json` (slides_contract_locks.rs), which holds
  an editable cell, a linked cell, a hidden merged cell and a group's
  retained text. A GlassSlides chart's title, series and categories are
  searched through its `retained_text`; text in other parts, such as native
  chart and SmartArt data, is not searched.
- Macros: `has_macros` is true when the presentation's `vbaProject`
  relationship reaches a part in the package, whatever it is named and
  however the target spells it (part names match ASCII case-insensitively
  after percent-decoding, as OPC compares them), and, failing closed, when a
  macro-enabled deck's relationship reaches nothing; `macros` reports the
  macro-enabled content type, that part, an unresolved target and every
  `vbaProject.bin`. A `vbaProject.bin` nothing references, a relationship to
  a missing, escaping or external target, and a referenced project in a
  content type that is not macro-enabled each warn —
  `test:macros_are_detected_from_package_wiring_not_file_names`. The content
  types part is parsed under the XML bounds, and a package without one is
  refused — `test:inventory_input_is_bounded_and_fails_closed`.
- Edits: text, geometry and notes —
  `test:text_geometry_and_notes_share_verified_surgical_transaction_and_replay`;
  graphic-frame geometry keeps its DrawingML children —
  `test:slides_graphic_frame_geometry_keeps_drawingml_children`; font size keeps
  mixed runs, fields and hyperlinks —
  `test:font_size_preserves_mixed_runs_fields_links_and_untouched_package_parts`;
  shape deletion and binding one of the deck's own layouts —
  `test:delete_and_layout_binding_preserve_package_inventory`; default and
  paragraph-local namespace prefixes —
  `test:slides_text_edits_preserve_default_and_paragraph_local_namespaces`.
- Typography inheritance: a run's size, weight, style, Latin typeface and
  letter spacing, and a paragraph's alignment, resolve through the run, its
  paragraph, the shape's list style, the matching layout and master
  placeholders, the master's title, body or other text style and the
  presentation default, with `+mj-lt`/`+mn-lt` read from the theme; each run
  reports `size_source` —
  `test:report_typography_resolves_through_the_master_and_theme`,
  `test:each_inheritance_level_overrides_the_ones_below_it`,
  `test:theme_faces_weight_and_style_inherit_and_the_run_overrides_them`. Slide
  placeholders match layout placeholders by idx (and take the type the layout
  declares), else by type, and an idx that matches nothing falls back to the
  declared type —
  `test:a_placeholder_without_idx_inherits_from_the_layout_placeholder_of_its_type`,
  `test:a_placeholder_matched_by_idx_takes_the_type_its_layout_declares`,
  `test:a_placeholder_whose_idx_matches_nothing_falls_back_to_its_type`. Date,
  footer and slide-number placeholders take the master's `otherStyle`, as
  Apache POI does (`bodyStyle` would give dates bullets and body sizes), as do
  objects that are not placeholders —
  `test:a_placeholder_matched_by_idx_takes_the_type_its_layout_declares`. A size
  outside the 1–400 pt edit range is reported from the level that sets it —
  `test:a_size_outside_the_editable_range_reports_the_level_that_sets_it`. A
  master or theme that cannot be read drops its level with a descriptor
  warning; the deck still opens —
  `test:an_unreadable_master_or_theme_drops_its_level_with_a_warning`. A created
  deck's title sits in the master's title box and fits the preview at its
  inherited 44 pt — `test:a_created_title_fits_its_box_at_the_inherited_size`.
- Text colour: a run's colour resolves through the same chain, with a shape
  style's font colour (`fontRef`) between the shape's own list style and the
  layout, and a linked run shows the theme's hyperlink colour unless its link
  takes the run's; on report.pptx the title and body are the master's `tx1`
  (#000000), the rounded rectangle its style's `lt1` (#FFFFFF) and the link
  #0000FF, and created decks' text resolves —
  `test:report_text_colours_resolve_through_the_master_style_and_hyperlink`,
  `test:each_colour_level_overrides_the_ones_below_it`. A slide's colour map
  recolours its own text, a link marked with the hyperlink-colour extension
  takes its run's colour, and a mark's own `buClr` resolves —
  `test:colour_maps_links_and_bullets_resolve_through_the_theme`. `lumMod`,
  `lumOff`, `tint` and `shade`, and a shape style's solid `fillRef` fill,
  give the colours LibreOffice 26.8 reads for every case on the probe deck;
  `satMod`, `prstClr` and gradient text fills stay unresolved with a warning
  naming why — `test:theme_colours_and_transforms_match_libreoffice`. Recolouring
  unresolved text with `set_text_format` or rewriting a table cell drops that
  warning and verifies —
  `test:recolouring_unresolved_text_removes_its_warning_and_verifies`. Table text a
  table style would colour stays unresolved, and a cell's own colour wins —
  `test:table_text_resolves_unless_an_unapplied_table_style_would_colour_it`.
- Geometry inheritance: a placeholder without its own transform takes the
  matching layout placeholder's box, else the matching master placeholder's,
  and reports `geometry_source`; it is drawn, measured and selectable, and
  objects that are not placeholders inherit no box —
  `test:a_placeholder_without_a_transform_takes_its_layout_or_master_box`,
  `test:a_placeholder_without_idx_inherits_from_the_layout_placeholder_of_its_type`.
  Created decks' placeholders inherit the template master's boxes, inside the
  16:9 slide, and a layout change gives them that layout's —
  `test:created_placeholders_without_transforms_take_template_boxes_inside_the_slide`.
  `set_geometry` on an inherited box writes the placeholder's own transform,
  even for the inherited box itself, and the receipt says so; the edit
  replays, and repeating it is a no-op —
  `test:set_geometry_on_an_inherited_box_writes_the_placeholder_own_transform`. The
  transform uses the DrawingML prefix in scope, or declares one —
  `test:an_inherited_box_is_written_in_the_drawingml_namespace_in_scope`.
  `set_layout` keeps each placeholder the new layout has no slot for where it
  was and lists it unmatched in `layout_remap` —
  `test:rebinding_report_slide_one_to_title_only_lists_its_body_as_unmatched`; an
  inherited box becomes its own transform instead of jumping to the master's,
  rotation and flips included —
  `test:rebinding_keeps_an_inherited_box_the_new_layout_has_no_slot_for`,
  `test:rebinding_copies_an_inherited_rotation_and_flip_into_the_kept_box`.
  `reset_placeholders` lets matched shape placeholders follow their layout
  again, keeping text, formatting, unmatched boxes and pictures' boxes —
  `test:reset_placeholders_restores_the_inherited_box_a_geometry_edit_pinned`,
  `test:reset_placeholders_on_the_created_slide_keeps_its_text_and_formatting`,
  `test:reset_keeps_the_box_of_a_placeholder_its_layout_has_no_slot_for`,
  `test:reset_keeps_the_box_of_a_picture_placeholder`; it refuses, naming why
  each box stays, when no placeholder can follow its layout (the same two
  tests), and refuses a box off the slide —
  `test:reset_refuses_a_box_that_would_leave_the_slide`. `set_layout` refuses a
  rebind that moves a placeholder off the slide —
  `test:rebinding_refuses_a_layout_that_would_move_a_placeholder_off_the_slide`. LibreOffice places the
  kept body and the reset placeholders within 0.04 pt of GlassSlides' rects,
  and a copy without the kept box puts the body at the master's
  (`fixtures/slides/libreoffice_geometry_probe.py`; evidence 2026-09-28,
  layout remap). An
  unreadable inherited transform drops the box with a warning and the deck
  still opens; the object cannot be moved —
  `test:an_inherited_box_that_is_unreadable_is_never_rewritten`.
- Flipped objects and groups: `flip_h` and `flip_v` report the resolved
  transform's flips, read-only; `set_geometry` rewrites only the offset,
  extent and rotation, so a flipped object moves with its flips kept —
  `test:a_flipped_object_moves_and_keeps_its_flips` — and an inherited flipped box
  becomes the object's own with its flips —
  `test:an_inherited_flipped_box_becomes_the_object_own_with_its_flips`. A group's
  box is its own `grpSpPr` transform, never a member's; moving or resizing it
  keeps its child space, so its members move and scale with it —
  `test:moving_a_group_moves_and_scales_its_members`,
  `test:a_group_without_a_transform_of_its_own_never_takes_a_member_box`.
  `geometry_editable` is false, with a warning, for alternate content (each
  choice keeps its own box) and a placeholder without shape properties —
  `test:alternate_content_and_a_placeholder_without_shape_properties_cannot_be_moved`;
  moving report.pptx's inherited slide 2 title patches only that slide —
  `test:moving_the_inherited_report_title_patches_only_its_slide`. LibreOffice
  reads the moved flipped shape mirrored both ways and the moved group's
  members at the boxes the child-space mapping gives, within its 0.06 pt
  rounding (`fixtures/slides/libreoffice_geometry_probe.py`; evidence
  2026-09-28, flipped and group geometry).
- Font size decides a no-op from the XML: a size equal to an inherited one is
  written on every run, and a size every run, paragraph default and
  end-of-paragraph mark already carries is skipped without rewriting any tag —
  `test:font_size_equal_to_an_inherited_size_is_written_and_replays`,
  `test:font_size_already_on_every_run_never_ships_a_reordered_tag`; a request
  within float error of two decimals is written and verified rounded —
  `test:font_size_within_float_error_of_two_decimals_is_written_and_verified_rounded`.
- Slide structure: `delete_slide` removes the slide, its rels part and its
  own notes slide (with the notes' rels part), their content-type overrides,
  the presentation relationship and the `sldIdLst` and section entries, and
  leaves every other part byte-identical —
  `test:deleting_a_slide_removes_it_its_notes_and_their_wiring_only`; parts the
  slide used stay, and the receipt lists those no chain of relationships from
  the package root reaches now, including what they use in turn —
  `test:deleted_slide_media_is_retained_byte_identical_and_reported_unreferenced`,
  `test:deleted_slide_parts_reached_only_through_its_own_parts_are_reported_too`.
  A web-address relationship missing `TargetMode="External"` does not block a
  deletion; a target GlassSlides cannot resolve (a `..` escape) refuses and
  names the relationship —
  `test:an_absolute_uri_without_external_mode_does_not_block_deletes_but_an_escape_does`.
  The last slide, a slide in a custom show and a slide or notes slide
  another part links to refuse —
  `test:delete_refuses_the_last_slide_atomically`,
  `test:delete_refuses_a_slide_in_a_custom_show`,
  `test:delete_refuses_a_slide_another_part_links_to`. `move_slide` rewrites only
  `presentation.xml` and keeps every anchor —
  `test:moving_a_slide_rewrites_only_the_slide_list_and_keeps_anchors`,
  `test:reordered_deck_moves_and_deletes_by_part_not_position`; a slide moved and
  then deleted in one transaction is reported as deleted only —
  `test:a_slide_moved_then_deleted_in_one_transaction_is_reported_in_before_only`;
  a move to the slide's own position is a no-op —
  `test:move_to_its_own_position_is_a_noop_and_bad_targets_refuse`. Decks with
  PowerPoint sections open, a moved slide joins its new neighbour's section,
  and sections out of slide order refuse a move —
  `test:sectioned_decks_open_and_keep_sections_in_slide_order`; each operation's
  verifier rejects a result that left wiring or sections behind —
  `test:a_delete_that_leaves_wiring_behind_fails_verification`,
  `test:a_move_whose_sections_stay_behind_fails_verification`. LibreOffice reads
  the deleted and moved outputs with the expected titles and notes, page by
  page; the probe fails on a wrong title or a wrong note
  (`fixtures/slides/libreoffice_reopen_probe.py`; evidence 2026-09-28).
- Slide insertion: `insert_slide` adds a slide from a package layout after
  the named slide, with one placeholder per layout placeholder (no date,
  footer or slide number) inheriting its box, the requested title and notes,
  and only new parts plus `[Content_Types].xml`, `presentation.xml` and its
  rels changed —
  `test:inserting_a_title_only_slide_after_slide_one_inherits_the_master_title_box`.
  From every layout of a created deck, every placeholder box lies inside the
  slide —
  `test:inserting_from_every_created_deck_layout_keeps_every_placeholder_on_the_slide`;
  a layout whose inherited box leaves the slide refuses the whole
  transaction — `test:inserting_a_layout_whose_inherited_box_leaves_the_slide_refuses_atomically`;
  text the layout cannot hold refuses —
  `test:insert_refuses_text_its_layout_cannot_hold_and_a_blank_layout_adds_an_empty_slide`.
  `duplicate_slide` copies the
  slide and its notes, shares its picture and layout, and points the copies
  only at each other —
  `test:duplicating_a_slide_shares_its_media_and_copies_its_notes`,
  `test:duplicating_a_slide_with_an_external_link_and_no_notes_part`; a chart,
  comments or tags relationship refuses —
  `test:duplicate_refuses_a_slide_with_a_part_that_belongs_to_one_slide`. Added
  slides join the section of the slide they follow —
  `test:added_slides_join_the_section_of_the_slide_they_follow`; part names never
  repeat within a transaction, and a slide added then deleted nets to nothing —
  `test:new_part_names_are_never_reused_within_a_transaction`,
  `test:a_slide_added_then_deleted_in_one_transaction_nets_to_nothing`; existing
  anchors stay stable — `test:reordered_deck_insertions_keep_existing_anchors_stable`;
  transactions replay byte for byte —
  `test:insertion_transactions_replay_to_identical_bytes`; and each verifier
  rejects a misplaced, miswritten or source-wired result —
  `test:an_insert_that_misplaces_or_miswrites_the_slide_fails_verification`,
  `test:a_duplicate_wired_to_its_source_fails_verification`. LibreOffice reads the
  inserted and duplicated outputs with the expected titles and notes, and
  places the inserted placeholders where GlassSlides reports them
  (evidence 2026-09-29).
- Shape authoring: `insert_text_box` adds a text box on top of a slide with
  the next free id, its own box, no fill, the text and its size, changing only
  that slide part —
  `test:a_text_box_on_report_slide_one_is_added_on_top_with_the_next_id`,
  `test:a_text_box_without_a_size_inherits_the_deck_default`; `insert_shape` adds
  a rectangle, rounded rectangle or ellipse with the requested fill, centred
  text and no outline or style, which the preview draws —
  `test:each_preset_shape_is_filled_centred_and_named_for_its_outline`; without a
  fill it takes the theme's accent 1 and keeps a body `set_text` fills —
  `test:a_shape_without_a_fill_takes_the_theme_accent_and_keeps_a_body_set_text_can_fill`,
  `test:authoring_on_a_created_deck_uses_its_theme`, and must name that accent,
  not a colour that resolves alike —
  `test:a_default_shape_fill_must_name_the_theme_accent`. Ids stay unique and
  never reuse an id the source slide held, even one the transaction deleted,
  or one an animation names (an id added and deleted within the same
  transaction may be reused), and `created_shapes` lists what the output
  holds —
  `test:several_insertions_take_unique_ids_in_the_order_they_were_added`,
  `test:an_id_the_transaction_freed_is_not_handed_to_a_new_object`,
  `test:an_animation_reference_to_a_missing_shape_is_never_reused`,
  `test:an_object_added_then_deleted_nets_to_nothing_and_is_not_listed`; the
  object goes before the shape tree's extensions in the slide's own prefixes —
  `test:a_new_object_goes_before_the_tree_extensions_and_uses_the_slide_prefixes`;
  an empty text box, a box off the slide, a bad fill, size or text refuse the
  whole transaction — `test:invalid_insertions_refuse_the_whole_transaction`;
  transactions replay byte for byte —
  `test:authoring_transactions_replay_to_identical_bytes_and_parse_from_minimal_json`;
  and each verifier rejects an object or slide written otherwise —
  `test:a_text_box_written_otherwise_fails_verification`,
  `test:a_shape_written_otherwise_fails_verification`. LibreOffice places each
  added object within 0.041 pt of its box and reads the same preset, fill
  (including the theme accent), text, alignment and size, with no outline
  stroke and no auto-grow, and its raster matches the preview inside each
  shape (evidence 2026-09-29).
- Pictures: `insert_image` adds a PNG or JPEG on top of a slide with the next
  free id, a new `ppt/media/imageN` part holding exactly its bytes, an image
  relationship and its description, changing only the slide and its rels —
  `test:a_picture_on_report_slide_one_lands_on_top_with_its_own_media_and_relationship`;
  without a box it takes its natural size, scaled to fit and centred —
  `test:a_picture_without_a_box_takes_its_natural_size_centred_and_shrinks_to_fit`;
  media names skip every number in use, and the content type is covered by a
  new `Default` or, against a conflicting one, an `Override` —
  `test:pictures_take_fresh_names_ids_and_relationships_and_cover_their_content_type`,
  `test:media_names_skip_every_number_in_use_and_a_conflicting_default_gets_an_override`,
  `test:a_slide_binding_r_elsewhere_gets_the_relationships_namespace_on_the_picture`.
  Empty, oversized, non-PNG/JPEG and malformed images (hostile headers
  claiming 100,000-pixel edges or 67 million pixels, headers over missing or
  cut-off data), a missing or multi-line description and an off-slide box
  refuse the whole transaction — `test:invalid_pictures_refuse_the_whole_transaction`;
  a record with its bytes left out refuses replay and says why —
  `test:a_recorded_insertion_without_its_bytes_refuses_replay_and_says_why`; and
  the verifier rejects a picture written or wired otherwise —
  `test:a_picture_written_otherwise_fails_verification`. LibreOffice keeps each
  added picture's bytes unchanged, reads its description and places it within
  0.041 pt of its box, natural-size pictures included (evidence 2026-09-29).
  Only PNG and JPEG are admitted, within the preview's image limits; other
  formats (SVG, EMF, GIF) and linked pictures are not.
- Stacking order: `set_z_order` moves one object to the front or back, or
  one place forward or backward, leaving every other byte of the slide as it
  was — `test:each_stacking_move_changes_only_the_moved_elements_place`; a move to
  where the object already is changes nothing —
  `test:a_move_to_where_the_object_already_is_changes_nothing`; animations and
  ids survive, and it moves what the same transaction added —
  `test:stacking_keeps_animations_ids_and_works_on_what_the_transaction_added`;
  the verifier rejects another order —
  `test:a_stacking_move_to_another_place_fails_verification`. LibreOffice stacks a
  restacked slide's objects in the order GlassSlides reports, and its raster
  matches the preview where a rectangle brought to the front covers a picture;
  without the move LibreOffice draws the picture on top (evidence 2026-09-29).
- Text formatting: `set_text_format` writes bold, italic, colour and
  alignment on every run, paragraph default, end mark and paragraph of one
  object, changing nothing else on the slide —
  `test:text_format_writes_every_run_paragraph_and_end_mark_of_one_object`;
  unbolding, upright and left alignment override inherited values, and values
  left out stay — `test:values_left_out_stay_and_false_values_are_written`; a
  hyperlink run, a field, a break, a paragraph default's typeface and an
  outline survive — `test:text_format_keeps_a_hyperlink_run_fields_and_other_properties`;
  inherited values are still written, and the edit is a no-op only when every
  element carries every value itself —
  `test:text_format_is_a_no_op_only_when_every_element_carries_each_value`; the
  colour replaces a gradient, a second fill or a transformed colour and
  follows an outline — `test:a_colour_replaces_the_fill_and_follows_the_outline`;
  a colour marks each hyperlink (click or hover) of a coloured element with
  the Office 2018 hyperlink-colour extension (`hlinkClr val="tx"`), once,
  beside other extensions and over a mark naming the hyperlink colour —
  `test:a_colour_marks_linked_text_to_take_it`;
  paragraphs without properties, empty ones and the default namespace get
  alignment — `test:alignment_adds_paragraph_properties_and_keeps_the_default_namespace`;
  an empty request, a colour not written `#RRGGBB`, a picture, a table, a
  shape without runs and unsupported paragraph content refuse the whole
  transaction, while alignment alone, which touches only `pPr`, applies
  beside that content — `test:text_format_refuses_invalid_requests_atomically`;
  and the verifier rejects a value that did not land or any other change —
  `test:a_text_format_written_otherwise_fails_verification`. LibreOffice imports
  every requested weight, style, colour and alignment, on inherited-size runs,
  over a shape style's text colour and on a linked run, which it otherwise
  draws in the deck's hyperlink colour; it places the formatted lines within
  0.53 pt of the preview and widens bold italic lines by the same amount
  (evidence 2026-09-29).
- Speaker notes: `set_notes` gives a slide without notes a notes part wired
  to the slide and the existing notes master, with only new parts plus
  `[Content_Types].xml` and the slide's rels changed —
  `test:set_notes_gives_a_slide_without_notes_a_notes_part_that_reopens`; a deck
  without a notes master gets the creation template's, once per transaction,
  from `set_notes` or `insert_slide` —
  `test:a_deck_without_a_notes_master_gets_the_templates_once`; a notes master
  without a body, or a listed master the deck does not reach, refuses the
  whole transaction and clears `notes_editable` —
  `test:notes_a_deck_cannot_hold_refuse_atomically`. `replace_notes_text` keeps a
  hyperlink run and a slide-number field and picks matches in notes order —
  `test:replace_notes_text_keeps_a_hyperlink_run_and_fields`; a match across runs
  takes the first run's formatting —
  `test:a_match_across_runs_keeps_the_first_runs_formatting`; matches touching a
  field, spanning a link, crossing a line break or paragraph, ambiguous or
  missing refuse — `test:replace_notes_text_refuses_what_it_cannot_keep`;
  transactions replay byte for byte —
  `test:notes_transactions_replay_to_identical_bytes`; and each verifier rejects
  mis-wired notes or a dropped link or field —
  `test:created_notes_wired_wrong_fail_verification`,
  `test:a_replacement_that_drops_a_link_or_field_fails_verification`. LibreOffice
  reads created notes, including under the template's notes master
  (evidence 2026-09-29).
- Verification: a retained transaction replays independently against its base
  bytes and fails closed on the wrong output — `test:replay_verification_round_trip`.
- Refusals: a no-op transaction fails verification and the session commits
  nothing — `test:noop_transaction_is_refused_with_unchanged_session_state`; an
  unchanged text-part patch set reports `passed: false` —
  `test:text_part_replacement_refuses_unchanged_patch_set`; a stale revision commits
  nothing — `test:stale_transaction_is_refused_before_anything_commits`.
- Resource limits: `descriptor.limits` equals the bounds the engine enforces —
  `test:descriptor_limits_equal_the_constants_the_engine_enforces`. The edit bounds
  (operations, text bytes, font size, geometry) and the open bounds (slides,
  shapes per slide, XML elements and depth, slide edge, coordinates) admit
  their own value, refuse the next one and quote it; the deck-shape,
  created-slide and source-size refusals quote theirs —
  `test:edit_refusals_quote_their_limit_and_fire_just_past_it`,
  `test:open_refusals_quote_their_limit_and_fire_just_past_it`. Render width
  clamps, the render height refusal and the search caps —
  `test:render_and_search_bounds_hold_at_their_limits`; oversized image bytes keep
  the original — `test:oversized_image_bytes_keep_the_original_and_quote_the_preview_limits`.
  A bound written as a bare number fails
  `test:no_core_source_bounds_a_value_with_a_bare_number`. Untested: glass-opc's
  part-count, part-size and expanded-size refusals (only the values the core
  passes are checked) and the decoded-pixel budget.
- Creation from the default template reopens through the same core —
  `test:creation_has_real_layouts_notes_and_reopens_through_the_same_core`; the
  template's 16:9 master and layout placeholders lie inside the slide —
  `test:creation_template_master_and_layout_placeholders_lie_inside_the_slide`.
- Preview text layout: a paragraph wider than its frame wraps inside the
  insets and fits, where one unwrapped line overflows —
  `test:a_long_paragraph_wraps_inside_its_frame_and_fits`; a line break starts a
  line, and one that opens a paragraph is kept —
  `test:a_line_break_starts_a_new_line_and_keeps_text_semantics`; left, centred,
  right and justified lines sit in the inner box —
  `test:alignment_places_each_line_inside_the_insets`; insets, anchor and wrap
  resolve through the shape and its layout and master placeholders —
  `test:insets_anchor_and_wrap_come_from_the_body_and_inherit`; `marL`, `indent`
  and an empty paragraph's end mark place and size lines —
  `test:paragraph_margins_indent_wrapped_lines`; an inherited bullet hangs in the
  indent and its text starts at the margin, where LibreOffice draws it —
  `test:an_inherited_bullet_hangs_and_its_text_starts_at_the_margin`; a mark the
  preview cannot place is `unsupported_layout` with a warning —
  `test:a_mark_the_preview_cannot_place_leaves_the_fit_unmeasured`; a word wider than
  the line breaks between characters with a warning —
  `test:an_overlong_word_breaks_between_characters_with_a_warning`; lines break
  after a hyphen but not between a hyphen-minus and a digit —
  `test:a_hyphen_breaks_a_line_except_before_a_digit`; ideographs wrap between
  characters without an overlong-word warning —
  `test:ideographs_wrap_between_characters_without_an_overlong_word`. resvg draws
  every line at its computed position and width, within 0.5 pt, in each
  bundled family, bold, italic, letter-spaced and justified, a no-break space
  included, and the render's `text_fit` reports each line's width
  (`line_widths`) as laid out —
  `test:resvg_draws_each_line_at_its_computed_position_and_width`. Text a preview
  face cannot draw is `unmeasured_glyphs`, never a fit, and a typeface with no
  metric-compatible face is measured in Inter and named as Inter substitute
  metrics — `test:text_a_preview_face_cannot_draw_is_never_a_fit`; vertical and
  multi-column text is `unsupported_layout` —
  `test:vertical_and_multi_column_text_is_previewed_but_not_measured`. Each bundled
  face is the family, weight and style the engine names it —
  `test:every_bundled_face_parses_and_names_its_family`.
- Preview spacing, autofit and marks: `lnSpc` percentages and points set
  each line's pitch and the room above its text, alike in every face —
  `test:line_spacing_sets_each_lines_pitch_and_the_room_above_its_text`;
  paragraph spacing separates paragraphs but not the text from its box, a
  percentage of the largest run size —
  `test:paragraph_spacing_separates_paragraphs_but_not_the_text_from_its_box`,
  and inherits from the master —
  `test:paragraph_spacing_inherits_from_the_master`; a stored `normAutofit`
  scale and spacing reduction are applied and reported as
  `shrunk_by_autofit`, and text that overflows at the stored scale warns —
  `test:stored_autofit_scales_size_and_spacing_and_is_reported`; autofit
  inherits and an unscaled fit is not shrunk —
  `test:autofit_inherits_and_an_unscaled_fit_is_not_shrunk`; bullets draw in
  their own face, size and colour, and resvg draws each mark where it was
  measured — `test:bullets_are_drawn_in_their_own_face_size_and_colour`;
  numbers run per outline level, and a repeated `startAt` continues where
  LibreOffice restarts — `test:automatic_numbers_count_per_level`, in
  each supported scheme — `test:numbers_are_written_in_each_scheme`; a mark
  places its first line of text, a wide one past the gap —
  `test:a_mark_places_the_first_line_of_text`; a symbol-font bullet draws as its
  Unicode equivalent in Inter and is named as Inter substitute metrics —
  `test:a_symbol_font_bullet_is_named_as_an_inter_substitute`; a mark stays
  within `max_mark_chars` however long the deck's inherited bullet or
  restarted number, so it cannot multiply into the descriptor —
  `test:a_mark_stays_bounded_however_long_the_deck_writes_it`.
- Backgrounds and artwork: a slide's background is its own `p:bg`, else its
  layout's, else its master's (`background_fill.part` names whose); the
  corpus master's `bgRef` resolves through the theme's background style and
  colour map to white —
  `test:report_slides_inherit_the_master_background_reference_as_white`; a slide
  or layout background wins over the master's —
  `test:slide_and_layout_backgrounds_win_over_the_master`; a slide's
  `overrideClrMapping` remaps its own theme colours but not the background
  and artwork it inherits —
  `test:a_slide_colour_map_override_remaps_theme_colours`,
  `test:a_slide_colour_map_override_leaves_the_master_beneath_it`; a layout's
  recolours its master's background and artwork and its slides' own objects
  — `test:a_layout_colour_map_override_recolours_the_master_beneath_it`. A master
  logo and accent bar draw beneath every slide above its linear gradient,
  stored once in `descriptor.artwork` and named by each slide's
  `artwork_parts` — `test:master_logo_and_gradient_draw_beneath_every_slide`; an
  artwork picture is encoded once and spends the image budget once, whatever
  the slide count —
  `test:artwork_pictures_are_encoded_once_per_open_whatever_the_slide_count`
  (a master beneath a layout that overrides the colour map is read, and its
  pictures encoded, once more for that layout, keyed
  `<master part>#<layout part>`); a
  stretched picture background is encoded once and fills the stage —
  `test:a_stretched_picture_background_is_encoded_once_and_drawn_full_stage`.
  `showMasterSp` off on a slide hides all artwork, and on a layout the
  master's — `test:show_master_shapes_off_hides_artwork_on_a_slide_or_through_its_layout`.
  Edits naming artwork refuse as stale, and receipts carry no artwork
  pictures — `test:edits_naming_artwork_refuse_as_stale`. A slide with a
  background of its own duplicates and verifies —
  `test:a_slide_with_its_own_background_duplicates_and_verifies`. `lumMod` and `lumOff`
  match PowerPoint's swatches (#376092, #C6D9F1, #D9D9D9, #95B3D7) —
  `test:slide_and_layout_backgrounds_win_over_the_master`,
  `test:slide_object_fills_resolve_theme_colours_or_say_why_not`,
  `test:lighter_accent_matches_powerpoint_swatch`. Radial, pattern, tiled,
  unreadable and over-`max_gradient_stops` backgrounds, and unresolved
  colours, draw white with a warning naming why —
  `test:unsupported_and_hostile_backgrounds_draw_white_with_a_reason`; artwork
  over the per-slide object limit, with duplicate ids or a missing picture is
  left undrawn with a warning, and the deck still opens —
  `test:hostile_artwork_is_left_undrawn_and_never_fails_the_open`, as is a part's
  artwork past the deck's `max_deck_shapes` budget —
  `test:artwork_past_the_deck_budget_is_left_undrawn`; retained
  artwork, effects and fields showing stored text are named —
  `test:artwork_preview_limits_are_named_objects_and_text`.

**Retained but untested:** real VBA projects, ink and 3D models. The corpus
decks for native charts, SmartArt, OLE objects, audio, video, animations,
sections, comments, embedded fonts and macro wiring prove those parts stay
byte-identical through an edit (the matrix cites each), but their payloads
(workbooks, media, OLE objects, fonts and VBA) are inert stand-ins, so
nothing proves a real one survives a reader that inspects it. The engine
classifies ink and 3D models from synthetic slide XML only. An `mc:AlternateContent`
object cannot be moved: each choice and its fallback keep their own box, so
`set_geometry` refuses it rather than moving only the first.

**Not promised:**

- PowerPoint layout fidelity. The SVG preview is a supported-objects
  approximation. Its text layout uses metric-compatible faces for Calibri,
  Cambria, Arial, Times New Roman and Courier New and Inter substitute metrics
  for every other typeface. A Wingdings or Symbol bullet draws as its
  Unicode equivalent in Inter (Wingdings' bold check as the lighter ✓); a
  symbol-font character without one is not drawn. It does not apply tab
  stops (a tab previews as a space) or PowerPoint's own line-breaking rules
  beyond spaces, hyphens and CJK ideographs. Line metrics, spacing and mark
  placement follow LibreOffice's PowerPoint import, not PowerPoint, with
  one departure: a repeated `startAt` continues the numbering ("IV.",
  "V."), where LibreOffice restarts it ("IV.", "IV."), on the unverified
  belief that PowerPoint writes `startAt` on every paragraph of a started
  list. `normAutofit` is drawn at its stored scale, never refitted:
  LibreOffice refits it on open, and PowerPoint is unverified. Picture
  bullets, numbering schemes other than arabic, alphabetic and roman, and
  marks over `max_mark_chars` characters are not drawn. A fit is the preview's,
  not PowerPoint's. Native PowerPoint rendering is machine-gated — see
  `native-powerpoint.md` (NOT RUN).
- Text colour beyond LibreOffice's reading. Colours resolve as LibreOffice's
  PowerPoint import reads them, including where it puts a shape style's
  font colour in the chain and applies `tint` and `shade` in linear RGB;
  PowerPoint's reading is unverified. `prstClr`, `scrgbClr` and `hslClr`
  colours, `satMod` and other unsupported transforms, gradient, picture and
  pattern text fills, and text without a fill are `unresolved` (drawn
  #111827, with a warning naming why) where LibreOffice draws most of them;
  a `colors_within` assertion reads them as stale. Table styles are not
  applied, so table text they would colour is unresolved.
- Deck assertions beyond GlassSlides. A `text_fits` result is the preview's
  layout in the faces it names, not PowerPoint's, and evaluation runs no
  browser-engine check (`browser_agreement` stays stale); GlassWork's
  separate per-slide layout check compares `line_widths` with the pinned
  Chromium's layout, in the same bundled faces. `linked_figure_resolves` is
  always stale: live links are not built. LibreOffice drops the assertions
  tag when it saves a deck; whether PowerPoint keeps it is unverified
  (`native-powerpoint.md`, NOT RUN), and python-pptx was not run.
- Inherited shape styling. A placeholder takes only its box from its layout
  or master, not their fill, outline or preset shape. A fill is the object's
  own `solidFill` (`srgbClr`, `sysClr` or `schemeClr` with `lumMod`,
  `lumOff`, `tint` and `shade`), else, for a shape with no fill of its own,
  the solid theme fill its `p:style` `fillRef` names; a gradient style fill
  is not drawn (LibreOffice draws it), with a warning. Outlines are not
  drawn, except a chart's lines and wedge outlines. A fill with any other
  transform such as `satMod` is not drawn, and a warning names it.
  `alpha`, `alphaMod` and `alphaOff` compose into the preview colour, so
  translucent fills remain visible with their opacity.
  Proof: test: `alpha_fill_is_visible_and_composited_over_the_background`.
- Background and artwork fidelity. Radial and shape gradients, patterns,
  tiled pictures and theme picture fills draw white with a warning, as do
  colours in other models or with unsupported transforms (`satMod`). Retained artwork objects (custom geometry, a group the
  reader cannot place, a group's retained member) are left undrawn rather
  than boxed, effects are not drawn, and artwork fields
  show their stored text, such as a slide number from when the deck was
  saved; warnings name each. A slide's own objects and background map
  colours through its `overrideClrMapping`, else its layout's, else its
  master's `clrMap`; the background and artwork it inherits map through its
  layout's, else the master's, never the slide's. LibreOffice draws both
  cases so; PowerPoint's reading is unverified. A
  scaled oblique gradient (`lin` `scaled="1"`) stretches its angle with the
  slide, as the schema describes; LibreOffice ignores `scaled` and draws it
  unscaled (up to 35 levels apart on a 45-degree probe deck), and
  PowerPoint's reading is unverified. Every other background, artwork and
  colour-map case on the LibreOffice probe agrees within 1 level —
  `test:artwork_decks_export_for_the_libreoffice_probe`. Decks whose master was
  never rescaled to their slide size (the corpus's imported 4:3 master in a
  16:9 deck) inherit boxes that leave the slide, as they would in PowerPoint.
- Full PowerPoint parity. Unsupported objects are retained and reported in
  `warnings`, not rendered or edited.
- Table styles and table structure edits. A table's style (`tableStyleId`,
  or an inline `tableStyle`) is not applied: its banded and header fills,
  its borders and its text formatting (such as a white bold header) are not
  drawn, and a warning names the style. LibreOffice applies the built-in
  styles PowerPoint names by id, so on the corpus table it draws a blue
  header with white text where GlassSlides draws plain cells. Edges a cell
  does not set draw as thin grey lines (LibreOffice draws 0.48 pt black ones
  on an unstyled table); a solid edge draws at its stored width (LibreOffice
  stores half of it); dashed and double edges draw as one solid line, with a
  warning; diagonal lines, gradient, picture and pattern cell fills, and
  cell text colour inherited from the table style are not drawn (such text
  reports `color_source` `unresolved`). Rows keep
  their stored heights, with a warning, where LibreOffice (and, per its
  documentation, PowerPoint) grows them: a row too short for its text, or,
  when empty, for one line. Vertical cell text previews horizontally. Only a
  cell's text is edited, as plain text in its first run's format: no
  operation inserts or deletes a row or a column, merges or splits cells, or
  formats a cell, and a cell holding a field or hyperlink cannot be
  rewritten. A table `insert_table` adds has plain cells and names
  PowerPoint's default style, so the preview draws it as a plain grid where
  PowerPoint and LibreOffice draw that style's header and banded fills; its
  rows share the box's height. PowerPoint's reading of tables and cell edits
  is unverified (PowerPoint is not installed).
- Drawing flips and group members. The preview draws a flipped object
  unmirrored (`flip_h` and `flip_v` report the flips the XML keeps), a flipped
  group's members included, so a mirrored picture or turned text in one
  draws unmirrored. A group's members are drawn but read-only: nothing
  selects, moves, restyles or edits a member, and their text fit is not
  measured. A member keeps a rectangular box, as LibreOffice's import does:
  one turned by other than a quarter in an unevenly scaled group scales
  along its own sides rather than skewing. A group the reader cannot place, and one inside alternate
  content, is one retained box. LibreOffice does not report a text frame's
  flip, so a flipped placeholder's kept flip is checked in the XML only.
  PowerPoint's reading of groups, their members' placement, and moved
  flipped objects and groups is unverified; the native bundle has none of
  them yet (`native-powerpoint.md`, NOT RUN).
- Comment writes and an independent check of modern comments. No operation
  adds, answers, resolves or deletes a comment: PowerPoint is not available
  to check a written comment against, and LibreOffice does not read the
  modern format. For the same reason nothing but GlassSlides' own tests
  checks its reading of modern comments (PowerPoint is unverified). The
  preview draws no comment markers, legacy pin positions and author
  initials are not read, and dates are shown as stored, never converted
  between zones.
- PDF export in this package. The core neither prints nor reports a PDF
  capability. GlassWork's File > Export PDF prints each slide's preview SVG
  through its pinned Chromium and labels the file `glassslides_preview`: the
  preview, with the preview's limits, never PowerPoint's rendering. It
  refuses a deck with placeholder boxes, undrawn artwork, unplaced objects
  or characters the bundled faces lack unless they are allowed, refuses a
  slide whose browser layout check disagrees or cannot run, lists text that
  overflows its box without refusing it, prints hidden
  slides (visibility is not read), and adds no outline, links or metadata
  (`e2e:GlassSlides exports the saved deck to a PDF beside it and shows why it refused one`).
- Native charts. `insert_chart` draws a chart as grouped shapes and keeps its
  table in a tags part; it writes no `c:chart` part and no embedded
  workbook, so PowerPoint's Edit Data is unavailable and PowerPoint shows a
  group. PowerPoint keeping the tag, and its drawing of the shapes, are
  unverified (`native-powerpoint.md`, NOT RUN). LibreOffice draws the shapes
  but drops the tag when it saves, so a chart it saves reopens as a group.
  Label widths are estimated from character counts, not measured, so a long
  label can overrun its neighbour; a category label that would crowd is left
  out. A native chart stays a retained graphic frame: nothing reads its
  cached values.
- Adding a slide from a layout the package does not have, and duplicating a
  slide with a chart,
  embedded object, diagram, comments, tags or any other one-slide part. An
  inserted slide gets no instance of a layout placeholder nested inside a
  group. A duplicate keeps its source's `p14:creationId`. Insertions and
  deletions (and added notes) leave `docProps/app.xml`'s slide and notes
  counts as they were. A notes master GlassSlides adds is the creation
  template's, whose slide image box is 16:9 whatever the deck's slide size. A
  deletion keeps parts nothing references any more (reported, not removed),
  and does not renumber a slide-show range in `presProps.xml`. PowerPoint's reading of
  deleted, moved, inserted and duplicated decks, and of added notes and notes
  masters, is unverified (`native-powerpoint.md`, NOT RUN).
- Authoring beyond a text box, three preset shapes, PNG or JPEG pictures,
  tables and charts drawn as shapes. No operation adds another preset or
  custom outline (outside a chart), an outline stroke, a shape style, a
  native chart, or a linked or non-PNG/JPEG picture (SVG, EMF, GIF) or a
  cropped one. A new object's text inherits the
  deck's other-text style, whose colour is usually dark, until
  `set_text_format` gives it a colour.
  A text box is written without autofit, so text longer than its box
  overflows (the render's `text_fit` says so) rather than growing it. An
  added object must lie on the slide. A picture's natural size assumes 96
  pixels to the inch, whatever resolution the file records, and sizes a
  JPEG as stored, ignoring its EXIF orientation. `set_z_order` moves one object among the objects
  on its slide; layout and master artwork always draws beneath them.
  PowerPoint's reading of added objects, pictures and restacked slides is
  unverified (`native-powerpoint.md`, NOT RUN).
- Formatting beyond whole objects. `set_text_format` formats every run and
  paragraph of one object; no operation formats part of an object's text or
  sets a typeface, underline, highlight or a theme colour. A linked run's
  colour depends on the hyperlink-colour extension `set_text_format` writes:
  LibreOffice honours it (evidence 2026-09-29); PowerPoint's reading is
  unverified (`native-powerpoint.md`, NOT RUN), and a reader that ignores the
  extension draws the link in the deck's hyperlink colour. Unformatted linked
  text previews in the fallback colour (see Inherited colour), not the
  hyperlink colour.

**Formats:** the core opens PPTX, PPTM and POTX packages; a legacy binary PPT
is not an OPC package and fails to open. GlassWork refuses `.ppt` by extension
and points at PowerPoint. The core never rebuilds an opened deck through a
minimal writer, and it does not choose file names: hosts must save each
package under the extension its main content type requires (GlassWork's
`save_pptx` refuses a mismatch).
