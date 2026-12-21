//! `set_text` and `set_font_size`, plus the text-body rewriters `set_notes`
//! shares.
use super::patch::{attributes, rewrite_attributes, shape_node, sibling_name, ApplyContext};
use super::{find_slide, OpOutcome};
use crate::glass_slides::limits::{
    FONT_SIZE_DECIMALS, MAX_FONT_SIZE, MAX_TEXT_BYTES, MIN_FONT_SIZE,
};
use crate::glass_slides::{
    xml, SlideTextSizeSource, SlidesAnchor, SlidesDocument, SlidesError, SlidesErrorKind,
    DEFAULT_LINE_HEIGHT_FACTOR,
};

pub(super) fn set_text(
    context: &mut ApplyContext,
    current: &SlidesDocument,
    anchor: &SlidesAnchor,
    text: &str,
) -> Result<OpOutcome, SlidesError> {
    let part = &anchor.part;
    find_slide(current, part)?;
    validate_text(text)?;
    let shape = current.shape(anchor)?;
    if !shape.editable_text {
        return Err(SlidesError::new(SlidesErrorKind::RefusedEdit, "This object cannot be rewritten as plain text: opaque objects, fields, and hyperlinks are retained"));
    }
    if shape.text() == *text {
        // Identical value: a true no-op. Skipping the rewrite
        // keeps the part byte-identical so the
        // effective-change gate in `apply` fails verification
        // closed instead of shipping an empty edit.
        return Ok(OpOutcome::Skipped);
    }
    let source = context.package.xml(part)?.to_string();
    let root = xml::parse(&source)?;
    let node = shape_node(&root, &anchor.shape_id)?;
    let body = node
        .child("txBody")
        .ok_or_else(|| SlidesError::new(SlidesErrorKind::RefusedEdit, "Shape has no text body"))?;
    let replacement = rewrite_text_body(&source, body, text)?;
    context.splice(part, &source, body.span.clone(), &replacement);
    Ok(OpOutcome::changed(part))
}

pub(super) fn verify_set_text(
    document: &SlidesDocument,
    anchor: &SlidesAnchor,
    text: &str,
) -> Result<bool, SlidesError> {
    Ok(document.shape(anchor)?.text() == *text)
}

/// Writes the size on every run, paragraph default and end-of-paragraph
/// mark of the text body. The decision to skip reads the XML, not the
/// descriptor: an inherited size equal to the request is still written, and
/// the edit is a no-op only when every one of those elements already carries
/// exactly that `sz`. Elements that do are left byte-identical, so a replay
/// never ships a change that only reorders attributes.
pub(super) fn set_font_size(
    context: &mut ApplyContext,
    current: &SlidesDocument,
    anchor: &SlidesAnchor,
    font_size: f64,
) -> Result<OpOutcome, SlidesError> {
    let part = &anchor.part;
    find_slide(current, part)?;
    let font_size = validate_font_size(font_size)?;
    let shape = current.shape(anchor)?;
    if shape.kind != "text" || !shape.paragraphs.iter().any(|p| !p.runs.is_empty()) {
        return Err(SlidesError::new(
            SlidesErrorKind::RefusedEdit,
            "Font size requires a supported text object with text runs",
        ));
    }
    let source = context.package.xml(part)?.to_string();
    let root = xml::parse(&source)?;
    let node = shape_node(&root, &anchor.shape_id)?;
    let body = node
        .child("txBody")
        .ok_or_else(|| SlidesError::new(SlidesErrorKind::RefusedEdit, "Shape has no text body"))?;
    let Some(replacement) = rewrite_font_size(&source, body, font_size)? else {
        return Ok(OpOutcome::Skipped);
    };
    context.splice(part, &source, body.span.clone(), &replacement);
    Ok(OpOutcome::changed(part))
}

/// Every run now carries the size itself, and nothing else about the shape
/// changed.
pub(super) fn verify_set_font_size(
    document: &SlidesDocument,
    current: &SlidesDocument,
    anchor: &SlidesAnchor,
    font_size: f64,
) -> Result<bool, SlidesError> {
    let font_size = validate_font_size(font_size)?;
    let shape = document.shape(anchor)?;
    let resized = shape.paragraphs.iter().any(|p| !p.runs.is_empty())
        && shape
            .paragraphs
            .iter()
            .flat_map(|p| &p.runs)
            .all(|run| run.size == font_size);
    if !resized {
        return Ok(false);
    }
    let mut expected_shape = current.shape(anchor)?.clone();
    for (paragraph, after) in expected_shape.paragraphs.iter_mut().zip(&shape.paragraphs) {
        let first = paragraph.runs.first().map(|run| run.size);
        for run in &mut paragraph.runs {
            run.size = font_size;
            run.size_source = SlideTextSizeSource::Run;
            run.line_height = font_size * DEFAULT_LINE_HEIGHT_FACTOR;
        }
        // The end mark takes the size where the edit wrote one on it or on
        // the paragraph's defaults; any other change fails.
        if after.end_size == font_size {
            paragraph.end_size = font_size;
        }
        // A mark keeps its own size (`buSzPts`) or keeps its ratio to the
        // first run's (following it, or `buSzPct`); any other change fails.
        if let (Some(mark), Some(after_mark), Some(first)) =
            (paragraph.mark.as_mut(), after.mark.as_ref(), first)
        {
            let followed = mark.size / first * font_size;
            if (after_mark.size - followed).abs() < 1e-9 * followed.max(1.0) {
                mark.size = after_mark.size;
                mark.size_source = after_mark.size_source;
                mark.line_height = after_mark.line_height;
            }
        }
    }
    if document.shape(anchor)? != &expected_shape {
        return Err(SlidesError::new(
            SlidesErrorKind::VerificationFailed,
            "Font-size edit changed other text or object properties",
        ));
    }
    Ok(true)
}

pub(super) fn validate_text(text: &str) -> Result<(), SlidesError> {
    if text.len() > MAX_TEXT_BYTES {
        return Err(SlidesError::new(
            SlidesErrorKind::RefusedEdit,
            format!("Slide text exceeds {MAX_TEXT_BYTES} bytes"),
        ));
    }
    // XML 1.0 allows neither control characters other than tab, line feed
    // and carriage return nor U+FFFE and U+FFFF; a line break is a new
    // paragraph, so a carriage return is refused too.
    if text.chars().any(|ch| {
        (ch.is_control() && ch != '\n' && ch != '\t') || ch == '\u{FFFE}' || ch == '\u{FFFF}'
    }) {
        return Err(SlidesError::new(
            SlidesErrorKind::RefusedEdit,
            "Slide text contains unsupported control characters, or U+FFFE or U+FFFF, which XML cannot hold",
        ));
    }
    Ok(())
}

/// The requested size rounded to its accepted decimals. The check tolerates
/// binary floating-point error (11 * 1.1 is 12.100000000000001), so apply,
/// the no-op rule and verification all use the rounded value, which is the
/// value the reader gets back from the written `sz`.
pub(super) fn validate_font_size(size: f64) -> Result<f64, SlidesError> {
    let scale = 10f64.powi(FONT_SIZE_DECIMALS as i32);
    let scaled = size * scale;
    if !size.is_finite()
        || !(MIN_FONT_SIZE..=MAX_FONT_SIZE).contains(&size)
        || (scaled - scaled.round()).abs() > 0.000001
    {
        return Err(SlidesError::new(
            SlidesErrorKind::RefusedEdit,
            format!(
                "Font size must be {MIN_FONT_SIZE}–{MAX_FONT_SIZE} points with at most {FONT_SIZE_DECIMALS} decimal places"
            ),
        ));
    }
    Ok(scaled.round() / scale)
}

/// The text body with `size` on every run, paragraph default and
/// end-of-paragraph mark, or `None` when each already carries it.
fn rewrite_font_size(
    source: &str,
    body: &xml::Element,
    size: f64,
) -> Result<Option<String>, SlidesError> {
    if body
        .children
        .iter()
        .any(|node| !matches!(node.name.as_str(), "bodyPr" | "lstStyle" | "p" | "extLst"))
    {
        return Err(SlidesError::new(
            SlidesErrorKind::RefusedEdit,
            "Unsupported text body content is retained; font-size editing was refused",
        ));
    }
    // OOXML stores `sz` in hundredths of a point.
    let hundredths = (size * 100.0).round() as i64;
    let carries = |node: &xml::Element| {
        node.attr("sz").and_then(|value| value.parse::<i64>().ok()) == Some(hundredths)
    };
    let size = hundredths.to_string();
    let mut replacements = Vec::new();
    for paragraph in body.children.iter().filter(|node| node.name == "p") {
        for run in &paragraph.children {
            match run.name.as_str() {
                "r" | "fld" | "br" => {
                    if let Some(properties) = run.child("rPr") {
                        if carries(properties) {
                            continue;
                        }
                        replacements.push((
                            properties.span.clone(),
                            rewrite_attributes(source, properties, &[("sz", size.clone())])?,
                        ));
                    } else {
                        // Use the run's own QName scope, including default/local
                        // namespaces. Never reconstruct its text or field payload.
                        let raw = &source[run.span.clone()];
                        let mut reader = quick_xml::Reader::from_str(raw);
                        let event = reader.read_event().map_err(|error| {
                            SlidesError::new(SlidesErrorKind::Malformed, error.to_string())
                        })?;
                        let properties =
                            format!("<{} sz=\"{size}\"/>", sibling_name(&run.qualified, "rPr"));
                        let replacement = match event {
                            quick_xml::events::Event::Start(_) => {
                                let at = reader.buffer_position() as usize;
                                format!("{}{properties}{}", &raw[..at], &raw[at..])
                            }
                            quick_xml::events::Event::Empty(_) => format!(
                                "<{}{attributes}>{properties}</{}>",
                                run.qualified,
                                run.qualified,
                                attributes = attributes(&run.attrs)
                            ),
                            _ => {
                                return Err(SlidesError::new(
                                    SlidesErrorKind::Malformed,
                                    "Expected a text run",
                                ))
                            }
                        };
                        replacements.push((run.span.clone(), replacement));
                    }
                }
                "pPr" => {
                    if let Some(properties) = run.child("defRPr").filter(|node| !carries(node)) {
                        replacements.push((
                            properties.span.clone(),
                            rewrite_attributes(source, properties, &[("sz", size.clone())])?,
                        ));
                    }
                }
                "endParaRPr" if carries(run) => (),
                "endParaRPr" => replacements.push((
                    run.span.clone(),
                    rewrite_attributes(source, run, &[("sz", size.clone())])?,
                )),
                "extLst" => (),
                _ => return Err(SlidesError::new(
                    SlidesErrorKind::RefusedEdit,
                    "Unsupported text paragraph content is retained; font-size editing was refused",
                )),
            }
        }
    }
    if replacements.is_empty() {
        return Ok(None);
    }
    let mut replacement = source[body.span.clone()].to_string();
    replacements.sort_by_key(|(range, _)| range.start);
    for (range, value) in replacements.into_iter().rev() {
        replacement.replace_range(
            range.start - body.span.start..range.end - body.span.start,
            &value,
        );
    }
    Ok(Some(replacement))
}

/// The text body with its paragraphs replaced by one per line of `text`,
/// each carrying the first paragraph's properties and the first run's (the
/// first paragraph's end mark's when it has no run). Everything else the
/// body holds (`bodyPr`, `lstStyle`, extensions) stays byte for byte.
pub(super) fn rewrite_text_body(
    source: &str,
    body: &xml::Element,
    text: &str,
) -> Result<String, SlidesError> {
    let paragraph = body.child("p").ok_or_else(|| {
        SlidesError::new(SlidesErrorKind::RefusedEdit, "Text body has no paragraph")
    })?;
    let paragraph_tag = &paragraph.qualified;
    let paragraph_attributes = attributes(&paragraph.attrs);
    let paragraph_properties = paragraph
        .child("pPr")
        .map(|node| &source[node.span.clone()])
        .unwrap_or("");
    let first_run = paragraph.child("r");
    let run_tag = first_run
        .map(|run| run.qualified.clone())
        .unwrap_or_else(|| sibling_name(paragraph_tag, "r"));
    let run_attributes = first_run
        .map(|run| attributes(&run.attrs))
        .unwrap_or_default();
    let text_tag = sibling_name(&run_tag, "t");
    let run_properties = match first_run {
        Some(run) => run
            .child("rPr")
            .map(|node| source[node.span.clone()].to_owned())
            .unwrap_or_default(),
        // An empty paragraph keeps its formatting on its end mark, which
        // has the run properties' type: the new run takes it, as typing
        // into the paragraph would.
        None => paragraph
            .child("endParaRPr")
            .map(|mark| renamed(&source[mark.span.clone()], &mark.qualified, "rPr"))
            .unwrap_or_default(),
    };
    // Local namespace declarations can live on the paragraph or run. Keep
    // those scopes and their original QNames when replacing the text body.
    let paragraphs = text.split('\n').map(|line| format!("<{paragraph_tag}{paragraph_attributes}>{paragraph_properties}<{run_tag}{run_attributes}>{run_properties}<{text_tag} xml:space=\"preserve\">{}</{text_tag}></{run_tag}></{paragraph_tag}>", xml::escape(line))).collect::<String>();
    let mut replacement = source[body.span.clone()].to_string();
    let nodes: Vec<_> = body
        .children
        .iter()
        .filter(|node| node.name == "p")
        .collect();
    for (index, node) in nodes.iter().enumerate().rev() {
        replacement.replace_range(
            node.span.start - body.span.start..node.span.end - body.span.start,
            if index == 0 { &paragraphs } else { "" },
        );
    }
    Ok(replacement)
}

/// `raw`, one element named `qualified`, renamed to the sibling `local`:
/// its start tag's name and, unless it is self-closing, its end tag's.
fn renamed(raw: &str, qualified: &str, local: &str) -> String {
    let name = sibling_name(qualified, local);
    let open = format!("<{name}{}", &raw[1 + qualified.len()..]);
    match open.strip_suffix(&format!("</{qualified}>")) {
        Some(inner) => format!("{inner}</{name}>"),
        None => open,
    }
}

#[cfg(test)]
mod tests {
    use super::verify_set_font_size;
    use crate::glass_slides::inherit_tests::{report, shape, SLIDE};
    use crate::glass_slides::{SlideTextSizeSource, SlidesErrorKind};

    /// report.pptx with a text box whose run and end mark carry these sizes.
    fn sized_box(run: u32, end: u32) -> crate::glass_slides::SlidesDocument {
        let add = move |source: &str| {
            source.replace(
                "</p:spTree>",
                &format!(
                    r#"<p:sp><p:nvSpPr><p:cNvPr id="90" name="Box"/><p:cNvSpPr txBox="1"/><p:nvPr/></p:nvSpPr><p:spPr><a:xfrm><a:off x="457200" y="457200"/><a:ext cx="1828800" cy="914400"/></a:xfrm></p:spPr><p:txBody><a:bodyPr/><a:lstStyle/><a:p><a:r><a:rPr lang="en-US" sz="{run}"/><a:t>Sized</a:t></a:r><a:endParaRPr lang="en-US" sz="{end}"/></a:p></p:txBody></p:sp></p:spTree>"#
                ),
            )
        };
        report(&[(SLIDE, &add)])
    }

    /// An empty paragraph keeps its formatting on its end mark; the new
    /// run takes it (element renamed, attributes and children kept), as
    /// typing into the paragraph would, instead of falling back to the
    /// inherited size.
    #[test]
    fn set_text_in_an_empty_paragraph_takes_its_end_mark_formatting() {
        let add = |source: &str| {
            source.replace(
                "</p:spTree>",
                r#"<p:sp><p:nvSpPr><p:cNvPr id="90" name="Box"/><p:cNvSpPr txBox="1"/><p:nvPr/></p:nvSpPr><p:spPr><a:xfrm><a:off x="457200" y="457200"/><a:ext cx="1828800" cy="914400"/></a:xfrm></p:spPr><p:txBody><a:bodyPr/><a:lstStyle/><a:p><a:endParaRPr lang="en-US" sz="2400" b="1"><a:solidFill><a:srgbClr val="1F4E79"/></a:solidFill></a:endParaRPr></a:p></p:txBody></p:sp></p:spTree>"#,
            )
        };
        let base = report(&[(SLIDE, &add)]);
        let anchor = shape(&base, 0, "Box").anchor.clone();
        let (written, receipt) = base
            .apply(&crate::glass_slides::SlidesTransaction {
                base_revision: base.revision().clone(),
                actor: None,
                edits: vec![crate::glass_slides::SlidesOperation::SetText {
                    anchor,
                    text: "Typed".into(),
                }],
            })
            .unwrap();
        assert!(receipt.verification.passed);
        let run = &shape(&written, 0, "Box").paragraphs[0].runs[0];
        assert_eq!(
            (run.text.as_str(), run.size, run.weight, run.color.as_str()),
            ("Typed", 24.0, 700, "#1F4E79")
        );
        assert_eq!(run.size_source, SlideTextSizeSource::Run);
    }

    /// The end mark may take the new size and nothing else.
    #[test]
    fn a_font_size_edit_that_moves_the_end_mark_elsewhere_fails_verification() {
        let base = sized_box(1200, 1400);
        let anchor = shape(&base, 0, "Box").anchor.clone();
        assert!(verify_set_font_size(&sized_box(2000, 2000), &base, &anchor, 20.0).unwrap());
        let error = verify_set_font_size(&sized_box(2000, 1600), &base, &anchor, 20.0).unwrap_err();
        assert_eq!(error.kind, SlidesErrorKind::VerificationFailed, "{error:?}");
    }
}
