/** GlassSlides uses the core's snake_case wire contract throughout. */
export interface SlidesRevision { byte_size: number; content_hash: string }
export interface SlidesAnchor { part: string; shape_id: string }
export interface SlideRect { x: number; y: number; width: number; height: number; rotation: number }
/** Where a run's size came from, nearest first; anything but `run` is inherited. */
export type SlideTextSizeSource = 'run' | 'paragraph' | 'shape' | 'layout' | 'master' | 'presentation' | 'default';
/** Where a run's colour came from, nearest first: a link's theme hyperlink colour, the run, paragraph, shape list style, shape style (`fontRef`), layout, master or presentation, or a bullet's own `buClr`; `unresolved` when none sets one or it cannot be resolved (the object's warnings say why), and `color` is then a stand-in, not what the text shows. */
export type SlideTextColorSource = 'hyperlink' | 'run' | 'paragraph' | 'shape' | 'style' | 'layout' | 'master' | 'presentation' | 'bullet' | 'unresolved';
export interface SlideTextRun {
  /** `family` is the bundled face the preview draws and measures with; `source_family` is the deck's typeface. */
  text: string; family: string; source_family: string; size: number;
  size_source: SlideTextSizeSource; weight: number;
  italic: boolean; color: string; color_source: SlideTextColorSource; letter_spacing: number; word_spacing: number;
  line_height: number; hyperlink: string | null;
}
export interface SlideParagraph {
  runs: SlideTextRun[]; alignment: string;
  /** In points, resolved like `alignment`, from `marL` and the first line's `indent`; `end_size` sizes an empty paragraph's line. */
  margin_left: number; indent: number; end_size: number;
  /** A bullet, number or picture mark precedes the first line (inherited like `alignment`). */
  bulleted: boolean;
  /** The mark the preview draws, as a run (the bullet character, a symbol font's as its Unicode equivalent, or the number with its punctuation); null without text, without a mark, or for a picture bullet, an unsupported numbering scheme, a symbol-font character without an equivalent, or a mark over `max_mark_chars`. */
  mark: SlideTextRun | null;
  /** `lnSpc` (percent of single spacing, or points), and `spcBef`/`spcAft` (percent of the paragraph's largest size, or points). */
  line_spacing: SlideSpacing; space_before: SlideSpacing; space_after: SlideSpacing;
}
export type SlideSpacingUnit = 'percent' | 'points';
export interface SlideSpacing { value: number; unit: SlideSpacingUnit }
/** What an editor does when text outgrows its box; the preview draws the stored scale and box. */
export type SlideTextAutofit = 'none' | 'shrink_text' | 'resize_shape';
/** `anchor` of a text body; justified and distributed anchors preview as top. */
export type SlideTextAnchor = 'top' | 'middle' | 'bottom';
/** Where text sits in its box, resolved through the shape, layout and master placeholders. */
export interface SlideTextBody {
  left_inset: number; top_inset: number; right_inset: number; bottom_inset: number;
  anchor: SlideTextAnchor;
  /** False for `wrap="none"`: only line breaks start a line. */
  wrap: boolean;
  /** False for vertical or multi-column text, which previews horizontally and is not measured. */
  horizontal_single_column: boolean;
  /** `font_scale` and `line_spacing_reduction` are the percentages `normAutofit` stores (100 and 0 otherwise). */
  autofit: SlideTextAutofit; font_scale: number; line_spacing_reduction: number;
}
/** Where a shape's box came from; only placeholders inherit one. Null exactly when `rect` is. */
export type SlideGeometrySource = 'explicit' | 'layout' | 'master';
/** Why a `retained_opaque` object has no faithful preview or editing. */
export type SlidesOpaqueKind =
  | 'smart_art' | 'chart' | 'table' | 'ole_object' | 'equation' | 'video' | 'audio' | 'model3d'
  | 'ink' | 'connector' | 'group' | 'custom_geometry' | 'unsupported_preset_geometry'
  | 'alternate_content' | 'image' | 'unknown';
/** What a table cell edge draws; `unset` (the cell leaves it to a table style) and `unsupported` preview as thin grey lines. */
export type SlideTableBorderKind = 'unset' | 'none' | 'solid' | 'unsupported';
/** `color` is set exactly when `kind` is `solid`; `width` in points. */
export interface SlideTableBorder { kind: SlideTableBorderKind; color: string | null; width: number }
export interface SlideTableBorders { left: SlideTableBorder; right: SlideTableBorder; top: SlideTableBorder; bottom: SlideTableBorder }
export interface SlideTableCell {
  /** Grid columns and rows the cell covers; `merged` cells are covered by another's span, keep their text, and are not drawn. */
  grid_span: number; row_span: number; merged: boolean;
  text_body: SlideTextBody; paragraphs: SlideParagraph[];
  /** The cell's own solid fill; table style fills are not applied. */
  fill: string | null; borders: SlideTableBorders;
  /** `set_table_cell_text` can rewrite it: not merged, not layout or master artwork, and no field or hyperlink in its text. */
  editable_text: boolean;
}
/** `height` is the stored row height in points; `cells` has one entry per grid column. */
export interface SlideTableRow { height: number; cells: SlideTableCell[] }
/** A table's grid: `columns` are widths in points. `set_table_cell_text` edits one cell by its zero-based row and column. */
export interface SlideTable { columns: number[]; rows: SlideTableRow[] }
/** How a chart draws its values: horizontal bars, vertical bars, a line per series, or one series as pie wedges. */
export type SlidesChartKind = 'bar' | 'column' | 'line' | 'pie';
/** One series: its name and one value per category. */
export interface SlidesChartSeries { name: string; values: number[] }
/**
 * A chart's data table, which `insert_chart` draws as shapes and `update_chart_data` replaces whole. `number_format` is an
 * Excel-style code (`$#,##0.0`, `0%`); null writes thousands separators. Bounds are `limits.max_chart_*`.
 */
export interface SlidesChartSpec {
  kind: SlidesChartKind; title: string | null; categories: string[]; series: SlidesChartSeries[]; number_format: string | null;
}
export interface SlideShape {
  /** `text`, `image`, `shape`, `table`, `group`, `chart` or `retained_opaque`. */
  anchor: SlidesAnchor; name: string; kind: string; rect: SlideRect | null;
  /** Null exactly when `kind` is not `retained_opaque`. */
  opaque_kind: SlidesOpaqueKind | null;
  geometry_source: SlideGeometrySource | null;
  /** Read-only flips of the transform `rect` came from; `set_geometry` keeps them and never takes them. */
  flip_h: boolean; flip_v: boolean;
  /** `set_geometry` can move this object; false objects carry a warning saying why. */
  geometry_editable: boolean;
  /** A picture's preview never crosses in the descriptor; the core embeds it in the render of a slide that shows it. */
  geometry: string; fill: string | null; media_part: string | null;
  /** Null exactly when the shape has no text body. */
  text_body: SlideTextBody | null;
  paragraphs: SlideParagraph[];
  /** A table's grid and cells; set exactly when `kind` is `table`, except in edit receipts' `before`/`after`, which leave it null. */
  table: SlideTable | null;
  /** A `group`'s or `chart`'s members, bottom first, each placed on the slide through the group's transform; read-only (the preview draws them; no anchor or operation reaches them), and empty in edit receipts' `before`/`after`. */
  members: SlideShape[];
  /** A `chart`'s data table (set exactly when `kind` is `chart`, except in edit receipts' `before`/`after`, which leave it null); `update_chart_data` replaces it. It is shapes, not a native chart: PowerPoint has no Edit Data for it. */
  chart: SlidesChartSpec | null;
  /** Read-only text inside a table, a group, a chart or a retained object without a text body (a table's cells, a group's members, a chart's title, series names and categories), a line per paragraph or label, cut to `limits.max_retained_text_chars` with a warning on a group, chart or retained object; empty otherwise. Search finds a group's, chart's or retained object's, and a table's cell by cell; nothing edits it. */
  retained_text: string;
  placeholder: string | null; editable_text: boolean; warnings: string[];
}
/** `none` and `unsupported` draw white; the slide's warnings say why an unsupported background is not drawn. */
export type SlideBackgroundKind = 'none' | 'solid' | 'linear_gradient' | 'image' | 'unsupported';
/** `position` runs 0 to 1 along the gradient. */
export interface SlideGradientStop { position: number; color: string }
/** `angle` in degrees clockwise from left-to-right; `scaled` applies it to the unit square, stretched with the slide. Stops ascend. */
export interface SlideGradient { angle: number; scaled: boolean; stops: SlideGradientStop[] }
/** The nearest `p:bg` of the slide, its layout and its master; `part` names whose, null when none has one. */
export interface SlideBackgroundFill {
  kind: SlideBackgroundKind; part: string | null; color: string | null; gradient: SlideGradient | null;
  /** Stretched over the slide; the render embeds its preview. */
  image_part: string | null;
}
/** `legacy`: PowerPoint 2007–2019 comments; `modern`: its threaded comments since 2021. */
export type SlideCommentFormat = 'legacy' | 'modern';
/** A modern comment thread's state; `active` is open. */
export type SlideCommentStatus = 'active' | 'resolved' | 'closed';
/** A reply in a comment thread. `author` is null when the deck's author list does not name it; `created` is the stored date-time, null when it is not one. */
export interface SlideCommentReply { id: string; author: string | null; created: string | null; text: string }
/** A review comment, read-only: nothing in GlassSlides adds, answers, resolves or deletes one. */
export interface SlideComment {
  /** A GUID (modern) or `<authorId>:<idx>` (legacy); unique on its slide. */
  id: string; format: SlideCommentFormat;
  author: string | null; created: string | null; text: string;
  /** The slide object a modern comment is attached to; null on the slide, for legacy comments, or when the object is gone. */
  anchor: SlidesAnchor | null;
  /** Null for legacy comments, which have no state, and for a state the core does not read (with a slide warning). */
  status: SlideCommentStatus | null;
  replies: SlideCommentReply[];
}
export interface Slide {
  part: string; id: string; title: string; layout_part: string | null;
  notes_part: string | null; notes: string;
  /** `set_notes` can write these notes (or add them). False when they hold links, fields or line breaks, or, with no `notes_part`, when the deck cannot take notes; `set_notes`'s refusal names the reason. */
  notes_editable: boolean;
  /** The solid background colour, else `#ffffff`. */
  background: string;
  background_fill: SlideBackgroundFill;
  /** Keys of the read-only `SlidesDescriptor.artwork` drawn beneath the slide, bottom first; empty when the slide hides it. A key is the layout or master part, or `<master part>#<layout part>` for a master recoloured by its layout's colour map. */
  artwork_parts: string[];
  shapes: SlideShape[];
  /** Review comments in the order stored; empty in edit receipts' `before`/`after`. Unreadable ones are left out with a slide warning. */
  comments: SlideComment[];
  warnings: string[];
}
export interface SlidesLayoutInfo {
  part: string;
  name: string;
  /** The layout's placeholder slots in shape-tree order, labelled `type:idx` like `SlideShape.placeholder`. */
  placeholders: string[];
}
/**
 * VBA wiring. `has_macros` is true when `vba_relationship` is set, or when a
 * macro-enabled deck has an `unresolved_vba_target` (fail closed).
 */
export interface SlidesMacroInfo {
  macro_enabled_content_type: boolean; vba_relationship: string | null;
  unresolved_vba_target: string | null; vba_parts: string[];
}
/** What the core can do; host abilities are reported by the host. */
export interface SlidesCapabilities {
  retained_package: boolean; semantic_inspection: boolean; search: boolean;
  stable_anchors: boolean; text_edits: boolean; geometry_edits: boolean;
  speaker_notes: boolean; versioned_saving: boolean; native_powerpoint_rendering: boolean;
  font_size_edits: boolean; shape_deletion: boolean; layout_binding: boolean; creation: boolean;
  png_render: boolean; measured_text_fit: boolean; edit_session_history: boolean;
  text_wrapping: boolean; resolved_typography: boolean; master_artwork_rendering: boolean;
  slide_structure_edits: boolean; slide_insertion: boolean; speaker_notes_creation: boolean; shape_authoring: boolean;
  text_formatting: boolean;
  table_editing: boolean; group_rendering: boolean; comments: boolean; charts: boolean; deck_assertions: boolean;
}
/** Every bound the core enforces. Read these instead of restating the numbers. */
export interface SlidesResourceLimits {
  max_source_bytes: number; max_parts: number; max_part_bytes: number; max_expanded_bytes: number;
  max_xml_elements: number; max_xml_depth: number;
  max_slides: number; max_shapes_per_slide: number; max_deck_shapes: number;
  max_slide_edge_points: number; max_coordinate_emu: number;
  max_image_preview_bytes: number; max_image_preview_edge_pixels: number; max_image_preview_pixels: number;
  image_preview_budget_bytes: number; image_preview_budget_pixels: number; max_gradient_stops: number;
  max_table_cells: number; max_deck_comments: number; max_comment_chars: number;
  max_chart_series: number; max_chart_points: number; max_chart_label_chars: number; max_chart_value: number;
  max_chart_data_bytes: number; max_chart_decimals: number; max_number_format_chars: number; max_number_format_literal_chars: number;
  min_chart_width: number; min_chart_height: number; max_path_commands: number;
  max_assertions: number; max_assertion_name_chars: number; max_assertion_scope_items: number;
  max_assertion_values: number; max_assertion_data_bytes: number; max_assertion_subjects: number;
  max_transaction_operations: number; max_text_bytes: number;
  min_font_size: number; max_font_size: number; font_size_decimals: number;
  max_geometry_value: number; max_created_slides: number; max_autonumber: number;
  max_mark_chars: number;
  min_render_width: number; max_render_width: number; max_render_height: number;
  max_search_hits: number; max_search_excerpt_chars: number; max_retained_text_chars: number;
}
export interface SlidesDescriptor {
  revision: SlidesRevision; width: number; height: number; slides: Slide[];
  layouts: SlidesLayoutInfo[];
  capabilities: SlidesCapabilities;
  limits: SlidesResourceLimits;
  warnings: string[]; part_count: number; has_macros: boolean; macros: SlidesMacroInfo;
  /** Each layout and master's drawable objects (no placeholders), stored once per `artwork_parts` key; read-only, so they are never selectable. */
  artwork: Record<string, SlideShape[]>;
  /** The deck's stored assertions, in order; `glass_slides_check_assertions` evaluates them. */
  assertions: SlidesAssertion[];
}
/** What an assertion checks: every slide, these slide parts, or these objects. */
export type SlidesAssertionScope =
  | { kind: 'deck' }
  | { kind: 'slides'; parts: string[] }
  | { kind: 'shapes'; anchors: SlidesAnchor[] };
/**
 * What must hold of each subject: text fits its box as the preview measures it; each box keeps `inset_pt` from every slide
 * edge; each run's typeface or own `#RRGGBB` colour is listed; each slide's title placeholder holds text (deck or slides
 * scope). `linked_figure_resolves` is always stale: live links are not built.
 */
export type SlidesAssertionPredicate =
  | { kind: 'text_fits' }
  | { kind: 'within_safe_margin'; inset_pt: number }
  | { kind: 'fonts_within'; families: string[] }
  | { kind: 'colors_within'; colors: string[] }
  | { kind: 'has_title' }
  | { kind: 'linked_figure_resolves' };
/** A deck invariant kept in the file; `id` is 1 to `max_assertion_name_chars` letters, digits, `-`, `_` or `.`. */
export interface SlidesAssertion { id: string; scope: SlidesAssertionScope; predicate: SlidesAssertionPredicate }
/** `stale` means not computed (a subject the checker cannot judge, or none in scope); it is never a pass. */
export type SlidesAssertionStatus = 'pass' | 'fail' | 'stale';
/** One slide (`anchor` null, or its title) or object an assertion judged; `name` is empty for one no longer in the deck. */
export interface SlidesAssertionSubject { part: string; anchor: SlidesAnchor | null; name: string; status: SlidesAssertionStatus; detail: string }
/**
 * One assertion evaluated against one revision. Counts are exact; `subjects` lists failing then stale ones, at most
 * `max_assertion_subjects`. `measured_with` names the faces `text_fits` measured in; `browser_agreement` is `text_fits`'
 * browser-engine check, which assertion evaluation does not run (Review > Layout's check reports separately), so it
 * is always `stale` there and null otherwise.
 */
export interface SlidesAssertionResult {
  assertion: SlidesAssertion; status: SlidesAssertionStatus; detail: string;
  passed: number; failed: number; stale: number; subjects: SlidesAssertionSubject[];
  measured_with: SlideMeasuringFace[]; browser_agreement: SlidesAssertionStatus | null;
}
export type SlidesOperation =
  | { op: 'set_text'; anchor: SlidesAnchor; text: string }
  | { op: 'set_font_size'; anchor: SlidesAnchor; font_size: number }
  | { op: 'set_geometry'; anchor: SlidesAnchor; rect: SlideRect }
  | { op: 'delete_shape'; anchor: SlidesAnchor }
  /** Rewrites notes as plain text; a slide without notes gets a notes part. Refused when `notes_editable` is false. */
  | { op: 'set_notes'; part: string; text: string }
  /**
   * Replaces one match in the notes, keeping runs, fields and links; `occurrence` (1-based)
   * picks among repeated matches.
   */
  | { op: 'replace_notes_text'; part: string; find: string; replace: string; occurrence?: number }
  /** Placeholders the new layout has no slot for keep their box; the receipt's `layout_remap` lists each placeholder. */
  | { op: 'set_layout'; part: string; layout_part: string }
  /** Placeholders with a slot in the slide's layout drop their own box and follow the layout's again; text is untouched. */
  | { op: 'reset_placeholders'; part: string }
  | { op: 'delete_slide'; part: string }
  /** Places the slide just after `after` (a slide part); omit `after` to move it first. */
  | { op: 'move_slide'; part: string; after?: string }
  /**
   * Adds a slide from a layout already in the package just after `after`, or first.
   * `title` and `body` (one paragraph each) fill the first title and body placeholders;
   * `notes`, even empty, adds a notes part.
   */
  | { op: 'insert_slide'; layout_part: string; after?: string; title?: string; body?: string[]; notes?: string }
  /** Copies a slide and its notes just after `after`, or first; media and layouts are shared. */
  | { op: 'duplicate_slide'; part: string; after?: string }
  /** Adds a text box on top of slide `part`, its box on the slide; `text` (one paragraph per line) must not be empty; `font_size` sets every run. */
  | { op: 'insert_text_box'; part: string; rect: SlideRect; text: string; font_size?: number }
  /** Adds a filled shape on top of slide `part`, its box on the slide; `fill` is `#RRGGBB` (the theme's accent 1 without it); `text` is centred. */
  | { op: 'insert_shape'; part: string; rect: SlideRect; geometry: SlidesPresetGeometry; fill?: string; text?: string }
  /**
   * Adds a described PNG or JPEG on top of slide `part`, at `rect` or, without it, at its natural size fitted to the
   * slide and centred. Only the host builds it, from a file the user picked (`glass_slides_insert_image`); the
   * transaction it returns for the ledger has `image.bytes` emptied, so a recorded one refuses on replay.
   */
  | { op: 'insert_image'; part: string; rect?: SlideRect; image: SlidesImageSpec }
  /** Moves the object to the front or back of its slide's stacking order, or one object forward or backward. */
  | { op: 'set_z_order'; anchor: SlidesAnchor; position: SlidesZOrder }
  /**
   * Writes each given value on every run and paragraph of one text object, keeping runs, links and fields;
   * `color` is `#RRGGBB`. At least one value; each one left out stays as it is.
   */
  | { op: 'set_text_format'; anchor: SlidesAnchor; bold?: boolean; italic?: boolean; color?: string; alignment?: SlidesTextAlignment }
  /** Rewrites one table cell's text, one paragraph per line, in its first run's format; `row` and `column` are zero-based. Merged, linked and field cells refuse. */
  | { op: 'insert_table_row'; anchor: SlidesAnchor; row: number }
  | { op: 'insert_table_column'; anchor: SlidesAnchor; column: number }
  | { op: 'set_table_cell_text'; anchor: SlidesAnchor; row: number; column: number; text: string }
  /**
   * Adds a table on top of slide `part`, its unrotated box on the slide; `rows` holds each row's cell texts (every row the same
   * length). Columns and rows share the box equally. `header` styles the first row in PowerPoint's default table style, which the
   * preview does not draw.
   */
  | { op: 'insert_table'; part: string; rect: SlideRect; rows: string[][]; header: boolean }
  /**
   * Adds a chart on top of slide `part`, its unrotated box on the slide and at least `min_chart_width` by `min_chart_height`,
   * drawn as shapes from `chart`, which the deck keeps for `update_chart_data`. Not a native chart: no PowerPoint Edit Data.
   */
  | { op: 'insert_chart'; part: string; rect: SlideRect; chart: SlidesChartSpec }
  /** Replaces a `chart`'s data table and redraws it in its current box; only its slide and data part change. */
  | { op: 'update_chart_data'; anchor: SlidesAnchor; chart: SlidesChartSpec }
  /** Stores a deck assertion with a new id; its scope names slides and objects the deck holds now. No slide changes. */
  | { op: 'add_assertion'; assertion: SlidesAssertion }
  | { op: 'remove_assertion'; id: string };
/** The outlines `insert_shape` draws. */
export type SlidesPresetGeometry = 'rect' | 'round_rect' | 'ellipse';
/** A picture's bytes (empty in a recorded transaction) and its required one-line description. */
export interface SlidesImageSpec { bytes: number[]; alt_text: string }
/** Where `set_z_order` moves an object: the top or bottom of its slide, or past the next object up or down. */
export type SlidesZOrder = 'front' | 'back' | 'forward' | 'backward';
/** A paragraph alignment `set_text_format` writes (`algn` `l`, `ctr`, `r`, `just`, which `SlideParagraph.alignment` reads). */
export type SlidesTextAlignment = 'left' | 'center' | 'right' | 'justify';
/** One placeholder of a slide `set_layout` rebound. */
export interface SlidesPlaceholderRemap {
  anchor: SlidesAnchor;
  /** The new layout has a placeholder of the same idx or type. */
  matched: boolean;
  /** The box it inherited is now its own transform. */
  materialized_geometry: boolean;
}
export interface SlidesTransaction { base_revision: SlidesRevision; actor?: string; edits: SlidesOperation[] }
/** `untouched_parts_byte_identical` is computed by reading both packages back; `mismatched_parts` names any part that differs. */
export interface SlidesPreservationReport {
  parts_patched: string[]; parts_added: string[]; parts_removed: string[]; parts_copied: number;
  untouched_parts_byte_identical: boolean; mismatched_parts: string[];
}
export interface SlidesVerification { passed: boolean; checks: string[]; visual_fidelity: string }
export interface SlidesEditReceipt {
  base_revision: SlidesRevision; output_revision: SlidesRevision; actor: string;
  preservation: SlidesPreservationReport;
  verification: SlidesVerification;
  before: Slide[]; after: Slide[];
  /** Deleted slide parts; each appears in `before` only. */
  removed_slides: string[];
  /** Inserted or duplicated slide parts; each appears in `after` only. */
  created_slides: string[];
  /** Objects `insert_text_box`, `insert_shape`, `insert_image`, `insert_table` and `insert_chart` added that the output still holds, in order. */
  created_shapes: SlidesAnchor[];
  /** Parts a deleted slide used that nothing references now; kept, not deleted. */
  retained_unreferenced_parts: string[];
  /** Output slide order, when the transaction added, deleted or reordered slides. */
  slide_order: string[] | null;
  /** How each `set_layout` mapped the rebound slide's placeholders. */
  layout_remap: SlidesPlaceholderRemap[];
  /** The output's assertions whose scope the transaction touched, or that it added, evaluated against the output. */
  assertions: SlidesAssertionResult[];
}
/** Why `glass_slides_open` refused: `missing` when no file is at the path. */
export type SlidesOpenError = { kind: 'missing' } | { kind: 'failed'; message: string };
/**
 * `working_version`: the first batch forks the next `_vNN`; later batches to
 * that fork save into it and can be undone. `new_version` (the host's
 * default) writes a `_vNN` per batch. Neither ever writes the opened file.
 */
export type SlidesSaveMode = 'new_version' | 'working_version';
/** `can_undo`/`can_redo`: whether `path` can step through applied batches now; always false for a new version. */
export interface SlidesApplyResponse { path: string; saved_in_place: boolean; transaction: SlidesTransaction; receipt: SlidesEditReceipt; can_undo: boolean; can_redo: boolean }
/** A working version after one undo or redo: its new revision and what can step next. */
export interface SlidesHistoryResponse { revision: SlidesRevision; can_undo: boolean; can_redo: boolean }
/** `inter_substitute`: nothing bundled has the deck typeface's widths, so Inter stands in. */
export type SlideFaceMetrics = 'same' | 'metric_compatible' | 'inter_substitute';
export interface SlideMeasuringFace { face: string; source_family: string; metrics: SlideFaceMetrics }
/** `fits_preview` and `shrunk_by_autofit` (fits at the stored autofit scale) are fits; `unmeasured_glyphs` and `unsupported_layout` (vertical, multi-column, or a mark the preview cannot place) are never one. */
export type SlideTextFitStatus = 'fits_preview' | 'shrunk_by_autofit' | 'overflow' | 'unmeasured_glyphs' | 'unsupported_layout';
/**
 * One text shape's preview layout: its lines, extent in points, and the faces it was measured with. `line_widths`
 * is each line's drawn width by line number (0 for a line with no text); `measured_width` is the widest.
 */
export interface SlideTextFit {
  shape_id: string; status: SlideTextFitStatus; measured_width: number; measured_height: number;
  lines: number; line_widths: number[]; measuring_faces: SlideMeasuringFace[];
}
/** One slide's preview. `faces` names the bundled faces its text draws with, in the order its style embeds them. */
export interface SlideRender { svg: string; warnings: string[]; text_fit: SlideTextFit[]; faces: string[] }
/** The empty style a host render's SVG holds in place of its faces (the core's `SLIDE_FACE_SLOT`). */
export const SLIDE_FACE_SLOT = '<style></style>';
/** A host render: `svg` holds `SLIDE_FACE_SLOT` instead of its faces, and `face_css` the `@font-face` rule of each face the request did not list as cached. */
export interface SlidesRenderResponse extends SlideRender { face_css: Record<string, string> }
/** A browser-engine layout check's verdict; `stale` means nothing was compared, never a pass. */
export type SlidesOracleStatus = 'agree' | 'disagree' | 'stale';
/** One compared line: the core's measured width against the browser's, in points. */
export interface SlidesOracleDelta { shape_id: string; line: number; core_width: number; browser_width: number; delta: number }
/**
 * The pinned Chromium's layout of one slide's measured text lines against the preview's widths, in the preview's
 * bundled faces (not PowerPoint's). `chromium_source` is null when no browser ran. `chromium_revision` is the pinned
 * revision; an operator's binary (`env-override`) is not checked against it.
 */
export interface SlidesOracleReport {
  status: SlidesOracleStatus; detail: string; slide_index: number; chromium_revision: number; chromium_source: string | null;
  tolerance_pt: number; lines_compared: number; objects_skipped: number; deltas: SlidesOracleDelta[];
}
/**
 * Why the deck PDF would not show an object as the deck has it: a retained object printed as a dashed placeholder box,
 * master or layout artwork left undrawn, an object with no position, or text a bundled face has no glyph for.
 */
export type SlidesPdfGapKind = 'retained_box' | 'undrawn_artwork' | 'unplaced' | 'unmeasured_glyphs';
/** One gap; `opaque_kind` names what a retained box or undrawn artwork holds. */
export interface SlidesPdfGap { slide_index: number; shape_id: string; name: string; kind: SlidesPdfGapKind; opaque_kind: SlidesOpaqueKind | null }
/** A slide object whose text the preview lays out past its box; it prints that way (the page edge clips what passes the slide) and never refuses. */
export interface SlidesPdfOverflow { slide_index: number; shape_id: string; name: string }
/** A warning the preview gives about what it draws differently from the deck, and the slides it is on; the PDF has it too. */
export interface SlidesPdfWarning { warning: string; slide_indices: number[] }
/** What PDFium read back from the printed file before it was written. */
export interface SlidesPdfVerification { pages: number; max_page_size_delta_pt: number; page_size_tolerance_pt: number; pages_with_text: number }
/**
 * A written deck PDF: GlassSlides' preview printed by the pinned Chromium (`fidelity` is always `glassslides_preview`,
 * never PowerPoint's rendering), with the deck printed, the gaps the caller allowed, the text that overflows its box,
 * each slide's browser layout check and the read-back.
 */
export interface SlidesPdfExport {
  path: string; source_path: string; source_revision: SlidesRevision; fidelity: string; chromium_revision: number; chromium_source: string;
  page_width_pt: number; page_height_pt: number; gaps: SlidesPdfGap[]; overflowing_text: SlidesPdfOverflow[]; preview_warnings: SlidesPdfWarning[];
  layout_checks: SlidesOracleReport[];
  verification: SlidesPdfVerification;
}
/** Which text a search hit matched: an object's paragraphs, one unmerged cell of a table, or a retained object's read-only `retained_text`. */
export type SlidesSearchSource = 'shape_text' | 'table_cell' | 'retained_text';
/** A table cell by its zero-based row and grid column. */
export interface SlidesTableCellRef { row: number; column: number }
/**
 * One slide object whose text holds the query; `text` is the first line holding it, else the text's start. `editable` means
 * `set_text` (or, for a table cell, `set_table_cell_text`) can rewrite it; `cell` is set exactly when `source` is `table_cell`.
 */
export interface SlidesSearchHit { slide_index: number; anchor: SlidesAnchor; text: string; editable: boolean; source: SlidesSearchSource; cell: SlidesTableCellRef | null }
/** Where an anchored slide object sits in the revision the host read. */
export interface SlidesResolvedAnchor { slide_index: number; anchor: SlidesAnchor }
