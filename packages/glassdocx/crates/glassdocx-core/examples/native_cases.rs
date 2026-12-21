//! Generate current-engine outputs for independent Word round-trip verification.
use glassdocx_core::*;
use std::{
    fs::{self, OpenOptions},
    io::Write,
    path::Path,
};

fn apply(
    document: DocxDocument,
    edits: Vec<DocxOperation>,
    tracked: bool,
    author: &str,
) -> Result<DocxDocument, String> {
    let transaction = DocxTransaction {
        base_revision: Some(document.revision().clone()),
        track_changes: tracked,
        author: Some(author.into()),
        date: Some("2026-09-18T12:00:00Z".into()),
        edits,
    };
    let (output, receipt) = document.apply(&transaction)?;
    if !receipt.verification.passed {
        return Err("Native fixture failed semantic verification".into());
    }
    verify_transaction(
        document.source_bytes().to_vec(),
        &transaction,
        output.source_bytes(),
    )
    .map_err(|e| e.to_string())?;
    Ok(output)
}
fn save(directory: &Path, name: &str, document: &DocxDocument) -> Result<(), String> {
    let path = directory.join(name);
    OpenOptions::new()
        .create_new(true)
        .write(true)
        .open(&path)
        .map_err(|e| e.to_string())?
        .write_all(document.source_bytes())
        .map_err(|e| e.to_string())?;
    println!("{} {}", name, document.revision().content_hash);
    Ok(())
}
fn create(text: &str) -> Result<DocxDocument, String> {
    DocxDocument::create(&DocxCreateSpec {
        paragraphs: vec![DocxNewParagraph {
            text: text.into(),
            style: None,
        }],
        ..Default::default()
    })
}

/// A deterministic original PNG test pattern; `blue` tells two apart. It is
/// not a claim that the engine creates business chart data.
fn test_pattern(blue: u8) -> Result<Vec<u8>, String> {
    let pixels = image::RgbImage::from_fn(120, 60, |x, y| {
        image::Rgb([if x < 60 { 48 } else { 140 }, (y * 3) as u8, blue])
    });
    let mut encoded = std::io::Cursor::new(Vec::new());
    pixels
        .write_to(&mut encoded, image::ImageFormat::Png)
        .map_err(|e| e.to_string())?;
    Ok(encoded.into_inner())
}

fn header_and_images() -> Result<DocxDocument, String> {
    // Authored through the public core API.
    let chart = DocxImageSpec {
        bytes: test_pattern(180)?,
        format: DocxImageFormat::Png,
        width_twips: 8640,
        height_twips: 4320,
        alt_text: "Native body chart test pattern".into(),
    };
    let mut logo = chart.clone();
    logo.width_twips = 1440;
    logo.height_twips = 720;
    logo.alt_text = "Native first-page logo test pattern".into();
    DocxDocument::create(&DocxCreateSpec {
        title: Some("GlassDocx native image creation".into()),
        paragraphs: vec![DocxNewParagraph {
            text: "Native chart follows this paragraph.".into(),
            style: None,
        }],
        body_images: vec![DocxBodyImage {
            after_paragraph: 0,
            image: chart,
        }],
        first_page_header: Some(DocxFirstPageHeader {
            text: Some("First-page header test".into()),
            image: Some(logo),
        }),
        ..Default::default()
    })
}

/// A new document: a `Title` paragraph, then one Normal paragraph per text.
fn document(title: &str, texts: &[&str]) -> Result<DocxDocument, String> {
    DocxDocument::create(&DocxCreateSpec {
        title: Some(title.into()),
        paragraphs: texts
            .iter()
            .map(|text| DocxNewParagraph {
                text: (*text).into(),
                style: None,
            })
            .collect(),
        ..Default::default()
    })
}

/// Apply one edit to the paragraph reading exactly `text`, resolving its
/// anchor against the document it edits, as a user working step by step
/// would. One transaction never targets a paragraph twice.
fn edit(
    document: DocxDocument,
    text: &str,
    tracked: bool,
    author: &str,
    op: impl FnOnce(DocxAnchor) -> DocxOperation,
) -> Result<DocxDocument, String> {
    let anchor = document
        .descriptor()
        .paragraphs
        .iter()
        .find(|p| p.text == text)
        .ok_or_else(|| format!("No paragraph reads {text:?}"))?
        .anchor
        .clone();
    apply(document, vec![op(anchor)], tracked, author)
}

fn select(
    anchor: DocxAnchor,
    start: usize,
    expected_text: &str,
    format: DocxRunFormat,
) -> DocxOperation {
    DocxOperation::FormatTextRange {
        anchor,
        start,
        end: start + expected_text.chars().count(),
        expected_text: expected_text.into(),
        format,
    }
}

fn paragraph_format(anchor: DocxAnchor, format: DocxParagraphFormat) -> DocxOperation {
    DocxOperation::FormatParagraph { anchor, format }
}

/// Authoring operations Word has not yet round-tripped, each through the
/// public core API. Every step passes apply verification and
/// `verify_transaction` (see `apply`); that is not a Word pass.
fn authoring_cases(directory: &Path) -> Result<(), String> {
    const QA: &str = "GlassWork QA";
    // The 2026-09-26 Word for Mac run's twelve transactions, replayed. That
    // run typed " Verified." at offset 38, inside "trip."; here it ends the
    // sentence.
    let mut doc = document(
        "GlassWork Mac authoring validation",
        &[
            "Formatting survives the Word round trip.",
            "First list item",
            "Second list item",
            "Footnote and endnote checks.",
            "GlassWork reference link",
        ],
    )?;
    let formatting = "Formatting survives the Word round trip.";
    let bold_underline = DocxRunFormat {
        bold: Some(true),
        underline: Some(true),
        ..Default::default()
    };
    doc = edit(doc, formatting, false, QA, |a| {
        select(a, 0, "Formatting", bold_underline)
    })?;
    doc = edit(doc, "GlassWork Mac authoring validation", false, QA, |a| {
        let format = DocxParagraphFormat {
            style: Some("Heading1".into()),
            alignment: Some(DocxAlignment::Center),
            ..Default::default()
        };
        paragraph_format(a, format)
    })?;
    for item in ["First list item", "Second list item"] {
        doc = edit(doc, item, false, QA, |a| {
            let format = DocxParagraphFormat {
                list: Some(DocxListKind::Numbered),
                ..Default::default()
            };
            paragraph_format(a, format)
        })?;
    }
    let notes = "Footnote and endnote checks.";
    for (kind, offset, text) in [
        (DocxNoteKind::Footnote, 8, "This is the native footnote."),
        (DocxNoteKind::Endnote, 20, "This is the native endnote."),
    ] {
        doc = edit(doc, notes, false, QA, |anchor| DocxOperation::InsertNote {
            kind,
            anchor,
            offset,
            text: text.into(),
        })?;
    }
    doc = edit(doc, "GlassWork reference link", false, QA, |anchor| {
        DocxOperation::InsertHyperlink {
            anchor,
            start: 0,
            end: 9,
            expected_text: "GlassWork".into(),
            url: "https://glasswork.app".into(),
        }
    })?;
    for (kind, text, page_number, alignment) in [
        (
            DocxHeaderFooterKind::Header,
            "GlassWork native validation",
            false,
            None,
        ),
        (
            DocxHeaderFooterKind::Footer,
            "Page ",
            true,
            Some(DocxAlignment::Center),
        ),
    ] {
        let op = DocxOperation::SetHeaderFooter {
            kind,
            text: text.into(),
            page_number,
            alignment,
            variant: Default::default(),
            section: None,
            lines: Vec::new(),
            page_count: false,
        };
        doc = apply(doc, vec![op], false, QA)?;
    }
    let landscape = DocxPageSetup {
        orientation: Some(DocxOrientation::Landscape),
        margins: Some(DocxPageMargins {
            top_twips: 720,
            right_twips: 1080,
            bottom_twips: 720,
            left_twips: 1080,
        }),
        ..Default::default()
    };
    doc = apply(
        doc,
        vec![DocxOperation::SetPageSetup {
            setup: landscape.clone(),
            section: None,
        }],
        false,
        QA,
    )?;
    let picture = DocxImageSpec {
        bytes: test_pattern(180)?,
        format: DocxImageFormat::Png,
        width_twips: 1440,
        height_twips: 720,
        alt_text: "Native QA picture".into(),
    };
    doc = apply(
        doc,
        vec![DocxOperation::InsertImage {
            after: None,
            before: None,
            image: picture.clone(),
        }],
        false,
        QA,
    )?;
    doc = edit(doc, formatting, true, QA, |anchor| {
        DocxOperation::InsertText {
            anchor,
            offset: formatting.chars().count(),
            text: " Verified.".into(),
            after_objects: None,
        }
    })?;
    save(directory, "authoring-exercised.docx", &doc)?;

    // Enter and Backspace at the start, plain and then tracked.
    let mut doc = document(
        "GlassDocx split and join",
        &[
            "Untracked split: this half stays. This half moves down.",
            "Untracked join: this line ",
            "takes the next one.",
            "Tracked split: this half stays. This half moves down.",
            "Tracked join: this line ",
            "takes the next one too.",
        ],
    )?;
    for (text, tracked, author) in [
        (
            "Untracked split: this half stays. This half moves down.",
            false,
            "Analyst",
        ),
        (
            "Tracked split: this half stays. This half moves down.",
            true,
            "Reviewer",
        ),
    ] {
        // ASCII text: the byte offset is the scalar offset.
        let offset = text.find("This half").ok_or("no split point")?;
        doc = edit(doc, text, tracked, author, |anchor| {
            DocxOperation::SplitParagraph { anchor, offset }
        })?;
    }
    for (text, tracked, author) in [
        ("takes the next one.", false, "Analyst"),
        ("takes the next one too.", true, "Reviewer"),
    ] {
        doc = edit(doc, text, tracked, author, |anchor| {
            DocxOperation::JoinParagraph { anchor }
        })?;
    }
    save(directory, "authoring-split-join.docx", &doc)?;

    // Plain italic, strike and bullets by Analyst; tracked bold and
    // alignment by Reviewer, then all of Reviewer's changes accepted or
    // rejected.
    let mut doc = document(
        "GlassDocx formatting review",
        &[
            "Italic words and struck words, nothing else.",
            "Bold by review, tracked.",
            "Centered by review, tracked.",
            "First bullet",
            "Second bullet",
        ],
    )?;
    let plain = "Italic words and struck words, nothing else.";
    doc = edit(doc, plain, false, "Analyst", |a| {
        let italic = DocxRunFormat {
            italic: Some(true),
            ..Default::default()
        };
        select(a, 0, "Italic words", italic)
    })?;
    doc = edit(doc, plain, false, "Analyst", |a| {
        let strike = DocxRunFormat {
            strike: Some(true),
            ..Default::default()
        };
        select(a, 17, "struck words", strike)
    })?;
    for item in ["First bullet", "Second bullet"] {
        doc = edit(doc, item, false, "Analyst", |a| {
            let format = DocxParagraphFormat {
                list: Some(DocxListKind::Bullet),
                ..Default::default()
            };
            paragraph_format(a, format)
        })?;
    }
    doc = edit(doc, "Bold by review, tracked.", true, "Reviewer", |a| {
        let bold = DocxRunFormat {
            bold: Some(true),
            ..Default::default()
        };
        select(a, 0, "Bold", bold)
    })?;
    doc = edit(doc, "Centered by review, tracked.", true, "Reviewer", |a| {
        let format = DocxParagraphFormat {
            alignment: Some(DocxAlignment::Center),
            ..Default::default()
        };
        paragraph_format(a, format)
    })?;
    save(directory, "authoring-formatting-tracked.docx", &doc)?;
    let accepted = DocxOperation::AcceptChanges {
        scope: None,
        by_author: None,
    };
    let rejected = DocxOperation::RejectChanges {
        scope: None,
        by_author: None,
    };
    let copy = DocxDocument::open(doc.source_bytes().to_vec())?;
    let reviewed = apply(copy, vec![accepted], false, "Analyst")?;
    save(directory, "authoring-formatting-accepted.docx", &reviewed)?;
    let reviewed = apply(doc, vec![rejected], false, "Analyst")?;
    save(directory, "authoring-formatting-rejected.docx", &reviewed)?;

    // Letter landscape first, as the 2026-09-26 run left it, then A4
    // portrait with 2 cm margins over it.
    let doc = document(
        "GlassDocx page setup",
        &["This page is A4 portrait with 2 cm margins."],
    )?;
    let doc = apply(
        doc,
        vec![DocxOperation::SetPageSetup {
            setup: landscape,
            section: None,
        }],
        false,
        QA,
    )?;
    let a4 = DocxPageSetup {
        orientation: Some(DocxOrientation::Portrait),
        size: Some(DocxPageSize {
            width_twips: 11906,
            height_twips: 16838,
        }),
        margins: Some(DocxPageMargins {
            top_twips: 1134,
            right_twips: 1134,
            bottom_twips: 1134,
            left_twips: 1134,
        }),
    };
    let doc = apply(
        doc,
        vec![DocxOperation::SetPageSetup {
            setup: a4,
            section: None,
        }],
        false,
        QA,
    )?;
    save(directory, "authoring-page-size.docx", &doc)?;

    let doc = DocxDocument::create(&DocxCreateSpec {
        title: Some("GlassDocx picture replacement".into()),
        paragraphs: vec![DocxNewParagraph {
            text: "The picture below was replaced.".into(),
            style: None,
        }],
        body_images: vec![DocxBodyImage {
            after_paragraph: 0,
            image: DocxImageSpec {
                width_twips: 4320,
                height_twips: 2160,
                alt_text: "Original picture, replaced".into(),
                ..picture
            },
        }],
        ..Default::default()
    })?;
    let anchor = doc
        .image_placements()?
        .placements
        .into_iter()
        .find(|placement| placement.paragraph_image_only)
        .ok_or("Picture paragraph absent")?
        .anchor;
    let replacement = DocxImageSpec {
        bytes: test_pattern(40)?,
        format: DocxImageFormat::Png,
        width_twips: 2880,
        height_twips: 1440,
        alt_text: "Replacement picture test pattern".into(),
    };
    let doc = apply(
        doc,
        vec![DocxOperation::ReplaceImage {
            anchor,
            image: replacement,
            placement_index: None,
        }],
        false,
        QA,
    )?;
    save(directory, "authoring-replace-image.docx", &doc)?;

    // The second header replaces the part the first one created.
    let mut doc = document(
        "GlassDocx header replacement",
        &["The header above was set twice."],
    )?;
    for (text, page_number, alignment) in [
        ("Draft header, replaced", false, None),
        ("Final header, page ", true, Some(DocxAlignment::Right)),
    ] {
        let op = DocxOperation::SetHeaderFooter {
            kind: DocxHeaderFooterKind::Header,
            text: text.into(),
            page_number,
            alignment,
            variant: Default::default(),
            section: None,
            lines: Vec::new(),
            page_count: false,
        };
        doc = apply(doc, vec![op], false, QA)?;
    }
    save(directory, "authoring-header-replaced.docx", &doc)?;

    // Shift+Enter in the reader types "\n", which the core writes as w:br.
    let mut doc = document(
        "GlassDocx line breaks",
        &["Line one.Line two.", "Tracked line one.Tracked line two."],
    )?;
    for (text, tracked, author) in [
        ("Line one.Line two.", false, "Analyst"),
        ("Tracked line one.Tracked line two.", true, "Reviewer"),
    ] {
        let offset = text.find('.').ok_or("no break point")? + 1;
        doc = edit(doc, text, tracked, author, |anchor| {
            DocxOperation::InsertText {
                anchor,
                offset,
                text: "\n".into(),
                after_objects: None,
            }
        })?;
    }
    save(directory, "authoring-line-breaks.docx", &doc)?;

    // Font, size, colour, highlight and position (S18), one run each, and a
    // tracked size change whose previous face Word must restore on reject.
    let mut doc = document(
        "GlassDocx run formatting",
        &[
            "Georgia 14 pt red, then highlighted.",
            "H2O and E = mc2 by position.",
            "Resized by review, tracked.",
        ],
    )?;
    let faces = [
        (
            "Georgia 14 pt red, then highlighted.",
            0,
            "Georgia 14 pt red",
            DocxRunFormat {
                font_family: Some("Georgia".into()),
                font_size_half_points: Some(28),
                color: Some("FF0000".into()),
                ..Default::default()
            },
        ),
        (
            "Georgia 14 pt red, then highlighted.",
            24,
            "highlighted",
            DocxRunFormat {
                highlight: Some(DocxHighlight::Yellow),
                ..Default::default()
            },
        ),
        (
            "H2O and E = mc2 by position.",
            1,
            "2",
            DocxRunFormat {
                vertical_align: Some(DocxVerticalAlign::Subscript),
                ..Default::default()
            },
        ),
        (
            "H2O and E = mc2 by position.",
            14,
            "2",
            DocxRunFormat {
                vertical_align: Some(DocxVerticalAlign::Superscript),
                ..Default::default()
            },
        ),
    ];
    for (text, start, selected, format) in faces {
        doc = edit(doc, text, false, "Analyst", |a| {
            select(a, start, selected, format)
        })?;
    }
    doc = edit(doc, "Resized by review, tracked.", true, "Reviewer", |a| {
        let size = DocxRunFormat {
            font_size_half_points: Some(36),
            ..Default::default()
        };
        select(a, 0, "Resized", size)
    })?;
    save(directory, "authoring-run-formatting.docx", &doc)?;

    // Indents, spacing, line rules and pagination (S19), one paragraph each,
    // and a tracked indent whose previous layout Word must restore on
    // reject.
    let mut doc = document(
        "GlassDocx paragraph layout",
        &[
            "Indented half an inch left and right, with a hanging first line.",
            "Twelve points before, six after, 1.5 lines.",
            "Exactly 18 pt lines.",
            "At least 14 pt lines, kept with the next paragraph.",
            "Starts a new page and keeps its lines together.",
            "Indented by review, tracked.",
        ],
    )?;
    let layouts = [
        (
            "Indented half an inch left and right, with a hanging first line.",
            DocxParagraphFormat {
                indent: Some(DocxIndent {
                    left_twips: Some(720),
                    right_twips: Some(720),
                    first_line_twips: Some(-360),
                }),
                ..Default::default()
            },
        ),
        (
            "Twelve points before, six after, 1.5 lines.",
            DocxParagraphFormat {
                spacing: Some(DocxSpacing {
                    before_twips: Some(240),
                    after_twips: Some(120),
                    line: Some(DocxLineSpacing::Multiple { lines_x100: 150 }),
                }),
                ..Default::default()
            },
        ),
        (
            "Exactly 18 pt lines.",
            DocxParagraphFormat {
                spacing: Some(DocxSpacing {
                    line: Some(DocxLineSpacing::Exact { twips: 360 }),
                    ..Default::default()
                }),
                ..Default::default()
            },
        ),
        (
            "At least 14 pt lines, kept with the next paragraph.",
            DocxParagraphFormat {
                spacing: Some(DocxSpacing {
                    line: Some(DocxLineSpacing::AtLeast { twips: 280 }),
                    ..Default::default()
                }),
                keep_with_next: Some(true),
                ..Default::default()
            },
        ),
        (
            "Starts a new page and keeps its lines together.",
            DocxParagraphFormat {
                keep_lines: Some(true),
                page_break_before: Some(true),
                ..Default::default()
            },
        ),
    ];
    for (text, format) in layouts {
        doc = edit(doc, text, false, "Analyst", |a| paragraph_format(a, format))?;
    }
    doc = edit(doc, "Indented by review, tracked.", true, "Reviewer", |a| {
        let indent = DocxParagraphFormat {
            indent: Some(DocxIndent {
                left_twips: Some(1440),
                ..Default::default()
            }),
            ..Default::default()
        };
        paragraph_format(a, indent)
    })?;
    save(directory, "authoring-paragraph-layout.docx", &doc)?;

    // Nine-level lists (S20): bullets and numbers started with a level, items
    // at levels 0 to 2 and back, a tracked level change whose previous level
    // Word must restore on reject, and an item with an indent of its own
    // moved a level (the direct indent still places it).
    const OWN_INDENT: &str = "Bullet with its own two-inch indent, moved in";
    let items = [
        ("Bullet at the top level", DocxListKind::Bullet, 0),
        ("Bullet one level in", DocxListKind::Bullet, 1),
        ("Bullet two levels in", DocxListKind::Bullet, 2),
        ("Bullet back at the top", DocxListKind::Bullet, 0),
        (OWN_INDENT, DocxListKind::Bullet, 0),
        ("Numbered one", DocxListKind::Numbered, 0),
        ("Numbered one a", DocxListKind::Numbered, 1),
        (
            "Numbered one b, moved in by review",
            DocxListKind::Numbered,
            1,
        ),
        ("Numbered two", DocxListKind::Numbered, 0),
        ("Numbered two a", DocxListKind::Numbered, 1),
    ];
    let mut texts: Vec<&str> = items.iter().map(|(text, ..)| *text).collect();
    texts.insert(5, "Plain paragraph between the lists.");
    let mut doc = document("GlassDocx list levels", &texts)?;
    for (text, kind, level) in items {
        doc = edit(doc, text, false, "Analyst", |a| {
            paragraph_format(
                a,
                DocxParagraphFormat {
                    list: Some(kind),
                    list_level: Some(level),
                    ..Default::default()
                },
            )
        })?;
    }
    doc = edit(
        doc,
        "Numbered one b, moved in by review",
        true,
        "Reviewer",
        |a| {
            let deeper = DocxParagraphFormat {
                list_level: Some(2),
                ..Default::default()
            };
            paragraph_format(a, deeper)
        },
    )?;
    doc = edit(doc, OWN_INDENT, false, "Analyst", |a| {
        let own = DocxParagraphFormat {
            indent: Some(DocxIndent {
                left_twips: Some(2880),
                first_line_twips: Some(-360),
                ..Default::default()
            }),
            ..Default::default()
        };
        paragraph_format(a, own)
    })?;
    doc = edit(doc, OWN_INDENT, false, "Analyst", |a| {
        let deeper = DocxParagraphFormat {
            list_level: Some(1),
            ..Default::default()
        };
        paragraph_format(a, deeper)
    })?;
    save(directory, "authoring-list-levels.docx", &doc)?;

    // Table rows (S22): a row inserted below another, header rows and grid
    // widths set directly, then a row inserted and a row deleted with Track
    // Changes on, each in Word's own shape.
    let doc = document(
        "GlassDocx table rows",
        &["The table below was edited row by row."],
    )?;
    let mut doc = apply(
        doc,
        vec![DocxOperation::InsertTable {
            after: None,
            table: DocxTableSpec {
                rows: vec![
                    vec!["Metric".into(), "2025".into(), "2026".into()],
                    vec!["Revenue".into(), "100".into(), "112".into()],
                    vec!["Costs".into(), "60".into(), "65".into()],
                    vec!["Gross margin".into(), "45%".into(), "47%".into()],
                ],
                header_rows: 0,
                column_widths_twips: Some(vec![3600, 1800, 1800]),
            },
        }],
        false,
        "Analyst",
    )?;
    let table_edit =
        |action: DocxTableAction| move |anchor| DocxOperation::EditTable { anchor, action };
    doc = edit(
        doc,
        "Revenue",
        false,
        "Analyst",
        table_edit(DocxTableAction::InsertRows {
            position: DocxRowPosition::Below,
            count: 1,
        }),
    )?;
    doc = edit(
        doc,
        "Metric",
        false,
        "Analyst",
        table_edit(DocxTableAction::SetHeaderRows { count: 1 }),
    )?;
    doc = edit(
        doc,
        "Metric",
        false,
        "Analyst",
        table_edit(DocxTableAction::SetColumnWidths {
            widths_twips: vec![2880, 2160, 2160],
        }),
    )?;
    doc = edit(
        doc,
        "Gross margin",
        true,
        "Reviewer",
        table_edit(DocxTableAction::InsertRows {
            position: DocxRowPosition::Above,
            count: 1,
        }),
    )?;
    doc = edit(
        doc,
        "Costs",
        true,
        "Reviewer",
        table_edit(DocxTableAction::DeleteRows { count: 1 }),
    )?;
    save(directory, "authoring-table-rows.docx", &doc)?;

    // Table columns and merges (S23), untracked: a column inserted and one
    // deleted, a rectangle merged across and down, a merge split again.
    let doc = document(
        "GlassDocx table columns and merges",
        &["The table below was edited column by column."],
    )?;
    let mut doc = apply(
        doc,
        vec![DocxOperation::InsertTable {
            after: None,
            table: DocxTableSpec {
                rows: vec![
                    vec!["Metric".into(), "2025".into(), "2026".into()],
                    vec!["Revenue".into(), "100".into(), "112".into()],
                    vec!["Costs".into(), "60".into(), "65".into()],
                    vec!["Gross margin".into(), "45%".into(), "47%".into()],
                ],
                header_rows: 1,
                column_widths_twips: Some(vec![3600, 1800, 1800]),
            },
        }],
        false,
        "Analyst",
    )?;
    doc = edit(
        doc,
        "2026",
        false,
        "Analyst",
        table_edit(DocxTableAction::InsertColumn {
            position: DocxColumnPosition::Right,
        }),
    )?;
    doc = edit(
        doc,
        "2025",
        false,
        "Analyst",
        table_edit(DocxTableAction::DeleteColumn {}),
    )?;
    doc = edit(
        doc,
        "Revenue",
        false,
        "Analyst",
        table_edit(DocxTableAction::MergeCells {
            rows: 2,
            columns: 1,
        }),
    )?;
    doc = edit(
        doc,
        "47%",
        false,
        "Analyst",
        table_edit(DocxTableAction::MergeCells {
            rows: 1,
            columns: 2,
        }),
    )?;
    doc = edit(
        doc,
        "Metric",
        false,
        "Analyst",
        table_edit(DocxTableAction::MergeCells {
            rows: 1,
            columns: 2,
        }),
    )?;
    doc = edit(
        doc,
        "Metric",
        false,
        "Analyst",
        table_edit(DocxTableAction::SplitCell {}),
    )?;
    save(directory, "authoring-table-columns.docx", &doc)?;

    // Pictures by placement (S24a): the corpus drawings resized, described
    // and moved in place, then the floating one beside text swapped inside
    // its frame. One transaction each: every step re-reads the placements.
    let mut doc = DocxDocument::open(include_bytes!("../fixtures/docx/drawings.docx").to_vec())?;
    let size = |width_twips, height_twips| DocxImageSizeTwips {
        width_twips,
        height_twips,
    };
    let offset = |horizontal_twips, vertical_twips| DocxImageOffsetTwips {
        horizontal_twips,
        vertical_twips,
    };
    for (index, size, alt_text, offset) in [
        (0, Some(size(1440, 720)), Some("Red square, resized"), None),
        (1, Some(size(2160, 1080)), None, Some(offset(1440, -720))),
        (2, None, Some("Blue square, moved"), Some(offset(-360, 0))),
    ] {
        let anchor = doc.image_placements()?.placements[index].anchor.clone();
        let op = DocxOperation::SetImageProperties {
            anchor,
            placement_index: index,
            size_twips: size,
            alt_text: alt_text.map(str::to_string),
            offset_twips: offset,
        };
        doc = apply(doc, vec![op], false, QA)?;
    }
    let anchor = doc.image_placements()?.placements[1].anchor.clone();
    let swap = DocxOperation::ReplaceImage {
        anchor,
        image: DocxImageSpec {
            bytes: test_pattern(220)?,
            format: DocxImageFormat::Png,
            width_twips: 2160,
            height_twips: 1080,
            alt_text: "Replacement beside text".into(),
        },
        placement_index: Some(1),
    };
    doc = apply(doc, vec![swap], false, QA)?;
    save(directory, "authoring-image-properties.docx", &doc)?;

    // A first-page header logo swapped through the header's own
    // relationships, then resized and described in place.
    let logo = |blue, alt_text: &str| -> Result<DocxImageSpec, String> {
        Ok(DocxImageSpec {
            bytes: test_pattern(blue)?,
            format: DocxImageFormat::Png,
            width_twips: 1440,
            height_twips: 720,
            alt_text: alt_text.into(),
        })
    };
    let mut doc = DocxDocument::create(&DocxCreateSpec {
        title: Some("GlassDocx header logo".into()),
        paragraphs: vec![DocxNewParagraph {
            text: "The first-page logo was replaced, then resized.".into(),
            style: None,
        }],
        first_page_header: Some(DocxFirstPageHeader {
            text: Some("Fund name".into()),
            image: Some(logo(180, "Old logo")?),
        }),
        ..Default::default()
    })?;
    let anchor = doc.image_placements()?.placements[0].anchor.clone();
    let swap = DocxOperation::ReplaceImage {
        anchor,
        image: logo(40, "New logo")?,
        placement_index: Some(0),
    };
    doc = apply(doc, vec![swap], false, QA)?;
    // Read again: an anchor names the revision it was read from, and the
    // swap saved a new one.
    let anchor = doc.image_placements()?.placements[0].anchor.clone();
    let resize = DocxOperation::SetImageProperties {
        anchor,
        placement_index: 0,
        size_twips: Some(size(2160, 1080)),
        alt_text: Some("New logo, larger".into()),
        offset_twips: None,
    };
    doc = apply(doc, vec![resize], false, QA)?;
    save(directory, "authoring-header-logo.docx", &doc)?;

    // Replace All (S31): tracked across the corpus report, then untracked;
    // one step each, since a replace_all_text is its transaction's only edit.
    let replace = |find: &str, replace: &str| DocxOperation::ReplaceAllText {
        find: find.into(),
        replace: replace.into(),
        match_case: false,
        whole_word: false,
        scope: None,
        max_replacements: None,
    };
    let doc = DocxDocument::open(include_bytes!("../fixtures/docx/report.docx").to_vec())?;
    let doc = apply(doc, vec![replace("Numbered", "Ordered")], true, "Editor")?;
    let doc = apply(doc, vec![replace("Bulleted", "Dotted")], false, QA)?;
    save(directory, "authoring-replace-all.docx", &doc)?;
    // Both copies of a text box Word saved twice.
    let doc = DocxDocument::open(
        include_bytes!("../fixtures/docx/alternatecontent-textbox.docx").to_vec(),
    )?;
    let doc = apply(doc, vec![replace("Revenue", "Sales")], false, QA)?;
    save(directory, "authoring-replace-all-textbox.docx", &doc)?;

    // Rich headers and footers (S25a). A blank first-page header, a
    // default header, and a two-line Page X of Y footer, which leaves page
    // 1's footer blank; then an even-page header, which turns on different
    // odd and even pages for the whole document.
    let header = |kind, variant, section, text: &str, lines: &[&str], page_count| {
        DocxOperation::SetHeaderFooter {
            kind,
            text: text.into(),
            page_number: page_count,
            alignment: page_count.then_some(DocxAlignment::Center),
            variant,
            section,
            lines: lines.iter().map(|line| line.to_string()).collect(),
            page_count,
        }
    };
    use DocxHeaderFooterKind::{Footer, Header};
    use DocxHeaderFooterVariant::{Default as Plain, Even, First};
    let pages: Vec<String> = (1..=40)
        .map(|n| format!("Paragraph {n} {}", "of filler text ".repeat(10)))
        .collect();
    let pages: Vec<&str> = pages.iter().map(String::as_str).collect();
    let doc = document("GlassDocx rich headers", &pages)?;
    let doc = apply(
        doc,
        vec![
            header(Header, First, None, "", &[], false),
            header(Header, Plain, None, "Default header", &[], false),
            header(Footer, Plain, None, "", &["Confidential", "Page "], true),
        ],
        false,
        QA,
    )?;
    let doc = apply(
        doc,
        vec![header(Header, Even, None, "Even-page header", &[], false)],
        false,
        QA,
    )?;
    save(directory, "authoring-header-variants.docx", &doc)?;
    // The sections corpus: section 2 gains its own header (section 3
    // inherits it), and section 3's own footer becomes Page X of Y.
    let doc = DocxDocument::open(include_bytes!("../fixtures/docx/sections.docx").to_vec())?;
    let doc = apply(
        doc,
        vec![header(
            Header,
            Plain,
            Some(1),
            "Section two header",
            &[],
            false,
        )],
        false,
        QA,
    )?;
    let doc = apply(
        doc,
        vec![header(Footer, Plain, Some(2), "Appendix, page ", &[], true)],
        false,
        QA,
    )?;
    save(directory, "authoring-header-sections.docx", &doc)?;
    // The letterhead corpus: new lines under its logo, then a new logo.
    let doc = DocxDocument::open(include_bytes!("../fixtures/docx/letterhead.docx").to_vec())?;
    let doc = apply(
        doc,
        vec![header(
            Header,
            Plain,
            None,
            "",
            &["Acme Holdings", "Est. 1901"],
            false,
        )],
        false,
        QA,
    )?;
    let logo = DocxOperation::SetHeaderFooterImage {
        kind: Header,
        variant: Plain,
        section: None,
        image: DocxImageSpec {
            bytes: test_pattern(60)?,
            format: DocxImageFormat::Png,
            width_twips: 1440,
            height_twips: 720,
            alt_text: "Acme logo".into(),
        },
    };
    let doc = apply(doc, vec![logo], false, QA)?;
    save(directory, "authoring-header-logo-lines.docx", &doc)?;
    // What GlassWork's Header popover sends (S25b): section 2's own first
    // page, which turns on its w:titlePg, as two lines ending in Page X of Y
    // (section 3 links to it but has no different first page), then a logo
    // in the same slot, sized as the host sizes a picked file.
    let doc = DocxDocument::open(include_bytes!("../fixtures/docx/sections.docx").to_vec())?;
    let doc = apply(
        doc,
        vec![header(
            Header,
            First,
            Some(1),
            "",
            &["Board pack", "Page "],
            true,
        )],
        false,
        QA,
    )?;
    let crest = DocxOperation::SetHeaderFooterImage {
        kind: Header,
        variant: First,
        section: Some(1),
        image: DocxImageSpec::fitted(test_pattern(90)?, "Crest".into())?.within_header(),
    };
    let doc = apply(doc, vec![crest], false, QA)?;
    save(directory, "authoring-header-popover.docx", &doc)?;
    breaks_cases(directory)
}

/// Layout > Breaks: a page break and a column break inside paragraphs, a
/// next-page section break whose section alone turns landscape, a
/// continuous one inside it; a tracked page break; and an odd-page section
/// break inside the sections corpus's first section, whose headers both
/// halves draw.
fn breaks_cases(directory: &Path) -> Result<(), String> {
    const QA: &str = "GlassWork QA";
    let at = |kind: DocxBreakKind, offset: usize| {
        move |anchor: DocxAnchor| DocxOperation::InsertBreak {
            anchor,
            offset,
            kind,
        }
    };
    let doc = document(
        "GlassDocx breaks",
        &[
            "Page one ends here. Page two starts with this sentence.",
            "Left column text. Right column text.",
            "Section two is landscape.",
            "Section three follows on the same page.",
        ],
    )?;
    let doc = edit(
        doc,
        "Page one ends here. Page two starts with this sentence.",
        false,
        QA,
        at(DocxBreakKind::Page, 20),
    )?;
    let doc = edit(
        doc,
        "Left column text. Right column text.",
        false,
        QA,
        at(DocxBreakKind::Column, 18),
    )?;
    let doc = edit(
        doc,
        "Section two is landscape.",
        false,
        QA,
        at(DocxBreakKind::SectionNextPage, 0),
    )?;
    let landscape = DocxOperation::SetPageSetup {
        setup: DocxPageSetup {
            orientation: Some(DocxOrientation::Landscape),
            ..Default::default()
        },
        section: Some(1),
    };
    let doc = apply(doc, vec![landscape], false, QA)?;
    let doc = edit(
        doc,
        "Section three follows on the same page.",
        false,
        QA,
        at(DocxBreakKind::SectionContinuous, 0),
    )?;
    save(directory, "authoring-breaks.docx", &doc)?;

    let doc = document(
        "GlassDocx tracked break",
        &["Before the break. After the break."],
    )?;
    let doc = edit(
        doc,
        "Before the break. After the break.",
        true,
        "Break reviewer",
        at(DocxBreakKind::Page, 18),
    )?;
    save(directory, "authoring-break-tracked.docx", &doc)?;

    let doc = DocxDocument::open(include_bytes!("../fixtures/docx/sections.docx").to_vec())?;
    let text = doc
        .descriptor()
        .paragraphs
        .iter()
        .find(|p| p.text.starts_with("Section one, page two"))
        .ok_or("Section one's second page is absent")?
        .text
        .clone();
    let doc = edit(doc, &text, false, QA, at(DocxBreakKind::SectionOddPage, 16))?;
    save(directory, "authoring-section-break-headers.docx", &doc)?;
    fields_cases(directory)
}

/// Insert > Field: in the report corpus, a DATE whose cached result is
/// deliberately old (so a reader that recomputes it shows), a DOCPROPERTY
/// Title and a REF to the "terms" bookmark, each in a paragraph of its
/// own; and a tracked DOCPROPERTY Author field.
fn fields_cases(directory: &Path) -> Result<(), String> {
    const QA: &str = "GlassWork QA";
    let at = |offset: usize, field: DocxFieldSpec| {
        move |anchor: DocxAnchor| DocxOperation::InsertField {
            anchor,
            offset,
            field,
        }
    };
    let doc = DocxDocument::open(include_bytes!("../fixtures/docx/report.docx").to_vec())?;
    let doc = edit(
        doc,
        "Figure 1: quarterly figures",
        false,
        QA,
        at(
            27,
            DocxFieldSpec::Date {
                format: "MMMM d, yyyy".into(),
                result: "January 1, 2000".into(),
            },
        ),
    )?;
    let doc = edit(
        doc,
        "Closing paragraph on page two with bold and italic runs.",
        false,
        QA,
        at(
            0,
            DocxFieldSpec::DocProperty {
                name: DocxDocumentProperty::Title,
            },
        ),
    )?;
    let doc = edit(
        doc,
        "Image above is a one-pixel PNG part.",
        false,
        QA,
        at(
            0,
            DocxFieldSpec::Ref {
                bookmark: "terms".into(),
            },
        ),
    )?;
    save(directory, "authoring-fields.docx", &doc)?;

    let doc = DocxDocument::create(&DocxCreateSpec {
        creator: Some("Field author".into()),
        paragraphs: vec![DocxNewParagraph {
            text: "Prepared by .".into(),
            style: None,
        }],
        ..Default::default()
    })?;
    let doc = edit(
        doc,
        "Prepared by .",
        true,
        "Field reviewer",
        at(
            12,
            DocxFieldSpec::DocProperty {
                name: DocxDocumentProperty::Author,
            },
        ),
    )?;
    save(directory, "authoring-field-tracked.docx", &doc)?;
    tracked_objects_cases(directory)
}

/// Tracked pictures and a tracked table (S28), for Word to count, accept
/// and reject. Core and LibreOffice only until a Word round runs.
fn tracked_objects_cases(directory: &Path) -> Result<(), String> {
    const REVIEWER: &str = "Picture reviewer";
    let picture = |blue: u8, alt_text: &str| -> Result<DocxImageSpec, String> {
        Ok(DocxImageSpec {
            bytes: test_pattern(blue)?,
            format: DocxImageFormat::Png,
            width_twips: 2880,
            height_twips: 1440,
            alt_text: alt_text.into(),
        })
    };
    // A picture inserted after the first line, and the existing one
    // changed: two transactions, each tracked.
    let doc = DocxDocument::create(&DocxCreateSpec {
        title: Some("GlassDocx tracked pictures".into()),
        paragraphs: ["Before the pictures.", "After the pictures."]
            .map(|text| DocxNewParagraph {
                text: text.into(),
                style: None,
            })
            .to_vec(),
        body_images: vec![DocxBodyImage {
            after_paragraph: 1,
            image: picture(180, "Original picture, changed tracked")?,
        }],
        ..Default::default()
    })?;
    let inserted = picture(40, "Inserted picture, tracked")?;
    let doc = edit(doc, "Before the pictures.", true, REVIEWER, |after| {
        DocxOperation::InsertImage {
            after: Some(after),
            before: None,
            image: inserted,
        }
    })?;
    let original = doc
        .image_placements()?
        .placements
        .into_iter()
        .find(|placement| {
            placement.alt_text.as_deref() == Some("Original picture, changed tracked")
        })
        .ok_or("Original picture absent")?;
    let doc = apply(
        doc,
        vec![DocxOperation::ReplaceImage {
            anchor: original.anchor,
            image: picture(110, "Replacement picture, tracked")?,
            placement_index: Some(original.placement_index),
        }],
        true,
        REVIEWER,
    )?;
    save(directory, "authoring-pictures-tracked.docx", &doc)?;

    let doc = document(
        "GlassDocx tracked table",
        &["Before the table.", "After the table."],
    )?;
    let doc = edit(doc, "Before the table.", true, "Table reviewer", |after| {
        DocxOperation::InsertTable {
            after: Some(after),
            table: DocxTableSpec {
                rows: vec![
                    vec!["Metric".into(), "2026".into()],
                    vec!["Revenue".into(), "112".into()],
                    vec!["Margin".into(), "".into()],
                ],
                header_rows: 1,
                column_widths_twips: Some(vec![3600, 1800]),
            },
        }
    })?;
    save(directory, "authoring-table-tracked.docx", &doc)?;

    // A whole table deleted with Track Changes on (S22's delete_table), the
    // one table action no other case exercises.
    let doc = document(
        "GlassDocx tracked table deletion",
        &["Before the table.", "After the table."],
    )?;
    let doc = edit(doc, "Before the table.", false, "Analyst", |after| {
        DocxOperation::InsertTable {
            after: Some(after),
            table: DocxTableSpec {
                rows: vec![
                    vec!["Metric".into(), "2026".into()],
                    vec!["Revenue".into(), "112".into()],
                ],
                header_rows: 1,
                column_widths_twips: Some(vec![3600, 1800]),
            },
        }
    })?;
    let doc = edit(doc, "Revenue", true, "Table reviewer", |anchor| {
        DocxOperation::EditTable {
            anchor,
            action: DocxTableAction::DeleteTable {},
        }
    })?;
    save(directory, "authoring-table-deleted-tracked.docx", &doc)?;
    tracked_notes_cases(directory)
}

/// Tracked notes (S29), for Word to count, accept and reject: a footnote
/// ahead of an existing one, which renumbers it, and an endnote. Core and
/// LibreOffice only until a Word round runs.
fn tracked_notes_cases(directory: &Path) -> Result<(), String> {
    const REVIEWER: &str = "Note reviewer";
    let note = |kind: DocxNoteKind, offset: usize, text: &str| {
        let text = text.to_string();
        move |anchor| DocxOperation::InsertNote {
            kind,
            anchor,
            offset,
            text,
        }
    };
    let doc = document(
        "GlassDocx tracked notes",
        &[
            "The first claim needs a source.",
            "The second claim has one already.",
            "The closing line cites a book.",
        ],
    )?;
    let doc = edit(
        doc,
        "The second claim has one already.",
        false,
        REVIEWER,
        note(DocxNoteKind::Footnote, 33, "Existing source."),
    )?;
    let doc = edit(
        doc,
        "The first claim needs a source.",
        true,
        REVIEWER,
        note(DocxNoteKind::Footnote, 31, "Tracked source."),
    )?;
    let doc = edit(
        doc,
        "The closing line cites a book.",
        true,
        REVIEWER,
        note(DocxNoteKind::Endnote, 30, "Tracked endnote."),
    )?;
    save(directory, "authoring-notes-tracked.docx", &doc)?;
    span_cases(directory)?;
    typable_coverage_cases(directory)?;
    formatted_paste_cases(directory)?;
    legal_controls_cases(directory)
}

/// C1 controls and DEL typed with `insert_text`: XML 1.0 holds them and
/// readers keep them, so the older text operations still write them, while
/// contract version 20 refuses what XML cannot hold (C0 but tab, line feed
/// and carriage return; U+FFFE; U+FFFF) and version 21 a carriage return,
/// which Word and LibreOffice show and save as a space.
fn legal_controls_cases(directory: &Path) -> Result<(), String> {
    const QA: &str = "GlassWork QA";
    let typed = |offset: usize, text: &str| {
        let text = text.to_string();
        move |anchor| DocxOperation::InsertText {
            anchor,
            offset,
            text,
            after_objects: None,
        }
    };
    let doc = document(
        "GlassDocx legal controls",
        &["Alpha paragraph text.", "Bravo paragraph text."],
    )?;
    let doc = edit(
        doc,
        "Alpha paragraph text.",
        false,
        QA,
        typed(5, "\u{85}\u{92}\u{7f}"),
    )?;
    save(directory, "authoring-legal-controls.docx", &doc)
}

/// Pasting "bold plain italic underlined struck " at offset 6 of "Alpha
/// paragraph text.", which is dark blue 14 pt, as one
/// `insert_formatted_text` (S35), untracked and tracked: each run keeps the
/// colour and size and gains only its own format.
fn formatted_paste_cases(directory: &Path) -> Result<(), String> {
    const QA: &str = "GlassWork QA";
    let text = "Alpha paragraph text.";
    let source = document(
        "GlassDocx formatted paste",
        &[text, "Bravo paragraph text."],
    )?;
    let source = edit(source, text, false, QA, |anchor| {
        DocxOperation::FormatTextRange {
            anchor,
            start: 0,
            end: 21,
            expected_text: text.into(),
            format: DocxRunFormat {
                color: Some("1F4E79".into()),
                font_size_half_points: Some(28),
                ..Default::default()
            },
        }
    })?;
    let toggle = |bold: bool, italic: bool, underline: bool, strike: bool| DocxRunFormat {
        bold: bold.then_some(true),
        italic: italic.then_some(true),
        underline: underline.then_some(true),
        strike: strike.then_some(true),
        ..Default::default()
    };
    let runs: Vec<DocxTextRun> = [
        ("bold", toggle(true, false, false, false)),
        (" plain ", toggle(false, false, false, false)),
        ("italic", toggle(false, true, false, false)),
        (" ", toggle(false, false, false, false)),
        ("underlined", toggle(false, false, true, false)),
        (" ", toggle(false, false, false, false)),
        ("struck", toggle(false, false, false, true)),
        (" ", toggle(false, false, false, false)),
    ]
    .into_iter()
    .map(|(text, format)| DocxTextRun {
        text: text.into(),
        format,
    })
    .collect();
    for (tracked, name) in [
        (false, "authoring-formatted-paste.docx"),
        (true, "authoring-formatted-paste-tracked.docx"),
    ] {
        let doc = DocxDocument::open(source.source_bytes().to_vec())?;
        let doc = edit(doc, text, tracked, QA, |anchor| {
            DocxOperation::InsertFormattedText {
                anchor,
                offset: 6,
                runs: runs.clone(),
                after_objects: None,
            }
        })?;
        save(directory, name, &doc)?;
    }
    Ok(())
}

/// Typing beside note marks and pictures, and into a header, as the
/// reader types them (S34): `after_objects` places each side, one
/// transaction per side because one transaction cannot address one
/// paragraph twice.
fn typable_coverage_cases(directory: &Path) -> Result<(), String> {
    const QA: &str = "GlassWork QA";
    let typed = |doc: &DocxDocument, text: &str, offset: usize, typed: &str, after: usize| {
        doc.descriptor()
            .paragraphs
            .iter()
            .find(|paragraph| paragraph.text == text)
            .map(|paragraph| DocxOperation::InsertText {
                anchor: paragraph.anchor.clone(),
                offset,
                text: typed.into(),
                after_objects: Some(after),
            })
            .ok_or_else(|| format!("No paragraph reads {text:?}"))
    };
    // report.docx: " More." after the footnote mark of "Footnoted claim.",
    // then "!" before it; " draft" at the end of the header.
    let doc = DocxDocument::open(include_bytes!("../fixtures/docx/report.docx").to_vec())?;
    let header = doc
        .descriptor()
        .paragraphs
        .iter()
        .find(|paragraph| paragraph.part_kind == DocxPartKind::Header)
        .map(|paragraph| DocxOperation::InsertText {
            anchor: paragraph.anchor.clone(),
            offset: paragraph.text.chars().count(),
            text: " draft".into(),
            after_objects: None,
        })
        .ok_or("report.docx has no header paragraph")?;
    let after = typed(&doc, "Footnoted claim.", 16, " More.", 1)?;
    let doc = apply(doc, vec![after, header], false, QA)?;
    let before = typed(&doc, "Footnoted claim. More.", 16, "!", 0)?;
    let doc = apply(doc, vec![before], false, QA)?;
    save(directory, "authoring-note-mark-typing.docx", &doc)?;
    // drawings.docx: "Caption: " before the inline picture that is its
    // paragraph's only content, then " (figure)" after it.
    let doc = DocxDocument::open(include_bytes!("../fixtures/docx/drawings.docx").to_vec())?;
    let picture = doc
        .descriptor()
        .paragraphs
        .iter()
        .find(|paragraph| {
            paragraph.text.is_empty() && paragraph.part_kind == DocxPartKind::MainDocument
        })
        .map(|paragraph| paragraph.anchor.clone())
        .ok_or("drawings.docx has no picture-only paragraph")?;
    let insert =
        |anchor: DocxAnchor, offset: usize, text: &str, after: usize| DocxOperation::InsertText {
            anchor,
            offset,
            text: text.into(),
            after_objects: Some(after),
        };
    let doc = apply(doc, vec![insert(picture, 0, "Caption: ", 0)], false, QA)?;
    let captioned = typed(&doc, "Caption: ", 9, " (figure)", 1)?;
    let doc = apply(doc, vec![captioned], false, QA)?;
    save(directory, "authoring-picture-typing.docx", &doc)?;
    Ok(())
}

/// Typing "x" over a selection from after "Alpha " to after "Charlie "
/// (`replace_text_span`), untracked and tracked, the first paragraph
/// centred with space after and the third right-aligned and indented, as in
/// Word's own saves of the same edit (`fixtures/docx/native-word/span-*`).
fn span_cases(directory: &Path) -> Result<(), String> {
    const QA: &str = "GlassWork QA";
    let texts = [
        "Alpha paragraph text.",
        "Bravo paragraph text.",
        "Charlie paragraph text.",
        "Delta paragraph text.",
    ];
    let source = document("GlassDocx typing across paragraphs", &texts)?;
    let source = edit(source, texts[0], false, QA, |anchor| {
        paragraph_format(
            anchor,
            DocxParagraphFormat {
                alignment: Some(DocxAlignment::Center),
                spacing: Some(DocxSpacing {
                    after_twips: Some(240),
                    ..Default::default()
                }),
                ..Default::default()
            },
        )
    })?;
    let source = edit(source, texts[2], false, QA, |anchor| {
        paragraph_format(
            anchor,
            DocxParagraphFormat {
                alignment: Some(DocxAlignment::Right),
                indent: Some(DocxIndent {
                    left_twips: Some(720),
                    ..Default::default()
                }),
                ..Default::default()
            },
        )
    })?;
    for (tracked, name) in [
        (false, "authoring-span.docx"),
        (true, "authoring-span-tracked.docx"),
    ] {
        let doc = DocxDocument::open(source.source_bytes().to_vec())?;
        let point = |text: &str, offset: usize| {
            doc.descriptor()
                .paragraphs
                .iter()
                .find(|paragraph| paragraph.text == text)
                .map(|paragraph| DocxTextPoint {
                    anchor: paragraph.anchor.clone(),
                    offset,
                })
                .ok_or_else(|| format!("No paragraph reads {text:?}"))
        };
        let span = DocxOperation::ReplaceTextSpan {
            start: point(texts[0], 6)?,
            end: point(texts[2], 8)?,
            expected_text: "paragraph text.\nBravo paragraph text.\nCharlie ".into(),
            text: "x".into(),
        };
        let doc = apply(doc, vec![span], tracked, QA)?;
        save(directory, name, &doc)?;
    }
    Ok(())
}

fn main() -> Result<(), String> {
    let directory = std::env::args()
        .nth(1)
        .ok_or("Pass a new output directory")?;
    generate(Path::new(&directory))
}

/// Every case, written into `directory`. `tests/native_cases.rs` runs this
/// too, so a case the core has come to refuse fails a test, not only the
/// next person to regenerate fixtures.
pub fn generate(directory: &Path) -> Result<(), String> {
    fs::create_dir_all(directory).map_err(|e| e.to_string())?;
    save(directory, "header-and-images.docx", &header_and_images()?)?;
    let lists = DocxDocument::create(&DocxCreateSpec {
        title: Some("GlassDocx list rendering".into()),
        paragraphs: [
            ("First numbered item", "ListNumber"),
            ("Second numbered item", "ListNumber"),
            ("A Symbol-font bullet", "ListBullet"),
            ("Normal text between items", "Normal"),
            ("Third numbered item", "ListNumber"),
        ]
        .into_iter()
        .map(|(text, style)| DocxNewParagraph {
            text: text.into(),
            style: Some(style.into()),
        })
        .collect(),
        ..Default::default()
    })?;
    save(directory, "lists.docx", &lists)?;
    let source = create("Forecast café 🚀 increases by 12%.")?;
    let anchor = source.descriptor().paragraphs[0].anchor.clone();
    let tracked = apply(
        source,
        vec![DocxOperation::ReplaceTextRange {
            anchor,
            start: 9,
            end: 15,
            expected_text: "café 🚀".into(),
            text: "café ✓".into(),
        }],
        true,
        "Forecast analyst",
    )?;
    save(directory, "exact-selection-tracked.docx", &tracked)?;
    let mut reviewed = tracked;
    while let Some(change) = reviewed.descriptor().tracked_changes.first() {
        let identity = change.identity.clone();
        reviewed = apply(
            reviewed,
            vec![DocxOperation::ResolveChange {
                identity,
                action: DocxReviewVerb::Accept,
            }],
            false,
            "Reviewer",
        )?;
    }
    save(directory, "exact-selection-accepted.docx", &reviewed)?;
    let source = create("Review the forecast assumptions.")?;
    let anchor = source.descriptor().paragraphs[0].anchor.clone();
    let commented = apply(
        source,
        vec![DocxOperation::AddComment {
            anchor,
            text: "Confirm the forecast period.".into(),
        }],
        false,
        "Analyst",
    )?;
    let root = commented.descriptor().comments[0].id.clone();
    let replied = apply(
        commented,
        vec![DocxOperation::ReplyComment {
            parent_id: root.clone(),
            text: "Confirmed: the next fiscal year.".into(),
        }],
        false,
        "Reviewer",
    )?;
    save(directory, "native-comment-reply.docx", &replied)?;
    let resolved = apply(
        replied,
        vec![DocxOperation::SetCommentResolved {
            comment_id: root.clone(),
            resolved: true,
        }],
        false,
        "Analyst",
    )?;
    save(directory, "native-comment-resolved.docx", &resolved)?;
    let reopened = apply(
        resolved,
        vec![DocxOperation::SetCommentResolved {
            comment_id: root,
            resolved: false,
        }],
        false,
        "Analyst",
    )?;
    save(directory, "native-comment-reopened.docx", &reopened)?;
    let source = DocxDocument::create(&DocxCreateSpec {
        title: Some("Analyst report".into()),
        paragraphs: vec![
            DocxNewParagraph {
                text: "Operating forecast".into(),
                style: Some("Heading1".into()),
            },
            DocxNewParagraph {
                text: "Revenue grows while the retained source remains unchanged.".into(),
                style: None,
            },
        ],
        ..Default::default()
    })?;
    let report = apply(
        source,
        vec![DocxOperation::InsertTable {
            after: None,
            table: DocxTableSpec {
                rows: vec![
                    vec!["Metric".into(), "2025".into(), "2026".into()],
                    vec!["Revenue".into(), "100".into(), "112".into()],
                    vec!["Gross margin".into(), "45%".into(), "47%".into()],
                ],
                header_rows: 1,
                column_widths_twips: Some(vec![3600, 1800, 1800]),
            },
        }],
        false,
        "Analyst",
    )?;
    save(directory, "analyst-native-table.docx", &report)?;
    let nested =
        DocxDocument::open(include_bytes!("../fixtures/docx/nested-textbox.docx").to_vec())?;
    let anchor = nested
        .descriptor()
        .paragraphs
        .iter()
        .find(|p| p.text == "First nested paragraph")
        .ok_or("Nested paragraph absent")?
        .anchor
        .clone();
    let nested = apply(
        nested,
        vec![DocxOperation::SetParagraphText {
            anchor,
            text: "Edited nested paragraph".into(),
        }],
        false,
        "Analyst",
    )?;
    save(directory, "nested-textbox-edited.docx", &nested)?;
    let twice = DocxDocument::open(
        include_bytes!("../fixtures/docx/alternatecontent-textbox.docx").to_vec(),
    )?;
    let anchor = twice
        .descriptor()
        .paragraphs
        .iter()
        .find(|p| p.text == "Margins held steady." && !p.is_alternate_fallback())
        .ok_or("Text box paragraph absent")?
        .anchor
        .clone();
    let twice = apply(
        twice,
        vec![DocxOperation::SetParagraphText {
            anchor,
            text: "Margins widened in both copies.".into(),
        }],
        false,
        "Analyst",
    )?;
    save(directory, "alternatecontent-textbox-edited.docx", &twice)?;
    // Enter inside a text box saved once: the paragraph splits inside the box.
    for (tracked, name) in [
        (false, "nested-textbox-split.docx"),
        (true, "nested-textbox-split-tracked.docx"),
    ] {
        let boxed =
            DocxDocument::open(include_bytes!("../fixtures/docx/nested-textbox.docx").to_vec())?;
        let anchor = boxed
            .descriptor()
            .paragraphs
            .iter()
            .find(|p| p.text == "First nested paragraph")
            .ok_or("Nested paragraph absent")?
            .anchor
            .clone();
        let split = apply(
            boxed,
            vec![DocxOperation::SplitParagraph { anchor, offset: 5 }],
            tracked,
            "Analyst",
        )?;
        save(directory, name, &split)?;
    }
    // Generated corpus fixtures Word has not opened yet, saved unchanged.
    for (name, bytes) in [
        (
            "sections.docx",
            &include_bytes!("../fixtures/docx/sections.docx")[..],
        ),
        (
            "notes-fields.docx",
            &include_bytes!("../fixtures/docx/notes-fields.docx")[..],
        ),
        (
            "drawings.docx",
            &include_bytes!("../fixtures/docx/drawings.docx")[..],
        ),
        (
            "scripts-lists.docx",
            &include_bytes!("../fixtures/docx/scripts-lists.docx")[..],
        ),
        (
            "moves.docx",
            &include_bytes!("../fixtures/docx/moves.docx")[..],
        ),
        (
            "numbering-formats.docx",
            &include_bytes!("../fixtures/docx/numbering-formats.docx")[..],
        ),
        (
            "letterhead.docx",
            &include_bytes!("../fixtures/docx/letterhead.docx")[..],
        ),
    ] {
        save(directory, name, &DocxDocument::open(bytes.to_vec())?)?;
    }
    let macro_source = DocxDocument::open(
        include_bytes!("../fixtures/docx/upstream/apache-poi/SimpleMacro.docm").to_vec(),
    )?;
    save(directory, "native-macro-original.docm", &macro_source)?;
    let anchor = macro_source.descriptor().paragraphs[0].anchor.clone();
    let macro_edited = apply(
        macro_source,
        vec![DocxOperation::SetParagraphText {
            anchor,
            text: "Retained VBA project, edited body.".into(),
        }],
        false,
        "Analyst",
    )?;
    save(directory, "native-macro-edited.docm", &macro_edited)?;
    authoring_cases(directory)
}
