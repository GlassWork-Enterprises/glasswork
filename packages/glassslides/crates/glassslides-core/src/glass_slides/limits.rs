//! Every bound the engine enforces, stated once.
//!
//! Refusals and warnings format their numbers from these constants, and hosts
//! read the same values from [`SlidesDescriptor::limits`](super::SlidesDescriptor).
//! `tests.rs` fails when a numeric constant here is missing from
//! [`SlidesResourceLimits`], when another core file declares a numeric
//! constant outside a two-name allow-list, or when it bounds a value with a
//! bare numeric literal (comparison, range, `min`, `max`, `take`, `truncate`
//! or `clamp`). A bound held in a local variable still escapes these checks.
//!
//! Session history bounds are not here: the host chooses them for each
//! session through `EditSessionLimits`.
use serde::{Deserialize, Serialize};

pub(super) const MIB: usize = 1024 * 1024;

// OOXML container: glass-opc enforces these values through `LIMITS`.
/// Exported so the host can do its cheap pre-read reject against the SAME
/// number the engine enforces. The host check is not redundant — it fires
/// before `std::fs::read` pulls the file into memory — but the literal was.
pub const MAX_SOURCE_BYTES: usize = 128 * MIB;
pub(super) const MAX_PARTS: usize = 20_000;
/// Deliberately half GlassDocx's 64 MiB: a single .pptx media part that large
/// is a video, and the preview path base64-encodes parts into an IPC payload
/// (see the image preview limits below), so the cost of admitting one is paid
/// in memory on the UI thread. Raising it means revisiting the preview budget.
pub(super) const MAX_PART_BYTES: usize = 32 * MIB;
pub(super) const MAX_EXPANDED_BYTES: usize = 512 * MIB;

// XML: elements in one part, and nesting depth.
pub(super) const MAX_XML_ELEMENTS: usize = 250_000;
pub(super) const MAX_XML_DEPTH: usize = 128;

// Deck inventory.
pub(super) const MAX_SLIDES: usize = 2_000;
/// Objects on one slide. A slide over it refuses the open; a layout or
/// master whose artwork is over it keeps that artwork undrawn, with a
/// warning.
pub(super) const MAX_SHAPES_PER_SLIDE: usize = 10_000;
/// Ten times the per-slide cap: a deck at the slide limit with a handful of
/// shapes each is ordinary, while one with a hundred thousand is not a deck
/// anyone authored. Slide objects over it refuse the open. Layout and master
/// artwork has a budget of the same size: artwork past it stays undrawn,
/// with a warning, and never refuses the open. So do group members read for
/// the preview, counted at every depth across the deck: a group whose
/// members would overrun what is left stays a retained group, with a
/// warning, and never refuses the open.
pub(super) const MAX_DECK_SHAPES: usize = 100_000;
/// Slide edge in POINTS (the unit `SlideRect` reports; EMU / 12700). 10,000 pt
/// is ~139 inches — past any real page size, so a deck claiming more is
/// malformed rather than large.
pub(super) const MAX_SLIDE_EDGE_POINTS: f64 = 10_000.0;
/// Any offset or extent read from slide XML, in EMU (100,000 pt).
pub(super) const MAX_COORDINATE_EMU: i64 = 1_270_000_000;

// Embedded-image preview. Past these the original stays in the package and
// the preview shows a retained placeholder with a warning; nothing is refused.
pub(super) const MAX_IMAGE_PREVIEW_BYTES: usize = 8 * MIB;
pub(super) const MAX_IMAGE_PREVIEW_EDGE_PIXELS: u32 = 8192;
pub(super) const MAX_IMAGE_PREVIEW_PIXELS: u64 = 16_000_000;
/// Eager image cache per deck, and image bytes/decoded pixels per rendered
/// slide. Supported images past the cache budget load when that slide renders.
pub(super) const IMAGE_PREVIEW_BUDGET_BYTES: usize = 16 * MIB;
pub(super) const IMAGE_PREVIEW_BUDGET_PIXELS: u64 = 32_000_000;
/// Stops in one background gradient the preview draws; PowerPoint's own
/// editor offers ten. A gradient with more draws white with a warning.
pub(super) const MAX_GRADIENT_STOPS: usize = 64;
/// Grid slots (rows times columns) of one table the engine reads into
/// cells. Each cell is laid out like a text box, so a table over it is not
/// read: it stays a retained table, previewed as a box, with a warning, and
/// search still finds its text. A 100-row, 100-column table is at it.
pub(super) const MAX_TABLE_CELLS: usize = 10_000;
/// Review comments and replies the engine reads across a deck
/// (`Slide::comments`). Past it the rest are left out, with a warning, and
/// the open never refuses: a hundred-slide deck with twenty comments a
/// slide is at it.
pub(super) const MAX_DECK_COMMENTS: usize = 2_000;
/// Characters (Unicode scalar values) kept of one comment's or reply's
/// text, and of a comment author's name; past it the rest is cut, with a
/// warning. With `MAX_DECK_COMMENTS` it bounds what comments add to the
/// descriptor.
pub(super) const MAX_COMMENT_CHARS: usize = 4_000;

/// Charts GlassSlides draws as shapes (`insert_chart`, `update_chart_data`,
/// and the data a chart's tags part holds): series, and categories (one
/// value per series each), so a chart draws at most 2,400 bars.
pub(super) const MAX_CHART_SERIES: usize = 12;
pub(super) const MAX_CHART_POINTS: usize = 200;
/// Characters in a chart's title, one series name or one category.
pub(super) const MAX_CHART_LABEL_CHARS: usize = 100;
/// The largest magnitude a chart value may have, so every value writes as
/// a plain number on an axis.
pub(super) const MAX_CHART_VALUE: f64 = 1e15;
/// Bytes of a tags part the reader parses for a chart's data: past it the
/// chart previews as a group, with a warning. A chart at every other chart
/// bound writes well under it.
pub(super) const MAX_CHART_DATA_BYTES: usize = 512 * 1024;
/// Digits after the point a chart writes its values with: the most a
/// `number_format` may ask for, and the most an axis step takes.
pub(super) const MAX_CHART_DECIMALS: usize = 6;
/// Characters in a chart's `number_format` code, and in its literal prefix
/// or suffix.
pub(super) const MAX_NUMBER_FORMAT_CHARS: usize = 32;
pub(super) const MAX_NUMBER_FORMAT_LITERAL_CHARS: usize = 8;
/// A chart's smallest box, in points: room for a title, axis labels and a
/// plot.
pub(super) const MIN_CHART_WIDTH: f64 = 144.0;
pub(super) const MIN_CHART_HEIGHT: f64 = 108.0;
/// Commands in one custom outline the preview draws inside a chart; past
/// it the shape stays retained, with a warning.
pub(super) const MAX_PATH_COMMANDS: usize = 1_024;

/// Deck assertions (`SlidesDescriptor::assertions`): how many a deck
/// keeps, the characters of an id and of a typeface name, the slides or
/// objects one scope names, and the typefaces or colours one predicate
/// allows. `add_assertion` refuses past them, and the reader leaves stored
/// assertions past them unread, with a warning.
pub(super) const MAX_ASSERTIONS: usize = 50;
pub(super) const MAX_ASSERTION_NAME_CHARS: usize = 64;
pub(super) const MAX_ASSERTION_SCOPE_ITEMS: usize = 50;
pub(super) const MAX_ASSERTION_VALUES: usize = 32;
/// Bytes of the presentation's tags part the reader parses for stored
/// assertions; `add_assertion` and `remove_assertion` refuse to write it
/// larger. Assertions at every other bound write well under it.
pub(super) const MAX_ASSERTION_DATA_BYTES: usize = 512 * 1024;
/// Failing and unchecked subjects one assertion result lists; its counts
/// stay exact past it.
pub(super) const MAX_ASSERTION_SUBJECTS: usize = 50;

// Edits.
pub(super) const MAX_TRANSACTION_OPERATIONS: usize = 100;
/// UTF-8 bytes in one `set_text` or `set_notes` value, and in all of one
/// `insert_table`'s cells.
pub(super) const MAX_TEXT_BYTES: usize = 100_000;
/// `set_font_size` accepts MIN..=MAX points with at most this many decimal
/// places. The reader also treats a stored size outside the range as unset.
/// OOXML stores `sz` in whole hundredths of a point, so the decimals cannot
/// exceed 2.
pub(super) const MIN_FONT_SIZE: f64 = 1.0;
pub(super) const MAX_FONT_SIZE: f64 = 400.0;
pub(super) const FONT_SIZE_DECIMALS: u32 = 2;
/// `set_geometry` bound on the absolute value of x, y, width and height in
/// points, and of rotation in degrees.
pub(super) const MAX_GEOMETRY_VALUE: f64 = 10_000.0;
pub(super) const MAX_CREATED_SLIDES: usize = 32;

// Text preview.
/// The highest automatic number a bullet shows, the schema's highest start
/// (`startAt`): a paragraph numbered past it gets no mark, so its fit is not
/// measured. It bounds the work of writing one number (an alphabetic number
/// near it has over a thousand letters); `MAX_MARK_CHARS` bounds what is
/// kept.
pub(super) const MAX_AUTONUMBER: u32 = 32_767;
/// Characters (Unicode scalar values) in the mark a paragraph shows: a
/// longer `buChar`, or a number written longer, gets no mark, so its fit is
/// not measured. Every paragraph that inherits a mark carries its own copy,
/// so without this bound one long `buChar` in a master multiplies into every
/// body paragraph of every slide. Sixteen holds a bullet character (an emoji
/// sequence included), and every roman number to 3,887 and alphabetic one
/// to 364, whatever their punctuation.
pub(super) const MAX_MARK_CHARS: usize = 16;

// PNG render: the requested width is clamped to MIN..=MAX; a slide whose
// aspect ratio needs a taller raster is refused.
pub(super) const MIN_RENDER_WIDTH: u32 = 320;
pub(super) const MAX_RENDER_WIDTH: u32 = 1920;
pub(super) const MAX_RENDER_HEIGHT: u32 = 4096;

// Search: hits returned, and characters of shape text in each hit.
pub(super) const MAX_SEARCH_HITS: usize = 200;
pub(super) const MAX_SEARCH_EXCERPT_CHARS: usize = 500;
/// Characters (Unicode scalar values) of a retained object's text the
/// descriptor keeps for search (`SlideShape::retained_text`): an unreadable
/// table's cells or a group's members. A 50-row, 10-column table of
/// ten-character cells holds 5,000. Past it the rest is not searchable, with
/// a warning. A readable table's overview is cut here too, without one:
/// search reads its cells in full.
pub(super) const MAX_RETAINED_TEXT_CHARS: usize = 20_000;

/// The bounds above, as hosts and agents read them from the descriptor. Each
/// field is the lower-case name of its constant.
#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq)]
pub struct SlidesResourceLimits {
    pub max_source_bytes: usize,
    pub max_parts: usize,
    pub max_part_bytes: usize,
    pub max_expanded_bytes: usize,
    pub max_xml_elements: usize,
    pub max_xml_depth: usize,
    pub max_slides: usize,
    pub max_shapes_per_slide: usize,
    pub max_deck_shapes: usize,
    pub max_slide_edge_points: f64,
    pub max_coordinate_emu: i64,
    pub max_image_preview_bytes: usize,
    pub max_image_preview_edge_pixels: u32,
    pub max_image_preview_pixels: u64,
    pub image_preview_budget_bytes: usize,
    pub image_preview_budget_pixels: u64,
    pub max_gradient_stops: usize,
    pub max_table_cells: usize,
    pub max_deck_comments: usize,
    pub max_comment_chars: usize,
    pub max_chart_series: usize,
    pub max_chart_points: usize,
    pub max_chart_label_chars: usize,
    pub max_chart_value: f64,
    pub max_chart_data_bytes: usize,
    pub max_chart_decimals: usize,
    pub max_number_format_chars: usize,
    pub max_number_format_literal_chars: usize,
    pub min_chart_width: f64,
    pub min_chart_height: f64,
    pub max_path_commands: usize,
    pub max_assertions: usize,
    pub max_assertion_name_chars: usize,
    pub max_assertion_scope_items: usize,
    pub max_assertion_values: usize,
    pub max_assertion_data_bytes: usize,
    pub max_assertion_subjects: usize,
    pub max_transaction_operations: usize,
    pub max_text_bytes: usize,
    pub min_font_size: f64,
    pub max_font_size: f64,
    pub font_size_decimals: u32,
    pub max_geometry_value: f64,
    pub max_created_slides: usize,
    pub max_autonumber: u32,
    pub max_mark_chars: usize,
    pub min_render_width: u32,
    pub max_render_width: u32,
    pub max_render_height: u32,
    pub max_search_hits: usize,
    pub max_search_excerpt_chars: usize,
    pub max_retained_text_chars: usize,
}

/// What every descriptor reports, and what host-side schemas and forms should
/// build their bounds from instead of restating the numbers.
pub const RESOURCE_LIMITS: SlidesResourceLimits = SlidesResourceLimits {
    max_source_bytes: MAX_SOURCE_BYTES,
    max_parts: MAX_PARTS,
    max_part_bytes: MAX_PART_BYTES,
    max_expanded_bytes: MAX_EXPANDED_BYTES,
    max_xml_elements: MAX_XML_ELEMENTS,
    max_xml_depth: MAX_XML_DEPTH,
    max_slides: MAX_SLIDES,
    max_shapes_per_slide: MAX_SHAPES_PER_SLIDE,
    max_deck_shapes: MAX_DECK_SHAPES,
    max_slide_edge_points: MAX_SLIDE_EDGE_POINTS,
    max_coordinate_emu: MAX_COORDINATE_EMU,
    max_image_preview_bytes: MAX_IMAGE_PREVIEW_BYTES,
    max_image_preview_edge_pixels: MAX_IMAGE_PREVIEW_EDGE_PIXELS,
    max_image_preview_pixels: MAX_IMAGE_PREVIEW_PIXELS,
    image_preview_budget_bytes: IMAGE_PREVIEW_BUDGET_BYTES,
    image_preview_budget_pixels: IMAGE_PREVIEW_BUDGET_PIXELS,
    max_gradient_stops: MAX_GRADIENT_STOPS,
    max_table_cells: MAX_TABLE_CELLS,
    max_deck_comments: MAX_DECK_COMMENTS,
    max_comment_chars: MAX_COMMENT_CHARS,
    max_chart_series: MAX_CHART_SERIES,
    max_chart_points: MAX_CHART_POINTS,
    max_chart_label_chars: MAX_CHART_LABEL_CHARS,
    max_chart_value: MAX_CHART_VALUE,
    max_chart_data_bytes: MAX_CHART_DATA_BYTES,
    max_chart_decimals: MAX_CHART_DECIMALS,
    max_number_format_chars: MAX_NUMBER_FORMAT_CHARS,
    max_number_format_literal_chars: MAX_NUMBER_FORMAT_LITERAL_CHARS,
    min_chart_width: MIN_CHART_WIDTH,
    min_chart_height: MIN_CHART_HEIGHT,
    max_path_commands: MAX_PATH_COMMANDS,
    max_assertions: MAX_ASSERTIONS,
    max_assertion_name_chars: MAX_ASSERTION_NAME_CHARS,
    max_assertion_scope_items: MAX_ASSERTION_SCOPE_ITEMS,
    max_assertion_values: MAX_ASSERTION_VALUES,
    max_assertion_data_bytes: MAX_ASSERTION_DATA_BYTES,
    max_assertion_subjects: MAX_ASSERTION_SUBJECTS,
    max_transaction_operations: MAX_TRANSACTION_OPERATIONS,
    max_text_bytes: MAX_TEXT_BYTES,
    min_font_size: MIN_FONT_SIZE,
    max_font_size: MAX_FONT_SIZE,
    font_size_decimals: FONT_SIZE_DECIMALS,
    max_geometry_value: MAX_GEOMETRY_VALUE,
    max_created_slides: MAX_CREATED_SLIDES,
    max_autonumber: MAX_AUTONUMBER,
    max_mark_chars: MAX_MARK_CHARS,
    min_render_width: MIN_RENDER_WIDTH,
    max_render_width: MAX_RENDER_WIDTH,
    max_render_height: MAX_RENDER_HEIGHT,
    max_search_hits: MAX_SEARCH_HITS,
    max_search_excerpt_chars: MAX_SEARCH_EXCERPT_CHARS,
    max_retained_text_chars: MAX_RETAINED_TEXT_CHARS,
};
