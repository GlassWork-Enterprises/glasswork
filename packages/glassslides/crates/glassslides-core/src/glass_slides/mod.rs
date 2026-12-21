//! GlassSlides: retained OOXML slide semantics shared by human and agent
//! workflows. Owned bytes in; typed, revision-bound transactions out.
//! No filesystem, Tauri, agent, or other document-engine dependency.
mod artwork;
#[cfg(test)]
mod artwork_tests;
mod assertions;
#[cfg(test)]
mod assertions_tests;
#[cfg(test)]
mod authoring_tests;
mod charts;
#[cfg(test)]
mod charts_tests;
mod colour;
#[cfg(test)]
mod colour_tests;
mod comments;
#[cfg(test)]
mod comments_tests;
#[cfg(test)]
mod corpus_tests;
mod create;
mod error;
mod fonts;
#[cfg(test)]
mod geometry_tests;
mod groups;
#[cfg(test)]
mod groups_tests;
#[cfg(test)]
mod image_zorder_tests;
mod inherit;
#[cfg(test)]
mod inherit_tests;
#[cfg(test)]
mod insertion_tests;
mod inventory;
#[cfg(test)]
mod inventory_tests;
mod layout;
#[cfg(test)]
mod layout_remap_tests;
#[cfg(test)]
mod layout_tests;
mod limits;
#[cfg(test)]
mod notes_tests;
mod operations;
#[cfg(test)]
mod paragraph_layout_tests;
mod parts;
mod paths;
mod preview_images;
mod render;
#[cfg(all(test, feature = "schema"))]
mod schema_tests;
mod session;
#[cfg(test)]
mod structure_tests;
#[cfg(test)]
mod table_edit_tests;
#[cfg(test)]
mod table_insert_tests;
mod tables;
#[cfg(test)]
mod tables_tests;
#[cfg(test)]
mod tests;
#[cfg(test)]
mod text_format_tests;
mod xml;

pub use crate::opc_package::{
    PackageRevision as SlidesRevision, PreservationReport as SlidesPreservationReport,
};
pub use artwork::{SlideBackgroundFill, SlideBackgroundKind, SlideGradient, SlideGradientStop};
pub use assertions::{
    SlidesAssertion, SlidesAssertionPredicate, SlidesAssertionResult, SlidesAssertionScope,
    SlidesAssertionStatus, SlidesAssertionSubject,
};
pub use charts::{SlidesChartKind, SlidesChartSeries, SlidesChartSpec};
pub use comments::{SlideComment, SlideCommentFormat, SlideCommentReply, SlideCommentStatus};
pub use create::SlidesCreateSlide;
pub use error::{SlidesError, SlidesErrorKind};
pub use fonts::{slide_face_css, SlideFaceMetrics};
pub use inventory::{SlidesFormat, SlidesMacroInfo, SlidesOpaqueKind};
pub use limits::{SlidesResourceLimits, MAX_SOURCE_BYTES, RESOURCE_LIMITS};
pub use operations::{
    SlidesEditReceipt, SlidesImageSpec, SlidesOperation, SlidesPlaceholderRemap,
    SlidesPresetGeometry, SlidesTextAlignment, SlidesTransaction, SlidesVerification, SlidesZOrder,
};
pub use render::{
    SlideFaceEmbedding, SlideMeasuringFace, SlideRender, SlideTextFit, SlideTextFitStatus,
    SLIDE_FACE_SLOT,
};
pub use session::{
    verify_slides_transaction, EditSession, EditSessionError, EditSessionErrorCode,
    EditSessionEvent, EditSessionEventKind, EditSessionEventPage, EditSessionLimits,
    SessionDocument, SessionReceipt, SessionTransaction, SlidesEvent, SlidesEventKind,
    SlidesEventPage, SlidesSession, SlidesSessionLimits,
};
pub use tables::{
    SlideTable, SlideTableBorder, SlideTableBorderKind, SlideTableBorders, SlideTableCell,
    SlideTableRow,
};

use crate::opc_package::{Package, PackageLimits};
use base64::{engine::general_purpose::STANDARD as BASE64, Engine as _};
use limits::{
    IMAGE_PREVIEW_BUDGET_BYTES, IMAGE_PREVIEW_BUDGET_PIXELS, MAX_AUTONUMBER, MAX_COORDINATE_EMU,
    MAX_DECK_SHAPES, MAX_EXPANDED_BYTES, MAX_IMAGE_PREVIEW_BYTES, MAX_IMAGE_PREVIEW_EDGE_PIXELS,
    MAX_IMAGE_PREVIEW_PIXELS, MAX_MARK_CHARS, MAX_PARTS, MAX_PART_BYTES, MAX_RETAINED_TEXT_CHARS,
    MAX_SEARCH_EXCERPT_CHARS, MAX_SEARCH_HITS, MAX_SHAPES_PER_SLIDE, MAX_SLIDES,
    MAX_SLIDE_EDGE_POINTS, MIB,
};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};
use xml::Element;

const LIMITS: PackageLimits = PackageLimits {
    max_source_bytes: MAX_SOURCE_BYTES,
    max_parts: MAX_PARTS,
    max_part_bytes: MAX_PART_BYTES,
    max_expanded_bytes: MAX_EXPANDED_BYTES,
};

/// How many of a slide's objects a missing-shape refusal names.
const MAX_LISTED_SHAPES: usize = 32;

/// One object on a slide: its slide part and its shape id, as the
/// inspection lists them.
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct SlidesAnchor {
    /// A slide part, such as `ppt/slides/slide1.xml`.
    pub part: String,
    pub shape_id: String,
}

/// A box on the slide in points from its top-left corner, turned clockwise
/// by `rotation` degrees about its centre.
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct SlideRect {
    pub x: f64,
    pub y: f64,
    pub width: f64,
    pub height: f64,
    pub rotation: f64,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct SlideTextRun {
    pub text: String,
    /// The bundled face the preview draws and measures this run with: the
    /// metric-compatible face for `source_family` when one is bundled
    /// (Carlito for Calibri, Caladea for Cambria, Liberation Sans, Serif and
    /// Mono for Arial, Times New Roman and Courier New), else Inter.
    /// Original typography remains in OOXML.
    pub family: String,
    /// The deck's own typeface, with theme references resolved to the face
    /// the theme names.
    pub source_family: String,
    /// Points, resolved through the inheritance chain.
    pub size: f64,
    /// Where `size` came from. Anything but `run` is inherited.
    pub size_source: SlideTextSizeSource,
    /// The weight the preview draws: 400, or bold as the preview face has
    /// it (700; Inter's is 600).
    pub weight: u16,
    pub italic: bool,
    /// `#RRGGBB`: the colour resolved from the level `color_source` names,
    /// else `UNRESOLVED_TEXT_COLOR`, a stand-in the preview draws with.
    pub color: String,
    /// Where `color` came from. Absent from post-states recorded before it
    /// existed, and read there as `unresolved`.
    #[serde(default)]
    pub color_source: SlideTextColorSource,
    pub letter_spacing: f64,
    pub word_spacing: f64,
    /// Derived from the point size when the run carries no explicit spacing:
    /// PowerPoint's default single spacing. The parser, the font-size
    /// operation, and its verification all share this factor so a change
    /// here cannot silently desync them.
    pub line_height: f64,
    pub hyperlink: Option<String>,
}

/// Where a run's point size came from, nearest first. Weight, style,
/// typeface, letter spacing and alignment resolve through the same chain.
#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum SlideTextSizeSource {
    /// The run's own `a:rPr`.
    Run,
    /// The paragraph's `a:pPr/a:defRPr`.
    Paragraph,
    /// The shape's own list style.
    Shape,
    /// The matching layout placeholder's list style.
    Layout,
    /// The matching master placeholder's list style, or the master's title,
    /// body or other text style.
    Master,
    /// The presentation's default text style.
    Presentation,
    /// Nothing in the package sets a size; PowerPoint's 18 pt applies.
    Default,
}

/// Where a run's colour came from, nearest first. The nearest level with a
/// fill decides; its solid colour resolves (`srgbClr`, `sysClr`, or
/// `schemeClr` through the colour map and theme, with `lumMod`, `lumOff`,
/// `tint` and `shade` applied as LibreOffice applies them).
#[derive(Debug, Clone, Copy, Default, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum SlideTextColorSource {
    /// A linked run's theme hyperlink colour (`hlink`), which linked text
    /// shows unless its link carries the Office 2018 hyperlink-colour
    /// extension saying it takes the run's colour.
    Hyperlink,
    /// The run's own `a:rPr` fill.
    Run,
    /// The paragraph's `a:pPr/a:defRPr` fill.
    Paragraph,
    /// The shape's own list style.
    Shape,
    /// The shape style's font colour (`p:style/a:fontRef`), which only
    /// the run, its paragraph and the shape's own list style override.
    Style,
    /// The matching layout placeholder's list style.
    Layout,
    /// The matching master placeholder's list style, or the master's
    /// title, body or other text style.
    Master,
    /// The presentation's default text style.
    Presentation,
    /// A mark's own `buClr`.
    Bullet,
    /// No level sets a colour; or the nearest one is not a solid colour
    /// this resolves (a gradient, a colour model such as `prstClr`, or a
    /// transform such as `satMod` or `alpha`), and the object's warnings
    /// say why; or table text a table style colours, which is not applied.
    /// `color` is then `UNRESOLVED_TEXT_COLOR`, which is not the colour the
    /// text shows.
    #[default]
    Unresolved,
}

/// The colour the preview draws text with when `color_source` is
/// `unresolved`.
pub(crate) const UNRESOLVED_TEXT_COLOR: &str = "#111827";

/// Where a shape's box came from, nearest first: the slide, then the
/// matching layout placeholder, then the matching master placeholder. Only
/// placeholders inherit geometry.
#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum SlideGeometrySource {
    /// The object's own transform on the slide.
    Explicit,
    /// The matching slide-layout placeholder's transform.
    Layout,
    /// The matching slide-master placeholder's transform.
    Master,
}

impl SlideGeometrySource {
    /// The part a box was inherited from, as receipts and warnings name it.
    fn part_kind(self) -> &'static str {
        match self {
            Self::Explicit => "slide",
            Self::Layout => "slide layout",
            Self::Master => "slide master",
        }
    }
}

/// Default line spacing as a multiple of the point size, matching
/// PowerPoint's single spacing.
pub(crate) const DEFAULT_LINE_HEIGHT_FACTOR: f64 = 1.2;

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct SlideParagraph {
    pub runs: Vec<SlideTextRun>,
    pub alignment: String,
    /// Points from the text box's left inset to the paragraph's lines
    /// (`marL`), resolved like `alignment`. This and the next three fields
    /// are absent from post-states recorded before they existed and read as
    /// 0 or false.
    #[serde(default)]
    pub margin_left: f64,
    /// Points the first line starts right of `margin_left` (`indent`;
    /// negative hangs it to the left), resolved like `alignment`. With a
    /// `mark`, the mark starts at the lesser of `margin_left` and
    /// `margin_left + indent` and the first line's text at the greater, or
    /// right after a mark too wide for the gap.
    #[serde(default)]
    pub indent: f64,
    /// Points of the paragraph's end mark (`endParaRPr`), resolved like a
    /// run's size: the height of an empty paragraph's line.
    #[serde(default)]
    pub end_size: f64,
    /// A bullet, number or picture mark precedes the first line: the
    /// nearest `buChar`, `buAutoNum` or `buBlip` rather than `buNone`,
    /// resolved like `alignment`, so body placeholders inherit their
    /// master's bullets.
    #[serde(default)]
    pub bulleted: bool,
    /// The mark the preview draws before the first line, as a run: the
    /// bullet character, or the automatic number with its punctuation
    /// ("3.", "(b)"), in the bullet's typeface (`buFont`, else the first
    /// run's), size (`buSzPct` or `buSzPts` of the first run's) and colour
    /// (`buClr`, else the first run's). A symbol font's bullet is its
    /// Unicode equivalent (`fonts::SYMBOL_CHARACTERS`). `None` when the
    /// paragraph has no text or no mark, and for a mark the preview cannot
    /// draw: a picture bullet, a numbering scheme other than the arabic,
    /// alphabetic and roman ones, a symbol-font character without an
    /// equivalent, or one over `MAX_MARK_CHARS` characters. This and the
    /// next three fields are absent from post-states recorded before they
    /// existed and default.
    #[serde(default)]
    pub mark: Option<SlideTextRun>,
    /// The line pitch (`lnSpc`), resolved like `alignment`: a percentage
    /// of single spacing (`DEFAULT_LINE_HEIGHT_FACTOR` times the line's
    /// largest size), or exact points. Default 100 percent.
    #[serde(default = "SlideSpacing::single")]
    pub line_spacing: SlideSpacing,
    /// Space above the paragraph (`spcBef`), resolved like `alignment`: a
    /// percentage of the paragraph's largest run size, or points. The first
    /// paragraph of a text body gets none. Default 0 points.
    #[serde(default)]
    pub space_before: SlideSpacing,
    /// Space below the paragraph (`spcAft`), like `space_before`. The last
    /// paragraph's does not count toward the text's height.
    #[serde(default)]
    pub space_after: SlideSpacing,
}

/// A line pitch or paragraph spacing: `spcPct` as `percent` or `spcPts` as
/// `points`.
#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq)]
pub struct SlideSpacing {
    pub value: f64,
    pub unit: SlideSpacingUnit,
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum SlideSpacingUnit {
    /// Percent: 100 is single spacing, or the size the percentage is of.
    Percent,
    Points,
}

impl SlideSpacing {
    /// 100 percent: single line spacing.
    fn single() -> Self {
        Self {
            value: 100.0,
            unit: SlideSpacingUnit::Percent,
        }
    }
}

impl Default for SlideSpacing {
    /// No paragraph spacing: 0 points.
    fn default() -> Self {
        Self {
            value: 0.0,
            unit: SlideSpacingUnit::Points,
        }
    }
}

/// Where text sits inside its box (`bodyPr`), resolved through the shape,
/// the matching layout placeholder and the matching master placeholder,
/// else the schema defaults.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct SlideTextBody {
    /// Inner margins in points (`lIns`, `tIns`, `rIns`, `bIns`; default
    /// 7.2, 3.6, 7.2, 3.6).
    pub left_inset: f64,
    pub top_inset: f64,
    pub right_inset: f64,
    pub bottom_inset: f64,
    /// Vertical placement of the text block (`anchor`).
    pub anchor: SlideTextAnchor,
    /// Lines wrap at the box's inner width (`wrap="square"`, the default);
    /// false for `wrap="none"`, where only line breaks start a line.
    pub wrap: bool,
    /// Horizontal text in one column. Vertical text (`vert`) and columns
    /// (`numCol`) preview horizontally in one column with a warning, and
    /// their fit is `unsupported_layout`.
    pub horizontal_single_column: bool,
    /// What an editor does when the text outgrows the box: the nearest
    /// `noAutofit`, `normAutofit` or `spAutoFit`, else none. This and the
    /// next two fields are absent from post-states recorded before they
    /// existed and default.
    #[serde(default)]
    pub autofit: SlideTextAutofit,
    /// Percent of each run's and mark's size the text is drawn at: the
    /// scale `normAutofit` stores (`fontScale`), which the preview applies
    /// as stored and never recomputes. 100 otherwise.
    #[serde(default = "full_scale")]
    pub font_scale: f64,
    /// Percent by which `normAutofit` reduces line and paragraph spacing
    /// (`lnSpcReduction`), applied as stored. 0 otherwise.
    #[serde(default)]
    pub line_spacing_reduction: f64,
}

fn full_scale() -> f64 {
    100.0
}

/// `autofit` of a text body.
#[derive(Debug, Clone, Copy, Default, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum SlideTextAutofit {
    /// `noAutofit`, or nothing set: text keeps its size and may overflow.
    #[default]
    None,
    /// `normAutofit`: shrink text on overflow, at the stored `font_scale`
    /// and `line_spacing_reduction`.
    ShrinkText,
    /// `spAutoFit`: an editor resizes the box to fit its text; the preview
    /// keeps the stored box.
    ResizeShape,
}

/// `anchor`: `t`, `ctr` or `b`. The justified and distributed anchors
/// preview as top.
#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum SlideTextAnchor {
    Top,
    Middle,
    Bottom,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct SlideShape {
    pub anchor: SlidesAnchor,
    pub name: String,
    /// text, image, shape, table, group, chart, or retained_opaque; opaque
    /// interiors and a group's or chart's members are immutable.
    pub kind: String,
    /// Why a `retained_opaque` object has no faithful preview or editing;
    /// `None` exactly when `kind` is anything else.
    pub opaque_kind: Option<SlidesOpaqueKind>,
    pub rect: Option<SlideRect>,
    /// Where `rect` came from; `None` exactly when `rect` is. A placeholder
    /// without its own transform inherits its layout or master
    /// placeholder's.
    pub geometry_source: Option<SlideGeometrySource>,
    /// The transform `rect` came from mirrors the object left to right
    /// (`flipH`). Read-only: `set_geometry` keeps flips and never takes them.
    /// Absent from post-states recorded before it existed, so it defaults.
    #[serde(default)]
    pub flip_h: bool,
    /// The transform `rect` came from mirrors the object top to bottom
    /// (`flipV`). Read-only, and defaults, like `flip_h`.
    #[serde(default)]
    pub flip_v: bool,
    /// `set_geometry` can move and resize this object: it has a box, held by
    /// one transform it owns or can be given. A group's box moves and scales
    /// its members. False otherwise, with a warning saying why, and in
    /// post-states recorded before it existed.
    #[serde(default)]
    pub geometry_editable: bool,
    pub geometry: String,
    pub fill: Option<String>,
    /// How the preview places this shape's text; `None` exactly when the
    /// shape has no text body, and in post-states recorded before it existed.
    #[serde(default)]
    pub text_body: Option<SlideTextBody>,
    pub paragraphs: Vec<SlideParagraph>,
    /// A table's grid and cells, which the preview draws and
    /// `set_table_cell_text` edits a cell at a time (each cell's
    /// `editable_text` says which); `Some` exactly when `kind` is `table`,
    /// except in edit receipts' slide snapshots, which leave it out. Absent
    /// from post-states recorded before it existed.
    #[serde(default)]
    pub table: Option<SlideTable>,
    /// A group's members, bottom first, each placed on the slide: the group
    /// maps its child space (`chOff`, `chExt`) onto its own box, then
    /// mirrors and rotates them with it. Read-only: the preview draws them,
    /// but they are not slide objects, so no anchor or operation reaches
    /// them, search reads them through the group's `retained_text`, the
    /// group carries their warnings, each naming its member, and their
    /// text fit is not reported.
    /// Non-empty only when `kind` is `group` or `chart`, and empty in edit
    /// receipts' slide snapshots and in post-states recorded before it
    /// existed.
    #[serde(default)]
    pub members: Vec<SlideShape>,
    /// A chart GlassSlides drew (`insert_chart`): the data table its group
    /// keeps in a tags part (`charts::CHART_TAG`), which
    /// `update_chart_data` replaces and redraws. `Some` exactly when `kind`
    /// is `chart`, whose `members` are the shapes drawing it, except in
    /// edit receipts' slide snapshots, which leave it out. Absent from
    /// post-states recorded before it existed.
    #[serde(default)]
    pub chart: Option<SlidesChartSpec>,
    /// A chart member's custom outline (`geometry` `custom`), which the
    /// preview draws; `None` for every other object. Never serialized, like
    /// `image_data_url`.
    #[serde(skip)]
    pub(crate) path: Option<paths::SlidePath>,
    /// Read-only text inside a table, a group, a chart or a
    /// `retained_opaque` object that `paragraphs` does not carry: a table's
    /// cells, a group's members, or a chart's title, series names and
    /// categories, a line each, cut to `limits.max_retained_text_chars`,
    /// with a warning on a group, chart or retained object. A readable `table`'s is
    /// its read-only overview, cut without one: search and edits read its
    /// cells in full. Search finds a group's or retained object's
    /// (`SlidesSearchSource::RetainedText`);
    /// a `table`'s cells are searched one by one instead (`TableCell`). No
    /// operation edits it. Empty otherwise, and in post-states recorded
    /// before it existed.
    #[serde(default)]
    pub retained_text: String,
    /// The picture's preview as a data URL, held for `render`, which embeds
    /// it in the slide's SVG. Never serialized: the descriptor crosses IPC
    /// on every open, so a preview travels only inside a render of a slide
    /// that shows it. A picture has one exactly when its `kind` is `image`,
    /// or when it is a video or audio object with a poster frame.
    #[serde(skip)]
    pub image_data_url: Option<String>,
    pub media_part: Option<String>,
    pub placeholder: Option<String>,
    pub editable_text: bool,
    pub warnings: Vec<String>,
}

impl SlideShape {
    pub fn text(&self) -> String {
        self.paragraphs
            .iter()
            .map(|paragraph| {
                paragraph
                    .runs
                    .iter()
                    .map(|run| run.text.as_str())
                    .collect::<String>()
            })
            .collect::<Vec<_>>()
            .join("\n")
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct Slide {
    pub part: String,
    pub id: String,
    pub title: String,
    pub layout_part: Option<String>,
    pub notes_part: Option<String>,
    pub notes: String,
    /// `set_notes` can write this slide's notes: its notes body holds no
    /// fields, hyperlinks or line breaks, or it has no notes part and the
    /// deck can give it one. False otherwise, and in post-states recorded
    /// before it existed; `set_notes`'s refusal says why. It is not a
    /// preview warning, so `warnings` leaves it out. `replace_notes_text`
    /// edits text inside notes that hold fields or links.
    #[serde(default)]
    pub notes_editable: bool,
    /// The background's colour when `background_fill` is solid, else
    /// `#ffffff`.
    pub background: String,
    /// The background the preview draws: the nearest `p:bg` of the slide,
    /// its layout and its master. Absent from post-states recorded before it
    /// existed, so it defaults to none.
    #[serde(default)]
    pub background_fill: SlideBackgroundFill,
    /// The keys of the layout and master artwork (`SlidesDescriptor::artwork`)
    /// the preview draws beneath this slide, bottom first; empty when the
    /// slide hides it (`showMasterSp`), and in post-states recorded before
    /// it existed. A key is the layout or master part, or, for a master
    /// beneath a layout that overrides the colour map, which recolours it,
    /// `<master part>#<layout part>`.
    #[serde(default)]
    pub artwork_parts: Vec<String>,
    pub shapes: Vec<SlideShape>,
    /// The slide's review comments, legacy and modern, in the order stored;
    /// read-only. Absent from post-states recorded before it existed, and
    /// left out of edit receipts, since no operation edits comments.
    #[serde(default)]
    pub comments: Vec<SlideComment>,
    pub warnings: Vec<String>,
}

/// What this core can do. Each flag describes the engine only; a host reports
/// its own abilities (file versioning, PDF export, external apps) itself.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct SlidesCapabilities {
    /// Parts an edit does not name stay byte-identical.
    pub retained_package: bool,
    pub semantic_inspection: bool,
    /// `search` over each slide object's text, a readable table's cells
    /// and, read-only, the inner text of retained objects (`retained_text`:
    /// an unreadable table's cells, a group's members); `resolve_anchor`
    /// finds an anchored object's slide.
    pub search: bool,
    /// `{part, shape_id}` anchors that survive edits to other shapes.
    pub stable_anchors: bool,
    /// `set_text`.
    pub text_edits: bool,
    /// `set_geometry`. A placeholder that inherits its box from its layout
    /// or master (`geometry_source`) gets its own transform on the slide.
    /// Flips are kept; a group's members move and scale with it. Objects
    /// with `geometry_editable` false refuse.
    pub geometry_edits: bool,
    /// Reads speaker notes, rewrites a notes body as plain text
    /// (`set_notes`), and replaces one match inside notes runs
    /// (`replace_notes_text`), keeping runs, fields and links. Adding notes
    /// to a slide without a notes part is `speaker_notes_creation`.
    pub speaker_notes: bool,
    /// False: `apply` returns new bytes and never names files. The host owns
    /// version placement (GlassWork writes `_vNN` copies).
    pub versioned_saving: bool,
    /// False: nothing here is verified against PowerPoint.
    pub native_powerpoint_rendering: bool,
    /// `set_font_size` on every run of a text shape.
    pub font_size_edits: bool,
    /// `delete_shape`; animated slides refuse.
    pub shape_deletion: bool,
    /// `set_layout` to a layout already in the package, and
    /// `reset_placeholders`. Rebinding remaps placeholders by idx or type:
    /// one the new layout has no slot for keeps its box as its own
    /// transform, and the receipt's `layout_remap` lists each placeholder.
    /// Reset drops the own box of shape placeholders only; pictures, graphic
    /// frames and placeholders without a slot keep theirs. Either refuses a
    /// placeholder box that would leave the slide.
    pub layout_binding: bool,
    /// `SlidesDocument::create` from the bundled template.
    pub creation: bool,
    /// `render_png` of the supported-object preview.
    pub png_render: bool,
    /// `render` reports each text shape's laid-out lines, extent and fit,
    /// naming the faces it measured with: bundled metric-compatible faces
    /// for Calibri, Cambria, Arial, Times New Roman and Courier New, Inter
    /// substitute metrics for every other typeface. A fit at the scale
    /// `normAutofit` stores is `shrunk_by_autofit`; the stored scale is
    /// never recomputed.
    pub measured_text_fit: bool,
    /// `SlidesSession` keeps bounded undo/redo history.
    pub edit_session_history: bool,
    /// The preview wraps lines at the box's inner width (after spaces and
    /// hyphens, except a hyphen-minus before a digit, and around CJK
    /// ideographs; an overlong word breaks between characters), starts a
    /// line at each line break, and applies insets, the vertical anchor,
    /// horizontal alignment, paragraph margins, line and paragraph spacing,
    /// and the scale `normAutofit` stores. Bullets (a symbol font's as
    /// their Unicode equivalents) and arabic, alphabetic and roman numbers
    /// are drawn, placing their paragraph's first line; a picture bullet,
    /// another numbering scheme, a symbol-font character without an
    /// equivalent, a mark over `MAX_MARK_CHARS` or a mark left of the box
    /// leaves the fit unmeasured. Line metrics, spacing and marks follow
    /// LibreOffice's PowerPoint import, except that a repeated `startAt`
    /// continues the numbering where LibreOffice restarts it (PowerPoint is
    /// unverified). Tab stops are not applied.
    pub text_wrapping: bool,
    /// Size, weight, style, typeface, letter spacing, colour, alignment,
    /// spacing and bullets resolve through the run, paragraph, shape,
    /// layout, master and presentation styles (`size_source` and
    /// `color_source` say where each size and colour came from), colour
    /// also through the shape style's font colour and a link's theme
    /// hyperlink colour, as LibreOffice reads them; PowerPoint is
    /// unverified. A colour this cannot resolve is `unresolved`, with a
    /// warning naming why, and table styles are not applied.
    pub resolved_typography: bool,
    /// The preview draws each slide's background (solid, linear-gradient
    /// and stretched-picture fills of the slide, its layout or its master,
    /// with `srgbClr`, `sysClr` and `schemeClr` colours and the `lumMod` and
    /// `lumOff` transforms), then its layout and master artwork unless the
    /// slide or layout hides it (`showMasterSp`), then its own objects.
    /// Artwork previews like slide objects, except that retained objects are
    /// left undrawn rather than boxed; warnings name them, effects, and
    /// fields showing stored text. Other fills, colour models and transforms
    /// draw white with a warning. Artwork is read-only.
    pub master_artwork_rendering: bool,
    /// `delete_slide` and `move_slide`. Sections follow the moved slide.
    pub slide_structure_edits: bool,
    /// `insert_slide` from a layout already in the package, and
    /// `duplicate_slide`. An inserted slide's placeholders must lie on the
    /// slide; slides with charts, embedded objects and other one-slide parts
    /// cannot be duplicated.
    pub slide_insertion: bool,
    /// `set_notes` on a slide without a notes part, and `insert_slide` with
    /// notes, add a notes slide built from the notes master's slide-image and
    /// body placeholders. A deck without a notes master first gets the
    /// creation template's, with its own theme. A slide's `notes_editable`
    /// says whether its deck allows it.
    pub speaker_notes_creation: bool,
    /// `insert_text_box`, `insert_shape` (rectangle, rounded rectangle or
    /// ellipse with a solid fill) and `insert_image` (a described PNG or
    /// JPEG within the preview's image limits) add an object on top of a
    /// slide, with a box of its own that lies on the slide; `created_shapes`
    /// names it. `set_z_order` restacks an object. Other outlines, outline
    /// strokes and shape styles are not authored.
    pub shape_authoring: bool,
    /// `set_text_format` sets bold, italic, a solid `#RRGGBB` colour or
    /// alignment on every run and paragraph of a text object, keeping its
    /// runs, fields and hyperlinks. A coloured hyperlink is marked to take
    /// the colour (the Office 2018 hyperlink-colour extension); LibreOffice
    /// honours the mark, and PowerPoint's reading is unverified. Other
    /// character formatting (typeface, underline, highlight) and per-run
    /// formatting are not authored.
    pub text_formatting: bool,
    /// `set_table_cell_text` rewrites one cell of a table (`kind` `table`)
    /// as plain text, keeping its formatting as `set_text` does; merged
    /// continuation cells and cells with fields or hyperlinks refuse, and
    /// search finds each cell's text on its own. `insert_table` adds an
    /// unrotated table of plain text cells in PowerPoint's default table
    /// style; `created_shapes` names it. Tables are previewed with their
    /// cells' own fills and borders; table styles are not applied, so a new
    /// table previews as a plain grid. Inserting rows or columns, merging,
    /// and cell formatting are not authored.
    pub table_editing: bool,
    /// The preview draws a group's members (`SlideShape::members`, kind
    /// `group`), each placed through the group's transform: its child
    /// space mapped onto its box, then its flips and rotation about the
    /// box's centre, nested groups through each. A member keeps a
    /// rectangular box whose extent scales with the group, the scales
    /// swapped for a member turned a quarter; a flipped group mirrors its
    /// members' places and turns and flips them (`flip_h`, `flip_v`), which,
    /// as for any object, the preview does not draw mirrored. LibreOffice's
    /// import places members the same way (PowerPoint is unverified).
    /// Members are read-only and report no text fit; `set_geometry` moves
    /// and scales the group as a whole. A group without a readable transform
    /// of its own, with a member the reader cannot read or would place
    /// beyond the coordinate bound, or past the deck's member budget stays
    /// one retained box, with a warning saying why.
    pub group_rendering: bool,
    /// Reads each slide's review comments (`Slide::comments`), read-only:
    /// legacy comments with their authors, dates and text, a reply threaded
    /// under the comment it names, and modern (Office 2018) comments with
    /// their replies, state and the object they are attached to. LibreOffice
    /// agrees on the legacy ones' authors, dates and text (it does not
    /// thread replies); nothing reads the modern ones independently here,
    /// and PowerPoint is unverified. A comment part or comment that cannot
    /// be read is left out with a warning. No operation adds, answers,
    /// resolves or deletes comments; the package keeps them byte-identical.
    pub comments: bool,
    /// `insert_chart` draws a bar, column, line or pie chart from a data
    /// table (`SlidesChartSpec`) as a group of shapes: rectangles, custom
    /// outlines (lines and pie wedges, whose arcs the preview draws) and
    /// text boxes, laid out deterministically in its box, with the table
    /// kept in a tags part the group names. It reopens as kind `chart` with
    /// its table (`SlideShape::chart`), and `update_chart_data` replaces the
    /// table and redraws the chart in its current box, rewriting only that
    /// slide and its tags part. It is shapes, not a native chart:
    /// PowerPoint shows a group and has no Edit Data for it, and whether it
    /// keeps the tag (the data) on save is unverified (`native-powerpoint.md`,
    /// NOT RUN); LibreOffice draws the shapes and drops the tag when it saves.
    /// Series take the theme's accents. Native charts (`c:chart`) stay
    /// retained graphic frames.
    pub charts: bool,
    /// The deck keeps assertions (`SlidesDescriptor::assertions`) in its
    /// presentation tags part, where `add_assertion` and
    /// `remove_assertion` write them: text fits, a safe margin, typefaces
    /// or text colours within a list, titles present, and linked figures
    /// resolving. `evaluate_assertions` checks them against a revision and
    /// each receipt carries those whose scope an edit touched. A result is
    /// `pass` or `fail` only when computed; anything not computed is
    /// `stale`, never `pass`: text fit is the preview's layout in the faces
    /// it names, with no browser check wired; colours resolve only from a
    /// run's own sRGB fill; linked figures are always stale. LibreOffice
    /// drops the tag when it saves; PowerPoint's keeping it is unverified.
    pub deck_assertions: bool,
}

const CAPABILITIES: SlidesCapabilities = SlidesCapabilities {
    retained_package: true,
    semantic_inspection: true,
    search: true,
    stable_anchors: true,
    text_edits: true,
    geometry_edits: true,
    speaker_notes: true,
    versioned_saving: false,
    native_powerpoint_rendering: false,
    font_size_edits: true,
    shape_deletion: true,
    layout_binding: true,
    creation: true,
    png_render: true,
    measured_text_fit: true,
    edit_session_history: true,
    text_wrapping: true,
    resolved_typography: true,
    master_artwork_rendering: true,
    slide_structure_edits: true,
    slide_insertion: true,
    speaker_notes_creation: true,
    shape_authoring: true,
    text_formatting: true,
    table_editing: true,
    group_rendering: true,
    comments: true,
    charts: true,
    deck_assertions: true,
};

/// One slide layout part available for binding; the name is the layout's
/// own `cSld` name with the file stem as fallback.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SlidesLayoutInfo {
    pub part: String,
    pub name: String,
    /// The layout's placeholders in shape-tree order, labelled `type:idx`
    /// as `SlideShape::placeholder` labels a slide's (`obj` and `0` when
    /// unset, the schema defaults), so a slide placeholder names its slot.
    pub placeholders: Vec<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SlidesDescriptor {
    pub revision: SlidesRevision,
    pub width: f64,
    pub height: f64,
    pub slides: Vec<Slide>,
    pub capabilities: SlidesCapabilities,
    pub limits: SlidesResourceLimits,
    pub warnings: Vec<String>,
    pub part_count: usize,
    /// The presentation's `vbaProject` relationship reaches a part
    /// (`macros.vba_relationship`), or, failing closed, a macro-enabled deck
    /// has one that reaches nothing (`macros.unresolved_vba_target`). A
    /// `vbaProject.bin` nothing references is not a macro project; it gets a
    /// warning instead.
    pub has_macros: bool,
    pub macros: SlidesMacroInfo,
    pub layouts: Vec<SlidesLayoutInfo>,
    /// The drawable objects of each layout and master a slide shows, by the
    /// keys `Slide::artwork_parts` names, stored once whatever the slide
    /// count: once per master, and once more for each layout that shows it
    /// and overrides the colour map. Placeholders and hidden objects are
    /// left out. Read-only: their anchors name the layout or master part,
    /// and operations refuse them as stale.
    pub artwork: BTreeMap<String, Vec<SlideShape>>,
    /// The deck's assertions, in stored order; empty when it has none or
    /// when they cannot be read (a warning says why). `evaluate_assertions`
    /// checks them. Absent from descriptors recorded before it existed.
    #[serde(default)]
    pub assertions: Vec<SlidesAssertion>,
    /// Background pictures as data URLs, keyed by media part
    /// (`SlideBackgroundFill::image_part`) and encoded once per open. Held
    /// for `render` and never serialized, like `SlideShape::image_data_url`.
    #[serde(skip)]
    pub background_images: BTreeMap<String, String>,
}

/// One slide object whose text holds the query.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct SlidesSearchHit {
    pub slide_index: usize,
    pub anchor: SlidesAnchor,
    /// The first line of the searched text that holds the query (else the
    /// text's start), cut to `limits.max_search_excerpt_chars`.
    pub text: String,
    /// The matched text can be rewritten: by `set_text` for the object's
    /// text (its `editable_text`), by `set_table_cell_text` for a table
    /// cell (the cell's `editable_text`). Always false for retained text.
    pub editable: bool,
    pub source: SlidesSearchSource,
    /// The table cell matched; `Some` exactly when `source` is `table_cell`.
    pub cell: Option<SlidesTableCellRef>,
}

/// A table cell by its zero-based row and grid column, as
/// `SlideShape::table` lists them and `set_table_cell_text` takes them.
#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
pub struct SlidesTableCellRef {
    pub row: usize,
    pub column: usize,
}

/// Which text of a slide object a search hit matched.
#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum SlidesSearchSource {
    /// The object's `paragraphs`.
    ShapeText,
    /// A group's or retained object's read-only `retained_text`, anchored on
    /// the whole object (a group, or a table the reader cannot map onto its
    /// grid).
    RetainedText,
    /// One unmerged cell of a `table` object, anchored on the table's frame
    /// and named by `cell`.
    TableCell,
}

/// Where a slide object anchor points in the current revision.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct SlidesResolvedAnchor {
    /// Zero-based, in presentation order.
    pub slide_index: usize,
    pub anchor: SlidesAnchor,
}

#[derive(Debug, Clone)]
pub struct SlidesDocument {
    source: Vec<u8>,
    descriptor: SlidesDescriptor,
    format: Option<SlidesFormat>,
}

impl SlidesDocument {
    pub fn open(source: Vec<u8>) -> Result<Self, SlidesError> {
        let package = Package::open(&source, LIMITS)?;
        let presentation = xml::parse(package.xml("ppt/presentation.xml")?)?;
        if presentation.name != "presentation" {
            return Err(SlidesError::new(
                SlidesErrorKind::Malformed,
                "Not a PresentationML presentation",
            ));
        }
        let relationships = relationships(&package, "ppt/presentation.xml")?;
        let size = presentation.first("sldSz").ok_or_else(|| {
            SlidesError::new(
                SlidesErrorKind::Malformed,
                "Presentation has no slide dimensions",
            )
        })?;
        let width = emu(size.attr("cx"))?;
        let height = emu(size.attr("cy"))?;
        if width <= 0.0
            || height <= 0.0
            || width > MAX_SLIDE_EDGE_POINTS
            || height > MAX_SLIDE_EDGE_POINTS
        {
            return Err(SlidesError::new(
                SlidesErrorKind::LimitExceeded,
                format!(
                    "Slide dimensions must be positive and at most {MAX_SLIDE_EDGE_POINTS} points"
                ),
            ));
        }
        let mut slides = Vec::new();
        let mut styles = inherit::TextStyles::new(&presentation);
        let mut artwork = artwork::Artwork::new(MAX_DECK_SHAPES);
        let mut shape_count = 0;
        let mut preview_budget = ReadBudget::new();
        let mut seen = BTreeSet::new();
        let notes_creation_refusal = operations::notes_creation_refusal(&package);
        let mut comments = comments::CommentReader::new(&package, &relationships);
        for id in parts::slide_list(&presentation) {
            if slides.len() >= MAX_SLIDES {
                return Err(SlidesError::new(
                    SlidesErrorKind::LimitExceeded,
                    format!("Presentation exceeds {MAX_SLIDES} slides"),
                ));
            }
            let relationship = id
                .attr("r:id")
                .and_then(|id| relationships.get(id))
                .ok_or_else(|| {
                    SlidesError::new(SlidesErrorKind::Malformed, "Slide relationship is missing")
                })?;
            if relationship.external || !relationship.kind.ends_with("/slide") {
                return Err(SlidesError::new(
                    SlidesErrorKind::Malformed,
                    "Invalid slide relationship",
                ));
            }
            let part = xml::resolve_part("ppt/presentation.xml", &relationship.target)?;
            if !seen.insert(part.clone()) {
                return Err(SlidesError::new(
                    SlidesErrorKind::Malformed,
                    "Presentation references the same slide twice",
                ));
            }
            let mut slide = read_slide(
                &package,
                &part,
                id.attr("id").unwrap_or(""),
                &mut styles,
                &mut artwork,
                &mut preview_budget,
                notes_creation_refusal,
            )?;
            let (read, comment_warnings) = comments.slide(&package, &part, &slide.shapes)?;
            slide.comments = read;
            slide.warnings.extend(comment_warnings);
            shape_count += slide.shapes.len();
            if shape_count > MAX_DECK_SHAPES {
                return Err(SlidesError::new(
                    SlidesErrorKind::LimitExceeded,
                    format!("Presentation exceeds {MAX_DECK_SHAPES} objects"),
                ));
            }
            slides.push(slide);
        }
        if slides.is_empty() {
            return Err(SlidesError::new(
                SlidesErrorKind::Malformed,
                "Presentation has no slides",
            ));
        }
        let mut warnings = vec!["GlassSlides renders supported objects, including layout and master artwork, with bundled faces: metric-compatible ones for Calibri, Cambria, Arial, Times New Roman and Courier New, and Inter, whose widths differ, for every other typeface. PowerPoint's own text layout, effects, animations, and unsupported objects require the original application; preserved package parts remain intact.".to_owned()];
        warnings.extend(styles.into_warnings());
        let artwork = artwork.finish();
        warnings.extend(artwork.warnings);
        warnings.extend(comments.into_warnings());
        let content_type = inventory::presentation_content_type(&package)?;
        let macros = inventory::read_macros(
            &package,
            content_type.as_deref(),
            &relationships,
            &mut warnings,
        )?;
        let (assertions, assertion_warning) =
            assertions::read(&package, &presentation, &relationships);
        warnings.extend(assertion_warning);
        let descriptor = SlidesDescriptor {
            revision: SlidesRevision::of(&source),
            width,
            height,
            slides,
            capabilities: CAPABILITIES,
            limits: RESOURCE_LIMITS,
            warnings,
            part_count: package.part_count(),
            has_macros: macros.has_macros(),
            macros,
            layouts: read_layouts(&package),
            artwork: artwork.artwork,
            assertions,
            background_images: artwork.background_images,
        };
        Ok(Self {
            source,
            descriptor,
            format: inventory::format(content_type.as_deref()),
        })
    }

    pub fn plain_text(&self) -> Result<String, SlidesError> {
        let package = Package::open(&self.source, LIMITS)?;
        let mut paragraphs = Vec::new();
        for (index, slide) in self.descriptor.slides.iter().enumerate() {
            paragraphs.push(format!("[slide {}]", index + 1));
            let root = xml::parse(package.xml(&slide.part)?)?;
            paragraphs.extend(root.descendants("p").map(|paragraph| {
                paragraph
                    .descendants("t")
                    .map(|node| node.text.as_str())
                    .collect::<String>()
            }));
        }
        Ok(paragraphs.join("\n"))
    }

    pub fn source_bytes(&self) -> &[u8] {
        &self.source
    }

    /// Bytes of the image previews the document holds for `render`, which
    /// its serialized descriptor leaves out.
    pub(crate) fn preview_bytes(&self) -> usize {
        let descriptor = &self.descriptor;
        let shapes = descriptor
            .slides
            .iter()
            .flat_map(|slide| &slide.shapes)
            .chain(descriptor.artwork.values().flatten());
        // A group's members hold their own previews.
        fn held(shape: &SlideShape) -> usize {
            shape.image_data_url.as_ref().map_or(0, String::len)
                + shape.members.iter().map(held).sum::<usize>()
        }
        shapes.map(held).sum::<usize>()
            + descriptor
                .background_images
                .values()
                .map(String::len)
                .sum::<usize>()
    }
    pub fn descriptor(&self) -> &SlidesDescriptor {
        &self.descriptor
    }
    /// The format the package declares for its presentation part, which
    /// fixes the extension a published copy must carry; `None` when it
    /// declares a presentation type GlassSlides does not save, or none.
    pub fn format(&self) -> Option<SlidesFormat> {
        self.format
    }
    pub fn revision(&self) -> &SlidesRevision {
        &self.descriptor.revision
    }
    pub fn shape(&self, anchor: &SlidesAnchor) -> Result<&SlideShape, SlidesError> {
        self.locate(anchor, || self.missing_shape(anchor))
            .map(|(_, shape)| shape)
    }

    /// The refusal for an anchor whose `shape_id` no object on its slide
    /// carries: the slide's real ids and names (at most
    /// [`MAX_LISTED_SHAPES`]), so the next call can copy one.
    fn missing_shape(&self, anchor: &SlidesAnchor) -> String {
        let Some(slide) = self
            .descriptor
            .slides
            .iter()
            .find(|slide| slide.part == anchor.part)
        else {
            return "Slide shape anchor is stale; inspect the current revision".into();
        };
        if slide.shapes.is_empty() {
            return format!(
                "No object with shape_id {:?} on {}; this slide has no objects",
                anchor.shape_id, anchor.part
            );
        }
        let mut listed: Vec<String> = slide
            .shapes
            .iter()
            .take(MAX_LISTED_SHAPES)
            .map(|shape| format!("{} ({:?})", shape.anchor.shape_id, shape.name))
            .collect();
        if slide.shapes.len() > MAX_LISTED_SHAPES {
            listed.push(format!(
                "and {} more",
                slide.shapes.len() - MAX_LISTED_SHAPES
            ));
        }
        format!(
            "No object with shape_id {:?} on {}; this slide's shapes are {}: inspect this \
             slide's shapes and copy an anchor",
            anchor.shape_id,
            anchor.part,
            listed.join(", ")
        )
    }

    /// The slide an anchored object sits on in this revision, for citations
    /// and navigation. An anchor nothing on a slide carries, including one
    /// naming layout or master artwork, refuses as `StaleAnchor`.
    pub fn resolve_anchor(
        &self,
        anchor: &SlidesAnchor,
    ) -> Result<SlidesResolvedAnchor, SlidesError> {
        self.locate(anchor, || {
            "No slide in this revision holds this object".to_string()
        })
        .map(|(slide_index, shape)| SlidesResolvedAnchor {
            slide_index,
            anchor: shape.anchor.clone(),
        })
    }

    /// The slide index and object an anchor names, else a stale-anchor
    /// refusal saying what `stale` builds, only once the anchor misses.
    fn locate(
        &self,
        anchor: &SlidesAnchor,
        stale: impl FnOnce() -> String,
    ) -> Result<(usize, &SlideShape), SlidesError> {
        self.descriptor
            .slides
            .iter()
            .enumerate()
            .find(|(_, slide)| slide.part == anchor.part)
            .and_then(|(index, slide)| {
                slide
                    .shapes
                    .iter()
                    .find(|shape| shape.anchor.shape_id == anchor.shape_id)
                    .map(|shape| (index, shape))
            })
            .ok_or_else(|| match self.group_holding(anchor) {
                Some(group) => SlidesError::new(
                    SlidesErrorKind::StaleAnchor,
                    format!("The anchor names a member of the group '{group}', which is read-only; anchor the group instead"),
                ),
                None => self.stale_anchor(&anchor.part, &stale()),
            })
    }

    /// The name of the slide object, a group, that holds the member
    /// `anchor` names at any depth.
    fn group_holding(&self, anchor: &SlidesAnchor) -> Option<&str> {
        fn holds(shape: &SlideShape, id: &str) -> bool {
            shape
                .members
                .iter()
                .any(|member| member.anchor.shape_id == id || holds(member, id))
        }
        self.descriptor
            .slides
            .iter()
            .filter(|slide| slide.part == anchor.part)
            .flat_map(|slide| &slide.shapes)
            .find(|shape| holds(shape, &anchor.shape_id))
            .map(|shape| shape.name.as_str())
    }

    /// A stale-anchor refusal for an anchor naming `part`, saying so when
    /// `part` holds layout or master artwork, which is read-only.
    pub(crate) fn stale_anchor(&self, part: &str, message: &str) -> SlidesError {
        let artwork = self
            .descriptor
            .artwork
            .values()
            .flatten()
            .any(|shape| shape.anchor.part == part);
        SlidesError::new(
            SlidesErrorKind::StaleAnchor,
            if artwork {
                "The anchor names layout or master artwork, which is read-only; anchor a slide object instead"
            } else {
                message
            },
        )
    }
    /// Slide objects whose text holds `query`, case-insensitively after
    /// trimming it: each object's `paragraphs`, then a table's unmerged
    /// cells row by row, or another object's `retained_text`, in slide and
    /// object order, at most `limit` and `MAX_SEARCH_HITS` hits.
    /// Layout and master artwork is not searched. GlassWork's workspace
    /// filters its descriptor with the same rule (`searchSlides`), locked
    /// against this one by `fixtures/slides/search_golden.json`.
    pub fn search(&self, query: &str, limit: usize) -> Vec<SlidesSearchHit> {
        let query = query.trim().to_lowercase();
        if query.is_empty() {
            return Vec::new();
        }
        self.descriptor
            .slides
            .iter()
            .enumerate()
            .flat_map(|(slide_index, slide)| {
                slide.shapes.iter().flat_map(move |shape| {
                    let own = (
                        shape.text(),
                        shape.editable_text,
                        SlidesSearchSource::ShapeText,
                        None,
                    );
                    // A table's hidden merged-cell text is not searched.
                    let inner: Vec<_> = match &shape.table {
                        Some(table) => table
                            .rows
                            .iter()
                            .enumerate()
                            .flat_map(|(row, cells)| {
                                cells
                                    .cells
                                    .iter()
                                    .enumerate()
                                    .filter(|(_, cell)| !cell.merged)
                                    .map(move |(column, cell)| {
                                        (
                                            cell.text(),
                                            cell.editable_text,
                                            SlidesSearchSource::TableCell,
                                            Some(SlidesTableCellRef { row, column }),
                                        )
                                    })
                            })
                            .collect(),
                        None => vec![(
                            shape.retained_text.clone(),
                            false,
                            SlidesSearchSource::RetainedText,
                            None,
                        )],
                    };
                    std::iter::once(own)
                        .chain(inner)
                        .map(move |(text, editable, source, cell)| {
                            (slide_index, shape, text, editable, source, cell)
                        })
                })
            })
            .filter(|(_, _, text, _, _, _)| text.to_lowercase().contains(&query))
            .take(limit.min(MAX_SEARCH_HITS))
            .map(
                |(slide_index, shape, text, editable, source, cell)| SlidesSearchHit {
                    slide_index,
                    anchor: shape.anchor.clone(),
                    text: text
                        .split('\n')
                        .find(|line| line.to_lowercase().contains(&query))
                        .unwrap_or(&text)
                        .chars()
                        .take(MAX_SEARCH_EXCERPT_CHARS)
                        .collect(),
                    editable,
                    source,
                    cell,
                },
            )
            .collect()
    }
}

#[derive(Debug)]
struct Relationship {
    target: String,
    kind: String,
    external: bool,
}

fn relationships(
    package: &Package,
    part: &str,
) -> Result<BTreeMap<String, Relationship>, SlidesError> {
    let rels = xml::relationship_part(part);
    let Some(bytes) = package.part(&rels) else {
        return Ok(BTreeMap::new());
    };
    let document = xml::parse(
        std::str::from_utf8(bytes)
            .map_err(|error| SlidesError::new(SlidesErrorKind::Malformed, error.to_string()))?,
    )?;
    let mut result = BTreeMap::new();
    for node in document.descendants("Relationship") {
        let id = node.attr("Id").ok_or_else(|| {
            SlidesError::new(SlidesErrorKind::Malformed, "Relationship has no Id")
        })?;
        if result
            .insert(
                id.to_string(),
                Relationship {
                    target: node
                        .attr("Target")
                        .ok_or_else(|| {
                            SlidesError::new(
                                SlidesErrorKind::Malformed,
                                "Relationship has no Target",
                            )
                        })?
                        .into(),
                    kind: node.attr("Type").unwrap_or("").into(),
                    external: node.attr("TargetMode") == Some("External"),
                },
            )
            .is_some()
        {
            return Err(SlidesError::new(
                SlidesErrorKind::Malformed,
                "Duplicate relationship id",
            ));
        }
    }
    Ok(result)
}

fn related_part(package: &Package, part: &str, kind: &str) -> Result<Option<String>, SlidesError> {
    relationships(package, part)?
        .values()
        .find(|rel| !rel.external && rel.kind.ends_with(kind))
        .map(|rel| xml::resolve_part(part, &rel.target))
        .transpose()
}

fn read_layouts(package: &Package) -> Vec<SlidesLayoutInfo> {
    let mut layouts: Vec<SlidesLayoutInfo> = package
        .part_names()
        .filter(|name| name.starts_with("ppt/slideLayouts/") && name.ends_with(".xml"))
        .map(|part| {
            let root = package.xml(part).ok().and_then(|xml| xml::parse(xml).ok());
            let placeholders = root
                .as_ref()
                .and_then(|root| root.first("spTree"))
                .map(|tree| {
                    tree.children
                        .iter()
                        .filter(|node| node.name == "sp")
                        .filter_map(|shape| shape.child("nvSpPr")?.child("nvPr")?.child("ph"))
                        .map(placeholder_label)
                        .collect()
                })
                .unwrap_or_default();
            let name = root
                .as_ref()
                .and_then(|root| {
                    root.first("cSld")
                        .and_then(|node| node.attr("name"))
                        .map(str::to_string)
                })
                .unwrap_or_else(|| {
                    part.rsplit('/')
                        .next()
                        .unwrap_or(part)
                        .trim_end_matches(".xml")
                        .into()
                });
            SlidesLayoutInfo {
                part: part.into(),
                name,
                placeholders,
            }
        })
        .collect();
    layouts.sort_by(|a, b| a.part.cmp(&b.part));
    layouts
}

fn read_slide(
    package: &Package,
    part: &str,
    id: &str,
    styles: &mut inherit::TextStyles,
    artwork: &mut artwork::Artwork,
    preview_budget: &mut ReadBudget,
    notes_creation_refusal: Option<&str>,
) -> Result<Slide, SlidesError> {
    let root = xml::parse(package.xml(part)?)?;
    let layout_part = related_part(package, part, "/slideLayout")?;
    let styles = styles.slide(package, layout_part.as_deref())?;
    let rels = relationships(package, part)?;
    let tree = root
        .first("spTree")
        .ok_or_else(|| SlidesError::new(SlidesErrorKind::Malformed, "Slide has no shape tree"))?;
    let source = ShapeSource {
        package,
        part,
        rels: &rels,
        styles: &styles,
        palette: styles.palette(&root),
        artwork: None,
        member: false,
        chart: false,
    };
    let mut shapes = Vec::new();
    let mut seen = BTreeSet::new();
    for node in &tree.children {
        if matches!(node.name.as_str(), "nvGrpSpPr" | "grpSpPr" | "extLst") {
            continue;
        }
        if shapes.len() >= MAX_SHAPES_PER_SLIDE {
            return Err(SlidesError::new(
                SlidesErrorKind::LimitExceeded,
                format!("Slide exceeds the {MAX_SHAPES_PER_SLIDE} shape limit"),
            ));
        }
        let shape = read_shape(&source, node, preview_budget)?;
        if !seen.insert(shape.anchor.shape_id.clone()) {
            return Err(SlidesError::new(
                SlidesErrorKind::Malformed,
                "Duplicate shape id on slide",
            ));
        }
        shapes.push(shape);
    }
    let notes_part = related_part(package, part, "/notesSlide")?;
    let notes_root = notes_part
        .as_deref()
        .map(|part| {
            package
                .xml(part)
                .map_err(SlidesError::from)
                .and_then(xml::parse)
        })
        .transpose()?;
    let notes_refusal = match &notes_root {
        Some(root) => operations::rewritable_notes_body(root).err(),
        None => notes_creation_refusal,
    };
    let (background_fill, warnings) =
        artwork.background(package, &styles, (part, &root), preview_budget);
    let artwork_parts = artwork.slide_parts(package, &styles, &root, preview_budget);
    let title = slide_title(&shapes, id);
    Ok(Slide {
        part: part.into(),
        id: id.into(),
        title,
        layout_part,
        notes_part,
        notes: notes_root.as_ref().map(notes_text).unwrap_or_default(),
        notes_editable: notes_refusal.is_none(),
        background: match background_fill.kind {
            SlideBackgroundKind::Solid => background_fill.color.clone(),
            _ => None,
        }
        .unwrap_or_else(|| "#ffffff".into()),
        background_fill,
        artwork_parts,
        shapes,
        // `CommentReader::slide` reads them once the slide's objects are known.
        comments: Vec::new(),
        warnings,
    })
}

/// What reading one object needs from the part it sits in.
#[derive(Clone, Copy)]
struct ShapeSource<'a> {
    package: &'a Package,
    part: &'a str,
    rels: &'a BTreeMap<String, Relationship>,
    styles: &'a inherit::SlideStyles<'a>,
    palette: colour::Palette<'a>,
    /// `None` on a slide; for layout or master artwork, which is read-only,
    /// the part's kind as warnings name it.
    artwork: Option<&'static str>,
    /// The object is a group's member (`SlideShape::members`): read-only,
    /// placed by its own transform alone, and neither listed nor searched
    /// on its own.
    member: bool,
    /// The object is inside a chart (`charts`): a custom outline is drawn
    /// (`paths`) instead of retained.
    chart: bool,
}

impl ShapeSource<'_> {
    /// No operation edits objects read from here: layout or master artwork,
    /// or a group's members.
    fn read_only(&self) -> bool {
        self.artwork.is_some() || self.member
    }
}

/// A placeholder's `type:idx` label, with the schema defaults `obj` and `0`.
fn placeholder_label(ph: &xml::Element) -> String {
    format!(
        "{}:{}",
        ph.attr("type").unwrap_or("obj"),
        ph.attr("idx").unwrap_or("0")
    )
}

/// One object of a slide's, layout's or master's shape tree.
fn read_shape(
    source: &ShapeSource,
    node: &Element,
    preview_budget: &mut ReadBudget,
) -> Result<SlideShape, SlidesError> {
    let (package, part, rels) = (source.package, source.part, source.rels);
    let identity = node.first("cNvPr").ok_or_else(|| {
        SlidesError::new(
            SlidesErrorKind::Malformed,
            "Slide object has no stable identity",
        )
    })?;
    let shape_id = identity
        .attr("id")
        .ok_or_else(|| SlidesError::new(SlidesErrorKind::Malformed, "Slide object has no id"))?
        .to_string();
    let name = identity.attr("name").unwrap_or("Object");
    let placeholder_node = node.first("ph");
    let placeholder = placeholder_node.map(placeholder_label);
    let shape_styles = source.styles.shape(node);
    let mut warnings = Vec::new();
    // The object's own transform must be readable. An inherited one that
    // is not drops the box with a warning: the slide itself is intact.
    let (transform, rect, geometry_source) = match operations::own_transform(node) {
        Some(own) => (
            Some(own),
            Some(read_rect(own)?),
            Some(SlideGeometrySource::Explicit),
        ),
        // A member is placed by its own transform alone: a layout or master
        // box is a place on the slide, not in the group's child space.
        None if source.member => (None, None, None),
        None => match shape_styles.inherited_transform() {
            Some((transform, geometry)) => match read_rect(transform) {
                Ok(rect) => (Some(transform), Some(rect), Some(geometry)),
                Err(error) => {
                    warnings.push(format!(
                        "The {} placeholder's transform could not be read ({})",
                        geometry.part_kind(),
                        error.message
                    ));
                    (None, None, None)
                }
            },
            None => (None, None, None),
        },
    };
    let flipped = |key| transform.is_some_and(|transform| xsd_true(transform.attr(key)));
    let geometry_refusal = operations::geometry_refusal(node, geometry_source);
    let mut opaque_kind = inventory::classify(node);
    // Why text colours, the object's own and its table cells', were not
    // resolved: one warning names them all.
    let mut unresolved_colours = BTreeSet::new();
    // A table the reader maps onto its grid is previewed; one it cannot
    // stays a retained table, with the reason.
    let table = match opaque_kind {
        Some(SlidesOpaqueKind::Table) if node.name == "graphicFrame" => {
            match tables::read_table(source, node, name, &mut unresolved_colours) {
                Ok((table, table_warnings)) => {
                    opaque_kind = None;
                    warnings.extend(table_warnings);
                    Some(table)
                }
                Err(reason) => {
                    warnings.push(format!("'{name}' is not previewed as a table: {reason}"));
                    None
                }
            }
        }
        _ => None,
    };
    // A group whose tags part holds chart data is a chart: its members,
    // the shapes drawing it, are read as a chart's.
    let chart_tag = (node.name == "grpSp")
        .then(|| {
            charts::read_tag(
                source.package,
                source.part,
                source.rels,
                node,
                &mut preview_budget.chart_tags,
            )
        })
        .flatten();
    let chart_data = match chart_tag.map(|tag| tag.spec) {
        Some(Ok(spec)) => Some(spec),
        Some(Err(reason)) => {
            warnings.push(format!(
                "'{name}' holds GlassSlides chart data that is not read: {reason}; it previews as a group"
            ));
            None
        }
        None => None,
    };
    // A group the reader can place member by member is drawn; one it
    // cannot stays a retained group, with the reason.
    let mut members = Vec::new();
    let mut chart = None;
    if opaque_kind == Some(SlidesOpaqueKind::Group) && node.name == "grpSp" {
        let group_source = ShapeSource {
            chart: source.chart || chart_data.is_some(),
            ..*source
        };
        match groups::read_members(&group_source, node, preview_budget) {
            Ok(read) => {
                opaque_kind = None;
                members = read;
                chart = chart_data;
                // Members are not listed on their own, so the outermost
                // group carries their warnings, each once, naming its member.
                if !source.member {
                    groups::collect_warnings(&members, &mut warnings);
                }
            }
            Err(reason) => warnings.push(format!(
                "'{name}' is not previewed as a {}: {reason}",
                if chart_data.is_some() {
                    "chart"
                } else {
                    "group"
                }
            )),
        }
    }
    // Inside a chart, a custom outline is drawn; elsewhere it is retained.
    let path = match opaque_kind {
        Some(SlidesOpaqueKind::CustomGeometry) if source.chart && node.name == "sp" => {
            match paths::read(node, &source.palette) {
                Ok(path) => {
                    opaque_kind = None;
                    Some(path)
                }
                Err(reason) => {
                    warnings.push(format!(
                        "'{name}' is not drawn: its custom outline {reason}"
                    ));
                    None
                }
            }
        }
        _ => None,
    };
    let paragraphs = read_paragraphs(
        node,
        &shape_styles,
        (&source.palette, rels),
        &mut unresolved_colours,
    );
    let text_body = node.child("txBody").map(|_| read_text_body(&shape_styles));
    if text_body
        .as_ref()
        .is_some_and(|body| !body.horizontal_single_column)
    {
        warnings.push("Vertical or multi-column text previews horizontally in one column; its fit is not measured".into());
    }
    let has_fields = node.first("fld").is_some();
    let has_links = paragraphs
        .iter()
        .flat_map(|p| &p.runs)
        .any(|run| run.hyperlink.is_some());
    // A picture carrying media keeps its poster image as the preview.
    let preview_image = if node.name == "pic"
        && matches!(
            opaque_kind,
            None | Some(SlidesOpaqueKind::Video | SlidesOpaqueKind::Audio)
        ) {
        read_image(package, part, node, rels, &mut warnings, preview_budget)?
    } else {
        None
    };
    if node.name == "pic" && opaque_kind.is_none() && preview_image.is_none() {
        opaque_kind = Some(SlidesOpaqueKind::Image);
    }
    let image_data_url = preview_image.and_then(|image| image.data_url);
    let kind = match opaque_kind {
        Some(opaque) => {
            warnings.push(match source.artwork {
                None => opaque.warning(&node.qualified),
                Some(artwork) => format!(
                    "{} '{name}' in the {artwork} artwork is retained and not drawn",
                    opaque.label(&node.qualified)
                ),
            });
            "retained_opaque"
        }
        None if node.name == "pic" => "image",
        None if table.is_some() => "table",
        None if chart.is_some() => "chart",
        None if node.name == "grpSp" => "group",
        None if node.child("txBody").is_some() => "text",
        None => "shape",
    }
    .to_string();
    // Search reads a retained object's; artwork is not searched. A readable
    // table's is only its read-only overview: search and edits read its
    // cells in full, so its cut is not a search limit, and a warning that
    // tracked its length would change when one cell's edit crossed the cap.
    let retained_text = if let Some(chart) = chart.as_ref().filter(|_| !source.read_only()) {
        let (text, cut) = chart.searchable_text();
        if cut {
            warnings.push(format!(
                "Only the first {MAX_RETAINED_TEXT_CHARS} characters of the title, series names and categories of '{name}' are searchable"
            ));
        }
        text
    } else if !source.read_only()
        && (opaque_kind.is_some() || table.is_some() || kind == "group")
        && node.child("txBody").is_none()
    {
        let (text, cut) = inventory::retained_text(node);
        if cut && table.is_none() {
            warnings.push(format!(
                "Only the first {MAX_RETAINED_TEXT_CHARS} characters of the text in '{name}' are searchable"
            ));
        }
        text
    } else {
        String::new()
    };
    if rect.is_none() {
        warnings.push(
            "Object has no resolved geometry; open the original application for its placement"
                .into(),
        );
    } else if let Some(reason) = geometry_refusal.filter(|_| !source.read_only()) {
        warnings.push(reason.into());
    }
    // Only a text body's fields and links stop `set_text`; a member's
    // text is read-only anyway.
    let own_text = node.child("txBody").is_some();
    match source.artwork {
        None if !source.member && own_text && (has_fields || has_links) => warnings.push(
            "Text with fields or hyperlinks is retained; whole-shape text edits are unavailable"
                .into(),
        ),
        Some(artwork) if has_fields => warnings.push(format!(
            "'{name}' in the {artwork} artwork shows its fields' stored text, such as a slide number from when the deck was saved"
        )),
        _ => {}
    }
    let properties = node.child("spPr");
    if let Some(artwork) = source.artwork {
        if properties.is_some_and(|properties| {
            properties
                .child("effectLst")
                .is_some_and(|effects| !effects.children.is_empty())
                || properties.child("effectDag").is_some()
        }) {
            warnings.push(format!(
                "'{name}' in the {artwork} artwork has effects, such as a shadow or glow, that the preview does not draw"
            ));
        }
    }
    let fill = read_fill(source, node, name, &mut warnings);
    if !unresolved_colours.is_empty() {
        warnings.push(text_colour_warning(name, &unresolved_colours));
    }
    let media_part = node
        .first("blip")
        .and_then(|node| node.attr("r:embed"))
        .and_then(|id| rels.get(id))
        .filter(|rel| !rel.external)
        .map(|rel| xml::resolve_part(part, &rel.target))
        .transpose()?;
    Ok(SlideShape {
        anchor: SlidesAnchor {
            part: part.into(),
            shape_id,
        },
        name: name.into(),
        editable_text: !source.read_only() && kind == "text" && !has_fields && !has_links,
        kind,
        opaque_kind,
        rect,
        geometry_source,
        flip_h: flipped("flipH"),
        flip_v: flipped("flipV"),
        geometry_editable: !source.read_only() && geometry_refusal.is_none(),
        geometry: if path.is_some() {
            "custom".into()
        } else {
            inventory::preset_geometry(node).into()
        },
        fill,
        text_body,
        paragraphs,
        table,
        members,
        chart,
        path,
        retained_text,
        image_data_url,
        media_part,
        placeholder,
        warnings,
    })
}

/// An object's solid fill as `#RRGGBB`: its own `solidFill`, else, for a
/// shape with no fill of its own, the theme fill its shape style's
/// `fillRef` names, in the reference's colour. A fill that is not a solid
/// colour this resolves is `None`; one from the shape style warns, as does
/// an own solid fill that does not resolve.
fn read_fill(
    source: &ShapeSource,
    node: &Element,
    name: &str,
    warnings: &mut Vec<String>,
) -> Option<String> {
    if let Some(fill) = node.child("spPr").and_then(artwork::first_fill) {
        if fill.name != "solidFill" {
            return None;
        }
        return source
            .palette
            .fill_colour(fill)
            .map_err(|reason| warnings.push(format!("{name}'s fill is not drawn ({reason})")))
            .ok();
    }
    let reference = node
        .child("style")
        .and_then(|style| style.child("fillRef"))
        .filter(|_| node.name == "sp")?;
    let palette = source.palette.with_placeholder(reference.children.first());
    let resolved = artwork::style_fill(source.styles, reference).and_then(|fill| {
        match fill.map(|fill| (fill.name.as_str(), fill)) {
            None | Some(("noFill", _)) => Ok(None),
            Some(("solidFill", fill)) => palette.fill_colour(fill).map(Some),
            Some(("gradFill", _)) => {
                Err("its shape style names a gradient, which only backgrounds draw".into())
            }
            Some(_) => Err("its shape style names a picture, pattern or group fill".into()),
        }
    });
    resolved
        .map_err(|reason| {
            warnings.push(format!(
                "{name}'s fill from its shape style is not drawn ({reason})"
            ))
        })
        .ok()
        .flatten()
}

/// A slide's title: its title placeholder's text, else the first text on
/// it, else "Slide" and its id.
fn slide_title(shapes: &[SlideShape], id: &str) -> String {
    shapes
        .iter()
        .find(|shape| {
            shape
                .placeholder
                .as_deref()
                .is_some_and(|ph| ph.starts_with("title:") || ph.starts_with("ctrTitle:"))
        })
        .or_else(|| shapes.iter().find(|shape| !shape.text().is_empty()))
        .map(SlideShape::text)
        .unwrap_or_else(|| format!("Slide {id}"))
}

/// What reading one deck may still spend on its preview: embedded-image
/// bytes and decoded pixels (`IMAGE_PREVIEW_BUDGET_BYTES`,
/// `IMAGE_PREVIEW_BUDGET_PIXELS`), and group members read to draw groups,
/// on slides and in artwork (`MAX_DECK_SHAPES`). Past it, media stays
/// retained and a group stays one retained box, each with a warning; the
/// open never fails for it.
#[derive(Debug)]
struct ReadBudget {
    image_bytes: usize,
    image_pixels: u64,
    group_members: usize,
    /// Not spent but kept for the same open: the tags parts read for chart
    /// data (`charts::read_tag`), so each is scanned once and backs one
    /// group at most.
    chart_tags: charts::TagsRead,
}

impl ReadBudget {
    fn new() -> Self {
        Self {
            image_bytes: IMAGE_PREVIEW_BUDGET_BYTES,
            image_pixels: IMAGE_PREVIEW_BUDGET_PIXELS,
            group_members: MAX_DECK_SHAPES,
            chart_tags: BTreeMap::new(),
        }
    }
}

/// A supported image. Once the small eager cache is full, rendering reads
/// only the requested slide's media from the retained package.
struct PreviewImage {
    data_url: Option<String>,
}

fn read_image(
    package: &Package,
    part: &str,
    node: &Element,
    rels: &BTreeMap<String, Relationship>,
    warnings: &mut Vec<String>,
    preview_budget: &mut ReadBudget,
) -> Result<Option<PreviewImage>, SlidesError> {
    let Some(rel) = node
        .first("blip")
        .and_then(|node| node.attr("r:embed"))
        .and_then(|id| rels.get(id))
    else {
        return Ok(None);
    };
    if rel.external {
        return Ok(None);
    }
    let image_part = xml::resolve_part(part, &rel.target)?;
    let Some(bytes) = package.part(&image_part) else {
        return Err(SlidesError::new(
            SlidesErrorKind::Malformed,
            "Slide image relationship points to a missing part",
        ));
    };
    let mime = if bytes.starts_with(b"\x89PNG\r\n\x1a\n") {
        "image/png"
    } else if bytes.starts_with(&[0xff, 0xd8, 0xff]) {
        "image/jpeg"
    } else {
        warnings.push("Image format is retained but is unavailable in the preview".into());
        return Ok(None);
    };
    if bytes.len() > MAX_IMAGE_PREVIEW_BYTES {
        warnings.push(format!(
            "Image exceeds the {} MiB preview limit; original is retained",
            MAX_IMAGE_PREVIEW_BYTES / MIB
        ));
        return Ok(None);
    }
    let dimensions = image::ImageReader::new(std::io::Cursor::new(bytes))
        .with_guessed_format()
        .map_err(|error| SlidesError::new(SlidesErrorKind::Malformed, error.to_string()))
        .and_then(|reader| {
            reader
                .into_dimensions()
                .map_err(|error| SlidesError::new(SlidesErrorKind::Malformed, error.to_string()))
        });
    let Ok((width, height)) = dimensions else {
        warnings.push("Image header could not be decoded; original is retained".into());
        return Ok(None);
    };
    let pixels = u64::from(width) * u64::from(height);
    if width == 0
        || height == 0
        || width > MAX_IMAGE_PREVIEW_EDGE_PIXELS
        || height > MAX_IMAGE_PREVIEW_EDGE_PIXELS
        || pixels > MAX_IMAGE_PREVIEW_PIXELS
    {
        warnings.push(format!(
            "Image exceeds the {MAX_IMAGE_PREVIEW_EDGE_PIXELS}px edge or {MAX_IMAGE_PREVIEW_PIXELS}-pixel preview limit; original is retained"
        ));
        return Ok(None);
    }
    if node.first("srcRect").is_some() {
        warnings.push("Picture crop is retained; preview shows the complete image".into());
    }
    if bytes.len() > preview_budget.image_bytes || pixels > preview_budget.image_pixels {
        return Ok(Some(PreviewImage { data_url: None }));
    }
    preview_budget.image_bytes -= bytes.len();
    preview_budget.image_pixels -= pixels;
    Ok(Some(PreviewImage {
        data_url: Some(format!("data:{mime};base64,{}", BASE64.encode(bytes))),
    }))
}

/// The paragraphs of `node`'s text body. Why each colour that could not be
/// resolved was not goes into `unresolved_colours`, once.
fn read_paragraphs(
    node: &Element,
    styles: &inherit::ShapeStyles,
    (palette, rels): (&colour::Palette, &BTreeMap<String, Relationship>),
    unresolved_colours: &mut BTreeSet<String>,
) -> Vec<SlideParagraph> {
    let Some(body) = node.child("txBody") else {
        return Vec::new();
    };
    let mut numbering = Numbering::default();
    body.children
        .iter()
        .filter(|node| node.name == "p")
        .map(|paragraph| {
            let style = styles.paragraph(paragraph);
            let mut runs = Vec::new();
            for run in &paragraph.children {
                if !matches!(run.name.as_str(), "r" | "fld" | "br") {
                    continue;
                }
                // A line break ends the run before it. One that opens the
                // paragraph becomes a run of its own, with its own size.
                if run.name == "br" {
                    if let Some(last) = runs.last_mut() {
                        let last: &mut SlideTextRun = last;
                        last.text.push('\n');
                        continue;
                    }
                }
                let properties = run.child("rPr");
                let (size, size_source) = style.size(properties);
                let hyperlink = properties
                    .and_then(|node| node.first("hlinkClick"))
                    .and_then(|node| node.attr("r:id"))
                    .and_then(|id| rels.get(id))
                    .map(|rel| rel.target.clone());
                let source_family = style.typeface(properties);
                let (color, color_source) =
                    resolved_colour(style.color(properties, palette), unresolved_colours);
                let italic = xsd_true(style.attr(properties, "i"));
                let family = fonts::preview_family(&source_family).0;
                let face = fonts::face(family, xsd_true(style.attr(properties, "b")), italic);
                runs.push(SlideTextRun {
                    text: if run.name == "br" {
                        "\n".into()
                    } else {
                        run.descendants("t")
                            .map(|node| node.text.as_str())
                            .collect()
                    },
                    family: family.into(),
                    source_family,
                    size,
                    size_source,
                    weight: face.weight,
                    italic,
                    color,
                    color_source,
                    letter_spacing: style
                        .attr(properties, "spc")
                        .and_then(|v| v.parse::<f64>().ok())
                        .unwrap_or(0.0)
                        / 100.0,
                    word_spacing: 0.0,
                    line_height: size * DEFAULT_LINE_HEIGHT_FACTOR,
                    hyperlink,
                });
            }
            let points = |key| {
                style
                    .attr_of_paragraph(key)
                    .and_then(|value| emu(Some(value)).ok())
                    .unwrap_or(0.0)
            };
            let mark = style.mark();
            let mark_text = if has_text(&runs) {
                numbering.mark_text(style.level(), mark)
            } else {
                None
            };
            SlideParagraph {
                alignment: style.alignment().into(),
                margin_left: points("marL"),
                indent: points("indent"),
                end_size: style.size(paragraph.child("endParaRPr")).0,
                bulleted: mark.is_some(),
                mark: mark_text.zip(runs.first()).and_then(|(text, first)| {
                    mark_run(&style, text, first, (palette, &mut *unresolved_colours))
                }),
                line_spacing: style.spacing("lnSpc").unwrap_or_else(SlideSpacing::single),
                space_before: style.spacing("spcBef").unwrap_or_default(),
                space_after: style.spacing("spcAft").unwrap_or_default(),
                runs,
            }
        })
        .collect()
}

/// Some run holds text other than line breaks.
fn has_text(runs: &[SlideTextRun]) -> bool {
    runs.iter()
        .any(|run| !run.text.trim_matches('\n').is_empty())
}

/// The mark as a run: `text` in the bullet's typeface, size and colour,
/// each following the paragraph's first run unless the bullet sets it. A
/// symbol font's characters become their Unicode equivalents; `None` when
/// one has none the preview can draw.
fn mark_run(
    style: &inherit::ParagraphStyle,
    text: String,
    first: &SlideTextRun,
    (palette, unresolved_colours): (&colour::Palette, &mut BTreeSet<String>),
) -> Option<SlideTextRun> {
    let typeface = style.mark_typeface();
    let (text, family, face) = match &typeface {
        Some((typeface, symbol_charset)) => {
            let family = fonts::preview_family(typeface).0;
            (
                fonts::mark_characters(typeface, *symbol_charset, text)?,
                family,
                fonts::face(family, false, false),
            )
        }
        None => (text, first.family.as_str(), fonts::run_face(first)),
    };
    let (size, size_source) = style
        .mark_size(first.size)
        .unwrap_or((first.size, first.size_source));
    let (color, color_source) = match style.mark_color() {
        Some(bullet) => resolved_colour(
            palette
                .fill_colour(bullet)
                .map(|colour| Some((colour, SlideTextColorSource::Bullet))),
            unresolved_colours,
        ),
        None => (first.color.clone(), first.color_source),
    };
    Some(SlideTextRun {
        text,
        family: family.into(),
        source_family: typeface
            .map(|(typeface, _)| typeface)
            .unwrap_or_else(|| first.source_family.clone()),
        size,
        size_source,
        weight: face.weight,
        italic: face.italic,
        color,
        color_source,
        letter_spacing: 0.0,
        word_spacing: 0.0,
        line_height: size * DEFAULT_LINE_HEIGHT_FACTOR,
        hyperlink: None,
    })
}

/// Automatic numbering across one text body. Each outline level runs one
/// sequence: a paragraph numbered with the same scheme and start as the
/// previous one at its level continues it, and any other mark, or none,
/// ends it. A paragraph ends the sequences of deeper levels; deeper
/// paragraphs do not interrupt a shallower sequence, and paragraphs without
/// text neither count nor interrupt.
#[derive(Default)]
struct Numbering {
    /// Per level: the scheme, the start, and the last number given.
    sequences: BTreeMap<u8, (String, u32, u32)>,
}

impl Numbering {
    /// The text a paragraph with text at `level` shows before its first
    /// line: the bullet character or the next number; `None` for no mark,
    /// a picture bullet, a scheme the preview cannot write, or a mark over
    /// `MAX_MARK_CHARS`.
    fn mark_text(&mut self, level: u8, mark: Option<&Element>) -> Option<String> {
        self.sequences.retain(|deeper, _| *deeper <= level);
        let Some(mark) = mark.filter(|mark| mark.name == "buAutoNum") else {
            self.sequences.remove(&level);
            return mark
                .filter(|mark| mark.name == "buChar")
                .map(|mark| mark.attr("char").unwrap_or_default())
                .filter(|text| within_mark_chars(text))
                .map(str::to_owned);
        };
        let scheme = mark.attr("type").unwrap_or_default();
        let start = mark
            .attr("startAt")
            .and_then(|value| value.parse::<u32>().ok())
            .filter(|start| *start >= 1)
            .unwrap_or(1);
        let number = match self.sequences.get(&level) {
            Some((last_scheme, last_start, last))
                if last_scheme == scheme && *last_start == start =>
            {
                last.saturating_add(1)
            }
            _ => start,
        };
        self.sequences
            .insert(level, (scheme.to_owned(), start, number));
        Some(number)
            .filter(|number| *number <= MAX_AUTONUMBER)
            .and_then(|number| autonumber(scheme, number))
            .filter(|text| within_mark_chars(text))
    }
}

/// `text` has at most `MAX_MARK_CHARS` characters; reads no further.
fn within_mark_chars(text: &str) -> bool {
    text.chars().nth(MAX_MARK_CHARS).is_none()
}

/// Writes a number's digits or letters, before its punctuation.
type NumberWriter = fn(u32) -> String;

/// `number` written in an automatic numbering scheme: arabic, alphabetic
/// (a to z, then aa, bb) or roman, plain or with a period, a closing
/// parenthesis or both. `None` for every other scheme.
fn autonumber(scheme: &str, number: u32) -> Option<String> {
    let writers: [(&str, NumberWriter); 5] = [
        ("arabic", |number| number.to_string()),
        ("alphaLc", |number| alphabetic(number).to_lowercase()),
        ("alphaUc", alphabetic),
        ("romanLc", |number| roman(number).to_lowercase()),
        ("romanUc", roman),
    ];
    let (digits, punctuation) = writers.iter().find_map(|(prefix, write)| {
        scheme
            .strip_prefix(prefix)
            .map(|punctuation| (write(number), punctuation))
    })?;
    match punctuation {
        "Plain" => Some(digits),
        "Period" => Some(format!("{digits}.")),
        "ParenR" => Some(format!("{digits})")),
        "ParenBoth" => Some(format!("({digits})")),
        _ => None,
    }
}

/// A, B, ... Z, AA, BB, ...
fn alphabetic(number: u32) -> String {
    let index = number.saturating_sub(1);
    let letter = char::from(b'A' + (index % 26) as u8);
    std::iter::repeat_n(letter, (index / 26 + 1) as usize).collect()
}

fn roman(mut number: u32) -> String {
    const NUMERALS: [(u32, &str); 13] = [
        (1000, "M"),
        (900, "CM"),
        (500, "D"),
        (400, "CD"),
        (100, "C"),
        (90, "XC"),
        (50, "L"),
        (40, "XL"),
        (10, "X"),
        (9, "IX"),
        (5, "V"),
        (4, "IV"),
        (1, "I"),
    ];
    let mut text = String::new();
    for (value, numeral) in NUMERALS {
        while number >= value {
            text.push_str(numeral);
            number -= value;
        }
    }
    text
}

/// A percentage attribute (`ST_*Percent`) in percent: thousandths of a
/// percent ("62500") or a percentage ("62.5%"). `None` when it is missing,
/// malformed, or negative. Values past the schema's range read as the deck
/// states them, as sizes do.
fn percent(value: Option<&str>) -> Option<f64> {
    let value = value?;
    let percent = match value.strip_suffix('%') {
        Some(percent) => percent.parse::<f64>().ok()?,
        None => value.parse::<f64>().ok()? / 1000.0,
    };
    Some(percent).filter(|percent| percent.is_finite() && *percent >= 0.0)
}

fn read_text_body(styles: &inherit::ShapeStyles) -> SlideTextBody {
    let inset = |key, default_emu: f64| {
        styles
            .body_attr(key)
            .and_then(|value| emu(Some(value)).ok())
            .unwrap_or(default_emu / 12700.0)
    };
    let autofit = styles.autofit();
    let shrink = autofit.filter(|node| node.name == "normAutofit");
    SlideTextBody {
        left_inset: inset("lIns", 91_440.0),
        top_inset: inset("tIns", 45_720.0),
        right_inset: inset("rIns", 91_440.0),
        bottom_inset: inset("bIns", 45_720.0),
        anchor: match styles.body_attr("anchor") {
            Some("ctr") => SlideTextAnchor::Middle,
            Some("b") => SlideTextAnchor::Bottom,
            _ => SlideTextAnchor::Top,
        },
        wrap: styles.body_attr("wrap") != Some("none"),
        horizontal_single_column: matches!(styles.body_attr("vert"), None | Some("horz"))
            && styles
                .body_attr("numCol")
                .is_none_or(|columns| columns.parse::<u32>() == Ok(1)),
        autofit: match autofit.map(|node| node.name.as_str()) {
            Some("normAutofit") => SlideTextAutofit::ShrinkText,
            Some("spAutoFit") => SlideTextAutofit::ResizeShape,
            _ => SlideTextAutofit::None,
        },
        font_scale: shrink
            .and_then(|node| percent(node.attr("fontScale")))
            .filter(|scale| *scale > 0.0)
            .unwrap_or(100.0),
        line_spacing_reduction: shrink
            .and_then(|node| percent(node.attr("lnSpcReduction")))
            .unwrap_or(0.0),
    }
}

/// An `xsd:boolean` attribute that is set; the schema allows both spellings.
fn xsd_true(value: Option<&str>) -> bool {
    matches!(value, Some("1" | "true"))
}

/// The paragraphs of a notes part's body placeholders, in order: the text a
/// slide's `notes` reads and `replace_notes_text` searches.
fn notes_paragraphs(root: &Element) -> Vec<&Element> {
    root.descendants("sp")
        .filter(|shape| shape.first("ph").and_then(|node| node.attr("type")) == Some("body"))
        .flat_map(|shape| shape.descendants("p"))
        .collect()
}

fn notes_text(root: &Element) -> String {
    notes_paragraphs(root)
        .into_iter()
        .map(|paragraph| {
            paragraph
                .descendants("t")
                .map(|node| node.text.as_str())
                .collect::<String>()
        })
        .collect::<Vec<_>>()
        .join("\n")
}

fn read_rect(node: &Element) -> Result<SlideRect, SlidesError> {
    let offset = node.child("off").ok_or_else(|| {
        SlidesError::new(SlidesErrorKind::Malformed, "Object transform has no offset")
    })?;
    let extent = node.child("ext").ok_or_else(|| {
        SlidesError::new(SlidesErrorKind::Malformed, "Object transform has no extent")
    })?;
    let rect = SlideRect {
        x: emu(offset.attr("x"))?,
        y: emu(offset.attr("y"))?,
        width: emu(extent.attr("cx"))?,
        height: emu(extent.attr("cy"))?,
        rotation: node
            .attr("rot")
            .and_then(|value| value.parse::<f64>().ok())
            .filter(|value| value.is_finite())
            .unwrap_or(0.0)
            / 60_000.0,
    };
    if rect.width < 0.0 || rect.height < 0.0 {
        return Err(SlidesError::new(
            SlidesErrorKind::Malformed,
            "Invalid negative object extent",
        ));
    }
    Ok(rect)
}

fn emu(value: Option<&str>) -> Result<f64, SlidesError> {
    value
        .and_then(|value| value.parse::<i64>().ok())
        .filter(|value| value.abs() <= MAX_COORDINATE_EMU)
        .map(|value| value as f64 / 12700.0)
        .ok_or_else(|| {
            SlidesError::new(
                SlidesErrorKind::Malformed,
                format!("Slide geometry is missing or beyond ±{MAX_COORDINATE_EMU} EMU"),
            )
        })
}

/// A run's or mark's colour and its source: `UNRESOLVED_TEXT_COLOR` and
/// `unresolved` when no level sets one or it could not be resolved, whose
/// reason goes into `unresolved_colours`.
fn resolved_colour(
    resolved: Result<Option<(String, SlideTextColorSource)>, String>,
    unresolved_colours: &mut BTreeSet<String>,
) -> (String, SlideTextColorSource) {
    match resolved {
        Ok(Some(resolved)) => resolved,
        Ok(None) => (
            UNRESOLVED_TEXT_COLOR.into(),
            SlideTextColorSource::Unresolved,
        ),
        Err(reason) => {
            unresolved_colours.insert(reason);
            (
                UNRESOLVED_TEXT_COLOR.into(),
                SlideTextColorSource::Unresolved,
            )
        }
    }
}

/// The warning naming why some of `name`'s text colours were not resolved,
/// last among its warnings.
fn text_colour_warning(name: &str, reasons: &BTreeSet<String>) -> String {
    format!(
        "'{name}' {TEXT_COLOUR_WARNING} ({}); it previews in {UNRESOLVED_TEXT_COLOR}",
        reasons.iter().cloned().collect::<Vec<_>>().join("; ")
    )
}

const TEXT_COLOUR_WARNING: &str = "has text whose colour the preview does not resolve";

fn is_text_colour_warning(warning: &str) -> bool {
    warning.contains(TEXT_COLOUR_WARNING)
}

/// `expected` given `after`'s warning naming unresolved text colours in
/// place of its own. That warning follows the text, so an edit that
/// verifies the text it writes may remove, change or add it.
pub(crate) fn follow_text_colour_warning(expected: &mut SlideShape, after: &SlideShape) {
    expected
        .warnings
        .retain(|warning| !is_text_colour_warning(warning));
    if let Some((at, warning)) = after
        .warnings
        .iter()
        .enumerate()
        .find(|(_, warning)| is_text_colour_warning(warning))
    {
        let at = at.min(expected.warnings.len());
        expected.warnings.insert(at, warning.clone());
    }
}
