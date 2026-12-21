//! Refuse text XML 1.0 cannot hold, and the carriage return no other reader
//! keeps, before a transaction or a new document writes anything. The
//! writers escape markup only (`wml::escape_text`), so a C0 control, U+FFFE
//! or U+FFFF in any free-text field would otherwise produce a part no XML
//! reader opens, though the core reopens it. A raw carriage return is legal
//! XML, but every XML reader turns it into a line feed: the core reads `\r`
//! back and verifies it, while Word and LibreOffice show it as a space and
//! save the space (contract version 21).
//!
//! Free text means a field written into a part as given. Fields matched
//! against the document first (`expected_text`, `find`, styles, bookmark
//! names, ids, `by_author`) are not checked here: a document an older build
//! already wrote such a character into stays repairable by matching it.
//! Fields held to a closed set (colours, kinds, numbers) cannot hold one.

use super::wml::forbidden_xml_char;
use super::{DocxCreateSpec, DocxFieldSpec, DocxOperation, DocxTransaction};

#[cfg(test)]
#[path = "xml_text_tests.rs"]
mod tests;

pub(super) fn check_transaction(transaction: &DocxTransaction) -> Result<(), String> {
    for (field, value) in [("author", &transaction.author), ("date", &transaction.date)] {
        if let Some(value) = value {
            check(field, value)?;
        }
    }
    let count = transaction.edits.len();
    for (index, edit) in transaction.edits.iter().enumerate() {
        for (field, value) in written_text(edit) {
            check(&field, value).map_err(|error| {
                format!("edit {} of {count} ({}): {error}", index + 1, edit.name())
            })?;
        }
    }
    Ok(())
}

pub(super) fn check_create(spec: &DocxCreateSpec) -> Result<(), String> {
    for (field, value) in [
        ("title", &spec.title),
        ("creator", &spec.creator),
        ("created", &spec.created),
    ] {
        if let Some(value) = value {
            check(field, value)?;
        }
    }
    for (index, paragraph) in spec.paragraphs.iter().enumerate() {
        check(&format!("paragraphs[{index}].text"), &paragraph.text)?;
    }
    for (index, placement) in spec.body_images.iter().enumerate() {
        check(
            &format!("body_images[{index}].image.alt_text"),
            &placement.image.alt_text,
        )?;
    }
    if let Some(header) = &spec.first_page_header {
        if let Some(text) = &header.text {
            check("first_page_header.text", text)?;
        }
        if let Some(image) = &header.image {
            check("first_page_header.image.alt_text", &image.alt_text)?;
        }
    }
    Ok(())
}

fn check(field: &str, value: &str) -> Result<(), String> {
    if let Some(c) = forbidden_xml_char(value) {
        return Err(format!(
            "{field} holds U+{:04X}, a character XML 1.0 cannot hold, so the saved file would \
             not open; remove it",
            u32::from(c)
        ));
    }
    if value.contains('\r') {
        return Err(format!(
            "{field} holds a carriage return (U+000D), which Word and LibreOffice show and save \
             as a space; remove it, and send \\n where a line break is meant"
        ));
    }
    Ok(())
}

/// Every free-text field `edit` writes, named as the wire names it. A new
/// operation must say here what it writes.
fn written_text(edit: &DocxOperation) -> Vec<(String, &str)> {
    use DocxOperation as Op;
    match edit {
        Op::SetParagraphText { text, .. }
        | Op::ReplaceTextRange { text, .. }
        | Op::ReplaceTextSpan { text, .. }
        | Op::InsertText { text, .. }
        | Op::InsertNote { text, .. }
        | Op::InsertParagraph { text, .. }
        | Op::AddComment { text, .. }
        | Op::AddCommentTextRange { text, .. }
        | Op::ReplyComment { text, .. } => vec![("text".into(), text)],
        Op::ReplaceAllText { replace, .. } => vec![("replace".into(), replace)],
        Op::InsertFormattedText { runs, .. } => runs
            .iter()
            .enumerate()
            .flat_map(|(index, run)| {
                std::iter::once((format!("runs[{index}].text"), run.text.as_str())).chain(
                    run.format
                        .font_family
                        .as_deref()
                        .map(|font| (format!("runs[{index}].format.font_family"), font)),
                )
            })
            .collect(),
        Op::FormatTextRange { format, .. } => format
            .font_family
            .as_deref()
            .map(|font| ("format.font_family".into(), font))
            .into_iter()
            .collect(),
        Op::InsertImage { image, .. }
        | Op::ReplaceImage { image, .. }
        | Op::SetHeaderFooterImage { image, .. } => {
            vec![("image.alt_text".into(), &image.alt_text)]
        }
        Op::SetImageProperties { alt_text, .. } => alt_text
            .as_deref()
            .map(|alt| ("alt_text".into(), alt))
            .into_iter()
            .collect(),
        Op::InsertHyperlink { url, .. } => vec![("url".into(), url)],
        Op::InsertField {
            field: DocxFieldSpec::Date { format, result },
            ..
        } => vec![("field.format".into(), format), ("field.result".into(), result)],
        Op::SetHeaderFooter { text, lines, .. } => std::iter::once(("text".into(), text.as_str()))
            .chain(
                lines
                    .iter()
                    .enumerate()
                    .map(|(index, line)| (format!("lines[{index}]"), line.as_str())),
            )
            .collect(),
        Op::InsertTable { table, .. } => table
            .rows
            .iter()
            .enumerate()
            .flat_map(|(row, cells)| {
                cells.iter().enumerate().map(move |(column, cell)| {
                    (format!("table.rows[{row}][{column}]"), cell.as_str())
                })
            })
            .collect(),
        // A DOCPROPERTY names a closed set; a REF names a bookmark the
        // document holds; a page number writes only its own field codes.
        Op::InsertField { .. }
        | Op::SetHeaderFooterOptions { .. }
        | Op::SplitParagraph { .. }
        | Op::JoinParagraph { .. }
        | Op::InsertBreak { .. }
        | Op::FormatParagraph { .. }
        | Op::SetPageSetup { .. }
        | Op::DeleteParagraph { .. }
        | Op::EditTable { .. }
        | Op::SetCommentResolved { .. }
        | Op::ResolveChange { .. }
        | Op::DeleteComment { .. }
        | Op::AcceptChanges { .. }
        | Op::RejectChanges { .. }
        // Host-only raw XML, never wire input.
        | Op::PatchPart { .. } => Vec::new(),
    }
}
