//! Splitting one paragraph in two and joining a paragraph to the one above:
//! what Enter and Backspace-at-the-start mean in a retained document. Both
//! move whole paragraph children between `w:p` elements, so every run keeps
//! its own bytes and face; only a run the caret sits inside is split.

use super::{
    change_open, child_spans, close_tag_start, open_tag_end, run_spans, text_ranges, Actor, Child,
};

/// Revision records a paragraph's properties can carry. They hold a `w:id`
/// and describe ONE paragraph mark, so a copied `w:pPr` must not keep them.
const MARK_HISTORY: &[&str] = &["ins", "del", "moveFrom", "moveTo"];

#[derive(Debug)]
pub(in crate::glass_docx) struct SplitParagraphs {
    pub first: String,
    pub second: String,
    pub first_text: String,
    pub second_text: String,
}

/// The paragraph's `w:pPr` child, when it has one.
fn properties_child(children: &[Child]) -> Option<&Child> {
    children.iter().find(|child| child.name == "pPr")
}

pub(in crate::glass_docx) fn recorded_text(xml: &str) -> Result<String, String> {
    Ok(run_spans(xml)?
        .iter()
        .filter(|run| run.recorded)
        .map(|run| run.text.as_str())
        .collect())
}

/// `w:pPr` for the paragraph mark a split creates: the original's
/// formatting, without the section break that belongs to the original mark
/// and without revision records that describe it.
fn copied_properties(properties: &str) -> Result<String, String> {
    if properties.ends_with("/>") {
        return Ok(properties.to_string());
    }
    let mut kept = String::new();
    for child in child_spans(properties)? {
        let xml = &properties[child.span.start..child.span.end];
        match child.name.as_str() {
            "sectPr" | "pPrChange" => {}
            "rPr" => {
                if xml.ends_with("/>") {
                    kept.push_str(xml);
                    continue;
                }
                let face: String = child_spans(xml)?
                    .iter()
                    .filter(|mark| {
                        !MARK_HISTORY.contains(&mark.name.as_str()) && mark.name != "rPrChange"
                    })
                    .map(|mark| &xml[mark.span.start..mark.span.end])
                    .collect();
                if !face.is_empty() {
                    kept.push_str(&format!(
                        "{}{face}{}",
                        &xml[..open_tag_end(xml)],
                        &xml[close_tag_start(xml)..]
                    ));
                }
            }
            _ => kept.push_str(xml),
        }
    }
    Ok(format!(
        "{}{kept}{}",
        &properties[..open_tag_end(properties)],
        &properties[close_tag_start(properties)..]
    ))
}

/// Add a revision mark (`w:ins`/`w:del`) to a paragraph's mark properties,
/// creating `w:pPr`/`w:rPr` as needed. Schema order: the mark leads `w:rPr`,
/// and `w:rPr` precedes `w:sectPr` and `w:pPrChange` inside `w:pPr`.
pub(in crate::glass_docx) fn with_mark_revision(
    paragraph: &str,
    tag: &str,
    actor: &Actor<'_>,
    id: usize,
) -> Result<String, String> {
    let mark = change_open(tag, actor, id).replace('>', "/>");
    let children = child_spans(paragraph)?;
    let Some(properties) = properties_child(&children) else {
        let at = open_tag_end(paragraph);
        return Ok(format!(
            "{}<w:pPr><w:rPr>{mark}</w:rPr></w:pPr>{}",
            &paragraph[..at],
            &paragraph[at..]
        ));
    };
    let source = &paragraph[properties.span.start..properties.span.end];
    let rebuilt = if source.ends_with("/>") {
        format!("<w:pPr><w:rPr>{mark}</w:rPr></w:pPr>")
    } else {
        let inner = child_spans(source)?;
        match inner.iter().find(|child| child.name == "rPr") {
            Some(run_properties) => {
                let xml = &source[run_properties.span.start..run_properties.span.end];
                let replaced = if xml.ends_with("/>") {
                    format!("<w:rPr>{mark}</w:rPr>")
                } else {
                    let at = open_tag_end(xml);
                    format!("{}{mark}{}", &xml[..at], &xml[at..])
                };
                format!(
                    "{}{replaced}{}",
                    &source[..run_properties.span.start],
                    &source[run_properties.span.end..]
                )
            }
            None => {
                let at = inner
                    .iter()
                    .find(|child| matches!(child.name.as_str(), "sectPr" | "pPrChange"))
                    .map(|child| child.span.start)
                    .unwrap_or_else(|| close_tag_start(source));
                format!("{}<w:rPr>{mark}</w:rPr>{}", &source[..at], &source[at..])
            }
        }
    };
    Ok(format!(
        "{}{rebuilt}{}",
        &paragraph[..properties.span.start],
        &paragraph[properties.span.end..]
    ))
}

/// Split at `offset` Unicode scalars of the recorded run text. The first
/// paragraph keeps the element's own attributes and a copy of its
/// formatting; the second keeps the ORIGINAL properties — section break and
/// mark history included — because the original paragraph mark now ends the
/// second half, as it does in Word. `next_style`, given only for a split at
/// the very end, styles the new empty paragraph the way the style's
/// `w:next` asks (Enter after a heading gives body text).
pub(in crate::glass_docx) fn split_paragraph(
    paragraph: &str,
    offset: usize,
    next_style: Option<&str>,
    tracked: Option<(&Actor<'_>, &mut usize)>,
) -> Result<SplitParagraphs, String> {
    let full = recorded_text(paragraph)?;
    let length = full.chars().count();
    if offset > length {
        return Err(format!(
            "split offset {offset} exceeds the paragraph's {length} Unicode scalar values"
        ));
    }
    let children = child_spans(paragraph)?;
    let properties = properties_child(&children)
        .map(|child| paragraph[child.span.start..child.span.end].to_string());
    let content: Vec<&Child> = children
        .iter()
        .filter(|child| child.name != "pPr")
        .collect();

    // Walk the content children, counting the text each one carries.
    let mut before = 0usize;
    let mut head = String::new();
    let mut tail = String::new();
    let mut placed = false;
    for child in content {
        let xml = &paragraph[child.span.start..child.span.end];
        let count = recorded_text(&format!("<w:p>{xml}</w:p>"))?.chars().count();
        if placed {
            tail.push_str(xml);
            continue;
        }
        if before + count <= offset {
            // Ends at or before the caret. A zero-width marker sitting at
            // the caret stays with the text it follows.
            head.push_str(xml);
            before += count;
            continue;
        }
        if before == offset {
            placed = true;
            tail.push_str(xml);
            before += count;
            continue;
        }
        // The caret is strictly inside this child.
        if child.name != "r" {
            return Err(format!(
                "the caret is inside {}; place it before or after that content to split \
                 the paragraph",
                super::tag_name(xml)
            ));
        }
        for token in child_spans(xml)? {
            if !text_ranges::splittable(&token.name) {
                return Err(format!(
                    "the caret is in a run containing w:{}, which cannot be split safely; \
                     place it beside that content",
                    token.name
                ));
            }
        }
        let local = offset - before;
        head.push_str(&text_ranges::run_fragment(xml, 0, local)?);
        tail.push_str(&text_ranges::run_fragment(xml, local, count)?);
        placed = true;
        before += count;
    }

    let open = &paragraph[..open_tag_end(paragraph)];
    let first_properties = properties
        .as_deref()
        .map(copied_properties)
        .transpose()?
        .unwrap_or_default();
    let mut first = format!("{open}{first_properties}{head}</w:p>");
    if let Some((actor, next_id)) = tracked {
        if *next_id >= u32::MAX as usize {
            return Err("w:id space exhausted; repair the document in Word".into());
        }
        first = with_mark_revision(&first, "ins", actor, *next_id)?;
        *next_id += 1;
    }
    let second_properties = match next_style {
        Some(style) if offset == length => {
            format!(
                r#"<w:pPr><w:pStyle w:val="{}"/></w:pPr>"#,
                super::escape_text(style)
            )
        }
        _ => properties.unwrap_or_default(),
    };
    let second = format!("<w:p>{second_properties}{tail}</w:p>");
    let first_text: String = full.chars().take(offset).collect();
    let second_text: String = full.chars().skip(offset).collect();
    if recorded_text(&first)? != first_text || recorded_text(&second)? != second_text {
        return Err("splitting the paragraph changed its text; nothing was applied".into());
    }
    Ok(SplitParagraphs {
        first,
        second,
        first_text,
        second_text,
    })
}

/// Why two paragraphs cannot be joined by moving content, if they cannot.
pub(in crate::glass_docx) fn join_refusal(
    properties: Option<&str>,
    which: &str,
) -> Result<(), String> {
    let Some(properties) = properties else {
        return Ok(());
    };
    if properties.ends_with("/>") {
        return Ok(());
    }
    for child in child_spans(properties)? {
        if child.name == "sectPr" {
            return Err(format!(
                "{which} ends a section; joining it would move or remove the section break — \
                 edit the section in Word"
            ));
        }
        if child.name == "rPr" {
            let xml = &properties[child.span.start..child.span.end];
            if !xml.ends_with("/>")
                && child_spans(xml)?
                    .iter()
                    .any(|mark| MARK_HISTORY.contains(&mark.name.as_str()))
            {
                return Err(format!(
                    "{which} has a tracked paragraph mark; accept or reject it before joining"
                ));
            }
        }
    }
    Ok(())
}

pub(in crate::glass_docx) fn properties_of(paragraph: &str) -> Result<Option<String>, String> {
    Ok(properties_child(&child_spans(paragraph)?)
        .map(|child| paragraph[child.span.start..child.span.end].to_string()))
}

/// Join `current` onto the end of `previous`. The joined paragraph keeps the
/// previous paragraph's element and formatting, so the text moves up into
/// the line above and looks like it.
pub(in crate::glass_docx) fn join_paragraphs(
    previous: &str,
    current: &str,
) -> Result<String, String> {
    join_refusal(properties_of(previous)?.as_deref(), "the paragraph above")?;
    join_refusal(properties_of(current)?.as_deref(), "this paragraph")?;
    let moved: String = child_spans(current)?
        .iter()
        .filter(|child| child.name != "pPr")
        .map(|child| &current[child.span.start..child.span.end])
        .collect();
    let at = close_tag_start(previous);
    let joined = format!("{}{moved}{}", &previous[..at], &previous[at..]);
    let expected = format!("{}{}", recorded_text(previous)?, recorded_text(current)?);
    if recorded_text(&joined)? != expected {
        return Err("joining the paragraphs changed their text; nothing was applied".into());
    }
    Ok(joined)
}

/// Tracked join: the previous paragraph's mark becomes a deletion, which is
/// how Word records "these two paragraphs are one" until it is accepted.
pub(in crate::glass_docx) fn mark_paragraph_end_deleted(
    previous: &str,
    current: &str,
    actor: &Actor<'_>,
    next_id: &mut usize,
) -> Result<String, String> {
    join_refusal(properties_of(previous)?.as_deref(), "the paragraph above")?;
    join_refusal(properties_of(current)?.as_deref(), "this paragraph")?;
    if *next_id >= u32::MAX as usize {
        return Err("w:id space exhausted; repair the document in Word".into());
    }
    let marked = with_mark_revision(previous, "del", actor, *next_id)?;
    *next_id += 1;
    Ok(marked)
}

#[cfg(test)]
mod tests {
    use super::*;

    const ACTOR: Actor<'_> = Actor {
        author: "Editor",
        date: Some("2026-09-19T00:00:00Z"),
    };

    #[test]
    fn splits_inside_a_run_and_keeps_both_faces_and_the_original_mark() {
        let xml = r#"<w:p w14:paraId="0A0B0C0D"><w:pPr><w:pStyle w:val="Quote"/><w:sectPr/></w:pPr><w:r><w:rPr><w:b/></w:rPr><w:t>bold text</w:t></w:r><w:r><w:t> plain</w:t></w:r></w:p>"#;
        let split = split_paragraph(xml, 4, None, None).unwrap();
        assert_eq!(
            (split.first_text.as_str(), split.second_text.as_str()),
            ("bold", " text plain")
        );
        assert!(split
            .first
            .starts_with(r#"<w:p w14:paraId="0A0B0C0D"><w:pPr><w:pStyle w:val="Quote"/></w:pPr>"#));
        assert!(!split.first.contains("sectPr"));
        assert!(split
            .second
            .starts_with(r#"<w:p><w:pPr><w:pStyle w:val="Quote"/><w:sectPr/></w:pPr>"#));
        assert!(!split.second.contains("paraId"));
        assert!(split
            .second
            .contains(r#"<w:rPr><w:b/></w:rPr><w:t xml:space="preserve"> text</w:t>"#));
    }

    #[test]
    fn splits_at_the_ends_and_applies_the_next_style_only_at_the_end() {
        let xml =
            r#"<w:p><w:pPr><w:pStyle w:val="Heading1"/></w:pPr><w:r><w:t>Title</w:t></w:r></w:p>"#;
        let end = split_paragraph(xml, 5, Some("Normal"), None).unwrap();
        assert_eq!(
            end.second,
            r#"<w:p><w:pPr><w:pStyle w:val="Normal"/></w:pPr></w:p>"#
        );
        assert_eq!(end.first_text, "Title");
        let start = split_paragraph(xml, 0, Some("Normal"), None).unwrap();
        assert_eq!(
            (start.first_text.as_str(), start.second_text.as_str()),
            ("", "Title")
        );
        assert!(start.second.contains("Heading1"));
        assert!(split_paragraph(xml, 6, None, None)
            .unwrap_err()
            .contains("exceeds"));
    }

    #[test]
    fn a_tracked_split_records_the_new_mark_as_an_insertion() {
        let xml = r#"<w:p><w:r><w:t>one two</w:t></w:r></w:p>"#;
        let mut id = 4;
        let split = split_paragraph(xml, 3, None, Some((&ACTOR, &mut id))).unwrap();
        assert_eq!(id, 5);
        assert!(split
            .first
            .contains(r#"<w:pPr><w:rPr><w:ins w:id="4" w:author="Editor""#));
        assert!(!split.second.contains("w:ins"));
    }

    #[test]
    fn refuses_a_caret_inside_a_container_but_splits_beside_it() {
        let xml = r#"<w:p><w:r><w:t>See </w:t></w:r><w:hyperlink r:id="rId1"><w:r><w:t>link</w:t></w:r></w:hyperlink><w:r><w:t> end</w:t></w:r></w:p>"#;
        assert!(split_paragraph(xml, 6, None, None)
            .unwrap_err()
            .contains("w:hyperlink"));
        let before = split_paragraph(xml, 4, None, None).unwrap();
        assert!(before.second.starts_with("<w:p><w:hyperlink"));
        let after = split_paragraph(xml, 8, None, None).unwrap();
        assert!(after.first.ends_with("</w:hyperlink></w:p>"));
    }

    #[test]
    fn joins_content_under_the_previous_paragraphs_formatting() {
        let previous = r#"<w:p w14:paraId="AA"><w:pPr><w:pStyle w:val="Heading1"/></w:pPr><w:r><w:t>Title</w:t></w:r></w:p>"#;
        let current = r#"<w:p><w:pPr><w:jc w:val="center"/></w:pPr><w:r><w:rPr><w:i/></w:rPr><w:t>body</w:t></w:r></w:p>"#;
        let joined = join_paragraphs(previous, current).unwrap();
        assert_eq!(recorded_text(&joined).unwrap(), "Titlebody");
        assert!(joined.contains("Heading1") && !joined.contains("w:jc"));
        assert!(joined.contains(r#"<w:rPr><w:i/></w:rPr><w:t>body</w:t>"#));
    }

    #[test]
    fn join_refuses_section_ends_and_tracked_marks_and_tracks_as_a_mark_deletion() {
        let section = r#"<w:p><w:pPr><w:sectPr/></w:pPr><w:r><w:t>a</w:t></w:r></w:p>"#;
        let plain = r#"<w:p><w:r><w:t>b</w:t></w:r></w:p>"#;
        let marked = r#"<w:p><w:pPr><w:rPr><w:ins w:id="1" w:author="X"/></w:rPr></w:pPr><w:r><w:t>c</w:t></w:r></w:p>"#;
        assert!(join_paragraphs(section, plain)
            .unwrap_err()
            .contains("section"));
        assert!(join_paragraphs(plain, section)
            .unwrap_err()
            .contains("section"));
        assert!(join_paragraphs(marked, plain)
            .unwrap_err()
            .contains("tracked paragraph mark"));
        let mut id = 7;
        let tracked = mark_paragraph_end_deleted(plain, plain, &ACTOR, &mut id).unwrap();
        assert_eq!(id, 8);
        assert!(tracked.starts_with(r#"<w:p><w:pPr><w:rPr><w:del w:id="7" w:author="Editor""#));
    }
}
