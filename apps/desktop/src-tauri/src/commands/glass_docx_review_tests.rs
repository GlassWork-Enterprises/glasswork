//! Native tracked-edit/review matrix; no model or GUI behavior is inferred.
use super::*;
use crate::glass_docx::{DocxChangeIdentity, DocxDocument, DocxReviewVerb, DocxRunFormat};
use serde_json::json;

fn transaction(document: &DocxDocument, edits: Vec<DocxOperation>, track: bool) -> DocxTransaction {
    DocxTransaction {
        base_revision: Some(document.revision().clone()),
        track_changes: track,
        author: Some(
            if track {
                "GlassWork"
            } else {
                "Synthetic Reviewer"
            }
            .to_string(),
        ),
        date: Some("2026-11-01T07:10:00Z".to_string()),
        edits,
    }
}

fn new_changes(document: &DocxDocument) -> Vec<DocxChangeIdentity> {
    document
        .descriptor()
        .tracked_changes
        .iter()
        .filter(|change| change.author.as_deref() == Some("GlassWork"))
        .map(|change| change.identity.clone())
        .collect()
}

#[test]
fn doc02_four_tracked_edits_are_individually_reviewable() {
    let temp = tempfile::tempdir().unwrap();
    let evidence = std::env::var_os("GLASSWORK_DOCX_REVIEW_EVIDENCE_DIR").map(PathBuf::from);
    if let Some(path) = &evidence {
        assert!(path.starts_with(std::env::temp_dir()) || path.starts_with("/tmp"));
        std::fs::create_dir_all(path).unwrap();
    }
    for repeat in 1..=3 {
        for case in ["insert", "delete", "replace", "format"] {
            let dir = temp.path().join(format!("{case}-{repeat}"));
            std::fs::create_dir(&dir).unwrap();
            let source = dir.join("source.docx");
            std::fs::copy(
                Path::new(env!("CARGO_MANIFEST_DIR")).join(if case == "format" {
                    "fixtures/docx/review.docx"
                } else {
                    "fixtures/docx/report.docx"
                }),
                &source,
            )
            .unwrap();
            let original = std::fs::read(&source).unwrap();
            let document = DocxDocument::open(original.clone()).unwrap();
            let paragraph = document
                .descriptor()
                .paragraphs
                .iter()
                .find(|p| {
                    p.text
                        == if case == "format" {
                            "Terms target."
                        } else {
                            "Bookmarked terms paragraph."
                        }
                })
                .unwrap();
            let edit = match case {
                "insert" => DocxOperation::InsertText {
                    anchor: paragraph.anchor.clone(),
                    offset: paragraph.text.chars().count(),
                    text: " Agent added.".to_string(),
                    after_objects: None,
                },
                "delete" | "replace" => DocxOperation::ReplaceTextRange {
                    anchor: paragraph.anchor.clone(),
                    start: 11,
                    end: 16,
                    expected_text: "terms".to_string(),
                    text: if case == "replace" {
                        "updated terms".to_string()
                    } else {
                        String::new()
                    },
                },
                _ => DocxOperation::FormatTextRange {
                    anchor: paragraph.anchor.clone(),
                    start: 0,
                    end: 5,
                    expected_text: "Terms".to_string(),
                    format: DocxRunFormat {
                        bold: Some(true),
                        color: Some("226688".to_string()),
                        ..Default::default()
                    },
                },
            };
            let applied = apply(
                &source.to_string_lossy(),
                transaction(&document, vec![edit], true),
                DocxSaveMode::NewVersion,
            )
            .unwrap();
            assert!(applied.receipt.verification.passed);
            let tracked = PathBuf::from(applied.output_path.clone().unwrap());
            let tracked_bytes = std::fs::read(&tracked).unwrap();
            let edited = DocxDocument::open(tracked_bytes.clone()).unwrap();
            let changes = new_changes(&edited);
            assert_eq!(changes.len(), if case == "replace" { 2 } else { 1 });
            assert_eq!(
                edited.descriptor().tracked_changes.len(),
                document.descriptor().tracked_changes.len() + changes.len()
            );
            let mut unknown = changes[0].clone();
            unknown.members[0].id = Some("99999999".to_string());
            let before_files = std::fs::read_dir(&dir).unwrap().count();
            let unknown_error = apply(
                &tracked.to_string_lossy(),
                transaction(
                    &edited,
                    vec![DocxOperation::ResolveChange {
                        identity: unknown,
                        action: DocxReviewVerb::Accept,
                    }],
                    false,
                ),
                DocxSaveMode::NewVersion,
            )
            .unwrap_err();
            assert_eq!(std::fs::read_dir(&dir).unwrap().count(), before_files);
            assert_eq!(std::fs::read(&tracked).unwrap(), tracked_bytes);
            let dest = evidence
                .as_ref()
                .map(|root| root.join(format!("{case}-{repeat}")));
            if let Some(dest) = &dest {
                std::fs::create_dir(dest).unwrap();
                std::fs::write(dest.join("source.docx"), &original).unwrap();
                std::fs::write(dest.join("tracked.docx"), &tracked_bytes).unwrap();
            }
            let mut branches = Vec::new();
            for (name, action) in [
                ("accept", DocxReviewVerb::Accept),
                ("reject", DocxReviewVerb::Reject),
            ] {
                let branch = dir.join(name);
                std::fs::create_dir(&branch).unwrap();
                let mut current = branch.join("input.docx");
                std::fs::write(&current, &tracked_bytes).unwrap();
                let mut rows = Vec::new();
                loop {
                    let bytes = std::fs::read(&current).unwrap();
                    let doc = DocxDocument::open(bytes).unwrap();
                    let pending = new_changes(&doc);
                    let Some(identity) = pending.first() else {
                        break;
                    };
                    let result = apply(
                        &current.to_string_lossy(),
                        transaction(
                            &doc,
                            vec![DocxOperation::ResolveChange {
                                identity: identity.clone(),
                                action,
                            }],
                            false,
                        ),
                        DocxSaveMode::NewVersion,
                    )
                    .unwrap();
                    assert!(result.receipt.verification.passed);
                    let output = PathBuf::from(result.output_path.clone().unwrap());
                    let saved = std::fs::read(&output).unwrap();
                    let reopened = DocxDocument::open(saved.clone()).unwrap();
                    assert_eq!(new_changes(&reopened).len() + 1, pending.len());
                    let stale_error = apply(
                        &output.to_string_lossy(),
                        transaction(
                            &reopened,
                            vec![DocxOperation::ResolveChange {
                                identity: identity.clone(),
                                action,
                            }],
                            false,
                        ),
                        DocxSaveMode::NewVersion,
                    )
                    .unwrap_err();
                    assert!(
                        stale_error.contains("different source revision"),
                        "{stale_error}"
                    );
                    assert_eq!(std::fs::read(&output).unwrap(), saved);
                    rows.push(json!({"transaction":result.transaction,"receipt":result.receipt,"stale_error":stale_error}));
                    if let Some(dest) = &dest {
                        std::fs::write(dest.join(format!("{name}-{}.docx", rows.len())), saved)
                            .unwrap();
                    }
                    current = output;
                }
                assert_eq!(rows.len(), changes.len());
                branches.push(json!({"action":name,"steps":rows}));
            }
            assert_eq!(std::fs::read(&source).unwrap(), original);
            assert_eq!(std::fs::read(&tracked).unwrap(), tracked_bytes);
            if let Some(dest) = &dest {
                std::fs::write(
                    dest.join("source-after.docx"),
                    std::fs::read(&source).unwrap(),
                )
                .unwrap();
                std::fs::write(dest.join("evidence.json"),serde_json::to_vec_pretty(&json!({"case":case,"repeat":repeat,"applied":{"transaction":applied.transaction,"receipt":applied.receipt},"changes":changes,"unknown_error":unknown_error,"branches":branches})).unwrap()).unwrap();
            }
        }
    }
}
