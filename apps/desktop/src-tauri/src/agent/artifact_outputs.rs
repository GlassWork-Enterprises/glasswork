//! Explicit deliverable selection; file writes remain in the audit ledger.
use async_trait::async_trait;
use serde::Deserialize;
use serde_json::json;
use std::path::PathBuf;

use super::path_util::resolve_path;
use super::tools::{Tool, ToolEffect, ToolIntent, ToolOutcome, ToolResult};
use super::types::ToolCategory;

pub struct ArtifactOutputsTool {
    run_id: Option<String>,
    cwd: Option<String>,
}

impl ArtifactOutputsTool {
    pub fn new(run_id: Option<String>, cwd: Option<String>) -> Self {
        Self { run_id, cwd }
    }

    /// Resolve the selection against the run's working directory. `execute`
    /// persists only after storage canonicalizes these paths against recorded
    /// artifact versions; `outcome` emits the same resolved paths and the run
    /// state canonicalizes them before comparing against saved artifacts.
    fn resolved_paths(&self, input: &serde_json::Value) -> Result<Vec<PathBuf>, String> {
        let selection: Selection = serde_json::from_value(input.clone())
            .map_err(|error| format!("Invalid output selection: {error}"))?;
        Ok(selection
            .paths
            .iter()
            .map(|path| resolve_path(path.trim(), self.cwd.as_deref()))
            .collect())
    }
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Selection {
    paths: Vec<String>,
}

#[async_trait]
impl Tool for ArtifactOutputsTool {
    fn name(&self) -> &str {
        "artifact_outputs"
    }
    fn description(&self) -> &str {
        "Select this run's final deliverable files for the user's output chips. Call once before the final answer when this run saved or exported a file, with the FULL list of final paths from successful save receipts, including editable Office sources such as a layered .pptx. Only Office, PDF, image and audio files recorded by this run can be chips; HTML, Markdown and text sources stay in the trace, so omit them. Omit tests, previews and discarded/superseded drafts; they remain in the trace. If this run wrote no file, do not call this tool. An empty list means every file this run wrote is a probe or discarded draft. This does not verify files or change/delete their contents. Call again if the final selection changes."
    }
    fn category(&self) -> ToolCategory {
        ToolCategory::Read
    }
    fn selects_run_outputs(&self) -> bool {
        true
    }
    fn side_effects(&self) -> &str {
        "Persists the run's output selection; does not modify user files."
    }
    fn parameters_schema(&self) -> serde_json::Value {
        json!({"type":"object","properties":{"paths":{"type":"array","maxItems":12,"items":{"type":"string"}}},"required":["paths"],"additionalProperties":false})
    }
    fn intent(&self, input: &serde_json::Value) -> ToolIntent {
        ToolIntent::new(ToolCategory::Read).touching_array(
            input,
            "paths",
            crate::security::sandbox::FileOperation::Read,
        )
    }
    async fn execute(&self, input: serde_json::Value) -> ToolResult {
        let paths = match self.resolved_paths(&input) {
            Ok(paths) => paths,
            Err(error) => return ToolResult::error(error),
        };
        let Some(run_id) = self.run_id.as_deref() else {
            return ToolResult::error("Output selection requires a conversation run. No file was changed. Report the saved file paths directly; do not retry output selection in this context.");
        };
        match crate::storage::artifact_versions::select_run_outputs(run_id, &paths) {
            Ok(paths) => ToolResult::ok(json!({"paths":paths,"selected":paths.len()}).to_string()),
            Err(error) => ToolResult::error(format!("Could not select outputs: {error}. Files were not changed. Use final paths from this run's successful save receipts; if persistence is unavailable, report the paths directly and disclose that output selection failed.")),
        }
    }
    fn outcome(&self, input: &serde_json::Value, _result: &ToolResult) -> ToolOutcome {
        let effects = self
            .resolved_paths(input)
            .map(|paths| vec![ToolEffect::ArtifactOutputsSelected { paths }])
            .unwrap_or_default();
        ToolOutcome {
            effects,
            ..ToolOutcome::default()
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::agent::tools::Tool;

    fn output_test_run() -> String {
        use crate::conversation::store::{
            self, AppendMessageInput, EnsureThreadInput, StartRunInput,
        };
        let _ = crate::storage::db::init_with_connection(
            rusqlite::Connection::open_in_memory().unwrap(),
        );
        let thread_id = format!("outputs-test-{}", uuid::Uuid::new_v4());
        store::ensure_thread(EnsureThreadInput {
            id: thread_id.clone(),
            project_id: None,
            title: None,
            mode: Some("work".into()),
        })
        .unwrap();
        let message = store::append_message(AppendMessageInput {
            id: None,
            thread_id: thread_id.clone(),
            project_id: None,
            parent_message_id: None,
            use_active_leaf_parent: false,
            role: "user".into(),
            mode: "work".into(),
            content: "Create a deliverable".into(),
            content_format: None,
            status: None,
            source: "test".into(),
            created_at: None,
            run_id: None,
            retry_of_message_id: None,
            metadata: serde_json::json!({}),
        })
        .unwrap();
        store::start_run(StartRunInput {
            id: None,
            thread_id,
            project_id: None,
            user_message_id: message.id,
            mode: "work".into(),
            provider: None,
            model: None,
            retry_of_run_id: None,
            metadata: serde_json::json!({}),
        })
        .unwrap()
        .id
    }

    /// A run that wrote no file has nothing to select, so the description
    /// does not ask it to call with an empty list.
    #[test]
    fn description_skips_runs_that_wrote_no_file() {
        let tool = ArtifactOutputsTool::new(None, None);
        let description = tool.description();
        assert!(description.contains("If this run wrote no file, do not call this tool."));
        assert!(description.contains("when this run saved or exported a file"));
        assert!(!description.contains("explicitly means no file deliverables"));
    }

    #[test]
    fn outcome_derives_the_effect_from_the_input_without_touching_the_db() {
        let tool = ArtifactOutputsTool::new(None, None);
        let input = serde_json::json!({ "paths": ["report.pdf"] });
        let outcome = tool.outcome(&input, &ToolResult::error("unused"));
        assert_eq!(outcome.effects.len(), 1);
        match &outcome.effects[0] {
            ToolEffect::ArtifactOutputsSelected { paths } => {
                assert_eq!(paths, &vec![PathBuf::from("report.pdf")]);
            }
            effect => panic!("unexpected effect: {effect:?}"),
        }
    }

    #[test]
    fn outcome_emits_no_effect_for_an_unparseable_selection() {
        let tool = ArtifactOutputsTool::new(None, None);
        let input = serde_json::json!({ "paths": "not-an-array" });
        let outcome = tool.outcome(&input, &ToolResult::error("unused"));
        assert!(outcome.effects.is_empty());
    }

    #[tokio::test]
    async fn execute_persists_the_selection_and_outcome_agrees() {
        let run_id = output_test_run();
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("deliverable.pdf");
        std::fs::write(&path, b"final").unwrap();
        crate::storage::artifact_versions::record_file_version(
            crate::storage::artifact_versions::RecordArtifactVersionInput {
                project_id: None,
                session_id: None,
                task_id: Some(run_id.clone()),
                surface: "workroom".into(),
                artifact_type: None,
                version_type: "auto".into(),
                title: None,
                path: path.to_string_lossy().into_owned(),
                source_path: None,
                thumbnail_path: None,
                metadata: serde_json::json!({}),
            },
        )
        .unwrap();

        let tool = ArtifactOutputsTool::new(
            Some(run_id),
            Some(dir.path().to_string_lossy().into_owned()),
        );
        let input = serde_json::json!({ "paths": ["deliverable.pdf"] });
        let result = tool.execute(input.clone()).await;
        let output: serde_json::Value =
            serde_json::from_str(result.output.as_deref().unwrap()).unwrap();
        assert_eq!(output["selected"], 1);
        let persisted = output["paths"]
            .as_array()
            .unwrap()
            .iter()
            .map(|path| std::fs::canonicalize(path.as_str().unwrap()).unwrap())
            .collect::<Vec<_>>();

        let outcome = tool.outcome(&input, &result);
        assert_eq!(outcome.effects.len(), 1);
        match &outcome.effects[0] {
            ToolEffect::ArtifactOutputsSelected { paths } => {
                let effect_paths = paths
                    .iter()
                    .map(|path| std::fs::canonicalize(path).unwrap())
                    .collect::<Vec<_>>();
                assert_eq!(effect_paths, persisted);
            }
            effect => panic!("unexpected effect: {effect:?}"),
        }
    }
}
