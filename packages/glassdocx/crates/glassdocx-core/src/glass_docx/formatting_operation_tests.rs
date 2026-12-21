//! Character and paragraph formatting through the full apply, surgical save,
//! reopen and verify path — including review of tracked formatting, and a
//! package that has no numbering part until a list needs one.

use super::*;
use crate::glass_docx::{
    DocxAlignment, DocxCreateSpec, DocxHighlight, DocxIndent, DocxLineSpacing, DocxNewParagraph,
    DocxParagraphLayout, DocxSpacing, DocxVerticalAlign,
};

fn document(paragraphs: &[(&str, Option<&str>)]) -> DocxDocument {
    DocxDocument::create(&DocxCreateSpec {
        paragraphs: paragraphs
            .iter()
            .map(|(text, style)| DocxNewParagraph {
                text: (*text).into(),
                style: style.map(str::to_string),
            })
            .collect(),
        ..DocxCreateSpec::default()
    })
    .unwrap()
}

/// A package with a body and nothing else: no styles, numbering or
/// document relationships part.
fn bare(body: &str) -> DocxDocument {
    use std::io::Write;
    let mut bytes = std::io::Cursor::new(Vec::new());
    {
        let mut zip = zip::ZipWriter::new(&mut bytes);
        let options = zip::write::SimpleFileOptions::default();
        for (name, content) in [
            ("[Content_Types].xml", r#"<Types xmlns="http://schemas.openxmlformats.org/package/2006/content-types"><Default Extension="xml" ContentType="application/xml"/><Default Extension="rels" ContentType="application/vnd.openxmlformats-package.relationships+xml"/><Override PartName="/word/document.xml" ContentType="application/vnd.openxmlformats-officedocument.wordprocessingml.document.main+xml"/></Types>"#.to_string()),
            ("_rels/.rels", r#"<Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships"><Relationship Id="rId1" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/officeDocument" Target="word/document.xml"/></Relationships>"#.to_string()),
            ("word/document.xml", format!(r#"<w:document xmlns:w="http://schemas.openxmlformats.org/wordprocessingml/2006/main"><w:body>{body}<w:sectPr/></w:body></w:document>"#)),
        ] {
            zip.start_file(name, options).unwrap();
            zip.write_all(content.as_bytes()).unwrap();
        }
        zip.finish().unwrap();
    }
    DocxDocument::open(bytes.into_inner()).unwrap()
}

fn apply(
    doc: &DocxDocument,
    edits: Vec<DocxOperation>,
    tracked: bool,
) -> (DocxDocument, DocxEditReceipt) {
    let (edited, receipt) = doc
        .apply(&DocxTransaction {
            base_revision: Some(doc.revision().clone()),
            author: Some("Formatter".into()),
            date: Some("2026-09-19T00:00:00Z".into()),
            track_changes: tracked,
            edits,
        })
        .unwrap();
    assert!(
        receipt.verification.passed,
        "{:?}",
        receipt.verification.checks_failed
    );
    assert!(receipt.preservation.untouched_parts_byte_identical);
    (edited, receipt)
}

fn anchor(doc: &DocxDocument, ordinal: usize) -> DocxAnchor {
    doc.descriptor().paragraphs[ordinal].anchor.clone()
}

fn bold() -> DocxRunFormat {
    DocxRunFormat {
        bold: Some(true),
        ..DocxRunFormat::default()
    }
}

fn format_range(
    doc: &DocxDocument,
    start: usize,
    end: usize,
    text: &str,
    format: DocxRunFormat,
) -> DocxOperation {
    DocxOperation::FormatTextRange {
        anchor: anchor(doc, 0),
        start,
        end,
        expected_text: text.into(),
        format,
    }
}

fn paragraph_format(
    doc: &DocxDocument,
    ordinal: usize,
    format: DocxParagraphFormat,
) -> DocxOperation {
    DocxOperation::FormatParagraph {
        anchor: anchor(doc, ordinal),
        format,
    }
}

fn list(kind: DocxListKind) -> DocxParagraphFormat {
    DocxParagraphFormat {
        list: Some(kind),
        ..DocxParagraphFormat::default()
    }
}

#[test]
fn bold_covers_exactly_the_selected_characters_and_can_be_switched_off_again() {
    let doc = document(&[("Plain é🦀 words here", None)]);
    let (edited, receipt) = apply(&doc, vec![format_range(&doc, 6, 8, "é🦀", bold())], false);
    let runs = &edited.descriptor().paragraphs[0].runs;
    assert_eq!(
        runs.iter()
            .map(|run| (run.text.as_str(), run.bold))
            .collect::<Vec<_>>(),
        [("Plain ", false), ("é🦀", true), (" words here", false)]
    );
    // The receipt's anchor names the formatted runs: a toolbar can keep the
    // selection on them.
    let formatted = receipt.steps[0].anchor.as_ref().unwrap();
    assert_eq!((formatted.run_start, formatted.run_end), (Some(1), Some(2)));

    let off = DocxRunFormat {
        bold: Some(false),
        italic: Some(true),
        ..DocxRunFormat::default()
    };
    let (cleared, _) = apply(
        &edited,
        vec![format_range(&edited, 6, 8, "é🦀", off)],
        false,
    );
    let run = &cleared.descriptor().paragraphs[0].runs[1];
    assert!(!run.bold && run.italic);
    assert_eq!(
        run_texts(&cleared.descriptor().paragraphs[0]),
        "Plain é🦀 words here"
    );
}

#[test]
fn formatting_guards_its_selection_and_needs_something_to_do() {
    let doc = document(&[("Guarded text", None)]);
    let refuse = |edit: DocxOperation| {
        doc.apply(&DocxTransaction {
            base_revision: Some(doc.revision().clone()),
            author: None,
            date: None,
            track_changes: false,
            edits: vec![edit],
        })
        .unwrap_err()
    };
    let guarded = refuse(format_range(&doc, 0, 7, "Guarde", bold()));
    assert!(guarded.contains("is not the text at [0, 7)"), "{guarded}");
    assert!(guarded.contains("it occurs at [0, 6)"), "{guarded}");
    assert!(refuse(format_range(
        &doc,
        0,
        7,
        "Guarded",
        DocxRunFormat::default()
    ))
    .contains("at least one"));
    assert!(
        refuse(paragraph_format(&doc, 0, DocxParagraphFormat::default())).contains("at least one")
    );
    let unknown = DocxParagraphFormat {
        style: Some("NoSuchStyle".into()),
        ..DocxParagraphFormat::default()
    };
    assert!(refuse(paragraph_format(&doc, 0, unknown)).contains("not a paragraph style"));
}

#[test]
fn tracked_formatting_is_a_revision_that_reject_undoes_and_accept_keeps() {
    let doc = document(&[("Review this phrase", None)]);
    let (tracked, _) = apply(&doc, vec![format_range(&doc, 7, 11, "this", bold())], true);
    assert_eq!(tracked.descriptor().structure.tracked_change_count, 1);
    assert!(tracked.descriptor().paragraphs[0].runs[1].bold);

    let review = |verb: DocxOperation| apply(&tracked, vec![verb], false).0;
    let rejected = review(DocxOperation::RejectChanges {
        scope: None,
        by_author: None,
    });
    assert!(rejected.descriptor().paragraphs[0]
        .runs
        .iter()
        .all(|run| !run.bold));
    assert_eq!(rejected.descriptor().structure.tracked_change_count, 0);
    let accepted = review(DocxOperation::AcceptChanges {
        scope: None,
        by_author: None,
    });
    assert!(accepted.descriptor().paragraphs[0]
        .runs
        .iter()
        .any(|run| run.bold));
    assert_eq!(accepted.descriptor().structure.tracked_change_count, 0);
}

#[test]
fn a_paragraph_takes_a_style_and_an_alignment_without_touching_its_text() {
    let doc = document(&[("Becomes a heading", None), ("Stays body", None)]);
    let format = DocxParagraphFormat {
        style: Some("Heading1".into()),
        alignment: Some(DocxAlignment::Center),
        ..DocxParagraphFormat::default()
    };
    let (edited, _) = apply(&doc, vec![paragraph_format(&doc, 0, format)], false);
    let paragraphs = &edited.descriptor().paragraphs;
    assert_eq!(paragraphs[0].style_id.as_deref(), Some("Heading1"));
    assert_eq!(paragraphs[0].alignment, Some(DocxAlignment::Center));
    assert_eq!(paragraphs[0].text, "Becomes a heading");
    assert_eq!(paragraphs[1].alignment, None);

    let justify = DocxParagraphFormat {
        alignment: Some(DocxAlignment::Justify),
        ..DocxParagraphFormat::default()
    };
    let (tracked, _) = apply(&edited, vec![paragraph_format(&edited, 1, justify)], true);
    assert_eq!(
        tracked.descriptor().paragraphs[1].alignment,
        Some(DocxAlignment::Justify)
    );
    let (rejected, _) = apply(
        &tracked,
        vec![DocxOperation::RejectChanges {
            scope: None,
            by_author: None,
        }],
        false,
    );
    assert_eq!(rejected.descriptor().paragraphs[1].alignment, None);
}

#[test]
fn consecutive_items_are_one_list_and_a_separate_list_starts_again_at_one() {
    let doc = document(&[
        ("one", None),
        ("two", None),
        ("between", None),
        ("again", None),
    ]);
    let (first, _) = apply(
        &doc,
        vec![paragraph_format(&doc, 0, list(DocxListKind::Numbered))],
        false,
    );
    let (second, _) = apply(
        &first,
        vec![paragraph_format(&first, 1, list(DocxListKind::Numbered))],
        false,
    );
    let (third, _) = apply(
        &second,
        vec![paragraph_format(&second, 3, list(DocxListKind::Numbered))],
        false,
    );
    let labels: Vec<_> = third
        .descriptor()
        .paragraphs
        .iter()
        .map(|paragraph| {
            paragraph
                .list_label
                .as_ref()
                .and_then(|label| label.text.clone())
        })
        .collect();
    assert_eq!(
        labels,
        [
            Some("1.".to_string()),
            Some("2.".to_string()),
            None,
            Some("1.".to_string())
        ]
    );
    let ids: Vec<_> = third
        .descriptor()
        .paragraphs
        .iter()
        .map(|p| p.numbering_id.clone())
        .collect();
    assert_eq!(ids[0], ids[1]);
    assert_ne!(ids[0], ids[3]);

    // Bullets beside numbers are their own list; removing one leaves the rest.
    let (bulleted, _) = apply(
        &third,
        vec![paragraph_format(&third, 2, list(DocxListKind::Bullet))],
        false,
    );
    assert_eq!(
        list_kind(&bulleted.descriptor().paragraphs[2]),
        DocxListKind::Bullet
    );
    let (removed, _) = apply(
        &bulleted,
        vec![paragraph_format(&bulleted, 1, list(DocxListKind::None))],
        false,
    );
    let kinds: Vec<_> = removed
        .descriptor()
        .paragraphs
        .iter()
        .map(list_kind)
        .collect();
    assert_eq!(
        kinds,
        [
            DocxListKind::Numbered,
            DocxListKind::None,
            DocxListKind::Bullet,
            DocxListKind::Numbered
        ]
    );
}

#[test]
fn list_none_cancels_numbering_the_style_would_give() {
    let doc = document(&[("styled item", Some("ListBullet"))]);
    assert_eq!(
        list_kind(&doc.descriptor().paragraphs[0]),
        DocxListKind::Bullet
    );
    let (edited, _) = apply(
        &doc,
        vec![paragraph_format(&doc, 0, list(DocxListKind::None))],
        false,
    );
    assert_eq!(
        list_kind(&edited.descriptor().paragraphs[0]),
        DocxListKind::None
    );
    assert_eq!(
        edited.descriptor().paragraphs[0].style_id.as_deref(),
        Some("ListBullet")
    );
}

#[test]
fn a_document_with_no_numbering_part_gains_one_wired_into_the_package() {
    let doc = bare("<w:p><w:r><w:t>first bullet</w:t></w:r></w:p>");
    assert!(!doc.package().unwrap().has_part("word/numbering.xml"));
    let (edited, receipt) = apply(
        &doc,
        vec![paragraph_format(&doc, 0, list(DocxListKind::Bullet))],
        false,
    );
    assert_eq!(
        list_kind(&edited.descriptor().paragraphs[0]),
        DocxListKind::Bullet
    );
    assert!(receipt
        .preservation
        .parts_added
        .contains(&"word/numbering.xml".to_string()));
    let package = edited.package().unwrap();
    assert!(package
        .xml("word/_rels/document.xml.rels")
        .unwrap()
        .contains("relationships/numbering"));
    assert!(package
        .xml("[Content_Types].xml")
        .unwrap()
        .contains("wordprocessingml.numbering+xml"));
}

fn face() -> DocxRunFormat {
    DocxRunFormat {
        font_family: Some("Arial".into()),
        font_size_half_points: Some(28),
        color: Some("ff0000".into()),
        highlight: Some(DocxHighlight::Yellow),
        vertical_align: Some(DocxVerticalAlign::Superscript),
        ..DocxRunFormat::default()
    }
}

/// The five value properties of one run's direct formatting, as a format.
fn read_face(run: &crate::glass_docx::DocxRun) -> DocxRunFormat {
    DocxRunFormat {
        font_family: run.font_family.clone(),
        font_size_half_points: run.font_size_half_points,
        color: run.color.clone(),
        highlight: run.highlight,
        vertical_align: run.vertical_align,
        ..DocxRunFormat::default()
    }
}

#[test]
fn font_size_colour_highlight_and_position_reopen_as_the_runs_direct_formatting() {
    let doc = document(&[("Plain é🦀 words here", None)]);
    let (edited, receipt) = apply(&doc, vec![format_range(&doc, 6, 8, "é🦀", face())], false);
    assert!(!receipt.steps[0].tracked);
    let runs = &edited.descriptor().paragraphs[0].runs;
    assert_eq!(runs[1].text, "é🦀");
    // Written as Word writes it: the colour upper-case.
    assert_eq!(
        read_face(&runs[1]),
        DocxRunFormat {
            color: Some("FF0000".into()),
            ..face()
        }
    );
    assert_eq!(read_face(&runs[0]), DocxRunFormat::default());
    assert_eq!(read_face(&runs[2]), DocxRunFormat::default());
    let xml = edited
        .package()
        .unwrap()
        .xml("word/document.xml")
        .unwrap()
        .to_string();
    assert!(xml.contains(
        r#"<w:rPr><w:rFonts w:ascii="Arial" w:hAnsi="Arial" w:cs="Arial"/><w:color w:val="FF0000"/><w:sz w:val="28"/><w:szCs w:val="28"/><w:highlight w:val="yellow"/><w:vertAlign w:val="superscript"/></w:rPr><w:t xml:space="preserve">é🦀</w:t>"#
    ), "{xml}");

    // Each value can be set back: automatic colour, no highlight, baseline.
    let back = DocxRunFormat {
        color: Some("auto".into()),
        highlight: Some(DocxHighlight::None),
        vertical_align: Some(DocxVerticalAlign::Baseline),
        font_size_half_points: Some(2),
        ..DocxRunFormat::default()
    };
    let (reset, _) = apply(
        &edited,
        vec![format_range(&edited, 6, 8, "é🦀", back.clone())],
        false,
    );
    assert_eq!(
        read_face(&reset.descriptor().paragraphs[0].runs[1]),
        DocxRunFormat {
            font_family: Some("Arial".into()),
            ..back
        }
    );
}

#[test]
fn every_value_property_alone_is_written_tracked_and_untracked() {
    let each = [
        DocxRunFormat {
            font_family: Some("Georgia".into()),
            ..DocxRunFormat::default()
        },
        DocxRunFormat {
            font_size_half_points: Some(3276),
            ..DocxRunFormat::default()
        },
        DocxRunFormat {
            color: Some("00B050".into()),
            ..DocxRunFormat::default()
        },
        DocxRunFormat {
            highlight: Some(DocxHighlight::DarkMagenta),
            ..DocxRunFormat::default()
        },
        DocxRunFormat {
            vertical_align: Some(DocxVerticalAlign::Subscript),
            ..DocxRunFormat::default()
        },
    ];
    for format in each {
        for tracked in [false, true] {
            let doc = document(&[("Only this word", None)]);
            let (edited, receipt) = apply(
                &doc,
                vec![format_range(&doc, 5, 9, "this", format.clone())],
                tracked,
            );
            assert_eq!(receipt.steps[0].tracked, tracked, "{format:?}");
            let run = &edited.descriptor().paragraphs[0].runs[1];
            assert_eq!(run.text, "this");
            // Read back field by field, not through the receipt's own check.
            assert_eq!(read_face(run), format, "{run:?}");
            assert_eq!(
                edited.descriptor().structure.tracked_change_count,
                usize::from(tracked),
                "{format:?}"
            );
        }
    }
}

#[test]
fn a_tracked_size_change_keeps_the_previous_face_and_review_restores_or_keeps_it() {
    let doc = bare(
        r#"<w:p><w:r><w:rPr><w:i/><w:sz w:val="20"/></w:rPr><w:t>Resize me</w:t></w:r></w:p>"#,
    );
    let size = DocxRunFormat {
        font_size_half_points: Some(36),
        ..DocxRunFormat::default()
    };
    let (tracked, _) = apply(&doc, vec![format_range(&doc, 0, 6, "Resize", size)], true);
    let xml = tracked
        .package()
        .unwrap()
        .xml("word/document.xml")
        .unwrap()
        .to_string();
    // The record holds the whole previous bag: italic and the old size.
    assert!(xml.contains(
        r#"<w:rPr><w:i/><w:sz w:val="36"/><w:szCs w:val="36"/><w:rPrChange w:id="1" w:author="Formatter" w:date="2026-09-19T00:00:00Z"><w:rPr><w:i/><w:sz w:val="20"/></w:rPr></w:rPrChange></w:rPr><w:t xml:space="preserve">Resize</w:t>"#
    ), "{xml}");
    assert_eq!(
        tracked.descriptor().paragraphs[0].runs[0].font_size_half_points,
        Some(36)
    );
    assert_eq!(tracked.descriptor().structure.tracked_change_count, 1);

    let review = |verb: DocxOperation| apply(&tracked, vec![verb], false).0;
    let rejected = review(DocxOperation::RejectChanges {
        scope: None,
        by_author: None,
    });
    let runs = &rejected.descriptor().paragraphs[0].runs;
    assert!(runs
        .iter()
        .all(|run| run.font_size_half_points == Some(20) && run.italic));
    assert_eq!(rejected.descriptor().structure.tracked_change_count, 0);
    let accepted = review(DocxOperation::AcceptChanges {
        scope: None,
        by_author: None,
    });
    let runs = &accepted.descriptor().paragraphs[0].runs;
    assert_eq!(runs[0].font_size_half_points, Some(36));
    assert_eq!(runs[1].font_size_half_points, Some(20));
    assert_eq!(accepted.descriptor().structure.tracked_change_count, 0);
}

#[test]
fn a_font_replaces_theme_fonts_for_its_scripts_and_keeps_east_asian_ones() {
    let doc = bare(
        r#"<w:p><w:r><w:rPr><w:rFonts w:asciiTheme="minorHAnsi" w:eastAsia="MS Mincho" w:eastAsiaTheme="minorEastAsia" w:hAnsiTheme="minorHAnsi" w:cstheme="minorBidi" w:hint="eastAsia"/><w:color w:val="1F3864" w:themeColor="accent1" w:themeShade="80"/></w:rPr><w:t>Themed words</w:t></w:r></w:p>"#,
    );
    // A theme font or colour wins over its explicit value, and the theme is
    // not resolved: the reader reports neither.
    let before = &doc.descriptor().paragraphs[0].runs[0];
    assert_eq!(
        (before.font_family.as_deref(), before.color.as_deref()),
        (None, None)
    );
    let change = DocxRunFormat {
        font_family: Some("Courier & Sons".into()),
        color: Some("C00000".into()),
        ..DocxRunFormat::default()
    };
    let (edited, _) = apply(
        &doc,
        vec![format_range(&doc, 0, 6, "Themed", change)],
        false,
    );
    let xml = edited
        .package()
        .unwrap()
        .xml("word/document.xml")
        .unwrap()
        .to_string();
    assert!(xml.contains(
        r#"<w:rPr><w:rFonts w:ascii="Courier &amp; Sons" w:hAnsi="Courier &amp; Sons" w:cs="Courier &amp; Sons" w:eastAsia="MS Mincho" w:eastAsiaTheme="minorEastAsia" w:hint="eastAsia"/><w:color w:val="C00000"/></w:rPr><w:t xml:space="preserve">Themed</w:t>"#
    ), "{xml}");
    let runs = &edited.descriptor().paragraphs[0].runs;
    assert_eq!(runs[0].font_family.as_deref(), Some("Courier & Sons"));
    assert_eq!(runs[0].color.as_deref(), Some("C00000"));
    // The unselected rest keeps its theme font and colour untouched.
    assert!(xml.contains(
        r#"<w:rFonts w:asciiTheme="minorHAnsi" w:eastAsia="MS Mincho" w:eastAsiaTheme="minorEastAsia" w:hAnsiTheme="minorHAnsi" w:cstheme="minorBidi" w:hint="eastAsia"/><w:color w:val="1F3864" w:themeColor="accent1" w:themeShade="80"/></w:rPr><w:t xml:space="preserve"> words</w:t>"#
    ), "{xml}");
}

#[test]
fn values_word_would_not_read_back_are_refused_before_anything_is_written() {
    let doc = document(&[("Guarded text", None)]);
    let refuse = |format: DocxRunFormat| {
        doc.apply(&DocxTransaction {
            base_revision: Some(doc.revision().clone()),
            author: None,
            date: None,
            track_changes: false,
            edits: vec![format_range(&doc, 0, 7, "Guarded", format)],
        })
        .unwrap_err()
    };
    let size = |half_points| DocxRunFormat {
        font_size_half_points: Some(half_points),
        ..DocxRunFormat::default()
    };
    assert!(refuse(size(1)).contains("font_size_half_points must be 2 to 3276"));
    assert!(refuse(size(3277)).contains("font_size_half_points must be 2 to 3276"));
    let color = |value: &str| DocxRunFormat {
        color: Some(value.into()),
        ..DocxRunFormat::default()
    };
    for invalid in ["red", "FF00", "FF00000", "GG0000", "#FF0000", "Auto"] {
        assert!(
            refuse(color(invalid)).contains("color must be six hexadecimal digits"),
            "{invalid}"
        );
    }
    let font = |name: String| DocxRunFormat {
        font_family: Some(name),
        ..DocxRunFormat::default()
    };
    assert!(refuse(font("F".repeat(65))).contains("font_family must be 1 to 64 characters"));
    assert!(refuse(font(String::new())).contains("font_family must be 1 to 64 characters"));
    assert!(refuse(font("Tab\tFont".into())).contains("control characters"));
    // The longest allowed name is written.
    let (edited, _) = apply(
        &doc,
        vec![format_range(&doc, 0, 7, "Guarded", font("é".repeat(64)))],
        false,
    );
    assert_eq!(
        edited.descriptor().paragraphs[0].runs[0].font_family,
        Some("é".repeat(64))
    );
}

#[test]
fn the_descriptor_lists_the_fonts_the_font_table_declares() {
    let doc =
        DocxDocument::open(include_bytes!("../../fixtures/docx/report.docx").to_vec()).unwrap();
    let fonts = &doc.descriptor().fonts;
    assert_eq!(&fonts[..3], ["Symbol", "Times New Roman", "Cambria"]);
    assert!(fonts.contains(&"ＭＳ 明朝".to_string()), "{fonts:?}");
    // No font table: no fonts, not an error.
    assert!(bare("<w:p/>").descriptor().fonts.is_empty());
}

fn full_layout() -> DocxParagraphFormat {
    DocxParagraphFormat {
        indent: Some(DocxIndent {
            left_twips: Some(720),
            right_twips: Some(360),
            first_line_twips: Some(-360),
        }),
        spacing: Some(DocxSpacing {
            before_twips: Some(240),
            after_twips: Some(120),
            line: Some(DocxLineSpacing::Multiple { lines_x100: 115 }),
        }),
        keep_with_next: Some(true),
        keep_lines: Some(false),
        page_break_before: Some(true),
        ..DocxParagraphFormat::default()
    }
}

/// Every layout field, read back field by field from the reopened
/// document, not through the receipt's own check.
#[test]
fn a_paragraph_takes_indents_spacing_and_pagination_tracked_and_untracked() {
    for tracked in [false, true] {
        let doc = document(&[("Indented body", None), ("Neighbour", None)]);
        let (edited, receipt) = apply(
            &doc,
            vec![paragraph_format(&doc, 0, full_layout())],
            tracked,
        );
        assert_eq!(receipt.steps[0].tracked, tracked);
        let paragraphs = &edited.descriptor().paragraphs;
        assert_eq!(
            paragraphs[0].layout,
            DocxParagraphLayout {
                indent: Some(DocxIndent {
                    left_twips: Some(720),
                    right_twips: Some(360),
                    first_line_twips: Some(-360),
                }),
                spacing: Some(DocxSpacing {
                    before_twips: Some(240),
                    after_twips: Some(120),
                    line: Some(DocxLineSpacing::Multiple { lines_x100: 115 }),
                }),
                keep_with_next: Some(true),
                keep_lines: Some(false),
                page_break_before: Some(true),
            }
        );
        assert_eq!(paragraphs[0].text, "Indented body");
        assert_eq!(paragraphs[1].layout, DocxParagraphLayout::default());
        assert_eq!(
            edited.descriptor().structure.tracked_change_count,
            usize::from(tracked)
        );
        let xml = edited
            .package()
            .unwrap()
            .xml("word/document.xml")
            .unwrap()
            .to_string();
        assert!(xml.contains(
            r#"<w:keepNext/><w:keepLines w:val="0"/><w:pageBreakBefore/><w:spacing w:before="240" w:after="120" w:line="276" w:lineRule="auto"/><w:ind w:left="720" w:right="360" w:hanging="360"/>"#
        ), "{xml}");
    }
}

#[test]
fn rejecting_tracked_layout_restores_the_old_values_and_accepting_keeps_the_new() {
    let doc = bare(
        r#"<w:p><w:pPr><w:spacing w:after="200" w:line="480" w:lineRule="auto"/><w:ind w:left="1440"/></w:pPr><w:r><w:t>Reviewed layout</w:t></w:r></w:p>"#,
    );
    let before = doc.descriptor().paragraphs[0].layout;
    assert_eq!(
        before.spacing,
        Some(DocxSpacing {
            before_twips: None,
            after_twips: Some(200),
            line: Some(DocxLineSpacing::Multiple { lines_x100: 200 }),
        })
    );
    let (tracked, _) = apply(&doc, vec![paragraph_format(&doc, 0, full_layout())], true);
    let review = |verb: DocxOperation| apply(&tracked, vec![verb], false).0;
    let rejected = review(DocxOperation::RejectChanges {
        scope: None,
        by_author: None,
    });
    assert_eq!(rejected.descriptor().paragraphs[0].layout, before);
    assert_eq!(rejected.descriptor().structure.tracked_change_count, 0);
    let accepted = review(DocxOperation::AcceptChanges {
        scope: None,
        by_author: None,
    });
    let layout = accepted.descriptor().paragraphs[0].layout;
    assert_eq!(layout.indent.unwrap().left_twips, Some(720));
    assert_eq!(layout.page_break_before, Some(true));
    assert_eq!(accepted.descriptor().structure.tracked_change_count, 0);
}

#[test]
fn out_of_bounds_layout_writes_nothing_and_names_the_bound() {
    let doc = document(&[("Bounded", None)]);
    let format = DocxParagraphFormat {
        spacing: Some(DocxSpacing {
            line: Some(DocxLineSpacing::Multiple { lines_x100: 1200 }),
            ..DocxSpacing::default()
        }),
        ..DocxParagraphFormat::default()
    };
    let error = doc
        .apply(&DocxTransaction {
            base_revision: Some(doc.revision().clone()),
            author: None,
            date: None,
            track_changes: false,
            edits: vec![paragraph_format(&doc, 0, format)],
        })
        .unwrap_err();
    assert!(
        error.contains("spacing.line.lines_x100 must be 50 to 1000"),
        "{error}"
    );
}

/// The read model is the paragraph's own `w:pPr`: a run's or the mark's
/// character spacing, a change record's old values and a value another
/// attribute overrides are not its layout.
#[test]
fn layout_reads_only_the_paragraphs_own_properties() {
    let doc = bare(concat!(
        r#"<w:p><w:pPr><w:pPrChange w:id="1" w:author="A"><w:pPr><w:keepNext/><w:ind w:left="99"/></w:pPr></w:pPrChange><w:rPr><w:spacing w:val="40"/></w:rPr></w:pPr><w:r><w:rPr><w:spacing w:val="20"/></w:rPr><w:t>character spacing only</w:t></w:r></w:p>"#,
        r#"<w:p><w:pPr><w:ind w:start="360" w:end="180" w:firstLine="100" w:hanging="200"/><w:spacing w:before="120" w:beforeLines="100" w:after="80" w:afterAutospacing="1"/><w:keepNext w:val="false"/></w:pPr><w:r><w:t>overrides</w:t></w:r></w:p>"#,
        r#"<w:p><w:pPr><w:ind w:leftChars="200" w:left="400"/><w:spacing w:line="300" w:lineRule="exact"/><w:keepLines></w:keepLines></w:pPr><w:r><w:t>units</w:t></w:r></w:p>"#,
    ));
    let paragraphs = &doc.descriptor().paragraphs;
    assert_eq!(paragraphs[0].layout, DocxParagraphLayout::default());
    assert_eq!(
        paragraphs[1].layout,
        DocxParagraphLayout {
            indent: Some(DocxIndent {
                left_twips: Some(360),
                right_twips: Some(180),
                first_line_twips: Some(-200),
            }),
            spacing: None,
            keep_with_next: Some(false),
            ..DocxParagraphLayout::default()
        }
    );
    assert_eq!(
        paragraphs[2].layout,
        DocxParagraphLayout {
            indent: None,
            spacing: Some(DocxSpacing {
                line: Some(DocxLineSpacing::Exact { twips: 300 }),
                ..DocxSpacing::default()
            }),
            keep_lines: Some(true),
            ..DocxParagraphLayout::default()
        }
    );
    // An empty layout spends no bytes in the JSON.
    let json = serde_json::to_value(&paragraphs[0]).unwrap();
    assert!(json.get("layout").is_none(), "{json}");
    let json = serde_json::to_value(&paragraphs[2]).unwrap();
    assert_eq!(
        json["layout"],
        serde_json::json!({ "spacing": { "line": { "kind": "exact", "twips": 300 } }, "keep_lines": true })
    );
}

/// The wire spelling an agent sends, and a misspelt field refused rather
/// than dropped.
#[test]
fn layout_fields_parse_from_the_wire_and_refuse_unknown_names() {
    let format: DocxParagraphFormat = serde_json::from_value(serde_json::json!({
        "indent": { "left_twips": 720, "first_line_twips": -360 },
        "spacing": { "after_twips": 0, "line": { "kind": "at_least", "twips": 280 } },
        "keep_with_next": true
    }))
    .unwrap();
    assert_eq!(
        format.spacing.unwrap().line,
        Some(DocxLineSpacing::AtLeast { twips: 280 })
    );
    for wrong in [
        serde_json::json!({ "indent": { "left": 720 } }),
        serde_json::json!({ "spacing": { "line": { "kind": "multiple", "lines": 150 } } }),
        serde_json::json!({ "spacing": { "line": { "kind": "double" } } }),
    ] {
        assert!(
            serde_json::from_value::<DocxParagraphFormat>(wrong.clone()).is_err(),
            "{wrong}"
        );
    }
}

/// The receipt's own check: a paragraph that does not carry the layout it
/// was asked for fails the step, whatever the writer did.
#[test]
fn the_receipt_check_fails_a_paragraph_without_the_requested_layout() {
    let doc = document(&[("Checked layout", None)]);
    let (edited, _) = apply(&doc, vec![paragraph_format(&doc, 0, full_layout())], false);
    let expect = Expect::ParagraphFormat {
        part: "word/document.xml".into(),
        part_ordinal: 0,
        format: full_layout(),
        full_text: "Checked layout".into(),
    };
    let (passed, _, detail) = check(&expect, edited.descriptor(), &edited.package());
    assert!(passed, "{detail}");
    let (passed, _, detail) = check(&expect, doc.descriptor(), &doc.package());
    assert!(
        !passed,
        "the unformatted paragraph carried the layout: {detail}"
    );
    assert!(detail.contains("layout"), "{detail}");
}

fn list_level(list: Option<DocxListKind>, level: u8) -> DocxParagraphFormat {
    DocxParagraphFormat {
        list,
        list_level: Some(level),
        ..DocxParagraphFormat::default()
    }
}

/// `(level, label text)` of every paragraph, in order.
fn labels(doc: &DocxDocument) -> Vec<Option<(usize, String)>> {
    doc.descriptor()
        .paragraphs
        .iter()
        .map(|paragraph| {
            let label = paragraph.list_label.as_ref()?;
            Some((label.level, label.text.clone()?))
        })
        .collect()
}

fn refusal(doc: &DocxDocument, edits: Vec<DocxOperation>) -> String {
    doc.apply(&DocxTransaction {
        base_revision: Some(doc.revision().clone()),
        author: Some("Formatter".into()),
        date: None,
        track_changes: false,
        edits,
    })
    .map(drop)
    .expect_err("the edit was refused")
}

#[test]
fn a_new_list_with_a_level_defines_nine_and_items_take_each_levels_label() {
    let doc = document(&[
        ("top", None),
        ("nested", None),
        ("deeper", None),
        ("back", None),
    ]);
    let bullets = |doc: &DocxDocument, ordinal, level| {
        paragraph_format(doc, ordinal, list_level(Some(DocxListKind::Bullet), level))
    };
    let (first, _) = apply(&doc, vec![bullets(&doc, 0, 0)], false);
    let numbering = first
        .package()
        .unwrap()
        .xml("word/numbering.xml")
        .unwrap()
        .to_string();
    let created = &numbering[numbering.rfind("<w:abstractNum ").unwrap()..];
    assert_eq!(created.matches("<w:lvl ").count(), 9, "{created}");
    let (second, _) = apply(&first, vec![bullets(&first, 1, 1)], false);
    let (third, _) = apply(&second, vec![bullets(&second, 2, 2)], false);
    let (fourth, _) = apply(&third, vec![bullets(&third, 3, 0)], false);
    assert_eq!(
        labels(&fourth),
        [
            Some((0, "•".to_string())),
            Some((1, "o".to_string())),
            Some((2, "▪".to_string())),
            Some((0, "•".to_string())),
        ]
    );
    let ids: Vec<_> = fourth
        .descriptor()
        .paragraphs
        .iter()
        .map(|paragraph| paragraph.numbering_id.clone())
        .collect();
    assert!(ids.iter().all(|id| id == &ids[0]), "{ids:?}");

    // Numbers count per level and restart below a higher level.
    let doc = document(&[
        ("one", None),
        ("one a", None),
        ("one b", None),
        ("two", None),
        ("two a", None),
    ]);
    let mut current = doc;
    for (ordinal, level) in [(0, 0), (1, 1), (2, 1), (3, 0), (4, 1)] {
        let edit = paragraph_format(
            &current,
            ordinal,
            list_level(Some(DocxListKind::Numbered), level),
        );
        current = apply(&current, vec![edit], false).0;
    }
    assert_eq!(
        labels(&current),
        ["1.", "a.", "b.", "2.", "a."]
            .iter()
            .zip([0, 1, 1, 0, 1])
            .map(|(text, level)| Some((level, text.to_string())))
            .collect::<Vec<_>>()
    );
    // A level alone moves an item within its own list, and back.
    let (moved, _) = apply(
        &current,
        vec![paragraph_format(&current, 2, list_level(None, 2))],
        false,
    );
    assert_eq!(labels(&moved)[2], Some((2, "i.".to_string())));
    assert_eq!(labels(&moved)[4], Some((1, "a.".to_string())));
    let (back, _) = apply(
        &moved,
        vec![paragraph_format(&moved, 2, list_level(None, 1))],
        false,
    );
    assert_eq!(labels(&back), labels(&current));
}

#[test]
fn a_list_without_a_level_still_defines_one_and_refuses_a_deeper_level() {
    let doc = document(&[("item", None), ("next", None)]);
    let (listed, _) = apply(
        &doc,
        vec![paragraph_format(&doc, 0, list(DocxListKind::Bullet))],
        false,
    );
    let numbering = listed
        .package()
        .unwrap()
        .xml("word/numbering.xml")
        .unwrap()
        .to_string();
    let created = &numbering[numbering.rfind("<w:abstractNum ").unwrap()..];
    assert_eq!(created.matches("<w:lvl ").count(), 1, "{created}");
    // The next item joins that list, whose definition has no level 1.
    let refused = refusal(
        &listed,
        vec![paragraph_format(
            &listed,
            1,
            list_level(Some(DocxListKind::Bullet), 1),
        )],
    );
    assert!(
        refused.contains("does not define list_level 1"),
        "{refused}"
    );
    assert!(refused.contains("list_level 0 only"), "{refused}");
    let refused = refusal(
        &listed,
        vec![paragraph_format(&listed, 0, list_level(None, 1))],
    );
    assert!(
        refused.contains("does not define list_level 1"),
        "{refused}"
    );
    // Level 0 is defined, so it is accepted.
    apply(
        &listed,
        vec![paragraph_format(&listed, 0, list_level(None, 0))],
        false,
    );
}

#[test]
fn a_level_needs_a_list_and_is_refused_before_anything_is_written() {
    let doc = document(&[("plain", None)]);
    let refused = refusal(&doc, vec![paragraph_format(&doc, 0, list_level(None, 1))]);
    assert!(refused.contains("list_level needs a list"), "{refused}");
    let refused = refusal(
        &doc,
        vec![paragraph_format(
            &doc,
            0,
            list_level(Some(DocxListKind::None), 0),
        )],
    );
    assert!(refused.contains("list none"), "{refused}");
    let refused = refusal(
        &doc,
        vec![paragraph_format(
            &doc,
            0,
            list_level(Some(DocxListKind::Bullet), 9),
        )],
    );
    assert!(refused.contains("list_level must be 0 to 8"), "{refused}");
}

fn scripts_lists() -> DocxDocument {
    let path = std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("fixtures/docx/scripts-lists.docx");
    DocxDocument::open(std::fs::read(path).unwrap()).unwrap()
}

fn ordinal_of(doc: &DocxDocument, text: &str) -> usize {
    doc.descriptor()
        .paragraphs
        .iter()
        .position(|paragraph| paragraph.text == text)
        .unwrap()
}

#[test]
fn an_imported_lists_levels_change_and_the_other_counters_hold() {
    let doc = scripts_lists();
    let items = [
        "Plan the audit",
        "Collect statements",
        "Bank statements",
        "Broker statements",
        "Reconcile balances",
        "Report findings",
    ];
    let read = |doc: &DocxDocument| -> Vec<Option<(usize, String)>> {
        let all = labels(doc);
        items
            .iter()
            .map(|text| all[ordinal_of(doc, text)].clone())
            .collect()
    };
    let broker = ordinal_of(&doc, "Broker statements");
    let (raised, _) = apply(
        &doc,
        vec![paragraph_format(&doc, broker, list_level(None, 1))],
        false,
    );
    assert_eq!(
        read(&raised),
        [
            (0, "1."),
            (1, "a)"),
            (2, "i."),
            (1, "b)"),
            (1, "c)"),
            (0, "2.")
        ]
        .map(|(level, text)| Some((level, text.to_string())))
    );
    let collect = ordinal_of(&doc, "Collect statements");
    let (lowered, _) = apply(
        &doc,
        vec![paragraph_format(&doc, collect, list_level(None, 2))],
        false,
    );
    assert_eq!(
        read(&lowered),
        [
            (0, "1."),
            (2, "i."),
            (2, "ii."),
            (2, "iii."),
            (1, "a)"),
            (0, "2.")
        ]
        .map(|(level, text)| Some((level, text.to_string())))
    );
    // The other lists keep their labels.
    let others = [
        "Ordinal first",
        "Ordinal second",
        "Cardinal one",
        "Chicago second",
    ];
    for text in others {
        assert_eq!(
            labels(&raised)[ordinal_of(&raised, text)],
            labels(&doc)[ordinal_of(&doc, text)],
            "{text}"
        );
    }
    // The three-level list has no level 3; the single-level lists no level 1.
    let refused = refusal(
        &doc,
        vec![paragraph_format(&doc, broker, list_level(None, 3))],
    );
    assert!(
        refused
            .contains("list 20 does not define list_level 3: it defines list_level 0, 1, 2 only"),
        "{refused}"
    );
    let ordinal = ordinal_of(&doc, "Ordinal second");
    let refused = refusal(
        &doc,
        vec![paragraph_format(&doc, ordinal, list_level(None, 1))],
    );
    assert!(
        refused.contains("list 21 does not define list_level 1: it defines list_level 0 only"),
        "{refused}"
    );
}

#[test]
fn a_tracked_level_change_is_reviewed_back_or_kept() {
    let doc = scripts_lists();
    let broker = ordinal_of(&doc, "Broker statements");
    let (tracked, receipt) = apply(
        &doc,
        vec![paragraph_format(&doc, broker, list_level(None, 1))],
        true,
    );
    assert!(receipt.steps.iter().all(|step| step.tracked));
    assert_eq!(tracked.descriptor().structure.tracked_change_count, 1);
    assert_eq!(labels(&tracked)[broker], Some((1, "b)".to_string())));
    let review = |verb: DocxOperation| apply(&tracked, vec![verb], false).0;
    let rejected = review(DocxOperation::RejectChanges {
        scope: None,
        by_author: None,
    });
    assert_eq!(labels(&rejected), labels(&doc));
    assert_eq!(rejected.descriptor().structure.tracked_change_count, 0);
    let accepted = review(DocxOperation::AcceptChanges {
        scope: None,
        by_author: None,
    });
    assert_eq!(labels(&accepted), labels(&tracked));
    assert_eq!(accepted.descriptor().structure.tracked_change_count, 0);
}

/// The receipt's own check reads the level back: a paragraph at another
/// level, or in no list, fails the step.
#[test]
fn the_receipt_check_fails_a_paragraph_at_another_level() {
    let doc = scripts_lists();
    let broker = ordinal_of(&doc, "Broker statements");
    let (raised, _) = apply(
        &doc,
        vec![paragraph_format(&doc, broker, list_level(None, 1))],
        false,
    );
    let expect = |ordinal| Expect::ParagraphFormat {
        part: "word/document.xml".into(),
        part_ordinal: ordinal,
        format: list_level(None, 1),
        full_text: doc.descriptor().paragraphs[ordinal].text.clone(),
    };
    let (passed, _, detail) = check(&expect(broker), raised.descriptor(), &raised.package());
    assert!(passed, "{detail}");
    let (passed, _, detail) = check(&expect(broker), doc.descriptor(), &doc.package());
    assert!(!passed, "a level-2 item carried level 1: {detail}");
    assert!(detail.contains("at level Some(2)"), "{detail}");
    let title = ordinal_of(&doc, "GlassDocx scripts and lists");
    let (passed, _, detail) = check(&expect(title), doc.descriptor(), &doc.package());
    assert!(!passed, "a paragraph in no list carried a level: {detail}");
}
