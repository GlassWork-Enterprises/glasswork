//! Charts GlassSlides draws as shapes: a group (`p:grpSp`) of DrawingML
//! rectangles, custom outlines and text boxes, laid out from a data table,
//! with the table itself kept in a tags part the group names
//! (`p:nvGrpSpPr/p:nvPr/p:custDataLst/p:tags`): `ppt/tags/tagN.xml`
//! holding `<p:tag name="GLASSSLIDES_CHART_V1" val="{json}"/>`. Any reader
//! draws the shapes. It is not a native chart: PowerPoint shows a group,
//! and its Edit Data is unavailable. Whether PowerPoint keeps the tag, and
//! so the data, when it saves is unverified (`native-powerpoint.md`, NOT
//! RUN); LibreOffice drops it.
//!
//! The layout is deterministic: the same data in the same box always gives
//! the same shapes, so `update_chart_data` can redraw a chart and
//! verification can recompute what it must find. Label widths are
//! estimated from their character counts, never measured in a face.
//!
//! The tag's JSON is bounded before it is parsed (`MAX_CHART_DATA_BYTES`
//! on the whole tags part) and parsed into the typed spec only, so its
//! depth is the spec's; a spec past `MAX_CHART_SERIES`,
//! `MAX_CHART_POINTS`, `MAX_CHART_LABEL_CHARS` or `MAX_CHART_VALUE` is not
//! read, with a warning. One open scans each tags part once, however many
//! groups name it, and a part backs one group at most (`read_tag`).
use super::limits::{
    MAX_CHART_DATA_BYTES, MAX_CHART_DECIMALS, MAX_CHART_LABEL_CHARS, MAX_CHART_POINTS,
    MAX_CHART_SERIES, MAX_CHART_VALUE, MAX_NUMBER_FORMAT_CHARS, MAX_NUMBER_FORMAT_LITERAL_CHARS,
    MAX_RETAINED_TEXT_CHARS, MIN_CHART_HEIGHT, MIN_CHART_WIDTH,
};
use super::xml::{self, Element};
use super::{Package, Relationship, SlideRect};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

/// The tag a chart's data is stored under. Versioned: a later layout or
/// schema takes a new name, so a reader never misreads an older one.
pub(super) const CHART_TAG: &str = "GLASSSLIDES_CHART_V1";
/// The content type of a tags part.
pub(super) const TAGS_CONTENT_TYPE: &str =
    "application/vnd.openxmlformats-officedocument.presentationml.tags+xml";
/// PresentationML's namespace, which a new tags part binds to `p`.
pub(super) const PRESENTATIONML: &str =
    "http://schemas.openxmlformats.org/presentationml/2006/main";

/// How a chart draws its values.
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum SlidesChartKind {
    /// Horizontal bars, the first category at the top.
    Bar,
    /// Vertical bars, the first category at the left.
    Column,
    /// One line per series through its values, the first category at the
    /// left; needs at least two categories.
    Line,
    /// One series' values as wedges of a circle, clockwise from twelve
    /// o'clock; values must not be negative and must not all be zero.
    Pie,
}

impl SlidesChartKind {
    /// How receipts name the kind.
    pub(super) fn label(self) -> &'static str {
        match self {
            Self::Bar => "bar",
            Self::Column => "column",
            Self::Line => "line",
            Self::Pie => "pie",
        }
    }
}

/// One series: its name and one value per category.
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct SlidesChartSeries {
    pub name: String,
    pub values: Vec<f64>,
}

/// A chart's data table and how it is drawn: what `insert_chart` and
/// `update_chart_data` take and a chart object's `chart` reads back. The
/// title, series names and categories are each one line of at most
/// `max_chart_label_chars` characters; values lie within
/// ±`max_chart_value`.
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct SlidesChartSpec {
    pub kind: SlidesChartKind,
    /// Drawn centred above the plot; omitted or empty for no title.
    #[serde(default)]
    pub title: Option<String>,
    /// One label per point, in order.
    #[cfg_attr(
        feature = "schema",
        schemars(length(min = 1, max = "crate::glass_slides::limits::MAX_CHART_POINTS"))
    )]
    pub categories: Vec<String>,
    /// At least one series, each with one value per category. A pie takes
    /// exactly one.
    #[cfg_attr(
        feature = "schema",
        schemars(length(min = 1, max = "crate::glass_slides::limits::MAX_CHART_SERIES"))
    )]
    pub series: Vec<SlidesChartSeries>,
    /// How axis values are written: an Excel-style code
    /// `[prefix](0|#,##0)[.0 to .000000][%][suffix]`, such as `$#,##0.0`,
    /// `0%` or `#,##0 kt`. Omitted, it writes thousands separators and as
    /// many decimals as the axis step needs.
    #[serde(default)]
    pub number_format: Option<String>,
}

impl SlidesChartSpec {
    /// The chart's title, series names and categories, a line each: what
    /// search finds in a chart (`SlideShape::retained_text`), cut to
    /// `MAX_RETAINED_TEXT_CHARS`, and whether it was cut.
    pub(super) fn searchable_text(&self) -> (String, bool) {
        let text = self
            .title
            .iter()
            .chain(self.series.iter().map(|series| &series.name))
            .chain(&self.categories)
            .filter(|text| !text.is_empty())
            .map(String::as_str)
            .collect::<Vec<_>>()
            .join("\n");
        let cut = text.chars().nth(MAX_RETAINED_TEXT_CHARS).is_some();
        (text.chars().take(MAX_RETAINED_TEXT_CHARS).collect(), cut)
    }
}

/// Why `spec` cannot be drawn, else how its values are written.
pub(super) fn check(spec: &SlidesChartSpec) -> Result<NumberFormat, String> {
    let points = spec.categories.len();
    if spec.series.is_empty() || spec.series.len() > MAX_CHART_SERIES {
        return Err(format!(
            "A chart needs 1 to {MAX_CHART_SERIES} series; this one has {}",
            spec.series.len()
        ));
    }
    if points == 0 || points > MAX_CHART_POINTS {
        return Err(format!(
            "A chart needs 1 to {MAX_CHART_POINTS} categories; this one has {points}"
        ));
    }
    let labels = spec
        .title
        .iter()
        .chain(&spec.categories)
        .chain(spec.series.iter().map(|series| &series.name));
    for label in labels {
        if label.chars().nth(MAX_CHART_LABEL_CHARS).is_some() {
            return Err(format!(
                "A chart's title, series names and categories may each have at most {MAX_CHART_LABEL_CHARS} characters"
            ));
        }
        if !plain_line(label) {
            return Err(
                "A chart's title, series names and categories are one line each, without control characters, U+FFFE or U+FFFF".into(),
            );
        }
    }
    for series in &spec.series {
        if series.values.len() != points {
            return Err(format!(
                "Series '{}' has {} values for {points} categories; give one value per category",
                series.name,
                series.values.len()
            ));
        }
        if series
            .values
            .iter()
            .any(|value| !value.is_finite() || value.abs() > MAX_CHART_VALUE)
        {
            return Err(format!(
                "Series '{}' has a value that is not a number within ±{MAX_CHART_VALUE:e}",
                series.name
            ));
        }
    }
    match spec.kind {
        // `points` is at least one here.
        SlidesChartKind::Line if points == 1 => {
            return Err("A line chart needs at least two categories".into())
        }
        SlidesChartKind::Pie => {
            let [series] = spec.series.as_slice() else {
                return Err("A pie chart takes exactly one series".into());
            };
            if series.values.iter().any(|value| *value < 0.0)
                || series.values.iter().sum::<f64>() <= 0.0
            {
                return Err(
                    "A pie chart's values must not be negative, and at least one must be above zero"
                        .into(),
                );
            }
        }
        _ => {}
    }
    NumberFormat::parse(spec.number_format.as_deref())
}

/// `text` is one line XML can hold: no control character (tab and line
/// feed included), and neither U+FFFE nor U+FFFF.
fn plain_line(text: &str) -> bool {
    !text
        .chars()
        .any(|ch| ch.is_control() || matches!(ch, '\u{FFFE}' | '\u{FFFF}'))
}

/// Why `rect` is too small for a chart's labels.
pub(super) fn check_box(rect: &SlideRect) -> Result<(), String> {
    if rect.width < MIN_CHART_WIDTH || rect.height < MIN_CHART_HEIGHT {
        return Err(format!(
            "A chart's box must be at least {MIN_CHART_WIDTH} by {MIN_CHART_HEIGHT} points, room for its labels"
        ));
    }
    Ok(())
}

/// How a chart writes its values; see `SlidesChartSpec::number_format`.
#[derive(Debug, Clone, PartialEq)]
pub(super) struct NumberFormat {
    prefix: String,
    suffix: String,
    /// Digits after the point; `None` takes as many as the axis step needs.
    decimals: Option<usize>,
    thousands: bool,
    percent: bool,
}

impl NumberFormat {
    fn parse(code: Option<&str>) -> Result<Self, String> {
        let Some(code) = code else {
            return Ok(Self {
                prefix: String::new(),
                suffix: String::new(),
                decimals: None,
                thousands: true,
                percent: false,
            });
        };
        let refused = || {
            format!("number_format {code:?} is not one GlassSlides writes: give [prefix]0 or [prefix]#,##0, then optionally .0 to .000000, then optionally % and a suffix of up to {MAX_NUMBER_FORMAT_LITERAL_CHARS} characters, such as \"$#,##0.0\" or \"0%\"")
        };
        if code.chars().nth(MAX_NUMBER_FORMAT_CHARS).is_some() {
            return Err(refused());
        }
        let start = code.find(['#', '0']).ok_or_else(refused)?;
        let (prefix, rest) = code.split_at(start);
        let (thousands, rest) = match rest.strip_prefix("#,##0") {
            Some(rest) => (true, rest),
            None => (false, rest.strip_prefix('0').ok_or_else(refused)?),
        };
        let (decimals, rest) = match rest.strip_prefix('.') {
            Some(rest) => {
                let digits = rest.len() - rest.trim_start_matches('0').len();
                if digits == 0 || digits > MAX_CHART_DECIMALS {
                    return Err(refused());
                }
                (digits, &rest[digits..])
            }
            None => (0, rest),
        };
        let (percent, suffix) = match rest.strip_prefix('%') {
            Some(suffix) => (true, suffix),
            None => (false, rest),
        };
        let literal = |text: &str| {
            text.chars().nth(MAX_NUMBER_FORMAT_LITERAL_CHARS).is_none()
                && plain_line(text)
                && !text
                    .chars()
                    .any(|ch| ch.is_ascii_digit() || "#.,%\"\\;[]@*_".contains(ch))
        };
        if !literal(prefix) || !literal(suffix) {
            return Err(refused());
        }
        Ok(Self {
            prefix: prefix.into(),
            suffix: suffix.into(),
            decimals: Some(decimals),
            thousands,
            percent,
        })
    }

    /// `value` written with `decimals` digits after the point, unless the
    /// format fixes its own. A value that rounds to zero has no sign.
    pub(super) fn write(&self, value: f64, decimals: usize) -> String {
        let decimals = self.decimals.unwrap_or(decimals);
        let value = if self.percent { value * 100.0 } else { value };
        let digits = format!("{:.*}", decimals, value.abs());
        let negative = value < 0.0 && digits.bytes().any(|byte| matches!(byte, b'1'..=b'9'));
        let (whole, fraction) = match digits.split_once('.') {
            Some((whole, fraction)) => (whole, format!(".{fraction}")),
            None => (digits.as_str(), String::new()),
        };
        let whole = if self.thousands {
            let mut grouped = String::new();
            for (index, digit) in whole.chars().enumerate() {
                if index > 0 && (whole.len() - index) % 3 == 0 {
                    grouped.push(',');
                }
                grouped.push(digit);
            }
            grouped
        } else {
            whole.to_owned()
        };
        format!(
            "{}{}{whole}{fraction}{}{}",
            if negative { "-" } else { "" },
            self.prefix,
            if self.percent { "%" } else { "" },
            self.suffix
        )
    }
}

/// A value axis: whole steps from `min` to `max` that include zero and
/// every value, about five of them. A step is never finer than the labels
/// can write (`MAX_CHART_DECIMALS` digits): values closer to zero than that,
/// down to the smallest `f64`, share an axis of one such step.
struct Axis {
    min: f64,
    max: f64,
    ticks: Vec<f64>,
    /// Digits after the point the step needs, at most `MAX_CHART_DECIMALS`.
    decimals: usize,
}

impl Axis {
    fn new(values: impl Iterator<Item = f64>) -> Self {
        let (low, high) = values.fold((0.0_f64, 0.0_f64), |(low, high), value| {
            (low.min(value), high.max(value))
        });
        // Five of the finest step the labels write: a narrower span would
        // take a step they cannot write, and a subnormal one a step of zero.
        let finest = 5.0 * 10_f64.powi(-(MAX_CHART_DECIMALS as i32));
        let span = if high > low {
            (high - low).max(finest)
        } else {
            1.0
        };
        let rough = span / 5.0;
        let magnitude = 10_f64.powf(rough.log10().floor());
        let step = [1.0, 2.0, 5.0, 10.0]
            .iter()
            .map(|multiple| multiple * magnitude)
            .find(|step| *step >= rough)
            .unwrap_or(10.0 * magnitude);
        // Ticks are whole multiples of the step, so zero is exactly one.
        let first = (low / step).floor() as i64;
        let last = ((high / step).ceil() as i64).max(first + 1);
        Self {
            min: first as f64 * step,
            max: last as f64 * step,
            ticks: (first..=last)
                .map(|tick| tick as f64 * step + 0.0)
                .collect(),
            decimals: ((-step.log10().floor()).max(0.0) as usize).min(MAX_CHART_DECIMALS),
        }
    }
}

// Layout constants, in points.
const PADDING: f64 = 6.0;
const GAP: f64 = 4.0;
const TITLE_SIZE: f64 = 14.0;
const TITLE_HEIGHT: f64 = 20.0;
const LABEL_SIZE: f64 = 9.0;
const LABEL_HEIGHT: f64 = 12.0;
const LEGEND_ROW: f64 = 14.0;
const LEGEND_KEY: f64 = 8.0;
/// The share of a category's slot its bars fill; the rest is the gap
/// between categories.
const BAR_SHARE: f64 = 0.75;
const GRID_WIDTH: f64 = 0.5;
const AXIS_WIDTH: f64 = 0.75;
/// A line series' stroke and a pie wedge's outline, in points.
pub(super) const LINE_WIDTH: f64 = 2.0;
pub(super) const WEDGE_OUTLINE: f64 = 1.0;
/// A label's estimated width per character, as a share of its size: wide
/// enough for most Latin text in the deck's default faces.
const CHARACTER_WIDTH: f64 = 0.55;

fn estimated_width(text: &str, size: f64) -> f64 {
    text.chars().count() as f64 * size * CHARACTER_WIDTH
}

/// What colour a chart shape is drawn in: a series' (or a pie category's)
/// theme accent, or one of the chart's fixed greys and white.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum ChartColour {
    /// Accents 1 to 6 in turn, then the same six darkened to 60 percent
    /// lightness, then again.
    Series(usize),
    Grid,
    Axis,
    Label,
    Title,
    Outline,
}

impl ChartColour {
    /// The DrawingML colour element, with the DrawingML prefix `a`.
    pub(super) fn drawingml(self, a: &str) -> String {
        let rgb = |hex: &str| format!(r#"<{a}srgbClr val="{hex}"/>"#);
        match self {
            Self::Series(index) => {
                let slot = index % 6 + 1;
                if (index / 6) % 2 == 1 {
                    format!(
                        r#"<{a}schemeClr val="accent{slot}"><{a}lumMod val="60000"/></{a}schemeClr>"#
                    )
                } else {
                    format!(r#"<{a}schemeClr val="accent{slot}"/>"#)
                }
            }
            Self::Grid => rgb("D9D9D9"),
            Self::Axis => rgb("8C8C8C"),
            Self::Label => rgb("595959"),
            Self::Title => rgb("404040"),
            Self::Outline => rgb("FFFFFF"),
        }
    }
}

/// How a label's text sits in its box.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum ChartAlign {
    Left,
    Centre,
    Right,
}

impl ChartAlign {
    /// `algn` as DrawingML writes it and `SlideParagraph::alignment` reads it.
    pub(super) fn algn(self) -> &'static str {
        match self {
            Self::Left => "l",
            Self::Centre => "ctr",
            Self::Right => "r",
        }
    }
}

/// One shape of a drawn chart, at its box on the slide.
#[derive(Debug, Clone, PartialEq)]
pub(super) struct ChartMark {
    pub name: String,
    pub rect: SlideRect,
    pub kind: ChartMarkKind,
}

#[derive(Debug, Clone, PartialEq)]
pub(super) enum ChartMarkKind {
    /// A filled rectangle: a bar, a gridline, the axis line, a legend key.
    Box(ChartColour),
    /// A text box of one line that does not wrap.
    Label {
        text: String,
        size: f64,
        bold: bool,
        align: ChartAlign,
        colour: ChartColour,
    },
    /// An open outline through `points` (from the box's top-left corner),
    /// stroked `LINE_WIDTH` wide.
    Line {
        points: Vec<(f64, f64)>,
        colour: ChartColour,
    },
    /// A wedge of the circle the box holds, from `start` clockwise through
    /// `sweep`, both in 60,000ths of a degree from three o'clock, outlined
    /// in white.
    Wedge {
        start: i64,
        sweep: i64,
        colour: ChartColour,
    },
}

/// A region of the chart's box being laid out.
#[derive(Clone, Copy)]
struct Region {
    x: f64,
    y: f64,
    width: f64,
    height: f64,
}

impl Region {
    fn rect(self) -> SlideRect {
        SlideRect {
            x: self.x,
            y: self.y,
            width: self.width,
            height: self.height,
            rotation: 0.0,
        }
    }
}

fn filled(name: String, region: Region, colour: ChartColour) -> ChartMark {
    ChartMark {
        name,
        rect: region.rect(),
        kind: ChartMarkKind::Box(colour),
    }
}

fn label(name: String, region: Region, text: &str, align: ChartAlign) -> ChartMark {
    ChartMark {
        name,
        rect: region.rect(),
        kind: ChartMarkKind::Label {
            text: text.into(),
            size: LABEL_SIZE,
            bold: false,
            align,
            colour: ChartColour::Label,
        },
    }
}

/// The shapes that draw `spec` in `rect` (unrotated, on the slide), bottom
/// first: the plot's gridlines, bars or lines or wedges, axis line and
/// labels, then the title, then the legend. `spec` has passed `check`, and
/// `rect` `check_box`.
pub(super) fn layout(
    spec: &SlidesChartSpec,
    rect: &SlideRect,
    format: &NumberFormat,
) -> Vec<ChartMark> {
    let mut area = Region {
        x: rect.x + PADDING,
        y: rect.y + PADDING,
        width: rect.width - 2.0 * PADDING,
        height: rect.height - 2.0 * PADDING,
    };
    let mut top = Vec::new();
    if let Some(title) = spec.title.as_deref().filter(|title| !title.is_empty()) {
        top.push(ChartMark {
            name: "Chart title".into(),
            rect: Region {
                height: TITLE_HEIGHT,
                ..area
            }
            .rect(),
            kind: ChartMarkKind::Label {
                text: title.into(),
                size: TITLE_SIZE,
                bold: true,
                align: ChartAlign::Centre,
                colour: ChartColour::Title,
            },
        });
        area.y += TITLE_HEIGHT + GAP;
        area.height -= TITLE_HEIGHT + GAP;
    }
    let entries: Vec<String> = match spec.kind {
        SlidesChartKind::Pie => {
            let values = &spec.series[0].values;
            let total: f64 = values.iter().sum();
            spec.categories
                .iter()
                .zip(values)
                .map(|(category, value)| format!("{category} ({:.0}%)", 100.0 * value / total))
                .collect()
        }
        _ if spec.series.len() > 1 => spec
            .series
            .iter()
            .map(|series| series.name.clone())
            .collect(),
        _ => Vec::new(),
    };
    if !entries.is_empty() {
        let widest = entries
            .iter()
            .map(|entry| estimated_width(entry, LABEL_SIZE))
            .fold(0.0, f64::max);
        let width = (LEGEND_KEY + GAP + widest).min(area.width * 0.35);
        let legend = Region {
            x: area.x + area.width - width,
            width,
            ..area
        };
        area.width -= width + 2.0 * GAP;
        top.extend(legend_marks(&entries, legend));
    }
    let mut marks = match spec.kind {
        SlidesChartKind::Column | SlidesChartKind::Line => vertical(spec, area, format),
        SlidesChartKind::Bar => horizontal(spec, area, format),
        SlidesChartKind::Pie => pie(spec, area),
    };
    marks.extend(top);
    marks
}

/// A key and label per entry, a row each from the legend's top; entries
/// past the rows that fit end in a "+N more" row.
fn legend_marks(entries: &[String], legend: Region) -> Vec<ChartMark> {
    let rows = ((legend.height / LEGEND_ROW).floor() as usize).max(1);
    let shown = if entries.len() > rows {
        rows - 1
    } else {
        entries.len()
    };
    let row = |index: usize| Region {
        y: legend.y + index as f64 * LEGEND_ROW,
        height: LEGEND_ROW,
        ..legend
    };
    let mut marks = Vec::new();
    for (index, entry) in entries.iter().take(shown).enumerate() {
        let at = row(index);
        marks.push(filled(
            format!("Legend key {}", index + 1),
            Region {
                y: at.y + (LEGEND_ROW - LEGEND_KEY) / 2.0,
                width: LEGEND_KEY,
                height: LEGEND_KEY,
                ..at
            },
            ChartColour::Series(index),
        ));
        marks.push(label(
            format!("Legend label {}", index + 1),
            Region {
                x: at.x + LEGEND_KEY + GAP,
                width: at.width - LEGEND_KEY - GAP,
                ..at
            },
            entry,
            ChartAlign::Left,
        ));
    }
    if shown < entries.len() {
        marks.push(label(
            "Legend more".into(),
            row(shown),
            &format!("+{} more", entries.len() - shown),
            ChartAlign::Left,
        ));
    }
    marks
}

/// Every value of every series.
fn values(spec: &SlidesChartSpec) -> impl Iterator<Item = f64> + '_ {
    spec.series
        .iter()
        .flat_map(|series| series.values.iter().copied())
}

/// Every `every`th index below `count`, from 0: labels that would crowd
/// their neighbours are left out.
fn spaced(count: usize, every: usize) -> impl Iterator<Item = usize> {
    (0..count).step_by(every.max(1))
}

/// A column or line chart: categories across, values up.
fn vertical(spec: &SlidesChartSpec, area: Region, format: &NumberFormat) -> Vec<ChartMark> {
    let axis = Axis::new(values(spec));
    let texts: Vec<String> = axis
        .ticks
        .iter()
        .map(|tick| format.write(*tick, axis.decimals))
        .collect();
    let widest = texts
        .iter()
        .map(|text| estimated_width(text, LABEL_SIZE))
        .fold(0.0, f64::max);
    let labels_width = (widest + GAP).min(area.width * 0.25);
    let plot = Region {
        x: area.x + labels_width,
        y: area.y + LABEL_HEIGHT / 2.0,
        width: area.width - labels_width,
        height: area.height - LABEL_HEIGHT / 2.0 - GAP - LABEL_HEIGHT,
    };
    let y = |value: f64| plot.y + plot.height * (axis.max - value) / (axis.max - axis.min);
    let mut marks = Vec::new();
    for (index, tick) in axis.ticks.iter().enumerate() {
        if *tick != 0.0 {
            marks.push(filled(
                format!("Gridline {}", index + 1),
                Region {
                    y: y(*tick) - GRID_WIDTH / 2.0,
                    height: GRID_WIDTH,
                    ..plot
                },
                ChartColour::Grid,
            ));
        }
    }
    let count = spec.categories.len();
    let slot = plot.width / count as f64;
    let centre = |index: usize| plot.x + slot * (index as f64 + 0.5);
    match spec.kind {
        SlidesChartKind::Line => {
            for (number, series) in spec.series.iter().enumerate() {
                let points = series
                    .values
                    .iter()
                    .enumerate()
                    .map(|(index, value)| (centre(index) - plot.x, y(*value) - plot.y))
                    .collect();
                marks.push(ChartMark {
                    name: format!("Line {}", number + 1),
                    rect: plot.rect(),
                    kind: ChartMarkKind::Line {
                        points,
                        colour: ChartColour::Series(number),
                    },
                });
            }
        }
        _ => {
            let group = slot * BAR_SHARE;
            let bar = group / spec.series.len() as f64;
            for (number, series) in spec.series.iter().enumerate() {
                for (index, value) in series.values.iter().enumerate() {
                    let (top, bottom) = (y(value.max(0.0)), y(value.min(0.0)));
                    marks.push(filled(
                        format!("Bar {}.{}", number + 1, index + 1),
                        Region {
                            x: plot.x
                                + slot * index as f64
                                + (slot - group) / 2.0
                                + number as f64 * bar,
                            y: top,
                            width: bar,
                            height: bottom - top,
                        },
                        ChartColour::Series(number),
                    ));
                }
            }
        }
    }
    marks.push(filled(
        "Axis line".into(),
        Region {
            y: y(0.0) - AXIS_WIDTH / 2.0,
            height: AXIS_WIDTH,
            ..plot
        },
        ChartColour::Axis,
    ));
    for (index, (tick, text)) in axis.ticks.iter().zip(&texts).enumerate() {
        marks.push(label(
            format!("Value label {}", index + 1),
            Region {
                x: area.x,
                y: y(*tick) - LABEL_HEIGHT / 2.0,
                width: labels_width - GAP,
                height: LABEL_HEIGHT,
            },
            text,
            ChartAlign::Right,
        ));
    }
    let widest = spec
        .categories
        .iter()
        .map(|text| estimated_width(text, LABEL_SIZE))
        .fold(0.0, f64::max);
    let every = ((widest + GAP) / slot).ceil() as usize;
    let right = area.x + area.width;
    for index in spaced(count, every) {
        // Centred under its category, and within the plot's width.
        let at = centre(index);
        let wanted = slot * every.max(1) as f64 / 2.0;
        let half = wanted.min(at - area.x).min(right - at);
        let width = half + half;
        marks.push(label(
            format!("Category label {}", index + 1),
            Region {
                x: at - width / 2.0,
                y: plot.y + plot.height + GAP,
                width,
                height: LABEL_HEIGHT,
            },
            &spec.categories[index],
            ChartAlign::Centre,
        ));
    }
    marks
}

/// A bar chart: categories down, values across.
fn horizontal(spec: &SlidesChartSpec, area: Region, format: &NumberFormat) -> Vec<ChartMark> {
    let axis = Axis::new(values(spec));
    let texts: Vec<String> = axis
        .ticks
        .iter()
        .map(|tick| format.write(*tick, axis.decimals))
        .collect();
    let tick_width = (texts
        .iter()
        .map(|text| estimated_width(text, LABEL_SIZE))
        .fold(0.0, f64::max)
        + GAP)
        .min(area.width * 0.25);
    let categories_width = (spec
        .categories
        .iter()
        .map(|text| estimated_width(text, LABEL_SIZE))
        .fold(0.0, f64::max)
        + GAP)
        .min(area.width * 0.3);
    let plot = Region {
        x: area.x + categories_width,
        y: area.y,
        width: area.width - categories_width - tick_width / 2.0,
        height: area.height - GAP - LABEL_HEIGHT,
    };
    let x = |value: f64| plot.x + plot.width * (value - axis.min) / (axis.max - axis.min);
    let mut marks = Vec::new();
    for (index, tick) in axis.ticks.iter().enumerate() {
        if *tick != 0.0 {
            marks.push(filled(
                format!("Gridline {}", index + 1),
                Region {
                    x: x(*tick) - GRID_WIDTH / 2.0,
                    width: GRID_WIDTH,
                    ..plot
                },
                ChartColour::Grid,
            ));
        }
    }
    let count = spec.categories.len();
    let slot = plot.height / count as f64;
    let group = slot * BAR_SHARE;
    let bar = group / spec.series.len() as f64;
    for (number, series) in spec.series.iter().enumerate() {
        for (index, value) in series.values.iter().enumerate() {
            let (left, right) = (x(value.min(0.0)), x(value.max(0.0)));
            marks.push(filled(
                format!("Bar {}.{}", number + 1, index + 1),
                Region {
                    x: left,
                    y: plot.y + slot * index as f64 + (slot - group) / 2.0 + number as f64 * bar,
                    width: right - left,
                    height: bar,
                },
                ChartColour::Series(number),
            ));
        }
    }
    marks.push(filled(
        "Axis line".into(),
        Region {
            x: x(0.0) - AXIS_WIDTH / 2.0,
            width: AXIS_WIDTH,
            ..plot
        },
        ChartColour::Axis,
    ));
    for (index, (tick, text)) in axis.ticks.iter().zip(&texts).enumerate() {
        marks.push(label(
            format!("Value label {}", index + 1),
            Region {
                x: x(*tick) - tick_width / 2.0,
                y: plot.y + plot.height + GAP,
                width: tick_width,
                height: LABEL_HEIGHT,
            },
            text,
            ChartAlign::Centre,
        ));
    }
    let every = (LABEL_HEIGHT / slot).ceil() as usize;
    for index in spaced(count, every) {
        marks.push(label(
            format!("Category label {}", index + 1),
            Region {
                x: area.x,
                y: plot.y + slot * (index as f64 + 0.5) - LABEL_HEIGHT / 2.0,
                width: categories_width - GAP,
                height: LABEL_HEIGHT,
            },
            &spec.categories[index],
            ChartAlign::Right,
        ));
    }
    marks
}

/// A pie: one wedge per value above zero, clockwise from twelve o'clock, in
/// the largest circle the area holds. Wedge angles are rounded where they
/// meet, so the wedges close the circle exactly.
fn pie(spec: &SlidesChartSpec, area: Region) -> Vec<ChartMark> {
    let values = &spec.series[0].values;
    let total: f64 = values.iter().sum();
    let diameter = area.width.min(area.height);
    let circle = Region {
        x: area.x + (area.width - diameter) / 2.0,
        y: area.y + (area.height - diameter) / 2.0,
        width: diameter,
        height: diameter,
    };
    // Twelve o'clock and a full turn, in 60,000ths of a degree from three.
    let (twelve, turn) = (16_200_000.0_f64, 21_600_000.0_f64);
    let mut reached = 0.0;
    let mut marks = Vec::new();
    for (index, value) in values.iter().enumerate() {
        let start = (twelve + reached * turn).round() as i64;
        reached += value / total;
        let end = (twelve + reached * turn).round() as i64;
        if end > start {
            marks.push(ChartMark {
                name: format!("Wedge {}", index + 1),
                rect: circle.rect(),
                kind: ChartMarkKind::Wedge {
                    start: start % turn as i64,
                    sweep: end - start,
                    colour: ChartColour::Series(index),
                },
            });
        }
    }
    marks
}

/// A tags part holding `spec` under `CHART_TAG`.
pub(super) fn tag_part(spec: &SlidesChartSpec) -> String {
    format!(
        r#"{}<p:tagLst xmlns:p="{PRESENTATIONML}"><p:tag name="{CHART_TAG}" val="{}"/></p:tagLst>"#,
        super::parts::XML_DECLARATION,
        xml::escape(&tag_value(spec))
    )
}

/// `spec` as the tag's value holds it.
pub(super) fn tag_value(spec: &SlidesChartSpec) -> String {
    serde_json::to_string(spec).expect("a chart spec serializes")
}

/// Where a group's chart data sits: the tags part and the relationship id
/// the group names it by, and the data, or why it cannot be read.
pub(super) struct ChartTag {
    pub part: String,
    pub relationship: String,
    pub spec: Result<SlidesChartSpec, String>,
}

/// The tags parts one open has read (`read_tag`): for each, `None` when it
/// holds no chart data, else the group it backs, as the part holding that
/// group and where the group starts in that part's XML.
pub(super) type TagsRead = BTreeMap<String, Option<(String, usize)>>;

/// The chart data `node`, a `p:grpSp` in `part` (whose relationships are
/// `rels`), carries: `None` when it names no tags part, or one without
/// `CHART_TAG`; the reason, when its part holds the tag but its data
/// cannot be read or drawn, or backs another group. A customer data list
/// names at most one tags part (`CT_CustomerDataList`), so only the first
/// `p:tags` counts.
///
/// `read` is what this open has read: each part is scanned once, and backs
/// one group at most, so a deck naming one large part from many groups
/// neither rescans it for each nor copies its table into each. The group
/// it backs may read it again: a master is read again beneath each layout
/// that recolours it.
pub(super) fn read_tag(
    package: &Package,
    part: &str,
    rels: &BTreeMap<String, Relationship>,
    node: &Element,
    read: &mut TagsRead,
) -> Option<ChartTag> {
    let relationship = node
        .child("nvGrpSpPr")?
        .child("nvPr")?
        .child("custDataLst")?
        .child("tags")?
        .attr("r:id")?;
    let target = rels
        .get(relationship)
        .filter(|rel| !rel.external && rel.kind.ends_with("/tags"))?;
    let group = (part.to_owned(), node.span.start);
    let part = xml::resolve_part(part, &target.target).ok()?;
    let spec = match read.get(&part) {
        Some(None) => return None,
        Some(Some(backs)) if *backs != group => {
            Err(format!("another group already names its data part {part}"))
        }
        _ => {
            let spec = read_part(&part, package.part(&part)?);
            read.insert(part.clone(), spec.as_ref().map(|_| group));
            spec?
        }
    };
    Some(ChartTag {
        part,
        relationship: relationship.to_owned(),
        spec,
    })
}

/// The chart data `bytes`, the tags part `part`, holds: `None` without
/// `CHART_TAG`, the reason when its data cannot be read or drawn.
fn read_part(part: &str, bytes: &[u8]) -> Option<Result<SlidesChartSpec, String>> {
    let named = bytes
        .windows(CHART_TAG.len())
        .any(|window| window.eq_ignore_ascii_case(CHART_TAG.as_bytes()));
    if !named {
        return None;
    }
    if bytes.len() > MAX_CHART_DATA_BYTES {
        return Some(Err(format!(
            "its data part {part} exceeds {} KiB",
            MAX_CHART_DATA_BYTES / 1024
        )));
    }
    Some(match read_value(bytes) {
        Ok(Some(value)) => serde_json::from_str::<SlidesChartSpec>(&value)
            .map_err(|error| format!("its data in {part} is not a chart table ({error})"))
            .and_then(|spec| {
                check(&spec)
                    .map(|_| spec)
                    .map_err(|reason| format!("its data in {part} cannot be drawn ({reason})"))
            }),
        // The name appeared, but not as a tag's name.
        Ok(None) => return None,
        Err(reason) => Err(format!("its data part {part} {reason}")),
    })
}

/// The value of the tags part's `CHART_TAG`; `None` when no tag has that
/// name, the reason when the part is not a tag list.
fn read_value(bytes: &[u8]) -> Result<Option<String>, String> {
    let text = std::str::from_utf8(bytes).map_err(|_| "is not UTF-8".to_owned())?;
    let root = xml::parse(text).map_err(|error| format!("is not XML ({})", error.message))?;
    if root.name != "tagLst" {
        return Err("is not a tag list".into());
    }
    Ok(chart_tag(&root)
        .and_then(|tag| tag.attr("val"))
        .map(str::to_owned))
}

/// The `p:tag` of `root`, a tag list, named `CHART_TAG`; PowerPoint writes
/// tag names in capitals, so the name is matched regardless of case.
pub(super) fn chart_tag(root: &Element) -> Option<&Element> {
    root.children.iter().find(|tag| {
        tag.name == "tag"
            && tag
                .attr("name")
                .is_some_and(|name| name.eq_ignore_ascii_case(CHART_TAG))
    })
}
