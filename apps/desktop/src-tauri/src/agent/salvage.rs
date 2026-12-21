//! What a failed run leaves behind.
//!
//! A run that dies mid-flight can still have built a complete workbook: the
//! spreadsheet model lives in storage, but nothing reaches the user until an
//! export writes a file, and the run never got there. Without salvage the
//! only trace is a model id buried in the run trace's tool payloads.
//!
//! The pure query identifies pending working revisions. Trusted runtime effects
//! persist idempotent recovery handles before another model turn; terminal
//! failure reuses them. This module never exports or rewrites a workbook.

use crate::storage::spreadsheet_model;
#[cfg(test)]
use std::path::Path;

/// An unexported working revision retained from an interrupted run.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SalvagedWorkbook {
    pub model_id: String,
    pub title: String,
    /// Where an export would land — the target the model was created against.
    pub bound_path: String,
    pub applied_batches: usize,
}

/// Recoverable bindings for the run's authoritative pending-edit IDs.
/// The caller records edits and removes IDs after successful exports. Merely
/// opening an imported model must not put it in this list. An existing source
/// or prior export never proves that the latest working revision was saved.
pub fn unexported_workbooks(model_ids: &[String]) -> Vec<SalvagedWorkbook> {
    let mut salvaged = Vec::new();
    for model_id in model_ids {
        let Ok(Some(binding)) = spreadsheet_model::model_binding(model_id) else {
            continue;
        };
        if binding.applied_batches == 0 {
            continue;
        }
        salvaged.push(SalvagedWorkbook {
            model_id: model_id.clone(),
            title: binding.title,
            bound_path: binding.source_path,
            applied_batches: binding.applied_batches,
        });
    }
    salvaged
}

/// Trusted conversation ownership for a workbook mutation. Never supplied by
/// model arguments; lets compound tools retain progress before export returns.
#[derive(Clone)]
pub(crate) struct WorkbookOutputOwner {
    thread: String,
    run: String,
}
impl WorkbookOutputOwner {
    pub(crate) fn from_config(config: &super::AgentConfig) -> Option<Self> {
        Some(Self {
            thread: config.conversation_thread_id.clone()?,
            run: config.conversation_run_id.clone()?,
        })
    }
    pub(crate) fn before_export(&self, model_id: &str, requested_path: Option<&str>) {
        let attempts = std::collections::HashMap::from([(
            model_id.to_owned(),
            requested_path.map(str::to_owned),
        )]);
        persist_workbook_outputs_for(
            &self.thread,
            &self.run,
            &[model_id.to_owned()],
            &Default::default(),
            &attempts,
        );
    }
}

/// Persist recovery handles as soon as authoritative edit/export effects
/// arrive. No export or filesystem write is performed here. Run/model identity
/// makes progress, normal completion and failure salvage update the same row.
pub(crate) fn persist_workbook_outputs(
    config: &super::AgentConfig,
    pending: &[String],
    exported: &std::collections::HashMap<String, String>,
) {
    let Some(owner) = WorkbookOutputOwner::from_config(config) else {
        return;
    };
    persist_workbook_outputs_for(
        &owner.thread,
        &owner.run,
        pending,
        exported,
        &Default::default(),
    );
}

fn persist_workbook_outputs_for(
    thread: &str,
    run: &str,
    pending: &[String],
    exported: &std::collections::HashMap<String, String>,
    attempts: &std::collections::HashMap<String, Option<String>>,
) {
    use crate::conversation::store::{self, CreateThreadOutputInput};
    use sha2::{Digest, Sha256};
    let existing = match store::list_thread_outputs(thread) {
        Ok(outputs) => outputs,
        Err(error) => {
            tracing::warn!("Could not load workbook recovery outputs: {error}");
            return;
        }
    };
    let mut models = pending.to_vec();
    for id in exported.keys() {
        if !models.contains(id) {
            models.push(id.clone());
        }
    }
    for model_id in models {
        let Ok(Some(binding)) = spreadsheet_model::model_binding(&model_id) else {
            continue;
        };
        let export = exported
            .get(&model_id)
            .filter(|path| std::path::Path::new(path).is_file());
        if export.is_none() && binding.applied_batches == 0 {
            continue;
        }
        let previous = existing.iter().find(|output| {
            output.run_id.as_deref() == Some(run)
                && output.kind == "workbook"
                && output.content["modelId"] == model_id
                && output.content["source"] == "run_salvage"
        });
        // An interrupted export may already have published bytes. Missing a
        // receipt cannot prove absence of effects; retain the uncertainty.
        let attempt = attempts.get(&model_id).cloned().or_else(|| {
            previous
                .filter(|output| output.content["exportState"] == "unconfirmed")
                .map(|output| {
                    output.content["requestedExportPath"]
                        .as_str()
                        .map(str::to_owned)
                })
        });
        let status = if export.is_some() {
            "ready"
        } else if attempt.is_some() {
            "partial"
        } else {
            "unexported"
        };
        let path = export
            .cloned()
            .unwrap_or_else(|| binding.source_path.clone());
        let mut content = serde_json::json!({"modelId":model_id,"boundPath":binding.source_path,"appliedBatches":binding.applied_batches,"source":"run_salvage","exportedPath":export});
        if export.is_none() {
            if let Some(requested) = attempt {
                content["exportState"] = serde_json::json!("unconfirmed");
                content["requestedExportPath"] = serde_json::json!(requested);
            }
        }
        if existing.iter().any(|output| {
            output.run_id.as_deref() == Some(run)
                && output.kind == "workbook"
                && output.content["modelId"] == model_id
                && output.content["source"] != "run_salvage"
        }) {
            continue;
        }
        if previous.is_some_and(|output| {
            output.status == status
                && output.path.as_ref() == Some(&path)
                && output.content == content
        }) {
            continue;
        }
        let mut hash = Sha256::new();
        hash.update(b"glasswork-workbook-output-v1\0");
        hash.update((run.len() as u64).to_be_bytes());
        hash.update(run.as_bytes());
        hash.update(model_id.as_bytes());
        let output = CreateThreadOutputInput {
            id: Some(
                previous
                    .map(|output| output.id.clone())
                    .unwrap_or_else(|| format!("out_workbook_{:x}", hash.finalize())),
            ),
            thread_id: thread.into(),
            run_id: Some(run.into()),
            kind: "workbook".into(),
            title: binding.title,
            status: Some(status.into()),
            path: Some(path),
            content,
        };
        if let Err(error) = store::create_thread_output(output) {
            tracing::warn!("Could not persist workbook recovery handle: {error}");
        }
    }
}

/// One sentence appended to the run's failure message. The failure text
/// reaches the user everywhere a run error renders, so the recovery path
/// travels with the bad news instead of waiting for the user to go looking.
pub fn salvage_notice(salvaged: &[SalvagedWorkbook]) -> Option<String> {
    let workbook = salvaged.first()?;
    let others = match salvaged.len() {
        1 => String::new(),
        count => format!(" (and {} more)", count - 1),
    };
    Some(format!(
        "The work is not lost: '{}'{} survived this run with {} edit batch(es) applied and \
         the latest working revision not exported. Export it from the run's outputs to recover it.",
        workbook.title, others, workbook.applied_batches
    ))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::spreadsheet::apply_operations;
    use crate::spreadsheet::ops::SpreadsheetModelOperation;
    use crate::storage::spreadsheet_model::{
        SpreadsheetModelCreateInput, SpreadsheetModelSheetInput,
    };
    use std::collections::BTreeMap;

    fn model_bound_to(root: &Path, target: &Path, title: &str) -> String {
        spreadsheet_model::create_model(
            root,
            SpreadsheetModelCreateInput {
                project_id: None,
                session_id: None,
                title: title.to_string(),
                source_path: Some(target.to_string_lossy().into_owned()),
                format: "xlsx".to_string(),
                sheets: vec![SpreadsheetModelSheetInput {
                    name: "Sheet1".to_string(),
                    rows: Vec::new(),
                    formulas: BTreeMap::new(),
                    number_formats: BTreeMap::new(),
                    start_row: Some(1),
                    start_column: Some(1),
                }],
                sources: Vec::new(),
                imported_metadata: BTreeMap::new(),
            },
        )
        .expect("create bound model")
        .model_id
    }

    fn edit(model_id: &str) {
        apply_operations(
            model_id,
            "agent",
            vec![SpreadsheetModelOperation::SetCell {
                sheet: "Sheet1".to_string(),
                cell: "A1".to_string(),
                value: Some(serde_json::json!(1)),
                formula: None,
            }],
        )
        .expect("apply an edit");
    }

    #[test]
    fn export_intent_survives_pending_projection_and_only_receipt_marks_ready() {
        use crate::conversation::store::*;
        let _ = crate::storage::db::init_with_connection(
            rusqlite::Connection::open_in_memory().unwrap(),
        );
        let dir = tempfile::tempdir().unwrap();
        let model = model_bound_to(
            dir.path(),
            &dir.path().join("source.xlsx"),
            "Interrupted export",
        );
        edit(&model);
        let thread = create_thread(CreateThreadInput {
            project_id: None,
            title: None,
            mode: Some("work".into()),
        })
        .unwrap();
        let message = append_message(AppendMessageInput {
            id: None,
            thread_id: thread.id.clone(),
            project_id: None,
            parent_message_id: None,
            use_active_leaf_parent: true,
            role: "user".into(),
            mode: "work".into(),
            content: "Synthetic export".into(),
            content_format: None,
            status: None,
            source: "user".into(),
            created_at: None,
            run_id: None,
            retry_of_message_id: None,
            metadata: serde_json::json!({}),
        })
        .unwrap();
        let run = start_run(StartRunInput {
            id: None,
            thread_id: thread.id.clone(),
            project_id: None,
            user_message_id: message.id,
            mode: "work".into(),
            provider: None,
            model: None,
            retry_of_run_id: None,
            metadata: serde_json::json!({}),
        })
        .unwrap();
        let owner = WorkbookOutputOwner {
            thread: thread.id.clone(),
            run: run.id,
        };
        owner.before_export(&model, Some("output.xlsx"));
        persist_workbook_outputs_for(
            &owner.thread,
            &owner.run,
            std::slice::from_ref(&model),
            &Default::default(),
            &Default::default(),
        );
        let outputs = list_thread_outputs(&thread.id).unwrap();
        assert_eq!(outputs.len(), 1);
        assert_eq!(outputs[0].status, "partial");
        assert_eq!(outputs[0].content["exportState"], "unconfirmed");
        assert_eq!(outputs[0].content["requestedExportPath"], "output.xlsx");
        let id = outputs[0].id.clone();
        let target = dir.path().join("output.xlsx");
        std::fs::write(&target, b"synthetic confirmed export").unwrap();
        let exports = std::collections::HashMap::from([(
            model.clone(),
            target.to_string_lossy().into_owned(),
        )]);
        persist_workbook_outputs_for(
            &owner.thread,
            &owner.run,
            &[],
            &exports,
            &Default::default(),
        );
        let outputs = list_thread_outputs(&thread.id).unwrap();
        assert_eq!(outputs.len(), 1);
        assert_eq!(outputs[0].id, id);
        assert_eq!(outputs[0].status, "ready");
        assert!(outputs[0].content.get("exportState").is_none());
        // A human export curates the same handle. A delayed run projection
        // must not turn that acknowledged file back into an unexported model.
        let mut content = outputs[0].content.clone();
        content["source"] = serde_json::json!("manual_workbook_recovery");
        create_thread_output(CreateThreadOutputInput {
            id: Some(id.clone()),
            thread_id: owner.thread.clone(),
            run_id: Some(owner.run.clone()),
            kind: "workbook".into(),
            title: outputs[0].title.clone(),
            status: Some("ready".into()),
            path: Some(target.to_string_lossy().into_owned()),
            content,
        })
        .unwrap();
        persist_workbook_outputs_for(
            &owner.thread,
            &owner.run,
            std::slice::from_ref(&model),
            &Default::default(),
            &Default::default(),
        );
        let curated = list_thread_outputs(&thread.id).unwrap();
        assert_eq!(curated.len(), 1);
        assert_eq!(curated[0].id, id);
        assert_eq!(curated[0].status, "ready");
        assert_eq!(curated[0].path.as_deref(), target.to_str());
        assert_eq!(curated[0].content["source"], "manual_workbook_recovery");
        crate::spreadsheet::evict_session(&model);
    }

    #[test]
    fn an_edited_unexported_model_is_salvaged_and_named() {
        let _ = crate::storage::db::init_with_connection(
            rusqlite::Connection::open_in_memory().unwrap(),
        );
        let dir = tempfile::tempdir().unwrap();
        let target = dir.path().join("Mortgage Model.xlsx");
        let model_id = model_bound_to(dir.path(), &target, "Mortgage Model");
        edit(&model_id);

        let salvaged = unexported_workbooks(std::slice::from_ref(&model_id));
        assert_eq!(salvaged.len(), 1);
        assert_eq!(salvaged[0].model_id, model_id);
        assert_eq!(salvaged[0].bound_path, target.to_string_lossy());
        assert!(salvaged[0].applied_batches >= 1);

        let notice = salvage_notice(&salvaged).expect("a salvaged workbook gets a notice");
        assert!(notice.contains("Mortgage Model"), "{notice}");

        crate::spreadsheet::evict_session(&model_id);
    }

    #[test]
    fn an_imported_working_revision_keeps_the_original_and_a_recovery_handle() {
        let _ = crate::storage::db::init_with_connection(
            rusqlite::Connection::open_in_memory().unwrap(),
        );
        let dir = tempfile::tempdir().unwrap();
        let target = dir.path().join("Imported.xlsx");
        let mut file = rust_xlsxwriter::Workbook::new();
        file.add_worksheet().write_number(0, 0, 0).unwrap();
        file.save(&target).unwrap();
        let original = std::fs::read(&target).unwrap();
        let id = model_bound_to(dir.path(), &target, "Imported working revision");
        assert!(spreadsheet_model::get_model_record(&id)
            .unwrap()
            .source_hash
            .is_some());
        edit(&id);
        let recovered = unexported_workbooks(std::slice::from_ref(&id));
        assert_eq!(recovered.len(), 1);
        assert_eq!(recovered[0].model_id, id);
        assert_eq!(
            std::fs::read(&target).unwrap(),
            original,
            "recovery never exports or overwrites a source"
        );
        crate::spreadsheet::evict_session(&id);
    }

    #[test]
    fn pending_edits_survive_an_existing_file_but_empty_models_are_not_salvaged() {
        let _ = crate::storage::db::init_with_connection(
            rusqlite::Connection::open_in_memory().unwrap(),
        );
        let dir = tempfile::tempdir().unwrap();

        // The path exists, but this pending-ID input represents later unexported edits.
        let exported_target = dir.path().join("Exported.xlsx");
        let exported = model_bound_to(dir.path(), &exported_target, "Exported");
        edit(&exported);
        std::fs::write(&exported_target, b"exported bytes").unwrap();

        // Created but never touched: an empty shell is not work.
        let empty_target = dir.path().join("Empty.xlsx");
        let empty = model_bound_to(dir.path(), &empty_target, "Empty");

        let recovered = unexported_workbooks(&[exported.clone(), empty.clone()]);
        assert_eq!(recovered.len(), 1);
        assert_eq!(recovered[0].model_id, exported);
        assert!(salvage_notice(&[]).is_none());

        crate::spreadsheet::evict_session(&exported);
        crate::spreadsheet::evict_session(&empty);
    }
}
