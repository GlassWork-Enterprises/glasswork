//! `set_text_format`: bold, italic, colour and alignment for a whole text
//! object.
//!
//! Like `set_font_size`, the character values go on every run (`r`, `fld`,
//! `br`), every paragraph default (`pPr/defRPr`) and every end-of-paragraph
//! mark the text body holds; a run without properties gets them. Alignment
//! goes on every paragraph's own `pPr`, which a paragraph without one gets.
//! Bold and italic are written `"1"` or `"0"`, so an inherited style is
//! overridden either way, and colour is a solid `srgbClr` that replaces the
//! element's own fill; a hyperlink in a coloured element is marked to take
//! that colour (the Office 2018 hyperlink-colour extension), since readers
//! otherwise draw linked text in the theme's hyperlink colour. Runs, fields,
//! hyperlinks and every other property stay. The decision to skip reads the
//! XML, not the descriptor: the edit is a no-op only when each of those
//! elements already carries every requested value (and each coloured link
//! its mark) itself, and an element that does is left byte-identical.
use super::authoring::rgb_hex;
use super::patch::{
    attributes, last_child, rewrite_attributes, rewrite_start_tag, shape_node, sibling_name,
    start_tag_len, with_first_child, ApplyContext,
};
use super::{find_slide, OpOutcome};
use crate::glass_slides::inherit::HYPERLINK_COLOR_EXT;
use crate::glass_slides::{
    follow_text_colour_warning, fonts, xml, SlideShape, SlideTextColorSource, SlidesAnchor,
    SlidesDocument, SlidesError, SlidesErrorKind,
};
use serde::{Deserialize, Serialize};
use std::ops::Range;

/// A paragraph's horizontal alignment, as `set_text_format` writes it.
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SlidesTextAlignment {
    Left,
    Center,
    Right,
    Justify,
}

impl SlidesTextAlignment {
    /// The `algn` value, which `SlideParagraph::alignment` reads back.
    fn code(self) -> &'static str {
        match self {
            Self::Left => "l",
            Self::Center => "ctr",
            Self::Right => "r",
            Self::Justify => "just",
        }
    }
}

/// What `set_text_format` writes; each value left out stays as it is.
pub(super) struct TextFormat<'a> {
    pub bold: Option<bool>,
    pub italic: Option<bool>,
    pub color: Option<&'a str>,
    pub alignment: Option<SlidesTextAlignment>,
}

/// A request checked: at least one value, and the colour as the six
/// upper-case hex digits `srgbClr` stores.
struct Checked {
    bold: Option<bool>,
    italic: Option<bool>,
    color: Option<String>,
    alignment: Option<SlidesTextAlignment>,
}

impl Checked {
    /// Some character value (bold, italic or colour) is requested.
    fn characters(&self) -> bool {
        self.bold.is_some() || self.italic.is_some() || self.color.is_some()
    }
}

fn check(format: &TextFormat) -> Result<Checked, SlidesError> {
    if format.bold.is_none()
        && format.italic.is_none()
        && format.color.is_none()
        && format.alignment.is_none()
    {
        return Err(refused(
            "Text formatting needs at least one of bold, italic, color or alignment",
        ));
    }
    let color = format
        .color
        .map(|color| rgb_hex(color).ok_or_else(|| refused("A text colour must be written #RRGGBB")))
        .transpose()?;
    Ok(Checked {
        bold: format.bold,
        italic: format.italic,
        color,
        alignment: format.alignment,
    })
}

pub(super) fn set_text_format(
    context: &mut ApplyContext,
    current: &SlidesDocument,
    anchor: &SlidesAnchor,
    format: &TextFormat,
) -> Result<OpOutcome, SlidesError> {
    let part = &anchor.part;
    find_slide(current, part)?;
    let format = check(format)?;
    if !formattable(current.shape(anchor)?) {
        return Err(refused(
            "Text formatting requires a supported text object with text runs",
        ));
    }
    let source = context.package.xml(part)?.to_string();
    let root = xml::parse(&source)?;
    let node = shape_node(&root, &anchor.shape_id)?;
    let body = node
        .child("txBody")
        .ok_or_else(|| refused("Shape has no text body"))?;
    let Some(replacement) = rewrite_text_format(&source, body, &format)? else {
        return Ok(OpOutcome::Skipped);
    };
    context.splice(part, &source, body.span.clone(), &replacement);
    Ok(OpOutcome::changed(part))
}

/// A text object with at least one run: what `set_font_size` edits too.
fn formattable(shape: &SlideShape) -> bool {
    shape.kind == "text" && shape.paragraphs.iter().any(|p| !p.runs.is_empty())
}

/// Every run and paragraph of the reopened object carries the requested
/// values, and nothing else changed: runs, text, links, sizes, faces and
/// every other property are as they were, and a paragraph's mark changes
/// only to follow its first run's new colour or face.
pub(super) fn verify_set_text_format(
    document: &SlidesDocument,
    current: &SlidesDocument,
    anchor: &SlidesAnchor,
    format: &TextFormat,
) -> Result<bool, SlidesError> {
    let format = check(format)?;
    let after = document.shape(anchor)?;
    let colour = format.color.as_ref().map(|hex| format!("#{hex}"));
    let landed = formattable(after)
        && after.paragraphs.iter().all(|paragraph| {
            format
                .alignment
                .is_none_or(|alignment| paragraph.alignment == alignment.code())
                && paragraph.runs.iter().all(|run| {
                    format.bold.is_none_or(|bold| fonts::is_bold(run) == bold)
                        && format.italic.is_none_or(|italic| run.italic == italic)
                        && colour
                            .as_ref()
                            .is_none_or(|colour| run.color.eq_ignore_ascii_case(colour))
                })
        });
    if !landed {
        return Ok(false);
    }
    let mut expected = current.shape(anchor)?.clone();
    for (paragraph, reopened) in expected.paragraphs.iter_mut().zip(&after.paragraphs) {
        if let Some(alignment) = format.alignment {
            paragraph.alignment = alignment.code().into();
        }
        for (run, reopened) in paragraph.runs.iter_mut().zip(&reopened.runs) {
            let bold = format.bold.unwrap_or_else(|| fonts::is_bold(run));
            if let Some(italic) = format.italic {
                run.italic = italic;
            }
            run.weight = fonts::face(&run.family, bold, run.italic).weight;
            // A colour the element already carried keeps its spelling, and
            // a requested colour is the run's own.
            if colour.is_some() {
                run.color.clone_from(&reopened.color);
                run.color_source = SlideTextColorSource::Run;
            }
        }
        // A mark without a colour or face of its own follows the first run.
        if let (Some(mark), Some(after_mark), Some(first)) = (
            paragraph.mark.as_mut(),
            reopened.mark.as_ref(),
            reopened.runs.first(),
        ) {
            let face = fonts::run_face(first);
            let coloured = after_mark.color == mark.color || after_mark.color == first.color;
            let styled = (after_mark.weight, after_mark.italic) == (mark.weight, mark.italic)
                || (after_mark.weight, after_mark.italic) == (face.weight, face.italic);
            let mut rest = after_mark.clone();
            rest.color.clone_from(&mark.color);
            rest.color_source = mark.color_source;
            (rest.weight, rest.italic) = (mark.weight, mark.italic);
            if coloured && styled && rest == *mark {
                *mark = after_mark.clone();
            }
        }
    }
    // A requested colour resolves on every run, so a warning naming text
    // colours that did not resolve may go.
    if colour.is_some() {
        follow_text_colour_warning(&mut expected, after);
    }
    if after != &expected {
        return Err(SlidesError::new(
            SlidesErrorKind::VerificationFailed,
            "Text-format edit changed other text or object properties",
        ));
    }
    Ok(true)
}

/// The fills a character-properties element may hold, one at most.
const FILLS: [&str; 6] = [
    "noFill",
    "solidFill",
    "gradFill",
    "blipFill",
    "pattFill",
    "grpFill",
];

/// The text body with `format` on every run, paragraph default, end mark
/// and paragraph, or `None` when each already carries it.
fn rewrite_text_format(
    source: &str,
    body: &xml::Element,
    format: &Checked,
) -> Result<Option<String>, SlidesError> {
    if body
        .children
        .iter()
        .any(|node| !matches!(node.name.as_str(), "bodyPr" | "lstStyle" | "p" | "extLst"))
    {
        return Err(refused(
            "Unsupported text body content is retained; text formatting was refused",
        ));
    }
    let mut replacements: Vec<(Range<usize>, String)> = Vec::new();
    for paragraph in body.children.iter().filter(|node| node.name == "p") {
        if let Some(alignment) = format.alignment {
            match paragraph.child("pPr") {
                Some(properties) if properties.attr("algn") == Some(alignment.code()) => (),
                Some(properties) => replacements.push(rewrite_start_tag(
                    source,
                    properties,
                    &[("algn", alignment.code().to_owned())],
                )?),
                None => {
                    let properties = format!(
                        r#"<{} algn="{}"/>"#,
                        sibling_name(&paragraph.qualified, "pPr"),
                        alignment.code()
                    );
                    replacements.push(first_child(source, paragraph, &properties)?);
                }
            }
        }
        if !format.characters() {
            continue;
        }
        for node in &paragraph.children {
            match node.name.as_str() {
                "r" | "fld" | "br" => match node.child("rPr") {
                    Some(properties) => {
                        if let Some(value) = character_properties(source, properties, format)? {
                            replacements.push((properties.span.clone(), value));
                        }
                    }
                    None => {
                        let properties = new_character_properties(&node.qualified, format);
                        replacements.push((
                            node.span.clone(),
                            with_first_child(source, node, &properties)?,
                        ));
                    }
                },
                "pPr" => {
                    if let Some(defaults) = node.child("defRPr") {
                        if let Some(value) = character_properties(source, defaults, format)? {
                            replacements.push((defaults.span.clone(), value));
                        }
                    }
                }
                "endParaRPr" => {
                    if let Some(value) = character_properties(source, node, format)? {
                        replacements.push((node.span.clone(), value));
                    }
                }
                "extLst" => (),
                _ => return Err(refused(
                    "Unsupported text paragraph content is retained; text formatting was refused",
                )),
            }
        }
    }
    if replacements.is_empty() {
        return Ok(None);
    }
    let mut replacement = source[body.span.clone()].to_string();
    splice_all(&mut replacement, body.span.start, replacements);
    Ok(Some(replacement))
}

/// `edits` (disjoint ranges of the source) applied to `text`, the source
/// from `offset` on. An insertion sorts before a replacement starting at the
/// same place, so it lands in front of it (a new first run property before
/// that run, a fill before the hyperlink that follows an outline).
fn splice_all(text: &mut String, offset: usize, mut edits: Vec<(Range<usize>, String)>) {
    edits.sort_by_key(|(range, _)| (range.start, range.end));
    for (range, value) in edits.into_iter().rev() {
        text.replace_range(range.start - offset..range.end - offset, &value);
    }
}

/// An `rPr`, `defRPr` or `endParaRPr` carrying the requested bold, italic
/// and colour, or `None` when it already carries each itself. Its other
/// attributes and children are kept byte for byte; see `colour_edits` for
/// what a colour changes.
fn character_properties(
    source: &str,
    properties: &xml::Element,
    format: &Checked,
) -> Result<Option<String>, SlidesError> {
    let updates: Vec<(&str, String)> = [("b", format.bold), ("i", format.italic)]
        .into_iter()
        .filter_map(|(name, value)| {
            value
                .filter(|value| xsd_boolean(properties.attr(name)) != Some(*value))
                .map(|value| (name, flag(value).to_owned()))
        })
        .collect();
    let edits = match &format.color {
        Some(hex) => colour_edits(source, properties, hex)?,
        None => Vec::new(),
    };
    if edits.is_empty() && updates.is_empty() {
        return Ok(None);
    }
    if edits.is_empty() {
        return rewrite_attributes(source, properties, &updates).map(Some);
    }
    // The children change: a self-closing element has none, so its one edit
    // is the fill, and it gains an end tag.
    let raw = &source[properties.span.clone()];
    let inner = properties.span.start + start_tag_len(raw)?;
    let (inner_end, end) = if inner == properties.span.end {
        (inner, format!("</{}>", properties.qualified))
    } else {
        let at = properties.span.start + raw.rfind("</").unwrap_or(raw.len());
        (at, source[at..properties.span.end].to_owned())
    };
    let mut content = source[inner..inner_end].to_owned();
    splice_all(&mut content, inner, edits);
    let mut attrs = properties.attrs.clone();
    attrs.extend(
        updates
            .into_iter()
            .map(|(name, value)| (name.to_owned(), value)),
    );
    Ok(Some(format!(
        "<{}{}>{content}{end}",
        properties.qualified,
        attributes(&attrs)
    )))
}

/// The edits of `properties`' children that colour it `hex`: its fill
/// replaced (a second one removed), or a solid fill after its outline
/// (`ln`), where the schema puts a fill, unless it already carries the
/// colour; and each hyperlink it holds marked to take the run's colour,
/// unless it already is.
fn colour_edits(
    source: &str,
    properties: &xml::Element,
    hex: &str,
) -> Result<Vec<(Range<usize>, String)>, SlidesError> {
    let mut edits = Vec::new();
    let fills: Vec<_> = properties
        .children
        .iter()
        .filter(|node| FILLS.contains(&node.name.as_str()))
        .collect();
    if !carries_colour(&fills, hex) {
        let fill = solid_fill(&properties.qualified, hex);
        match fills.split_first() {
            Some((first, rest)) => {
                edits.push((first.span.clone(), fill));
                edits.extend(rest.iter().map(|extra| (extra.span.clone(), String::new())));
            }
            None => {
                let at = match properties.child("ln") {
                    Some(outline) => outline.span.end,
                    None => {
                        properties.span.start + start_tag_len(&source[properties.span.clone()])?
                    }
                };
                edits.push((at..at, fill));
            }
        }
    }
    edits.extend(
        properties
            .children
            .iter()
            .filter(|node| matches!(node.name.as_str(), "hlinkClick" | "hlinkMouseOver"))
            .filter_map(|link| text_coloured_link(source, link)),
    );
    Ok(edits)
}

/// The Office 2018 hyperlink-colour extension's namespace (`[MS-ODRAWXML]`
/// `hlinkClr`; its URI is `HYPERLINK_COLOR_EXT`). Its `val="tx"` says a
/// hyperlink's text takes its run's colour; without it, readers draw linked
/// text in the theme's hyperlink colour (LibreOffice does; PowerPoint's
/// reading is unverified here).
const HYPERLINK_COLOR_NAMESPACE: &str =
    "http://schemas.microsoft.com/office/drawing/2018/hyperlinkcolor";

/// `link` (an `hlinkClick` or `hlinkMouseOver`) marked to take the run's
/// colour, as an edit: the extension added to its extension list (which it
/// gains when it has none), or replacing the extension when that names the
/// hyperlink colour. `None` when it already takes the run's colour.
fn text_coloured_link(source: &str, link: &xml::Element) -> Option<(Range<usize>, String)> {
    let extension = format!(
        r#"<{0} uri="{HYPERLINK_COLOR_EXT}"><ahyp:hlinkClr xmlns:ahyp="{HYPERLINK_COLOR_NAMESPACE}" val="tx"/></{0}>"#,
        sibling_name(&link.qualified, "ext")
    );
    let Some(list) = link.child("extLst") else {
        let list = sibling_name(&link.qualified, "extLst");
        return Some(last_child(
            source,
            link,
            &format!("<{list}>{extension}</{list}>"),
        ));
    };
    let existing = list
        .children
        .iter()
        .find(|node| node.name == "ext" && node.attr("uri") == Some(HYPERLINK_COLOR_EXT));
    match existing {
        Some(ext)
            if ext
                .children
                .iter()
                .any(|node| node.name == "hlinkClr" && node.attr("val") == Some("tx")) =>
        {
            None
        }
        Some(ext) => Some((ext.span.clone(), extension)),
        None => Some(last_child(source, list, &extension)),
    }
}

/// Run properties for a run that has none: the requested values only.
fn new_character_properties(run: &str, format: &Checked) -> String {
    let name = sibling_name(run, "rPr");
    let mut tag = format!("<{name}");
    for (key, value) in [("b", format.bold), ("i", format.italic)] {
        if let Some(value) = value {
            tag.push_str(&format!(r#" {key}="{}""#, flag(value)));
        }
    }
    match &format.color {
        Some(hex) => format!("{tag}>{}</{name}>", solid_fill(run, hex)),
        None => format!("{tag}/>"),
    }
}

/// A solid `srgbClr` fill, in the namespace of the sibling element `near`.
fn solid_fill(near: &str, hex: &str) -> String {
    let fill = sibling_name(near, "solidFill");
    format!(
        r#"<{fill}><{} val="{hex}"/></{fill}>"#,
        sibling_name(near, "srgbClr")
    )
}

/// The element's one fill is already exactly this colour: a solid
/// `srgbClr` with no transform.
fn carries_colour(fills: &[&xml::Element], hex: &str) -> bool {
    matches!(fills, [fill] if fill.name == "solidFill"
        && matches!(fill.children.as_slice(), [colour] if colour.name == "srgbClr"
            && colour.children.is_empty()
            && colour.attr("val").is_some_and(|value| value.eq_ignore_ascii_case(hex))))
}

/// `child` inserted as `node`'s first child, as a replacement: an insertion
/// right after the start tag, or the whole of a self-closing element.
fn first_child(
    source: &str,
    node: &xml::Element,
    child: &str,
) -> Result<(Range<usize>, String), SlidesError> {
    let raw = &source[node.span.clone()];
    let end = start_tag_len(raw)?;
    if end == raw.len() {
        return Ok((node.span.clone(), with_first_child(source, node, child)?));
    }
    let at = node.span.start + end;
    Ok((at..at, child.to_owned()))
}

/// An `xsd:boolean` attribute, `None` when unset or not a boolean.
fn xsd_boolean(value: Option<&str>) -> Option<bool> {
    match value {
        Some("1" | "true") => Some(true),
        Some("0" | "false") => Some(false),
        _ => None,
    }
}

fn flag(value: bool) -> &'static str {
    if value {
        "1"
    } else {
        "0"
    }
}

fn refused(message: impl Into<String>) -> SlidesError {
    SlidesError::new(SlidesErrorKind::RefusedEdit, message)
}

#[cfg(test)]
mod tests {
    use super::{verify_set_text_format, SlidesTextAlignment, TextFormat};
    use crate::glass_slides::{
        Package, SlidesAnchor, SlidesDocument, SlidesErrorKind, SlidesOperation, SlidesTransaction,
        LIMITS,
    };
    use crate::opc_package::{self, PartPatches};

    const REPORT: &[u8] = include_bytes!("../../../fixtures/slides/report.pptx");
    const SLIDE: &str = "ppt/slides/slide1.xml";

    /// The verifier rejects a deck where a requested value did not land, or
    /// where the edit changed anything else.
    #[test]
    fn a_text_format_written_otherwise_fails_verification() {
        let source = SlidesDocument::open(REPORT.to_vec()).unwrap();
        let body = SlidesAnchor {
            part: SLIDE.into(),
            shape_id: "3".into(),
        };
        let request = TextFormat {
            bold: Some(true),
            italic: Some(true),
            color: Some("#1F4E79"),
            alignment: Some(SlidesTextAlignment::Center),
        };
        let (output, _) = source
            .apply(&SlidesTransaction {
                base_revision: source.revision().clone(),
                actor: None,
                edits: vec![SlidesOperation::SetTextFormat {
                    anchor: body.clone(),
                    bold: request.bold,
                    italic: request.italic,
                    color: request.color.map(str::to_owned),
                    alignment: request.alignment,
                }],
            })
            .unwrap();
        let written = Package::open(output.source_bytes(), LIMITS)
            .unwrap()
            .xml(SLIDE)
            .unwrap()
            .to_owned();
        let verify = |xml: String| {
            let patches = PartPatches::from([(SLIDE.to_owned(), Some(xml.into_bytes()))]);
            let tampered =
                SlidesDocument::open(opc_package::save_patched(REPORT, &patches).unwrap()).unwrap();
            verify_set_text_format(&tampered, &source, &body, &request)
        };
        assert!(verify(written.clone()).unwrap());
        // One run left upright, or one paragraph left aligned: the request
        // did not land.
        for missed in [
            written.replacen(r#"<a:rPr b="1" i="1">"#, r#"<a:rPr b="1" i="0">"#, 1),
            written.replacen(r#"<a:pPr algn="ctr"/>"#, r#"<a:pPr algn="l"/>"#, 1),
            written.replacen(r#"val="1F4E79""#, r#"val="1F4E7A""#, 1),
        ] {
            assert!(!verify(missed).unwrap());
        }
        // The text, a size or the paragraph's spacing changed as well, or a
        // bullet given its own colour no longer follows the run.
        for tampered in [
            written.replace("Cash generation", "Cash generation fell"),
            written.replace(r#"sz="2400""#, r#"sz="2000""#),
            written.replacen(
                r#"<a:pPr algn="ctr"/>"#,
                r#"<a:pPr algn="ctr"><a:spcBef><a:spcPts val="600"/></a:spcBef></a:pPr>"#,
                1,
            ),
            written.replacen(
                r#"<a:pPr algn="ctr"/>"#,
                r#"<a:pPr algn="ctr"><a:buClr><a:srgbClr val="FF0000"/></a:buClr></a:pPr>"#,
                1,
            ),
        ] {
            assert_eq!(
                verify(tampered).unwrap_err().kind,
                SlidesErrorKind::VerificationFailed
            );
        }
    }
}
