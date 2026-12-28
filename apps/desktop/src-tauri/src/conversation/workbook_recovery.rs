//! Human recovery exports: persist the chosen destination before publication.
//! A pending attempt is uncertainty, never proof that a file was written.
use super::store::{self, CreateThreadOutputInput, ThreadOutput};
use crate::artifact_export::ArtifactModeExportRequest;
use crate::storage::artifact_versions::{refuse_source_overwrite, ArtifactPublication};
use serde::Serialize;
use serde_json::{json, Value};
use std::path::{Path, PathBuf};

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct SavedWorkbook {
    pub path: String,
    pub output: ThreadOutput,
    pub warning: Option<String>,
}

fn owned_output(thread: &str, id: &str) -> Result<ThreadOutput, String> {
    let output = store::list_thread_outputs(thread)
        .map_err(|e| e.to_string())?
        .into_iter()
        .find(|o| o.id == id)
        .ok_or("Recovery output unavailable")?;
    if output.kind != "workbook"
        || output.content["modelId"]
            .as_str()
            .is_none_or(|s| s.trim().is_empty())
    {
        return Err("This output has no retained workbook to export".into());
    }
    Ok(output)
}

fn request(output: &ThreadOutput) -> ArtifactModeExportRequest {
    ArtifactModeExportRequest {
        kind: "spreadsheet".into(),
        title: output.title.clone(),
        format: "xlsx".into(),
        export_id: None,
        model_id: output.content["modelId"].as_str().map(str::to_owned),
        snapshot_id: None,
        source_path: None,
        sheet_name: None,
        body_text: None,
        columns: Vec::new(),
        rows: Vec::new(),
        confirm_rebuild: false,
        save_in_place: false,
    }
}

pub(crate) fn dialog_defaults(thread: &str, id: &str) -> Result<(String, Option<PathBuf>), String> {
    let output = owned_output(thread, id)?;
    let request = request(&output);
    crate::storage::spreadsheet_model::get_model_record(request.model_id.as_deref().unwrap())
        .map_err(|e| e.to_string())?;
    Ok(crate::artifact_export::export_dialog_defaults(
        &request, None,
    ))
}

/// Ownership and attempt identity are checked under the same lock as the ledger write.
/// A late completion cannot replace a newer human choice or a different model.
fn receipt(
    thread: &str,
    id: &str,
    model: &str,
    attempt: &Value,
    begin: bool,
) -> Result<ThreadOutput, String> {
    crate::storage::db::with_db(|conn| {
        let current =
            store::get_thread_output_conn(conn, id)?.ok_or("Recovery output unavailable")?;
        if current.thread_id != thread
            || current.kind != "workbook"
            || current.content["modelId"] != model
        {
            return Err("Recovery ownership changed; no receipt was replaced".into());
        }
        if !begin && current.content["exportAttempt"]["id"] != attempt["id"] {
            return Err("A newer export attempt owns this receipt".into());
        }
        let mut content = current.content;
        content["source"] = json!("manual_workbook_recovery");
        content["exportAttempt"] = attempt.clone();
        let saved = attempt["status"] == "saved";
        let path = if saved {
            attempt["path"].as_str().map(str::to_owned)
        } else {
            current.path
        };
        if saved {
            content["exportedPath"] = attempt["path"].clone();
            content.as_object_mut().unwrap().remove("exportState");
            content
                .as_object_mut()
                .unwrap()
                .remove("requestedExportPath");
        }
        store::create_thread_output_as_conn(
            conn,
            CreateThreadOutputInput {
                id: Some(current.id),
                thread_id: current.thread_id,
                run_id: current.run_id,
                kind: current.kind,
                title: current.title,
                status: Some(if saved {
                    "ready".into()
                } else {
                    current.status
                }),
                path,
                content,
            },
            super::ledger::LedgerActor::User,
        )
    })
    .map_err(|e| e.to_string())
}

/// The chooser supplies this destination. Recovery exports are copies: neither
/// the original nor an existing chosen file may be replaced or silently renamed.
pub(crate) fn save(thread: &str, id: &str, destination: &Path) -> Result<SavedWorkbook, String> {
    let output = owned_output(thread, id)?;
    let model = output.content["modelId"].as_str().unwrap();
    if !destination.is_absolute()
        || destination
            .extension()
            .and_then(|s| s.to_str())
            .is_none_or(|s| !s.eq_ignore_ascii_case("xlsx"))
    {
        return Err("Choose an absolute .xlsx destination for this recovery copy".into());
    }
    let record =
        crate::storage::spreadsheet_model::get_model_record(model).map_err(|e| e.to_string())?;
    for source in [
        record.source_path.as_deref(),
        output.content["boundPath"].as_str(),
    ]
    .into_iter()
    .flatten()
    {
        refuse_source_overwrite(Path::new(source), destination)?;
    }
    if destination.exists() {
        return Err(
            "That destination already exists. Choose an unused filename; no file was replaced."
                .into(),
        );
    }
    let snapshot = crate::storage::spreadsheet_model::model_ledger_identity(model)
        .map_err(|e| e.to_string())?
        .0;
    let mut attempt = json!({"id":uuid::Uuid::new_v4().to_string(),"path":destination.to_string_lossy(),"status":"pending","snapshotId":snapshot});
    receipt(thread, id, model, &attempt, true)?;
    let result = crate::spreadsheet::export::export_model_artifact(
        destination,
        crate::spreadsheet::export::ModelExportRequest {
            model_id: model,
            snapshot_id: snapshot.as_deref(),
            sheet_name: None,
            format: "xlsx",
            confirm_rebuild: false,
        },
        ArtifactPublication::NewVersion,
        &crate::spreadsheet::operation::SpreadsheetOperationContext::default(),
        |candidate| {
            if candidate == destination {
                Ok(())
            } else {
                Err("The chosen destination was taken; no existing file was replaced".into())
            }
        },
    );
    match result {
        Ok(export) => {
            attempt["status"] = json!("saved");
            let (output, warning) = match receipt(thread, id, model, &attempt, false) {
                Ok(output) => (output, None),
                Err(error) => {
                    let warning = format!("Workbook saved to {}, but its receipt is unconfirmed: {error}. Inspect the chosen file.", export.path.display());
                    let current = owned_output(thread, id).map_err(|_| warning.clone())?;
                    (current, Some(warning))
                }
            };
            Ok(SavedWorkbook {
                path: export.path.to_string_lossy().into_owned(),
                output,
                warning,
            })
        }
        Err(error) => {
            attempt["status"] = json!("failed");
            let update = receipt(thread, id, model, &attempt, false);
            Err(match update {
                Ok(_) => error.to_string(),
                Err(e) => format!("{error}; the attempt receipt is unconfirmed: {e}"),
            })
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::storage::spreadsheet_model::{
        self, SpreadsheetModelCreateInput, SpreadsheetModelSheetInput,
    };
    use std::{collections::BTreeMap, io::Read};

    fn fixture() -> (tempfile::TempDir, ThreadOutput, String, PathBuf) {
        let _ = crate::storage::db::init_with_connection(
            rusqlite::Connection::open_in_memory().unwrap(),
        );
        let root = tempfile::tempdir().unwrap();
        let source = root.path().join("original.xlsx");
        let mut book = rust_xlsxwriter::Workbook::new();
        book.add_worksheet().write_number(0, 0, 1250).unwrap();
        book.save(&source).unwrap();
        let model = spreadsheet_model::create_model(
            root.path(),
            SpreadsheetModelCreateInput {
                project_id: None,
                session_id: None,
                title: "Retained budget".into(),
                source_path: Some(source.to_string_lossy().into_owned()),
                format: "xlsx".into(),
                sheets: vec![SpreadsheetModelSheetInput {
                    name: "Sheet1".into(),
                    rows: vec![vec!["1250".into()]],
                    formulas: BTreeMap::new(),
                    number_formats: BTreeMap::new(),
                    start_row: Some(1),
                    start_column: Some(1),
                }],
                sources: Vec::new(),
                imported_metadata: BTreeMap::new(),
            },
        )
        .unwrap()
        .model_id;
        crate::spreadsheet::apply_operations(
            &model,
            "agent",
            vec![
                crate::spreadsheet::ops::SpreadsheetModelOperation::SetCell {
                    sheet: "Sheet1".into(),
                    cell: "A1".into(),
                    value: Some(json!(1300)),
                    formula: None,
                },
            ],
        )
        .unwrap();
        let thread = store::create_thread(store::CreateThreadInput {
            project_id: None,
            title: None,
            mode: Some("work".into()),
        })
        .unwrap();
        let output = store::create_thread_output(CreateThreadOutputInput {
            id: None, thread_id: thread.id, run_id: None, kind: "workbook".into(),
            title: "Retained budget".into(), status: Some("unexported".into()), path: Some(source.to_string_lossy().into_owned()),
            content: json!({"modelId":model,"boundPath":source,"appliedBatches":1,"source":"run_salvage"}),
        }).unwrap();
        (root, output, model, source)
    }

    #[test]
    fn renderer_cannot_supply_model_or_destination_authority() {
        for field in ["modelId", "destination", "snapshotId"] {
            let mut value = json!({"threadId":"thread","outputId":"owned"});
            value[field] = json!("untrusted");
            assert!(serde_json::from_value::<
                crate::commands::conversation::ConversationExportWorkbookRequest,
            >(value)
            .is_err());
        }
    }

    #[test]
    fn saved_export_updates_same_handle_and_preserves_original() {
        let (root, output, model, source) = fixture();
        let bytes = std::fs::read(&source).unwrap();
        let target = root.path().join("recovered.xlsx");
        let saved = save(&output.thread_id, &output.id, &target).unwrap();
        assert_eq!(saved.output.id, output.id);
        assert_eq!(saved.output.status, "ready");
        assert_eq!(saved.output.content["exportAttempt"]["status"], "saved");
        assert_eq!(
            saved.output.content["exportedPath"],
            target.to_string_lossy().as_ref()
        );
        assert_eq!(std::fs::read(source).unwrap(), bytes);
        let mut zip = zip::ZipArchive::new(std::fs::File::open(target).unwrap()).unwrap();
        let mut xml = String::new();
        zip.by_name("xl/worksheets/sheet1.xml")
            .unwrap()
            .read_to_string(&mut xml)
            .unwrap();
        assert!(xml.contains("<v>1300</v>"));
        assert!(saved.warning.is_none());
        crate::spreadsheet::evict_session(&model);
    }

    #[test]
    fn ownership_source_and_existing_destination_refuse_before_intent_or_writes() {
        let (root, output, model, source) = fixture();
        let bytes = std::fs::read(&source).unwrap();
        assert!(save(
            "foreign-thread",
            &output.id,
            &root.path().join("foreign.xlsx")
        )
        .is_err());
        assert!(save(&output.thread_id, &output.id, &source).is_err());
        let existing = root.path().join("existing.xlsx");
        std::fs::write(&existing, b"preserve existing").unwrap();
        assert!(save(&output.thread_id, &output.id, &existing).is_err());
        assert_eq!(std::fs::read(existing).unwrap(), b"preserve existing");
        assert_eq!(std::fs::read(source).unwrap(), bytes);
        assert!(owned_output(&output.thread_id, &output.id)
            .unwrap()
            .content
            .get("exportAttempt")
            .is_none());
        crate::spreadsheet::evict_session(&model);
    }

    #[test]
    fn pending_intent_is_not_a_receipt_and_late_completion_cannot_replace_newer_choice() {
        let (root, output, model, _) = fixture();
        let target = root.path().join("not-yet-written.xlsx");
        let mut first = json!({"id":"first","path":target,"status":"pending"});
        let pending = receipt(&output.thread_id, &output.id, &model, &first, true).unwrap();
        assert_eq!(pending.status, "unexported");
        assert_eq!(pending.content["exportAttempt"]["status"], "pending");
        assert!(pending.content.get("exportedPath").is_none());
        assert!(!target.exists());
        let second =
            json!({"id":"second","path":root.path().join("second.xlsx"),"status":"pending"});
        receipt(&output.thread_id, &output.id, &model, &second, true).unwrap();
        first["status"] = json!("saved");
        assert!(receipt(&output.thread_id, &output.id, &model, &first, false).is_err());
        let current = owned_output(&output.thread_id, &output.id).unwrap();
        assert_eq!(current.content["exportAttempt"]["id"], "second");
        assert_eq!(current.status, "unexported");
        crate::spreadsheet::evict_session(&model);
    }
}
