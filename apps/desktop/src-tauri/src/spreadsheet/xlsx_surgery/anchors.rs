//! Worksheet anchor fidelity for zip surgery.
//!
//! Structural edits (insert/delete rows/cols) move cells. Every retained
//! anchor that names cells must move with them or be disclosed: leaving it
//! at its old coordinates while the export reports success is silent
//! corruption. [`ANCHOR_POLICIES`] is the ONE table that decides, per
//! worksheet element after `<sheetData>` and per worksheet relationship,
//! between four outcomes:
//!
//! - **Shifted:** remapped by splicing new coordinates into the original
//!   bytes, never by re-serializing: `<mergeCell ref>` (dropped when deleted
//!   or collapsed to one cell, `count` fixed, an emptied container dropped),
//!   `<conditionalFormatting sqref>` and `<dataValidation sqref>` whose
//!   formulas reference no cell (whole-row/column pieces included),
//!   `<hyperlink ref>`, and legacy notes (the comments part's
//!   `<comment ref>` together with its VML Note shape's `<x:Row>` and
//!   `<x:Column>`, plus `<x:Anchor>` when the shape has one).
//! - **Kept:** left at its original coordinates with a typed
//!   [`KeptAnchorWarning`]; surgery still publishes, and the export message
//!   and the agent's export result (`keptAnchors`) name it.
//! - **Blocked:** surgery refuses with [`AnchorRemapBlocked`], and the export
//!   falls back to a rebuild that waits for the user's consent and names
//!   what the rebuild loses.
//! - **Exempt:** nothing the move invalidates (no coordinates, view state
//!   such as `<dimension>` and sheet-view pane/selection, or a relationship
//!   whose worksheet element decides).
//!
//! Range semantics follow Excel, applied one structural step at a time in
//! ledger order (undone batches cancel out first): an insert at or above a
//! range shifts it, an insert strictly inside expands it, a delete shrinks
//! it, and a fully deleted range disappears; only a whole row/column band
//! stays whole.
//!
//! Anchors elsewhere that point INTO a moved sheet go stale too. Once any
//! sheet moved, every other retained sheet (modeled or ghost) has its rule,
//! extension, and hyperlink-location formulas, its table column formulas,
//! and the cell links of its controls and shapes checked (every sheet's
//! cell links are: a text box can sit still while the cell it shows moves),
//! and the workbook its defined names, pivot cache sources, and the series
//! of charts the model does not hold. Each check reads a part only when the
//! text names something it looks for. When no sheet moved, nothing here
//! reads or parses anything: tails and note parts stay byte-identical and
//! the export pays no extra cost.

use std::borrow::Cow;
use std::collections::{BTreeSet, HashMap, HashSet};
use std::ops::Range;

use quick_xml::events::{BytesStart, Event};
use quick_xml::Reader;

use super::{
    attribute_value, cell_reference, parse_relationship_targets, part_rels_name,
    resolve_part_relative_target, split_sheet_data, AxisMap, AxisStep, SheetMaps, SurgeryResult,
};
use crate::spreadsheet::a1::{column_label_one_based, parse_a1_range};
use crate::spreadsheet::xlsx_import::{
    formula_has_references, qualifier_sheets, walk_formula_references, AxisBand, FormulaReference,
};
use crate::storage::spreadsheet_model::SpreadsheetImportedChartOrigin;

use self::AnchorSource::{Element, Relationship};

const MAX_ROWS: i64 = 1_048_576;
const MAX_COLS: i64 = 16_384;
const NO_COORDINATES: &str = "carries no cell coordinates";
const ELEMENT_DECIDES: &str = "the worksheet element that uses it decides";
/// A UTF-8 byte-order mark; .NET writers (EPPlus, …) put one on VML parts.
const BOM: char = '\u{feff}';
/// The rule formulas of a conditional format, validation, or extension:
/// `<formula>`, `<formula1>`, `<formula2>`, and x14's `<xm:f>`.
pub(super) const RULE_FORMULAS: &[&[u8]] = &[b"formula", b"formula1", b"formula2", b"f"];

/// A splice: replace these bytes of the original with this text.
pub(super) type Edit = (Range<usize>, String);

// ── The policy table ───────────────────────────────────────────────

/// What surgery does with one kind of retained worksheet anchor once the
/// sheet's rows or columns moved.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum AnchorPolicy {
    /// Remapped in place, one structural step at a time.
    Shifted(ShiftedAnchor),
    /// Left at its original coordinates; the export names it.
    Kept(KeptAnchor),
    /// Surgery refuses; the export needs rebuild consent.
    Blocked(BlockedAnchor),
    /// Not invalidated by the move, for the named reason.
    Exempt(&'static str),
}

/// Where a policy row applies: a worksheet element by local name, or a
/// worksheet relationship by the last segment of its type.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum AnchorSource<'a> {
    Element(&'a str),
    Relationship(&'a str),
}

/// The anchors surgery moves.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ShiftedAnchor {
    MergedCells,
    ConditionalFormats,
    DataValidations,
    Hyperlinks,
    LegacyNotes,
}

/// A retained anchor surgery left at its original coordinates although the
/// rows or columns under it (or under what it points at) moved.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, serde::Serialize)]
#[serde(rename_all = "camelCase")]
pub enum KeptAnchor {
    /// A `<conditionalFormatting>` with a rule formula that references cells;
    /// the whole element (every rule sharing its sqref) stays together.
    ReferencingConditionalFormat,
    /// A `<dataValidation>` whose formula references cells.
    ReferencingDataValidation,
    /// A conditional-format, validation, or extension (x14 rule, sparkline)
    /// formula on a sheet that did not move, pointing into a moved sheet.
    MovedSheetReference,
    /// Ranges inside the worksheet `extLst`, and the base conditional
    /// formats and validations that pair with their x14 twins.
    ExtensionRanges,
    Sparklines,
    AutoFilter,
    SortState,
    ProtectedRanges,
    Scenarios,
    DataConsolidation,
    /// Custom views and named sheet views.
    CustomSheetViews,
    /// A defined name, print area, or print titles pointing at a moved sheet.
    DefinedName,
    /// A hyperlink whose `location` points into a moved sheet.
    HyperlinkLocation,
    /// Formula text in a part surgery could not read, naming a sheet that
    /// was renamed since import: it still names the old sheet.
    RenamedSheetReference,
    /// A reference to a sheet deleted since import that has no `#REF!` form
    /// (a pivot cache's source sheet, an end of a 3D span), or one in a part
    /// surgery could not read: it still names the deleted sheet.
    DeletedSheetReference,
    /// A model formula naming a sheet deleted since import whose name a
    /// sheet added later holds: it may mean either, so it stays as written.
    ReusedSheetName,
    /// Picture, shape, and embedded-object anchors.
    PictureOrShapeAnchors,
    /// A chart the model does not hold (3D, radar, bubble, stock, bar-of-pie,
    /// chartex, …): its anchor on a moved sheet, or its series ranges into
    /// one. The chart path moves the charts the model holds, except a range
    /// their spec does not model (an error bar's, a second category range).
    UnmodeledChart,
    /// A pivot table on a moved sheet.
    PivotTables,
    /// A pivot cache whose worksheet source (a range, or the defined name it
    /// uses) lies on a moved sheet.
    PivotCacheSource,
    QueryTables,
    XmlMappedCells,
    PageBreaks,
    IgnoredErrors,
    CellWatches,
    SmartTags,
    WebPublishItems,
    FormControls,
    /// A control's or shape's cell link naming cells that moved, on this
    /// sheet or another: a form control's `fmlaLink`/`fmlaRange`/`fmlaTxbx`
    /// (its `ctrlProp` part) or `<x:FmlaLink>`/`<x:FmlaRange>`/`<x:FmlaTxbx>`
    /// (its VML shape), an ActiveX control's `linkedCell`/`listFillRange`,
    /// or a DrawingML shape's `textlink`.
    CellLinks,
    ThreadedComments,
    /// Legacy notes that could not move together with their VML shapes.
    Notes,
    /// A worksheet element, or VML object type, the policy table does not
    /// name.
    UnrecognizedElement,
    /// A worksheet relationship type the policy table does not name.
    UnrecognizedRelationship,
}

impl KeptAnchor {
    /// Plain words for the export message.
    pub fn describe(self) -> &'static str {
        match self {
            Self::ReferencingConditionalFormat => {
                "conditional formatting whose rules reference cells"
            }
            Self::ReferencingDataValidation => "data validation whose formulas reference cells",
            Self::MovedSheetReference => "a rule or extension formula pointing into a moved sheet",
            Self::ExtensionRanges => "extension (x14) ranges and the rules paired with them",
            Self::Sparklines => "sparklines",
            Self::AutoFilter => "the AutoFilter range",
            Self::SortState => "the saved sort range",
            Self::ProtectedRanges => "protected ranges",
            Self::Scenarios => "scenario cells",
            Self::DataConsolidation => "data consolidation references",
            Self::CustomSheetViews => "custom views",
            Self::DefinedName => "a defined name, print area, or print titles",
            Self::HyperlinkLocation => "a hyperlink target inside the workbook",
            Self::RenamedSheetReference => "a reference that still names a renamed sheet",
            Self::DeletedSheetReference => "a reference that still names a deleted sheet",
            Self::ReusedSheetName => {
                "a formula naming a deleted sheet whose name a later sheet holds"
            }
            Self::PictureOrShapeAnchors => "picture, shape, or embedded-object positions",
            Self::UnmodeledChart => "a chart position or data range GlassWork does not model",
            Self::PivotTables => "pivot table positions",
            Self::PivotCacheSource => "a pivot table's source range",
            Self::QueryTables => "external data query ranges",
            Self::XmlMappedCells => "XML-mapped cells",
            Self::PageBreaks => "page breaks",
            Self::IgnoredErrors => "ignored-error ranges",
            Self::CellWatches => "watch-window cells",
            Self::SmartTags => "smart tags",
            Self::WebPublishItems => "web publish ranges",
            Self::FormControls => "form controls",
            Self::CellLinks => "a control or shape linked to moved cells",
            Self::ThreadedComments => "threaded comments and their notes",
            Self::Notes => "notes",
            Self::UnrecognizedElement => "an unrecognized worksheet element",
            Self::UnrecognizedRelationship => "an unrecognized related part",
        }
    }
}

/// One anchor surgery kept unshifted. Surgery still published; the export
/// receipt carries these and its message is derived from them.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash, serde::Serialize)]
#[serde(rename_all = "camelCase")]
pub struct KeptAnchorWarning {
    /// The sheet holding the anchor; for a workbook-level anchor (a defined
    /// name, pivot cache, or chart series), the moved sheet it points at.
    pub sheet: String,
    pub anchor: KeptAnchor,
    /// What stayed: the range, element, part, formula, or defined name.
    pub subject: String,
}

impl std::fmt::Display for KeptAnchorWarning {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(
            formatter,
            "{} on '{}' ({})",
            self.anchor.describe(),
            self.sheet,
            self.subject
        )
    }
}

/// Anchors surgery can neither move nor safely keep.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum BlockedAnchor {
    /// Excel tables: their ranges, headers, and structured references cannot
    /// be moved by splicing worksheet coordinates.
    TableParts,
    /// A range token surgery could not read, so it cannot know where it goes.
    UnparsedRange,
}

/// Surgery refused because rows or columns moved under an anchor it can
/// neither move nor safely keep. Export maps this to a typed rebuild
/// fallback that requires consent.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct AnchorRemapBlocked {
    pub(crate) sheet: String,
    pub(crate) anchor: BlockedAnchor,
    /// The worksheet feature the anchor belongs to, in plain words.
    pub(crate) feature: &'static str,
    pub(crate) detail: String,
}

impl AnchorRemapBlocked {
    /// What the rebuild this block forces loses, in plain words for the
    /// consent list: the feature, on its sheet.
    pub(crate) fn lost_feature(&self) -> String {
        format!("{} on '{}'", self.feature, self.sheet)
    }

    /// Whether the rebuild's measured dropped parts already name that loss:
    /// an Excel table is its own package part.
    pub(crate) fn loss_is_a_part(&self) -> bool {
        self.anchor == BlockedAnchor::TableParts
    }
}

impl std::fmt::Display for AnchorRemapBlocked {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self.anchor {
            BlockedAnchor::TableParts => write!(
                formatter,
                "rows or columns moved on sheet '{}', which holds {}; the in-place patch cannot move Excel table ranges",
                self.sheet, self.detail
            ),
            BlockedAnchor::UnparsedRange => write!(
                formatter,
                "rows or columns moved on sheet '{}', and a range of its {} ('{}') could not be read to move it",
                self.sheet, self.feature, self.detail
            ),
        }
    }
}

impl std::error::Error for AnchorRemapBlocked {}

/// The ONE anchor policy table.
///
/// Worksheet elements: the view state before `<sheetData>` that the move
/// leaves alone, then every CT_Worksheet child after it in schema order. An
/// element missing here is kept and warned about as
/// [`KeptAnchor::UnrecognizedElement`]. Conditions refine some element rows,
/// each in its own arm of `remap_sheet_anchors`:
///
/// - conditional formats and validations shift only while their formulas
///   reference no cell and the sheet's `extLst` carries no ranges;
/// - hyperlinks shift their `ref`; a `location` into a moved sheet is kept;
/// - notes shift only with no threaded comments, no other VML shape, and a
///   one-to-one match between comments and Note shapes;
/// - `drawing` warns for every anchor the move reaches except a chart the
///   model holds, `extLst` only when it carries ranges, and `tableParts`
///   blocks only when the move reaches one of its tables (its ranges, or
///   cells its column formulas name);
/// - on every sheet, moved or not, a control's or shape's cell link
///   (worksheet `controlPr`, and the drawing, VML, and `ctrlProp` parts it
///   relates) that names moved cells is kept as [`KeptAnchor::CellLinks`].
///
/// Worksheet relationships, by the last segment of their type: a part some
/// element row places is exempt here; one no element places (a pivot
/// table, …) is named. A type missing here is kept and warned about as
/// [`KeptAnchor::UnrecognizedRelationship`].
const ANCHOR_POLICIES: &[(AnchorSource<'static>, AnchorPolicy)] = &[
    (
        Element("dimension"),
        AnchorPolicy::Exempt("a used-range hint Excel recomputes on open"),
    ),
    (
        Element("sheetViews"),
        AnchorPolicy::Exempt("pane and selection are view state, not content"),
    ),
    (Element("sheetCalcPr"), AnchorPolicy::Exempt(NO_COORDINATES)),
    (
        Element("sheetProtection"),
        AnchorPolicy::Exempt(NO_COORDINATES),
    ),
    (
        Element("protectedRanges"),
        AnchorPolicy::Kept(KeptAnchor::ProtectedRanges),
    ),
    (
        Element("scenarios"),
        AnchorPolicy::Kept(KeptAnchor::Scenarios),
    ),
    (
        Element("autoFilter"),
        AnchorPolicy::Kept(KeptAnchor::AutoFilter),
    ),
    (
        Element("sortState"),
        AnchorPolicy::Kept(KeptAnchor::SortState),
    ),
    (
        Element("dataConsolidate"),
        AnchorPolicy::Kept(KeptAnchor::DataConsolidation),
    ),
    (
        Element("customSheetViews"),
        AnchorPolicy::Kept(KeptAnchor::CustomSheetViews),
    ),
    (
        Element("mergeCells"),
        AnchorPolicy::Shifted(ShiftedAnchor::MergedCells),
    ),
    (Element("phoneticPr"), AnchorPolicy::Exempt(NO_COORDINATES)),
    (
        Element("conditionalFormatting"),
        AnchorPolicy::Shifted(ShiftedAnchor::ConditionalFormats),
    ),
    (
        Element("dataValidations"),
        AnchorPolicy::Shifted(ShiftedAnchor::DataValidations),
    ),
    (
        Element("hyperlinks"),
        AnchorPolicy::Shifted(ShiftedAnchor::Hyperlinks),
    ),
    (
        Element("printOptions"),
        AnchorPolicy::Exempt(NO_COORDINATES),
    ),
    (Element("pageMargins"), AnchorPolicy::Exempt(NO_COORDINATES)),
    (Element("pageSetup"), AnchorPolicy::Exempt(NO_COORDINATES)),
    (
        Element("headerFooter"),
        AnchorPolicy::Exempt(NO_COORDINATES),
    ),
    (
        Element("rowBreaks"),
        AnchorPolicy::Kept(KeptAnchor::PageBreaks),
    ),
    (
        Element("colBreaks"),
        AnchorPolicy::Kept(KeptAnchor::PageBreaks),
    ),
    (
        Element("customProperties"),
        AnchorPolicy::Exempt(NO_COORDINATES),
    ),
    (
        Element("cellWatches"),
        AnchorPolicy::Kept(KeptAnchor::CellWatches),
    ),
    (
        Element("ignoredErrors"),
        AnchorPolicy::Kept(KeptAnchor::IgnoredErrors),
    ),
    (
        Element("smartTags"),
        AnchorPolicy::Kept(KeptAnchor::SmartTags),
    ),
    (
        Element("drawing"),
        AnchorPolicy::Kept(KeptAnchor::PictureOrShapeAnchors),
    ),
    (
        Element("legacyDrawing"),
        AnchorPolicy::Shifted(ShiftedAnchor::LegacyNotes),
    ),
    (
        Element("legacyDrawingHF"),
        AnchorPolicy::Exempt("header/footer images are not cell-anchored"),
    ),
    (
        Element("drawingHF"),
        AnchorPolicy::Exempt("header/footer drawings are not cell-anchored"),
    ),
    (
        Element("picture"),
        AnchorPolicy::Exempt("the sheet background is not cell-anchored"),
    ),
    (
        Element("oleObjects"),
        AnchorPolicy::Kept(KeptAnchor::PictureOrShapeAnchors),
    ),
    (
        Element("controls"),
        AnchorPolicy::Kept(KeptAnchor::FormControls),
    ),
    (
        Element("webPublishItems"),
        AnchorPolicy::Kept(KeptAnchor::WebPublishItems),
    ),
    (
        Element("tableParts"),
        AnchorPolicy::Blocked(BlockedAnchor::TableParts),
    ),
    (
        Element("extLst"),
        AnchorPolicy::Kept(KeptAnchor::ExtensionRanges),
    ),
    (
        Relationship("comments"),
        AnchorPolicy::Exempt("moves with the notes of the legacyDrawing element"),
    ),
    (
        Relationship("vmlDrawing"),
        AnchorPolicy::Exempt(ELEMENT_DECIDES),
    ),
    (
        Relationship("drawing"),
        AnchorPolicy::Exempt(ELEMENT_DECIDES),
    ),
    (
        Relationship("hyperlink"),
        AnchorPolicy::Exempt("an external target; its hyperlink element moves with the cell"),
    ),
    (
        Relationship("image"),
        AnchorPolicy::Exempt("the sheet background is not cell-anchored"),
    ),
    (
        Relationship("printerSettings"),
        AnchorPolicy::Exempt(NO_COORDINATES),
    ),
    (
        Relationship("customProperty"),
        AnchorPolicy::Exempt(NO_COORDINATES),
    ),
    (Relationship("table"), AnchorPolicy::Exempt(ELEMENT_DECIDES)),
    (
        Relationship("oleObject"),
        AnchorPolicy::Exempt(ELEMENT_DECIDES),
    ),
    (
        Relationship("package"),
        AnchorPolicy::Exempt(ELEMENT_DECIDES),
    ),
    (
        Relationship("control"),
        AnchorPolicy::Exempt(ELEMENT_DECIDES),
    ),
    (
        Relationship("ctrlProp"),
        AnchorPolicy::Exempt(ELEMENT_DECIDES),
    ),
    (
        Relationship("threadedComment"),
        AnchorPolicy::Exempt("the legacyDrawing element keeps the notes and names them"),
    ),
    (
        Relationship("slicer"),
        AnchorPolicy::Exempt("a slicer is placed by a drawing anchor"),
    ),
    (
        Relationship("timeline"),
        AnchorPolicy::Exempt("a timeline is placed by a drawing anchor"),
    ),
    (
        Relationship("pivotTable"),
        AnchorPolicy::Kept(KeptAnchor::PivotTables),
    ),
    (
        Relationship("queryTable"),
        AnchorPolicy::Kept(KeptAnchor::QueryTables),
    ),
    (
        Relationship("tableSingleCells"),
        AnchorPolicy::Kept(KeptAnchor::XmlMappedCells),
    ),
    (
        Relationship("namedSheetView"),
        AnchorPolicy::Kept(KeptAnchor::CustomSheetViews),
    ),
];

fn policy_for(source: AnchorSource<'_>) -> Option<AnchorPolicy> {
    ANCHOR_POLICIES
        .iter()
        .find(|(row, _)| *row == source)
        .map(|(_, policy)| *policy)
}

// ── Moved sheets ───────────────────────────────────────────────────

/// A sheet whose rows or columns moved, and its structural steps.
#[derive(Debug)]
struct MovedSheet {
    original: String,
    current: String,
    maps: SheetMaps,
}

/// The sheets whose rows or columns moved. Empty means nothing moved
/// anywhere, and then nothing is parsed.
#[derive(Debug, Default)]
pub(super) struct MovedSheets {
    sheets: Vec<MovedSheet>,
    /// Every package sheet name in workbook order: a 3D span (`Jan:Mar!`)
    /// covers each sheet between its ends.
    order: Vec<String>,
}

impl MovedSheets {
    pub(super) fn new(order: Vec<String>) -> Self {
        Self {
            sheets: Vec::new(),
            order,
        }
    }

    pub(super) fn push(&mut self, original: String, current: String, maps: SheetMaps) {
        self.sheets.push(MovedSheet {
            original,
            current,
            maps,
        });
    }

    pub(super) fn is_empty(&self) -> bool {
        self.sheets.is_empty()
    }

    /// The moved sheet called `name` (originally or now), compared as Excel
    /// does: case-insensitively beyond ASCII.
    fn find(&self, name: &str) -> Option<&MovedSheet> {
        let name = name.to_lowercase();
        self.sheets.iter().find(|sheet| {
            sheet.original.to_lowercase() == name || sheet.current.to_lowercase() == name
        })
    }

    /// The moved sheets a reference qualifier (as the formula walker reports
    /// it) names. A 3D span names every package sheet between its ends, or
    /// just both ends when either is not one.
    fn named_by(&self, qualifier: &str) -> Vec<&MovedSheet> {
        let ends = qualifier_sheets(qualifier);
        let position = |name: &str| {
            let name = name.to_lowercase();
            self.order
                .iter()
                .position(|sheet| sheet.to_lowercase() == name)
        };
        let span = match ends.as_slice() {
            [first, last] => position(first).zip(position(last)),
            _ => None,
        };
        let names: Vec<&str> = match span {
            Some((first, last)) => self.order[first.min(last)..=first.max(last)]
                .iter()
                .map(String::as_str)
                .collect(),
            None => ends.iter().map(String::as_str).collect(),
        };
        names
            .into_iter()
            .filter_map(|name| self.find(name))
            .collect()
    }

    /// The current name of the first moved sheet a reference points into
    /// whose steps change the cells it names. A reference to cells the move
    /// left alone is not stale; a range surgery cannot read counts as stale.
    /// A reference into another workbook (`[1]Rates!$B$2`) names none of
    /// this workbook's sheets, whatever its sheet is called.
    fn stale_target(&self, formula: &str, reference: &FormulaReference<'_>) -> Option<&str> {
        if reference.workbook.is_some() {
            return None;
        }
        let qualifier = reference.sheet?;
        let range = formula
            .get(reference.span.start + qualifier.len() + 1..reference.span.end)
            .and_then(parse_range);
        self.named_by(qualifier)
            .into_iter()
            .find(|sheet| range_moves(&sheet.maps, range))
            .map(|sheet| sheet.current.as_str())
    }

    /// The current names of the moved sheets a formula's stale references
    /// point into, each once.
    pub(super) fn stale_targets(&self, formula: &str) -> Vec<String> {
        let mut sheets: Vec<String> = Vec::new();
        walk_formula_references(formula, |reference| {
            let Some(sheet) = self.stale_target(formula, &reference) else {
                return;
            };
            if !sheets.iter().any(|known| known == sheet) {
                sheets.push(sheet.to_string());
            }
        });
        sheets
    }
}

/// Whether a sheet's steps change a range; an unreadable range counts.
fn range_moves(maps: &SheetMaps, range: Option<CellRange>) -> bool {
    range.is_none_or(|range| remap_range(maps, range) != Some(range))
}

// ── Entry points ───────────────────────────────────────────────────

/// One modeled sheet's anchor inputs.
pub(super) struct SheetAnchors<'a> {
    /// The sheet's current name, for warnings.
    pub(super) sheet: &'a str,
    pub(super) maps: &'a SheetMaps,
    pub(super) moved_sheets: &'a MovedSheets,
    /// The worksheet's internal relationships: (Id, Type, resolved part).
    pub(super) relationships: &'a [(String, String, String)],
    /// Where the charts the model holds live; the chart path moves their
    /// anchors and series ranges.
    pub(super) modeled_charts: &'a [SpreadsheetImportedChartOrigin],
    pub(super) read_part: &'a dyn Fn(&str) -> SurgeryResult<String>,
}

impl SheetAnchors<'_> {
    fn moved(&self) -> bool {
        !self.maps.rows.is_identity() || !self.maps.cols.is_identity()
    }

    fn part_of_type(&self, type_suffix: &str) -> Option<&str> {
        self.relationships
            .iter()
            .find(|(_, kind, _)| kind.ends_with(type_suffix))
            .map(|(_, _, part)| part.as_str())
    }
}

/// What one sheet's remap produced.
#[derive(Debug, Default)]
pub(super) struct RemappedAnchors {
    /// The worksheet tail after `</sheetData>`; `None` keeps it byte-identical.
    pub(super) tail: Option<String>,
    /// Rewritten related parts (comments, VML), by part name.
    pub(super) parts: Vec<(String, String)>,
    pub(super) warnings: Vec<KeptAnchorWarning>,
}

impl RemappedAnchors {
    /// Name an anchor that stayed. Repeats are dropped by [`Self::finish`].
    fn keep(&mut self, sheet: &str, anchor: KeptAnchor, subject: impl Into<String>) {
        self.warnings.push(KeptAnchorWarning {
            sheet: sheet.to_string(),
            anchor,
            subject: subject.into(),
        });
    }

    /// Each warning once, in the order first named. A set keeps this linear
    /// for tens of thousands of kept blocks, where a scan per name would be
    /// quadratic.
    fn finish(mut self) -> Self {
        let mut seen = HashSet::with_capacity(self.warnings.len());
        self.warnings.retain(|warning| seen.insert(warning.clone()));
        self
    }
}

/// Apply [`ANCHOR_POLICIES`] to one retained worksheet part. A moved sheet
/// has every tail element, relationship, and note remapped or named; a
/// sheet that did not move is only checked for anchors pointing into a
/// moved sheet ([`warn_unmoved_sheet`]).
pub(super) fn remap_sheet_anchors(
    sheet_xml: &str,
    input: &SheetAnchors<'_>,
) -> SurgeryResult<RemappedAnchors> {
    let mut out = RemappedAnchors::default();
    if input.moved_sheets.is_empty() {
        return Ok(out);
    }
    if !input.moved() {
        out.warnings = warn_unmoved_sheet(sheet_xml, input)?;
        return Ok(out);
    }
    let sheet = input.sheet;
    let (_, tail) = split_sheet_data(sheet_xml)?;
    let elements = top_level_elements(tail)?;
    let extension = match elements.iter().find(|element| element.local == "extLst") {
        Some(element) => extension_ranges(&tail[element.span.clone()])?,
        None => ExtensionRanges::default(),
    };
    let mut edits = Vec::new();
    for element in &elements {
        let (name, local) = (element.name.as_str(), element.local.as_str());
        let xml = &tail[element.span.clone()];
        let Some(policy) = policy_for(Element(local)) else {
            out.keep(sheet, KeptAnchor::UnrecognizedElement, name);
            continue;
        };
        let replacement = match policy {
            AnchorPolicy::Exempt(reason) => {
                tracing::trace!(element = name, reason, "anchor remap exempt");
                None
            }
            AnchorPolicy::Kept(KeptAnchor::PictureOrShapeAnchors) if local == "drawing" => {
                if let Some(part) = relationship_part(xml, input)? {
                    warn_drawing(part, input, &mut out);
                }
                None
            }
            AnchorPolicy::Kept(KeptAnchor::ExtensionRanges) => {
                if extension.ranges {
                    out.keep(sheet, KeptAnchor::ExtensionRanges, name);
                }
                if extension.sparklines {
                    out.keep(sheet, KeptAnchor::Sparklines, name);
                }
                None
            }
            AnchorPolicy::Kept(anchor) => {
                out.keep(sheet, anchor, name);
                None
            }
            AnchorPolicy::Blocked(anchor) => {
                block_element(xml, name, anchor, input)?;
                None
            }
            AnchorPolicy::Shifted(ShiftedAnchor::MergedCells) => remap_merge_cells(xml, input)?,
            AnchorPolicy::Shifted(ShiftedAnchor::ConditionalFormats) => {
                remap_conditional_formatting(xml, input, extension.ranges, &mut out)?
            }
            AnchorPolicy::Shifted(ShiftedAnchor::DataValidations) => {
                remap_data_validations(xml, input, extension.ranges, &mut out)?
            }
            AnchorPolicy::Shifted(ShiftedAnchor::Hyperlinks) => {
                remap_hyperlinks(xml, input, &mut out)?
            }
            AnchorPolicy::Shifted(ShiftedAnchor::LegacyNotes) => {
                remap_notes(xml, input, &mut out)?;
                None
            }
        };
        if let Some(replacement) = replacement {
            edits.push((element.span.clone(), replacement));
        }
    }
    // A part no element places (a pivot table, ...) still sits on this
    // sheet's coordinates.
    for (_, kind, part) in input.relationships {
        let local = kind.rsplit('/').next().unwrap_or(kind);
        match policy_for(Relationship(local)) {
            Some(AnchorPolicy::Kept(anchor)) => out.keep(sheet, anchor, part.as_str()),
            Some(_) => {}
            None => {
                let subject = format!("{local} ({part})");
                out.keep(sheet, KeptAnchor::UnrecognizedRelationship, subject);
            }
        }
    }
    // Cell links can name moved cells even where the linked object itself
    // stays put (a text box above the inserted rows).
    let own = Some(input.maps);
    warn_cell_links(
        sheet,
        WORKSHEET_CONTROLS,
        tail,
        input.moved_sheets,
        own,
        &mut out,
    );
    warn_related_cell_links(input, &mut out);
    if !edits.is_empty() {
        out.tail = Some(splice(tail, edits));
    }
    Ok(out.finish())
}

/// A sheet whose own rows and columns did not move (modeled or ghost) can
/// still hold anchors that point INTO a moved sheet: hyperlink locations,
/// conditional-format and validation formulas (`cfvo val` included),
/// extension formulas (`xm:f` of x14 rules, validations, and sparklines),
/// cell links of its controls and shapes (in the tail and in the drawing,
/// VML, and `ctrlProp` parts it relates), and its tables' column formulas.
/// Each stays as written and is named. Every such reference carries a
/// `Sheet!` qualifier, so a tail or part without `!` is not parsed at all,
/// and a part without a cell grid (a chartsheet) has no tail anchors.
pub(super) fn warn_unmoved_sheet(
    sheet_xml: &str,
    input: &SheetAnchors<'_>,
) -> SurgeryResult<Vec<KeptAnchorWarning>> {
    let (sheet, moved) = (input.sheet, input.moved_sheets);
    let mut out = RemappedAnchors::default();
    if moved.is_empty() {
        return Ok(out.warnings);
    }
    warn_related_cell_links(input, &mut out);
    warn_table_formulas(input, &mut out);
    let Ok((_, tail)) = split_sheet_data(sheet_xml) else {
        return Ok(out.finish().warnings);
    };
    if !tail.contains('!') {
        return Ok(out.finish().warnings);
    }
    warn_cell_links(sheet, WORKSHEET_CONTROLS, tail, moved, None, &mut out);
    for element in top_level_elements(tail)? {
        let xml = &tail[element.span.clone()];
        match element.local.as_str() {
            "hyperlinks" => {
                let (_, children) = child_elements(xml)?;
                for child in children.iter().filter(|child| child.local == "hyperlink") {
                    let tag = start_tag(xml, &child.tag)?;
                    if let Some((_, location)) = attribute_span(xml, &tag, b"location")? {
                        if names_moved_cells(&location, moved, None) {
                            out.keep(sheet, KeptAnchor::HyperlinkLocation, location);
                        }
                    }
                }
            }
            "conditionalFormatting" | "dataValidations" | "extLst" => {
                for formula in formula_texts(xml, RULE_FORMULAS)? {
                    if !moved.stale_targets(&formula).is_empty() {
                        out.keep(sheet, KeptAnchor::MovedSheetReference, formula);
                    }
                }
            }
            _ => {}
        }
    }
    Ok(out.finish().warnings)
}

/// The workbook-level anchor inputs, read only once some sheet moved.
pub(super) struct WorkbookAnchors<'a> {
    pub(super) workbook_xml: &'a str,
    pub(super) moved_sheets: &'a MovedSheets,
    /// The pivotCacheDefinition parts the workbook relates.
    pub(super) pivot_caches: &'a [String],
    /// Every chart part in the package ([`is_chart_part`]).
    pub(super) chart_parts: &'a [String],
    pub(super) modeled_charts: &'a [SpreadsheetImportedChartOrigin],
    pub(super) read_part: &'a dyn Fn(&str) -> SurgeryResult<String>,
}

/// Workbook-level anchors that point into a moved sheet stay as written and
/// are named: defined names (print areas and titles included), pivot cache
/// sources (a range, or the defined name one uses), and the series ranges
/// of charts the model does not hold. Nothing is read when no sheet moved.
pub(super) fn warn_workbook_anchors(
    input: &WorkbookAnchors<'_>,
) -> SurgeryResult<Vec<KeptAnchorWarning>> {
    let moved = input.moved_sheets;
    let mut out = RemappedAnchors::default();
    if moved.is_empty() {
        return Ok(out.warnings);
    }
    let names = defined_names(input.workbook_xml)?;
    for (name, formula) in &names {
        // An unqualified name can depend on its evaluation sheet. INDIRECT
        // can obtain a reference from text without any visible A1 token.
        // Keep the definition intact and disclose the sheets requiring review.
        let mut uncertain = formula.to_ascii_uppercase().contains("INDIRECT(");
        walk_formula_references(formula, |reference| {
            uncertain |= reference.workbook.is_none() && reference.sheet.is_none();
        });
        if uncertain {
            for sheet in &moved.sheets {
                out.keep(&sheet.current, KeptAnchor::DefinedName, name.as_str());
            }
        } else {
            for sheet in moved.stale_targets(formula) {
                out.keep(&sheet, KeptAnchor::DefinedName, name.as_str());
            }
        }
    }
    for part in input.pivot_caches {
        let source =
            (input.read_part)(part).and_then(|xml| pivot_cache_source(&xml, &names, moved));
        match source {
            Ok(Some((sheet, source))) => {
                out.keep(
                    &sheet,
                    KeptAnchor::PivotCacheSource,
                    format!("{part} ({source})"),
                );
            }
            Ok(None) => {}
            Err(error) => {
                tracing::warn!(
                    "Pivot cache {part} could not be checked for moved sources: {error}"
                );
            }
        }
    }
    for part in input.chart_parts {
        if input
            .modeled_charts
            .iter()
            .any(|chart| chart.chart_part == *part)
        {
            continue;
        }
        let formulas = (input.read_part)(part).and_then(|xml| {
            if xml.contains('!') {
                formula_texts(&xml, &[b"f".as_slice()])
            } else {
                Ok(Vec::new())
            }
        });
        match formulas {
            Ok(formulas) => {
                for formula in formulas {
                    for sheet in moved.stale_targets(&formula) {
                        out.keep(&sheet, KeptAnchor::UnmodeledChart, part.as_str());
                    }
                }
            }
            Err(error) => {
                tracing::warn!("Chart {part} could not be checked for moved series: {error}");
            }
        }
    }
    Ok(out.finish().warnings)
}

/// Every `<definedName>`, as (name, formula).
fn defined_names(workbook_xml: &str) -> SurgeryResult<Vec<(String, String)>> {
    let mut names = Vec::new();
    if !workbook_xml.contains("definedName") {
        return Ok(names);
    }
    let mut reader = Reader::from_str(workbook_xml);
    let mut open: Option<(String, String)> = None;
    loop {
        match reader.read_event()? {
            Event::Start(element) if element.local_name().as_ref() == b"definedName" => {
                let mut name = String::new();
                for attribute in element.attributes() {
                    let attribute = attribute?;
                    if attribute.key.as_ref() == b"name" {
                        name = attribute_value(&attribute)?;
                    }
                }
                open = Some((name, String::new()));
            }
            event @ (Event::Text(_) | Event::GeneralRef(_)) => {
                if let Some((_, formula)) = open.as_mut() {
                    formula.push_str(&crate::ooxml::event_text(&event)?);
                }
            }
            Event::End(_) => names.extend(open.take()),
            Event::Eof => return Ok(names),
            _ => {}
        }
    }
}

/// Where a pivot cache's worksheet source lies, when that is a moved sheet:
/// `worksheetSource@sheet` (with its `ref`), or the sheet the defined name
/// in `@name` points at. A source in another workbook (`r:id`) is skipped.
fn pivot_cache_source(
    xml: &str,
    names: &[(String, String)],
    moved: &MovedSheets,
) -> SurgeryResult<Option<(String, String)>> {
    let mut reader = Reader::from_str(xml);
    loop {
        match reader.read_event()? {
            Event::Start(element) | Event::Empty(element)
                if element.local_name().as_ref() == b"worksheetSource" =>
            {
                let (mut sheet, mut range, mut name, mut external) = (None, None, None, false);
                for attribute in element.attributes() {
                    let attribute = attribute?;
                    match attribute.key.local_name().as_ref() {
                        b"sheet" => sheet = Some(attribute_value(&attribute)?),
                        b"ref" => range = Some(attribute_value(&attribute)?),
                        b"name" => name = Some(attribute_value(&attribute)?),
                        b"id" => external = true,
                        _ => {}
                    }
                }
                if external {
                    return Ok(None);
                }
                if let Some(sheet) = sheet {
                    let range: String = range.unwrap_or_default();
                    let stale = moved
                        .find(&sheet)
                        .filter(|moved_sheet| range_moves(&moved_sheet.maps, parse_range(&range)));
                    return Ok(stale.map(|moved_sheet| {
                        (moved_sheet.current.clone(), format!("{sheet}!{range}"))
                    }));
                }
                let Some(name) = name else {
                    return Ok(None);
                };
                let lowered = name.to_lowercase();
                let sheet = names
                    .iter()
                    .find(|(defined, _)| defined.to_lowercase() == lowered)
                    .and_then(|(_, formula)| moved.stale_targets(formula).into_iter().next());
                return Ok(sheet.map(|sheet| (sheet, name)));
            }
            Event::Eof => return Ok(None),
            _ => {}
        }
    }
}

/// A chart part (`xl/charts/chartN.xml`, `chartExN.xml`), not a chart's
/// style, colors, or relationships.
pub(super) fn is_chart_part(name: &str) -> bool {
    name.strip_prefix("xl/charts/").is_some_and(|file| {
        file.starts_with("chart") && file.ends_with(".xml") && !file.contains('/')
    })
}

// ── Ranges ─────────────────────────────────────────────────────────

/// How a range was written, so a moved one is written back the same way.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Notation {
    /// `A1` or `A1:C9`.
    Cells,
    /// A whole-column band (`A:C`).
    Columns,
    /// A whole-row band (`5:7`).
    Rows,
}

/// A 1-based inclusive cell rectangle.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct CellRange {
    col1: i64,
    row1: i64,
    col2: i64,
    row2: i64,
    notation: Notation,
}

impl CellRange {
    fn is_single_cell(self) -> bool {
        self.col1 == self.col2 && self.row1 == self.row2
    }
}

/// `A1` or `A1:C9` (`$` anchors allowed) inside worksheet bounds, or a whole
/// band (`A:C`, `$5:$7`) as the shared formula walker reads one, normalized
/// so the first corner is the top-left one.
fn parse_range(token: &str) -> Option<CellRange> {
    if let Some(((c1, r1), (c2, r2))) = parse_a1_range(token) {
        let bound = |value: usize, limit: i64| {
            i64::try_from(value)
                .ok()
                .filter(|value| (1..=limit).contains(value))
        };
        let (c1, c2) = (bound(c1, MAX_COLS)?, bound(c2, MAX_COLS)?);
        let (r1, r2) = (bound(r1, MAX_ROWS)?, bound(r2, MAX_ROWS)?);
        return Some(CellRange {
            col1: c1.min(c2),
            row1: r1.min(r2),
            col2: c1.max(c2),
            row2: r1.max(r2),
            notation: Notation::Cells,
        });
    }
    let mut bands = Vec::new();
    walk_formula_references(token, |reference| {
        let whole = reference.span == (0..token.len()) && reference.sheet.is_none();
        bands.push(reference.axis_band().filter(|_| whole));
    });
    let [Some(band)] = bands.as_slice() else {
        return None;
    };
    Some(match *band {
        AxisBand::Columns(first, last) => CellRange {
            col1: first.min(last),
            row1: 1,
            col2: first.max(last),
            row2: MAX_ROWS,
            notation: Notation::Columns,
        },
        AxisBand::Rows(first, last) => CellRange {
            col1: 1,
            row1: first.min(last),
            col2: MAX_COLS,
            row2: first.max(last),
            notation: Notation::Rows,
        },
    })
}

/// [`parse_range`], or the typed block that stops surgery.
fn read_range(token: &str, sheet: &str, feature: &'static str) -> SurgeryResult<CellRange> {
    parse_range(token).ok_or_else(|| unparsed(sheet, feature, token))
}

fn format_range(range: CellRange) -> String {
    let column = |index: i64| column_label_one_based(index as usize);
    let cell = |col: i64, row: i64| cell_reference(col as u32, row as u32);
    match range.notation {
        Notation::Columns => format!("{}:{}", column(range.col1), column(range.col2)),
        Notation::Rows => format!("{}:{}", range.row1, range.row2),
        Notation::Cells if range.is_single_cell() => cell(range.col1, range.row1),
        Notation::Cells => format!(
            "{}:{}",
            cell(range.col1, range.row1),
            cell(range.col2, range.row2)
        ),
    }
}

/// Excel's range rules on one axis, applied one structural step at a time
/// in ledger order: an insert at or above the span shifts it, one strictly
/// inside expands it, a delete shrinks the span or moves it up, and a span
/// whose every index was deleted is `None`. Only a whole band (`1..=limit`)
/// stays whole; any other span is clipped at the sheet edge, or pushed off
/// it. The composed segment map cannot stand in here: it knows ORIGINAL
/// indices only, so it loses the inserted indices a span took in before a
/// later delete.
fn fold_span(axis: &AxisMap, low: i64, high: i64, limit: i64) -> Option<(i64, i64)> {
    if low == 1 && high == limit {
        return Some((1, limit));
    }
    let (mut low, mut high) = (low, high);
    for step in &axis.steps {
        match *step {
            AxisStep::Insert { at, count } => {
                if at <= low {
                    low += count;
                }
                if at <= high {
                    high += count;
                }
            }
            AxisStep::Delete { at, count } => {
                let (low_after, high_after) = (
                    after_delete(low, at, count, at),
                    after_delete(high, at, count, at - 1),
                );
                if low_after > high_after {
                    return None;
                }
                (low, high) = (low_after, high_after);
            }
        }
        if low > limit {
            return None;
        }
        high = high.min(limit);
    }
    Some((low, high))
}

/// Where `index` lands once `count` indices from `at` are deleted;
/// `deleted` when it was one of them.
fn after_delete(index: i64, at: i64, count: i64, deleted: i64) -> i64 {
    if index < at {
        index
    } else if index >= at + count {
        index - count
    } else {
        deleted
    }
}

fn remap_range(maps: &SheetMaps, range: CellRange) -> Option<CellRange> {
    let (col1, col2) = fold_span(&maps.cols, range.col1, range.col2, MAX_COLS)?;
    let (row1, row2) = fold_span(&maps.rows, range.row1, range.row2, MAX_ROWS)?;
    Some(CellRange {
        col1,
        row1,
        col2,
        row2,
        notation: range.notation,
    })
}

/// The current position of an original row or column, inside the sheet. A
/// single cell moves exactly as the composed map says.
fn current(axis: &AxisMap, original: i64, limit: i64) -> Option<i64> {
    axis.forward(original).filter(|&value| value <= limit)
}

fn unparsed(
    sheet: &str,
    feature: &'static str,
    token: &str,
) -> Box<dyn std::error::Error + Send + Sync> {
    AnchorRemapBlocked {
        sheet: sheet.to_string(),
        anchor: BlockedAnchor::UnparsedRange,
        feature,
        detail: token.to_string(),
    }
    .into()
}

/// Remap a space-separated sqref. `None` = unchanged; an empty string =
/// every piece was deleted. Untouched pieces keep their original spelling.
fn remap_sqref(
    sqref: &str,
    maps: &SheetMaps,
    sheet: &str,
    feature: &'static str,
) -> SurgeryResult<Option<String>> {
    let mut changed = false;
    let mut pieces = Vec::new();
    for token in sqref.split_whitespace() {
        let range = read_range(token, sheet, feature)?;
        match remap_range(maps, range) {
            Some(mapped) if mapped == range => pieces.push(token.to_string()),
            Some(mapped) => {
                changed = true;
                pieces.push(format_range(mapped));
            }
            None => changed = true,
        }
    }
    Ok(changed.then(|| pieces.join(" ")))
}

// ── Tail elements ──────────────────────────────────────────────────

fn remap_merge_cells(xml: &str, input: &SheetAnchors<'_>) -> SurgeryResult<Option<String>> {
    const FEATURE: &str = "merged cells";
    let (root, children) = child_elements(xml)?;
    let mut edits = Vec::new();
    let (mut total, mut surviving) = (0usize, 0usize);
    for child in &children {
        if child.local != "mergeCell" {
            continue;
        }
        total += 1;
        let tag = start_tag(xml, &child.tag)?;
        let Some((span, reference)) = attribute_span(xml, &tag, b"ref")? else {
            return Err(unparsed(input.sheet, FEATURE, "<mergeCell> without ref"));
        };
        let range = read_range(&reference, input.sheet, FEATURE)?;
        match remap_range(input.maps, range) {
            Some(mapped) if !mapped.is_single_cell() => {
                surviving += 1;
                if mapped != range {
                    edits.push((span, format_range(mapped)));
                }
            }
            _ => edits.push((child.span.clone(), String::new())),
        }
    }
    finish_container(xml, &root, total, surviving, edits)
}

fn remap_conditional_formatting(
    xml: &str,
    input: &SheetAnchors<'_>,
    extension_twins: bool,
    out: &mut RemappedAnchors,
) -> SurgeryResult<Option<String>> {
    const FEATURE: &str = "conditional formatting";
    let sheet = input.sheet;
    let tag = start_tag(xml, &(0..xml.len()))?;
    let Some((span, sqref)) = attribute_span(xml, &tag, b"sqref")? else {
        return Err(unparsed(
            sheet,
            FEATURE,
            "<conditionalFormatting> without sqref",
        ));
    };
    if extension_twins {
        out.keep(sheet, KeptAnchor::ExtensionRanges, sqref);
        return Ok(None);
    }
    if formulas_reference_cells(xml)? {
        out.keep(sheet, KeptAnchor::ReferencingConditionalFormat, sqref);
        return Ok(None);
    }
    Ok(match remap_sqref(&sqref, input.maps, sheet, FEATURE)? {
        None => None,
        Some(mapped) if mapped.is_empty() => Some(String::new()),
        Some(mapped) => Some(splice(xml, vec![(span, mapped)])),
    })
}

fn remap_data_validations(
    xml: &str,
    input: &SheetAnchors<'_>,
    extension_twins: bool,
    out: &mut RemappedAnchors,
) -> SurgeryResult<Option<String>> {
    const FEATURE: &str = "data validation";
    let sheet = input.sheet;
    let (root, children) = child_elements(xml)?;
    let mut edits = Vec::new();
    let (mut total, mut surviving) = (0usize, 0usize);
    for child in &children {
        if child.local != "dataValidation" {
            continue;
        }
        total += 1;
        let tag = start_tag(xml, &child.tag)?;
        let Some((span, sqref)) = attribute_span(xml, &tag, b"sqref")? else {
            return Err(unparsed(sheet, FEATURE, "<dataValidation> without sqref"));
        };
        if extension_twins {
            surviving += 1;
            out.keep(sheet, KeptAnchor::ExtensionRanges, sqref);
            continue;
        }
        if formulas_reference_cells(&xml[child.span.clone()])? {
            surviving += 1;
            out.keep(sheet, KeptAnchor::ReferencingDataValidation, sqref);
            continue;
        }
        match remap_sqref(&sqref, input.maps, sheet, FEATURE)? {
            None => surviving += 1,
            Some(mapped) if mapped.is_empty() => edits.push((child.span.clone(), String::new())),
            Some(mapped) => {
                surviving += 1;
                edits.push((span, mapped));
            }
        }
    }
    finish_container(xml, &root, total, surviving, edits)
}

/// Hyperlink `ref`s on a moved sheet move with their cells (a deleted cell
/// drops its link); a `location` into a moved sheet is kept and named.
fn remap_hyperlinks(
    xml: &str,
    input: &SheetAnchors<'_>,
    out: &mut RemappedAnchors,
) -> SurgeryResult<Option<String>> {
    let sheet = input.sheet;
    let (root, children) = child_elements(xml)?;
    let mut edits = Vec::new();
    let (mut total, mut surviving) = (0usize, 0usize);
    for child in &children {
        if child.local != "hyperlink" {
            continue;
        }
        total += 1;
        let tag = start_tag(xml, &child.tag)?;
        if let Some((_, location)) = attribute_span(xml, &tag, b"location")? {
            if names_moved_cells(&location, input.moved_sheets, Some(input.maps)) {
                out.keep(sheet, KeptAnchor::HyperlinkLocation, location);
            }
        }
        let Some((span, reference)) = attribute_span(xml, &tag, b"ref")? else {
            surviving += 1;
            continue;
        };
        let range = read_range(&reference, sheet, "hyperlinks")?;
        match remap_range(input.maps, range) {
            None => edits.push((child.span.clone(), String::new())),
            Some(mapped) => {
                surviving += 1;
                if mapped != range {
                    edits.push((span, format_range(mapped)));
                }
            }
        }
    }
    finish_container(xml, &root, total, surviving, edits)
}

/// Whether a formula that names cells (a hyperlink `location`, a cell link,
/// a table's column formula) points at cells a move changed: in a moved
/// sheet it qualifies, or (unqualified) in its own sheet, whose steps are
/// `own` when that sheet moved. A reference into another workbook names
/// neither.
fn names_moved_cells(formula: &str, moved: &MovedSheets, own: Option<&SheetMaps>) -> bool {
    let mut targets = false;
    walk_formula_references(formula, |reference| {
        targets |= match (reference.workbook, reference.sheet) {
            (Some(_), _) => false,
            (None, Some(_)) => moved.stale_target(formula, &reference).is_some(),
            (None, None) => own.is_some_and(|maps| {
                range_moves(maps, parse_range(&formula[reference.span.clone()]))
            }),
        };
    });
    targets
}

fn block_element(
    xml: &str,
    name: &str,
    anchor: BlockedAnchor,
    input: &SheetAnchors<'_>,
) -> SurgeryResult<()> {
    let (feature, detail) = match anchor {
        BlockedAnchor::TableParts => {
            let (_, children) = child_elements(xml)?;
            let mut reached = Vec::new();
            for child in children.iter().filter(|child| child.local == "tablePart") {
                reached.extend(table_reached(&xml[child.span.clone()], input)?);
            }
            if reached.is_empty() {
                return Ok(());
            }
            let detail = format!("{} Excel table(s): {}", reached.len(), reached.join("; "));
            ("Excel tables", detail)
        }
        BlockedAnchor::UnparsedRange => ("worksheet elements", name.to_string()),
    };
    Err(AnchorRemapBlocked {
        sheet: input.sheet.to_string(),
        anchor,
        feature,
        detail,
    }
    .into())
}

/// Every formula an element carries: the text of each element whose local
/// name is in `names` (CDATA read the same way), and every `<cfvo val>`,
/// which may hold a formula as well as a number.
fn formula_texts(xml: &str, names: &[&[u8]]) -> SurgeryResult<Vec<String>> {
    let mut reader = Reader::from_str(xml);
    let mut formulas = Vec::new();
    let mut open: Option<String> = None;
    loop {
        match reader.read_event()? {
            Event::Start(element) => {
                let local = element.local_name();
                if names.iter().any(|name| *name == local.as_ref()) {
                    open = Some(String::new());
                } else if local.as_ref() == b"cfvo" {
                    formulas.extend(cfvo_value(&element)?);
                }
            }
            Event::Empty(element) if element.local_name().as_ref() == b"cfvo" => {
                formulas.extend(cfvo_value(&element)?);
            }
            event @ (Event::Text(_) | Event::GeneralRef(_)) => {
                if let Some(formula) = open.as_mut() {
                    formula.push_str(&crate::ooxml::event_text(&event)?);
                }
            }
            Event::CData(data) => {
                if let Some(formula) = open.as_mut() {
                    formula.push_str(std::str::from_utf8(&data)?);
                }
            }
            Event::End(_) => formulas.extend(open.take()),
            Event::Eof => return Ok(formulas),
            _ => {}
        }
    }
}

fn cfvo_value(element: &BytesStart<'_>) -> SurgeryResult<Option<String>> {
    for attribute in element.attributes() {
        let attribute = attribute?;
        if attribute.key.as_ref() == b"val" {
            return Ok(Some(attribute_value(&attribute)?));
        }
    }
    Ok(None)
}

/// Whether any rule formula names a cell, range, or whole row/column. The
/// shared formula walker decides.
fn formulas_reference_cells(xml: &str) -> SurgeryResult<bool> {
    Ok(formula_texts(xml, RULE_FORMULAS)?
        .iter()
        .any(|formula| formula_has_references(formula)))
}

#[derive(Debug, Default)]
struct ExtensionRanges {
    /// Any x14 range (`xm:sqref`, `xm:f`) inside the worksheet `extLst`.
    ranges: bool,
    sparklines: bool,
}

fn extension_ranges(xml: &str) -> SurgeryResult<ExtensionRanges> {
    let mut found = ExtensionRanges::default();
    let mut reader = Reader::from_str(xml);
    loop {
        match reader.read_event()? {
            Event::Start(element) | Event::Empty(element) => {
                let local = element.local_name();
                found.ranges |= matches!(local.as_ref(), b"sqref" | b"f" | b"sparklineGroups");
                found.sparklines |= local.as_ref() == b"sparklineGroups";
            }
            Event::Eof => return Ok(found),
            _ => {}
        }
    }
}

/// A moved sheet's DrawingML anchors: a chart the model holds moves on the
/// chart path; any other chart, and every picture, shape, or control, stays
/// where it was and is named. An unreadable part keeps everything and says
/// why.
fn warn_drawing(part: &str, input: &SheetAnchors<'_>, out: &mut RemappedAnchors) {
    let sheet = input.sheet;
    let anchors = match (input.read_part)(part).and_then(|xml| drawing_anchors(&xml)) {
        Ok(anchors) => anchors,
        Err(error) => {
            let subject = format!("{part} could not be read: {error}");
            out.keep(sheet, KeptAnchor::PictureOrShapeAnchors, subject);
            return;
        }
    };
    // An object whose cells the move left alone is where it belongs.
    let moved: Vec<DrawingAnchor> = anchors
        .into_iter()
        .filter(|anchor| anchor.moves(input.maps))
        .collect();
    if moved.iter().any(|anchor| anchor.chart.is_none()) {
        out.keep(sheet, KeptAnchor::PictureOrShapeAnchors, part);
    }
    for id in moved.iter().filter_map(|anchor| anchor.chart.as_deref()) {
        let modeled = input
            .modeled_charts
            .iter()
            .any(|chart| chart.drawing_part == part && chart.relationship_id == id);
        if !modeled {
            let chart = drawing_chart_part(part, id, input);
            out.keep(sheet, KeptAnchor::UnmodeledChart, chart);
        }
    }
}

/// One cell-anchored DrawingML object.
#[derive(Debug, Default)]
struct DrawingAnchor {
    /// The relationship id of the chart it holds (empty when the chart names
    /// none); `None` for a picture, shape, or control.
    chart: Option<String>,
    /// 0-based (column, row) of its `<xdr:from>` and `<xdr:to>` markers; a
    /// one-cell anchor has no `to`.
    from: Option<(i64, i64)>,
    to: Option<(i64, i64)>,
}

impl DrawingAnchor {
    /// Whether the sheet's steps change the cells under the object; markers
    /// that cannot be read count as changed.
    fn moves(&self, maps: &SheetMaps) -> bool {
        let Some((col1, row1)) = self.from else {
            return true;
        };
        let (col2, row2) = self.to.unwrap_or((col1, row1));
        let range = CellRange {
            col1: col1.min(col2) + 1,
            row1: row1.min(row2) + 1,
            col2: col1.max(col2) + 1,
            row2: row1.max(row2) + 1,
            notation: Notation::Cells,
        };
        range_moves(maps, Some(range))
    }
}

/// The cell-anchored objects of a DrawingML part, in order.
fn drawing_anchors(xml: &str) -> SurgeryResult<Vec<DrawingAnchor>> {
    let mut reader = Reader::from_str(xml);
    let mut anchors = Vec::new();
    let mut depth = 0usize;
    // The open anchor and the depth it opened at.
    let mut open: Option<(usize, DrawingAnchor)> = None;
    // The marker being read (`to` or `from`) and its column and row so far.
    let mut marker: Option<(bool, Option<i64>, Option<i64>)> = None;
    // Whether the text being read is the marker's column (else its row),
    // and that text so far.
    let mut column_text: Option<bool> = None;
    let mut marker_text = String::new();
    loop {
        match reader.read_event()? {
            Event::Start(element) => {
                depth += 1;
                let local = element.local_name();
                let name = local.as_ref();
                let Some((anchor_depth, anchor)) = open.as_mut() else {
                    if matches!(name, b"twoCellAnchor" | b"oneCellAnchor") {
                        open = Some((depth, DrawingAnchor::default()));
                    }
                    continue;
                };
                if depth == *anchor_depth + 1 && matches!(name, b"from" | b"to") {
                    marker = Some((name == b"to", None, None));
                } else if marker.is_some() && matches!(name, b"col" | b"row") {
                    column_text = Some(name == b"col");
                } else if name == b"chart" && anchor.chart.is_none() {
                    anchor.chart = Some(relationship_id(&element)?);
                }
            }
            Event::Empty(element) => {
                if let Some((_, anchor)) = open.as_mut() {
                    if element.local_name().as_ref() == b"chart" && anchor.chart.is_none() {
                        anchor.chart = Some(relationship_id(&element)?);
                    }
                }
            }
            event @ (Event::Text(_) | Event::GeneralRef(_)) => {
                if column_text.is_some() && marker.is_some() {
                    marker_text.push_str(&crate::ooxml::event_text(&event)?);
                }
            }
            Event::End(_) => {
                if let (Some(is_column), Some((_, col, row))) = (column_text, marker.as_mut()) {
                    let value = marker_text.trim().parse::<i64>().ok();
                    if is_column {
                        *col = value;
                    } else {
                        *row = value;
                    }
                }
                marker_text.clear();
                column_text = None;
                if let Some((anchor_depth, anchor)) = open.as_mut() {
                    let anchor_depth = *anchor_depth;
                    if depth == anchor_depth + 1 {
                        if let Some((is_to, Some(col), Some(row))) = marker.take() {
                            if is_to {
                                anchor.to = Some((col, row));
                            } else {
                                anchor.from = Some((col, row));
                            }
                        }
                    }
                    if depth == anchor_depth {
                        if let Some((_, anchor)) = open.take() {
                            anchors.push(anchor);
                        }
                    }
                }
                depth = depth.saturating_sub(1);
            }
            Event::Eof => return Ok(anchors),
            _ => {}
        }
    }
}

/// An element's `r:id` (whatever its prefix), or empty.
fn relationship_id(element: &BytesStart<'_>) -> SurgeryResult<String> {
    for attribute in element.attributes() {
        let attribute = attribute?;
        if attribute.key.local_name().as_ref() == b"id" {
            return attribute_value(&attribute);
        }
    }
    Ok(String::new())
}

/// The chart part an anchor's relationship id resolves to through the
/// drawing's relationships, or the drawing and id when that cannot be read.
fn drawing_chart_part(drawing_part: &str, id: &str, input: &SheetAnchors<'_>) -> String {
    part_rels_name(drawing_part)
        .and_then(|rels| (input.read_part)(&rels).ok())
        .and_then(|rels| parse_relationship_targets(&rels).ok())
        .and_then(|targets| {
            let target = targets.get(id)?;
            Some(resolve_part_relative_target(drawing_part, target))
        })
        .unwrap_or_else(|| format!("{drawing_part} {id}"))
}

// ── Cell links and tables ──────────────────────────────────────────

/// The source named for cell links found in a worksheet tail: ActiveX and
/// form controls' `<controlPr>`.
const WORKSHEET_CONTROLS: &str = "controls";
/// Attributes holding a cell link: a form control's properties (its
/// `ctrlProp` part), an ActiveX `<controlPr>`, a DrawingML shape, and a
/// linked picture (Excel's Camera tool, `<a14:cameraTool cellRange>`).
pub(super) const LINK_ATTRIBUTES: &[&str] = &[
    "cellRange",
    "fmlaLink",
    "fmlaRange",
    "fmlaTxbx",
    "linkedCell",
    "listFillRange",
    "textlink",
];
/// VML `<x:ClientData>` children holding a cell link: a legacy control's,
/// or a linked picture's (`FmlaPict`).
pub(super) const LINK_ELEMENTS: &[&str] = &["FmlaLink", "FmlaPict", "FmlaRange", "FmlaTxbx"];

/// Name each cell link in `xml` (from `source`) that points at moved cells.
/// `own` holds the steps of the sheet the link sits on when that sheet
/// moved: its unqualified links name its own cells. Text that names no link
/// (or, on a sheet that did not move, no `Sheet!`) is not parsed.
fn warn_cell_links(
    sheet: &str,
    source: &str,
    xml: &str,
    moved: &MovedSheets,
    own: Option<&SheetMaps>,
    out: &mut RemappedAnchors,
) {
    let names_a_link = LINK_ATTRIBUTES
        .iter()
        .chain(LINK_ELEMENTS)
        .any(|marker| xml.contains(marker));
    if !names_a_link || (own.is_none() && !xml.contains('!')) {
        return;
    }
    match cell_links(xml) {
        Ok(links) => {
            for (name, formula) in links {
                if names_moved_cells(&formula, moved, own) {
                    let subject = format!("{source} {name}={formula}");
                    out.keep(sheet, KeptAnchor::CellLinks, subject);
                }
            }
        }
        Err(error) => {
            let subject = format!("{source} could not be checked: {error}");
            out.keep(sheet, KeptAnchor::CellLinks, subject);
        }
    }
}

/// [`warn_cell_links`] over the parts a sheet relates that can hold one:
/// its DrawingML drawing, its VML drawings, and its form-control properties.
fn warn_related_cell_links(input: &SheetAnchors<'_>, out: &mut RemappedAnchors) {
    let own = input.moved().then_some(input.maps);
    for (_, kind, part) in input.relationships {
        let local = kind.rsplit('/').next().unwrap_or(kind);
        if !matches!(local, "drawing" | "vmlDrawing" | "ctrlProp") {
            continue;
        }
        match (input.read_part)(part) {
            Ok(xml) => warn_cell_links(input.sheet, part, &xml, input.moved_sheets, own, out),
            // On a moved sheet the drawing and notes paths already name an
            // unreadable drawing or VML part, with everything it holds.
            Err(_) if own.is_some() && local != "ctrlProp" => {}
            Err(error) => {
                let subject = format!("{part} could not be checked: {error}");
                out.keep(input.sheet, KeptAnchor::CellLinks, subject);
            }
        }
    }
}

/// Every cell link in a part or worksheet tail, as (attribute or element
/// name, formula). VML is lenient legacy markup and a tail closes a root it
/// never opened, so end-tag names are not checked.
fn cell_links(xml: &str) -> SurgeryResult<Vec<(&'static str, String)>> {
    fn link_attributes(
        element: &BytesStart<'_>,
        links: &mut Vec<(&'static str, String)>,
    ) -> SurgeryResult<()> {
        for attribute in element.attributes() {
            let attribute = attribute?;
            let key = attribute.key.local_name();
            if let Some(name) = LINK_ATTRIBUTES
                .iter()
                .find(|name| name.as_bytes() == key.as_ref())
            {
                links.push((name, attribute_value(&attribute)?));
            }
        }
        Ok(())
    }
    let mut reader = Reader::from_str(xml);
    reader.config_mut().check_end_names = false;
    reader.config_mut().allow_unmatched_ends = true;
    let mut links = Vec::new();
    let mut open: Option<(&'static str, String)> = None;
    loop {
        match reader.read_event()? {
            Event::Start(element) => {
                link_attributes(&element, &mut links)?;
                let local = element.local_name();
                open = LINK_ELEMENTS
                    .iter()
                    .find(|name| name.as_bytes() == local.as_ref())
                    .map(|name| (*name, String::new()));
            }
            Event::Empty(element) => link_attributes(&element, &mut links)?,
            event @ (Event::Text(_) | Event::GeneralRef(_)) => {
                if let Some((_, formula)) = open.as_mut() {
                    formula.push_str(&crate::ooxml::event_text(&event)?);
                }
            }
            Event::End(_) => links.extend(open.take()),
            Event::Eof => break,
            _ => {}
        }
    }
    links.retain_mut(|(_, formula)| {
        *formula = formula.trim().to_string();
        !formula.is_empty()
    });
    Ok(links)
}

/// A table part's ranges (every `ref`: the table's, its autoFilter's, its
/// sort's) and its column formulas (`calculatedColumnFormula`,
/// `totalsRowFormula`).
struct TableAnchors {
    ranges: Vec<String>,
    formulas: Vec<String>,
}

fn table_anchors(xml: &str) -> SurgeryResult<TableAnchors> {
    let mut ranges = Vec::new();
    let mut reader = Reader::from_str(xml);
    loop {
        match reader.read_event()? {
            Event::Start(element) | Event::Empty(element) => {
                for attribute in element.attributes() {
                    let attribute = attribute?;
                    if attribute.key.as_ref() == b"ref" {
                        ranges.push(attribute_value(&attribute)?);
                    }
                }
            }
            Event::Eof => break,
            _ => {}
        }
    }
    let formulas = formula_texts(xml, &[b"calculatedColumnFormula", b"totalsRowFormula"])?;
    Ok(TableAnchors { ranges, formulas })
}

/// What the moved sheet's steps reach in one `<tablePart>`'s table, or
/// `None` when they leave it alone: no range of it moves and no column
/// formula names moved cells, so the table part passes through
/// byte-identical. A table that cannot be resolved or read counts as
/// reached.
fn table_reached(element_xml: &str, input: &SheetAnchors<'_>) -> SurgeryResult<Option<String>> {
    let Some(part) = relationship_part(element_xml, input)? else {
        return Ok(Some(format!(
            "a tablePart without its part ({element_xml})"
        )));
    };
    let anchors = match (input.read_part)(part).and_then(|xml| table_anchors(&xml)) {
        Ok(anchors) => anchors,
        Err(error) => return Ok(Some(format!("{part} could not be read: {error}"))),
    };
    if anchors.ranges.is_empty() {
        return Ok(Some(format!("{part} has no ref")));
    }
    let reached = anchors
        .ranges
        .iter()
        .find(|range| range_moves(input.maps, parse_range(range)))
        .or_else(|| {
            anchors
                .formulas
                .iter()
                .find(|formula| names_moved_cells(formula, input.moved_sheets, Some(input.maps)))
        });
    Ok(reached.map(|anchor| format!("{part} ({anchor})")))
}

/// A sheet that did not move keeps its tables, but their column formulas
/// can point into a moved sheet: each such formula stays and is named.
fn warn_table_formulas(input: &SheetAnchors<'_>, out: &mut RemappedAnchors) {
    let tables = input
        .relationships
        .iter()
        .filter(|(_, kind, _)| kind.ends_with("/table"));
    for (_, _, part) in tables {
        let formulas = (input.read_part)(part).and_then(|xml| {
            if xml.contains('!') {
                table_anchors(&xml).map(|anchors| anchors.formulas)
            } else {
                Ok(Vec::new())
            }
        });
        match formulas {
            Ok(formulas) => {
                for formula in formulas {
                    if !input.moved_sheets.stale_targets(&formula).is_empty() {
                        let subject = format!("{part} ({formula})");
                        out.keep(input.sheet, KeptAnchor::MovedSheetReference, subject);
                    }
                }
            }
            Err(error) => {
                let subject = format!("{part} could not be checked: {error}");
                out.keep(input.sheet, KeptAnchor::MovedSheetReference, subject);
            }
        }
    }
}

// ── Notes ──────────────────────────────────────────────────────────

/// Legacy notes move only as a pair: the comments part's `<comment ref>`
/// and the VML Note shape's `<x:Row>`/`<x:Column>` (0-based), plus its
/// `<x:Anchor>` box when it has one (openpyxl writes none). A note whose
/// cell was deleted drops from both parts. Anything that keeps the pairing
/// from being certain (threaded comments, other VML objects, an unreadable
/// part, a comment without its shape) keeps every note and says why.
fn remap_notes(
    element_xml: &str,
    input: &SheetAnchors<'_>,
    out: &mut RemappedAnchors,
) -> SurgeryResult<()> {
    let sheet = input.sheet;
    if input.part_of_type("/threadedComment").is_some() {
        out.keep(sheet, KeptAnchor::ThreadedComments, "threadedComments");
        return Ok(());
    }
    let comments_part = input.part_of_type("/comments");
    let Some(vml_part) = relationship_part(element_xml, input)? else {
        if let Some(comments_part) = comments_part {
            let subject = format!("{comments_part} has no VML drawing");
            out.keep(sheet, KeptAnchor::Notes, subject);
        }
        return Ok(());
    };
    // Whatever an unreadable VML part holds stays where it is: the notes,
    // or (with no comments part) its pictures and controls.
    let unreadable = match comments_part {
        Some(_) => KeptAnchor::Notes,
        None => KeptAnchor::PictureOrShapeAnchors,
    };
    let vml = match (input.read_part)(vml_part) {
        Ok(vml) => vml,
        Err(error) => {
            out.keep(
                sheet,
                unreadable,
                format!("{vml_part} could not be read: {error}"),
            );
            return Ok(());
        }
    };
    // quick-xml drops a leading BOM without advancing
    // `buffer_position()`, so spans are taken on the BOM-free body and the
    // BOM is written back in front of it.
    let (vml_bom, vml_body) = split_bom(&vml);
    let shapes = match vml_client_shapes(vml_body) {
        Ok(shapes) => shapes,
        Err(error) => {
            out.keep(
                sheet,
                unreadable,
                format!("{vml_part} could not be read: {error}"),
            );
            return Ok(());
        }
    };
    let others: BTreeSet<&str> = shapes
        .iter()
        .map(|shape| shape.object_type.as_str())
        .filter(|kind| vml_object(kind) != VmlObject::Note)
        .collect();
    if !others.is_empty() {
        let mut held: Vec<&str> = Vec::new();
        for kind in others {
            let (anchor, subject, words) = match vml_object(kind) {
                VmlObject::FormControl => (
                    KeptAnchor::FormControls,
                    vml_part.to_string(),
                    "form controls",
                ),
                VmlObject::PictureOrObject => (
                    KeptAnchor::PictureOrShapeAnchors,
                    format!("{vml_part} picture or embedded-object placeholder"),
                    "a picture or embedded object",
                ),
                VmlObject::Note | VmlObject::Other => (
                    KeptAnchor::UnrecognizedElement,
                    format!("{vml_part} ObjectType={kind:?}"),
                    "other shapes",
                ),
            };
            out.keep(sheet, anchor, subject);
            if !held.contains(&words) {
                held.push(words);
            }
        }
        if comments_part.is_some() {
            let subject = format!("{vml_part} also holds {}", held.join(" and "));
            out.keep(sheet, KeptAnchor::Notes, subject);
        }
        return Ok(());
    }
    let Some(comments_part) = comments_part else {
        if !shapes.is_empty() {
            let subject = format!("{vml_part} has note shapes without comments");
            out.keep(sheet, KeptAnchor::Notes, subject);
        }
        return Ok(());
    };
    let comments_xml = match (input.read_part)(comments_part) {
        Ok(xml) => xml,
        Err(error) => {
            let subject = format!("{comments_part} could not be read: {error}");
            out.keep(sheet, KeptAnchor::Notes, subject);
            return Ok(());
        }
    };
    let (comments_bom, comments_body) = split_bom(&comments_xml);
    let comments = match comment_refs(comments_body) {
        Ok(comments) => comments,
        Err(error) => {
            let subject = format!("{comments_part} could not be read: {error}");
            out.keep(sheet, KeptAnchor::Notes, subject);
            return Ok(());
        }
    };
    let pairs = match pair_notes(&comments, &shapes, comments_part, vml_part) {
        Ok(pairs) => pairs,
        Err(reason) => {
            out.keep(sheet, KeptAnchor::Notes, reason);
            return Ok(());
        }
    };

    let mut comment_edits = Vec::new();
    let mut shape_edits = Vec::new();
    for (comment, shape) in pairs {
        let col = current(&input.maps.cols, comment.col, MAX_COLS);
        let row = current(&input.maps.rows, comment.row, MAX_ROWS);
        match col.zip(row) {
            None => {
                comment_edits.push((comment.span.clone(), String::new()));
                shape_edits.push((shape.span, String::new()));
            }
            Some(position) if position == (comment.col, comment.row) => {}
            Some((col, row)) => {
                let reference = cell_reference(col as u32, row as u32);
                comment_edits.push((comment.ref_span.clone(), reference));
                shape_edits.push((shape.row, (row - 1).to_string()));
                shape_edits.push((shape.column, (col - 1).to_string()));
                if let Some((span, values)) = shape.anchor {
                    let anchor = shifted_vml_anchor(values, col - comment.col, row - comment.row);
                    shape_edits.push((span, anchor));
                }
            }
        }
    }
    if comment_edits.is_empty() {
        return Ok(());
    }
    let comments = format!("{comments_bom}{}", splice(comments_body, comment_edits));
    out.parts.push((comments_part.to_string(), comments));
    let vml = format!("{vml_bom}{}", splice(vml_body, shape_edits));
    out.parts.push((vml_part.to_string(), vml));
    Ok(())
}

/// A leading UTF-8 byte-order mark (or nothing) and the text after it.
fn split_bom(text: &str) -> (&str, &str) {
    match text.strip_prefix(BOM) {
        Some(body) => (&text[..BOM.len_utf8()], body),
        None => ("", text),
    }
}

/// A `<comment>` of the legacy comments part.
struct CommentRef {
    span: Range<usize>,
    ref_span: Range<usize>,
    col: i64,
    row: i64,
}

fn comment_refs(xml: &str) -> SurgeryResult<Vec<CommentRef>> {
    let cell = |element: &BytesStart<'_>| -> SurgeryResult<(Range<usize>, i64, i64)> {
        let Some((span, reference)) = attribute_span(xml, element, b"ref")? else {
            return Err("a <comment> has no ref".into());
        };
        match parse_range(&reference) {
            Some(range) if range.is_single_cell() => Ok((span, range.col1, range.row1)),
            _ => Err(format!("comment ref '{reference}' is not one cell").into()),
        }
    };
    let mut reader = Reader::from_str(xml);
    let mut comments = Vec::new();
    let mut open = None;
    loop {
        let start = reader.buffer_position() as usize;
        match reader.read_event()? {
            Event::Start(element) if element.local_name().as_ref() == b"comment" => {
                open = Some((start, cell(&element)?));
            }
            Event::Empty(element) if element.local_name().as_ref() == b"comment" => {
                let (ref_span, col, row) = cell(&element)?;
                comments.push(CommentRef {
                    span: start..reader.buffer_position() as usize,
                    ref_span,
                    col,
                    row,
                });
            }
            Event::End(element) if element.local_name().as_ref() == b"comment" => {
                if let Some((start, (ref_span, col, row))) = open.take() {
                    comments.push(CommentRef {
                        span: start..reader.buffer_position() as usize,
                        ref_span,
                        col,
                        row,
                    });
                }
            }
            Event::Eof => return Ok(comments),
            _ => {}
        }
    }
}

/// A VML `<v:shape>` with `<x:ClientData>`: its 0-based `<x:Row>` and
/// `<x:Column>` text and its `<x:Anchor>` text, with their spans.
#[derive(Debug, Default)]
struct VmlShape {
    span: Range<usize>,
    object_type: String,
    row: Option<(Range<usize>, String)>,
    column: Option<(Range<usize>, String)>,
    anchor: Option<(Range<usize>, String)>,
}

/// VML is lenient legacy markup, so end-tag names are not checked. Shapes
/// without `<x:ClientData>` (header images, shape types) are neither notes
/// nor controls and are skipped. Spans are only right on BOM-free text.
fn vml_client_shapes(vml: &str) -> SurgeryResult<Vec<VmlShape>> {
    #[derive(Clone, Copy)]
    enum Field {
        Row,
        Column,
        Anchor,
    }
    let mut reader = Reader::from_str(vml);
    reader.config_mut().check_end_names = false;
    reader.config_mut().allow_unmatched_ends = true;
    let mut shapes = Vec::new();
    // The open shape, and whether it has client data.
    let mut current: Option<(VmlShape, bool)> = None;
    let mut field = None;
    // The open field's text so far, and where it lies in `vml`: a reference
    // such as `&#32;` splits it into several events.
    let mut field_text: Option<(Range<usize>, String)> = None;
    loop {
        let start = reader.buffer_position() as usize;
        match reader.read_event()? {
            Event::Start(element) => match element.local_name().as_ref() {
                b"shape" => {
                    let shape = VmlShape {
                        span: start..start,
                        ..VmlShape::default()
                    };
                    current = Some((shape, false));
                }
                b"ClientData" => {
                    if let Some((shape, client)) = current.as_mut() {
                        *client = true;
                        shape.object_type = object_type(&element)?;
                    }
                }
                b"Row" => field = Some(Field::Row),
                b"Column" => field = Some(Field::Column),
                b"Anchor" => field = Some(Field::Anchor),
                _ => {}
            },
            Event::Empty(element) if element.local_name().as_ref() == b"ClientData" => {
                if let Some((shape, client)) = current.as_mut() {
                    *client = true;
                    shape.object_type = object_type(&element)?;
                }
            }
            event @ (Event::Text(_) | Event::GeneralRef(_)) => {
                if field.is_some() && current.is_some() {
                    let (span, text) =
                        field_text.get_or_insert_with(|| (start..start, String::new()));
                    span.end = reader.buffer_position() as usize;
                    text.push_str(&crate::ooxml::event_text(&event)?);
                }
            }
            Event::End(element) => match element.local_name().as_ref() {
                b"shape" => {
                    if let Some((mut shape, client)) = current.take() {
                        shape.span.end = reader.buffer_position() as usize;
                        if client {
                            shapes.push(shape);
                        }
                    }
                }
                b"Row" | b"Column" | b"Anchor" => {
                    if let (Some(field), Some((shape, _)), Some((span, text))) =
                        (field.take(), current.as_mut(), field_text.take())
                    {
                        // The value alone: Excel indents `<x:Anchor>`'s text, and
                        // a splice keeps that whitespace as written.
                        let value = Some((trimmed_span(vml, span), text));
                        match field {
                            Field::Row => shape.row = value,
                            Field::Column => shape.column = value,
                            Field::Anchor => shape.anchor = value,
                        }
                    }
                }
                _ => {}
            },
            Event::Eof => return Ok(shapes),
            _ => {}
        }
    }
}

/// `span` of `text` without its leading and trailing whitespace.
fn trimmed_span(text: &str, span: Range<usize>) -> Range<usize> {
    let raw = &text[span.clone()];
    let start = span.start + (raw.len() - raw.trim_start().len());
    start..start + raw.trim().len()
}

fn object_type(element: &BytesStart<'_>) -> SurgeryResult<String> {
    for attribute in element.attributes() {
        let attribute = attribute?;
        if attribute.key.as_ref() == b"ObjectType" {
            return attribute_value(&attribute);
        }
    }
    Ok(String::new())
}

/// What a VML `<x:ClientData ObjectType>` is. Notes move; anything else in
/// the part pins the notes in place and is named for what it is.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum VmlObject {
    Note,
    /// Button, Checkbox, Drop (combo box), List, Radio, Scroll, Spin, GBox
    /// (group box), Label, Edit, and Dialog.
    FormControl,
    /// `Pict`: a picture, or an embedded OLE object's placeholder image.
    PictureOrObject,
    /// Any other object type.
    Other,
}

fn vml_object(object_type: &str) -> VmlObject {
    match object_type {
        "Note" => VmlObject::Note,
        "Button" | "Checkbox" | "Drop" | "List" | "Radio" | "Scroll" | "Spin" | "GBox"
        | "Label" | "Edit" | "Dialog" => VmlObject::FormControl,
        "Pict" => VmlObject::PictureOrObject,
        _ => VmlObject::Other,
    }
}

/// A Note shape whose position fields parsed.
struct NoteShape {
    span: Range<usize>,
    row: Range<usize>,
    column: Range<usize>,
    /// `<x:Anchor>`, which is optional: openpyxl writes none.
    anchor: Option<(Range<usize>, [i64; 8])>,
}

/// Pair every comment with the one Note shape at its cell, or say which
/// pairing condition failed.
fn pair_notes<'c>(
    comments: &'c [CommentRef],
    shapes: &[VmlShape],
    comments_part: &str,
    vml_part: &str,
) -> Result<Vec<(&'c CommentRef, NoteShape)>, String> {
    if comments.len() != shapes.len() {
        return Err(format!(
            "{comments_part} has {} comment(s) but {vml_part} has {} Note shape(s)",
            comments.len(),
            shapes.len()
        ));
    }
    let mut by_cell = HashMap::new();
    for shape in shapes {
        let (Some((row_span, row)), Some((column_span, column))) = (&shape.row, &shape.column)
        else {
            return Err(format!(
                "a Note shape in {vml_part} has no <x:Row> or <x:Column>"
            ));
        };
        let (Ok(row), Ok(column)) = (row.trim().parse::<i64>(), column.trim().parse::<i64>())
        else {
            return Err(format!(
                "a Note shape in {vml_part} has an unreadable <x:Row> or <x:Column>"
            ));
        };
        let anchor = match &shape.anchor {
            None => None,
            Some((span, text)) => {
                let values: Option<Vec<i64>> = text
                    .split(',')
                    .map(|value| value.trim().parse().ok())
                    .collect();
                let Some(values) = values.and_then(|values| <[i64; 8]>::try_from(values).ok())
                else {
                    return Err(format!(
                        "a Note shape in {vml_part} has an unreadable <x:Anchor>"
                    ));
                };
                Some((span.clone(), values))
            }
        };
        let note = NoteShape {
            span: shape.span.clone(),
            row: row_span.clone(),
            column: column_span.clone(),
            anchor,
        };
        if by_cell.insert((column, row), note).is_some() {
            return Err(format!("two Note shapes in {vml_part} sit on one cell"));
        }
    }
    let mut pairs = Vec::with_capacity(comments.len());
    for comment in comments {
        let Some(shape) = by_cell.remove(&(comment.col - 1, comment.row - 1)) else {
            let cell = cell_reference(comment.col as u32, comment.row as u32);
            return Err(format!(
                "the comment on {cell} has no Note shape at its cell in {vml_part}"
            ));
        };
        pairs.push((comment, shape));
    }
    Ok(pairs)
}

/// `<x:Anchor>` is "LeftColumn, LeftOffset, TopRow, TopOffset, RightColumn,
/// RightOffset, BottomRow, BottomOffset"; the note box moves with its cell.
fn shifted_vml_anchor(mut values: [i64; 8], col_delta: i64, row_delta: i64) -> String {
    for index in [0, 4] {
        values[index] = (values[index] + col_delta).max(0);
    }
    for index in [2, 6] {
        values[index] = (values[index] + row_delta).max(0);
    }
    values
        .iter()
        .map(i64::to_string)
        .collect::<Vec<_>>()
        .join(", ")
}

// ── XML plumbing ───────────────────────────────────────────────────

/// One top-level element of a worksheet tail.
struct TailElement {
    /// Qualified name as written, for warnings.
    name: String,
    local: String,
    span: Range<usize>,
}

/// The elements between `</sheetData>` and `</worksheet>`.
fn top_level_elements(tail: &str) -> SurgeryResult<Vec<TailElement>> {
    let mut reader = Reader::from_str(tail);
    // The tail starts mid-document and ends with the worksheet's own close,
    // an end tag with no start in the tail.
    reader.config_mut().check_end_names = false;
    reader.config_mut().allow_unmatched_ends = true;
    let mut elements = Vec::new();
    let mut open: Option<TailElement> = None;
    let mut depth = 0usize;
    loop {
        let start = reader.buffer_position() as usize;
        match reader.read_event()? {
            Event::Start(element) => {
                if depth == 0 {
                    open = Some(TailElement {
                        name: qualified_name(&element),
                        local: local_name(&element),
                        span: start..start,
                    });
                }
                depth += 1;
            }
            Event::Empty(element) if depth == 0 => {
                elements.push(TailElement {
                    name: qualified_name(&element),
                    local: local_name(&element),
                    span: start..reader.buffer_position() as usize,
                });
            }
            Event::End(_) => {
                if depth == 0 {
                    return Ok(elements);
                }
                depth -= 1;
                if depth == 0 {
                    if let Some(mut element) = open.take() {
                        element.span.end = reader.buffer_position() as usize;
                        elements.push(element);
                    }
                }
            }
            Event::Eof => return Ok(elements),
            _ => {}
        }
    }
}

fn qualified_name(element: &BytesStart<'_>) -> String {
    String::from_utf8_lossy(element.name().as_ref()).into_owned()
}

fn local_name(element: &BytesStart<'_>) -> String {
    String::from_utf8_lossy(element.local_name().as_ref()).into_owned()
}

/// A direct child of a container element.
struct Child {
    local: String,
    span: Range<usize>,
    /// The child's start tag.
    tag: Range<usize>,
}

/// The container's start tag and its direct children.
fn child_elements(xml: &str) -> SurgeryResult<(Range<usize>, Vec<Child>)> {
    let mut reader = Reader::from_str(xml);
    let mut root = 0..0;
    let mut depth = 0usize;
    let mut open: Option<Child> = None;
    let mut children = Vec::new();
    loop {
        let start = reader.buffer_position() as usize;
        match reader.read_event()? {
            Event::Start(element) => {
                depth += 1;
                let tag = start..reader.buffer_position() as usize;
                match depth {
                    1 => root = tag,
                    2 => {
                        let local = local_name(&element);
                        open = Some(Child {
                            local,
                            span: tag.clone(),
                            tag,
                        });
                    }
                    _ => {}
                }
            }
            Event::Empty(element) => {
                let tag = start..reader.buffer_position() as usize;
                match depth {
                    0 => root = tag,
                    1 => {
                        let local = local_name(&element);
                        children.push(Child {
                            local,
                            span: tag.clone(),
                            tag,
                        });
                    }
                    _ => {}
                }
            }
            Event::End(_) => {
                if depth == 2 {
                    if let Some(mut child) = open.take() {
                        child.span.end = reader.buffer_position() as usize;
                        children.push(child);
                    }
                }
                depth = depth.saturating_sub(1);
            }
            Event::Eof => return Ok((root, children)),
            _ => {}
        }
    }
}

/// Drop a container whose children were all removed; otherwise apply the
/// edits and correct its `count` when children dropped.
fn finish_container(
    xml: &str,
    root: &Range<usize>,
    total: usize,
    surviving: usize,
    mut edits: Vec<Edit>,
) -> SurgeryResult<Option<String>> {
    if total > 0 && surviving == 0 {
        return Ok(Some(String::new()));
    }
    if edits.is_empty() {
        return Ok(None);
    }
    if surviving != total {
        let tag = start_tag(xml, root)?;
        if let Some((span, _)) = attribute_span(xml, &tag, b"count")? {
            edits.push((span, surviving.to_string()));
        }
    }
    Ok(Some(splice(xml, edits)))
}

/// The start tag at `tag`, borrowed from `xml` so attribute values keep
/// their position in it.
fn start_tag<'x>(xml: &'x str, tag: &Range<usize>) -> SurgeryResult<BytesStart<'x>> {
    let mut reader = Reader::from_str(&xml[tag.clone()]);
    match reader.read_event()? {
        Event::Start(element) | Event::Empty(element) => Ok(element),
        _ => Err("expected a start tag".into()),
    }
}

/// An attribute's decoded value and the byte span of its raw value inside
/// `source`, so a remap can splice it without re-serializing the tag.
pub(super) fn attribute_span(
    source: &str,
    element: &BytesStart<'_>,
    name: &[u8],
) -> SurgeryResult<Option<(Range<usize>, String)>> {
    for attribute in element.attributes() {
        let attribute = attribute?;
        if attribute.key.as_ref() != name {
            continue;
        }
        let Cow::Borrowed(raw) = &attribute.value else {
            return Err("attribute value is not borrowed from its part".into());
        };
        let start = (raw.as_ptr() as usize)
            .checked_sub(source.as_ptr() as usize)
            .filter(|start| start + raw.len() <= source.len())
            .ok_or("attribute value lies outside its part")?;
        return Ok(Some((
            start..start + raw.len(),
            attribute_value(&attribute)?,
        )));
    }
    Ok(None)
}

/// The part behind an element's `r:id`, from the sheet's relationships.
fn relationship_part<'i>(
    element_xml: &str,
    input: &'i SheetAnchors<'_>,
) -> SurgeryResult<Option<&'i str>> {
    let tag = start_tag(element_xml, &(0..element_xml.len()))?;
    for attribute in tag.attributes() {
        let attribute = attribute?;
        if attribute.key.as_ref().ends_with(b":id") {
            let id = attribute_value(&attribute)?;
            return Ok(input
                .relationships
                .iter()
                .find(|(relationship, _, _)| *relationship == id)
                .map(|(_, _, part)| part.as_str()));
        }
    }
    Ok(None)
}

/// Apply non-overlapping edits in one ascending pass into a pre-sized
/// String: the bytes between edits are copied once, so length-changing
/// edits never move the rest of the text again.
pub(super) fn splice(xml: &str, mut edits: Vec<Edit>) -> String {
    edits.sort_by_key(|(range, _)| range.start);
    let inserted: usize = edits.iter().map(|(_, text)| text.len()).sum();
    let mut output = String::with_capacity(xml.len() + inserted);
    let mut copied = 0;
    for (range, text) in edits {
        output.push_str(&xml[copied..range.start]);
        output.push_str(&text);
        copied = range.end;
    }
    output.push_str(&xml[copied..]);
    output
}

#[cfg(test)]
mod tests {
    use super::*;

    const VML_DRAWING: &str =
        "http://schemas.openxmlformats.org/officeDocument/2006/relationships/vmlDrawing";
    const COMMENTS: &str =
        "http://schemas.openxmlformats.org/officeDocument/2006/relationships/comments";
    const THREADED: &str =
        "http://schemas.microsoft.com/office/2017/10/relationships/threadedComment";
    const DRAWING: &str =
        "http://schemas.openxmlformats.org/officeDocument/2006/relationships/drawing";
    const PIVOT_TABLE: &str =
        "http://schemas.openxmlformats.org/officeDocument/2006/relationships/pivotTable";
    const COMMENTS_PART: &str = "xl/comments1.xml";
    const VML_PART: &str = "xl/drawings/vmlDrawing1.vml";
    const NOTE_ANCHOR: &str = "2, 15, 0, 2, 4, 15, 4, 16";
    const NOTE_COMMENTS: &str = concat!(
        r#"<comments><authors><author>A</author></authors><commentList>"#,
        r#"<comment ref="B2" authorId="0"><text><t>first</t></text></comment>"#,
        r#"<comment ref="D5" authorId="0"><text><t>second</t></text></comment>"#,
        r#"</commentList></comments>"#,
    );
    /// A reference-free rule.
    const RULE: &str = r#"<cfRule type="cellIs" dxfId="0" priority="1" operator="greaterThan"><formula>5</formula></cfRule>"#;

    /// CT_Worksheet's children after `<sheetData>`, in schema order.
    const WORKSHEET_TAIL: &[&str] = &[
        "sheetCalcPr",
        "sheetProtection",
        "protectedRanges",
        "scenarios",
        "autoFilter",
        "sortState",
        "dataConsolidate",
        "customSheetViews",
        "mergeCells",
        "phoneticPr",
        "conditionalFormatting",
        "dataValidations",
        "hyperlinks",
        "printOptions",
        "pageMargins",
        "pageSetup",
        "headerFooter",
        "rowBreaks",
        "colBreaks",
        "customProperties",
        "cellWatches",
        "ignoredErrors",
        "smartTags",
        "drawing",
        "legacyDrawing",
        "legacyDrawingHF",
        "drawingHF",
        "picture",
        "oleObjects",
        "controls",
        "webPublishItems",
        "tableParts",
        "extLst",
    ];

    /// Worksheet relationship types (ECMA-376 plus Office extensions), by
    /// the last segment of the type URI.
    const WORKSHEET_RELATIONSHIPS: &[&str] = &[
        "comments",
        "vmlDrawing",
        "drawing",
        "hyperlink",
        "image",
        "printerSettings",
        "customProperty",
        "table",
        "oleObject",
        "package",
        "control",
        "ctrlProp",
        "threadedComment",
        "slicer",
        "timeline",
        "pivotTable",
        "queryTable",
        "tableSingleCells",
        "namedSheetView",
    ];

    fn rows_inserted(at: u32, count: u32) -> SheetMaps {
        let mut maps = SheetMaps::identity();
        maps.rows.insert(at, count);
        maps
    }

    fn rows_deleted(at: u32, count: u32) -> SheetMaps {
        let mut maps = SheetMaps::identity();
        maps.rows.delete(at, count);
        maps
    }

    fn cols_inserted(at: u32, count: u32) -> SheetMaps {
        let mut maps = SheetMaps::identity();
        maps.cols.insert(at, count);
        maps
    }

    /// Rows inserted (`+`) and deleted (`-`), in this order.
    fn rows_after(steps: &[(char, u32, u32)]) -> SheetMaps {
        let mut maps = SheetMaps::identity();
        for &(kind, at, count) in steps {
            if kind == '+' {
                maps.rows.insert(at, count);
            } else {
                maps.rows.delete(at, count);
            }
        }
        maps
    }

    /// Where an original range lands, or "deleted".
    fn moved(maps: &SheetMaps, range: &str) -> String {
        remap_range(maps, parse_range(range).unwrap())
            .map(format_range)
            .unwrap_or_else(|| "deleted".to_string())
    }

    /// Every cell of a moved sheet shifts: a row and a column inserted at 1.
    fn shifted() -> SheetMaps {
        let mut maps = rows_inserted(1, 1);
        maps.cols.insert(1, 1);
        maps
    }

    /// The `moved` sheets of `order` moved, each by [`shifted`].
    fn moved_sheets(order: &[&str], moved: &[&str]) -> MovedSheets {
        let mut sheets = MovedSheets::new(order.iter().map(|name| name.to_string()).collect());
        for name in moved {
            sheets.push(name.to_string(), name.to_string(), shifted());
        }
        sheets
    }

    fn reader(parts: &[(&str, &str)]) -> impl Fn(&str) -> SurgeryResult<String> {
        let parts: HashMap<String, String> = parts
            .iter()
            .map(|(name, xml)| (name.to_string(), xml.to_string()))
            .collect();
        move |name: &str| {
            parts
                .get(name)
                .cloned()
                .ok_or_else(|| format!("no part {name}").into())
        }
    }

    /// Remap `tail` as the tail of the moved sheet "Data".
    fn remap(
        tail: &str,
        maps: &SheetMaps,
        relationships: &[(String, String, String)],
        parts: &[(&str, &str)],
    ) -> SurgeryResult<RemappedAnchors> {
        remap_charts(tail, maps, relationships, parts, &[])
    }

    fn remap_charts(
        tail: &str,
        maps: &SheetMaps,
        relationships: &[(String, String, String)],
        parts: &[(&str, &str)],
        modeled_charts: &[SpreadsheetImportedChartOrigin],
    ) -> SurgeryResult<RemappedAnchors> {
        let sheet_xml = format!("<worksheet><sheetData/>{tail}</worksheet>");
        let read_part = reader(parts);
        let mut moved = MovedSheets::new(vec!["Data".to_string(), "Other".to_string()]);
        moved.push("Data".to_string(), "Data".to_string(), maps.clone());
        let input = SheetAnchors {
            sheet: "Data",
            maps,
            moved_sheets: &moved,
            relationships,
            modeled_charts,
            read_part: &read_part,
        };
        remap_sheet_anchors(&sheet_xml, &input)
    }

    /// The workbook-level warnings over in-memory parts, sorted, as
    /// (sheet, anchor, subject).
    fn workbook_kept(
        workbook_xml: &str,
        moved: &MovedSheets,
        parts: &[(&str, &str)],
        modeled_charts: &[SpreadsheetImportedChartOrigin],
    ) -> Vec<(String, KeptAnchor, String)> {
        let read_part = reader(parts);
        let names: Vec<String> = parts.iter().map(|(name, _)| name.to_string()).collect();
        let pivot_caches: Vec<String> = names
            .iter()
            .filter(|name| name.starts_with("xl/pivotCache/"))
            .cloned()
            .collect();
        let chart_parts: Vec<String> = names
            .iter()
            .filter(|name| is_chart_part(name))
            .cloned()
            .collect();
        let input = WorkbookAnchors {
            workbook_xml,
            moved_sheets: moved,
            pivot_caches: &pivot_caches,
            chart_parts: &chart_parts,
            modeled_charts,
            read_part: &read_part,
        };
        let mut kept: Vec<_> = warn_workbook_anchors(&input)
            .unwrap()
            .into_iter()
            .map(|warning| (warning.sheet, warning.anchor, warning.subject))
            .collect();
        kept.sort();
        kept
    }

    /// The warnings for `sheet_xml` as the unmoved sheet `sheet`, with its
    /// relationships and in-memory parts.
    fn unmoved_kept(
        sheet: &str,
        sheet_xml: &str,
        moved: &MovedSheets,
        relationships: &[(String, String, String)],
        parts: &[(&str, &str)],
    ) -> Vec<KeptAnchorWarning> {
        let maps = SheetMaps::identity();
        let read_part = reader(parts);
        let input = SheetAnchors {
            sheet,
            maps: &maps,
            moved_sheets: moved,
            relationships,
            modeled_charts: &[],
            read_part: &read_part,
        };
        warn_unmoved_sheet(sheet_xml, &input).unwrap()
    }

    fn warning(sheet: &str, anchor: KeptAnchor, subject: &str) -> (String, KeptAnchor, String) {
        (sheet.to_string(), anchor, subject.to_string())
    }

    /// The remapped tail without the worksheet's own close tag.
    fn tail_of(remapped: &RemappedAnchors) -> Option<&str> {
        remapped.tail.as_deref()?.strip_suffix("</worksheet>")
    }

    fn kept(remapped: &RemappedAnchors) -> Vec<(KeptAnchor, &str)> {
        remapped
            .warnings
            .iter()
            .map(|warning| (warning.anchor, warning.subject.as_str()))
            .collect()
    }

    fn part<'r>(remapped: &'r RemappedAnchors, name: &str) -> &'r str {
        let (_, xml) = remapped
            .parts
            .iter()
            .find(|(part, _)| part == name)
            .expect("the part was rewritten");
        xml
    }

    fn relationship(id: &str, kind: &str, part: &str) -> (String, String, String) {
        (id.to_string(), kind.to_string(), part.to_string())
    }

    fn note_relationships(extra: Option<&str>) -> Vec<(String, String, String)> {
        let mut relationships = vec![
            relationship("rId1", VML_DRAWING, VML_PART),
            relationship("rId2", COMMENTS, COMMENTS_PART),
        ];
        if let Some(kind) = extra {
            relationships.push(relationship("rId3", kind, "xl/threadedComments/t1.xml"));
        }
        relationships
    }

    fn note_shape(row: u32, column: u32, anchor: &str, object_type: &str) -> String {
        format!(
            r##"<v:shape type="#_x0000_t202"><x:ClientData ObjectType="{object_type}"><x:MoveWithCells/><x:Anchor>{anchor}</x:Anchor><x:AutoFill>False</x:AutoFill><x:Row>{row}</x:Row><x:Column>{column}</x:Column></x:ClientData></v:shape>"##
        )
    }

    fn vml(shapes: &[String]) -> String {
        format!(
            r#"<xml xmlns:v="urn:schemas-microsoft-com:vml" xmlns:x="urn:schemas-microsoft-com:office:excel">{}</xml>"#,
            shapes.concat()
        )
    }

    /// Excel's range semantics: an insert at or above a range shifts it, an
    /// insert strictly inside expands it, a delete shrinks it, a fully
    /// deleted range disappears, and a whole column stays whole.
    #[test]
    fn ranges_follow_excel_insert_and_delete_semantics() {
        let insert = rows_inserted(3, 2);
        assert_eq!(moved(&insert, "B3:C5"), "B5:C7");
        assert_eq!(moved(&insert, "B1:C2"), "B1:C2");
        assert_eq!(moved(&insert, "B2:C5"), "B2:C7");
        assert_eq!(moved(&insert, "A1:A1048576"), "A1:A1048576");
        assert_eq!(moved(&insert, "A2:A1048576"), "A2:A1048576");
        assert_eq!(moved(&insert, "A1048576"), "deleted");

        let delete = rows_deleted(3, 2);
        assert_eq!(moved(&delete, "B3:C4"), "deleted");
        assert_eq!(moved(&delete, "B2:C6"), "B2:C4");
        assert_eq!(moved(&delete, "B5:C6"), "B3:C4");
        assert_eq!(moved(&delete, "B4:C8"), "B3:C6");
        assert_eq!(moved(&delete, "A1:A1048576"), "A1:A1048576");

        let columns = cols_inserted(2, 1);
        assert_eq!(moved(&columns, "A1:C1"), "A1:D1");
        assert_eq!(moved(&columns, "$B$1"), "C1");
    }

    /// A range folds through the ledger's steps one at a time, so rows an
    /// insert added to it stay in it through a later delete: the composed
    /// map knows original rows only and cannot stand in for the steps.
    #[test]
    fn ranges_fold_through_each_structural_step_in_order() {
        // E3:E7 after the insert, E3:E5 after the delete.
        let maps = rows_after(&[('+', 4, 2), ('-', 3, 2)]);
        assert_eq!(moved(&maps, "E3:E5"), "E3:E5");
        // E3:E6, then E3:E5, then rows 4 and 5 go: E3 stays.
        let maps = rows_after(&[('+', 4, 1), ('-', 3, 1), ('-', 4, 2)]);
        assert_eq!(moved(&maps, "E3:E5"), "E3");
        let tail = format!(
            r#"<conditionalFormatting sqref="E3:E5">{RULE}</conditionalFormatting><dataValidations count="1"><dataValidation type="whole" sqref="F3:F5"><formula1>1</formula1></dataValidation></dataValidations>"#
        );
        let remapped = remap(&tail, &maps, &[], &[]).unwrap();
        let shifted = tail_of(&remapped).expect("both stay, shrunk");
        assert!(
            shifted.contains(r#"<conditionalFormatting sqref="E3">"#),
            "{shifted}"
        );
        assert!(
            shifted.contains(r#"<dataValidation type="whole" sqref="F3">"#),
            "{shifted}"
        );
    }

    /// A sqref keeps its untouched pieces as written and loses only the
    /// pieces whose cells were all deleted; an unreadable piece blocks, and
    /// the rebuild it forces names what it loses.
    #[test]
    fn sqref_drops_only_deleted_pieces() {
        let maps = rows_deleted(3, 2);
        let feature = "conditional formatting";
        let remapped = remap_sqref("A1 B3:B4 C5:D6", &maps, "Data", feature).unwrap();
        assert_eq!(remapped.as_deref(), Some("A1 C3:D4"));
        let gone = remap_sqref("B3 B4", &maps, "Data", feature).unwrap();
        assert_eq!(gone.as_deref(), Some(""));
        let identity = SheetMaps::identity();
        assert_eq!(
            remap_sqref("A1 B3:B4", &identity, "Data", feature).unwrap(),
            None
        );
        let error = remap_sqref("A1 B3:", &maps, "Data", feature).unwrap_err();
        let blocked = error.downcast_ref::<AnchorRemapBlocked>().unwrap();
        assert_eq!(blocked.anchor, BlockedAnchor::UnparsedRange);
        assert_eq!(blocked.detail, "B3:");
        assert_eq!(blocked.lost_feature(), "conditional formatting on 'Data'");
        assert!(!blocked.loss_is_a_part());
    }

    /// Whole-column and whole-row sqref pieces (`A:A`, `1:1`) parse, stay
    /// whole across the other axis, and move or expand on their own.
    #[test]
    fn whole_bands_parse_and_move_only_on_their_own_axis() {
        assert_eq!(moved(&cols_inserted(1, 1), "A:A"), "B:B");
        assert_eq!(moved(&cols_inserted(2, 1), "$A:$C"), "A:D");
        assert_eq!(moved(&rows_inserted(1, 2), "A:A"), "A:A");
        assert_eq!(moved(&rows_inserted(1, 2), "3:5"), "5:7");
        assert_eq!(moved(&cols_inserted(1, 1), "3:5"), "3:5");
        assert_eq!(moved(&rows_deleted(4, 1), "$3:$5"), "3:4");
        assert_eq!(moved(&rows_deleted(3, 3), "3:5"), "deleted");
        let maps = cols_inserted(1, 1);
        let sqref = remap_sqref("A:A 2:2 C3", &maps, "Data", "conditional formatting").unwrap();
        assert_eq!(sqref.as_deref(), Some("B:B 2:2 D3"));
        // A whole-column rule on a moved sheet moves instead of blocking.
        let tail = format!(r#"<conditionalFormatting sqref="A:A">{RULE}</conditionalFormatting>"#);
        let remapped = remap(&tail, &maps, &[], &[]).unwrap();
        let expected =
            format!(r#"<conditionalFormatting sqref="B:B">{RULE}</conditionalFormatting>"#);
        assert_eq!(tail_of(&remapped), Some(expected.as_str()));
        assert!(remapped.warnings.is_empty());
    }

    /// Only a whole band sticks to the sheet edge. A range or merge that
    /// merely ends at the last row shrinks on delete like any other.
    #[test]
    fn only_whole_bands_stick_to_the_sheet_edge() {
        assert_eq!(
            moved(&rows_deleted(2000, 10), "A1000:A1048576"),
            "A1000:A1048566"
        );
        assert_eq!(moved(&rows_deleted(5, 1), "A1048576"), "A1048575");
        assert_eq!(moved(&rows_deleted(5, 1), "A1:A1048576"), "A1:A1048576");
        assert_eq!(moved(&rows_deleted(5, 1), "1:1048576"), "1:1048576");
        let tail = r#"<mergeCells count="1"><mergeCell ref="A1048570:B1048576"/></mergeCells>"#;
        let remapped = remap(tail, &rows_deleted(1_048_571, 2), &[], &[]).unwrap();
        let expected = r#"<mergeCells count="1"><mergeCell ref="A1048570:B1048574"/></mergeCells>"#;
        assert_eq!(tail_of(&remapped), Some(expected));
    }

    const FEATURE_TAIL: &str = concat!(
        r#"<mergeCells count="1"><mergeCell ref="A1:B2"/></mergeCells>"#,
        r#"<conditionalFormatting sqref="A2:A5"><cfRule type="cellIs" dxfId="0" priority="1" operator="greaterThan"><formula>5</formula></cfRule></conditionalFormatting>"#,
        r#"<hyperlinks><hyperlink ref="C3" location="'Data'!A1" display="Top"/></hyperlinks>"#,
        r#"<legacyDrawing r:id="rId1"/><tableParts count="1"><tablePart r:id="rId3"/></tableParts>"#,
    );

    /// Nothing moved anywhere: no part is read, no tail is rewritten, and no
    /// workbook-level anchor is parsed, whatever the workbook holds.
    #[test]
    fn identity_maps_keep_tail_and_note_parts_byte_identical() {
        let sheet_xml = format!("<worksheet><sheetData/>{FEATURE_TAIL}</worksheet>");
        let read_part = |name: &str| -> SurgeryResult<String> {
            panic!("an unmoved workbook must not read {name}")
        };
        let maps = SheetMaps::identity();
        let relationships = note_relationships(Some(PIVOT_TABLE));
        let nothing_moved = MovedSheets::default();
        let unmoved = SheetAnchors {
            sheet: "Data",
            maps: &maps,
            moved_sheets: &nothing_moved,
            relationships: &relationships,
            modeled_charts: &[],
            read_part: &read_part,
        };
        let remapped = remap_sheet_anchors(&sheet_xml, &unmoved).unwrap();
        assert!(remapped.tail.is_none() && remapped.parts.is_empty());
        assert!(remapped.warnings.is_empty());

        // Another sheet moved: this one still stays byte-identical, and only
        // its anchors into a moved sheet are checked. Of its parts it reads
        // only those that can hold a cell link (here the notes' VML, which
        // holds none).
        let other = moved_sheets(&["Data", "Other"], &["Other"]);
        let notes = vml(&[note_shape(1, 1, NOTE_ANCHOR, "Note")]);
        let read_links_only = |name: &str| -> SurgeryResult<String> {
            assert_eq!(
                name, VML_PART,
                "only a part that can hold a cell link is read"
            );
            Ok(notes.clone())
        };
        let other_moved = SheetAnchors {
            moved_sheets: &other,
            read_part: &read_links_only,
            ..unmoved
        };
        let remapped = remap_sheet_anchors(&sheet_xml, &other_moved).unwrap();
        assert!(remapped.tail.is_none() && remapped.parts.is_empty());
        assert!(remapped.warnings.is_empty());

        let workbook = r#"<workbook><definedNames><definedName name="X">Data!$A$1</definedName></definedNames></workbook>"#;
        let pivot_caches = ["xl/pivotCache/pivotCacheDefinition1.xml".to_string()];
        let chart_parts = ["xl/charts/chart1.xml".to_string()];
        let workbook_level = WorkbookAnchors {
            workbook_xml: workbook,
            moved_sheets: &nothing_moved,
            pivot_caches: &pivot_caches,
            chart_parts: &chart_parts,
            modeled_charts: &[],
            read_part: &read_part,
        };
        assert!(warn_workbook_anchors(&workbook_level).unwrap().is_empty());
        let ghost = unmoved_kept("Data", &sheet_xml, &nothing_moved, &[], &[]);
        assert!(ghost.is_empty());
    }

    #[test]
    fn merges_collapse_drop_and_fix_their_count() {
        let tail = concat!(
            r#"<mergeCells count="3"><mergeCell ref="A1:B2"/>"#,
            r#"<mergeCell ref="A3:A4"/><mergeCell ref="C5:D6"/></mergeCells>"#,
        );
        let remapped = remap(tail, &rows_deleted(4, 1), &[], &[]).unwrap();
        let expected = concat!(
            r#"<mergeCells count="2"><mergeCell ref="A1:B2"/>"#,
            r#"<mergeCell ref="C4:D5"/></mergeCells>"#,
        );
        assert_eq!(tail_of(&remapped), Some(expected));
        let remapped = remap(tail, &rows_deleted(1, 6), &[], &[]).unwrap();
        assert_eq!(tail_of(&remapped), Some(""));
    }

    #[test]
    fn every_worksheet_tail_element_and_relationship_has_a_policy() {
        for &name in WORKSHEET_TAIL {
            assert!(
                policy_for(Element(name)).is_some(),
                "{name} has no anchor policy"
            );
        }
        for name in ["dimension", "sheetViews"] {
            let policy = policy_for(Element(name));
            assert!(matches!(policy, Some(AnchorPolicy::Exempt(_))), "{name}");
        }
        // A relationship is named or exempt: the row of the element that
        // places its part moves or blocks it.
        for &kind in WORKSHEET_RELATIONSHIPS {
            let policy = policy_for(Relationship(kind));
            assert!(
                matches!(
                    policy,
                    Some(AnchorPolicy::Kept(_) | AnchorPolicy::Exempt(_))
                ),
                "{kind}: {policy:?}"
            );
        }
        // The table names these and nothing else, each once.
        let mut elements = Vec::new();
        let mut relationships = Vec::new();
        for (source, _) in ANCHOR_POLICIES {
            match source {
                Element(name) => elements.push(*name),
                Relationship(kind) => relationships.push(*kind),
            }
        }
        let rows = elements.len() + relationships.len();
        for names in [&mut elements, &mut relationships] {
            names.sort_unstable();
            names.dedup();
        }
        assert_eq!(elements.len(), WORKSHEET_TAIL.len() + 2);
        assert_eq!(relationships.len(), WORKSHEET_RELATIONSHIPS.len());
        assert_eq!(rows, elements.len() + relationships.len());
        // Anything else after <sheetData>, and any other relationship, is
        // kept and named.
        let future = [relationship(
            "rId9",
            "http://example.com/relationships/futurePart",
            "xl/future1.xml",
        )];
        let remapped = remap("<x:futureThing/>", &rows_inserted(1, 1), &future, &[]).unwrap();
        assert_eq!(remapped.tail, None);
        assert_eq!(
            kept(&remapped),
            [
                (KeptAnchor::UnrecognizedElement, "x:futureThing"),
                (
                    KeptAnchor::UnrecognizedRelationship,
                    "futurePart (xl/future1.xml)"
                ),
            ]
        );
    }

    #[test]
    fn reference_free_rules_shift_while_referencing_rules_stay_and_warn() {
        let tail = concat!(
            r#"<conditionalFormatting sqref="A2:A5"><cfRule type="cellIs" dxfId="0" priority="1" operator="greaterThan"><formula>5</formula></cfRule></conditionalFormatting>"#,
            r#"<conditionalFormatting sqref="B2:B5"><cfRule type="expression" dxfId="1" priority="2"><formula>$C2&gt;5</formula></cfRule></conditionalFormatting>"#,
            r#"<conditionalFormatting sqref="C2:C5"><cfRule type="colorScale" priority="3"><colorScale><cfvo type="num" val="$H$1"/><cfvo type="max"/><color rgb="FF63BE7B"/><color rgb="FFF8696B"/></colorScale></cfRule></conditionalFormatting>"#,
            r#"<dataValidations count="2"><dataValidation type="whole" sqref="D2"><formula1>1</formula1><formula2>10</formula2></dataValidation>"#,
            r#"<dataValidation type="list" sqref="E2"><formula1>$G$1:$G$3</formula1></dataValidation></dataValidations>"#,
        );
        let remapped = remap(tail, &rows_inserted(1, 1), &[], &[]).unwrap();
        let shifted = tail_of(&remapped).expect("the reference-free rules moved");
        for expected in [
            r#"<conditionalFormatting sqref="A3:A6">"#,
            r#"<conditionalFormatting sqref="B2:B5">"#,
            r#"<conditionalFormatting sqref="C2:C5">"#,
            r#"<dataValidations count="2">"#,
            r#"<dataValidation type="whole" sqref="D3">"#,
            r#"<dataValidation type="list" sqref="E2">"#,
        ] {
            assert!(shifted.contains(expected), "{expected}: {shifted}");
        }
        assert_eq!(
            kept(&remapped),
            [
                (KeptAnchor::ReferencingConditionalFormat, "B2:B5"),
                (KeptAnchor::ReferencingConditionalFormat, "C2:C5"),
                (KeptAnchor::ReferencingDataValidation, "E2"),
            ]
        );
    }

    #[test]
    fn an_x14_extension_keeps_its_base_rules_together() {
        let tail = concat!(
            r#"<conditionalFormatting sqref="A2:A5"><cfRule type="dataBar" priority="1"><dataBar><cfvo type="min"/><cfvo type="max"/><color rgb="FF638EC6"/></dataBar>"#,
            r#"<extLst><ext uri="{B025F937-C7B1-47D3-B67F-A62EFF666E3E}"><x14:id>{0000-0001}</x14:id></ext></extLst></cfRule></conditionalFormatting>"#,
            r#"<extLst><ext uri="{78C0D931-6437-407d-A8EE-F0AAD7539E65}"><x14:conditionalFormattings><x14:conditionalFormatting>"#,
            r#"<x14:cfRule type="dataBar" id="{0000-0001}"/><xm:sqref>A2:A5</xm:sqref>"#,
            r#"</x14:conditionalFormatting></x14:conditionalFormattings></ext></extLst>"#,
        );
        let remapped = remap(tail, &rows_inserted(1, 1), &[], &[]).unwrap();
        assert_eq!(remapped.tail, None, "the base rule stays with its x14 twin");
        assert_eq!(
            kept(&remapped),
            [
                (KeptAnchor::ExtensionRanges, "A2:A5"),
                (KeptAnchor::ExtensionRanges, "extLst"),
            ]
        );
    }

    #[test]
    fn a_defined_name_on_a_shifted_sheet_warns() {
        let workbook = concat!(
            r#"<workbook><definedNames><definedName name="Sales">Data!$B$2:$B$9</definedName>"#,
            r#"<definedName name="_xlnm.Print_Titles" localSheetId="1">'Other Sheet'!$1:$1</definedName>"#,
            r#"<definedName name="Rate">0.05</definedName></definedNames></workbook>"#,
        );
        let order = ["Data", "Other Sheet"];
        let data = moved_sheets(&order, &["Data"]);
        assert_eq!(
            workbook_kept(workbook, &data, &[], &[]),
            [warning("Data", KeptAnchor::DefinedName, "Sales")]
        );
        // Print titles are whole rows, on a quoted, differently cased name.
        let other = moved_sheets(&order, &["other sheet"]);
        assert_eq!(
            workbook_kept(workbook, &other, &[], &[]),
            [warning(
                "other sheet",
                KeptAnchor::DefinedName,
                "_xlnm.Print_Titles"
            )]
        );
    }

    #[test]
    fn unqualified_and_indirect_names_disclose_uncertain_targets() {
        let workbook = concat!(
            r#"<workbook><definedNames><definedName name="Local" localSheetId="0">$A$1:$A$3</definedName>"#,
            r#"<definedName name="Dynamic">INDIRECT("Data!A3")</definedName></definedNames></workbook>"#,
        );
        let moved = moved_sheets(&["Data"], &["Data"]);
        assert_eq!(
            workbook_kept(workbook, &moved, &[], &[]),
            [
                warning("Data", KeptAnchor::DefinedName, "Dynamic"),
                warning("Data", KeptAnchor::DefinedName, "Local"),
            ]
        );
    }

    /// Unquoted non-ASCII sheet names (combining marks included) and 3D
    /// spans name the sheets they point at, so names on a moved sheet warn;
    /// a reference into another workbook names none of this one's sheets.
    #[test]
    fn unicode_names_and_3d_spans_attribute_names_to_moved_sheets() {
        let workbook = concat!(
            r#"<workbook><definedNames>"#,
            r#"<definedName name="Overview">Übersicht!$A$1:$C$9</definedName>"#,
            r#"<definedName name="Revenue">売上!$B$2</definedName>"#,
            r#"<definedName name="Quarter">SUM(Jan:Mar!$B$2)</definedName>"#,
            r#"<definedName name="_xlnm.Print_Area" localSheetId="0">Données!$A$1:$D$20</definedName>"#,
            r#"<definedName name="Untouched">Jan!$A$1</definedName>"#,
            r#"</definedNames></workbook>"#,
        );
        let order = ["Übersicht", "Jan", "Feb", "Mar", "売上", "Données"];
        let moved = moved_sheets(&order, &["Übersicht", "Feb", "売上", "Données"]);
        assert_eq!(
            workbook_kept(workbook, &moved, &[], &[]),
            [
                warning("Données", KeptAnchor::DefinedName, "_xlnm.Print_Area"),
                warning("Feb", KeptAnchor::DefinedName, "Quarter"),
                warning("Übersicht", KeptAnchor::DefinedName, "Overview"),
                warning("売上", KeptAnchor::DefinedName, "Revenue"),
            ]
        );
        // A span whose ends are not both package sheets names both ends.
        let year = r#"<workbook><definedNames><definedName name="Year">SUM(Jan:Dec!A1)</definedName></definedNames></workbook>"#;
        let december = moved_sheets(&order, &["Dec"]);
        assert_eq!(
            workbook_kept(year, &december, &[], &[]),
            [warning("Dec", KeptAnchor::DefinedName, "Year")]
        );
    }

    /// A sheet that did not move still names the anchors that point into one
    /// that did: rule and validation formulas, `cfvo` values, extension
    /// formulas, and hyperlink locations.
    #[test]
    fn unmoved_sheets_name_anchors_that_point_into_a_moved_sheet() {
        let sheet_xml = concat!(
            r#"<worksheet><sheetData/>"#,
            r#"<conditionalFormatting sqref="B2:B9"><cfRule type="expression" dxfId="0" priority="1"><formula>Data!$B2&gt;0</formula></cfRule></conditionalFormatting>"#,
            r#"<conditionalFormatting sqref="C2:C9"><cfRule type="colorScale" priority="2"><colorScale><cfvo type="formula" val="MAX(Data!$C:$C)"/><cfvo type="max"/><color rgb="FF63BE7B"/><color rgb="FFF8696B"/></colorScale></cfRule></conditionalFormatting>"#,
            r#"<conditionalFormatting sqref="D2:D9"><cfRule type="expression" dxfId="0" priority="3"><formula>$D2&gt;Other!$A$1</formula></cfRule></conditionalFormatting>"#,
            r#"<dataValidations count="1"><dataValidation type="list" sqref="E2"><formula1>Lists!$A$2:$A$9</formula1></dataValidation></dataValidations>"#,
            r#"<hyperlinks><hyperlink ref="F2" location="Data!A1" display="Data"/><hyperlink ref="F3" location="Other!A1"/></hyperlinks>"#,
            r#"<extLst><ext uri="{CCE6A557-97BC-4b89-ADB6-D9C93CAAB3DF}"><x14:dataValidations count="1"><x14:dataValidation type="list"><x14:formula1><xm:f>'Lists'!$B$2:$B$5</xm:f></x14:formula1><xm:sqref>G2</xm:sqref></x14:dataValidation></x14:dataValidations></ext></extLst>"#,
            r#"</worksheet>"#,
        );
        let moved = moved_sheets(&["Form", "Data", "Lists", "Other"], &["Data", "Lists"]);
        let kept_here: Vec<(KeptAnchor, String)> =
            unmoved_kept("Form", sheet_xml, &moved, &[], &[])
                .into_iter()
                .map(|warning| {
                    assert_eq!(warning.sheet, "Form");
                    (warning.anchor, warning.subject)
                })
                .collect();
        let expected = [
            (KeptAnchor::MovedSheetReference, "Data!$B2>0"),
            (KeptAnchor::MovedSheetReference, "MAX(Data!$C:$C)"),
            (KeptAnchor::MovedSheetReference, "Lists!$A$2:$A$9"),
            (KeptAnchor::HyperlinkLocation, "Data!A1"),
            (KeptAnchor::MovedSheetReference, "'Lists'!$B$2:$B$5"),
        ]
        .map(|(anchor, subject)| (anchor, subject.to_string()));
        assert_eq!(kept_here, expected);
        // A reference to cells the move left alone is not stale.
        let mut far_below = MovedSheets::new(vec!["Form".to_string(), "Data".to_string()]);
        far_below.push(
            "Data".to_string(),
            "Data".to_string(),
            rows_inserted(100, 1),
        );
        let quiet = unmoved_kept("Form", sheet_xml, &far_below, &[], &[]);
        assert!(quiet.is_empty(), "{quiet:?}");

        // A modeled sheet that did not move gets the same check through the
        // per-sheet entry point, and its tail stays byte-identical.
        let maps = SheetMaps::identity();
        let read_part = reader(&[]);
        let index = SheetAnchors {
            sheet: "Index",
            maps: &maps,
            moved_sheets: &moved,
            relationships: &[],
            modeled_charts: &[],
            read_part: &read_part,
        };
        let links = r#"<worksheet><sheetData/><hyperlinks><hyperlink ref="A1" location="'Data'!B2"/></hyperlinks></worksheet>"#;
        let remapped = remap_sheet_anchors(links, &index).unwrap();
        assert!(remapped.tail.is_none() && remapped.parts.is_empty());
        assert_eq!(
            kept(&remapped),
            [(KeptAnchor::HyperlinkLocation, "'Data'!B2")]
        );

        // Every such reference needs `Sheet!`: a tail without one is not even
        // parsed, and a chartsheet has no grid to hold one.
        let unparsable =
            r#"<worksheet><sheetData/><conditionalFormatting sqref="A1"><broken</worksheet>"#;
        assert!(unmoved_kept("Form", unparsable, &moved, &[], &[]).is_empty());
        let chartsheet = r#"<chartsheet><drawing r:id="rId1"/></chartsheet>"#;
        assert!(unmoved_kept("Chart1", chartsheet, &moved, &[], &[]).is_empty());
    }

    /// A note's comment ref and its VML shape's row, column, and anchor move
    /// together; a note whose cell was deleted leaves both parts.
    #[test]
    fn note_comment_ref_and_vml_row_column_anchor_shift_together() {
        let drawing = vml(&[
            note_shape(1, 1, NOTE_ANCHOR, "Note"),
            note_shape(4, 3, "4, 15, 3, 2, 6, 15, 7, 16", "Note"),
        ]);
        let parts = [(COMMENTS_PART, NOTE_COMMENTS), (VML_PART, drawing.as_str())];
        let tail = r#"<legacyDrawing r:id="rId1"/>"#;
        let relationships = note_relationships(None);

        let remapped = remap(tail, &rows_inserted(3, 2), &relationships, &parts).unwrap();
        assert_eq!(remapped.tail, None, "legacyDrawing has no coordinates");
        let comments = part(&remapped, COMMENTS_PART);
        assert!(comments.contains(r#"<comment ref="B2""#), "{comments}");
        assert!(comments.contains(r#"<comment ref="D7""#), "{comments}");
        let expected = vml(&[
            note_shape(1, 1, NOTE_ANCHOR, "Note"),
            note_shape(6, 3, "4, 15, 5, 2, 6, 15, 9, 16", "Note"),
        ]);
        assert_eq!(part(&remapped, VML_PART), expected);

        let remapped = remap(tail, &rows_deleted(2, 1), &relationships, &parts).unwrap();
        let comments = part(&remapped, COMMENTS_PART);
        assert!(!comments.contains("first"), "{comments}");
        assert!(comments.contains(r#"<comment ref="D4""#), "{comments}");
        let expected = vml(&[note_shape(3, 3, "4, 15, 2, 2, 6, 15, 6, 16", "Note")]);
        assert_eq!(part(&remapped, VML_PART), expected);
    }

    #[test]
    fn drawing_markers_read_whole_across_references() {
        let xml = r#"<xdr:wsDr><xdr:twoCellAnchor><xdr:from><xdr:col>1&#50;</xdr:col><xdr:row>3</xdr:row></xdr:from><xdr:to><xdr:col>14</xdr:col><xdr:row>&#50;0</xdr:row></xdr:to></xdr:twoCellAnchor></xdr:wsDr>"#;
        let anchors = drawing_anchors(xml).unwrap();
        assert_eq!(anchors[0].from, Some((12, 3)));
        assert_eq!(anchors[0].to, Some((14, 20)));
    }

    #[test]
    fn vml_fields_read_whole_across_references() {
        // quick-xml reports `&#32;` as an event of its own between the text
        // around it; a field's value and span cover all of its text.
        let xml = r#"<xml><v:shape><x:ClientData ObjectType="Note"><x:Anchor> 4,&#32;15</x:Anchor><x:Row>1&#50;</x:Row></x:ClientData></v:shape></xml>"#;
        let shapes = vml_client_shapes(xml).unwrap();
        let (span, text) = shapes[0].anchor.clone().unwrap();
        assert_eq!(text, " 4, 15");
        assert_eq!(&xml[span], "4,&#32;15");
        assert_eq!(shapes[0].row.as_ref().unwrap().1, "12");
    }

    /// .NET writers put a BOM on VML (and sometimes comments) parts.
    /// Spans past it stay exact, and the BOM is written back.
    #[test]
    fn notes_move_through_a_byte_order_mark() {
        let shapes = |second: String| vml(&[note_shape(1, 1, NOTE_ANCHOR, "Note"), second]);
        let drawing = format!(
            "{BOM}{}",
            shapes(note_shape(4, 3, "4, 15, 3, 2, 6, 15, 7, 16", "Note"))
        );
        let comments = format!("{BOM}{NOTE_COMMENTS}");
        let parts = [
            (COMMENTS_PART, comments.as_str()),
            (VML_PART, drawing.as_str()),
        ];
        let tail = r#"<legacyDrawing r:id="rId1"/>"#;
        let relationships = note_relationships(None);

        let remapped = remap(tail, &rows_inserted(3, 2), &relationships, &parts).unwrap();
        assert!(remapped.warnings.is_empty(), "{:?}", remapped.warnings);
        let expected = format!(
            "{BOM}{}",
            shapes(note_shape(6, 3, "4, 15, 5, 2, 6, 15, 9, 16", "Note"))
        );
        assert_eq!(part(&remapped, VML_PART), expected);
        let moved_comment = NOTE_COMMENTS.replace(r#"ref="D5""#, r#"ref="D7""#);
        assert_eq!(
            part(&remapped, COMMENTS_PART),
            format!("{BOM}{moved_comment}")
        );

        // A deleted note leaves both parts whole.
        let remapped = remap(tail, &rows_deleted(2, 1), &relationships, &parts).unwrap();
        let first = r#"<comment ref="B2" authorId="0"><text><t>first</t></text></comment>"#;
        let left = NOTE_COMMENTS
            .replace(first, "")
            .replace(r#"ref="D5""#, r#"ref="D4""#);
        assert_eq!(part(&remapped, COMMENTS_PART), format!("{BOM}{left}"));
        let expected = vml(&[note_shape(3, 3, "4, 15, 2, 2, 6, 15, 6, 16", "Note")]);
        assert_eq!(part(&remapped, VML_PART), format!("{BOM}{expected}"));
    }

    /// `<x:Anchor>` is optional (openpyxl never writes it): the
    /// comment and the shape's row and column still move together, and a
    /// real pairing failure says which condition failed.
    #[test]
    fn anchorless_note_shapes_move_and_pairing_failures_say_why() {
        let bare = |row: u32, column: u32| {
            format!(
                r##"<v:shape type="#_x0000_t202"><x:ClientData ObjectType="Note"><x:Row>{row}</x:Row><x:Column>{column}</x:Column></x:ClientData></v:shape>"##
            )
        };
        let tail = r#"<legacyDrawing r:id="rId1"/>"#;
        let relationships = note_relationships(None);
        let maps = rows_inserted(3, 2);
        let remap_with = |drawing: &str| {
            let parts = [(COMMENTS_PART, NOTE_COMMENTS), (VML_PART, drawing)];
            remap(tail, &maps, &relationships, &parts).unwrap()
        };

        let remapped = remap_with(&vml(&[bare(1, 1), bare(4, 3)]));
        assert!(remapped.warnings.is_empty(), "{:?}", remapped.warnings);
        assert_eq!(part(&remapped, VML_PART), vml(&[bare(1, 1), bare(6, 3)]));
        let comments = part(&remapped, COMMENTS_PART);
        assert!(comments.contains(r#"<comment ref="D7""#), "{comments}");

        let failures = [
            (
                vml(&[bare(1, 1)]),
                format!("{COMMENTS_PART} has 2 comment(s) but {VML_PART} has 1 Note shape(s)"),
            ),
            (
                vml(&[bare(1, 1), bare(8, 8)]),
                format!("the comment on D5 has no Note shape at its cell in {VML_PART}"),
            ),
            (
                vml(&[bare(1, 1), bare(1, 1)]),
                format!("two Note shapes in {VML_PART} sit on one cell"),
            ),
            (
                vml(&[bare(1, 1), note_shape(4, 3, "1, 2, 3", "Note")]),
                format!("a Note shape in {VML_PART} has an unreadable <x:Anchor>"),
            ),
        ];
        for (drawing, reason) in failures {
            let remapped = remap_with(&drawing);
            assert!(remapped.parts.is_empty(), "{reason}");
            assert_eq!(kept(&remapped), [(KeptAnchor::Notes, reason.as_str())]);
        }
    }

    /// Threaded comments keep every note, and so does any other
    /// object in the notes' VML part, which is named for what it is: a form
    /// control, a picture or embedded-object placeholder (`Pict`), or
    /// another shape.
    #[test]
    fn threaded_or_other_vml_objects_keep_the_notes_and_name_them() {
        let drawing = vml(&[
            note_shape(1, 1, NOTE_ANCHOR, "Note"),
            note_shape(4, 3, NOTE_ANCHOR, "Note"),
        ]);
        let parts = [(COMMENTS_PART, NOTE_COMMENTS), (VML_PART, drawing.as_str())];
        let tail = r#"<legacyDrawing r:id="rId1"/>"#;
        let maps = rows_inserted(1, 1);

        let threaded = note_relationships(Some(THREADED));
        let remapped = remap(tail, &maps, &threaded, &parts).unwrap();
        assert!(remapped.parts.is_empty());
        assert_eq!(
            kept(&remapped),
            [(KeptAnchor::ThreadedComments, "threadedComments")]
        );

        let with = |object_type: &str| {
            let drawing = vml(&[
                note_shape(1, 1, NOTE_ANCHOR, "Note"),
                note_shape(4, 3, NOTE_ANCHOR, "Note"),
                note_shape(9, 9, NOTE_ANCHOR, object_type),
            ]);
            let parts = [(COMMENTS_PART, NOTE_COMMENTS), (VML_PART, drawing.as_str())];
            let remapped = remap(tail, &maps, &note_relationships(None), &parts).unwrap();
            assert!(remapped.parts.is_empty(), "{object_type}");
            remapped
                .warnings
                .into_iter()
                .map(|warning| (warning.anchor, warning.subject))
                .collect::<Vec<_>>()
        };
        let notes = |holds: &str| (KeptAnchor::Notes, format!("{VML_PART} also holds {holds}"));
        assert_eq!(
            with("Button"),
            [
                (KeptAnchor::FormControls, VML_PART.to_string()),
                notes("form controls"),
            ]
        );
        assert_eq!(
            with("Pict"),
            [
                (
                    KeptAnchor::PictureOrShapeAnchors,
                    format!("{VML_PART} picture or embedded-object placeholder")
                ),
                notes("a picture or embedded object"),
            ]
        );
        assert_eq!(
            with("Camera"),
            [
                (
                    KeptAnchor::UnrecognizedElement,
                    format!("{VML_PART} ObjectType={:?}", "Camera")
                ),
                notes("other shapes"),
            ]
        );
    }

    /// A missing or undecodable comments or VML part (the part
    /// reader fails the same way for both) keeps the notes and says why,
    /// instead of failing the whole surgery.
    #[test]
    fn unreadable_note_parts_keep_the_notes_and_say_why() {
        let tail = r#"<legacyDrawing r:id="rId1"/>"#;
        let relationships = note_relationships(None);
        let maps = rows_inserted(1, 1);
        let drawing = vml(&[
            note_shape(1, 1, NOTE_ANCHOR, "Note"),
            note_shape(4, 3, NOTE_ANCHOR, "Note"),
        ]);

        let comments_only = [(COMMENTS_PART, NOTE_COMMENTS)];
        let remapped = remap(tail, &maps, &relationships, &comments_only).unwrap();
        assert!(remapped.parts.is_empty());
        let reason = format!("{VML_PART} could not be read: no part {VML_PART}");
        assert_eq!(kept(&remapped), [(KeptAnchor::Notes, reason.as_str())]);

        let vml_only = [(VML_PART, drawing.as_str())];
        let remapped = remap(tail, &maps, &relationships, &vml_only).unwrap();
        assert!(remapped.parts.is_empty());
        let reason = format!("{COMMENTS_PART} could not be read: no part {COMMENTS_PART}");
        assert_eq!(kept(&remapped), [(KeptAnchor::Notes, reason.as_str())]);
    }

    /// Hyperlink cells move or drop with their rows; a location whose cells
    /// moved is named, and one whose cells stayed put is not.
    #[test]
    fn hyperlinks_move_or_drop_with_their_cells_and_name_moved_locations() {
        let tail = concat!(
            r#"<hyperlinks><hyperlink ref="A2" r:id="rId4"/>"#,
            r#"<hyperlink ref="B5" location="Data!A1" display="Top"/>"#,
            r#"<hyperlink ref="B6" location="C9"/></hyperlinks>"#,
        );
        let remapped = remap(tail, &rows_deleted(2, 1), &[], &[]).unwrap();
        let expected = concat!(
            r#"<hyperlinks><hyperlink ref="B4" location="Data!A1" display="Top"/>"#,
            r#"<hyperlink ref="B5" location="C9"/></hyperlinks>"#,
        );
        assert_eq!(tail_of(&remapped), Some(expected));
        assert_eq!(kept(&remapped), [(KeptAnchor::HyperlinkLocation, "C9")]);
    }

    /// A table blocks surgery only when the move reaches it: a range of it
    /// moves (its ref, autoFilter, or sort), a column formula names moved
    /// cells, or its part cannot be read. An edit beside or below it passes
    /// and leaves its part alone. On a sheet that did not move, a column
    /// formula into a moved sheet is named.
    #[test]
    fn tables_block_surgery_only_when_the_move_reaches_them() {
        const TABLE: &str =
            "http://schemas.openxmlformats.org/officeDocument/2006/relationships/table";
        const TABLE_PART: &str = "xl/tables/table1.xml";
        let table = |formula: &str| {
            format!(
                r#"<table id="1" name="Sales" displayName="Sales" ref="A1:D100"><autoFilter ref="A1:D100"/><tableColumns count="2"><tableColumn id="1" name="A"/><tableColumn id="2" name="B">{formula}</tableColumn></tableColumns></table>"#
            )
        };
        let tail = r#"<tableParts count="1"><tablePart r:id="rId3"/></tableParts>"#;
        let relationships = [relationship("rId3", TABLE, TABLE_PART)];
        let outcome =
            |maps: &SheetMaps, xml: &str| remap(tail, maps, &relationships, &[(TABLE_PART, xml)]);
        let blocked = |maps: &SheetMaps, xml: &str| {
            let error = outcome(maps, xml).unwrap_err();
            let blocked = error.downcast_ref::<AnchorRemapBlocked>();
            blocked.expect("a typed block").clone()
        };
        let plain = table("");
        for maps in [
            cols_inserted(6, 1),
            rows_deleted(200, 11),
            rows_inserted(101, 3),
        ] {
            let remapped = outcome(&maps, &plain).unwrap();
            assert!(remapped.tail.is_none(), "{maps:?}");
            assert!(remapped.parts.is_empty() && remapped.warnings.is_empty());
        }
        let through = blocked(&rows_inserted(50, 1), &plain);
        assert_eq!(through.anchor, BlockedAnchor::TableParts);
        assert_eq!(through.sheet, "Data");
        assert_eq!(
            through.detail,
            "1 Excel table(s): xl/tables/table1.xml (A1:D100)"
        );
        assert_eq!(through.lost_feature(), "Excel tables on 'Data'");
        assert!(through.loss_is_a_part());
        // A column formula naming moved cells blocks though the ranges stay.
        let formula = table("<calculatedColumnFormula>[@A]*$H$5</calculatedColumnFormula>");
        assert_eq!(
            blocked(&cols_inserted(6, 1), &formula).detail,
            "1 Excel table(s): xl/tables/table1.xml ([@A]*$H$5)"
        );
        // A table surgery cannot resolve or read counts as reached.
        let unread = remap(tail, &cols_inserted(6, 1), &relationships, &[]).unwrap_err();
        let unread = unread.downcast_ref::<AnchorRemapBlocked>().unwrap();
        assert!(unread.detail.contains("could not be read"), "{unread}");
        let unresolved = remap(tail, &cols_inserted(6, 1), &[], &[]).unwrap_err();
        assert!(unresolved.downcast_ref::<AnchorRemapBlocked>().is_some());
        let unmoved = remap(tail, &SheetMaps::identity(), &[], &[]).unwrap();
        assert!(unmoved.tail.is_none() && unmoved.warnings.is_empty());

        let lookup = table("<calculatedColumnFormula>[@A]*Lists!$B$2</calculatedColumnFormula>");
        let moved = moved_sheets(&["Form", "Lists"], &["Lists"]);
        let form = "<worksheet><sheetData/></worksheet>";
        let parts = [(TABLE_PART, lookup.as_str())];
        let kept_here = unmoved_kept("Form", form, &moved, &relationships, &parts);
        assert_eq!(
            kept_here
                .iter()
                .map(|warning| (warning.anchor, warning.subject.as_str()))
                .collect::<Vec<_>>(),
            [(
                KeptAnchor::MovedSheetReference,
                "xl/tables/table1.xml ([@A]*Lists!$B$2)"
            )]
        );
    }

    /// A pivot table on a moved sheet, and a pivot cache whose
    /// worksheet source (directly, or through a defined name) lies on one,
    /// stay as written and are named; they never block.
    #[test]
    fn pivot_tables_and_cache_sources_on_moved_sheets_are_named() {
        let pivot = [relationship(
            "rId5",
            PIVOT_TABLE,
            "xl/pivotTables/pivotTable1.xml",
        )];
        let remapped = remap("", &rows_inserted(1, 1), &pivot, &[]).unwrap();
        assert_eq!(
            kept(&remapped),
            [(KeptAnchor::PivotTables, "xl/pivotTables/pivotTable1.xml")]
        );

        let workbook = r#"<workbook><definedNames><definedName name="SalesRange">Data!$A$1:$C$20</definedName></definedNames></workbook>"#;
        let cache = |source: &str| {
            format!(
                r#"<pivotCacheDefinition xmlns:r="r"><cacheSource type="worksheet">{source}</cacheSource></pivotCacheDefinition>"#
            )
        };
        let by_sheet = cache(r#"<worksheetSource ref="A1:C20" sheet="Data"/>"#);
        let by_name = cache(r#"<worksheetSource name="SalesRange"/>"#);
        let external = cache(r#"<worksheetSource ref="A1:C20" sheet="Data" r:id="rId1"/>"#);
        let unmoved = cache(r#"<worksheetSource ref="A1:C20" sheet="Other"/>"#);
        let parts = [
            ("xl/pivotCache/pivotCacheDefinition1.xml", by_sheet.as_str()),
            ("xl/pivotCache/pivotCacheDefinition2.xml", by_name.as_str()),
            ("xl/pivotCache/pivotCacheDefinition3.xml", external.as_str()),
            ("xl/pivotCache/pivotCacheDefinition4.xml", unmoved.as_str()),
        ];
        let moved = moved_sheets(&["Data", "Other"], &["Data"]);
        assert_eq!(
            workbook_kept(workbook, &moved, &parts, &[]),
            [
                warning("Data", KeptAnchor::DefinedName, "SalesRange"),
                warning(
                    "Data",
                    KeptAnchor::PivotCacheSource,
                    "xl/pivotCache/pivotCacheDefinition1.xml (Data!A1:C20)"
                ),
                warning(
                    "Data",
                    KeptAnchor::PivotCacheSource,
                    "xl/pivotCache/pivotCacheDefinition2.xml (SalesRange)"
                ),
            ]
        );
    }

    /// Only a chart the model holds is chart-owned. Any other chart
    /// on a moved sheet keeps its anchor and is named, and an unmodeled
    /// chart anywhere whose series name a moved sheet is named too.
    #[test]
    fn charts_the_model_does_not_hold_are_named() {
        const DRAWING_PART: &str = "xl/drawings/drawing1.xml";
        let marker = |name: &str, col: u32, row: u32| {
            format!("<xdr:{name}><xdr:col>{col}</xdr:col><xdr:colOff>0</xdr:colOff><xdr:row>{row}</xdr:row><xdr:rowOff>0</xdr:rowOff></xdr:{name}>")
        };
        let chart_anchor = |id: &str, top: u32, bottom: u32| {
            format!(
                r#"<xdr:twoCellAnchor>{}{}<xdr:graphicFrame><c:chart r:id="{id}"/></xdr:graphicFrame></xdr:twoCellAnchor>"#,
                marker("from", 1, top),
                marker("to", 6, bottom)
            )
        };
        // A modeled chart on rows 2-10, an unmodeled one on rows 11-21, and a
        // picture at row 31 (markers are 0-based).
        let drawing = format!(
            r#"<xdr:wsDr xmlns:xdr="x" xmlns:c="c" xmlns:r="r">{}{}<xdr:oneCellAnchor>{}<xdr:pic/></xdr:oneCellAnchor></xdr:wsDr>"#,
            chart_anchor("rId1", 1, 9),
            chart_anchor("rId2", 10, 20),
            marker("from", 0, 30)
        );
        let drawing_rels = concat!(
            r#"<Relationships><Relationship Id="rId1" Type="t" Target="../charts/chart1.xml"/>"#,
            r#"<Relationship Id="rId2" Type="t" Target="../charts/chart2.xml"/></Relationships>"#,
        );
        let modeled = [SpreadsheetImportedChartOrigin {
            chart_part: "xl/charts/chart1.xml".to_string(),
            drawing_part: DRAWING_PART.to_string(),
            relationship_id: "rId1".to_string(),
        }];
        let relationships = [relationship("rId7", DRAWING, DRAWING_PART)];
        let parts = [
            (DRAWING_PART, drawing.as_str()),
            ("xl/drawings/_rels/drawing1.xml.rels", drawing_rels),
        ];
        let tail = r#"<drawing r:id="rId7"/>"#;
        let kept_after = |maps: &SheetMaps| {
            let remapped = remap_charts(tail, maps, &relationships, &parts, &modeled).unwrap();
            remapped
                .warnings
                .into_iter()
                .map(|warning| (warning.anchor, warning.subject))
                .collect::<Vec<_>>()
        };
        assert_eq!(
            kept_after(&rows_inserted(1, 1)),
            [
                (KeptAnchor::PictureOrShapeAnchors, DRAWING_PART.to_string()),
                (
                    KeptAnchor::UnmodeledChart,
                    "xl/charts/chart2.xml".to_string()
                ),
            ]
        );
        // Only the objects whose cells moved are named.
        assert_eq!(
            kept_after(&rows_inserted(25, 1)),
            [(KeptAnchor::PictureOrShapeAnchors, DRAWING_PART.to_string())]
        );
        assert!(kept_after(&rows_inserted(100, 1)).is_empty());

        let chart = |plot: &str| {
            format!(
                r#"<c:chartSpace xmlns:c="c"><c:chart><c:plotArea>{plot}</c:plotArea></c:chart></c:chartSpace>"#
            )
        };
        let modeled_bar = chart("<c:barChart><c:ser><c:val><c:numRef><c:f>Data!$C$2:$C$5</c:f></c:numRef></c:val></c:ser></c:barChart>");
        let radar = chart("<c:radarChart><c:ser><c:val><c:numRef><c:f>Data!$B$2:$B$5</c:f></c:numRef></c:val></c:ser></c:radarChart>");
        let chartex = r#"<cx:chartSpace xmlns:cx="cx"><cx:chartData><cx:data id="0"><cx:numDim type="val"><cx:f>Other!$A$1:$A$9</cx:f></cx:numDim></cx:data></cx:chartData></cx:chartSpace>"#;
        let parts = [
            ("xl/charts/chart1.xml", modeled_bar.as_str()),
            ("xl/charts/chart2.xml", radar.as_str()),
            ("xl/charts/chartEx1.xml", chartex),
            ("xl/charts/style1.xml", "<cs:chartStyle/>"),
        ];
        let moved = moved_sheets(&["Data", "Other"], &["Data"]);
        assert_eq!(
            workbook_kept("<workbook/>", &moved, &parts, &modeled),
            [warning(
                "Data",
                KeptAnchor::UnmodeledChart,
                "xl/charts/chart2.xml"
            )]
        );
        // A series whose cells the move left alone is not stale.
        let mut far_below = MovedSheets::new(vec!["Data".to_string(), "Other".to_string()]);
        far_below.push(
            "Data".to_string(),
            "Data".to_string(),
            rows_inserted(100, 1),
        );
        assert!(workbook_kept("<workbook/>", &far_below, &parts, &modeled).is_empty());
    }

    /// Thai and Indic sheet names are written unquoted with combining marks
    /// in them; a name on such a moved sheet warns. A reference into another
    /// workbook (`[1]ข้อมูล!`) names none of this workbook's sheets, even one
    /// of the same name.
    #[test]
    fn combining_marks_and_external_prefixes_attribute_names_correctly() {
        let workbook = concat!(
            r#"<workbook><definedNames>"#,
            r#"<definedName name="Summary">สรุป!$A$1</definedName>"#,
            r#"<definedName name="Sales">बिक्री!$A$2:$A$10</definedName>"#,
            r#"<definedName name="Facts">ข้อมูล!$A$1:$C$9</definedName>"#,
            "<definedName name=\"Overview\">U\u{308}bersicht!$A$1</definedName>",
            r#"<definedName name="Rates">[1]ข้อมูล!$B$2</definedName>"#,
            r#"<definedName name="Quoted">'[1]ข้อมูล'!$B$3</definedName>"#,
            r#"</definedNames></workbook>"#,
        );
        let order = ["สรุป", "बिक्री", "ข้อมูล", "U\u{308}bersicht"];
        let moved = moved_sheets(&order, &order);
        assert_eq!(
            workbook_kept(workbook, &moved, &[], &[]),
            [
                warning("U\u{308}bersicht", KeptAnchor::DefinedName, "Overview"),
                warning("बिक्री", KeptAnchor::DefinedName, "Sales"),
                warning("ข้อมูล", KeptAnchor::DefinedName, "Facts"),
                warning("สรุป", KeptAnchor::DefinedName, "Summary"),
            ]
        );
    }

    /// Controls and shapes link cells: a form control's linked cell and list
    /// range (its ctrlProp part and its VML shape), an ActiveX control's
    /// `linkedCell`/`listFillRange`, and a text box's `textlink`. Each one
    /// naming moved cells is named, on a sheet that did not move and on one
    /// that did, even when the object itself stays where it was.
    #[test]
    fn linked_pictures_into_moved_cells_are_named() {
        const DRAWING_PART: &str = "xl/drawings/drawing1.xml";
        // Excel's Camera tool: a DrawingML picture carrying the linked
        // range, and its VML stand-in's `FmlaPict`.
        let picture = r#"<xdr:wsDr xmlns:xdr="x" xmlns:a14="y"><xdr:twoCellAnchor><xdr:pic><xdr:nvPicPr><xdr:cNvPr id="2" name="Picture 1"><a:extLst xmlns:a="z"><a:ext><a14:cameraTool cellRange="Data!$A$1:$D$10" spid="_x0000_s1025"/></a:ext></a:extLst></xdr:cNvPr></xdr:nvPicPr></xdr:pic></xdr:twoCellAnchor></xdr:wsDr>"#;
        let stand_in = vml(&[
            r##"<v:shape type="#_x0000_t75"><x:ClientData ObjectType="Pict"><x:FmlaPict>Data!$A$1:$D$10</x:FmlaPict></x:ClientData></v:shape>"##
                .to_string(),
        ]);
        let relationships = [
            relationship("rId2", VML_DRAWING, VML_PART),
            relationship("rId3", DRAWING, DRAWING_PART),
        ];
        let parts = [(VML_PART, stand_in.as_str()), (DRAWING_PART, picture)];
        let dashboard = "<worksheet><sheetData/><drawing r:id=\"rId3\"/></worksheet>";
        let moved = moved_sheets(&["Dashboard", "Data"], &["Data"]);
        let kept_here: Vec<(KeptAnchor, String)> =
            unmoved_kept("Dashboard", dashboard, &moved, &relationships, &parts)
                .into_iter()
                .map(|warning| (warning.anchor, warning.subject))
                .collect();
        assert_eq!(
            kept_here,
            [
                "xl/drawings/vmlDrawing1.vml FmlaPict=Data!$A$1:$D$10",
                "xl/drawings/drawing1.xml cellRange=Data!$A$1:$D$10",
            ]
            .map(|subject| (KeptAnchor::CellLinks, subject.to_string()))
        );
    }

    #[test]
    fn control_and_shape_cell_links_into_moved_cells_are_named() {
        const CTRL_PROP: &str =
            "http://schemas.openxmlformats.org/officeDocument/2006/relationships/ctrlProp";
        const CTRL_PROP_PART: &str = "xl/ctrlProps/ctrlProp1.xml";
        const DRAWING_PART: &str = "xl/drawings/drawing1.xml";
        let ctrl_prop = |link: &str, range: &str| {
            format!(
                r#"<formControlPr xmlns="http://schemas.microsoft.com/office/spreadsheetml/2009/9/main" objectType="Drop" dropStyle="combo" fmlaLink="{link}" fmlaRange="{range}" sel="0"/>"#
            )
        };
        let control_vml = |link: &str, range: &str| {
            vml(&[format!(
                r##"<v:shape type="#_x0000_t201"><x:ClientData ObjectType="Drop"><x:Anchor>1, 0, 0, 0, 3, 0, 1, 0</x:Anchor><x:FmlaLink>{link}</x:FmlaLink><x:FmlaRange>{range}</x:FmlaRange></x:ClientData></v:shape>"##
            )])
        };
        // A text box on rows 1-3 (markers are 0-based).
        let text_box = |link: &str| {
            format!(
                r#"<xdr:wsDr xmlns:xdr="x"><xdr:twoCellAnchor><xdr:from><xdr:col>5</xdr:col><xdr:colOff>0</xdr:colOff><xdr:row>0</xdr:row><xdr:rowOff>0</xdr:rowOff></xdr:from><xdr:to><xdr:col>7</xdr:col><xdr:colOff>0</xdr:colOff><xdr:row>2</xdr:row><xdr:rowOff>0</xdr:rowOff></xdr:to><xdr:sp macro="" textlink="{link}"><xdr:nvSpPr/></xdr:sp></xdr:twoCellAnchor></xdr:wsDr>"#
            )
        };
        let activex = |link: &str, range: &str| {
            format!(
                r#"<drawing r:id="rId3"/><controls><control shapeId="1026" r:id="rId9" name="ComboBox1"><controlPr linkedCell="{link}" listFillRange="{range}"/></control></controls>"#
            )
        };
        let relationships = [
            relationship("rId1", CTRL_PROP, CTRL_PROP_PART),
            relationship("rId2", VML_DRAWING, VML_PART),
            relationship("rId3", DRAWING, DRAWING_PART),
        ];

        // On 'Form', which did not move, links into the moved 'Lists' warn.
        let prop = ctrl_prop("$B$1", "Lists!$A$2:$A$9");
        let shape = control_vml("$B$1", "Lists!$A$2:$A$9");
        let shapes = text_box("Lists!$B$2");
        let parts = [
            (CTRL_PROP_PART, prop.as_str()),
            (VML_PART, shape.as_str()),
            (DRAWING_PART, shapes.as_str()),
        ];
        let tail = activex("Lists!$C$3", "Lists!$D$2:$D$9");
        let form = format!("<worksheet><sheetData/>{tail}</worksheet>");
        let moved = moved_sheets(&["Form", "Lists"], &["Lists"]);
        let kept_here: Vec<(KeptAnchor, String)> =
            unmoved_kept("Form", &form, &moved, &relationships, &parts)
                .into_iter()
                .map(|warning| (warning.anchor, warning.subject))
                .collect();
        let expected = [
            "xl/ctrlProps/ctrlProp1.xml fmlaRange=Lists!$A$2:$A$9",
            "xl/drawings/vmlDrawing1.vml FmlaRange=Lists!$A$2:$A$9",
            "xl/drawings/drawing1.xml textlink=Lists!$B$2",
            "controls linkedCell=Lists!$C$3",
            "controls listFillRange=Lists!$D$2:$D$9",
        ]
        .map(|subject| (KeptAnchor::CellLinks, subject.to_string()));
        assert_eq!(kept_here, expected);
        // Links to cells the move left alone are not stale.
        let mut far_below = MovedSheets::new(vec!["Form".to_string(), "Lists".to_string()]);
        far_below.push(
            "Lists".to_string(),
            "Lists".to_string(),
            rows_inserted(100, 1),
        );
        assert!(unmoved_kept("Form", &form, &far_below, &relationships, &parts).is_empty());

        // On the moved sheet itself unqualified links name its own cells.
        // With a row inserted at 5, links into rows 6-9 warn and links into
        // rows 1-4 do not; the text box (rows 1-3) keeps its place unnamed
        // while its link is named.
        let prop = ctrl_prop("$B$9", "$A$2:$A$4");
        let shape = control_vml("$B$9", "$A$2:$A$4");
        let shapes = text_box("$B$9");
        let parts = [
            (CTRL_PROP_PART, prop.as_str()),
            (VML_PART, shape.as_str()),
            (DRAWING_PART, shapes.as_str()),
        ];
        let tail = activex("$C$1", "Data!$D$6:$D$9");
        let remapped = remap(&tail, &rows_inserted(5, 1), &relationships, &parts).unwrap();
        assert_eq!(
            kept(&remapped),
            [
                (KeptAnchor::FormControls, "controls"),
                (
                    KeptAnchor::CellLinks,
                    "controls listFillRange=Data!$D$6:$D$9"
                ),
                (
                    KeptAnchor::CellLinks,
                    "xl/ctrlProps/ctrlProp1.xml fmlaLink=$B$9"
                ),
                (
                    KeptAnchor::CellLinks,
                    "xl/drawings/vmlDrawing1.vml FmlaLink=$B$9"
                ),
                (
                    KeptAnchor::CellLinks,
                    "xl/drawings/drawing1.xml textlink=$B$9"
                ),
            ]
        );
    }

    /// Splices apply in one ascending pass whatever order they arrive in
    /// and however their lengths change; a note's `<x:Anchor>` keeps the
    /// whitespace Excel writes around its values; repeated warnings are
    /// named once, in the order first named.
    #[test]
    fn splices_take_one_pass_and_keep_whitespace() {
        let edits = vec![
            (8..9, "XYZ".to_string()),
            (0..1, String::new()),
            (4..6, "-".to_string()),
        ];
        assert_eq!(splice("abcdefghij", edits), "bcd-ghXYZj");

        let comments = r#"<comments><authors><author>A</author></authors><commentList><comment ref="B2" authorId="0"><text><t>n</t></text></comment></commentList></comments>"#;
        let drawing = vml(&[note_shape(
            1,
            1,
            "\n      2, 15, 0, 2, 4, 15, 4, 16\n    ",
            "Note",
        )]);
        let remapped = remap(
            r#"<legacyDrawing r:id="rId1"/>"#,
            &rows_inserted(1, 1),
            &note_relationships(None),
            &[(COMMENTS_PART, comments), (VML_PART, &drawing)],
        )
        .unwrap();
        let shape = part(&remapped, VML_PART);
        assert!(
            shape.contains("<x:Anchor>\n      2, 15, 1, 2, 4, 15, 5, 16\n    </x:Anchor>"),
            "{shape}"
        );
        assert!(
            shape.contains("<x:Row>2</x:Row><x:Column>1</x:Column>"),
            "{shape}"
        );

        let mut out = RemappedAnchors::default();
        for index in 0..3 {
            out.keep("Data", KeptAnchor::Notes, "n");
            out.keep("Data", KeptAnchor::AutoFilter, format!("a{index}"));
        }
        let subjects: Vec<String> = out
            .finish()
            .warnings
            .into_iter()
            .map(|warning| warning.subject)
            .collect();
        assert_eq!(subjects, ["n", "a0", "a1", "a2"]);
    }
}
