//! What a run left in its copy of the project.
//!
//! "Run on a copy" gives a run its own git worktree. When the run ends, on
//! whichever path, the engine looks there: changed files are recorded for
//! review, and a copy without any is removed. The page did this once, so a
//! run that ended while the page was away left its copy behind unmentioned.
//! Now it only draws the record.

use crate::agent::AgentConfig;
use crate::conversation::store;
use crate::git::{self, FileChange, GitWorktreeRunCopy, RunCopyCleanup};
use crate::managed_programs::ProgramManager;
use serde::{Deserialize, Serialize};
use std::path::Path;
use std::sync::Arc;
use std::time::Duration;
use tauri::Manager;

/// A run is not over while git works on its copy, so git must not take for
/// ever.
const GIT_LIMIT: Duration = Duration::from_secs(60);

/// The record the page draws: a review card when files changed, else
/// `message` alone.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RunCopyReview {
    pub run_id: String,
    pub changed_files: Vec<FileChange>,
    pub message: String,
    pub run_copy_path: String,
    pub base_head: String,
    pub branch: String,
}

fn record_id(run_id: &str) -> String {
    format!("review_changes:{run_id}")
}

/// Look at the copy of a run that just ended, `completed` or not, and record
/// what it holds. Does nothing for a run without one.
pub(crate) async fn settle(app: &tauri::AppHandle, config: &AgentConfig, completed: bool) {
    let (Some(copy), Some(thread_id), Some(run_id)) = (
        config.run_copy.as_ref(),
        config.conversation_thread_id.as_deref(),
        config.conversation_run_id.as_deref(),
    ) else {
        return;
    };
    let programs = app.state::<Arc<ProgramManager>>().inner().clone();
    let review = review(copy, run_id, &|path| programs.runs_inside(path)).await;
    match record(thread_id, &review, completed) {
        Ok(()) => super::conversation::emit_conversation_projection_changed(
            app,
            thread_id,
            Some(run_id),
            Some("output.changed"),
            None,
        ),
        Err(error) => {
            tracing::warn!("could not record the copy of run {run_id}: {error}");
        }
    }
}

/// Git's answer about the copy. Only a copy git calls unchanged is given up;
/// any failure keeps it, because a failed check is not "no changes".
async fn review(
    copy: &GitWorktreeRunCopy,
    run_id: &str,
    a_program_runs_in: &(dyn Fn(&Path) -> bool + Sync),
) -> RunCopyReview {
    let (branch, path) = (&copy.branch, &copy.path);
    let listed = in_time(git::changed_files_against(path, &copy.base_head)).await;
    let (changed_files, message) = match listed {
        Ok(files) if !files.is_empty() => {
            let plural = if files.len() == 1 { "" } else { "s" };
            let message = format!("{} file{plural} changed.", files.len());
            (files, message)
        }
        Ok(_) => {
            let removal = clean_up(&copy.base_cwd, path, branch, a_program_runs_in);
            let message = match in_time(removal).await {
                Ok(outcome) => cleanup_message(outcome, copy),
                Err(error) => format!("Run copy cleanup failed for {branch}: {error}"),
            };
            (Vec::new(), message)
        }
        Err(error) => {
            let message = format!(
                "Could not check run copy {branch} for changes, so it was kept at {path}: {error}"
            );
            (Vec::new(), message)
        }
    };
    RunCopyReview {
        run_id: run_id.to_string(),
        changed_files,
        message,
        run_copy_path: path.clone(),
        base_head: copy.base_head.clone(),
        branch: branch.clone(),
    }
}

async fn in_time<T>(
    work: impl std::future::Future<Output = Result<T, Box<dyn std::error::Error + Send + Sync>>>,
) -> Result<T, String> {
    match tokio::time::timeout(GIT_LIMIT, work).await {
        Ok(result) => result.map_err(|error| error.to_string()),
        Err(_) => Err(format!(
            "git did not answer within {} seconds",
            GIT_LIMIT.as_secs()
        )),
    }
}

/// Remove a run copy that holds no work. [`git::worktree_cleanup_run`] decides
/// that; a preview the agent left running also keeps its folder.
pub(crate) async fn clean_up(
    base_cwd: &str,
    path: &str,
    branch: &str,
    a_program_runs_in: &(dyn Fn(&Path) -> bool + Sync),
) -> Result<RunCopyCleanup, Box<dyn std::error::Error + Send + Sync>> {
    if a_program_runs_in(Path::new(path.trim())) {
        return Ok(RunCopyCleanup::KeptRunning);
    }
    git::worktree_cleanup_run(base_cwd, path, branch).await
}

fn cleanup_message(outcome: RunCopyCleanup, copy: &GitWorktreeRunCopy) -> String {
    let (branch, path) = (&copy.branch, &copy.path);
    let kept = |why: &str| {
        format!(
            "Kept run copy {branch} at {path}: {why} Delete that folder when you no longer need \
             it; GlassWork clears its record at the next launch."
        )
    };
    match outcome {
        RunCopyCleanup::Removed => {
            format!("Run copy produced no file changes. Removed run copy {branch}.")
        }
        RunCopyCleanup::KeptChanges => {
            kept("it has uncommitted or git-ignored files, such as build output.")
        }
        RunCopyCleanup::KeptRunning => kept("a program the agent started is still running there."),
        RunCopyCleanup::KeptBranch => format!(
            "Removed the run copy folder but kept branch {branch}: it has commits that exist \
             nowhere else."
        ),
    }
}

fn record(thread_id: &str, review: &RunCopyReview, completed: bool) -> Result<(), String> {
    let changed = !review.changed_files.is_empty();
    store::create_thread_output(store::CreateThreadOutputInput {
        id: Some(record_id(&review.run_id)),
        thread_id: thread_id.to_string(),
        run_id: Some(review.run_id.clone()),
        kind: "review_changes".to_string(),
        title: if changed {
            "Run file changes".to_string()
        } else {
            review.message.clone()
        },
        status: Some(if completed { "ready" } else { "failed" }.to_string()),
        // The next run reads this path as saved work (conversation/context.rs).
        path: changed.then(|| review.run_copy_path.clone()),
        content: serde_json::to_value(review).map_err(|error| error.to_string())?,
    })
    .map(|_| ())
    .map_err(|error| error.to_string())
}

/// The reviews of those of `run_ids` that worked on a copy. A record the page
/// wrote before this module existed has no message and is left out.
#[tauri::command]
pub async fn run_copy_reviews(run_ids: Vec<String>) -> Result<Vec<RunCopyReview>, String> {
    let mut reviews = Vec::new();
    for run_id in run_ids {
        let output = store::get_thread_output(&record_id(&run_id)).map_err(|e| e.to_string())?;
        reviews.extend(output.and_then(|output| serde_json::from_value(output.content).ok()));
    }
    Ok(reviews)
}

#[cfg(test)]
#[path = "run_copy_tests.rs"]
mod tests;
