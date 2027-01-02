//! Spreadsheet operation protocol and the domain values it composes.

use serde::{Deserialize, Serialize};
use serde_json::Value;

/// Number-format directive carried by a cell edit. A dedicated two-state
/// type instead of a raw code string so "restore the default format" is
/// representable without a magic sentinel: `General` resets the cell to
/// the engine's default (unformatted) rendering, `Code` applies the given
/// format code (e.g. `"#,##0%"`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, schemars::JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum SpreadsheetNumberFormat {
    General,
    Code(String),
}

impl SpreadsheetNumberFormat {
    /// The engine-facing format code. `CalcEngine::cell_number_format`
    /// maps `"general"` back to `None`, closing the round trip.
    pub fn as_engine_code(&self) -> &str {
        match self {
            SpreadsheetNumberFormat::General => "general",
            SpreadsheetNumberFormat::Code(code) => code,
        }
    }

    /// Lift the engine's `Option<String>` (`None` = default format).
    pub fn from_engine(format: Option<String>) -> Self {
        match format {
            Some(code) => SpreadsheetNumberFormat::Code(code),
            None => SpreadsheetNumberFormat::General,
        }
    }
}

/// One cell edit inside a `SetCells` batch. `formula` wins when both are
/// set; both `None` clears the cell.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, schemars::JsonSchema)]
pub struct SpreadsheetCellEdit {
    pub cell_ref: String,
    #[serde(default)]
    pub value: Option<Value>,
    #[serde(default)]
    pub formula: Option<String>,
    /// Internal inverse-edit metadata for a retained formula cache. Kept out
    /// of the agent schema; ordinary edits take their kind from calculation.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[schemars(skip)]
    pub cached_value_type: Option<String>,
    /// Number format to apply after the value/formula lands. `None` leaves
    /// the format alone — the engine may still assign one from the input
    /// (typing `"10%"` yields a percent format) — and ledger events written
    /// before this field existed deserialize as `None` and replay
    /// unchanged. Inverse (pre-image) edits always record `Some(..)` so
    /// undo restores the pre-edit format, `General` included.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub number_format: Option<SpreadsheetNumberFormat>,
}

/// Deserialize helper distinguishing an ABSENT field from an explicit
/// `null`: absent stays `None` (via `#[serde(default)]`), present — null or
/// value — becomes `Some(..)`. The standard serde double-Option pattern.
fn double_option<'de, T, D>(deserializer: D) -> Result<Option<Option<T>>, D::Error>
where
    T: Deserialize<'de>,
    D: serde::Deserializer<'de>,
{
    Deserialize::deserialize(deserializer).map(Some)
}

/// Border vocabulary (Track D slice 2). Styles match ECMA-376
/// ST_BorderStyle values so surgery serializes them verbatim; edges name
/// which sides of the CELL an edit touches ("outline" expansion over a
/// SELECTION is the caller's job — per cell, "all" and "outline" both mean
/// all four edges; "none" clears every edge, like `border: null`).
pub const SPREADSHEET_BORDER_STYLES: [&str; 4] = ["thin", "medium", "thick", "double"];
pub const SPREADSHEET_BORDER_EDGES: [&str; 7] =
    ["all", "outline", "top", "bottom", "left", "right", "none"];
pub const SPREADSHEET_ALIGN_H: [&str; 3] = ["left", "center", "right"];
pub const SPREADSHEET_ALIGN_V: [&str; 3] = ["top", "middle", "bottom"];
/// Border color when the directive omits one.
pub const SPREADSHEET_DEFAULT_BORDER_COLOR: &str = "#000000";

/// One border edge's committed state: a `SPREADSHEET_BORDER_STYLES` style
/// and a `#RRGGBB` color.
#[derive(
    Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize, schemars::JsonSchema,
)]
pub struct SpreadsheetBorderEdge {
    pub style: String,
    pub color: String,
}

/// Per-edge border state of one cell — the canonical shape stored in
/// `cell_styles.border_json` and carried whole by inverse batches. `None`
/// edge = no border on that edge. Field order is the stored-JSON key order;
/// keep it stable (ledger replay must reproduce the same bytes).
#[derive(Debug, Clone, Default, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
pub struct SpreadsheetBorders {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub top: Option<SpreadsheetBorderEdge>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub right: Option<SpreadsheetBorderEdge>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub bottom: Option<SpreadsheetBorderEdge>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub left: Option<SpreadsheetBorderEdge>,
}

impl SpreadsheetBorders {
    /// True when no edge carries a border — normalized to "no borders"
    /// (`None`) everywhere instead of being stored.
    pub fn is_empty(&self) -> bool {
        self.top.is_none() && self.right.is_none() && self.bottom.is_none() && self.left.is_none()
    }
}

/// Border directive on one style edit. Two forms share the struct, exactly
/// one per directive (validated before the ledger append):
///
/// - edge-set form `{edges, style, color?}` — MERGE: apply `style` +
///   `color` (default `#000000`) to the named edges ("all"/"outline" = all
///   four edges of the cell), leaving other edges alone; `edges: "none"`
///   clears every edge (same result as `border: null`).
/// - per-edge form `{top?, right?, bottom?, left?}` — REPLACE the whole
///   edge set with exactly the given edges. Inverse batches use this form
///   so undo restores the exact prior edge set in one entry.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize, schemars::JsonSchema)]
pub struct SpreadsheetBorderDirective {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub edges: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub style: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub color: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub top: Option<SpreadsheetBorderEdge>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub right: Option<SpreadsheetBorderEdge>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub bottom: Option<SpreadsheetBorderEdge>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub left: Option<SpreadsheetBorderEdge>,
}

impl SpreadsheetBorderDirective {
    /// True when any per-edge field is present (the REPLACE form).
    pub fn uses_per_edge_form(&self) -> bool {
        self.top.is_some() || self.right.is_some() || self.bottom.is_some() || self.left.is_some()
    }

    /// The per-edge REPLACE directive for a committed edge set — what
    /// inverse batches carry so undo restores the exact prior edges.
    pub fn replacing(borders: &SpreadsheetBorders) -> Self {
        SpreadsheetBorderDirective {
            top: borders.top.clone(),
            right: borders.right.clone(),
            bottom: borders.bottom.clone(),
            left: borders.left.clone(),
            ..Default::default()
        }
    }
}

/// Alignment directive on one style edit. Each axis is itself three-state
/// (absent = leave that axis unchanged, `null` = clear it, value = set it):
/// `h` is left|center|right, `v` is top|middle|bottom.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize, schemars::JsonSchema)]
pub struct SpreadsheetAlignDirective {
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "double_option"
    )]
    pub h: Option<Option<String>>,
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "double_option"
    )]
    pub v: Option<Option<String>>,
}

/// One cell's style directive inside a `SetCellStyles` batch. Each field is
/// three-state: absent = leave that aspect unchanged; explicit `null` =
/// clear the aspect to default; a value sets it. Colors are `#RRGGBB`.
/// `border: null` clears every edge; `align: null` clears both axes.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct SpreadsheetCellStyleEdit {
    pub cell: String,
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "double_option"
    )]
    pub font_color: Option<Option<String>>,
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "double_option"
    )]
    pub bold: Option<Option<bool>>,
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "double_option"
    )]
    pub italic: Option<Option<bool>>,
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "double_option"
    )]
    pub underline: Option<Option<bool>>,
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "double_option"
    )]
    pub fill_color: Option<Option<String>>,
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "double_option"
    )]
    pub border: Option<Option<SpreadsheetBorderDirective>>,
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "double_option"
    )]
    pub align: Option<Option<SpreadsheetAlignDirective>>,
}

/// Worksheet visibility as declared by the source package (`<sheet
/// state="...">` in `xl/workbook.xml`). One owner for the vocabulary:
/// the import parses it, the model stores it, export writes it back.
/// `Visible` is the default everywhere a source does not declare a state.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum SheetVisibility {
    #[default]
    Visible,
    Hidden,
    VeryHidden,
}

impl SheetVisibility {
    /// Lift the `state` attribute value. Unknown or absent values fail
    /// open to `Visible`: a state Excel itself would not recognize must
    /// not hide a sheet from the user.
    pub fn from_workbook_state(state: Option<&str>) -> Self {
        match state {
            Some("hidden") => SheetVisibility::Hidden,
            Some("veryHidden") => SheetVisibility::VeryHidden,
            _ => SheetVisibility::Visible,
        }
    }

    /// The `state` attribute value to write. `None` for visible: Excel
    /// treats a missing attribute as visible, so the common case stays
    /// byte-quiet.
    pub fn workbook_state_attribute(self) -> Option<&'static str> {
        match self {
            SheetVisibility::Visible => None,
            SheetVisibility::Hidden => Some("hidden"),
            SheetVisibility::VeryHidden => Some("veryHidden"),
        }
    }

    /// Stable lowercase token for storage and wire formats.
    pub fn as_str(self) -> &'static str {
        match self {
            SheetVisibility::Visible => "visible",
            SheetVisibility::Hidden => "hidden",
            SheetVisibility::VeryHidden => "veryHidden",
        }
    }

    /// Parse `as_str` output. Unknown values fail open to `Visible`, as in
    /// `from_workbook_state`.
    ///
    /// Deliberately NOT named `from_str`: an exported inherent `from_str`
    /// shadows the `std::str::FromStr` reader's expectations (and trips
    /// `clippy::should_implement_trait`). This pairs with `as_str`, and the
    /// pairing is what `sheet_visibility_tokens_round_trip` locks.
    pub fn from_storage_token(value: &str) -> Self {
        match value {
            "hidden" => SheetVisibility::Hidden,
            "veryHidden" => SheetVisibility::VeryHidden,
            _ => SheetVisibility::Visible,
        }
    }
}

/// A typed fidelity warning from the import plan: a fact about what did
/// NOT survive import. Warnings are retained in the model's import
/// metadata alongside the workbook features, so they are inspectable
/// long after import — never console-only. The named feature may be absent
/// from the editable model or retained without calculation support.
///
/// These reach the agent verbatim in the `spreadsheet_model_open` result,
/// so the field names are camelCase like every other wire payload.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", rename_all_fields = "camelCase")]
pub enum SpreadsheetImportWarning {
    /// Legacy BIFF cells/formulas are imported, but original formatting,
    /// charts, macros and other unsupported workbook features are not retained.
    /// Saving produces a new XLSX; the source XLS is never patched.
    LegacyXls {},
    /// Native charts/drawings on the sheet could not be read and are
    /// absent from the model.
    UnreadableNativeCharts { sheet: String, error: String },
    /// A well-formed native chart part uses features the importer does
    /// not model (unrecognized plot area or chart kind). The chart is
    /// absent from the model; the grid is intact.
    UnsupportedNativeChart { sheet: String, chart_part: String },
    /// The chart is in the model, drawn without the listed features. The
    /// retained chart part is untouched, so an in-place save still carries
    /// them; only the view and a rebuilt workbook go without.
    SimplifiedNativeChart {
        sheet: String,
        chart_part: String,
        omitted: Vec<NativeChartOmission>,
    },
    /// What-if data tables retain source formula metadata and caches on an
    /// untouched anchor, but the calculation engine cannot refresh them.
    UncalculatedDataTables { sheet: String, formula_count: usize },
    /// The workbook was read by the in-memory compatibility importer, not
    /// the streaming one, for `reason`. What that costs depends on the
    /// reason; a model cut short by a row limit is marked truncated
    /// separately.
    CompatibilityImport { reason: CompatibilityImportReason },
    /// Columns of a CSV or TSV file that look like dates but can be read in
    /// two ways (`03/04/2026`, or a two-digit year). They stay text, so a
    /// date formula over them finds no dates. `columns` holds column letters.
    UnclearTextDates { sheet: String, columns: Vec<String> },
    /// The import produced more warnings than the ledger event retains
    /// (`IMPORT_WARNINGS_MAX`). Names how many were dropped so a capped
    /// list can never be mistaken for a complete one.
    AdditionalWarningsOmitted { omitted: usize },
}

/// Why a workbook could not take the streaming import.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", rename_all_fields = "camelCase")]
pub enum CompatibilityImportReason {
    /// The workbook carries GlassWork's hidden metadata sheets without the
    /// manifest current exports write: an older GlassWork export. Its
    /// package is retained and nothing is dropped; the whole workbook is
    /// held in memory while it is read.
    GlassWorkSheetsWithoutManifest {},
    /// The format has no streaming reader (`xlsb`, `ods`). Cells and
    /// formulas are imported; formatting, charts, macros and other workbook
    /// features are not retained, and saving produces a new XLSX.
    FormatWithoutStreamingReader { format: String },
}

/// One feature of a native chart that the importer read past: the model
/// has no place for it, so the imported chart is drawn without it.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", rename_all_fields = "camelCase")]
pub enum NativeChartOmission {
    /// A plot of a kind the model has no chart for (`radarChart`,
    /// `bar3DChart`), sharing the plot area with one it has. All of that
    /// plot's series are absent.
    PlotType {
        element: String,
    },
    /// Series whose values are literal numbers, not a cell range.
    SeriesWithoutCellRange {
        count: usize,
    },
    /// Plots on a second value axis are drawn on the first.
    SecondaryAxis {},
    Trendlines {},
    ErrorBars {},
}

/// One styled cell of the projection. `None` = that aspect is unset.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SpreadsheetCellStyle {
    pub font_color: Option<String>,
    pub bold: Option<bool>,
    pub italic: Option<bool>,
    pub underline: Option<bool>,
    pub fill_color: Option<String>,
    /// Per-edge borders; `None` = the cell has no model borders.
    pub borders: Option<SpreadsheetBorders>,
    pub align_h: Option<String>,
    pub align_v: Option<String>,
}

impl SpreadsheetCellStyle {
    /// True when every aspect is unset — the projection row is then deleted
    /// instead of stored.
    pub fn is_unstyled(&self) -> bool {
        self.font_color.is_none()
            && self.bold.is_none()
            && self.italic.is_none()
            && self.underline.is_none()
            && self.fill_color.is_none()
            && self.borders.is_none()
            && self.align_h.is_none()
            && self.align_v.is_none()
    }

    /// The wire shape carried by `cells_updated` entries and `fetch_range`
    /// cells.
    pub fn to_state(&self) -> SpreadsheetCellStyleState {
        let edge = |edge: &Option<SpreadsheetBorderEdge>| {
            edge.as_ref().map(|edge| SpreadsheetBorderEdgeState {
                s: edge.style.clone(),
                c: edge.color.clone(),
            })
        };
        SpreadsheetCellStyleState {
            fc: self.font_color.clone(),
            b: self.bold,
            i: self.italic,
            u: self.underline,
            bg: self.fill_color.clone(),
            bd: self.borders.as_ref().map(|borders| SpreadsheetBorderState {
                t: edge(&borders.top),
                b: edge(&borders.bottom),
                l: edge(&borders.left),
                r: edge(&borders.right),
            }),
            al: (self.align_h.is_some() || self.align_v.is_some()).then(|| SpreadsheetAlignState {
                h: self.align_h.clone(),
                v: self.align_v.clone(),
            }),
        }
    }
}

/// Wire shape of one cell's style, riding along as `st` on `cells_updated`
/// entries and `fetch_range` cells: `fc` font color, `b` bold, `bg` fill,
/// `bd` per-edge borders, `al` alignment. Field names are the wire contract
/// shared with the frontend; do not rename.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct SpreadsheetCellStyleState {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub fc: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub b: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub i: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub u: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub bg: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub bd: Option<SpreadsheetBorderState>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub al: Option<SpreadsheetAlignState>,
}

/// Wire shape of one cell's borders (`st.bd`): edges keyed `t`/`b`/`l`/`r`,
/// each `{s: style, c: "#RRGGBB"}`. Wire contract; do not rename.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct SpreadsheetBorderState {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub t: Option<SpreadsheetBorderEdgeState>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub b: Option<SpreadsheetBorderEdgeState>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub l: Option<SpreadsheetBorderEdgeState>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub r: Option<SpreadsheetBorderEdgeState>,
}

/// One wire border edge: `s` style, `c` color.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct SpreadsheetBorderEdgeState {
    pub s: String,
    pub c: String,
}

/// Wire shape of one cell's alignment (`st.al`). Wire contract; do not
/// rename.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct SpreadsheetAlignState {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub h: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub v: Option<String>,
}

/// Validate and canonicalize a `#RRGGBB` color to uppercase; `None` when
/// the input is not a 6-digit hex color.
pub(crate) fn normalize_hex_color(value: &str) -> Option<String> {
    let hex = value.trim().strip_prefix('#')?;
    if hex.len() != 6 || !hex.bytes().all(|byte| byte.is_ascii_hexdigit()) {
        return None;
    }
    Some(format!("#{}", hex.to_ascii_uppercase()))
}

/// Lenient canonicalization for the projection write path: valid colors
/// uppercase, anything else stored trimmed as-is (deterministic either
/// way, so replay reproduces the same bytes).
pub(crate) fn canonical_hex_color(value: &str) -> String {
    normalize_hex_color(value).unwrap_or_else(|| value.trim().to_string())
}

/// Parse a committed `border_json` column value; `None` for NULL, empty, or
/// unparseable text (lenient — replay must never fail on a row's contents).
pub(crate) fn borders_from_json(text: Option<String>) -> Option<SpreadsheetBorders> {
    let parsed = serde_json::from_str::<SpreadsheetBorders>(text?.as_str()).ok()?;
    (!parsed.is_empty()).then_some(parsed)
}

/// Canonical `border_json` text for a committed edge set. Field order is
/// fixed by `SpreadsheetBorders`, so replay reproduces identical bytes.
pub(crate) fn borders_to_json(borders: &Option<SpreadsheetBorders>) -> Option<String> {
    borders
        .as_ref()
        .map(|borders| serde_json::to_string(borders).expect("borders serialize to JSON"))
}

/// Apply one edit's border/alignment directives (plus nothing else) onto a
/// committed style — THE merge implementation shared by the live apply and
/// ledger replay. Lenient like the color path: the strict gate runs before
/// the ledger append, so unknown vocabulary here (a legacy event) merges
/// deterministically instead of failing replay — an unknown edge set
/// touches nothing, an unknown style/alignment stores trimmed as-is.
pub(crate) fn apply_border_align_directives(
    style: &mut SpreadsheetCellStyle,
    edit: &SpreadsheetCellStyleEdit,
) {
    if let Some(directive) = &edit.border {
        style.borders = match directive {
            None => None,
            Some(directive) if directive.uses_per_edge_form() => {
                let canonical = |edge: &Option<SpreadsheetBorderEdge>| {
                    edge.as_ref().map(|edge| SpreadsheetBorderEdge {
                        style: edge.style.trim().to_ascii_lowercase(),
                        color: canonical_hex_color(&edge.color),
                    })
                };
                let replaced = SpreadsheetBorders {
                    top: canonical(&directive.top),
                    right: canonical(&directive.right),
                    bottom: canonical(&directive.bottom),
                    left: canonical(&directive.left),
                };
                (!replaced.is_empty()).then_some(replaced)
            }
            Some(directive) => {
                let edges = directive
                    .edges
                    .as_deref()
                    .unwrap_or_default()
                    .trim()
                    .to_ascii_lowercase();
                if edges == "none" {
                    None
                } else {
                    let edge = SpreadsheetBorderEdge {
                        style: directive
                            .style
                            .as_deref()
                            .unwrap_or("thin")
                            .trim()
                            .to_ascii_lowercase(),
                        color: canonical_hex_color(
                            directive
                                .color
                                .as_deref()
                                .unwrap_or(SPREADSHEET_DEFAULT_BORDER_COLOR),
                        ),
                    };
                    let mut merged = style.borders.clone().unwrap_or_default();
                    let all = edges == "all" || edges == "outline";
                    if all || edges == "top" {
                        merged.top = Some(edge.clone());
                    }
                    if all || edges == "right" {
                        merged.right = Some(edge.clone());
                    }
                    if all || edges == "bottom" {
                        merged.bottom = Some(edge.clone());
                    }
                    if all || edges == "left" {
                        merged.left = Some(edge);
                    }
                    (!merged.is_empty()).then_some(merged)
                }
            }
        };
    }
    if let Some(directive) = &edit.align {
        match directive {
            None => {
                style.align_h = None;
                style.align_v = None;
            }
            Some(directive) => {
                if let Some(axis) = &directive.h {
                    style.align_h = axis
                        .as_deref()
                        .map(|value| value.trim().to_ascii_lowercase());
                }
                if let Some(axis) = &directive.v {
                    style.align_v = axis
                        .as_deref()
                        .map(|value| value.trim().to_ascii_lowercase());
                }
            }
        }
    }
}

/// Chart kind vocabulary (Charts IR). `combo` mixes column and line series
/// (`line_on_combo` picks the line ones); `waterfall` is a Macabacus-style
/// stacked column with an invisible base series (`waterfall_role`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, schemars::JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum SpreadsheetChartKind {
    Column,
    ColumnStacked,
    ColumnPercentStacked,
    Bar,
    BarStacked,
    Line,
    Area,
    AreaStacked,
    Scatter,
    Combo,
    Waterfall,
    Pie,
    Doughnut,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, schemars::JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum SpreadsheetChartWaterfallRole {
    Base,
    Delta,
    Total,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, schemars::JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum SpreadsheetChartLegend {
    None,
    Bottom,
    Right,
    Top,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, schemars::JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum SpreadsheetChartTitleAlign {
    Start,
    Center,
    End,
}

/// Calendar unit carried by an imported Excel date axis. Keeping this in
/// the chart IR lets every renderer honor the workbook's authored tick
/// cadence instead of independently guessing from the number of points.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, schemars::JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum SpreadsheetChartDateUnit {
    Days,
    Months,
    Years,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, schemars::JsonSchema)]
pub struct SpreadsheetChartDataLabels {
    pub show: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub num_format: Option<String>,
    /// Zero-based point indexes for charts that label selected values only.
    /// `show: true` labels the whole series; this list is then ignored.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub points: Option<Vec<u32>>,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize, schemars::JsonSchema)]
pub struct SpreadsheetChartAxis {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub label: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub num_format: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub min: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub max: Option<f64>,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub date_axis: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub major_unit: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub major_time_unit: Option<SpreadsheetChartDateUnit>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub font_color: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub font_bold: Option<bool>,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize, schemars::JsonSchema)]
pub struct SpreadsheetChartStyle {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub palette: Option<Vec<String>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub gridlines: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub title_color: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub title_align: Option<SpreadsheetChartTitleAlign>,
    /// Whether line series render point markers. Absent preserves the
    /// existing authored-chart default; imports name Excel's choice.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub line_markers: Option<bool>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, schemars::JsonSchema)]
pub struct SpreadsheetChartSeries {
    /// Literal series name or a sheet-qualified A1 reference.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
    /// Sheet-qualified A1 range, e.g. `"Sheet1!$B$5:$M$5"`.
    pub values: String,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub secondary_axis: bool,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub line_on_combo: bool,
    /// `"#RRGGBB"`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub color: Option<String>,
    /// Per-point fill colors (`"#RRGGBB"` or null), aligned by point index.
    /// Null entries keep the series color/palette default. This is how a
    /// SINGLE series gets differently colored bars/slices; the palette
    /// colors whole series, not points.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub point_colors: Option<Vec<Option<String>>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub data_labels: Option<SpreadsheetChartDataLabels>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub waterfall_role: Option<SpreadsheetChartWaterfallRole>,
}

/// Chart definition carried by the chart operations and stored (as JSON) in
/// the charts projection. Field names are the wire contract shared with the
/// frontend; do not rename.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, schemars::JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum SpreadsheetChartPlacement {
    Floating,
    Cell,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, schemars::JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum SpreadsheetSparklineKind {
    Line,
    Column,
    WinLoss,
}

/// Behavior that only applies to a cell-placed chart. The chart object stays
/// the single durable annotation interface; this nested contract names the
/// few semantics a native Excel sparkline needs without widening the model
/// operation vocabulary.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize, schemars::JsonSchema)]
pub struct SpreadsheetSparklineOptions {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub kind: Option<SpreadsheetSparklineKind>,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub markers: bool,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub high_point: bool,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub low_point: bool,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub first_point: bool,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub last_point: bool,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub negative_points: bool,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub axis: bool,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, schemars::JsonSchema)]
pub struct SpreadsheetChartSpec {
    pub kind: SpreadsheetChartKind,
    /// Omitted for the long-standing floating chart behavior. `Cell` is an
    /// Excel sparkline: one one-dimensional series rendered at anchor_cell.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub placement: Option<SpreadsheetChartPlacement>,
    /// Cell-only type and point-emphasis behavior. Missing means a default
    /// line sparkline so ledgers written before this field remain identical.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub sparkline: Option<SpreadsheetSparklineOptions>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub title: Option<String>,
    /// Sheet-qualified A1 range for the category axis.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub categories: Option<String>,
    pub series: Vec<SpreadsheetChartSeries>,
    /// The category axis for every kind (drawn vertically for bar and
    /// bar_stacked). The preview ignores its num_format on text categories.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub x_axis: Option<SpreadsheetChartAxis>,
    /// The value axis for every kind (drawn horizontally for bar and
    /// bar_stacked).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub y_axis: Option<SpreadsheetChartAxis>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub y2_axis: Option<SpreadsheetChartAxis>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub legend: Option<SpreadsheetChartLegend>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub style: Option<SpreadsheetChartStyle>,
}

impl SpreadsheetChartSpec {
    /// Visit every A1 reference the spec holds — categories, series values,
    /// and series names that are references (not literals) — so structural
    /// remaps and sheet renames rewrite one place.
    pub(crate) fn for_each_reference_mut(&mut self, mut visit: impl FnMut(&mut String)) {
        if let Some(categories) = self.categories.as_mut() {
            visit(categories);
        }
        for series in &mut self.series {
            visit(&mut series.values);
            if let Some(name) = series.name.as_mut() {
                if split_sheet_qualified_ref(name).is_some() {
                    visit(name);
                }
            }
        }
    }
}

/// One chart row of the projection, in the camelCase wire shape shared by
/// the `spreadsheet_charts_list` command and the `cells_updated` ride-along.
#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SpreadsheetChartState {
    pub id: String,
    pub sheet_name: String,
    pub anchor_cell: String,
    pub width_px: f64,
    pub height_px: f64,
    pub spec: SpreadsheetChartSpec,
    pub created_at: String,
    pub updated_at: String,
}

#[derive(Debug, Clone, Serialize, Deserialize, schemars::JsonSchema)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum SpreadsheetModelOperation {
    SetCell {
        sheet: String,
        cell: String,
        #[serde(default)]
        value: Option<Value>,
        #[serde(default)]
        formula: Option<String>,
    },
    SetCells {
        sheet_name: String,
        cells: Vec<SpreadsheetCellEdit>,
    },
    /// Copy-fill a source block downward through `target_end_row`, the way
    /// Excel's fill handle does: formulas shift relative references by the
    /// row delta (absolute `$` references stay put), values and number
    /// formats copy verbatim, and blank source cells blank their targets.
    /// A multi-row source repeats cyclically. One tiny operation replaces
    /// hundreds of repetitive `set_cells` rows — the payload class that
    /// stalls slow models — so schedules and projections should always be
    /// built as one template row plus a `fill_down`.
    FillDown {
        sheet_name: String,
        /// A1 rect of the template block, e.g. "A7:H7" (single cell allowed).
        source_ref: String,
        /// Last row to fill, inclusive. Must be below the source block.
        target_end_row: u32,
    },
    InsertRows {
        sheet_name: String,
        row: u32,
        count: u32,
    },
    DeleteRows {
        sheet_name: String,
        row: u32,
        count: u32,
    },
    InsertCols {
        sheet_name: String,
        col: u32,
        count: u32,
    },
    DeleteCols {
        sheet_name: String,
        col: u32,
        count: u32,
    },
    /// Set a column's width in engine pixels (1-based `col`). Setting the
    /// engine default width clears the custom width. New variant: ledgers
    /// written before it existed never contain it, so replay is unaffected.
    SetColumnWidth {
        sheet_name: String,
        col: u32,
        width: f64,
    },
    /// Set a row's height in engine pixels (1-based `row`). Setting the
    /// engine default height clears the custom height. New variant: ledgers
    /// written before it existed never contain it, so replay is unaffected.
    SetRowHeight {
        sheet_name: String,
        row: u32,
        height: f64,
    },
    AddSheet {
        name: String,
        /// 0-based position in the sheet order; appended when omitted.
        #[serde(default)]
        index: Option<u32>,
    },
    RenameSheet {
        old: String,
        new: String,
    },
    DeleteSheet {
        name: String,
    },
    MoveSheet {
        name: String,
        /// Final 0-based workbook position.
        index: u32,
    },
    CopySheet {
        source: String,
        name: String,
        /// Final 0-based workbook position.
        index: u32,
    },
    SetSheetTabColor {
        name: String,
        #[serde(default)]
        color: Option<String>,
    },
    /// Keep the first `rows` rows and `columns` columns in view while the
    /// sheet scrolls. Zero for both unfreezes. Projection and export state
    /// ONLY, like styles. New variant: ledgers written before it existed
    /// never contain it, so replay is unaffected.
    SetFreezePanes {
        sheet_name: String,
        rows: u32,
        columns: u32,
    },
    /// Set per-cell display styles (font color, bold, fill). Projection and
    /// export state ONLY — styles never touch the calculation engine. Each
    /// entry sets ONLY the fields present; a present-but-null field clears
    /// that aspect to default. Inverse batches carry full pre-image entries
    /// (every aspect present) for exact undo.
    SetCellStyles {
        sheet_name: String,
        styles: Vec<SpreadsheetCellStyleEdit>,
    },
    AddComment {
        sheet: String,
        cell: String,
        body: String,
        #[serde(default)]
        author: Option<String>,
    },
    AddAssumption {
        label: String,
        #[serde(default)]
        value: Option<Value>,
        #[serde(default)]
        rationale: Option<String>,
        #[serde(default)]
        source_id: Option<String>,
    },
    AttachSource {
        sheet: String,
        cell: String,
        title: String,
        #[serde(default)]
        uri: Option<String>,
        #[serde(default)]
        source_type: Option<String>,
        #[serde(default)]
        anchor: Option<Value>,
        #[serde(default)]
        excerpt: Option<String>,
    },
    /// Remove the source currently attached to a cell. Unlike the internal
    /// id-addressed detach operation, this remains stable across undo/redo
    /// because it resolves whichever source is current when it executes.
    RemoveSource {
        sheet: String,
        cell: String,
    },
    /// Internal inverse of `AttachSource`. The public tool does not expose
    /// this operation, but recording it in undo batches keeps a value and
    /// its citation atomic: undo removes both the cell edit and the source
    /// link instead of leaving orphaned provenance behind.
    DetachSource {
        sheet: String,
        cell: String,
        source_id: String,
        #[serde(default)]
        previous_source_id: Option<String>,
    },
    /// Add a chart anchored at `anchor_cell`. Annotation-style (no engine
    /// involvement); `width`/`height` are pixels and default to 480x300.
    /// `chart_id` is accepted ONLY for inverse/replay batches so undo
    /// restores the same id; live applies mint one (see
    /// `assign_chart_ids` in spreadsheet::apply).
    AddChart {
        sheet_name: String,
        anchor_cell: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        width: Option<f64>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        height: Option<f64>,
        spec: SpreadsheetChartSpec,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        chart_id: Option<String>,
    },
    /// Declare a durable model invariant. The formula is re-evaluated after
    /// every later batch (by any actor) whose changed cells intersect its
    /// precedents, and the pass/fail state lands in the diagnostics
    /// projection. `assertion_id` is accepted ONLY for inverse/replay/redo
    /// batches so undo restores the same id (the AddChart.chart_id idiom);
    /// live applies mint one (see `assign_annotation_ids` in
    /// spreadsheet::apply). New variant: ledgers written before it existed
    /// never contain it, so replay is unaffected.
    AddAssertion {
        label: String,
        formula: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        tolerance: Option<f64>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        sheet_name: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        severity: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        assertion_id: Option<String>,
    },
    RemoveAssertion {
        assertion_id: String,
    },
    /// Update fields of an existing chart. `spec` replacement is
    /// WHOLE-spec — no deep merge.
    UpdateChart {
        chart_id: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        sheet_name: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        anchor_cell: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        width: Option<f64>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        height: Option<f64>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        spec: Option<SpreadsheetChartSpec>,
    },
    DeleteChart {
        chart_id: String,
    },
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SpreadsheetModelOperationResult {
    pub model_id: String,
    pub event_id: String,
    pub snapshot_id: String,
    pub affected_cells: Vec<String>,
}

/// One user/agent-authored ledger batch for Workbench's real change
/// inspector. Undo/redo events update `active`; they are not rendered as
/// duplicate change cards. `can_revert` is true only for the latest active
/// batch, preserving normal stack semantics and preventing an old inverse
/// from clobbering newer edits.
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SpreadsheetChangeBatch {
    pub sequence: i64,
    pub actor: String,
    pub created_at: String,
    pub operations: Vec<SpreadsheetModelOperation>,
    /// Cell inputs before each authored operation, in the same cell order.
    /// A missing entry means the ledger cannot identify that operation's pre-image.
    #[serde(skip_serializing_if = "std::collections::BTreeMap::is_empty")]
    pub previous_cell_values: std::collections::BTreeMap<usize, Vec<Value>>,
    pub active: bool,
    pub can_revert: bool,
    /// Current event that materialized this logical batch (the original or
    /// its latest redo). Internal because the UI addresses the stable root
    /// sequence; revert needs this event's freshly-generated inverse ids.
    #[serde(skip)]
    pub(crate) revert_sequence: i64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SpreadsheetModelRestoreResult {
    pub model_id: String,
    pub snapshot_id: Option<String>,
    pub replayed_event_count: usize,
    pub restored_cell_count: usize,
}

/// Split a sheet-qualified reference (`Sheet1!$B$3:$M$3`,
/// `'My Sheet'!$B$3`) into (sheet name, range part). `None` for
/// unqualified or malformed references.
pub(crate) fn split_sheet_qualified_ref(reference: &str) -> Option<(String, &str)> {
    let trimmed = reference.trim();
    if let Some(rest) = trimmed.strip_prefix('\'') {
        // Quoted sheet name; '' is an escaped quote.
        let mut name = String::new();
        let mut chars = rest.char_indices();
        while let Some((index, ch)) = chars.next() {
            if ch != '\'' {
                name.push(ch);
                continue;
            }
            match chars.next() {
                Some((_, '\'')) => name.push('\''),
                Some((_, '!')) => {
                    let range = &rest[index + 2..];
                    if name.is_empty() || range.is_empty() {
                        return None;
                    }
                    return Some((name, range));
                }
                _ => return None,
            }
        }
        None
    } else {
        let (name, range) = trimmed.split_once('!')?;
        if name.is_empty() || range.is_empty() {
            return None;
        }
        Some((name.to_string(), range))
    }
}

impl SpreadsheetModelOperation {
    /// Operations executed by the calculation engine (as opposed to
    /// annotation operations that only touch DuckDB metadata tables).
    /// A column width or row height change: an engine operation that reads
    /// and writes no cell.
    pub fn is_dimension_operation(&self) -> bool {
        matches!(
            self,
            Self::SetColumnWidth { .. } | Self::SetRowHeight { .. }
        )
    }

    pub fn is_engine_operation(&self) -> bool {
        !matches!(
            self,
            Self::SetCellStyles { .. }
                | Self::SetSheetTabColor { .. }
                | Self::SetFreezePanes { .. }
                | Self::AddComment { .. }
                | Self::AddAssumption { .. }
                | Self::AttachSource { .. }
                | Self::RemoveSource { .. }
                | Self::DetachSource { .. }
                | Self::AddChart { .. }
                | Self::UpdateChart { .. }
                | Self::DeleteChart { .. }
                | Self::AddAssertion { .. }
                | Self::RemoveAssertion { .. }
        )
    }
}

#[cfg(test)]
mod tests {
    use super::SheetVisibility;

    #[test]
    fn cached_value_type_is_durable_but_absent_from_public_edit_schema() {
        let mut edit: super::SpreadsheetCellEdit = serde_json::from_value(serde_json::json!({
            "cell_ref":"A1", "value":"#VALUE!", "formula":"=NOPE(1)"
        }))
        .unwrap();
        assert!(edit.cached_value_type.is_none());
        assert!(serde_json::to_value(&edit)
            .unwrap()
            .get("cached_value_type")
            .is_none());
        edit.cached_value_type = Some("e".into());
        let encoded = serde_json::to_value(&edit).unwrap();
        assert_eq!(encoded["value"], "#VALUE!");
        assert_eq!(
            serde_json::from_value::<super::SpreadsheetCellEdit>(encoded).unwrap(),
            edit
        );
        let schema =
            serde_json::to_value(schemars::schema_for!(super::SpreadsheetModelOperation)).unwrap();
        assert!(!schema.to_string().contains("cached_value_type"));
    }

    /// The OOXML `state` attribute, the storage token, and the write-back
    /// attribute must agree: a hidden sheet that survives a rebuild must
    /// still be hidden when Excel opens the file.
    #[test]
    fn sheet_visibility_tokens_round_trip() {
        assert_eq!(
            SheetVisibility::from_workbook_state(None),
            SheetVisibility::Visible
        );
        assert_eq!(
            SheetVisibility::from_workbook_state(Some("visible")),
            SheetVisibility::Visible
        );
        assert_eq!(
            SheetVisibility::from_workbook_state(Some("hidden")),
            SheetVisibility::Hidden
        );
        assert_eq!(
            SheetVisibility::from_workbook_state(Some("veryHidden")),
            SheetVisibility::VeryHidden
        );
        // Unknown states fail open to visible: a state Excel itself would
        // not recognize must not hide a sheet from the user.
        assert_eq!(
            SheetVisibility::from_workbook_state(Some("bogus")),
            SheetVisibility::Visible
        );
        for visibility in [
            SheetVisibility::Visible,
            SheetVisibility::Hidden,
            SheetVisibility::VeryHidden,
        ] {
            assert_eq!(
                SheetVisibility::from_storage_token(visibility.as_str()),
                visibility,
                "storage token round-trip"
            );
            assert_eq!(
                SheetVisibility::from_workbook_state(visibility.workbook_state_attribute()),
                visibility,
                "workbook attribute round-trip"
            );
        }
        assert_eq!(SheetVisibility::Visible.workbook_state_attribute(), None);
    }
}
