//! Cross-format regression coverage for the format-owned artifact modules.

use super::artifact_verify_tool::{
    artifact_render_images, contains_numeric_token, numeric_needle_form,
    parse_artifact_verify_input, verify_artifact, ArtifactVerifyTool, ARTIFACT_VERIFY_EXAMPLE,
};
use super::docx_tools::{
    create_docx, edit_docx, parse_docx_edit_input, DocxComment, DocxEditTool, DOCX_CREATE_EXAMPLE,
    DOCX_EDIT_EXAMPLE,
};
use super::pdf_tools::{
    create_pdf_from_html, inspect_pdf_summary, parse_pdf_export_input, with_embedded_fonts,
    PDF_EXPORT_ACTIONS,
};
use super::pptx_tools::{
    count_zip_parts, create_pptx, edit_pptx, inspect_pptx_package, parse_pptx_edit_input,
    pptx_edit_operations, SlideSpec, PPTX_CREATE_EXAMPLE, PPTX_EDIT_EXAMPLE,
};
use super::tools::Tool;
use super::workbook_tools::inspect_workbook;
use crate::document_extract::create_text_pdf;
use crate::glass_docx::DocxNewParagraph;
use crate::ooxml::{
    self, rewrite_zip_with_replacements, zip_text, RunReplacement as TextReplacement,
};
use crate::security::sandbox::FileSandbox;
use parking_lot::Mutex;
use rust_xlsxwriter::{Format, Workbook};
use std::collections::BTreeMap;
use std::path::Path;
use std::sync::Arc;
use tempfile::tempdir;

/// Macro package signals survive workbook inspection (the retired
/// workbook_patch test covered this path; inspection is what remains).
#[test]
fn workbook_inspect_reports_macro_package_signal() {
    let dir = tempdir().unwrap();
    let source = dir.path().join("model.xlsm");
    let mut workbook = Workbook::new();
    let sheet = workbook.add_worksheet().set_name("Inputs").unwrap();
    sheet.write_string(0, 0, "Revenue").unwrap();
    sheet.write_number(0, 1, 100.0).unwrap();
    workbook.save(&source).unwrap();
    add_zip_part(&source, "xl/vbaProject.bin", b"fake-vba").unwrap();

    let inspected = inspect_workbook(&source, 5).unwrap();
    assert!(inspected["hasMacros"].as_bool().unwrap());
}

/// Spreadsheet extraction renders numeric cells as raw floats, so
/// display-formatted expectations ("$1,313,963.90") must match through
/// their numeric form instead of reading as missing — the false "not
/// found" pushed models into raw-XML forensics.
#[test]
fn artifact_verify_matches_formatted_numeric_expectations_against_raw_cells() {
    let dir = tempdir().unwrap();
    let path = dir.path().join("model.xlsx");
    let mut workbook = Workbook::new();
    let sheet = workbook.add_worksheet().set_name("Sched").unwrap();
    sheet.write_string(0, 0, "Total P&I").unwrap();
    sheet
        .write_number_with_format(
            0,
            1,
            1_313_963.9,
            &Format::new().set_num_format("$#,##0.00"),
        )
        .unwrap();
    sheet
        .write_number_with_format(1, 1, 0.075, &Format::new().set_num_format("0.00%"))
        .unwrap();
    sheet.write_number(2, 1, 580_000.0).unwrap();
    workbook.save(&path).unwrap();

    let rt = tokio::runtime::Runtime::new().unwrap();
    let result = rt
        .block_on(verify_artifact(
            &path,
            &[
                "Total P&I".into(),
                "$1,313,963.90".into(),
                "7.50%".into(),
                "$580,000".into(),
                // Genuinely absent — numeric tolerance must not invent it.
                "$999,999.99".into(),
            ],
            false,
            None,
        ))
        .unwrap();

    let expected = result["expectedText"].as_array().unwrap();
    let found = |needle: &str| {
        expected
            .iter()
            .find(|item| item["text"] == needle)
            .and_then(|item| item["found"].as_bool())
            .unwrap()
    };
    assert!(found("Total P&I"), "plain text still matches");
    assert!(found("$1,313,963.90"), "currency matches raw 1313963.9");
    assert!(found("7.50%"), "percent matches raw 0.075");
    assert!(found("$580,000"), "thousands-grouped integer matches");
    assert!(!found("$999,999.99"), "absent numbers stay not-found");
    assert!(!result["ok"].as_bool().unwrap());
}

#[test]
fn artifact_verify_matches_decimal_expectations_against_float_formula_caches() {
    let dir = tempdir().unwrap();
    let path = dir.path().join("calculated-totals.xlsx");
    let mut workbook = Workbook::new();
    let sheet = workbook.add_worksheet().set_name("Summary").unwrap();
    let format = Format::new().set_num_format("$#,##0.00");
    for (row, label, cached) in [
        (0, "Court-time revenue", "47611.619999999995"),
        (1, "Total revenue", "111287.56999999999"),
    ] {
        sheet.write_string(row, 0, label).unwrap();
        sheet
            .write_formula_with_format(
                row,
                1,
                rust_xlsxwriter::Formula::new(format!("={cached}")).set_result(cached),
                &format,
            )
            .unwrap();
    }
    workbook.save(&path).unwrap();
    let probes = ["$47,611.62", "$111,287.57", "47611.62", "111287.57"].map(str::to_owned);
    let rt = tokio::runtime::Runtime::new().unwrap();
    let result = rt
        .block_on(verify_artifact(&path, &probes, false, None))
        .unwrap();
    assert_eq!(result["ok"], true, "{result}");
    assert_eq!(result["structure"]["integrity"]["formulaCount"], 2);
    for check in result["expectedText"].as_array().unwrap() {
        assert_eq!(check["found"], true, "{check}");
        assert_eq!(check["numericToleranceUlps"], 4, "{check}");
    }
    let wrong = ["$47,611.61", "$111,287.58", "-$47,611.62", "111287.5"].map(str::to_owned);
    let result = rt
        .block_on(verify_artifact(&path, &wrong, false, None))
        .unwrap();
    assert_eq!(result["ok"], false);
    assert!(result["expectedText"]
        .as_array()
        .unwrap()
        .iter()
        .all(|check| check["found"] == false));
}

#[test]
fn numeric_needle_matching_respects_token_boundaries() {
    assert_eq!(
        numeric_needle_form("$1,313,963.90").as_deref(),
        Some("1313963.9")
    );
    assert_eq!(numeric_needle_form("7.50%").as_deref(), Some("0.075"));
    assert_eq!(
        numeric_needle_form("($1,234.50)").as_deref(),
        Some("-1234.5")
    );
    assert_eq!(numeric_needle_form("Total P&I"), None);
    assert_eq!(numeric_needle_form("Q2 2026"), None, "two numbers are text");
    assert!(contains_numeric_token("a | 580000 | b", "580000"));
    assert!(
        !contains_numeric_token("15800000", "580000"),
        "no match inside a longer digit run"
    );
    assert!(
        !contains_numeric_token("580000.5", "580000"),
        "no match on a decimal prefix"
    );
    // A sign-flipped workbook must not pass a positive expectation.
    assert!(
        !contains_numeric_token("summary | -1313963.9 | end", "1313963.9"),
        "a negated value is not the expected positive value"
    );
    assert!(contains_numeric_token("owes -1234.5 total", "-1234.5"));
    // A sentence period after the number is a boundary (docx/pdf prose).
    assert!(contains_numeric_token(
        "the total comes to 580000.",
        "580000"
    ));
}

/// Weak or ambiguous needles get NO numeric fallback: a probe that would
/// match half the workbook ("100%" → 1, "$0.00" → 0) or misparse across
/// locales ("1,50", "€1.234,56") must stay exact-match only rather than
/// certify a wrong workbook.
#[test]
fn numeric_needle_form_rejects_vacuous_and_ambiguous_probes() {
    assert_eq!(
        numeric_needle_form("100%"),
        None,
        "canonical '1' is vacuous"
    );
    assert_eq!(
        numeric_needle_form("$0.00"),
        None,
        "canonical '0' is vacuous"
    );
    assert_eq!(numeric_needle_form("0%"), None);
    assert_eq!(numeric_needle_form("$5"), None, "single digit is too weak");
    assert_eq!(numeric_needle_form("1,50"), None, "not US grouping shape");
    assert_eq!(
        numeric_needle_form("€1.234,56"),
        None,
        "decimal-comma locale"
    );
    assert_eq!(numeric_needle_form("12,34,567"), None, "bad group widths");
    // The floor keeps genuinely specific probes.
    assert_eq!(numeric_needle_form("$10"), Some("10".to_string()));
    assert_eq!(numeric_needle_form("5.00%").as_deref(), Some("0.05"));
    assert_eq!(numeric_needle_form("360").as_deref(), Some("360"));
}

#[test]
fn artifact_verify_checks_docx_expected_text() {
    let dir = tempdir().unwrap();
    let path = dir.path().join("proposal.docx");
    create_docx(&path, "Proposal", &["Revenue plan".into()]).unwrap();

    let rt = tokio::runtime::Runtime::new().unwrap();
    let result = rt
        .block_on(verify_artifact(
            &path,
            &["Revenue plan".into()],
            false,
            None,
        ))
        .unwrap();

    assert!(result["ok"].as_bool().unwrap());
    assert_eq!(result["package"]["ok"], serde_json::Value::Bool(true));
}

/// Both records of a workbook's authored formats: ranges, and the one
/// entry per cell that exports wrote before ranges.
#[test]
fn artifact_verify_fails_when_an_authored_xlsx_number_format_disappears() {
    let dir = tempdir().unwrap();
    let path = dir.path().join("formatted.xlsx");
    let save = |formatted: bool, manifest: &serde_json::Value| {
        let mut workbook = Workbook::new();
        let sheet = workbook.add_worksheet().set_name("Inputs").unwrap();
        sheet.write_string(0, 0, "Revenue").unwrap();
        let format = Format::new().set_num_format("$#,##0.00");
        for row in 0..3 {
            if formatted || row != 1 {
                sheet
                    .write_number_with_format(row, 1, 100.0, &format)
                    .unwrap();
            } else {
                sheet.write_number(row, 1, 100.0).unwrap();
            }
        }
        workbook.save(&path).unwrap();
        crate::spreadsheet::xlsx_manifest::embed_xlsx_manifest(&path, manifest).unwrap();
    };
    let rt = tokio::runtime::Runtime::new().unwrap();
    for formats in [
        serde_json::json!({"numberFormatRanges": {"Inputs": {"$#,##0.00": ["B1:B3"]}}}),
        serde_json::json!({"numberFormats": {
            "Inputs": {"B1": "$#,##0.00", "B2": "$#,##0.00", "B3": "$#,##0.00"}
        }}),
    ] {
        let mut manifest = serde_json::json!({
            "schema": "glasswork.spreadsheet.model.provenance",
            "version": 1,
        });
        manifest
            .as_object_mut()
            .unwrap()
            .extend(formats.as_object().unwrap().clone());

        save(true, &manifest);
        let passes = rt
            .block_on(verify_artifact(&path, &[], false, None))
            .unwrap();
        assert_eq!(passes["numberFormats"]["required"], true, "{formats}");
        assert_eq!(passes["numberFormats"]["ok"], true, "{formats}");
        assert_eq!(passes["numberFormats"]["expectedCount"], 3, "{formats}");
        assert_eq!(passes["ok"], true, "{formats}");

        save(false, &manifest);
        let fails = rt
            .block_on(verify_artifact(&path, &[], false, None))
            .unwrap();
        assert_eq!(fails["numberFormats"]["ok"], false, "{formats}");
        assert_eq!(fails["numberFormats"]["mismatchCount"], 1, "{formats}");
        assert_eq!(
            fails["numberFormats"]["mismatches"][0]["cellRef"], "B2",
            "{formats}"
        );
        assert_eq!(fails["ok"], false, "{formats}");
    }

    // A record that is not sheet -> format -> ranges fails the check.
    let manifest = serde_json::json!({"numberFormatRanges": {"Inputs": ["B1"]}});
    save(true, &manifest);
    let fails = rt
        .block_on(verify_artifact(&path, &[], false, None))
        .unwrap();
    assert_eq!(fails["numberFormats"]["ok"], false);
}

#[test]
fn docx_edit_appends_and_replaces_text() {
    let dir = tempdir().unwrap();
    let source = dir.path().join("draft.docx");
    let output = dir.path().join("draft_v02.docx");
    create_docx(&source, "Draft", &["Old value".into()]).unwrap();
    let rt = tokio::runtime::Runtime::new().unwrap();
    edit_docx(
        &source,
        Some(&output),
        &[TextReplacement {
            find: "Old value".into(),
            replace: "New value".into(),
            occurrence: None,
        }],
        &[],
        &[DocxNewParagraph {
            text: "Appendix".into(),
            style: None,
        }],
        &[],
        false,
        None,
        None,
    )
    .unwrap();

    let text = rt
        .block_on(crate::document_extract::extract_local_document(
            &output.to_string_lossy(),
        ))
        .unwrap();
    assert!(text.contains("New value"));
    assert!(text.contains("Appendix"));
}

#[test]
fn docx_agent_creates_a_report_with_verified_native_table_in_one_call() {
    let dir = tempdir().unwrap();
    let path = dir.path().join("report.docx");
    let tool = DocxEditTool::with_cwd(
        Arc::new(Mutex::new(FileSandbox::new())),
        Some(dir.path().to_string_lossy().into_owned()),
    );
    let runtime = tokio::runtime::Runtime::new().unwrap();
    let result = runtime.block_on(tool.execute(serde_json::json!({
        "outputPath": path.to_string_lossy(),
        "title": "Operating report",
        "paragraphs": [{"text":"Results", "style":"Heading1"}],
        "edits": [{"op":"insert_table", "table":{"rows":[["Revenue","125"],["Costs","80"]],"header_rows":0}}]
    })));
    assert!(result.success, "{:?}", result);
    let response: serde_json::Value =
        serde_json::from_str(result.output.as_deref().unwrap()).unwrap();
    assert_eq!(response["receipt"]["verification"]["passed"], true);
    let document = crate::glass_docx::DocxDocument::open(std::fs::read(path).unwrap()).unwrap();
    assert_eq!(document.descriptor().tables[0].rows[1].cells[1].text, "80");
}

#[test]
fn docx_agent_refuses_create_comments_and_cr_table_text_before_writing() {
    let dir = tempdir().unwrap();
    let tool = DocxEditTool::with_cwd(
        Arc::new(Mutex::new(FileSandbox::new())),
        Some(dir.path().to_string_lossy().into_owned()),
    );
    let runtime = tokio::runtime::Runtime::new().unwrap();
    for (name, fields, expected_error) in [
        (
            "comments.docx",
            serde_json::json!({"comments": [{"text":"Check this claim", "find":"Results"}]}),
            "'comments' edits an existing document and needs 'path'",
        ),
        (
            "cr.docx",
            serde_json::json!({"edits": [{"op":"insert_table", "table":{"rows":[["Line one\rLine two"]]}}]}),
            "table.rows[0][0] holds a carriage return (U+000D)",
        ),
        (
            "crlf.docx",
            serde_json::json!({"edits": [{"op":"insert_table", "table":{"rows":[["Line one\r\nLine two"]]}}]}),
            "table.rows[0][0] holds a carriage return (U+000D)",
        ),
    ] {
        let path = dir.path().join(name);
        let mut input =
            serde_json::json!({"outputPath":path.to_string_lossy(), "paragraphs":["Results"]});
        input
            .as_object_mut()
            .unwrap()
            .extend(fields.as_object().unwrap().clone());
        let result = runtime.block_on(tool.execute(input));
        assert!(!result.success, "{name}: {result:?}");
        assert!(
            result
                .error
                .as_deref()
                .unwrap_or_default()
                .contains(expected_error),
            "{name}: {result:?}"
        );
        assert!(!path.exists(), "refused creation must not publish {name}");
    }
}

#[test]
fn docx_concurrent_inferred_saves_keep_both_verified_outputs() {
    let dir = tempdir().unwrap();
    let source = dir.path().join("source.docx");
    create_docx(&source, "Base", &["Original".into()]).unwrap();
    let barrier = Arc::new(std::sync::Barrier::new(2));
    let results = std::thread::scope(|scope| {
        let handles = ["First report", "Second report"].map(|text| {
            let source = &source;
            let barrier = Arc::clone(&barrier);
            scope.spawn(move || {
                barrier.wait();
                edit_docx(
                    source,
                    None,
                    &[],
                    &[crate::glass_docx::DocxOperation::InsertParagraph {
                        after: None,
                        text: text.into(),
                        style: None,
                    }],
                    &[],
                    &[],
                    false,
                    None,
                    None,
                )
                .unwrap()
            })
        });
        handles.map(|handle| handle.join().unwrap())
    });
    assert_ne!(results[0]["path"], results[1]["path"]);
    for (result, expected) in results.iter().zip(["First report", "Second report"]) {
        let document = crate::glass_docx::DocxDocument::open(
            std::fs::read(result["path"].as_str().unwrap()).unwrap(),
        )
        .unwrap();
        assert_eq!(
            document.descriptor().paragraphs.last().unwrap().text,
            expected
        );
    }
    assert_eq!(
        crate::glass_docx::DocxDocument::open(std::fs::read(source).unwrap())
            .unwrap()
            .descriptor()
            .paragraphs
            .last()
            .unwrap()
            .text,
        "Original"
    );
}

#[test]
fn docx_edit_can_add_comments_and_simple_tracked_changes() {
    let dir = tempdir().unwrap();
    let source = dir.path().join("review.docx");
    let output = dir.path().join("review_v02.docx");
    create_docx(&source, "Review", &["Old clause".into()]).unwrap();
    edit_docx(
        &source,
        Some(&output),
        &[TextReplacement {
            find: "Old clause".into(),
            replace: "New clause".into(),
            occurrence: None,
        }],
        &[],
        &[],
        &[DocxComment {
            text: "Check defined term.".into(),
            author: Some("GlassWork".into()),
            find: None,
        }],
        true,
        None,
        None,
    )
    .unwrap();

    let mut archive = zip::ZipArchive::new(std::fs::File::open(&output).unwrap()).unwrap();
    let document_xml = zip_text(&mut archive, "word/document.xml").unwrap();
    let comments_xml = zip_text(&mut archive, "word/comments.xml").unwrap();
    let rels_xml = zip_text(&mut archive, "word/_rels/document.xml.rels").unwrap();

    assert!(document_xml.contains("<w:del"));
    assert!(document_xml.contains("<w:ins"));
    assert!(document_xml.contains("<w:commentReference"));
    assert!(comments_xml.contains("Check defined term."));
    assert!(rels_xml.contains("relationships/comments"));
}

#[test]
fn pptx_create_and_replace_round_trips_text() {
    let dir = tempdir().unwrap();
    let source = dir.path().join("deck.pptx");
    let output = dir.path().join("deck_v02.pptx");
    create_pptx(
        &source,
        &[SlideSpec {
            title: "Roadmap".into(),
            bullets: vec!["Old point".into()],
            notes: vec![],
        }],
    )
    .unwrap();
    edit_pptx(
        &source,
        &output,
        &[TextReplacement {
            find: "Old point".into(),
            replace: "New point".into(),
            occurrence: None,
        }],
    )
    .unwrap();
    let rt = tokio::runtime::Runtime::new().unwrap();
    let text = rt
        .block_on(crate::document_extract::extract_local_document(
            &output.to_string_lossy(),
        ))
        .unwrap();
    assert!(text.contains("Roadmap"));
    assert!(text.contains("New point"));
    let package = inspect_pptx_package(&output).unwrap();
    assert_eq!(package["slideCount"], serde_json::json!(1));
    assert_eq!(package["mediaCount"], serde_json::json!(0));
}

#[test]
fn pdf_create_and_inspect_counts_pages() {
    let dir = tempdir().unwrap();
    let path = dir.path().join("memo.pdf");
    create_text_pdf(&path, "Memo", "hello\nworld").unwrap();
    let info = inspect_pdf_summary(&path, &crate::glass_pdf::hooks_for(None)).unwrap();

    assert_eq!(info["pageCount"], serde_json::json!(1));
    assert!(std::fs::read(&path).unwrap().starts_with(b"%PDF-1.4"));
}

#[test]
fn golden_document_eval_covers_office_and_pdf_formats() {
    let dir = tempdir().unwrap();
    let xlsx = dir.path().join("golden.xlsx");
    let docx = dir.path().join("golden.docx");
    let pptx = dir.path().join("golden.pptx");
    let pdf = dir.path().join("golden.pdf");

    let mut workbook = Workbook::new();
    let sheet = workbook.add_worksheet().set_name("Summary").unwrap();
    sheet.write_string(0, 0, "Metric").unwrap();
    sheet.write_number(0, 1, 42.0).unwrap();
    workbook.save(&xlsx).unwrap();
    create_docx(&docx, "Golden Doc", &["Verified paragraph".into()]).unwrap();
    create_pptx(
        &pptx,
        &[SlideSpec {
            title: "Golden Deck".into(),
            bullets: vec!["Verified slide".into()],
            notes: vec![],
        }],
    )
    .unwrap();
    create_text_pdf(&pdf, "Golden PDF", "Verified pdf").unwrap();

    let inspected = inspect_workbook(&xlsx, 5).unwrap();
    assert_eq!(inspected["sheets"][0]["name"], serde_json::json!("Summary"));
    assert_eq!(
        count_zip_parts(&pptx, "ppt/slides/slide", ".xml").unwrap(),
        1
    );
    assert_eq!(
        inspect_pdf_summary(&pdf, &crate::glass_pdf::hooks_for(None)).unwrap()["pageCount"],
        serde_json::json!(1)
    );

    let rt = tokio::runtime::Runtime::new().unwrap();
    for (path, expected) in [(&docx, "Verified paragraph"), (&pptx, "Verified slide")] {
        let result = rt
            .block_on(verify_artifact(path, &[expected.to_string()], false, None))
            .unwrap();
        assert!(result["ok"].as_bool().unwrap(), "{path:?} should verify");
    }
    let pdf_result = rt
        .block_on(verify_artifact(
            &pdf,
            &["Golden PDF".into(), "Verified pdf".into()],
            false,
            None,
        ))
        .unwrap();
    if let Some(error) = pdf_result["package"]["error"]
        .as_str()
        .filter(|error| crate::document_extract::pdfium_unavailable(error))
    {
        // The dependency-free suite must prove fail-closed behavior. The
        // focused real-PDFium CI gate rejects this marker and must exercise
        // the positive parse/extraction/text assertions below instead.
        assert_eq!(pdf_result["ok"], false, "{pdf_result}");
        assert_eq!(pdf_result["package"]["ok"], false);
        assert_eq!(pdf_result["extraction"]["ok"], false);
        let checks = pdf_result["expectedText"].as_array().unwrap();
        assert_eq!(checks.len(), 2);
        assert!(checks.iter().all(|check| check["found"] == false));
        eprintln!("UNVERIFIED: PDF golden correctly refused verification without PDFium: {error}");
    } else {
        assert_eq!(
            pdf_result["ok"], true,
            "{pdf:?} should verify: {pdf_result}"
        );
        assert_eq!(pdf_result["package"]["ok"], true);
        assert_eq!(pdf_result["extraction"]["ok"], true);
        let checks = pdf_result["expectedText"].as_array().unwrap();
        assert_eq!(checks.len(), 2);
        assert!(checks.iter().all(|check| check["found"] == true));
    }
}

#[test]
fn docx_edit_replaces_text_split_across_runs() {
    let dir = tempdir().unwrap();
    let source = dir.path().join("split.docx");
    let output = dir.path().join("split_v02.docx");
    write_docx_with_body(
        &source,
        r#"<w:p><w:r><w:rPr><w:b/></w:rPr><w:t>Old va</w:t></w:r><w:r><w:t>lue here</w:t></w:r></w:p>"#,
    );
    let rt = tokio::runtime::Runtime::new().unwrap();
    let result = edit_docx(
        &source,
        Some(&output),
        &[TextReplacement {
            find: "Old value".into(),
            replace: "New value".into(),
            occurrence: None,
        }],
        &[],
        &[],
        &[],
        false,
        None,
        None,
    )
    .unwrap();

    assert_eq!(result["replacementsApplied"], serde_json::json!(1));
    assert!(result["crossRunMatches"].as_u64().unwrap() >= 1);
    let text = rt
        .block_on(crate::document_extract::extract_local_document(
            &output.to_string_lossy(),
        ))
        .unwrap();
    assert!(text.contains("New value"), "extracted: {text}");
    assert!(text.contains("here"), "extracted: {text}");
    assert!(!text.contains("Old va"), "extracted: {text}");
    let mut archive = zip::ZipArchive::new(std::fs::File::open(&output).unwrap()).unwrap();
    let document_xml = zip_text(&mut archive, "word/document.xml").unwrap();
    assert!(document_xml.contains("<w:b/>"), "run formatting survives");
    assert!(
        document_xml.contains(r#"xml:space="preserve""#),
        "leading-space suffix run is preserved: {document_xml}"
    );
}

/// A tracked-changes edit whose every find text is split across runs
/// applies nothing — that is now a failure (no file written), and the
/// error must name the skipped find text plus the trackChanges
/// workaround so the model can self-correct.
#[test]
fn docx_edit_tracked_changes_report_cross_run_misses() {
    let dir = tempdir().unwrap();
    let source = dir.path().join("tracked_split.docx");
    let output = dir.path().join("tracked_split_v02.docx");
    write_docx_with_body(
        &source,
        r#"<w:p><w:r><w:t>Old va</w:t></w:r><w:r><w:t>lue</w:t></w:r></w:p>"#,
    );
    let error = edit_docx(
        &source,
        Some(&output),
        &[TextReplacement {
            find: "Old value".into(),
            replace: "New value".into(),
            occurrence: None,
        }],
        &[],
        &[],
        &[],
        true,
        None,
        None,
    )
    .expect_err("an all-skipped tracked edit must fail");

    assert!(
        error.contains("Old value"),
        "error names the skipped find text: {error}"
    );
    assert!(error.contains("NOT applied"), "error: {error}");
    assert!(
        error.contains("re-run without trackChanges"),
        "error teaches the workaround: {error}"
    );
    assert!(!output.exists(), "a no-op edit must not write a file");
}

/// Regression for the _v05 ghost-artifact incident: a docx_edit whose
/// 'find' strings match nothing must fail WITHOUT writing the derived
/// versioned copy — the unchanged copy used to be recorded as a real
/// artifact version, then deleted by the model as garbage, leaving a
/// transcript chip pointing at a missing file.
#[test]
fn docx_edit_no_matching_find_writes_no_file() {
    let dir = tempdir().unwrap();
    let source = dir.path().join("talking_points_v04.docx");
    let output = dir.path().join("talking_points_v05.docx");
    create_docx(&source, "Talking Points", &["Actual body text.".into()]).unwrap();
    let error = edit_docx(
        &source,
        Some(&output),
        &[TextReplacement {
            find: "Text that appears nowhere".into(),
            replace: "Replacement".into(),
            occurrence: None,
        }],
        &[],
        &[],
        &[],
        false,
        None,
        None,
    )
    .expect_err("a zero-match edit must fail");

    assert!(
        error.contains("No file was written"),
        "error says nothing was written: {error}"
    );
    assert!(
        error.contains("Text that appears nowhere"),
        "error names the unmatched find text: {error}"
    );
    assert!(!output.exists(), "a no-op edit must not write a file");
    // An edit with no operations at all is also refused, not copied.
    let error = edit_docx(
        &source,
        Some(&output),
        &[],
        &[],
        &[],
        &[],
        false,
        None,
        None,
    )
    .expect_err("an operation-free edit must fail");
    assert!(error.contains("No changes requested"), "error: {error}");
    assert!(!output.exists());
}

/// Same regression for pptx_edit: zero matched replacements fail
/// without writing the versioned copy.
#[test]
fn pptx_edit_no_matching_find_writes_no_file() {
    let dir = tempdir().unwrap();
    let source = dir.path().join("deck.pptx");
    let output = dir.path().join("deck_v02.pptx");
    create_pptx(
        &source,
        &[SlideSpec {
            title: "Roadmap".into(),
            bullets: vec!["Ship v2".into()],
            notes: vec![],
        }],
    )
    .unwrap();
    let error = edit_pptx(
        &source,
        &output,
        &[TextReplacement {
            find: "Text that appears nowhere".into(),
            replace: "Replacement".into(),
            occurrence: None,
        }],
    )
    .expect_err("a zero-match edit must fail");

    assert!(
        error.contains("No file was written"),
        "error says nothing was written: {error}"
    );
    assert!(!output.exists(), "a no-op edit must not write a file");
    let error = edit_pptx(&source, &output, &[]).expect_err("an operation-free edit must fail");
    assert!(error.contains("No changes requested"), "error: {error}");
    assert!(!output.exists());
}

#[test]
fn pptx_edit_replaces_text_split_across_runs() {
    let dir = tempdir().unwrap();
    let source = dir.path().join("split.pptx");
    let output = dir.path().join("split_v02.pptx");
    create_pptx(
        &source,
        &[SlideSpec {
            title: "Placeholder".into(),
            bullets: vec![],
            notes: vec![],
        }],
    )
    .unwrap();
    let slide_xml = r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?><p:sld xmlns:a="http://schemas.openxmlformats.org/drawingml/2006/main" xmlns:p="http://schemas.openxmlformats.org/presentationml/2006/main"><p:cSld><p:spTree><p:nvGrpSpPr><p:cNvPr id="1" name=""/><p:cNvGrpSpPr/><p:nvPr/></p:nvGrpSpPr><p:grpSpPr/><p:sp><p:nvSpPr><p:cNvPr id="2" name="Text"/><p:cNvSpPr txBox="1"/><p:nvPr/></p:nvSpPr><p:spPr/><p:txBody><a:bodyPr/><a:lstStyle/><a:p><a:r><a:rPr lang="en-US" sz="2800" b="1"/><a:t>Quarterly re</a:t></a:r><a:r><a:t>sults</a:t></a:r></a:p></p:txBody></p:sp></p:spTree></p:cSld><p:clrMapOvr><a:masterClrMapping/></p:clrMapOvr></p:sld>"#;
    add_zip_part(&source, "ppt/slides/slide1.xml", slide_xml.as_bytes()).unwrap();

    let result = edit_pptx(
        &source,
        &output,
        &[TextReplacement {
            find: "Quarterly results".into(),
            replace: "Annual results".into(),
            occurrence: None,
        }],
    )
    .unwrap();

    assert_eq!(result["replacementsApplied"], serde_json::json!(1));
    assert!(result["crossRunMatches"].as_u64().unwrap() >= 1);
    let rt = tokio::runtime::Runtime::new().unwrap();
    let text = rt
        .block_on(crate::document_extract::extract_local_document(
            &output.to_string_lossy(),
        ))
        .unwrap();
    assert!(text.contains("Annual results"), "extracted: {text}");
}

/// Occurrence targeting: N identical placeholders each receive
/// distinct text in ONE call, and every occurrence index refers to
/// the document as READ — earlier fills must not shift later targets.
#[test]
fn docx_edit_occurrence_fills_identical_placeholders_in_document_order() {
    let dir = tempdir().unwrap();
    let source = dir.path().join("brackets.docx");
    let output = dir.path().join("brackets_v02.docx");
    write_docx_with_body(
        &source,
        r#"<w:p><w:r><w:t>[]</w:t></w:r></w:p><w:p><w:r><w:t>[]</w:t></w:r></w:p><w:p><w:r><w:t>[]</w:t></w:r></w:p>"#,
    );
    let rt = tokio::runtime::Runtime::new().unwrap();
    let result = edit_docx(
        &source,
        Some(&output),
        &[
            TextReplacement {
                find: "[]".into(),
                replace: "First fill".into(),
                occurrence: Some(1),
            },
            TextReplacement {
                find: "[]".into(),
                replace: "Second fill".into(),
                occurrence: Some(2),
            },
            TextReplacement {
                find: "[]".into(),
                replace: "Third fill".into(),
                occurrence: Some(3),
            },
        ],
        &[],
        &[],
        &[],
        false,
        None,
        None,
    )
    .unwrap();

    assert_eq!(result["replacementsApplied"], serde_json::json!(3));
    let text = rt
        .block_on(crate::document_extract::extract_local_document(
            &output.to_string_lossy(),
        ))
        .unwrap();
    let first = text.find("First fill").expect("first fill");
    let second = text.find("Second fill").expect("second fill");
    let third = text.find("Third fill").expect("third fill");
    assert!(
        first < second && second < third,
        "fills land in document order: {text}"
    );
    assert!(!text.contains("[]"), "every placeholder is filled: {text}");
}

#[test]
fn docx_edit_occurrence_replaces_only_the_targeted_match() {
    let dir = tempdir().unwrap();
    let source = dir.path().join("middle.docx");
    let output = dir.path().join("middle_v02.docx");
    write_docx_with_body(
        &source,
        r#"<w:p><w:r><w:t>[]</w:t></w:r></w:p><w:p><w:r><w:t>[]</w:t></w:r></w:p><w:p><w:r><w:t>[]</w:t></w:r></w:p>"#,
    );
    let rt = tokio::runtime::Runtime::new().unwrap();
    let result = edit_docx(
        &source,
        Some(&output),
        &[TextReplacement {
            find: "[]".into(),
            replace: "Only the second".into(),
            occurrence: Some(2),
        }],
        &[],
        &[],
        &[],
        false,
        None,
        None,
    )
    .unwrap();

    assert_eq!(result["replacementsApplied"], serde_json::json!(1));
    let text = rt
        .block_on(crate::document_extract::extract_local_document(
            &output.to_string_lossy(),
        ))
        .unwrap();
    assert_eq!(
        text.matches("[]").count(),
        2,
        "other matches untouched: {text}"
    );
    let filled = text.find("Only the second").expect("targeted fill");
    assert!(
        text.find("[]").expect("first bracket") < filled
            && filled < text.rfind("[]").expect("last bracket"),
        "the middle occurrence was the one replaced: {text}"
    );
}

/// An occurrence past the match count must fail BEFORE writing —
/// even when another replacement in the same call did apply — and the
/// error must carry the document's actual count.
#[test]
fn docx_edit_occurrence_beyond_match_count_teaches_the_actual_count() {
    let dir = tempdir().unwrap();
    let source = dir.path().join("short.docx");
    let output = dir.path().join("short_v02.docx");
    write_docx_with_body(
        &source,
        r#"<w:p><w:r><w:t>Intro</w:t></w:r></w:p><w:p><w:r><w:t>[]</w:t></w:r></w:p><w:p><w:r><w:t>[]</w:t></w:r></w:p>"#,
    );
    let error = edit_docx(
        &source,
        Some(&output),
        &[
            TextReplacement {
                find: "Intro".into(),
                replace: "Introduction".into(),
                occurrence: None,
            },
            TextReplacement {
                find: "[]".into(),
                replace: "Never lands".into(),
                occurrence: Some(5),
            },
        ],
        &[],
        &[],
        &[],
        false,
        None,
        None,
    )
    .expect_err("an out-of-range occurrence must fail");

    assert!(error.contains("No file was written"), "{error}");
    assert!(error.contains("occurrence 5"), "names the target: {error}");
    assert!(
        error.contains("only 2 occurrence(s)"),
        "reports the actual count: {error}"
    );
    assert!(!output.exists(), "an occurrence miss must not write a file");
}

#[test]
fn docx_edit_occurrence_targets_cross_run_matches() {
    let dir = tempdir().unwrap();
    let source = dir.path().join("split_occurrence.docx");
    let output = dir.path().join("split_occurrence_v02.docx");
    write_docx_with_body(
        &source,
        r#"<w:p><w:r><w:t>Old va</w:t></w:r><w:r><w:t>lue</w:t></w:r></w:p><w:p><w:r><w:t>Old va</w:t></w:r><w:r><w:t>lue</w:t></w:r></w:p>"#,
    );
    let rt = tokio::runtime::Runtime::new().unwrap();
    let result = edit_docx(
        &source,
        Some(&output),
        &[TextReplacement {
            find: "Old value".into(),
            replace: "New value".into(),
            occurrence: Some(2),
        }],
        &[],
        &[],
        &[],
        false,
        None,
        None,
    )
    .unwrap();

    assert_eq!(result["replacementsApplied"], serde_json::json!(1));
    assert_eq!(result["crossRunMatches"], serde_json::json!(1));
    let text = rt
        .block_on(crate::document_extract::extract_local_document(
            &output.to_string_lossy(),
        ))
        .unwrap();
    let lines: Vec<&str> = text.lines().collect();
    assert_eq!(lines[0], "Old value", "first split match untouched: {text}");
    assert_eq!(lines[1], "New value", "second split match replaced: {text}");
}

/// Occurrence indices must count matches in the same order
/// document_read joins DOCX parts (alphabetical: comments BEFORE the
/// body). A model that derives "occurrence 2" from reading must hit
/// the same match when editing.
#[test]
fn docx_edit_occurrence_counts_in_document_read_order_with_comments() {
    let dir = tempdir().unwrap();
    let source = dir.path().join("commented.docx");
    let output = dir.path().join("commented_v02.docx");
    write_docx_with_body(
        &source,
        r#"<w:p><w:r><w:t>Alpha TBD</w:t></w:r></w:p><w:p><w:r><w:t>Beta TBD</w:t></w:r></w:p>"#,
    );
    add_zip_part(
        &source,
        "word/comments.xml",
        br#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?><w:comments xmlns:w="http://schemas.openxmlformats.org/wordprocessingml/2006/main"><w:comment w:id="1" w:author="Reviewer"><w:p><w:r><w:t>Comment TBD</w:t></w:r></w:p></w:comment></w:comments>"#,
    )
    .unwrap();
    let rt = tokio::runtime::Runtime::new().unwrap();
    // Pin the invariant the editor mirrors: document_read joins the
    // comment part before the body.
    let read_text = rt
        .block_on(crate::document_extract::extract_local_document(
            &source.to_string_lossy(),
        ))
        .unwrap();
    assert!(
        read_text.find("Comment TBD").expect("comment text")
            < read_text.find("Alpha TBD").expect("body text"),
        "document_read joins comments before the body: {read_text}"
    );

    let result = edit_docx(
        &source,
        Some(&output),
        &[TextReplacement {
            find: "TBD".into(),
            replace: "DONE".into(),
            occurrence: Some(2),
        }],
        &[],
        &[],
        &[],
        false,
        None,
        None,
    )
    .unwrap();

    assert_eq!(result["replacementsApplied"], serde_json::json!(1));
    let text = rt
        .block_on(crate::document_extract::extract_local_document(
            &output.to_string_lossy(),
        ))
        .unwrap();
    assert!(
        text.contains("Alpha DONE"),
        "occurrence 2 in document_read order is the FIRST body match: {text}"
    );
    assert!(text.contains("Comment TBD"), "comment untouched: {text}");
    assert!(
        text.contains("Beta TBD"),
        "second body match untouched: {text}"
    );
}

/// A targeted occurrence that lands inside a footnote (counted by
/// document_read, uneditable by docx_edit) must fail before writing
/// with the editable occurrence indices as the teaching payload.
#[test]
fn docx_edit_footnote_occurrence_teaches_editable_targets() {
    let dir = tempdir().unwrap();
    let source = dir.path().join("footnoted.docx");
    let output = dir.path().join("footnoted_v02.docx");
    write_docx_with_body(
        &source,
        r#"<w:p><w:r><w:t>Alpha TBD</w:t></w:r></w:p><w:p><w:r><w:t>Beta TBD</w:t></w:r></w:p>"#,
    );
    add_zip_part(
        &source,
        "word/footnotes.xml",
        br#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?><w:footnotes xmlns:w="http://schemas.openxmlformats.org/wordprocessingml/2006/main"><w:footnote w:id="2"><w:p><w:r><w:t>Footnote TBD</w:t></w:r></w:p></w:footnote></w:footnotes>"#,
    )
    .unwrap();
    let error = edit_docx(
        &source,
        Some(&output),
        &[TextReplacement {
            find: "TBD".into(),
            replace: "Never lands".into(),
            occurrence: Some(3),
        }],
        &[],
        &[],
        &[],
        false,
        None,
        None,
    )
    .expect_err("a footnote-targeted occurrence must fail");

    assert!(error.contains("occurrence 3"), "names the target: {error}");
    assert!(
        error.contains("inside a footnote"),
        "names the uneditable part: {error}"
    );
    assert!(
        error.contains("target occurrence 1 or 2"),
        "teaches the editable occurrences: {error}"
    );
    assert!(
        !output.exists(),
        "a footnote-targeted occurrence must not write a file"
    );
}

#[test]
fn pptx_edit_occurrence_counts_across_slides_in_deck_order() {
    let dir = tempdir().unwrap();
    let source = dir.path().join("deck_occurrence.pptx");
    let output = dir.path().join("deck_occurrence_v02.pptx");
    create_pptx(
        &source,
        &[
            SlideSpec {
                title: "One".into(),
                bullets: vec!["[]".into()],
                notes: vec![],
            },
            SlideSpec {
                title: "Two".into(),
                bullets: vec!["[]".into()],
                notes: vec![],
            },
        ],
    )
    .unwrap();

    let result = edit_pptx(
        &source,
        &output,
        &[TextReplacement {
            find: "[]".into(),
            replace: "Slide two fill".into(),
            occurrence: Some(2),
        }],
    )
    .unwrap();

    assert_eq!(result["replacementsApplied"], serde_json::json!(1));
    let rt = tokio::runtime::Runtime::new().unwrap();
    let text = rt
        .block_on(crate::document_extract::extract_local_document(
            &output.to_string_lossy(),
        ))
        .unwrap();
    assert_eq!(text.matches("[]").count(), 1, "slide 1 untouched: {text}");
    assert!(
        text.find("[]").expect("slide 1 bracket")
            < text.find("Slide two fill").expect("slide 2 fill"),
        "the second occurrence in deck order was replaced: {text}"
    );
}

#[test]
fn artifact_verify_attaches_render_png_when_renderer_available() {
    let dir = tempdir().unwrap();
    let pdf = dir.path().join("render.pdf");
    create_text_pdf(&pdf, "Render", "Visible text").unwrap();
    let rt = tokio::runtime::Runtime::new().unwrap();
    let result = rt
        .block_on(verify_artifact(&pdf, &[], true, Some(dir.path())))
        .unwrap();
    if result["render"]["status"] != serde_json::json!("rendered") {
        // Only a missing PDFium library excuses the GlassPDF render; named
        // so the real-dylib gates fail if this arm ever runs there.
        let error = result["render"]["error"].as_str().unwrap_or_default();
        assert!(
            crate::document_extract::pdfium_unavailable(error),
            "the render failed with PDFium present: {}",
            result["render"]
        );
        eprintln!("Skipping the render attachment check: PDFium unavailable: {error}");
        return;
    }

    let images = artifact_render_images(&result).expect("rendered PNG should attach");
    assert_eq!(images[0].media_type, "image/png");
    assert!(!images[0].data.is_empty());
}

/// Teaching-error contract shared with spreadsheet_model_tools: a
/// validation failure must name every offending field AND show a
/// worked example call.
fn assert_teaches(error: &str, field: &str) {
    assert!(error.contains(field), "error should name {field}: {error}");
    assert!(
        error.contains("example call:"),
        "error should show the example call: {error}"
    );
}

#[test]
fn artifact_verify_missing_path_teaches_with_example() {
    let error = parse_artifact_verify_input(&serde_json::json!({})).expect_err("no path");
    assert_teaches(&error, "'path'");
    assert!(
        error.contains(ARTIFACT_VERIFY_EXAMPLE),
        "teaches the worked example: {error}"
    );
}

#[test]
fn artifact_verify_folds_aliases_and_bare_string_probe() {
    // The GLM failure class: models guess 'file'/'document'/'target'
    // for the deferred schema. Screenshot folds onto the render flag;
    // a bare expected_text string becomes one containment probe.
    let parsed = parse_artifact_verify_input(&serde_json::json!({
        "file": "report.docx",
        "screenshot": true,
        "expected_text": "Q2 Revenue",
    }))
    .expect("aliases should parse");
    assert_eq!(parsed.path, "report.docx");
    assert!(parsed.render);
    assert_eq!(parsed.expected_text, vec!["Q2 Revenue".to_string()]);

    for alias in ["document", "target"] {
        let parsed = parse_artifact_verify_input(&serde_json::json!({ alias: "deck.pptx" }))
            .unwrap_or_else(|error| panic!("'{alias}' should fold onto path: {error}"));
        assert_eq!(parsed.path, "deck.pptx");
    }
}

#[test]
fn artifact_verify_reports_every_problem_at_once() {
    let error = parse_artifact_verify_input(&serde_json::json!({
        "expectedText": [{"not": "a string"}],
    }))
    .expect_err("multiple problems");
    assert_teaches(&error, "'path'");
    assert_teaches(&error, "'expectedText'[0]");
}

/// F3 contract shared with the other office tools: the taught example
/// must round-trip through its own parser, or the teaching lies.
#[test]
fn artifact_verify_taught_example_round_trips() {
    let call: serde_json::Value = serde_json::from_str(ARTIFACT_VERIFY_EXAMPLE)
        .expect("artifact_verify example is invalid JSON");
    let parsed = parse_artifact_verify_input(&call)
        .unwrap_or_else(|error| panic!("taught example must validate: {error}"));
    assert_eq!(parsed.path, "report.pdf");
    assert_eq!(parsed.expected_text, vec!["Q2 Revenue".to_string()]);
    assert!(parsed.render);
    assert_eq!(parsed.output_dir, None);
}

#[tokio::test]
async fn artifact_verify_execute_surfaces_teaching_errors() {
    let tool = ArtifactVerifyTool::with_cwd(Arc::new(Mutex::new(FileSandbox::new())), None);
    let result = tool.execute(serde_json::json!({})).await;
    assert!(!result.success);
    let error = result.error.unwrap_or_default();
    assert_teaches(&error, "'path'");
}

#[test]
fn docx_edit_missing_path_and_output_teaches_both_call_shapes() {
    let error = parse_docx_edit_input(&serde_json::json!({})).expect_err("no path");
    assert_teaches(&error, "'path'");
    assert_teaches(&error, "'outputPath'");
    assert!(error.contains(DOCX_EDIT_EXAMPLE), "teaches edit: {error}");
    assert!(
        error.contains(DOCX_CREATE_EXAMPLE),
        "teaches create: {error}"
    );
}

#[test]
fn docx_edit_reports_every_problem_at_once() {
    let error = parse_docx_edit_input(&serde_json::json!({
        "replacements": [{"find": "Old"}],
        "comments": [{"author": "GlassWork"}],
    }))
    .expect_err("multiple problems");
    assert_teaches(&error, "'path'");
    assert_teaches(&error, "replacements[0]");
    assert_teaches(&error, "comments[0]");
}

#[test]
fn docx_edit_create_parses_without_replacements_key() {
    // Regression: the old serde path deserialized an absent
    // 'replacements' key as Value::Null and rejected the whole call
    // ("invalid type: null, expected a sequence"), breaking plain
    // document creation.
    let parsed = parse_docx_edit_input(&serde_json::json!({
        "outputPath": "report.docx",
        "paragraphs": ["Revenue grew 12%."],
    }))
    .expect("creation without replacements should parse");
    assert_eq!(parsed.output_path.as_deref(), Some("report.docx"));
    assert!(parsed.replacements.is_empty());
    assert_eq!(
        parsed
            .paragraphs
            .iter()
            .map(|p| p.text.as_str())
            .collect::<Vec<_>>(),
        vec!["Revenue grew 12%."]
    );
}

#[test]
fn docx_edit_accepts_file_and_output_aliases() {
    for (path_key, output_key) in [
        ("file", "output"),
        ("document", "output_path"),
        ("source", "outputFile"),
    ] {
        let parsed = parse_docx_edit_input(&serde_json::json!({
            path_key: "draft.docx",
            output_key: "draft_v02.docx",
        }))
        .unwrap_or_else(|error| panic!("{path_key}/{output_key} aliases should parse: {error}"));
        assert_eq!(parsed.path.as_deref(), Some("draft.docx"));
        assert_eq!(parsed.output_path.as_deref(), Some("draft_v02.docx"));
    }
}

#[test]
fn docx_edit_folds_string_content_onto_paragraphs() {
    let parsed = parse_docx_edit_input(&serde_json::json!({
        "outputPath": "memo.docx",
        "content": "First paragraph\nSecond paragraph",
    }))
    .expect("string content should parse");
    assert_eq!(
        parsed
            .paragraphs
            .iter()
            .map(|p| p.text.clone())
            .collect::<Vec<_>>(),
        vec![
            "First paragraph".to_string(),
            "Second paragraph".to_string()
        ]
    );
}

#[test]
fn docx_edit_replacement_entries_accept_aliases_and_reject_empty_find() {
    let parsed = parse_docx_edit_input(&serde_json::json!({
        "path": "draft.docx",
        "replacements": [{"from": "Old", "to": "New"}],
    }))
    .expect("from/to aliases should parse");
    assert_eq!(parsed.replacements[0].find, "Old");
    assert_eq!(parsed.replacements[0].replace, "New");

    let error = parse_docx_edit_input(&serde_json::json!({
        "path": "draft.docx",
        "replacements": [{"find": "", "replace": "New"}],
    }))
    .expect_err("empty find must be rejected");
    assert_teaches(&error, "replacements[0]");
}

#[test]
fn docx_edit_replacement_occurrence_parses_lenient_spellings() {
    let parsed = parse_docx_edit_input(&serde_json::json!({
        "path": "draft.docx",
        "replacements": [
            {"find": "[]", "replace": "A", "occurrence": 1},
            {"find": "[]", "replace": "B", "occurrence": "2"},
            {"find": "[]", "replace": "C", "nth": 3.0},
        ],
    }))
    .expect("occurrence spellings should parse");
    assert_eq!(parsed.replacements[0].occurrence, Some(1));
    assert_eq!(parsed.replacements[1].occurrence, Some(2));
    assert_eq!(parsed.replacements[2].occurrence, Some(3));

    let parsed = parse_pptx_edit_input(&serde_json::json!({
        "path": "deck.pptx",
        "replacements": [{"find": "[]", "replace": "A", "occurrence": 2}],
    }))
    .expect("pptx occurrence should parse");
    assert_eq!(parsed.replacements[0].occurrence, Some(2));
}

#[test]
fn docx_edit_replacement_occurrence_rejects_invalid_and_ambiguous_targets() {
    for invalid in [serde_json::json!(0), serde_json::json!("x")] {
        let error = parse_docx_edit_input(&serde_json::json!({
            "path": "draft.docx",
            "replacements": [{"find": "[]", "replace": "A", "occurrence": invalid}],
        }))
        .expect_err("invalid occurrence must be rejected");
        assert_teaches(&error, "replacements[0]");
        assert!(error.contains("1-based"), "teaches the contract: {error}");
    }

    let error = parse_docx_edit_input(&serde_json::json!({
        "path": "draft.docx",
        "replacements": [
            {"find": "[]", "replace": "A", "occurrence": 2},
            {"find": "[]", "replace": "B", "occurrence": 2},
        ],
    }))
    .expect_err("duplicate targets must be rejected");
    assert_teaches(&error, "replacements[1]");
    assert!(error.contains("twice"), "{error}");

    let error = parse_docx_edit_input(&serde_json::json!({
        "path": "draft.docx",
        "trackChanges": true,
        "replacements": [{"find": "[]", "replace": "A", "occurrence": 1}],
    }))
    .expect_err("occurrence with trackChanges must be rejected");
    assert!(
        error.contains("not supported with 'trackChanges'"),
        "{error}"
    );
}

/// A replace-all entry plus occurrence-targeted entries for the SAME
/// find is order-dependent (whichever applies first consumes the
/// other's matches); the parse must reject the mix with the fix.
#[test]
fn docx_edit_rejects_mixed_replace_all_and_occurrence_targets() {
    let error = parse_docx_edit_input(&serde_json::json!({
        "path": "draft.docx",
        "replacements": [
            {"find": "[]", "replace": "A"},
            {"find": "[]", "replace": "B", "occurrence": 2},
        ],
    }))
    .expect_err("mixed targeting for one find must be rejected");
    assert_teaches(&error, "replacements[1]");
    assert!(
        error.contains("mixes occurrence-targeted and replace-all entries"),
        "{error}"
    );
    assert!(
        error.contains("target every occurrence explicitly or use replace-all alone"),
        "teaches the fix: {error}"
    );

    // The reversed order is the same ambiguity.
    let error = parse_docx_edit_input(&serde_json::json!({
        "path": "draft.docx",
        "replacements": [
            {"find": "[]", "replace": "B", "occurrence": 2},
            {"find": "[]", "replace": "A"},
        ],
    }))
    .expect_err("mixed targeting for one find must be rejected");
    assert_teaches(&error, "replacements[1]");

    // Different find strings may mix targeting styles freely.
    parse_docx_edit_input(&serde_json::json!({
        "path": "draft.docx",
        "replacements": [
            {"find": "[]", "replace": "A", "occurrence": 1},
            {"find": "TBD", "replace": "Done"},
        ],
    }))
    .expect("distinct finds with different styles should parse");
}

#[tokio::test]
async fn docx_edit_execute_surfaces_teaching_errors() {
    let tool = DocxEditTool::with_cwd(Arc::new(Mutex::new(FileSandbox::new())), None);
    let result = tool.execute(serde_json::json!({})).await;
    assert!(!result.success);
    let error = result.error.unwrap_or_default();
    assert_teaches(&error, "'path'");
}

#[test]
fn pptx_edit_missing_path_and_output_teaches_both_call_shapes() {
    let error = parse_pptx_edit_input(&serde_json::json!({})).expect_err("no path");
    assert_teaches(&error, "'path'");
    assert_teaches(&error, "'outputPath'");
    assert!(error.contains(PPTX_EDIT_EXAMPLE), "teaches edit: {error}");
    assert!(
        error.contains(PPTX_CREATE_EXAMPLE),
        "teaches create: {error}"
    );
}

#[test]
fn pptx_edit_missing_slide_titles_teach_with_index() {
    let error = parse_pptx_edit_input(&serde_json::json!({
        "outputPath": "deck.pptx",
        "slides": [{"bullets": ["No title"]}],
    }))
    .expect_err("slide without title");
    assert_teaches(&error, "slides[0]");
}

#[test]
fn pptx_edit_slide_aliases_and_string_bullets_parse() {
    let parsed = parse_pptx_edit_input(&serde_json::json!({
        "file": "deck.pptx",
        "output": "deck_v02.pptx",
        "replacements": [{"find": "Old", "replace": "New"}],
    }))
    .expect("path aliases should parse");
    assert_eq!(parsed.path.as_deref(), Some("deck.pptx"));
    assert_eq!(parsed.output_path.as_deref(), Some("deck_v02.pptx"));

    let parsed = parse_pptx_edit_input(&serde_json::json!({
        "output": "deck.pptx",
        "slides": [{"heading": "Roadmap", "points": "Ship v2\nMeasure"}],
    }))
    .expect("slide aliases should parse");
    assert_eq!(parsed.output_path.as_deref(), Some("deck.pptx"));
    assert_eq!(parsed.slides[0].title, "Roadmap");
    assert_eq!(
        parsed.slides[0].bullets,
        vec!["Ship v2".to_string(), "Measure".to_string()]
    );
}

/// inspect publishes the runs a run_start/run_end range indexes, per
/// paragraph, bounded like the paragraph text; and the parser folds the
/// camelCase a model copies from inspect's neighbours onto the core's
/// snake_case anchor before serde refuses it as unknown.
#[test]
fn document_read_publishes_runs_and_docx_edit_folds_camel_case_anchor_keys() {
    let fixtures = Path::new(env!("CARGO_MANIFEST_DIR")).join("fixtures/docx");
    let tool = super::document_tools::DocumentReadTool::with_cwd(
        Arc::new(Mutex::new(FileSandbox::for_workspace(vec![
            fixtures.clone()
        ]))),
        None,
    );
    let rt = tokio::runtime::Runtime::new().unwrap();
    let result = rt.block_on(tool.execute(serde_json::json!({
        "path": fixtures.join("report.docx").to_string_lossy(),
    })));
    let body: serde_json::Value = serde_json::from_str(result.output.as_deref().unwrap()).unwrap();
    let anchors = body["docx"]["anchors"].as_array().unwrap();
    let intro = anchors
        .iter()
        .find(|item| {
            item["text"]
                .as_str()
                .unwrap()
                .starts_with("This document exercises")
        })
        .unwrap();
    assert_eq!(intro["runCount"], 6);
    assert_eq!(intro["runsTruncated"], false);
    assert_eq!(intro["runs"][1]["text"], "retained-package reader");
    assert_eq!(intro["runs"][1]["bold"], true);
    assert_eq!(intro["runs"][1]["index"], 1);
    let reviewed = anchors
        .iter()
        .find(|item| {
            item["commentIds"]
                .as_array()
                .unwrap()
                .contains(&serde_json::json!("0"))
        })
        .unwrap();
    assert_eq!(reviewed["runs"][1]["change"]["kind"], "deleted");
    assert_eq!(reviewed["runs"][1]["change"]["author"], "Reviewer");
    let link = &body["docx"]["links"][0]["anchor"];
    assert_eq!(link["run_start"], 1);
    assert_eq!(link["run_end"], 2);
    assert!(intro["markChange"].is_null());
    // A tracked paragraph mark is visible next to the runs, so the model
    // can predict that only a whole-document review merges it.
    let result = rt.block_on(tool.execute(serde_json::json!({
        "path": fixtures.join("review.docx").to_string_lossy(),
    })));
    let body: serde_json::Value = serde_json::from_str(result.output.as_deref().unwrap()).unwrap();
    let joined = body["docx"]["anchors"]
        .as_array()
        .unwrap()
        .iter()
        .find(|item| item["text"].as_str().unwrap().starts_with("Joined first"))
        .unwrap();
    assert_eq!(joined["markChange"]["kind"], "deleted");
    assert_eq!(joined["markChange"]["author"], "Reviewer");
    // A text box Word saved twice lists each line twice; the model sees
    // which copy edits address and which is the legacy twin.
    let result = rt.block_on(tool.execute(serde_json::json!({
        "path": fixtures.join("alternatecontent-textbox.docx").to_string_lossy(),
    })));
    let body: serde_json::Value = serde_json::from_str(result.output.as_deref().unwrap()).unwrap();
    let copies = body["docx"]["anchors"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|item| item["text"] == "Margins held steady.")
        .map(|item| item["alternate"].clone())
        .collect::<Vec<_>>();
    assert_eq!(
        copies,
        [
            serde_json::json!({"branch": "choice", "twin_ordinal": 7}),
            serde_json::json!({"branch": "fallback", "twin_ordinal": 3}),
        ]
    );
    assert!(intro["alternate"].is_null());

    let parsed = parse_docx_edit_input(&serde_json::json!({
        "path": "report.docx",
        "edits": [
            {"op": "set_paragraph_text", "anchor": {"kind": "docx", "part": "word/document.xml", "paragraphId": "P1", "runStart": 1, "runEnd": 2}, "text": "x"},
            {"op": "insert_paragraph", "after": {"kind": "docx", "part": "word/document.xml", "paragraphId": "P1"}, "text": "y"},
        ],
    }))
    .expect("camelCase anchor keys fold onto the wire shape");
    match &parsed.edits[0] {
        crate::glass_docx::DocxOperation::SetParagraphText { anchor, .. } => {
            assert_eq!(anchor.paragraph_id.as_deref(), Some("P1"));
            assert_eq!((anchor.run_start, anchor.run_end), (Some(1), Some(2)));
        }
        other => panic!("{other:?}"),
    }
    match &parsed.edits[1] {
        crate::glass_docx::DocxOperation::InsertParagraph {
            after: Some(after), ..
        } => {
            assert_eq!(after.paragraph_id.as_deref(), Some("P1"));
        }
        other => panic!("{other:?}"),
    }
    let error = parse_docx_edit_input(&serde_json::json!({
        "path": "report.docx",
        "edits": [{"op": "set_paragraph_text", "anchor": {"kind": "docx", "part": "word/document.xml", "runOffset": 1}, "text": "x"}],
    }))
    .expect_err("an unknown anchor field is refused, not dropped");
    assert!(error.contains("runOffset"), "{error}");
}

/// The facade writes only what the reader facade would: a review whose
/// filter matched nothing leaves no `_vNN` file and teaches the authors
/// present; a transaction whose reopen check fails leaves no file either.
#[test]
fn docx_edit_writes_nothing_for_a_review_that_matches_nothing_or_fails_verification() {
    let dir = tempdir().unwrap();
    let source = dir.path().join("report.docx");
    std::fs::copy(
        Path::new(env!("CARGO_MANIFEST_DIR")).join("fixtures/docx/report.docx"),
        &source,
    )
    .unwrap();
    let output = dir.path().join("report_v02.docx");
    let miss = crate::glass_docx::DocxOperation::AcceptChanges {
        scope: None,
        by_author: Some("reviewer".to_string()),
    };
    let error = edit_docx(
        &source,
        Some(&output),
        &[],
        &[miss],
        &[],
        &[],
        false,
        None,
        None,
    )
    .unwrap_err();
    assert!(error.starts_with("Nothing was written"), "{error}");
    assert!(
        error.contains("2 tracked change(s) remain") && error.contains("[\"Reviewer\"]"),
        "{error}"
    );
    assert!(!output.exists());

    // A tracked insertion rejected by the same transaction cannot be
    // verified as the insertion it recorded; nothing lands on disk.
    let edits = vec![
        crate::glass_docx::DocxOperation::InsertParagraph {
            after: None,
            text: "Added then rejected".to_string(),
            style: None,
        },
        crate::glass_docx::DocxOperation::RejectChanges {
            scope: None,
            by_author: Some("Analyst".to_string()),
        },
    ];
    let error = edit_docx(
        &source,
        Some(&output),
        &[],
        &edits,
        &[],
        &[],
        true,
        Some("Analyst"),
        None,
    )
    .unwrap_err();
    assert!(error.starts_with("Nothing was written"), "{error}");
    assert!(
        error.contains("failed 1 check(s)") && error.contains("step 1 (insert_paragraph)"),
        "{error}"
    );
    assert!(!output.exists());

    // The same edits accepted instead verify and write.
    let edits = vec![
        edits[0].clone(),
        crate::glass_docx::DocxOperation::AcceptChanges {
            scope: None,
            by_author: Some("Analyst".to_string()),
        },
    ];
    let result = edit_docx(
        &source,
        Some(&output),
        &[],
        &edits,
        &[],
        &[],
        true,
        Some("Analyst"),
        None,
    )
    .unwrap();
    assert_eq!(result["receipt"]["verification"]["passed"], true);
    assert_eq!(result["receipt"]["steps"][1]["changes"]["remaining"], 2);
    assert!(output.exists());
}

/// The review ops reach docx_edit through the same parser: scope is an
/// anchor (folded like every other anchor), byAuthor folds onto the wire
/// key, and an unknown key inside the op is refused by name.
#[test]
fn docx_edit_parses_review_operations_and_folds_their_camel_case_keys() {
    let parsed = parse_docx_edit_input(&serde_json::json!({
        "path": "report.docx",
        "edits": [
            {"op": "accept_changes", "scope": null, "byAuthor": "Reviewer"},
            {"op": "reject_changes", "scope": {"kind": "docx", "part": "word/document.xml", "paragraphId": "P1"}, "by_author": null},
        ],
    }))
    .expect("review ops parse");
    match &parsed.edits[0] {
        crate::glass_docx::DocxOperation::AcceptChanges { scope, by_author } => {
            assert!(scope.is_none());
            assert_eq!(by_author.as_deref(), Some("Reviewer"));
        }
        other => panic!("{other:?}"),
    }
    match &parsed.edits[1] {
        crate::glass_docx::DocxOperation::RejectChanges {
            scope: Some(scope),
            by_author: None,
        } => assert_eq!(scope.paragraph_id.as_deref(), Some("P1")),
        other => panic!("{other:?}"),
    }
    let error = parse_docx_edit_input(&serde_json::json!({
        "path": "report.docx",
        "edits": [{"op": "accept_changes", "author": "Reviewer"}],
    }))
    .expect_err("'author' inside a review op is not a filter");
    assert!(
        error.contains("author") && error.contains("accept_changes"),
        "{error}"
    );
}

/// F4 regression: edits ignore 'paragraphs', so path+paragraphs used to
/// copy the file unchanged and report success. The parser must teach
/// 'appendParagraphs' (the field edit_docx honors) instead.
#[test]
fn docx_edit_with_path_and_paragraphs_teaches_append_paragraphs() {
    let error = parse_docx_edit_input(&serde_json::json!({
        "path": "draft.docx",
        "paragraphs": ["Silently dropped before"],
    }))
    .expect_err("path+paragraphs must not silently drop content");
    assert_teaches(&error, "'paragraphs'");
    assert_teaches(&error, "'appendParagraphs'");

    let parsed = parse_docx_edit_input(&serde_json::json!({
        "path": "draft.docx",
        "appendParagraphs": ["Appendix"],
    }))
    .expect("path+appendParagraphs is the supported edit shape");
    assert_eq!(
        parsed
            .append_paragraphs
            .iter()
            .map(|p| p.text.as_str())
            .collect::<Vec<_>>(),
        vec!["Appendix"]
    );
}

/// F4 regression: edit_pptx cannot append slides, so path+slides used to
/// copy the deck unchanged and report success. The parser must teach the
/// truthful edit vocabulary: typed 'edits' (every operation) or exact
/// 'replacements'.
#[test]
fn pptx_edit_with_path_and_slides_teaches_edits_and_replacements() {
    let error = parse_pptx_edit_input(&serde_json::json!({
        "path": "deck.pptx",
        "slides": [{"title": "New slide"}],
    }))
    .expect_err("path+slides must not silently drop content");
    assert_teaches(&error, "'slides'");
    assert_teaches(&error, "'replacements'");
    assert_teaches(&error, "'edits'");
    let operations = pptx_edit_operations();
    assert!(operations.len() >= 22, "{operations:?}");
    for operation in operations {
        assert_teaches(&error, &operation);
    }
}

/// F3: every taught worked example must round-trip through its own
/// parser, or a teaching error teaches a lie (spreadsheet precedent:
/// every_taught_operation_example_parses).
#[test]
fn every_taught_docx_and_pptx_example_parses() {
    for (name, example) in [("edit", DOCX_EDIT_EXAMPLE), ("create", DOCX_CREATE_EXAMPLE)] {
        let call: serde_json::Value = serde_json::from_str(example)
            .unwrap_or_else(|error| panic!("docx {name} example is invalid JSON: {error}"));
        parse_docx_edit_input(&call)
            .unwrap_or_else(|error| panic!("docx {name} taught example must validate: {error}"));
    }
    for (name, example) in [("edit", PPTX_EDIT_EXAMPLE), ("create", PPTX_CREATE_EXAMPLE)] {
        let call: serde_json::Value = serde_json::from_str(example)
            .unwrap_or_else(|error| panic!("pptx {name} example is invalid JSON: {error}"));
        parse_pptx_edit_input(&call)
            .unwrap_or_else(|error| panic!("pptx {name} taught example must validate: {error}"));
    }
}

/// F3: each pdf_export action example must validate and resolve to the
/// action it is taught for.
#[test]
fn every_taught_pdf_export_example_parses_to_its_action() {
    for (name, _, example) in PDF_EXPORT_ACTIONS {
        let call: serde_json::Value = serde_json::from_str(example)
            .unwrap_or_else(|error| panic!("{name} example is invalid JSON: {error}"));
        let (action, _) = parse_pdf_export_input(&call)
            .unwrap_or_else(|error| panic!("{name} taught example must validate: {error}"));
        assert_eq!(&action, name, "example action must match the taught one");
    }
}

#[test]
fn pdf_export_unknown_or_missing_action_lists_known_actions_and_the_canonical_editors() {
    for input in [
        serde_json::json!({"action": "explode"}),
        serde_json::json!({"path": "report.pdf"}),
    ] {
        let error = parse_pdf_export_input(&input).expect_err("no such action");
        assert!(error.contains("Unsupported pdf_export action"), "{error}");
        assert_teaches(&error, "merge");
        assert_teaches(&error, "apply_pdf_edits");
    }
}

#[test]
fn pdf_export_missing_fields_report_all_at_once() {
    let error = parse_pdf_export_input(&serde_json::json!({"action": "merge"}))
        .expect_err("missing merge fields");
    assert_teaches(&error, "'paths'");
    assert_teaches(&error, "'outputPath'");
    assert!(error.contains("merge example call"), "{error}");
    let error = parse_pdf_export_input(
        &serde_json::json!({"action": "create_pdf_from_html", "outputPath": "b.pdf"}),
    )
    .unwrap_err();
    assert!(error.contains("Missing 'html'"), "{error}");
}

#[test]
fn pdf_export_accepts_aliases_camel_actions_and_string_page_caps() {
    let (action, normalized) = parse_pdf_export_input(&serde_json::json!({
        "operation": "createPdfFromHtml",
        "output": "letter.pdf",
        "html": "<p>x</p>",
    }))
    .expect("aliases should parse");
    assert_eq!(action, "create_pdf_from_html");
    assert_eq!(normalized["outputPath"], serde_json::json!("letter.pdf"));

    let (action, normalized) = parse_pdf_export_input(&serde_json::json!({
        "action": "OCR",
        "document": "scan.pdf",
        "output_path": "scan.txt",
        "max_pages": "3",
    }))
    .expect("ocr aliases should parse");
    assert_eq!(action, "ocr");
    assert_eq!(normalized["path"], serde_json::json!("scan.pdf"));
    assert_eq!(normalized["maxPages"], serde_json::json!(3));
}

fn write_docx_with_body(path: &Path, body: &str) {
    let file = std::fs::File::create(path).unwrap();
    let mut zip = zip::ZipWriter::new(file);
    let options = zip::write::SimpleFileOptions::default();
    ooxml::write_zip_text(
        &mut zip,
        "[Content_Types].xml",
        &ooxml::docx_content_types(&[]),
        options,
    )
    .unwrap();
    ooxml::write_zip_text(&mut zip, "_rels/.rels", ooxml::DOCX_RELS, options).unwrap();
    let document = format!(
        r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?><w:document xmlns:w="http://schemas.openxmlformats.org/wordprocessingml/2006/main"><w:body>{body}<w:sectPr/></w:body></w:document>"#
    );
    ooxml::write_zip_text(&mut zip, "word/document.xml", &document, options).unwrap();
    zip.finish().unwrap();
}

fn add_zip_part(path: &Path, name: &str, bytes: &[u8]) -> Result<(), String> {
    rewrite_zip_with_replacements(
        path,
        path,
        BTreeMap::from([(name.to_string(), bytes.to_vec())]),
    )
}

#[test]
fn embedded_fonts_land_inside_head_before_author_css() {
    let html = "<!doctype html><html><head><style>body{font-family:Inter}</style></head><body>x</body></html>";
    let out = with_embedded_fonts(html);
    let fonts = out.find("font-family:'Inter'").expect("fonts injected");
    let author = out
        .find("body{font-family:Inter}")
        .expect("author css kept");
    assert!(
        fonts < author,
        "fonts must precede the author's stylesheet so the author wins the cascade"
    );
    assert!(
        out.starts_with("<!doctype html><html><head><style>"),
        "{}",
        &out[..60]
    );
    // No <head>: fonts go first.
    assert!(with_embedded_fonts("<p>x</p>").starts_with("<style>"));
}

#[test]
fn create_pdf_from_html_keeps_only_pdfs_with_a_text_layer() {
    let dir = tempfile::tempdir().unwrap();
    let output = dir.path().join("letter.pdf");
    let html = "<!doctype html><html><head><style>@page{size:Letter;margin:1in}body{font-family:Inter}</style></head>\
                <body><h1>Sample Position Liquidation Form</h1><table border=1><tr><th>Symbol</th><th>Size</th></tr>\
                <tr><td>FSRNQ</td><td>-213</td></tr></table><p>Signature: ________</p></body></html>";
    match create_pdf_from_html(&output, html) {
        Ok(result) => {
            assert!(output.exists());
            assert_eq!(
                result["engine"].as_str().map(|s| s.starts_with("chromium")),
                Some(true)
            );
            if result["textVerified"] == true {
                assert!(result["textChars"].as_u64().unwrap() > 30, "{result}");
                assert_eq!(result["pageCount"], 1, "{result}");
            } else {
                eprintln!("printed but unverified: {result}");
            }
        }
        Err(error) if error.contains("Chromium") => eprintln!("Skipping html gate: {error}"),
        Err(error) => panic!("{error}"),
    }
    let error = create_pdf_from_html(&dir.path().join("empty.pdf"), "   ").unwrap_err();
    assert!(error.contains("Missing non-empty 'html'"));
}

/// The result names the fonts the printed PDF embeds, read back through
/// PDFium, not a constant claim: a document set in Inter embeds Inter, and
/// JetBrains Mono, offered but unused, is not reported.
#[test]
fn create_pdf_from_html_reports_the_fonts_it_actually_embedded() {
    let dir = tempfile::tempdir().unwrap();
    let output = dir.path().join("fonts.pdf");
    let html = "<!doctype html><html><head><style>@page{size:Letter;margin:1in}body{font-family:Inter}</style></head>\
                <body><p>Set in Inter only.</p></body></html>";
    let result = match create_pdf_from_html(&output, html) {
        Ok(result) => result,
        Err(error) if error.contains("Chromium") => {
            eprintln!("Skipping html font read-back: {error}");
            return;
        }
        Err(error) => panic!("{error}"),
    };
    let Some(embedded) = result["fonts"]["embedded"].as_array() else {
        // Chromium printed but PDFium could not read the output back: skip
        // naming the missing library, as the sibling text-layer test does.
        let reason = result["fontsVerification"].as_str().unwrap_or_default();
        if crate::document_extract::pdfium_unavailable(reason) {
            eprintln!("Skipping html font read-back: {reason}");
            return;
        }
        panic!("fonts must be the read-back lists: {result}");
    };
    let named = |face: &str| {
        embedded
            .iter()
            .any(|name| name.as_str().is_some_and(|name| name.contains(face)))
    };
    assert!(named("Inter"), "{result}");
    assert_eq!(
        result["fonts"]["notEmbedded"],
        serde_json::json!([]),
        "{result}"
    );
    assert_eq!(result["fontsVerified"], true, "{result}");
    assert!(
        !named("JetBrains"),
        "an unused face is not claimed: {result}"
    );
}
