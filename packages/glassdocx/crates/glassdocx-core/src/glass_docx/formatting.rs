//! Character and paragraph formatting as property edits.
//!
//! WordprocessingML property bags (`w:rPr`, `w:pPr`) are schema SEQUENCES:
//! Word can refuse a part whose children are out of order. So a property is
//! never appended — it is placed by the schema's own order, and every child
//! this module does not name stays exactly where it was.

use serde::{Deserialize, Serialize};

use quick_xml::events::Event;
use quick_xml::Reader;

use super::{
    change_open, child_spans, close_tag_start, escape_text, local_name, open_tag_end, run_spans,
    Actor, RunSpan,
};

/// `CT_RPr` child order. `rPrChange` is always last.
const RUN_PROPERTY_ORDER: &[&str] = &[
    "rStyle",
    "rFonts",
    "b",
    "bCs",
    "i",
    "iCs",
    "caps",
    "smallCaps",
    "strike",
    "dstrike",
    "outline",
    "shadow",
    "emboss",
    "imprint",
    "noProof",
    "snapToGrid",
    "vanish",
    "webHidden",
    "color",
    "spacing",
    "w",
    "kern",
    "position",
    "sz",
    "szCs",
    "highlight",
    "u",
    "effect",
    "bdr",
    "shd",
    "fitText",
    "vertAlign",
    "rtl",
    "cs",
    "em",
    "lang",
    "eastAsianLayout",
    "specVanish",
    "oMath",
    "rPrChange",
];

/// `CT_PPr` child order. `rPr`, `sectPr` and `pPrChange` close the sequence.
const PARAGRAPH_PROPERTY_ORDER: &[&str] = &[
    "pStyle",
    "keepNext",
    "keepLines",
    "pageBreakBefore",
    "framePr",
    "widowControl",
    "numPr",
    "suppressLineNumbers",
    "pBdr",
    "shd",
    "tabs",
    "suppressAutoHyphens",
    "kinsoku",
    "wordWrap",
    "overflowPunct",
    "topLinePunct",
    "autoSpaceDE",
    "autoSpaceDN",
    "bidi",
    "adjustRightInd",
    "snapToGrid",
    "spacing",
    "ind",
    "contextualSpacing",
    "mirrorIndents",
    "suppressOverlap",
    "jc",
    "textDirection",
    "textAlignment",
    "textboxTightWrap",
    "outlineLvl",
    "divId",
    "cnfStyle",
    "rPr",
    "sectPr",
    "pPrChange",
];

/// Character formatting to set, clear or leave (`null`). A toggle is set
/// (`true`) or switched off (`false`); switching off writes an explicit off
/// value, so it also overrides formatting the run would inherit from its
/// style — what the toolbar button means. A value (font, size, colour,
/// highlight, vertical alignment) is written as the run's own direct
/// formatting and replaces what the run had.
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct DocxRunFormat {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub bold: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub italic: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub underline: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub strike: Option<bool>,
    /// A font name, 1 to 64 characters with no control characters. Written
    /// to `w:rFonts` for Latin, high-ANSI and complex-script text; East Asian
    /// fonts and the hint are kept, and theme fonts for the three replaced
    /// scripts are removed (a theme font would otherwise win).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub font_family: Option<String>,
    /// Size in half-points (`w:sz` and `w:szCs`): 24 is 12 pt. From 2 to
    /// 3276, Word's own range of 1 to 1638 pt.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub font_size_half_points: Option<u16>,
    /// `RRGGBB` hexadecimal (written upper-case) or `auto`. Replaces any
    /// theme colour the run had.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub color: Option<String>,
    /// A highlight colour, or `none` to switch one off.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub highlight: Option<DocxHighlight>,
    /// Superscript, subscript, or back to the baseline.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub vertical_align: Option<DocxVerticalAlign>,
}

/// Word's highlight colours (`ST_HighlightColor`), and `none`.
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum DocxHighlight {
    Black,
    Blue,
    Cyan,
    Green,
    Magenta,
    Red,
    Yellow,
    White,
    DarkBlue,
    DarkCyan,
    DarkGreen,
    DarkMagenta,
    DarkRed,
    DarkYellow,
    DarkGray,
    LightGray,
    None,
}

impl DocxHighlight {
    /// Each value beside its `w:highlight` spelling.
    const VALUES: [(Self, &'static str); 17] = [
        (Self::Black, "black"),
        (Self::Blue, "blue"),
        (Self::Cyan, "cyan"),
        (Self::Green, "green"),
        (Self::Magenta, "magenta"),
        (Self::Red, "red"),
        (Self::Yellow, "yellow"),
        (Self::White, "white"),
        (Self::DarkBlue, "darkBlue"),
        (Self::DarkCyan, "darkCyan"),
        (Self::DarkGreen, "darkGreen"),
        (Self::DarkMagenta, "darkMagenta"),
        (Self::DarkRed, "darkRed"),
        (Self::DarkYellow, "darkYellow"),
        (Self::DarkGray, "darkGray"),
        (Self::LightGray, "lightGray"),
        (Self::None, "none"),
    ];

    fn value(self) -> &'static str {
        Self::VALUES
            .iter()
            .find(|(highlight, _)| *highlight == self)
            .map_or("none", |(_, value)| value)
    }

    pub(in crate::glass_docx) fn from_value(value: &str) -> Option<Self> {
        Self::VALUES
            .iter()
            .find(|(_, candidate)| *candidate == value)
            .map(|(highlight, _)| *highlight)
    }
}

/// `w:vertAlign`: text raised or lowered (and made smaller), or neither.
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum DocxVerticalAlign {
    Baseline,
    Superscript,
    Subscript,
}

impl DocxVerticalAlign {
    fn value(self) -> &'static str {
        match self {
            Self::Baseline => "baseline",
            Self::Superscript => "superscript",
            Self::Subscript => "subscript",
        }
    }

    pub(in crate::glass_docx) fn from_value(value: &str) -> Option<Self> {
        match value {
            "baseline" => Some(Self::Baseline),
            "superscript" => Some(Self::Superscript),
            "subscript" => Some(Self::Subscript),
            _ => None,
        }
    }
}

/// `w:sz` bounds in half-points: Word's 1 pt to 1638 pt.
const FONT_SIZE_HALF_POINTS: std::ops::RangeInclusive<u16> = 2..=3276;
/// The longest font name `format_text_range` writes, in characters.
const MAX_FONT_FAMILY_CHARS: usize = 64;

impl DocxRunFormat {
    pub(in crate::glass_docx) fn is_empty(&self) -> bool {
        self == &Self::default()
    }

    /// Refuse a value Word would not read back as asked, before anything is
    /// written.
    pub(in crate::glass_docx) fn validate(&self) -> Result<(), String> {
        if let Some(font) = &self.font_family {
            let length = font.chars().count();
            if length == 0 || length > MAX_FONT_FAMILY_CHARS {
                return Err(format!(
                    "font_family must be 1 to {MAX_FONT_FAMILY_CHARS} characters; got {length}"
                ));
            }
            if font.chars().any(char::is_control) {
                return Err("font_family must not contain control characters".into());
            }
        }
        if let Some(size) = self.font_size_half_points {
            if !FONT_SIZE_HALF_POINTS.contains(&size) {
                return Err(format!(
                    "font_size_half_points must be {} to {} (half-points: 24 is 12 pt); got {size}",
                    FONT_SIZE_HALF_POINTS.start(),
                    FONT_SIZE_HALF_POINTS.end()
                ));
            }
        }
        if let Some(color) = &self.color {
            if color != "auto"
                && !(color.len() == 6 && color.bytes().all(|byte| byte.is_ascii_hexdigit()))
            {
                return Err(format!(
                    "color must be six hexadecimal digits (RRGGBB) or auto; got {color:?}"
                ));
            }
        }
        Ok(())
    }

    /// The colour as written: hexadecimal upper-case, as Word writes it.
    fn written_color(&self) -> Option<String> {
        self.color.as_ref().map(|color| {
            if color == "auto" {
                color.clone()
            } else {
                color.to_ascii_uppercase()
            }
        })
    }

    /// Whether every run carries this format as its direct formatting —
    /// what a reopened document must show after `format_text_range`.
    pub(in crate::glass_docx) fn carried_by(&self, runs: &[crate::glass_docx::DocxRun]) -> bool {
        let color = self.written_color();
        !runs.is_empty()
            && runs.iter().all(|run| {
                self.bold.is_none_or(|wanted| run.bold == wanted)
                    && self.italic.is_none_or(|wanted| run.italic == wanted)
                    && self.underline.is_none_or(|wanted| run.underline == wanted)
                    && self.strike.is_none_or(|wanted| run.strike == wanted)
                    && self
                        .font_family
                        .as_ref()
                        .is_none_or(|wanted| run.font_family.as_ref() == Some(wanted))
                    && self
                        .font_size_half_points
                        .is_none_or(|wanted| run.font_size_half_points == Some(wanted))
                    && color
                        .as_ref()
                        .is_none_or(|wanted| run.color.as_ref() == Some(wanted))
                    && self
                        .highlight
                        .is_none_or(|wanted| run.highlight == Some(wanted))
                    && self
                        .vertical_align
                        .is_none_or(|wanted| run.vertical_align == Some(wanted))
            })
    }

    /// Each property this format writes, as `(local name, element XML)`.
    /// `bag` is the run's current `w:rPr`, which a font is merged into.
    fn properties(&self, bag: Option<&str>) -> Result<Vec<(&'static str, String)>, String> {
        let toggle = |name: &'static str, on: bool| {
            (
                name,
                if on {
                    format!("<w:{name}/>")
                } else {
                    format!(r#"<w:{name} w:val="0"/>"#)
                },
            )
        };
        let mut properties = Vec::new();
        if let Some(font) = &self.font_family {
            properties.push(("rFonts", with_font(property(bag, "rFonts")?, font)?));
        }
        if let Some(on) = self.bold {
            properties.push(toggle("b", on));
        }
        if let Some(on) = self.italic {
            properties.push(toggle("i", on));
        }
        if let Some(on) = self.strike {
            properties.push(toggle("strike", on));
        }
        if let Some(color) = self.written_color() {
            properties.push(("color", format!(r#"<w:color w:val="{color}"/>"#)));
        }
        if let Some(size) = self.font_size_half_points {
            properties.push(("sz", format!(r#"<w:sz w:val="{size}"/>"#)));
            properties.push(("szCs", format!(r#"<w:szCs w:val="{size}"/>"#)));
        }
        if let Some(highlight) = self.highlight {
            properties.push((
                "highlight",
                format!(r#"<w:highlight w:val="{}"/>"#, highlight.value()),
            ));
        }
        if let Some(on) = self.underline {
            properties.push((
                "u",
                format!(r#"<w:u w:val="{}"/>"#, if on { "single" } else { "none" }),
            ));
        }
        if let Some(align) = self.vertical_align {
            properties.push((
                "vertAlign",
                format!(r#"<w:vertAlign w:val="{}"/>"#, align.value()),
            ));
        }
        Ok(properties)
    }
}

/// The `w:rFonts` theme attributes a font choice removes: a theme font
/// overrides an explicit one for the same script.
const REPLACED_FONT_THEMES: &[&str] = &["asciiTheme", "hAnsiTheme", "cstheme"];

/// `existing` (the run's whole `w:rFonts` element, if it has one) with its
/// Latin, high-ANSI and complex-script font set to `font`. Every other
/// attribute — East Asian font or theme, hint, extensions — is kept as
/// written.
fn with_font(existing: Option<&str>, font: &str) -> Result<String, String> {
    with_attributes(
        "rFonts",
        existing,
        &[("ascii", font), ("hAnsi", font), ("cs", font)],
        REPLACED_FONT_THEMES,
    )
}

/// An attribute-only property element (`w:rFonts`, `w:ind`, `w:spacing`)
/// rewritten from `existing`, the whole element if the bag has one: `set`
/// is written first, in its order, and every attribute `existing` had is
/// kept as written after it, except those `set` names and those `replaced`
/// names (local names, so a namespace prefix does not hide one).
fn with_attributes(
    tag: &str,
    existing: Option<&str>,
    set: &[(&str, &str)],
    replaced: &[&str],
) -> Result<String, String> {
    let invalid = |error: &dyn std::fmt::Display| format!("Invalid WordprocessingML: {error}");
    let mut kept = String::new();
    if let Some(existing) = existing {
        let mut reader = Reader::from_str(existing);
        if let Event::Start(element) | Event::Empty(element) =
            reader.read_event().map_err(|error| invalid(&error))?
        {
            for attribute in element.attributes() {
                let attribute = attribute.map_err(|error| invalid(&error))?;
                let key =
                    std::str::from_utf8(attribute.key.as_ref()).map_err(|error| invalid(&error))?;
                let name = local_name(key.as_bytes());
                if set.iter().any(|(written, _)| *written == name)
                    || replaced.contains(&name.as_str())
                {
                    continue;
                }
                let value = std::str::from_utf8(&attribute.value)
                    .map_err(|error| invalid(&error))?
                    .replace('"', "&quot;");
                kept.push_str(&format!(r#" {key}="{value}""#));
            }
        }
    }
    let written: String = set
        .iter()
        .map(|(name, value)| format!(r#" w:{name}="{}""#, escape_text(value)))
        .collect();
    Ok(format!("<w:{tag}{written}{kept}/>"))
}

/// The whole `name` child of a property bag (`w:rPr`, `w:pPr`), if it has
/// one.
fn property<'a>(bag: Option<&'a str>, name: &str) -> Result<Option<&'a str>, String> {
    let Some(bag) = bag.filter(|bag| !bag.ends_with("/>")) else {
        return Ok(None);
    };
    Ok(child_spans(bag)?
        .into_iter()
        .find(|child| child.name == name)
        .map(|child| &bag[child.span.start..child.span.end]))
}

#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum DocxAlignment {
    Left,
    Center,
    Right,
    Justify,
}

impl DocxAlignment {
    /// The `w:jc` value. `both` is WordprocessingML's name for justified.
    pub(in crate::glass_docx) fn value(self) -> &'static str {
        match self {
            Self::Left => "left",
            Self::Center => "center",
            Self::Right => "right",
            Self::Justify => "both",
        }
    }

    pub(in crate::glass_docx) fn from_value(value: &str) -> Option<Self> {
        match value {
            "left" | "start" => Some(Self::Left),
            "center" => Some(Self::Center),
            "right" | "end" => Some(Self::Right),
            "both" | "distribute" => Some(Self::Justify),
            _ => None,
        }
    }
}

#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum DocxListKind {
    /// Remove the paragraph from its list, including one its style gives it.
    None,
    Bullet,
    Numbered,
}

/// Paragraph formatting to change; an absent field is left as it is.
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct DocxParagraphFormat {
    /// A paragraph style id from this document's styles part.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub style: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub alignment: Option<DocxAlignment>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub list: Option<DocxListKind>,
    /// The list level, 0 (top) to 8. The paragraph must be in a list, or
    /// `list` must name one, and that list must define the level. A new list
    /// that `list` starts with a level set defines all nine levels; without
    /// one it defines level 0 only, as before contract version 7.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub list_level: Option<u8>,
    /// The indents to set; an indent it leaves out keeps its value.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub indent: Option<DocxIndent>,
    /// The spacing to set; a value it leaves out keeps its value.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub spacing: Option<DocxSpacing>,
    /// Keep with next (`w:keepNext`): on the same page as the next paragraph.
    /// `false` writes an explicit off, overriding the style, as the run
    /// toggles do.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub keep_with_next: Option<bool>,
    /// Keep lines together (`w:keepLines`): never split across pages.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub keep_lines: Option<bool>,
    /// Page break before (`w:pageBreakBefore`): start on a new page.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub page_break_before: Option<bool>,
}

/// Paragraph indents in twips (twentieths of a point: 1440 is one inch),
/// written to `w:ind`. In a read model, the paragraph's own values.
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[derive(Debug, Clone, Copy, Default, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct DocxIndent {
    /// From the left text margin (`w:left`); negative reaches into the
    /// margin. -31680 to 31680.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub left_twips: Option<i32>,
    /// From the right text margin (`w:right`). -31680 to 31680.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub right_twips: Option<i32>,
    /// The first line against the rest: positive indents it
    /// (`w:firstLine`), negative hangs it (`w:hanging`). -31680 to 31680.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub first_line_twips: Option<i32>,
}

/// Paragraph spacing, written to `w:spacing`. In a read model, the
/// paragraph's own values.
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[derive(Debug, Clone, Copy, Default, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct DocxSpacing {
    /// Space above, in twips (20 is one point), 0 to 31680. Setting it ends
    /// any automatic or line-unit spacing above.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub before_twips: Option<u32>,
    /// Space below, in twips, 0 to 31680. Setting it ends any automatic or
    /// line-unit spacing below.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub after_twips: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub line: Option<DocxLineSpacing>,
}

/// Line spacing, as Word's Paragraph dialog offers it.
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub enum DocxLineSpacing {
    /// Lines in hundredths, 50 to 1000: 100 is single, 115, 150, 200 is
    /// double. Written as 240ths of a line (`w:lineRule="auto"`), rounded;
    /// read back rounded to the nearest hundredth.
    Multiple { lines_x100: u16 },
    /// Exactly this line height, in twips, 1 to 31680.
    Exact { twips: u32 },
    /// At least this line height, in twips, 1 to 31680.
    AtLeast { twips: u32 },
}

impl DocxLineSpacing {
    /// `w:line` and `w:lineRule` as written.
    fn attributes(self) -> (String, &'static str) {
        match self {
            Self::Multiple { lines_x100 } => (
                (u32::from(lines_x100) * 24 + 5).div_euclid(10).to_string(),
                "auto",
            ),
            Self::Exact { twips } => (twips.to_string(), "exact"),
            Self::AtLeast { twips } => (twips.to_string(), "atLeast"),
        }
    }

    /// The spacing a `w:spacing` element's `w:line` and `w:lineRule` give;
    /// `None` for a value this model cannot state (negative, or beyond it).
    pub(in crate::glass_docx) fn from_attributes(line: &str, rule: Option<&str>) -> Option<Self> {
        let line: u32 = line.parse().ok()?;
        match rule.unwrap_or("auto") {
            "auto" => u16::try_from((u64::from(line) * 100 + 120) / 240)
                .ok()
                .map(|lines_x100| Self::Multiple { lines_x100 }),
            "exact" => Some(Self::Exact { twips: line }),
            "atLeast" => Some(Self::AtLeast { twips: line }),
            _ => None,
        }
    }
}

/// The levels a WordprocessingML list can have (`w:ilvl` 0 to 8).
pub(in crate::glass_docx) const LIST_LEVELS: usize = 9;

/// The largest indent or spacing Word accepts, in twips: 22 inches.
const MAX_LAYOUT_TWIPS: u32 = 31_680;
/// Multiple line spacing bounds, in hundredths of a line.
const LINES_X100: std::ops::RangeInclusive<u16> = 50..=1000;

impl DocxParagraphFormat {
    pub(in crate::glass_docx) fn is_empty(&self) -> bool {
        self == &Self::default()
    }

    /// Refuse a value Word would not read back as asked, before anything is
    /// written, naming the bound.
    pub(in crate::glass_docx) fn validate(&self) -> Result<(), String> {
        let twips = |field: &str, value: u32, lowest: u32| {
            if (lowest..=MAX_LAYOUT_TWIPS).contains(&value) {
                Ok(())
            } else {
                Err(format!(
                    "{field} must be {lowest} to {MAX_LAYOUT_TWIPS} (twips: 20 is one point); got {value}"
                ))
            }
        };
        if let Some(level) = self.list_level {
            if usize::from(level) >= LIST_LEVELS {
                return Err(format!(
                    "list_level must be 0 to {} (0 is the top level); got {level}",
                    LIST_LEVELS - 1
                ));
            }
            if self.list == Some(DocxListKind::None) {
                return Err(
                    "list_level needs a list, and list none takes the paragraph out of its list"
                        .into(),
                );
            }
        }
        if let Some(indent) = &self.indent {
            if indent == &DocxIndent::default() {
                return Err(
                    "indent needs at least one of left_twips, right_twips or first_line_twips"
                        .into(),
                );
            }
            for (field, value) in [
                ("indent.left_twips", indent.left_twips),
                ("indent.right_twips", indent.right_twips),
                ("indent.first_line_twips", indent.first_line_twips),
            ] {
                if let Some(value) = value.filter(|value| value.unsigned_abs() > MAX_LAYOUT_TWIPS) {
                    return Err(format!(
                        "{field} must be -{MAX_LAYOUT_TWIPS} to {MAX_LAYOUT_TWIPS} (twips: 1440 is one inch); got {value}"
                    ));
                }
            }
        }
        if let Some(spacing) = &self.spacing {
            if spacing == &DocxSpacing::default() {
                return Err(
                    "spacing needs at least one of before_twips, after_twips or line".into(),
                );
            }
            if let Some(before) = spacing.before_twips {
                twips("spacing.before_twips", before, 0)?;
            }
            if let Some(after) = spacing.after_twips {
                twips("spacing.after_twips", after, 0)?;
            }
            match spacing.line {
                Some(DocxLineSpacing::Multiple { lines_x100 })
                    if !LINES_X100.contains(&lines_x100) =>
                {
                    return Err(format!(
                        "spacing.line.lines_x100 must be {} to {} (hundredths of a line: 150 is 1.5 lines); got {lines_x100}",
                        LINES_X100.start(),
                        LINES_X100.end()
                    ));
                }
                Some(DocxLineSpacing::Exact { twips: value }) => {
                    twips("spacing.line.twips", value, 1)?
                }
                Some(DocxLineSpacing::AtLeast { twips: value }) => {
                    twips("spacing.line.twips", value, 1)?
                }
                _ => {}
            }
        }
        Ok(())
    }

    /// Whether a reopened paragraph's own layout carries every layout value
    /// this format sets — what the receipt checks after `format_paragraph`.
    pub(in crate::glass_docx) fn layout_carried_by(
        &self,
        layout: &crate::glass_docx::DocxParagraphLayout,
    ) -> bool {
        /// A value the format leaves out holds whatever was read.
        fn same<T: PartialEq>(wanted: Option<T>, read: Option<T>) -> bool {
            wanted.is_none() || wanted == read
        }
        let indent = layout.indent.unwrap_or_default();
        let spacing = layout.spacing.unwrap_or_default();
        self.indent.is_none_or(|wanted| {
            same(wanted.left_twips, indent.left_twips)
                && same(wanted.right_twips, indent.right_twips)
                && same(wanted.first_line_twips, indent.first_line_twips)
        }) && self.spacing.is_none_or(|wanted| {
            same(wanted.before_twips, spacing.before_twips)
                && same(wanted.after_twips, spacing.after_twips)
                && same(wanted.line, spacing.line)
        }) && same(self.keep_with_next, layout.keep_with_next)
            && same(self.keep_lines, layout.keep_lines)
            && same(self.page_break_before, layout.page_break_before)
    }

    /// Each layout property this format writes, as `(local name, element
    /// XML)`. `bag` is the paragraph's current `w:pPr`: indents and spacing
    /// merge into what it has, attribute by attribute.
    fn layout_properties(&self, bag: Option<&str>) -> Result<Vec<(&'static str, String)>, String> {
        let toggle = |name: &'static str, on: bool| {
            (
                name,
                if on {
                    format!("<w:{name}/>")
                } else {
                    format!(r#"<w:{name} w:val="0"/>"#)
                },
            )
        };
        let mut properties = Vec::new();
        if let Some(on) = self.keep_with_next {
            properties.push(toggle("keepNext", on));
        }
        if let Some(on) = self.keep_lines {
            properties.push(toggle("keepLines", on));
        }
        if let Some(on) = self.page_break_before {
            properties.push(toggle("pageBreakBefore", on));
        }
        if let Some(spacing) = &self.spacing {
            let (before, after) = (
                spacing.before_twips.map(|value| value.to_string()),
                spacing.after_twips.map(|value| value.to_string()),
            );
            let line = spacing.line.map(DocxLineSpacing::attributes);
            let mut set = Vec::new();
            let mut replaced = Vec::new();
            if let Some(before) = &before {
                set.push(("before", before.as_str()));
                replaced.extend(["beforeLines", "beforeAutospacing"]);
            }
            if let Some(after) = &after {
                set.push(("after", after.as_str()));
                replaced.extend(["afterLines", "afterAutospacing"]);
            }
            if let Some((value, rule)) = &line {
                set.push(("line", value.as_str()));
                set.push(("lineRule", rule));
            }
            properties.push((
                "spacing",
                with_attributes("spacing", property(bag, "spacing")?, &set, &replaced)?,
            ));
        }
        if let Some(indent) = &self.indent {
            let (left, right) = (
                indent.left_twips.map(|value| value.to_string()),
                indent.right_twips.map(|value| value.to_string()),
            );
            let first = indent.first_line_twips.map(|value| {
                (
                    if value < 0 { "hanging" } else { "firstLine" },
                    value.unsigned_abs().to_string(),
                )
            });
            let mut set = Vec::new();
            let mut replaced = Vec::new();
            // `w:start`/`w:end` are the same indents under their newer
            // names, and a `*Chars` value would override the twips.
            if let Some(left) = &left {
                set.push(("left", left.as_str()));
                replaced.extend(["start", "startChars", "leftChars"]);
            }
            if let Some(right) = &right {
                set.push(("right", right.as_str()));
                replaced.extend(["end", "endChars", "rightChars"]);
            }
            if let Some((name, value)) = &first {
                set.push((name, value.as_str()));
                replaced.extend(["firstLine", "hanging", "firstLineChars", "hangingChars"]);
            }
            properties.push((
                "ind",
                with_attributes("ind", property(bag, "ind")?, &set, &replaced)?,
            ));
        }
        Ok(properties)
    }
}

fn order_of(order: &[&str], name: &str) -> usize {
    // A child the schema table does not name keeps its place among the
    // extension elements, after every named one but before the change record.
    order
        .iter()
        .position(|candidate| *candidate == name)
        .unwrap_or(order.len() - 2)
}

/// Rewrite a property bag: each named property is removed, and its new XML
/// (if any) is placed by the schema's order. `bag` is `w:rPr`/`w:pPr` whole.
fn with_properties(
    bag: &str,
    tag: &str,
    order: &[&str],
    properties: &[(&str, Option<String>)],
) -> Result<String, String> {
    let (open, mut children): (String, Vec<(String, String)>) = if bag.ends_with("/>") {
        (format!("<w:{tag}>"), Vec::new())
    } else {
        (
            bag[..open_tag_end(bag)].to_string(),
            child_spans(bag)?
                .into_iter()
                .map(|child| {
                    let xml = bag[child.span.start..child.span.end].to_string();
                    (child.name, xml)
                })
                .collect(),
        )
    };
    for (name, replacement) in properties {
        children.retain(|(existing, _)| existing != name);
        if let Some(xml) = replacement {
            let rank = order_of(order, name);
            let at = children
                .iter()
                .position(|(existing, _)| order_of(order, existing) > rank)
                .unwrap_or(children.len());
            children.insert(at, ((*name).to_string(), xml.clone()));
        }
    }
    let body: String = children.into_iter().map(|(_, xml)| xml).collect();
    Ok(format!("{open}{body}</w:{tag}>"))
}

/// The bag's children that a change record keeps as "how it was": the base
/// properties, never a nested record, mark formatting or a section break.
fn previous_properties(bag: Option<&str>, tag: &str, excluded: &[&str]) -> Result<String, String> {
    let Some(bag) = bag.filter(|bag| !bag.ends_with("/>")) else {
        return Ok(format!("<w:{tag}/>"));
    };
    let kept: String = child_spans(bag)?
        .iter()
        .filter(|child| !excluded.contains(&child.name.as_str()))
        .map(|child| &bag[child.span.start..child.span.end])
        .collect();
    Ok(if kept.is_empty() {
        format!("<w:{tag}/>")
    } else {
        format!("<w:{tag}>{kept}</w:{tag}>")
    })
}

fn format_run(
    run: &str,
    format: &DocxRunFormat,
    tracked: Option<(&Actor<'_>, usize)>,
) -> Result<String, String> {
    let children = child_spans(run)?;
    let existing = children
        .iter()
        .find(|child| child.name == "rPr")
        .map(|child| (child.span, &run[child.span.start..child.span.end]));
    if let Some((_, bag)) = existing {
        if !bag.ends_with("/>")
            && child_spans(bag)?
                .iter()
                .any(|child| child.name == "rPrChange")
        {
            return Err(
                "a selected run already has a tracked formatting change; accept or reject it \
                 before formatting it again"
                    .into(),
            );
        }
    }
    let mut properties: Vec<(&str, Option<String>)> = format
        .properties(existing.map(|(_, bag)| bag))?
        .into_iter()
        .map(|(name, xml)| (name, Some(xml)))
        .collect();
    if let Some((actor, id)) = tracked {
        let record = format!(
            "{}{}</w:rPrChange>",
            change_open("rPrChange", actor, id),
            previous_properties(existing.map(|(_, bag)| bag), "rPr", &["rPrChange"])?
        );
        properties.push(("rPrChange", Some(record)));
    }
    let bag = with_properties(
        existing.map(|(_, bag)| bag).unwrap_or("<w:rPr/>"),
        "rPr",
        RUN_PROPERTY_ORDER,
        &properties,
    )?;
    Ok(match existing {
        Some((span, _)) => format!("{}{bag}{}", &run[..span.start], &run[span.end..]),
        None => {
            let at = open_tag_end(run);
            format!("{}{bag}{}", &run[..at], &run[at..])
        }
    })
}

/// A new run given `format` as its own direct formatting, over the face it
/// was built with: no change record, since the run is new text.
pub(in crate::glass_docx) fn with_run_format(
    run: &str,
    format: &DocxRunFormat,
) -> Result<String, String> {
    format_run(run, format, None)
}

/// A run as link text: pointed at the document's `Hyperlink` character
/// style when it has one, else given the blue underline directly.
pub(in crate::glass_docx) fn as_link_run(
    run: &str,
    hyperlink_style: bool,
) -> Result<String, String> {
    let children = child_spans(run)?;
    let existing = children
        .iter()
        .find(|child| child.name == "rPr")
        .map(|child| (child.span, &run[child.span.start..child.span.end]));
    let properties: Vec<(&str, Option<String>)> = if hyperlink_style {
        vec![(
            "rStyle",
            Some(r#"<w:rStyle w:val="Hyperlink"/>"#.to_string()),
        )]
    } else {
        vec![
            ("color", Some(r#"<w:color w:val="0563C1"/>"#.to_string())),
            ("u", Some(r#"<w:u w:val="single"/>"#.to_string())),
        ]
    };
    let bag = with_properties(
        existing.map(|(_, bag)| bag).unwrap_or("<w:rPr/>"),
        "rPr",
        RUN_PROPERTY_ORDER,
        &properties,
    )?;
    Ok(match existing {
        Some((span, _)) => format!("{}{bag}{}", &run[..span.start], &run[span.end..]),
        None => {
            let at = open_tag_end(run);
            format!("{}{bag}{}", &run[..at], &run[at..])
        }
    })
}

/// Format the recorded runs `[run_start, run_end)`. Callers split boundary
/// runs first, so the range covers exactly the selected characters.
pub(in crate::glass_docx) fn format_run_range(
    paragraph: &str,
    run_start: usize,
    run_end: usize,
    format: &DocxRunFormat,
    mut tracked: Option<(&Actor<'_>, &mut usize)>,
) -> Result<String, String> {
    let spans = run_spans(paragraph)?;
    let range: Vec<&RunSpan> = spans
        .iter()
        .filter(|run| run.recorded)
        .skip(run_start)
        .take(run_end - run_start)
        .collect();
    if let Some((_, next_id)) = &tracked {
        if (**next_id)
            .checked_add(range.len())
            .is_none_or(|next| next > u32::MAX as usize)
        {
            return Err("w:id space exhausted; repair the document in Word".into());
        }
    }
    // Ids in document order; splices from the end so earlier spans hold.
    let ids: Vec<Option<usize>> = range
        .iter()
        .map(|_| {
            tracked.as_mut().map(|(_, next_id)| {
                let id = **next_id;
                **next_id += 1;
                id
            })
        })
        .collect();
    let mut xml = paragraph.to_string();
    for (run, id) in range.iter().zip(ids).rev() {
        let actor = tracked.as_ref().map(|(actor, _)| *actor);
        let formatted = format_run(
            &paragraph[run.span.start..run.span.end],
            format,
            actor.zip(id),
        )?;
        xml.replace_range(run.span.start..run.span.end, &formatted);
    }
    Ok(xml)
}

/// What `format_paragraph` writes once lists are resolved to a numbering id.
pub(in crate::glass_docx) struct ParagraphProperties<'a> {
    /// Its style, alignment and layout; its list is `numbering`.
    pub format: &'a DocxParagraphFormat,
    /// `Some(None)` takes the paragraph out of any list; `Some(Some((num,
    /// level)))` puts it in one.
    pub numbering: Option<Option<(usize, usize)>>,
}

pub(in crate::glass_docx) fn format_paragraph(
    paragraph: &str,
    change: &ParagraphProperties<'_>,
    tracked: Option<(&Actor<'_>, &mut usize)>,
) -> Result<String, String> {
    let children = child_spans(paragraph)?;
    let existing = children
        .iter()
        .find(|child| child.name == "pPr")
        .map(|child| (child.span, &paragraph[child.span.start..child.span.end]));
    if let Some((_, bag)) = existing {
        if !bag.ends_with("/>")
            && child_spans(bag)?
                .iter()
                .any(|child| child.name == "pPrChange")
        {
            return Err(
                "this paragraph already has a tracked formatting change; accept or reject it \
                 before formatting it again"
                    .into(),
            );
        }
    }
    let mut properties: Vec<(&str, Option<String>)> = Vec::new();
    if let Some(style) = change.format.style.as_deref() {
        properties.push((
            "pStyle",
            Some(format!(r#"<w:pStyle w:val="{}"/>"#, escape_text(style))),
        ));
    }
    if let Some(alignment) = change.format.alignment {
        properties.push((
            "jc",
            Some(format!(r#"<w:jc w:val="{}"/>"#, alignment.value())),
        ));
    }
    if let Some(numbering) = change.numbering {
        // `numId` 0 is the schema's "not in a list", which also cancels
        // numbering the paragraph's style would give it.
        let (num, level) = numbering.unwrap_or((0, 0));
        properties.push((
            "numPr",
            Some(format!(
                r#"<w:numPr><w:ilvl w:val="{level}"/><w:numId w:val="{num}"/></w:numPr>"#
            )),
        ));
    }
    properties.extend(
        change
            .format
            .layout_properties(existing.map(|(_, bag)| bag))?
            .into_iter()
            .map(|(name, xml)| (name, Some(xml))),
    );
    if let Some((actor, next_id)) = tracked {
        if *next_id >= u32::MAX as usize {
            return Err("w:id space exhausted; repair the document in Word".into());
        }
        let record = format!(
            "{}{}</w:pPrChange>",
            change_open("pPrChange", actor, *next_id),
            previous_properties(
                existing.map(|(_, bag)| bag),
                "pPr",
                &["rPr", "sectPr", "pPrChange"]
            )?
        );
        *next_id += 1;
        properties.push(("pPrChange", Some(record)));
    }
    let bag = with_properties(
        existing.map(|(_, bag)| bag).unwrap_or("<w:pPr/>"),
        "pPr",
        PARAGRAPH_PROPERTY_ORDER,
        &properties,
    )?;
    Ok(match existing {
        Some((span, _)) => format!(
            "{}{bag}{}",
            &paragraph[..span.start],
            &paragraph[span.end..]
        ),
        None => {
            let at = open_tag_end(paragraph);
            format!("{}{bag}{}", &paragraph[..at], &paragraph[at..])
        }
    })
}

const NUMBERING_OPEN: &str = r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?><w:numbering xmlns:w="http://schemas.openxmlformats.org/wordprocessingml/2006/main">"#;

/// How many levels a new list defines. `format_paragraph` without a
/// `list_level` writes one, as before contract version 7, so a recorded
/// operation replays to the same bytes; with one it writes all nine.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(in crate::glass_docx) enum NewListLevels {
    One,
    Nine,
}

/// Level `level` of a new list, as Word's own bullet and number lists
/// define it: bullets cycle •, o, ▪ and numbers 1., a., i., each level half
/// an inch deeper with a quarter-inch hanging label. Level 0 is the
/// one-level list's only level, byte for byte.
fn level_xml(kind: DocxListKind, level: usize) -> String {
    let left = 720 * (level + 1);
    let (format, text, font) = match (kind, level % 3) {
        (DocxListKind::Bullet, 0) => ("bullet", "&#xF0B7;".to_string(), Some("Symbol")),
        (DocxListKind::Bullet, 1) => ("bullet", "o".to_string(), Some("Courier New")),
        (DocxListKind::Bullet, _) => ("bullet", "&#x25AA;".to_string(), None),
        (_, step) => (
            ["decimal", "lowerLetter", "lowerRoman"][step],
            format!("%{}.", level + 1),
            None,
        ),
    };
    let fonts = font.map_or(String::new(), |font| {
        format!(r#"<w:rPr><w:rFonts w:ascii="{font}" w:hAnsi="{font}" w:hint="default"/></w:rPr>"#)
    });
    format!(
        r#"<w:lvl w:ilvl="{level}"><w:start w:val="1"/><w:numFmt w:val="{format}"/><w:lvlText w:val="{text}"/><w:lvlJc w:val="left"/><w:pPr><w:ind w:left="{left}" w:hanging="360"/></w:pPr>{fonts}</w:lvl>"#
    )
}

fn max_attribute(xml: &str, element: &str, name: &[u8]) -> Result<usize, String> {
    let mut highest = 0;
    for child in child_spans(xml)? {
        if child.name == element {
            if let Some(value) = super::open_tag_attribute(&xml[child.span.start..], name)? {
                highest = highest.max(value.parse::<usize>().unwrap_or(0));
            }
        }
    }
    Ok(highest)
}

/// A numbering part holding a NEW list of `kind`, and that list's `numId`.
/// A new list has its own definition and instance, so a numbered list starts
/// at 1 instead of continuing some other list in the document. The schema
/// wants every `w:abstractNum` before the first `w:num`.
pub(in crate::glass_docx) fn with_new_list(
    numbering: Option<&str>,
    kind: DocxListKind,
    levels: NewListLevels,
) -> Result<(String, usize), String> {
    let numbering = numbering
        .map(str::to_string)
        .unwrap_or_else(|| format!("{NUMBERING_OPEN}</w:numbering>"));
    let abstract_id = max_attribute(&numbering, "abstractNum", b"abstractNumId")?
        + usize::from(numbering.contains("<w:abstractNum "));
    let num_id = max_attribute(&numbering, "num", b"numId")? + 1;
    let count = match levels {
        NewListLevels::One => 1,
        NewListLevels::Nine => LIST_LEVELS,
    };
    let definition = format!(
        r#"<w:abstractNum w:abstractNumId="{abstract_id}"><w:multiLevelType w:val="hybridMultilevel"/>{}</w:abstractNum>"#,
        (0..count)
            .map(|level| level_xml(kind, level))
            .collect::<String>()
    );
    let instance =
        format!(r#"<w:num w:numId="{num_id}"><w:abstractNumId w:val="{abstract_id}"/></w:num>"#);
    let children = child_spans(&numbering)?;
    let definition_at = children
        .iter()
        .find(|child| child.name == "num" || child.name == "numIdMacAtCleanup")
        .map(|child| child.span.start)
        .unwrap_or_else(|| close_tag_start(&numbering));
    let mut xml = numbering.clone();
    xml.insert_str(definition_at, &definition);
    let shifted = |offset: usize| {
        if offset >= definition_at {
            offset + definition.len()
        } else {
            offset
        }
    };
    let instance_at = children
        .iter()
        .find(|child| child.name == "numIdMacAtCleanup")
        .map(|child| shifted(child.span.start))
        .unwrap_or_else(|| close_tag_start(&xml));
    xml.insert_str(instance_at, &instance);
    Ok((xml, num_id))
}

#[cfg(test)]
mod tests {
    use super::*;

    const ACTOR: Actor<'_> = Actor {
        author: "Editor",
        date: None,
    };

    #[test]
    fn run_properties_land_in_schema_order_and_keep_everything_else() {
        let paragraph = r#"<w:p><w:r><w:rPr><w:rFonts w:ascii="Arial"/><w:color w:val="FF0000"/><w:sz w:val="28"/><w:ext:thing xmlns:ext="x"/></w:rPr><w:t>text</w:t></w:r></w:p>"#;
        let format = DocxRunFormat {
            bold: Some(true),
            underline: Some(true),
            ..DocxRunFormat::default()
        };
        let xml = format_run_range(paragraph, 0, 1, &format, None).unwrap();
        assert!(xml.contains(
            r#"<w:rPr><w:rFonts w:ascii="Arial"/><w:b/><w:color w:val="FF0000"/><w:sz w:val="28"/><w:u w:val="single"/><w:ext:thing xmlns:ext="x"/></w:rPr>"#
        ), "{xml}");
    }

    /// The receipt check: a run that differs from the format in any one of
    /// the nine fields does not carry it.
    #[test]
    fn a_run_carries_a_format_only_when_every_field_matches() {
        let format = DocxRunFormat {
            bold: Some(true),
            italic: Some(false),
            underline: Some(true),
            strike: Some(false),
            font_family: Some("Georgia".into()),
            font_size_half_points: Some(28),
            color: Some("ff0000".into()),
            highlight: Some(DocxHighlight::Yellow),
            vertical_align: Some(DocxVerticalAlign::Superscript),
        };
        let run = crate::glass_docx::DocxRun {
            index: 0,
            text: "x".into(),
            bold: true,
            italic: false,
            underline: true,
            strike: false,
            font_family: Some("Georgia".into()),
            font_size_half_points: Some(28),
            // As written: upper-case.
            color: Some("FF0000".into()),
            highlight: Some(DocxHighlight::Yellow),
            vertical_align: Some(DocxVerticalAlign::Superscript),
            change: None,
            hyperlink: None,
        };
        assert!(format.carried_by(std::slice::from_ref(&run)));
        assert!(!format.carried_by(&[]));
        type Break = fn(&mut crate::glass_docx::DocxRun);
        let one_field_off: [(&str, Break); 9] = [
            ("bold", |run| run.bold = false),
            ("italic", |run| run.italic = true),
            ("underline", |run| run.underline = false),
            ("strike", |run| run.strike = true),
            ("font_family", |run| run.font_family = Some("Arial".into())),
            ("font_size_half_points", |run| {
                run.font_size_half_points = None
            }),
            ("color", |run| run.color = Some("00FF00".into())),
            ("highlight", |run| run.highlight = Some(DocxHighlight::None)),
            ("vertical_align", |run| {
                run.vertical_align = Some(DocxVerticalAlign::Subscript)
            }),
        ];
        for (field, break_field) in one_field_off {
            let mut off = run.clone();
            break_field(&mut off);
            assert!(
                !format.carried_by(&[run.clone(), off]),
                "a run with the wrong {field} carried the format"
            );
        }
    }

    #[test]
    fn clearing_writes_an_explicit_off_and_a_bare_run_gains_its_properties_first() {
        let paragraph = r#"<w:p><w:r><w:rPr><w:b/><w:i/></w:rPr><w:t>a</w:t></w:r><w:r><w:t>b</w:t></w:r></w:p>"#;
        let format = DocxRunFormat {
            bold: Some(false),
            ..DocxRunFormat::default()
        };
        let xml = format_run_range(paragraph, 0, 2, &format, None).unwrap();
        assert!(
            xml.contains(r#"<w:rPr><w:b w:val="0"/><w:i/></w:rPr><w:t>a</w:t>"#),
            "{xml}"
        );
        assert!(
            xml.contains(r#"<w:r><w:rPr><w:b w:val="0"/></w:rPr><w:t>b</w:t></w:r>"#),
            "{xml}"
        );
    }

    #[test]
    fn tracked_formatting_records_the_previous_face_and_refuses_a_second_record() {
        let paragraph = r#"<w:p><w:r><w:rPr><w:i/></w:rPr><w:t>a</w:t></w:r></w:p>"#;
        let format = DocxRunFormat {
            bold: Some(true),
            ..DocxRunFormat::default()
        };
        let mut id = 5;
        let xml = format_run_range(paragraph, 0, 1, &format, Some((&ACTOR, &mut id))).unwrap();
        assert_eq!(id, 6);
        assert!(xml.contains(
            r#"<w:rPr><w:b/><w:i/><w:rPrChange w:id="5" w:author="Editor"><w:rPr><w:i/></w:rPr></w:rPrChange></w:rPr>"#
        ), "{xml}");
        let error = format_run_range(&xml, 0, 1, &format, None).unwrap_err();
        assert!(error.contains("tracked formatting change"), "{error}");
    }

    #[test]
    fn paragraph_properties_respect_the_sequence_around_mark_and_section_properties() {
        let paragraph = r#"<w:p><w:pPr><w:keepNext/><w:spacing w:after="120"/><w:rPr><w:b/></w:rPr><w:sectPr/></w:pPr><w:r><w:t>x</w:t></w:r></w:p>"#;
        let format = DocxParagraphFormat {
            style: Some("Heading1".into()),
            alignment: Some(DocxAlignment::Justify),
            ..DocxParagraphFormat::default()
        };
        let change = ParagraphProperties {
            format: &format,
            numbering: Some(Some((3, 0))),
        };
        let xml = format_paragraph(paragraph, &change, None).unwrap();
        assert!(xml.contains(
            r#"<w:pPr><w:pStyle w:val="Heading1"/><w:keepNext/><w:numPr><w:ilvl w:val="0"/><w:numId w:val="3"/></w:numPr><w:spacing w:after="120"/><w:jc w:val="both"/><w:rPr><w:b/></w:rPr><w:sectPr/></w:pPr>"#
        ), "{xml}");
        let bare = format_paragraph(
            "<w:p><w:r><w:t>x</w:t></w:r></w:p>",
            &ParagraphProperties {
                format: &DocxParagraphFormat {
                    alignment: Some(DocxAlignment::Center),
                    ..DocxParagraphFormat::default()
                },
                numbering: Some(None),
            },
            None,
        )
        .unwrap();
        assert!(bare.starts_with(
            r#"<w:p><w:pPr><w:numPr><w:ilvl w:val="0"/><w:numId w:val="0"/></w:numPr><w:jc w:val="center"/></w:pPr><w:r>"#
        ), "{bare}");
    }

    #[test]
    fn a_tracked_paragraph_change_keeps_only_base_properties_in_its_record() {
        let paragraph =
            r#"<w:p><w:pPr><w:jc w:val="left"/><w:rPr><w:b/></w:rPr><w:sectPr/></w:pPr></w:p>"#;
        let mut id = 9;
        let xml = format_paragraph(
            paragraph,
            &ParagraphProperties {
                format: &DocxParagraphFormat {
                    alignment: Some(DocxAlignment::Right),
                    ..DocxParagraphFormat::default()
                },
                numbering: None,
            },
            Some((&ACTOR, &mut id)),
        )
        .unwrap();
        assert!(xml.contains(
            r#"<w:jc w:val="right"/><w:rPr><w:b/></w:rPr><w:sectPr/><w:pPrChange w:id="9" w:author="Editor"><w:pPr><w:jc w:val="left"/></w:pPr></w:pPrChange></w:pPr>"#
        ), "{xml}");
    }

    fn layout(format: DocxParagraphFormat, paragraph: &str) -> String {
        format_paragraph(
            paragraph,
            &ParagraphProperties {
                format: &format,
                numbering: None,
            },
            None,
        )
        .unwrap()
    }

    #[test]
    fn layout_lands_in_schema_order_and_merges_into_the_attributes_it_had() {
        // Unrelated attributes stay; the overrides of a set value go.
        let paragraph = r#"<w:p><w:pPr><w:pStyle w:val="Body"/><w:numPr><w:ilvl w:val="0"/><w:numId w:val="1"/></w:numPr><w:spacing w:before="100" w:beforeLines="50" w:beforeAutospacing="1" w:after="200" w:afterAutospacing="1" w:line="480" w:lineRule="auto"/><w:ind w:start="100" w:startChars="2" w:end="50" w:hanging="200" w:firstLineChars="100"/><w:jc w:val="left"/><w:rPr><w:spacing w:val="20"/></w:rPr></w:pPr><w:r><w:t>x</w:t></w:r></w:p>"#;
        let xml = layout(
            DocxParagraphFormat {
                indent: Some(DocxIndent {
                    left_twips: Some(720),
                    first_line_twips: Some(360),
                    ..DocxIndent::default()
                }),
                spacing: Some(DocxSpacing {
                    before_twips: Some(240),
                    ..DocxSpacing::default()
                }),
                keep_with_next: Some(true),
                keep_lines: Some(false),
                page_break_before: Some(true),
                ..DocxParagraphFormat::default()
            },
            paragraph,
        );
        assert!(xml.contains(
            r#"<w:pPr><w:pStyle w:val="Body"/><w:keepNext/><w:keepLines w:val="0"/><w:pageBreakBefore/><w:numPr><w:ilvl w:val="0"/><w:numId w:val="1"/></w:numPr><w:spacing w:before="240" w:after="200" w:afterAutospacing="1" w:line="480" w:lineRule="auto"/><w:ind w:left="720" w:firstLine="360" w:end="50"/><w:jc w:val="left"/><w:rPr><w:spacing w:val="20"/></w:rPr></w:pPr>"#
        ), "{xml}");
    }

    #[test]
    fn a_set_side_drops_every_value_that_would_override_it() {
        // Left, right and first line each end their `w:start`/`w:end` and
        // character-unit overrides; after ends line-unit and automatic
        // spacing below. Before, not set, keeps its line units.
        let paragraph = r#"<w:p><w:pPr><w:spacing w:before="100" w:beforeLines="50" w:after="200" w:afterLines="100" w:afterAutospacing="1"/><w:ind w:start="100" w:leftChars="2" w:end="50" w:rightChars="3" w:endChars="4" w:hanging="300" w:hangingChars="5"/></w:pPr><w:r><w:t>x</w:t></w:r></w:p>"#;
        let xml = layout(
            DocxParagraphFormat {
                indent: Some(DocxIndent {
                    left_twips: Some(720),
                    right_twips: Some(360),
                    first_line_twips: Some(180),
                }),
                spacing: Some(DocxSpacing {
                    after_twips: Some(120),
                    ..DocxSpacing::default()
                }),
                ..DocxParagraphFormat::default()
            },
            paragraph,
        );
        assert!(xml.contains(
            r#"<w:pPr><w:spacing w:after="120" w:before="100" w:beforeLines="50"/><w:ind w:left="720" w:right="360" w:firstLine="180"/></w:pPr>"#
        ), "{xml}");
    }

    #[test]
    fn a_negative_first_line_hangs_and_each_line_rule_is_written_as_word_does() {
        let bare = "<w:p><w:r><w:t>x</w:t></w:r></w:p>";
        let hanging = layout(
            DocxParagraphFormat {
                indent: Some(DocxIndent {
                    first_line_twips: Some(-360),
                    right_twips: Some(-144),
                    ..DocxIndent::default()
                }),
                ..DocxParagraphFormat::default()
            },
            r#"<w:p><w:pPr><w:ind w:left="720" w:firstLine="200"/></w:pPr></w:p>"#,
        );
        assert!(
            hanging.contains(r#"<w:ind w:right="-144" w:hanging="360" w:left="720"/>"#),
            "{hanging}"
        );
        for (line, written) in [
            (
                DocxLineSpacing::Multiple { lines_x100: 100 },
                r#"<w:spacing w:line="240" w:lineRule="auto"/>"#,
            ),
            (
                DocxLineSpacing::Multiple { lines_x100: 115 },
                r#"<w:spacing w:line="276" w:lineRule="auto"/>"#,
            ),
            (
                DocxLineSpacing::Multiple { lines_x100: 150 },
                r#"<w:spacing w:line="360" w:lineRule="auto"/>"#,
            ),
            (
                DocxLineSpacing::Exact { twips: 300 },
                r#"<w:spacing w:line="300" w:lineRule="exact"/>"#,
            ),
            (
                DocxLineSpacing::AtLeast { twips: 280 },
                r#"<w:spacing w:line="280" w:lineRule="atLeast"/>"#,
            ),
        ] {
            let xml = layout(
                DocxParagraphFormat {
                    spacing: Some(DocxSpacing {
                        line: Some(line),
                        ..DocxSpacing::default()
                    }),
                    ..DocxParagraphFormat::default()
                },
                bare,
            );
            assert!(
                xml.starts_with(&format!("<w:p><w:pPr>{written}</w:pPr><w:r>")),
                "{line:?}: {xml}"
            );
        }
    }

    /// Every multiple Word's dialog could ask for reads back as asked, and a
    /// value written in another rule or none reads as that rule.
    #[test]
    fn line_spacing_reads_back_what_it_writes() {
        for lines_x100 in LINES_X100 {
            let spacing = DocxLineSpacing::Multiple { lines_x100 };
            let (line, rule) = spacing.attributes();
            assert_eq!(
                DocxLineSpacing::from_attributes(&line, Some(rule)),
                Some(spacing)
            );
        }
        assert_eq!(
            DocxLineSpacing::from_attributes("276", None),
            Some(DocxLineSpacing::Multiple { lines_x100: 115 })
        );
        assert_eq!(
            DocxLineSpacing::from_attributes("300", Some("atLeast")),
            Some(DocxLineSpacing::AtLeast { twips: 300 })
        );
        assert_eq!(DocxLineSpacing::from_attributes("-240", Some("auto")), None);
        assert_eq!(DocxLineSpacing::from_attributes("240", Some("other")), None);
    }

    #[test]
    fn out_of_bounds_layout_is_refused_naming_the_bound() {
        let refused = |format: DocxParagraphFormat| format.validate().unwrap_err();
        let indent = |indent: DocxIndent| DocxParagraphFormat {
            indent: Some(indent),
            ..DocxParagraphFormat::default()
        };
        let spacing = |spacing: DocxSpacing| DocxParagraphFormat {
            spacing: Some(spacing),
            ..DocxParagraphFormat::default()
        };
        let line = |line: DocxLineSpacing| {
            spacing(DocxSpacing {
                line: Some(line),
                ..DocxSpacing::default()
            })
        };
        for (format, message) in [
            (
                indent(DocxIndent {
                    left_twips: Some(31_681),
                    ..DocxIndent::default()
                }),
                "indent.left_twips must be -31680 to 31680",
            ),
            (
                indent(DocxIndent {
                    first_line_twips: Some(-31_681),
                    ..DocxIndent::default()
                }),
                "indent.first_line_twips must be -31680 to 31680",
            ),
            (
                indent(DocxIndent::default()),
                "indent needs at least one of",
            ),
            (
                spacing(DocxSpacing {
                    after_twips: Some(31_681),
                    ..DocxSpacing::default()
                }),
                "spacing.after_twips must be 0 to 31680",
            ),
            (
                spacing(DocxSpacing::default()),
                "spacing needs at least one of",
            ),
            (
                line(DocxLineSpacing::Multiple { lines_x100: 49 }),
                "spacing.line.lines_x100 must be 50 to 1000",
            ),
            (
                line(DocxLineSpacing::Multiple { lines_x100: 1001 }),
                "spacing.line.lines_x100 must be 50 to 1000",
            ),
            (
                line(DocxLineSpacing::Exact { twips: 0 }),
                "spacing.line.twips must be 1 to 31680",
            ),
            (
                line(DocxLineSpacing::AtLeast { twips: 31_681 }),
                "spacing.line.twips must be 1 to 31680",
            ),
        ] {
            let error = refused(format);
            assert!(error.contains(message), "{error}");
        }
        for format in [
            indent(DocxIndent {
                left_twips: Some(-31_680),
                right_twips: Some(31_680),
                first_line_twips: Some(0),
            }),
            line(DocxLineSpacing::Multiple { lines_x100: 50 }),
            line(DocxLineSpacing::Exact { twips: 31_680 }),
        ] {
            format.validate().unwrap();
        }
    }

    /// The receipt check: a layout that differs from the format in any one
    /// field it sets does not carry it.
    #[test]
    fn a_layout_carries_a_format_only_when_every_set_field_matches() {
        let format = DocxParagraphFormat {
            indent: Some(DocxIndent {
                left_twips: Some(720),
                right_twips: Some(144),
                first_line_twips: Some(-360),
            }),
            spacing: Some(DocxSpacing {
                before_twips: Some(240),
                after_twips: Some(0),
                line: Some(DocxLineSpacing::Multiple { lines_x100: 150 }),
            }),
            keep_with_next: Some(true),
            keep_lines: Some(false),
            page_break_before: Some(true),
            ..DocxParagraphFormat::default()
        };
        let read = crate::glass_docx::DocxParagraphLayout {
            indent: format.indent,
            spacing: format.spacing,
            keep_with_next: Some(true),
            keep_lines: Some(false),
            page_break_before: Some(true),
        };
        assert!(format.layout_carried_by(&read));
        // A value the format leaves out may read as anything.
        assert!(DocxParagraphFormat {
            spacing: Some(DocxSpacing {
                after_twips: Some(0),
                ..DocxSpacing::default()
            }),
            ..DocxParagraphFormat::default()
        }
        .layout_carried_by(&read));
        type Break = fn(&mut crate::glass_docx::DocxParagraphLayout);
        let one_field_off: [(&str, Break); 9] = [
            ("left", |layout| {
                layout.indent.as_mut().unwrap().left_twips = Some(0)
            }),
            ("right", |layout| {
                layout.indent.as_mut().unwrap().right_twips = None
            }),
            ("first line", |layout| {
                layout.indent.as_mut().unwrap().first_line_twips = Some(360)
            }),
            ("before", |layout| {
                layout.spacing.as_mut().unwrap().before_twips = Some(0)
            }),
            ("after", |layout| {
                layout.spacing.as_mut().unwrap().after_twips = None
            }),
            ("line", |layout| {
                layout.spacing.as_mut().unwrap().line = Some(DocxLineSpacing::Exact { twips: 360 })
            }),
            ("keep with next", |layout| layout.keep_with_next = None),
            ("keep lines", |layout| layout.keep_lines = Some(true)),
            ("page break before", |layout| {
                layout.page_break_before = Some(false)
            }),
        ];
        for (field, break_field) in one_field_off {
            let mut off = read;
            break_field(&mut off);
            assert!(
                !format.layout_carried_by(&off),
                "a layout with the wrong {field} carried the format"
            );
        }
    }

    #[test]
    fn a_new_list_puts_its_definition_before_every_instance() {
        let (created, first) =
            with_new_list(None, DocxListKind::Bullet, NewListLevels::One).unwrap();
        assert_eq!(first, 1);
        assert!(created.contains(r#"<w:abstractNum w:abstractNumId="0">"#));
        let (extended, second) =
            with_new_list(Some(&created), DocxListKind::Numbered, NewListLevels::One).unwrap();
        assert_eq!(second, 2);
        let last_definition = extended.rfind("<w:abstractNum ").unwrap();
        let first_instance = extended.find("<w:num ").unwrap();
        assert!(last_definition < first_instance, "{extended}");
        assert!(extended.contains(r#"<w:num w:numId="2"><w:abstractNumId w:val="1"/></w:num>"#));
    }

    /// Replay stability: a `format_paragraph` recorded before contract
    /// version 7 starts a list with exactly these bytes, and still does.
    #[test]
    fn a_one_level_list_is_written_as_before_contract_version_7() {
        let one_level = |kind| with_new_list(None, kind, NewListLevels::One).unwrap().0;
        assert!(one_level(DocxListKind::Bullet).contains(
            r#"<w:abstractNum w:abstractNumId="0"><w:multiLevelType w:val="hybridMultilevel"/><w:lvl w:ilvl="0"><w:start w:val="1"/><w:numFmt w:val="bullet"/><w:lvlText w:val="&#xF0B7;"/><w:lvlJc w:val="left"/><w:pPr><w:ind w:left="720" w:hanging="360"/></w:pPr><w:rPr><w:rFonts w:ascii="Symbol" w:hAnsi="Symbol" w:hint="default"/></w:rPr></w:lvl></w:abstractNum>"#
        ));
        assert!(one_level(DocxListKind::Numbered).contains(
            r#"<w:abstractNum w:abstractNumId="0"><w:multiLevelType w:val="hybridMultilevel"/><w:lvl w:ilvl="0"><w:start w:val="1"/><w:numFmt w:val="decimal"/><w:lvlText w:val="%1."/><w:lvlJc w:val="left"/><w:pPr><w:ind w:left="720" w:hanging="360"/></w:pPr></w:lvl></w:abstractNum>"#
        ));
    }

    #[test]
    fn a_nested_list_defines_nine_levels_that_cycle_and_step_in() {
        let (bullets, _) = with_new_list(None, DocxListKind::Bullet, NewListLevels::Nine).unwrap();
        let (numbers, _) =
            with_new_list(None, DocxListKind::Numbered, NewListLevels::Nine).unwrap();
        for (xml, kind) in [
            (&bullets, DocxListKind::Bullet),
            (&numbers, DocxListKind::Numbered),
        ] {
            assert_eq!(xml.matches("<w:lvl ").count(), LIST_LEVELS, "{xml}");
            // Level 0 is the one-level list's level, byte for byte.
            let (one, _) = with_new_list(None, kind, NewListLevels::One).unwrap();
            let first = &one[one.find("<w:lvl ").unwrap()..one.find("</w:lvl>").unwrap()];
            assert!(xml.contains(first));
        }
        for (level, text, font) in [
            (1, "o", Some("Courier New")),
            (2, "&#x25AA;", None),
            (3, "&#xF0B7;", Some("Symbol")),
            (8, "&#x25AA;", None),
        ] {
            let lvl = level_xml(DocxListKind::Bullet, level);
            assert!(
                lvl.contains(&format!(r#"<w:lvlText w:val="{text}"/>"#)),
                "{lvl}"
            );
            assert_eq!(
                lvl.contains("w:rFonts"),
                font.is_some_and(|font| lvl.contains(&format!(r#"w:ascii="{font}""#))),
                "{lvl}"
            );
            assert!(lvl.contains(&format!(
                r#"<w:ind w:left="{}" w:hanging="360"/>"#,
                720 * (level + 1)
            )));
        }
        for (level, format) in [
            (1, "lowerLetter"),
            (2, "lowerRoman"),
            (3, "decimal"),
            (8, "lowerRoman"),
        ] {
            let lvl = level_xml(DocxListKind::Numbered, level);
            assert!(
                lvl.contains(&format!(
                    r#"<w:numFmt w:val="{format}"/><w:lvlText w:val="%{}."/>"#,
                    level + 1
                )),
                "{lvl}"
            );
        }
    }

    #[test]
    fn a_list_level_is_bounded_and_needs_a_list() {
        let format = |list, list_level| DocxParagraphFormat {
            list,
            list_level: Some(list_level),
            ..DocxParagraphFormat::default()
        };
        assert!(format(None, 8).validate().is_ok());
        assert!(format(Some(DocxListKind::Bullet), 0).validate().is_ok());
        assert!(format(None, 9)
            .validate()
            .unwrap_err()
            .contains("list_level must be 0 to 8"));
        assert!(format(Some(DocxListKind::None), 1)
            .validate()
            .unwrap_err()
            .contains("list none"));
    }
}
