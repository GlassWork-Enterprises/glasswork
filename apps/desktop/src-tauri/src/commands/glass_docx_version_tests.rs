//! Native command/storage coverage, deliberately separate from GUI evidence.
use super::*;
use crate::storage::{
    db,
    workbench::{self, WorkbenchSessionWrite},
};
use serde_json::{json, Value};

fn transaction(path: &Path, case: &str, step: usize) -> DocxTransaction {
    let doc = crate::glass_docx::DocxDocument::open(std::fs::read(path).unwrap()).unwrap();
    let paragraph = doc
        .descriptor()
        .paragraphs
        .iter()
        .find(|p| p.text.starts_with("Bookmarked terms paragraph."))
        .unwrap()
        .clone();
    let edits = match (case, step) {
        ("comment-text", 0) | ("format-comment", 1) | ("repeated-content", 2) => {
            vec![DocxOperation::AddComment {
                anchor: paragraph.anchor,
                text: format!("Synthetic review {case}"),
            }]
        }
        ("format-comment", 0) => vec![DocxOperation::FormatTextRange {
            anchor: paragraph.anchor,
            start: 0,
            end: 10,
            expected_text: "Bookmarked".to_string(),
            format: crate::glass_docx::DocxRunFormat {
                bold: Some(true),
                color: Some("226688".to_string()),
                ..Default::default()
            },
        }],
        ("repeated-content", 1) => vec![DocxOperation::ReplaceTextRange {
            anchor: paragraph.anchor,
            start: paragraph.text.chars().count() - 7,
            end: paragraph.text.chars().count(),
            expected_text: " repeat".to_string(),
            text: String::new(),
        }],
        _ => vec![DocxOperation::InsertText {
            anchor: paragraph.anchor,
            offset: paragraph.text.chars().count(),
            text: if case == "repeated-content" {
                " repeat".to_string()
            } else {
                format!(" {case}-{step} café 🧪")
            },
            after_objects: None,
        }],
    };
    DocxTransaction {
        base_revision: Some(doc.revision().clone()),
        track_changes: case == "tracked-authors",
        author: Some(
            if step.is_multiple_of(2) {
                "Synthetic Human"
            } else {
                "GlassWork"
            }
            .to_string(),
        ),
        date: Some("2026-11-01T06:00:00Z".to_string()),
        edits,
    }
}

fn record(session: &Value, event: &str, actor: &str, payload: Value) {
    workbench::upsert_session(WorkbenchSessionWrite {
        session: session.clone(),
        event_type: event.to_string(),
        actor: actor.to_string(),
        payload,
    })
    .unwrap();
}

#[test]
fn doc08_four_attributable_restore_sequences() {
    let _ = db::init_with_connection(rusqlite::Connection::open_in_memory().unwrap());
    let temp = tempfile::tempdir().unwrap();
    let evidence = std::env::var_os("GLASSWORK_DOCX_VERSION_EVIDENCE_DIR").map(PathBuf::from);
    if let Some(path) = &evidence {
        assert!(path.starts_with(std::env::temp_dir()) || path.starts_with("/tmp"));
        std::fs::create_dir_all(path).unwrap();
    }
    for repeat in 1..=3 {
        for case in [
            "comment-text",
            "tracked-authors",
            "format-comment",
            "repeated-content",
        ] {
            let dir = temp.path().join(format!("{case}-{repeat}"));
            std::fs::create_dir(&dir).unwrap();
            let source = dir.join("source.docx");
            std::fs::copy(
                Path::new(env!("CARGO_MANIFEST_DIR")).join("fixtures/docx/report.docx"),
                &source,
            )
            .unwrap();
            let original = std::fs::read(&source).unwrap();
            let mut states = vec![original.clone()];
            let mut rows = Vec::new();
            let mut working = source.clone();
            let id = format!("doc08-{}-{case}-{repeat}", uuid::Uuid::new_v4());
            let session = json!({"id":id,"kind":"word","title":"Synthetic DOCX version study","sourcePath":source,
                "createdAt":"2026-11-01T06:00:00Z","updatedAt":"2026-11-01T06:00:00Z"});
            let steps = if case == "repeated-content" { 3 } else { 2 };
            for n in 0..steps {
                let applied = apply(
                    &working.to_string_lossy(),
                    transaction(&working, case, n),
                    DocxSaveMode::WorkingVersion,
                )
                .unwrap();
                assert!(applied.receipt.verification.passed);
                assert_eq!(applied.saved_in_place, n > 0);
                working = PathBuf::from(applied.output_path.clone().unwrap());
                let bytes = std::fs::read(&working).unwrap();
                assert_eq!(
                    format!("{:x}", Sha256::digest(&bytes)),
                    applied.receipt.output_revision.content_hash
                );
                assert_eq!(std::fs::read(&source).unwrap(), original);
                let payload = json!({"path":working,"transaction":applied.transaction,"receipt":applied.receipt,"versionId":"synthetic-working"});
                record(
                    &session,
                    "workbench.docx_applied",
                    if n % 2 == 0 { "user" } else { "agent" },
                    payload.clone(),
                );
                rows.push(payload);
                states.push(bytes);
            }
            // Wrong-document save identity and stale file revisions must not write.
            let foreign = apply(
                &source.to_string_lossy(),
                transaction(&source, "comment-text", 0),
                DocxSaveMode::WorkingVersion,
            )
            .unwrap();
            let foreign_path = PathBuf::from(foreign.output_path.unwrap());
            let foreign_id =
                reader_history(&foreign_path, &foreign.receipt.output_revision.content_hash)
                    .save
                    .unwrap();
            let expected = file_revision(&working, &std::fs::read(&working).unwrap()).unwrap();
            assert!(restore(
                &working.to_string_lossy(),
                &expected,
                HistoryStep::Undo {
                    before: Some(foreign_id)
                }
            )
            .is_err());
            assert_eq!(std::fs::read(&working).unwrap(), *states.last().unwrap());
            let mut stale = expected.clone();
            stale.content_hash = "0".repeat(64);
            assert!(restore(
                &working.to_string_lossy(),
                &stale,
                HistoryStep::Undo { before: None }
            )
            .unwrap_err()
            .contains("changed on disk"));
            assert_eq!(std::fs::read(&working).unwrap(), *states.last().unwrap());
            let mut restored = Vec::new();
            let mut restored_files = Vec::new();
            for (direction, indices) in [
                ("undo", (0..steps).rev().collect::<Vec<_>>()),
                ("redo", (1..=steps).collect()),
            ] {
                for index in indices {
                    let expected =
                        file_revision(&working, &std::fs::read(&working).unwrap()).unwrap();
                    let response = restore(
                        &working.to_string_lossy(),
                        &expected,
                        if direction == "undo" {
                            HistoryStep::Undo { before: None }
                        } else {
                            HistoryStep::Redo
                        },
                    )
                    .unwrap();
                    let bytes = std::fs::read(&working).unwrap();
                    assert_eq!(bytes, states[index]);
                    assert_eq!(response.from_revision.content_hash, expected.content_hash);
                    assert_eq!(
                        response.to_revision.content_hash,
                        format!("{:x}", Sha256::digest(&bytes))
                    );
                    let payload = json!({"path":working,"fromRevision":response.from_revision,"toRevision":response.to_revision,"versionId":"synthetic-working"});
                    record(
                        &session,
                        &format!("workbench.docx_{direction}"),
                        "user",
                        payload.clone(),
                    );
                    restored_files.push((format!("{direction}-{index}.docx"), bytes));
                    restored.push(json!({"direction":direction,"state":index,"payload":payload}));
                }
            }
            assert_eq!(std::fs::read(&source).unwrap(), original);
            let events=db::with_db(|conn| {
                let mut stmt=conn.prepare("SELECT sequence,event_type,actor,payload_json FROM workbench_events WHERE session_id=?1 ORDER BY sequence")?;
                let found=stmt.query_map([&id],|r|Ok((r.get::<_,i64>(0)?,r.get::<_,String>(1)?,r.get::<_,String>(2)?,r.get::<_,String>(3)?)))?.collect::<Result<Vec<_>,_>>()?;Ok(found)
            }).unwrap();
            assert_eq!(events.len(), steps * 3);
            for (index, event) in events.iter().enumerate() {
                assert_eq!(event.0, index as i64 + 1);
                let payload: Value = serde_json::from_str(&event.3).unwrap();
                if index < steps {
                    assert_eq!(payload, rows[index]);
                    assert_eq!(event.2, if index % 2 == 0 { "user" } else { "agent" });
                } else {
                    assert_eq!(payload, restored[index - steps]["payload"]);
                }
            }
            if let Some(root) = &evidence {
                let dest = root.join(format!("{case}-{repeat}"));
                std::fs::create_dir(&dest).unwrap();
                for (name, bytes) in &restored_files {
                    std::fs::write(dest.join(name), bytes).unwrap();
                }
                for (n, bytes) in states.iter().enumerate() {
                    std::fs::write(dest.join(format!("state-{n}.docx")), bytes).unwrap();
                }
                std::fs::write(
                    dest.join("source-after.docx"),
                    std::fs::read(&source).unwrap(),
                )
                .unwrap();
                std::fs::write(dest.join("evidence.json"),serde_json::to_vec_pretty(&json!({"case":case,"repeat":repeat,"steps":steps,"applied":rows,"restored":restored,"events":events,"foreign_save_refused":true,"stale_refused":true})).unwrap()).unwrap();
            }
        }
    }
}
