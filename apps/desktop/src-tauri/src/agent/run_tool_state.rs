//! Per-run state derived from tool execution.
//!
//! `SimpleLoop` coordinates model turns; it should not also implement the
//! storage mechanics for validation breakers, earned resource scopes, or
//! one-shot tool guidance. This module keeps those policies behind a small,
//! typed interface. It has no model-turn or event-emission responsibilities.

use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};

use parking_lot::Mutex;

use super::completion_review::CompletionEvidence;
use super::tool_gate::ToolGate;
use super::tools::{Tool, ToolEffect};

const VALIDATION_FAILURE_LIMIT: u32 = 3;

#[derive(Default)]
struct ArtifactVerificationState {
    failed_text_checks: HashMap<PathBuf, HashSet<String>>,
    pending_paths: HashSet<PathBuf>,
    unknown_path_pending: bool,
    saved_paths: HashSet<PathBuf>,
    selected_paths: Option<HashSet<PathBuf>>,
    /// The run persisted a selection. With `selected_paths` now `None`, a
    /// later save invalidated it and the stored selection is stale.
    selection_persisted: bool,
    output_paths: HashSet<PathBuf>,
}

#[derive(Default)]
pub(super) struct RunToolState {
    validation_failures: Mutex<HashMap<String, u32>>,
    artifact_verification: Mutex<ArtifactVerificationState>,
    injected_skills: Mutex<HashSet<String>>,
    office_editor_ran: AtomicBool,
    python_office_nudge_given: AtomicBool,
    watched_paths: Mutex<Vec<PathBuf>>,
    unexported_spreadsheet_models: Mutex<Vec<String>>,
    exported_spreadsheet_models: Mutex<HashMap<String, String>>,
    task_checklist: Mutex<Vec<crate::storage::agent_todos::TodoItem>>,
}

impl RunToolState {
    /// Apply owned tool receipts; return whether workbook output recovery needs syncing.
    pub(super) fn apply_effects(&self, gate: &ToolGate, effects: Vec<ToolEffect>) -> bool {
        let mut workbook_outputs_changed = false;
        for effect in effects {
            match effect {
                ToolEffect::ArtifactTextChecks { path, checks } => {
                    let mut state = self.artifact_verification.lock();
                    let identity = artifact_identity(&path);
                    if checks.iter().any(|(_, passed)| !passed) {
                        state.pending_paths.insert(identity.clone());
                    }
                    let pending = state.failed_text_checks.entry(identity).or_default();
                    for (text, passed) in checks {
                        if passed {
                            pending.remove(&text);
                        } else {
                            pending.insert(text);
                        }
                    }
                }
                ToolEffect::ArtifactOutputsSelected { paths } => {
                    let mut state = self.artifact_verification.lock();
                    state.selected_paths =
                        Some(paths.iter().map(|path| artifact_identity(path)).collect());
                    state.selection_persisted = true;
                }
                ToolEffect::TaskChecklistUpdated { items } => {
                    *self.task_checklist.lock() = items;
                }
                ToolEffect::GroundedSourceQueued { job_id } => {
                    gate.note_run_added_gr_job(&job_id);
                }
                ToolEffect::SpreadsheetOpened {
                    resource_id,
                    source_path,
                } => {
                    gate.note_run_opened_model(&resource_id);
                    if let Some(source_path) = source_path {
                        gate.note_run_opened_path(&source_path);
                    }
                }
                ToolEffect::SpreadsheetEdited { resource_id } => {
                    workbook_outputs_changed = true;
                    self.exported_spreadsheet_models.lock().remove(&resource_id);
                    push_unique(&self.unexported_spreadsheet_models, resource_id);
                }
                ToolEffect::SpreadsheetExported { resource_id, path } => {
                    workbook_outputs_changed = true;
                    self.exported_spreadsheet_models
                        .lock()
                        .insert(resource_id.clone(), path);
                    self.unexported_spreadsheet_models
                        .lock()
                        .retain(|id| id != &resource_id);
                }
                ToolEffect::ArtifactVerified { path } => self.note_artifact_verified(&path),
            }
        }
        workbook_outputs_changed
    }

    pub(super) fn note_tool_success(&self, tool_name: &str) {
        let prefix = format!("{tool_name}:");
        self.validation_failures
            .lock()
            .retain(|key, _| !key.starts_with(&prefix));
    }

    pub(super) fn validation_failure(
        &self,
        tool: &(dyn Tool + Send + Sync),
        result_payload: &str,
    ) -> Option<String> {
        let contract = tool.validation_contract()?;
        if !contract.detects(result_payload) {
            return None;
        }
        let key = format!("{}:{}", tool.name(), contract.kind);
        let count = {
            let mut failures = self.validation_failures.lock();
            let count = failures.entry(key).or_insert(0);
            *count += 1;
            *count
        };
        if count < VALIDATION_FAILURE_LIMIT {
            return None;
        }
        let breaker = format!(
            "error: {} input failed validation {count} times for {}. \
             Stop retrying the same malformed call. {}",
            tool.name(),
            contract.kind,
            contract.recovery_hint,
        );
        if contract.preserve_original {
            return Some(format!("{result_payload}\n\n{breaker}"));
        }
        Some(breaker)
    }

    /// Each saved artifact needs its own check. Rewriting a checked path
    /// dirties it again; repeated writes while pending do not repeat guidance.
    /// A declared write with no identifiable output remains conservative:
    /// checking an arbitrary file cannot prove which output was checked.
    /// Only successful writes to existing files enter completion evidence.
    /// Failed writes still dirty verification because they can leave partial files.
    pub(super) fn record_artifact_write(
        &self,
        paths: impl IntoIterator<Item = PathBuf>,
        unknown_path: bool,
        succeeded: bool,
    ) -> bool {
        let mut state = self.artifact_verification.lock();
        let mut newly_pending = false;
        for path in paths {
            let identity = artifact_identity(&path);
            newly_pending |= state.pending_paths.insert(identity.clone());
            if succeeded && path.is_file() {
                state.saved_paths.insert(identity);
            } else {
                state.saved_paths.remove(&identity);
            }
        }
        if unknown_path && !state.unknown_path_pending {
            state.unknown_path_pending = true;
            newly_pending = true;
        }
        newly_pending
    }

    fn note_artifact_verified(&self, path: &Path) {
        let mut state = self.artifact_verification.lock();
        let identity = artifact_identity(path);
        if state
            .failed_text_checks
            .get(&identity)
            .is_none_or(HashSet::is_empty)
        {
            state.pending_paths.remove(&identity);
        }
    }

    pub(super) fn verification_limitations(&self) -> String {
        let state = self.artifact_verification.lock();
        let mut failures: Vec<_> = state
            .failed_text_checks
            .iter()
            .filter(|(path, _)| {
                state
                    .selected_paths
                    .as_ref()
                    .is_none_or(|selected| selected.contains(*path))
            })
            .flat_map(|(path, checks)| {
                checks
                    .iter()
                    .map(move |check| format!("{}: {check}", path.display()))
            })
            .collect();
        failures.sort();
        if failures.is_empty() {
            return String::new();
        }
        format!("\n\nVerification limitations: {} previously failed text check(s) remain unresolved. A later narrower check does not resolve them. Showing up to 16 checks, each limited to 512 characters:\n{}",
            failures.len(), failures.iter().take(16).map(|item| format!("- {}", item.chars().take(512).collect::<String>())).collect::<Vec<_>>().join("\n"))
    }

    /// Completion evidence is run-local, independent of retained sessions
    /// and the verification state used to catch later artifact rewrites.
    pub(super) fn reset_completion_evidence(&self) {
        self.task_checklist.lock().clear();
        self.unexported_spreadsheet_models.lock().clear();
        self.exported_spreadsheet_models.lock().clear();
        *self.artifact_verification.lock() = ArtifactVerificationState::default();
    }

    pub(super) fn completion_evidence(&self) -> CompletionEvidence {
        let state = self.artifact_verification.lock();
        let mut saved_paths: Vec<_> = state
            .saved_paths
            .iter()
            .filter(|path| {
                state
                    .selected_paths
                    .as_ref()
                    .is_none_or(|selected| selected.contains(*path))
            })
            .filter(|path| path.is_file())
            .cloned()
            .collect();
        saved_paths.sort();
        CompletionEvidence {
            checklist: self.task_checklist.lock().clone(),
            saved_paths,
        }
    }

    pub(super) fn needs_artifact_verification(&self) -> bool {
        let unknown = self.artifact_verification.lock().unknown_path_pending;
        unknown || !self.refresh_pending_artifact_paths().is_empty()
    }

    pub(super) fn has_output_selection(&self) -> bool {
        self.artifact_verification.lock().selected_paths.is_some()
    }

    /// The run's stored selection no longer stands: a file saved after it
    /// invalidated it and no reselection followed.
    pub(super) fn has_stale_output_selection(&self) -> bool {
        let state = self.artifact_verification.lock();
        state.selection_persisted && state.selected_paths.is_none()
    }

    pub(super) fn note_saved_outputs(&self, paths: &[PathBuf]) {
        let mut state = self.artifact_verification.lock();
        for path in paths {
            if state.output_paths.insert(artifact_identity(path)) {
                state.selected_paths = None;
            }
        }
    }

    pub(super) fn output_candidates(&self) -> Vec<PathBuf> {
        let mut paths = self
            .artifact_verification
            .lock()
            .output_paths
            .iter()
            .filter(|path| path.is_file())
            .cloned()
            .collect::<Vec<_>>();
        paths.sort();
        paths
    }

    /// Prune-and-return the pending artifact paths: confirmed-absent trials
    /// drop out (unless selected) and confirmed-missing selected files are
    /// re-added, so the returned list reflects what is on disk right now.
    /// This mutates state — it is a refresh, not a pure read.
    pub(super) fn refresh_pending_artifact_paths(&self) -> Vec<PathBuf> {
        let mut state = self.artifact_verification.lock();
        // A removed trial is not a deliverable to resurrect. Preserve errors
        // other than confirmed absence, and never discard a selected file.
        let selected = state.selected_paths.clone();
        let saved = state.saved_paths.clone();
        state.pending_paths.retain(|path| {
            selected.as_ref().is_some_and(|paths| paths.contains(path))
                || !saved.contains(path)
                || !matches!(path.try_exists(), Ok(false))
        });
        if let Some(selected) = &selected {
            for path in selected {
                if matches!(path.try_exists(), Ok(false)) {
                    state.pending_paths.insert(path.clone());
                }
            }
        }
        let mut paths = state
            .pending_paths
            .iter()
            .filter(|path| {
                selected
                    .as_ref()
                    .is_none_or(|selected| selected.contains(*path))
            })
            .cloned()
            .collect::<Vec<_>>();
        paths.sort();
        paths
    }

    pub(super) fn claim_skill_injection(&self, skill: &str) -> bool {
        self.injected_skills.lock().insert(skill.to_string())
    }

    /// Returns true when a python/shell call touching an Office document
    /// should receive the one-shot editor reminder.
    pub(super) fn should_nudge_office_script(
        &self,
        tool_name: &str,
        references_office_document: bool,
        editor_available: bool,
    ) -> bool {
        if matches!(
            tool_name,
            "apply_docx_edits" | "docx_edit" | "apply_pptx_edits"
        ) {
            self.office_editor_ran.store(true, Ordering::Relaxed);
            return false;
        }
        matches!(tool_name, "python" | "shell")
            && references_office_document
            && editor_available
            && !self.office_editor_ran.load(Ordering::Relaxed)
            && !self.python_office_nudge_given.swap(true, Ordering::Relaxed)
    }

    pub(super) fn remember_watched_paths(&self, paths: impl IntoIterator<Item = PathBuf>) {
        let mut watched = self.watched_paths.lock();
        for path in paths {
            if !watched.contains(&path) {
                watched.push(path);
            }
        }
    }

    pub(super) fn take_watched_paths(&self) -> Vec<PathBuf> {
        std::mem::take(&mut *self.watched_paths.lock())
    }

    pub(super) fn exported_workbook_paths(&self) -> HashMap<String, String> {
        self.exported_spreadsheet_models.lock().clone()
    }

    pub(super) fn unexported_workbook_ids(&self) -> Vec<String> {
        self.unexported_spreadsheet_models.lock().clone()
    }

    /// First source-bound model whose latest edit has not been exported,
    /// passing over `skip` (a Workbench run's bound grid, which is live in
    /// front of the user). Storage failures intentionally fail open.
    pub(super) fn unexported_spreadsheet_source(
        &self,
        skip: Option<&str>,
    ) -> Option<(String, bool)> {
        let pending = self.unexported_workbook_ids();
        for model_id in pending {
            if skip == Some(model_id.as_str()) {
                continue;
            }
            let Ok(record) = crate::storage::spreadsheet_model::get_model_record(&model_id) else {
                continue;
            };
            let imported = record.source_hash.is_some();
            if let Some(source_path) = record.source_path {
                return Some((source_path, imported));
            }
        }
        None
    }
}

fn artifact_identity(path: &Path) -> PathBuf {
    // Saved files exist, so canonicalization unifies relative paths,
    // symlinks and macOS /var versus /private/var spellings. Keep a declared
    // but unreadable path pending rather than silently dropping the write.
    std::fs::canonicalize(path).unwrap_or_else(|_| path.to_path_buf())
}

fn push_unique(values: &Mutex<Vec<String>>, value: String) {
    let mut values = values.lock();
    if !values.iter().any(|existing| existing == &value) {
        values.push(value);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn narrower_verification_does_not_erase_failed_checks() {
        let state = RunToolState::default();
        let gate = ToolGate::for_test(
            super::super::config::AgentConfig::default(),
            "verification-test".into(),
            Vec::new(),
            None,
            None,
        );
        let path = PathBuf::from("/synthetic/multiples.xlsx");
        let check = |text: &str, passed| ToolEffect::ArtifactTextChecks {
            path: path.clone(),
            checks: vec![(text.into(), passed)],
        };
        state.record_artifact_write([path.clone()], false, false);
        state.apply_effects(&gate, vec![check("1.47x", false)]);
        state.apply_effects(
            &gate,
            vec![
                check("1.4707", true),
                ToolEffect::ArtifactVerified { path: path.clone() },
            ],
        );
        assert!(state.verification_limitations().contains("1.47x"));
        assert!(state
            .artifact_verification
            .lock()
            .pending_paths
            .contains(&artifact_identity(&path)));
        state.apply_effects(
            &gate,
            vec![
                check("1.47x", true),
                ToolEffect::ArtifactVerified { path: path.clone() },
            ],
        );
        assert!(state.verification_limitations().is_empty());
        assert!(!state
            .artifact_verification
            .lock()
            .pending_paths
            .contains(&artifact_identity(&path)));
        state.apply_effects(&gate, vec![check("1.47x", false)]);
        state.apply_effects(
            &gate,
            vec![ToolEffect::ArtifactOutputsSelected {
                paths: vec![PathBuf::from("/synthetic/final.xlsx")],
            }],
        );
        assert!(
            state.verification_limitations().is_empty(),
            "discarded drafts are not deliverables"
        );
        state.reset_completion_evidence();
        assert!(state.verification_limitations().is_empty());
    }

    #[test]
    fn editing_after_export_requires_another_export() {
        use crate::storage::spreadsheet_model::{
            create_model, SpreadsheetModelCreateInput, SpreadsheetModelSheetInput,
        };
        let _ = crate::storage::db::init_with_connection(
            rusqlite::Connection::open_in_memory().unwrap(),
        );
        let dir = tempfile::tempdir().unwrap();
        let source = dir
            .path()
            .join("report.xlsx")
            .to_string_lossy()
            .into_owned();
        let model = create_model(
            &dir.path().join("models"),
            SpreadsheetModelCreateInput {
                project_id: None,
                session_id: None,
                title: "Export tracking".into(),
                source_path: Some(source.clone()),
                format: "xlsx".into(),
                sheets: vec![SpreadsheetModelSheetInput {
                    name: "Model".into(),
                    rows: vec![vec!["1".into()]],
                    formulas: Default::default(),
                    number_formats: Default::default(),
                    start_row: Some(1),
                    start_column: Some(1),
                }],
                sources: Vec::new(),
                imported_metadata: Default::default(),
            },
        )
        .unwrap();
        let state = RunToolState::default();
        let gate = ToolGate::for_test(
            super::super::config::AgentConfig::default(),
            "export-tracking-test".into(),
            Vec::new(),
            None,
            None,
        );
        let edited = || ToolEffect::SpreadsheetEdited {
            resource_id: model.model_id.clone(),
        };
        let exported = || ToolEffect::SpreadsheetExported {
            resource_id: model.model_id.clone(),
            path: "/synthetic/export.xlsx".into(),
        };
        assert!(state.apply_effects(&gate, vec![edited()]));
        assert_eq!(
            state.unexported_spreadsheet_source(None),
            Some((source.clone(), false))
        );
        assert_eq!(
            state.unexported_spreadsheet_source(Some(&model.model_id)),
            None,
            "the skipped model (Workbench's bound grid) is never reported"
        );
        assert!(state.apply_effects(&gate, vec![exported()]));
        assert_eq!(state.unexported_spreadsheet_source(None), None);
        assert!(state.apply_effects(&gate, vec![edited()]));
        assert_eq!(
            state.unexported_spreadsheet_source(None),
            Some((source, false)),
            "a previous export cannot cover a later edit"
        );
        assert!(state.apply_effects(&gate, vec![exported()]));
        assert!(state.unexported_workbook_ids().is_empty());
        assert_eq!(state.unexported_spreadsheet_source(None), None);
        assert!(state.apply_effects(&gate, vec![edited()]));
        assert_eq!(
            state.unexported_workbook_ids(),
            vec![model.model_id.clone()]
        );
        state.reset_completion_evidence();
        assert!(
            state.unexported_workbook_ids().is_empty(),
            "a new run must not claim prior unexported edits"
        );
    }

    #[test]
    fn completion_evidence_needs_saved_files_and_survives_verification() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("result.docx");
        let missing = dir.path().join("attempt.xlsx");
        std::fs::write(&path, b"saved document").unwrap();
        let state = RunToolState::default();
        state.remember_watched_paths([missing.clone()]);
        state.record_artifact_write([missing.clone()], false, true);
        assert!(state.completion_evidence().saved_paths.is_empty());
        state.record_artifact_write([path.clone(), path.clone(), missing], false, true);
        state.note_artifact_verified(&path);
        let gate = ToolGate::for_test(
            super::super::config::AgentConfig::default(),
            "completion-test".into(),
            Vec::new(),
            None,
            None,
        );
        state.apply_effects(
            &gate,
            vec![ToolEffect::TaskChecklistUpdated {
                items: vec![crate::storage::agent_todos::TodoItem {
                    content: "Actual task item".into(),
                    active_form: None,
                    status: "completed".into(),
                }],
            }],
        );
        let evidence = state.completion_evidence();
        assert_eq!(evidence.saved_paths, vec![artifact_identity(&path)]);
        assert_eq!(evidence.checklist[0].content, "Actual task item");
        std::fs::write(&path, b"partial failed rewrite").unwrap();
        state.record_artifact_write([path.clone()], false, false);
        assert!(state.needs_artifact_verification());
        assert!(
            state.completion_evidence().saved_paths.is_empty(),
            "a failed rewrite invalidates the earlier successful save"
        );
        std::fs::remove_file(&path).unwrap();
        assert!(state.completion_evidence().saved_paths.is_empty());
        state.reset_completion_evidence();
        assert!(state.completion_evidence().checklist.is_empty());
    }

    #[test]
    fn verification_tracks_each_saved_artifact_and_rewrites() {
        let state = RunToolState::default();
        let a = PathBuf::from("a.xlsx");
        let b = PathBuf::from("b.docx");
        assert!(state.record_artifact_write([a.clone(), b.clone()], false, true));
        assert!(!state.record_artifact_write([a.clone()], false, true));
        state.note_artifact_verified(Path::new("unrelated.pdf"));
        assert!(state.needs_artifact_verification());
        state.note_artifact_verified(&a);
        assert!(state.needs_artifact_verification());
        state.note_artifact_verified(&b);
        assert!(!state.needs_artifact_verification());
        assert!(state.record_artifact_write([a.clone()], false, true));
        assert!(state.needs_artifact_verification());
        state.note_artifact_verified(&b);
        assert!(state.needs_artifact_verification());
        state.note_artifact_verified(&a);
        assert!(!state.needs_artifact_verification());
    }

    #[test]
    fn unknown_artifact_writes_cannot_be_cleared_by_unrelated_verification() {
        let state = RunToolState::default();
        assert!(state.record_artifact_write([], true, true));
        assert!(!state.record_artifact_write([], true, true));
        state.note_artifact_verified(Path::new("report.docx"));
        assert!(state.needs_artifact_verification());
    }

    #[test]
    fn verification_matches_canonical_saved_path() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("report.docx");
        std::fs::write(&file, b"saved").unwrap();
        let state = RunToolState::default();
        state.record_artifact_write([file.clone()], false, true);
        state.note_artifact_verified(&dir.path().join(".").join("report.docx"));
        assert!(!state.needs_artifact_verification());
    }

    #[test]
    fn discarded_trials_do_not_return_but_missing_selected_outputs_still_fail() {
        let dir = tempfile::tempdir().unwrap();
        let trial = dir.path().join("trial.pdf");
        let final_pdf = dir.path().join("final.pdf");
        std::fs::write(&trial, b"trial").unwrap();
        std::fs::write(&final_pdf, b"final").unwrap();
        let state = RunToolState::default();
        state.record_artifact_write([trial.clone(), final_pdf.clone()], false, true);
        state.note_artifact_verified(&final_pdf);
        std::fs::remove_file(&trial).unwrap();
        assert!(
            !state.needs_artifact_verification(),
            "discarded trial must not be resurrected"
        );
        let final_identity = artifact_identity(&final_pdf);
        state.artifact_verification.lock().selected_paths =
            Some(HashSet::from([final_identity.clone()]));
        std::fs::remove_file(&final_pdf).unwrap();
        assert!(
            state.needs_artifact_verification(),
            "a selected deliverable disappearing is still a failure"
        );
        assert_eq!(state.refresh_pending_artifact_paths(), vec![final_identity]);
    }

    #[test]
    fn output_selection_excludes_probes_and_requires_reselection_after_new_version() {
        let dir = tempfile::tempdir().unwrap();
        let trial = dir.path().join("trial.pdf");
        let final_pdf = dir.path().join("final.pdf");
        let image = dir.path().join("flyer.png");
        for path in [&trial, &final_pdf, &image] {
            std::fs::write(path, b"content").unwrap();
        }
        let state = RunToolState::default();
        state.note_saved_outputs(&[trial.clone(), final_pdf.clone(), image.clone()]);
        assert_eq!(
            state.output_candidates().len(),
            3,
            "images participate in selection too"
        );
        state.record_artifact_write([trial.clone(), final_pdf.clone()], false, true);
        state.artifact_verification.lock().selected_paths =
            Some(HashSet::from([artifact_identity(&final_pdf)]));
        assert_eq!(
            state.refresh_pending_artifact_paths(),
            vec![artifact_identity(&final_pdf)]
        );
        state.note_artifact_verified(&final_pdf);
        assert!(!state.needs_artifact_verification());
        state.note_saved_outputs(std::slice::from_ref(&final_pdf));
        assert!(
            state.has_output_selection(),
            "rewriting a selected path keeps its selection"
        );
        state.record_artifact_write([final_pdf], false, true);
        assert!(
            state.needs_artifact_verification(),
            "but rewriting still requires verification"
        );
        let corrected = dir.path().join("final_v02.pdf");
        std::fs::write(&corrected, b"fixed").unwrap();
        state.note_saved_outputs(&[corrected]);
        assert!(
            !state.has_output_selection(),
            "a new corrected version needs explicit reselection"
        );
    }

    #[test]
    fn only_a_persisted_selection_that_a_new_save_invalidated_is_stale() {
        let dir = tempfile::tempdir().unwrap();
        let final_pdf = dir.path().join("final.pdf");
        let preview = dir.path().join("preview.png");
        let state = RunToolState::default();
        let gate = ToolGate::for_test(
            super::super::config::AgentConfig::default(),
            "stale-selection-test".into(),
            Vec::new(),
            None,
            None,
        );
        let select = || ToolEffect::ArtifactOutputsSelected {
            paths: vec![final_pdf.clone()],
        };
        state.note_saved_outputs(std::slice::from_ref(&final_pdf));
        assert!(!state.has_stale_output_selection(), "never selected");
        assert!(!state.apply_effects(&gate, vec![select()]));
        assert!(!state.has_stale_output_selection(), "the selection stands");
        state.note_saved_outputs(std::slice::from_ref(&preview));
        assert!(
            state.has_stale_output_selection(),
            "a new save invalidated it"
        );
        assert!(!state.apply_effects(&gate, vec![select()]));
        assert!(
            !state.has_stale_output_selection(),
            "reselection replaces it"
        );
        state.note_saved_outputs(&[dir.path().join("final_v02.pdf")]);
        state.reset_completion_evidence();
        assert!(
            !state.has_stale_output_selection(),
            "a new run starts clean"
        );
    }
}
