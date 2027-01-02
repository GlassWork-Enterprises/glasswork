use crate::background_process::tokio_background as Command;
use serde::{Deserialize, Serialize};
use std::path::PathBuf;

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct FileChange {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub original_path: Option<String>,
    pub path: String,
    pub additions: u32,
    pub deletions: u32,
    pub status: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct GitWorktreeMutationResult {
    pub success: bool,
    pub message: String,
    pub path: String,
    pub branch: Option<String>,
    pub output: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct GitWorktreeRunCopy {
    pub base_cwd: String,
    pub base_branch: String,
    pub base_head: String,
    pub path: String,
    pub branch: String,
}

/// Settings every git call here runs with, whatever a repository's own
/// config says. GlassWork only asks git to report on a project and to manage
/// run copies, so no file monitor or hook takes part. A folder counts as a
/// repository only through its `.git`, never because it holds a bare
/// repository's files. Filters (Git LFS) keep working.
const GIT_SETTINGS: [&str; 6] = [
    "-c",
    "core.fsmonitor=false",
    "-c",
    "core.hooksPath=/dev/null",
    "-c",
    "safe.bareRepository=explicit",
];

/// The one constructor for a git call in this module.
fn git_command() -> tokio::process::Command {
    let mut command = Command::new("git");
    command.args(GIT_SETTINGS);
    command
}

/// `git diff` in Git's own format: no external diff program and no text
/// conversion, which a repository can configure.
const PLAIN_DIFF: [&str; 2] = ["--no-ext-diff", "--no-textconv"];

pub async fn is_git_repo(cwd: &str) -> bool {
    git_command()
        .args(["rev-parse", "--is-inside-work-tree"])
        .current_dir(cwd)
        .output()
        .await
        .map(|o| o.status.success())
        .unwrap_or(false)
}

pub async fn current_branch(cwd: &str) -> Result<String, Box<dyn std::error::Error + Send + Sync>> {
    let output = git_command()
        .args(["rev-parse", "--abbrev-ref", "HEAD"])
        .current_dir(cwd)
        .output()
        .await?;

    if !output.status.success() {
        return Err(String::from_utf8_lossy(&output.stderr).into());
    }

    Ok(String::from_utf8_lossy(&output.stdout).trim().to_string())
}

async fn current_head(cwd: &str) -> Result<String, Box<dyn std::error::Error + Send + Sync>> {
    let output = git_command()
        .args(["rev-parse", "HEAD"])
        .current_dir(cwd)
        .output()
        .await?;

    if !output.status.success() {
        return Err(String::from_utf8_lossy(&output.stderr).into());
    }

    Ok(String::from_utf8_lossy(&output.stdout).trim().to_string())
}

/// The files changed since `base_ref`, a commit the caller recorded. An
/// error when git cannot answer.
pub async fn changed_files_against(
    cwd: &str,
    base_ref: &str,
) -> Result<Vec<FileChange>, Box<dyn std::error::Error + Send + Sync>> {
    changes_since(cwd, base_ref, true).await
}

async fn changes_since(
    cwd: &str,
    base_ref: &str,
    base_must_resolve: bool,
) -> Result<Vec<FileChange>, Box<dyn std::error::Error + Send + Sync>> {
    let base = comparison_base(cwd, base_ref, base_must_resolve).await?;
    let mut changes = tracked_changes(cwd, &base).await?;
    let untracked = git_output(cwd, &["ls-files", "-z", "--others", "--exclude-standard"]).await?;
    for path in std::str::from_utf8(&untracked)?.split_terminator('\0') {
        changes.push(FileChange {
            path: path.into(),
            original_path: None,
            additions: 0,
            deletions: 0,
            status: "untracked".into(),
        });
    }
    Ok(changes)
}

type GitError = Box<dyn std::error::Error + Send + Sync>;

async fn git_output(cwd: &str, args: &[&str]) -> Result<Vec<u8>, GitError> {
    let output = git_command()
        .args(args)
        .stdin(std::process::Stdio::null())
        .current_dir(cwd)
        .output()
        .await?;
    if !output.status.success() {
        return Err(String::from_utf8_lossy(&output.stderr)
            .trim()
            .to_owned()
            .into());
    }
    Ok(output.stdout)
}

async fn comparison_base(cwd: &str, base: &str, required: bool) -> Result<String, GitError> {
    let commit = format!("{base}^{{commit}}");
    let hash = match git_output(cwd, &["rev-parse", "--verify", "--end-of-options", &commit]).await
    {
        Ok(hash) => hash,
        Err(error) if !required => {
            let head = git_output(cwd, &["symbolic-ref", "HEAD"]).await?;
            let reference = std::str::from_utf8(&head)?.trim();
            let exists = git_command()
                .args(["show-ref", "--verify", "--quiet", reference])
                .current_dir(cwd)
                .status()
                .await?;
            if exists.code() != Some(1) {
                return Err(error);
            }
            git_output(cwd, &["hash-object", "-t", "tree", "--stdin"]).await?
        }
        Err(error) => return Err(error),
    };
    Ok(std::str::from_utf8(&hash)?.trim().to_owned())
}

// With -z Git emits raw status records first, followed by a numstat record
// for each file in the same order. Rename records carry two literal paths.
async fn tracked_changes(cwd: &str, base: &str) -> Result<Vec<FileChange>, GitError> {
    let bytes = git_output(
        cwd,
        &[
            "diff",
            PLAIN_DIFF[0],
            PLAIN_DIFF[1],
            "--raw",
            "--numstat",
            "-z",
            "--find-renames",
            base,
            "--",
        ],
    )
    .await?;
    let mut fields = std::str::from_utf8(&bytes)?
        .split_terminator('\0')
        .peekable();
    let mut changes = Vec::new();
    while fields.peek().is_some_and(|field| field.starts_with(':')) {
        let status = fields
            .next()
            .and_then(|header| header.split_whitespace().last())
            .and_then(|code| code.chars().next())
            .ok_or("Missing git status")?;
        let first = fields.next().ok_or("Missing git path")?;
        let (original_path, path) = if matches!(status, 'R' | 'C') {
            (
                Some(first.to_owned()),
                fields.next().ok_or("Missing git destination")?,
            )
        } else {
            (None, first)
        };
        changes.push(FileChange {
            path: path.to_owned(),
            original_path,
            additions: 0,
            deletions: 0,
            status: match status {
                'A' => "added",
                'D' => "deleted",
                'R' => "renamed",
                'C' => "copied",
                'U' => "unmerged",
                _ => "modified",
            }
            .into(),
        });
    }
    for change in &mut changes {
        let mut stat = fields.next().ok_or("Missing git numstat")?.splitn(3, '\t');
        change.additions = stat.next().unwrap_or("").parse().unwrap_or(0);
        change.deletions = stat.next().unwrap_or("").parse().unwrap_or(0);
        let mut path = stat.next().ok_or("Missing numstat path")?;
        if path.is_empty() {
            fields.next().ok_or("Missing numstat source")?;
            path = fields.next().ok_or("Missing numstat destination")?;
        }
        if path != change.path {
            return Err("Inconsistent git status and numstat".into());
        }
    }
    Ok(changes)
}

pub async fn file_diff(cwd: &str, path: &str) -> Result<String, GitError> {
    preview(cwd, path, "HEAD", false).await
}

pub async fn file_diff_against(cwd: &str, path: &str, base_ref: &str) -> Result<String, GitError> {
    preview(cwd, path, base_ref, true).await
}

async fn preview(
    cwd: &str,
    path: &str,
    base_ref: &str,
    required: bool,
) -> Result<String, GitError> {
    let base = comparison_base(cwd, base_ref, required).await?;
    let changes = tracked_changes(cwd, &base).await?;
    if let Some(change) = changes.iter().find(|change| change.path == path) {
        let mut args = vec![
            "--literal-pathspecs",
            "diff",
            PLAIN_DIFF[0],
            PLAIN_DIFF[1],
            "--find-renames",
            &base,
            "--",
            path,
        ];
        args.extend(change.original_path.as_deref());
        return Ok(String::from_utf8_lossy(&git_output(cwd, &args).await?).into_owned());
    }
    let untracked = git_output(
        cwd,
        &[
            "--literal-pathspecs",
            "ls-files",
            "-z",
            "--others",
            "--exclude-standard",
            "--",
            path,
        ],
    )
    .await?;
    if untracked.strip_suffix(&[0]) != Some(path.as_bytes()) {
        return Ok(String::new());
    }
    let output = git_command()
        .arg("diff")
        .args(PLAIN_DIFF)
        .args(["--no-index", "--", "/dev/null", path])
        .current_dir(cwd)
        .output()
        .await?;
    if !matches!(output.status.code(), Some(0 | 1)) {
        return Err(String::from_utf8_lossy(&output.stderr).into_owned().into());
    }
    Ok(String::from_utf8_lossy(&output.stdout).into_owned())
}

/// `status.showUntrackedFiles=no` in the user's git config hides new files
/// from `git status`. A check that decides whether work exists must see them.
const UNTRACKED_ALL: &str = "--untracked-files=all";

async fn has_worktree_changes(cwd: &str) -> Result<bool, Box<dyn std::error::Error + Send + Sync>> {
    status_lists_anything(cwd, &["status", "--porcelain", UNTRACKED_ALL]).await
}

/// Whether removing a run copy would destroy anything. Unlike
/// `has_worktree_changes` this counts ignored files: `git worktree remove`
/// deletes them even without `--force`, and a fresh copy has none, so any
/// there came from the run.
async fn run_copy_holds_files(
    path: &str,
) -> Result<bool, Box<dyn std::error::Error + Send + Sync>> {
    status_lists_anything(path, &["status", "--porcelain", "--ignored", UNTRACKED_ALL]).await
}

async fn status_lists_anything(
    cwd: &str,
    args: &[&str],
) -> Result<bool, Box<dyn std::error::Error + Send + Sync>> {
    let output = git_command().args(args).current_dir(cwd).output().await?;
    if !output.status.success() {
        return Err(format!(
            "git status failed: {}",
            String::from_utf8_lossy(&output.stderr)
        )
        .into());
    }
    Ok(!String::from_utf8_lossy(&output.stdout).trim().is_empty())
}

// Project creation must not wait indefinitely for optional Git metadata.
// A Git child can stall in a protected/cloud-backed directory before it
// even reads its config; dropping its output future must also kill it.
const REMOTE_URL_LOOKUP_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(2);

pub async fn remote_url(cwd: &str) -> Option<String> {
    let mut command = git_command();
    command
        .args(["remote", "get-url", "origin"])
        .current_dir(cwd);
    remote_url_from_command(&mut command, REMOTE_URL_LOOKUP_TIMEOUT).await
}

async fn remote_url_from_command(
    command: &mut tokio::process::Command,
    timeout: std::time::Duration,
) -> Option<String> {
    command
        .kill_on_drop(true)
        .stdin(std::process::Stdio::null());
    let output = match tokio::time::timeout(timeout, command.output()).await {
        Ok(output) => output.ok()?,
        Err(_) => {
            tracing::warn!(
                "Optional Git remote lookup timed out; continuing without remote metadata"
            );
            return None;
        }
    };
    if !output.status.success() {
        return None;
    }
    let url = String::from_utf8_lossy(&output.stdout).trim().to_string();
    (!url.is_empty()).then_some(url)
}

pub async fn worktree_create(
    cwd: &str,
    branch: &str,
    path: Option<&str>,
    base: Option<&str>,
) -> Result<GitWorktreeMutationResult, Box<dyn std::error::Error + Send + Sync>> {
    let branch = normalize_branch_name(branch)?;
    validate_branch_name(cwd, &branch).await?;
    let path = resolve_worktree_path(cwd, &branch, path)?;
    let path_string = path.to_string_lossy().to_string();
    let mut args = vec![
        "worktree".to_string(),
        "add".to_string(),
        "-b".to_string(),
        branch.clone(),
        path_string.clone(),
    ];
    if let Some(base) = base.map(str::trim).filter(|value| !value.is_empty()) {
        args.push(base.to_string());
    }

    git_worktree_mutation(
        cwd,
        args,
        format!("Created isolated worktree for {branch}."),
        path_string,
        Some(branch),
    )
    .await
}

/// Remove a worktree. Never with `--force`, so git refuses one with
/// uncommitted or untracked changes.
pub async fn worktree_remove(
    cwd: &str,
    path: &str,
) -> Result<GitWorktreeMutationResult, Box<dyn std::error::Error + Send + Sync>> {
    let path = path.trim();
    if path.is_empty() {
        return Err("Worktree path is required.".into());
    }
    let args = vec![
        "worktree".to_string(),
        "remove".to_string(),
        path.to_string(),
    ];
    git_worktree_mutation(
        cwd,
        args,
        format!("Removed worktree {path}."),
        path.to_string(),
        None,
    )
    .await
}

pub async fn worktree_prepare_run(
    cwd: &str,
    session_id: Option<&str>,
) -> Result<GitWorktreeRunCopy, Box<dyn std::error::Error + Send + Sync>> {
    if !is_git_repo(cwd).await {
        return Err("Run on a copy requires a project folder inside a git repository.".into());
    }
    if has_worktree_changes(cwd).await? {
        return Err(
            "Run on a copy needs a clean starting branch. Commit, stash, or discard local changes first."
                .into(),
        );
    }

    let base_branch = current_branch(cwd).await?;
    if base_branch == "HEAD" {
        return Err("Run on a copy needs a named branch; detached HEAD is not supported.".into());
    }
    let base_head = current_head(cwd).await?;

    let repo_root = git_common_dir(cwd)
        .await?
        .ok_or_else(|| "Could not resolve the git repository root.".to_string())?;
    let repo_root = PathBuf::from(repo_root);
    let parent = repo_root.parent().unwrap_or(repo_root.as_path());
    let root_name = repo_root
        .file_name()
        .and_then(|value| value.to_str())
        .unwrap_or("repo");
    let suffix = worktree_run_suffix(session_id);
    let branch = format!("glasswork/run-{suffix}");
    let copies_root = parent.join(".glasswork-worktrees");
    std::fs::create_dir_all(&copies_root)?;
    let path = copies_root.join(format!("{root_name}-{suffix}"));
    let path_text = path.to_string_lossy().to_string();

    worktree_create(cwd, &branch, Some(&path_text), Some("HEAD")).await?;

    Ok(GitWorktreeRunCopy {
        base_cwd: cwd.to_string(),
        base_branch,
        base_head,
        path: path_text,
        branch,
    })
}

/// What `worktree_cleanup_run` did with a run copy. Only `Removed` deleted
/// everything; the others say what was kept and why.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RunCopyCleanup {
    /// The copy held no work: its worktree and its branch are gone.
    Removed,
    /// The worktree has uncommitted, untracked or ignored files: nothing was
    /// removed.
    KeptChanges,
    /// The worktree was clean and is gone, but git would not delete the
    /// branch: it holds commits that exist nowhere else.
    KeptBranch,
    /// A program the agent started is still running in the copy: nothing was
    /// removed.
    KeptRunning,
}

/// Remove a run copy that holds no work, and never one that does.
///
/// This function owns the decision; no caller can override it. A worktree
/// with uncommitted, untracked or ignored files is kept whole. Otherwise the
/// worktree goes without `--force` (so a change that lands after the check
/// still makes git refuse) and the branch goes with `branch -d`, which
/// refuses commits that exist nowhere else.
pub async fn worktree_cleanup_run(
    cwd: &str,
    path: &str,
    branch: &str,
) -> Result<RunCopyCleanup, Box<dyn std::error::Error + Send + Sync>> {
    validate_run_copy_branch(branch)?;
    // A folder that is gone holds nothing to lose, and git cannot run in it.
    // `git worktree remove` still prunes its record.
    let folder_gone = matches!(std::path::Path::new(path.trim()).try_exists(), Ok(false));
    if !folder_gone && run_copy_holds_files(path).await? {
        return Ok(RunCopyCleanup::KeptChanges);
    }
    worktree_remove(cwd, path).await?;
    if delete_merged_run_copy_branch(cwd, branch).await? {
        Ok(RunCopyCleanup::Removed)
    } else {
        Ok(RunCopyCleanup::KeptBranch)
    }
}

/// What a sweep did with the run copies it found.
#[derive(Debug, Default, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct RunCopySweepReport {
    /// Worktrees removed because they held no work.
    pub removed: Vec<String>,
    /// Worktrees left in place, with the reason git refused.
    pub kept: Vec<(String, String)>,
}

/// Run-copy worktrees this repository still has on disk.
///
/// `git worktree list --porcelain` emits `worktree <path>` and `branch <ref>`
/// records separated by blank lines; only the ones on a `glasswork/run-*`
/// branch are ours.
async fn run_copy_worktrees(
    cwd: &str,
) -> Result<Vec<(String, String)>, Box<dyn std::error::Error + Send + Sync>> {
    let output = git_command()
        .args(["worktree", "list", "--porcelain"])
        .current_dir(cwd)
        .output()
        .await?;
    if !output.status.success() {
        return Err(format!(
            "git worktree list failed: {}",
            String::from_utf8_lossy(&output.stderr)
        )
        .into());
    }
    let listing = String::from_utf8_lossy(&output.stdout);
    let mut copies = Vec::new();
    let mut path: Option<String> = None;
    for line in listing.lines() {
        if let Some(value) = line.strip_prefix("worktree ") {
            path = Some(value.trim().to_string());
        } else if let Some(value) = line.strip_prefix("branch ") {
            let branch = value.trim().trim_start_matches("refs/heads/").to_string();
            if let Some(path) = path.take() {
                if validate_run_copy_branch(&branch).is_ok() {
                    copies.push((path, branch));
                }
            }
        }
    }
    Ok(copies)
}

/// Delete a run-copy branch ONLY if git agrees it holds no unmerged work.
/// `branch -d` (not `-D`) is the whole point: it refuses when the branch has
/// commits that exist nowhere else.
async fn delete_merged_run_copy_branch(
    cwd: &str,
    branch: &str,
) -> Result<bool, Box<dyn std::error::Error + Send + Sync>> {
    validate_run_copy_branch(branch)?;
    let output = git_command()
        .args(["branch", "-d", branch])
        .current_dir(cwd)
        .output()
        .await?;
    Ok(output.status.success())
}

/// Reap run copies whose run can no longer be driven.
///
/// A run copy's owner is in-memory frontend state (`surfaceSessionStore`'s
/// `runCopies`), which is reset on reload and lost on crash — nothing durable
/// records one. So every run-copy worktree present at startup belongs to a run
/// that no longer exists, and without this sweep it stays in the user's
/// repository forever, with no UI able to find it. Same reasoning as
/// `headless::sweep_orphaned_sessions`.
///
/// SAFETY: each copy goes through `worktree_cleanup_run`, the one rule for
/// removing a run copy, which never forces anything. A copy that still
/// contains work therefore survives and is reported in `kept` rather than
/// deleted. That is deliberate: a leaked directory is an annoyance, and agent
/// work thrown away is not.
///
/// `in_use` says whether a program still runs in a copy, which keeps it too.
pub async fn worktree_sweep_orphaned_run_copies(
    cwd: &str,
    in_use: impl Fn(&std::path::Path) -> bool,
) -> RunCopySweepReport {
    let mut report = RunCopySweepReport::default();
    if !is_git_repo(cwd).await {
        return report;
    }
    let copies = match run_copy_worktrees(cwd).await {
        Ok(copies) => copies,
        Err(error) => {
            tracing::warn!("Could not list run copies in {cwd}: {error}");
            return report;
        }
    };
    for (path, branch) in copies {
        let outcome = if in_use(std::path::Path::new(&path)) {
            Ok(RunCopyCleanup::KeptRunning)
        } else {
            worktree_cleanup_run(cwd, &path, &branch).await
        };
        match outcome {
            Ok(RunCopyCleanup::Removed) => report.removed.push(path),
            Ok(RunCopyCleanup::KeptBranch) => {
                tracing::info!(
                    "Removed orphaned run copy {path} but kept branch {branch}: it holds \
                     commits that exist nowhere else"
                );
                report.removed.push(path);
            }
            Ok(RunCopyCleanup::KeptRunning) => {
                let reason = "a program is still running in it";
                tracing::info!("Kept orphaned run copy {path}: {reason}");
                report.kept.push((path, reason.to_string()));
            }
            Ok(RunCopyCleanup::KeptChanges) => {
                let reason = "it has uncommitted, untracked or ignored files";
                tracing::info!("Kept orphaned run copy {path}: {reason}");
                report.kept.push((path, reason.to_string()));
            }
            Err(error) => {
                let reason = error.to_string();
                tracing::info!("Kept orphaned run copy {path}: {reason}");
                report.kept.push((path, reason));
            }
        }
    }
    if !report.removed.is_empty() || !report.kept.is_empty() {
        tracing::info!(
            "Run-copy sweep in {cwd}: removed {}, kept {}",
            report.removed.len(),
            report.kept.len()
        );
    }
    report
}

async fn git_worktree_mutation(
    cwd: &str,
    args: Vec<String>,
    fallback_message: String,
    path: String,
    branch: Option<String>,
) -> Result<GitWorktreeMutationResult, Box<dyn std::error::Error + Send + Sync>> {
    let output = git_command().args(args).current_dir(cwd).output().await?;
    if !output.status.success() {
        return Err(format!(
            "git worktree command failed: {}",
            String::from_utf8_lossy(&output.stderr)
        )
        .into());
    }
    let stdout = String::from_utf8_lossy(&output.stdout).trim().to_string();
    let stderr = String::from_utf8_lossy(&output.stderr).trim().to_string();
    let output_text = [stdout.as_str(), stderr.as_str()]
        .into_iter()
        .filter(|value| !value.is_empty())
        .collect::<Vec<_>>()
        .join("\n");
    Ok(GitWorktreeMutationResult {
        success: true,
        message: if output_text.is_empty() {
            fallback_message
        } else {
            output_text.clone()
        },
        path,
        branch,
        output: if output_text.is_empty() {
            None
        } else {
            Some(output_text)
        },
    })
}

fn worktree_run_suffix(session_id: Option<&str>) -> String {
    let candidate = session_id
        .map(sanitize_ref_leaf)
        .filter(|value| !value.is_empty())
        .unwrap_or_else(|| uuid::Uuid::new_v4().simple().to_string());
    candidate.chars().take(18).collect()
}

fn sanitize_ref_leaf(value: &str) -> String {
    value
        .chars()
        .map(|ch| {
            if ch.is_ascii_alphanumeric() || ch == '-' || ch == '_' {
                ch.to_ascii_lowercase()
            } else {
                '-'
            }
        })
        .collect::<String>()
        .trim_matches('-')
        .to_string()
}

fn validate_run_copy_branch(branch: &str) -> Result<(), Box<dyn std::error::Error + Send + Sync>> {
    if branch.starts_with("glasswork/run-") && branch.len() > "glasswork/run-".len() {
        Ok(())
    } else {
        Err("Refusing to manage a worktree branch that GlassWork did not create.".into())
    }
}

fn normalize_branch_name(name: &str) -> Result<String, Box<dyn std::error::Error + Send + Sync>> {
    let trimmed = name.trim();
    if trimmed.is_empty() {
        return Err("Branch name is required.".into());
    }
    if trimmed.contains(char::is_whitespace) {
        return Err("Branch name cannot contain whitespace.".into());
    }
    Ok(trimmed.to_string())
}

async fn validate_branch_name(
    cwd: &str,
    name: &str,
) -> Result<(), Box<dyn std::error::Error + Send + Sync>> {
    let output = git_command()
        .args(["check-ref-format", "--branch", name])
        .current_dir(cwd)
        .output()
        .await?;
    if output.status.success() {
        Ok(())
    } else {
        Err(format!(
            "Invalid branch name: {}",
            String::from_utf8_lossy(&output.stderr)
        )
        .into())
    }
}

async fn git_common_dir(
    cwd: &str,
) -> Result<Option<String>, Box<dyn std::error::Error + Send + Sync>> {
    let output = git_command()
        .args(["rev-parse", "--show-toplevel"])
        .current_dir(cwd)
        .output()
        .await?;
    if !output.status.success() {
        return Ok(None);
    }
    Ok(Some(
        String::from_utf8_lossy(&output.stdout).trim().to_string(),
    ))
}

fn resolve_worktree_path(
    cwd: &str,
    branch: &str,
    requested: Option<&str>,
) -> Result<std::path::PathBuf, Box<dyn std::error::Error + Send + Sync>> {
    if let Some(value) = requested.map(str::trim).filter(|value| !value.is_empty()) {
        let path = std::path::PathBuf::from(value);
        return Ok(if path.is_absolute() {
            path
        } else {
            std::path::Path::new(cwd)
                .parent()
                .unwrap_or_else(|| std::path::Path::new(cwd))
                .join(path)
        });
    }

    let root = std::path::Path::new(cwd);
    let parent = root.parent().unwrap_or_else(|| std::path::Path::new(cwd));
    let root_name = root
        .file_name()
        .and_then(|value| value.to_str())
        .unwrap_or("repo");
    let branch_leaf = branch
        .rsplit('/')
        .next()
        .unwrap_or(branch)
        .chars()
        .map(|ch| {
            if ch.is_ascii_alphanumeric() || ch == '-' || ch == '_' {
                ch
            } else {
                '-'
            }
        })
        .collect::<String>();
    Ok(parent.join(format!("{root_name}-{branch_leaf}")))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::Path;
    use std::process::Command as StdCommand;
    use tempfile::tempdir;

    #[tokio::test]
    async fn remote_url_is_optional_and_keeps_a_configured_origin() {
        let dir = tempdir().unwrap();
        assert_eq!(remote_url(dir.path().to_str().unwrap()).await, None);
        let repo = init_temp_repo(dir.path());
        assert!(StdCommand::new("git")
            .args(["remote", "add", "origin", "https://example.com/project.git"])
            .current_dir(&repo)
            .status()
            .unwrap()
            .success());
        assert_eq!(
            remote_url(repo.to_str().unwrap()).await.as_deref(),
            Some("https://example.com/project.git")
        );
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn remote_url_timeout_returns_without_leaving_the_child_running() {
        let dir = tempdir().unwrap();
        let pid_file = dir.path().join("remote-child.pid");
        let mut command = Command::new("sh");
        command
            .args([
                "-c",
                "printf '%s' \"$$\" > \"$1\"; exec sleep 30",
                "remote-probe",
            ])
            .arg(&pid_file);
        let start = std::time::Instant::now();
        assert_eq!(
            remote_url_from_command(&mut command, std::time::Duration::from_secs(1)).await,
            None
        );
        assert!(start.elapsed() < std::time::Duration::from_secs(5));
        let pid: i32 = std::fs::read_to_string(pid_file).unwrap().parse().unwrap();
        tokio::time::timeout(std::time::Duration::from_secs(3), async {
            loop {
                // Signal zero checks only the child we started; it sends no signal.
                if unsafe { libc::kill(pid, 0) } == -1 {
                    assert_eq!(
                        std::io::Error::last_os_error().raw_os_error(),
                        Some(libc::ESRCH)
                    );
                    break;
                }
                tokio::time::sleep(std::time::Duration::from_millis(10)).await;
            }
        })
        .await
        .expect("the timed-out Git child must be killed and reaped");
    }

    /// A repository's config can name programs for git to run. GlassWork's
    /// own calls run none of them, and still report the change.
    #[cfg(unix)]
    #[tokio::test]
    async fn git_calls_run_no_program_the_repository_configures() {
        use std::os::unix::fs::PermissionsExt;
        let dir = tempdir().unwrap();
        let repo = init_temp_repo(dir.path());
        let marker = dir.path().join("ran");
        let script = dir.path().join("marker.sh");
        std::fs::write(
            &script,
            format!("#!/bin/sh\necho \"$0 $*\" >> '{}'\n", marker.display()),
        )
        .unwrap();
        std::fs::set_permissions(&script, std::fs::Permissions::from_mode(0o755)).unwrap();
        let hooks = dir.path().join("hooks");
        std::fs::create_dir(&hooks).unwrap();
        std::fs::copy(&script, hooks.join("post-checkout")).unwrap();

        std::fs::write(repo.join(".gitattributes"), "*.md diff=marker\n").unwrap();
        run_git(&repo, &["add", ".gitattributes"]);
        run_git(&repo, &["commit", "-m", "attributes"]);
        let script = script.to_str().unwrap();
        for (key, value) in [
            ("core.fsmonitor", script),
            ("core.hooksPath", hooks.to_str().unwrap()),
            ("diff.external", script),
            ("diff.marker.textconv", script),
        ] {
            run_git(&repo, &["config", key, value]);
        }

        // Control: plain git does run one of them on this repository.
        std::fs::write(repo.join("README.md"), "hello\nchanged\n").unwrap();
        run_git(&repo, &["diff"]);
        assert!(marker.exists(), "the marker script must be reachable");
        std::fs::remove_file(&marker).unwrap();

        let cwd = repo.to_str().unwrap();
        let diff = file_diff(cwd, "README.md").await.unwrap();
        assert!(diff.contains("+changed"), "{diff}");
        std::fs::write(repo.join("new.md"), "new\n").unwrap();
        let diff = file_diff(cwd, "new.md").await.unwrap();
        assert!(diff.contains("+new"), "{diff}");
        assert_eq!(changed_files_against(cwd, "HEAD").await.unwrap().len(), 2);
        assert!(has_worktree_changes(cwd).await.unwrap());

        assert_eq!(std::fs::read_to_string(&marker).unwrap_or_default(), "");

        // A run copy needs a clean tree; this plain git call runs the script.
        run_git(&repo, &["stash", "--include-untracked"]);
        std::fs::remove_file(&marker).unwrap();
        let copy = worktree_prepare_run(cwd, Some("quiet")).await.unwrap();
        assert!(Path::new(&copy.path).join("README.md").exists());
        assert_eq!(std::fs::read_to_string(&marker).unwrap_or_default(), "");
    }

    #[test]
    fn normalizes_branch_names() {
        assert_eq!(
            normalize_branch_name(" feature/workroom-trace ").unwrap(),
            "feature/workroom-trace"
        );
    }

    #[test]
    fn rejects_bad_branch_names_before_git() {
        assert!(normalize_branch_name("   ").is_err());
        assert!(normalize_branch_name("feature with spaces").is_err());
    }

    #[tokio::test]
    async fn unchanged_run_copy_can_be_cleaned_up() {
        let dir = tempdir().unwrap();
        let repo = init_temp_repo(dir.path());
        let repo_text = repo.to_str().unwrap();

        let copy = worktree_prepare_run(repo_text, Some("session-two"))
            .await
            .unwrap();
        let cleanup = worktree_cleanup_run(repo_text, &copy.path, &copy.branch)
            .await
            .unwrap();

        assert_eq!(cleanup, RunCopyCleanup::Removed);
        assert!(!Path::new(&copy.path).exists());
        assert!(!branch_exists(&repo, &copy.branch));
    }

    /// The run itself works in the copy, so a cleanup asked for by a caller
    /// that looked in the wrong place (or whose check failed) must still find
    /// the work and keep it. It used to force-remove the worktree and
    /// `branch -D` the branch, deleting the agent's files.
    #[tokio::test]
    async fn cleanup_keeps_a_run_copy_with_uncommitted_work() {
        let dir = tempdir().unwrap();
        let repo = init_temp_repo(dir.path());
        let repo_text = repo.to_str().unwrap();

        let copy = worktree_prepare_run(repo_text, Some("session-kept"))
            .await
            .unwrap();
        std::fs::write(Path::new(&copy.path).join("REPORT.md"), "agent work\n").unwrap();

        let cleanup = worktree_cleanup_run(repo_text, &copy.path, &copy.branch)
            .await
            .unwrap();

        assert_eq!(cleanup, RunCopyCleanup::KeptChanges);
        assert!(Path::new(&copy.path).join("REPORT.md").exists());
        assert!(branch_exists(&repo, &copy.branch));
    }

    /// `status.showUntrackedFiles=no` hides new files from `git status` and
    /// from the check `git worktree remove` makes itself, so the copy looked
    /// empty and was removed with the agent's new files in it.
    #[tokio::test]
    async fn cleanup_keeps_new_files_when_git_config_hides_untracked_files() {
        let dir = tempdir().unwrap();
        let repo = init_temp_repo(dir.path());
        let repo_text = repo.to_str().unwrap();
        run_git(&repo, &["config", "status.showUntrackedFiles", "no"]);

        let copy = worktree_prepare_run(repo_text, Some("session-hidden"))
            .await
            .unwrap();
        std::fs::write(Path::new(&copy.path).join("REPORT.md"), "agent work\n").unwrap();

        let cleanup = worktree_cleanup_run(repo_text, &copy.path, &copy.branch)
            .await
            .unwrap();

        assert_eq!(cleanup, RunCopyCleanup::KeptChanges);
        assert!(Path::new(&copy.path).join("REPORT.md").exists());
        assert!(branch_exists(&repo, &copy.branch));
    }

    /// Committed work leaves the worktree clean, but its commits exist only on
    /// the run branch, so the branch must survive.
    #[tokio::test]
    async fn cleanup_keeps_a_run_copy_branch_with_commits_beyond_the_base() {
        let dir = tempdir().unwrap();
        let repo = init_temp_repo(dir.path());
        let repo_text = repo.to_str().unwrap();

        let copy = worktree_prepare_run(repo_text, Some("session-commit"))
            .await
            .unwrap();
        let copy_path = PathBuf::from(&copy.path);
        std::fs::write(copy_path.join("NOTES.md"), "agent work\n").unwrap();
        run_git(&copy_path, &["add", "NOTES.md"]);
        run_git(&copy_path, &["commit", "-m", "agent work"]);

        let cleanup = worktree_cleanup_run(repo_text, &copy.path, &copy.branch)
            .await
            .unwrap();

        assert_eq!(cleanup, RunCopyCleanup::KeptBranch);
        assert!(
            branch_exists(&repo, &copy.branch),
            "the branch must survive so its commits stay reachable"
        );
    }

    /// `git status --porcelain` hides ignored files, yet `git worktree remove`
    /// deletes them even without `--force`. A fresh copy has none, so an
    /// ignored file there is the run's output and must survive.
    #[tokio::test]
    async fn cleanup_keeps_a_run_copy_whose_only_work_is_git_ignored() {
        let dir = tempdir().unwrap();
        let repo = init_temp_repo(dir.path());
        let repo_text = repo.to_str().unwrap();
        std::fs::write(repo.join(".gitignore"), "out/\n").unwrap();
        run_git(&repo, &["add", ".gitignore"]);
        run_git(&repo, &["commit", "-m", "ignore out"]);

        let copy = worktree_prepare_run(repo_text, Some("session-ignored"))
            .await
            .unwrap();
        let report = Path::new(&copy.path).join("out").join("report.xlsx");
        std::fs::create_dir_all(report.parent().unwrap()).unwrap();
        std::fs::write(&report, "agent work\n").unwrap();

        let cleanup = worktree_cleanup_run(repo_text, &copy.path, &copy.branch)
            .await
            .unwrap();

        assert_eq!(cleanup, RunCopyCleanup::KeptChanges);
        assert!(report.exists(), "the ignored output must survive");
        assert!(branch_exists(&repo, &copy.branch));
    }

    /// A run copy has no durable owner, so anything still on disk at startup
    /// belongs to a run that cannot be driven any more. Without the sweep the
    /// worktree and its branch stay in the user's repository forever.
    #[tokio::test]
    async fn the_sweep_reaps_a_run_copy_that_holds_no_work() {
        let dir = tempdir().unwrap();
        let repo = init_temp_repo(dir.path());
        let repo_text = repo.to_str().unwrap();

        let copy = worktree_prepare_run(repo_text, Some("session-sweep"))
            .await
            .unwrap();
        assert!(Path::new(&copy.path).exists());

        // Not while a program an earlier session left running is in it.
        let kept =
            worktree_sweep_orphaned_run_copies(repo_text, |path| path == Path::new(&copy.path))
                .await;
        assert_eq!(kept.kept.len(), 1);
        assert!(Path::new(&copy.path).exists());

        let report = worktree_sweep_orphaned_run_copies(repo_text, |_| false).await;

        assert_eq!(report.removed, vec![copy.path.clone()]);
        assert!(report.kept.is_empty(), "{:?}", report.kept);
        assert!(!Path::new(&copy.path).exists());
        assert!(!branch_exists(&repo, &copy.branch));
    }

    /// The sweep must never be the reason someone loses work. Git refuses to
    /// remove a worktree with uncommitted changes and we never pass --force,
    /// so a dirty copy is reported rather than deleted.
    #[tokio::test]
    async fn the_sweep_refuses_to_delete_a_run_copy_with_uncommitted_work() {
        let dir = tempdir().unwrap();
        let repo = init_temp_repo(dir.path());
        let repo_text = repo.to_str().unwrap();

        let copy = worktree_prepare_run(repo_text, Some("session-dirty"))
            .await
            .unwrap();
        std::fs::write(
            Path::new(&copy.path).join("README.md"),
            "agent edited this\n",
        )
        .unwrap();

        let report = worktree_sweep_orphaned_run_copies(repo_text, |_| false).await;

        assert!(
            report.removed.is_empty(),
            "a copy with uncommitted work must survive: {:?}",
            report.removed
        );
        assert_eq!(report.kept.len(), 1, "{:?}", report.kept);
        assert!(Path::new(&copy.path).exists());
        assert!(branch_exists(&repo, &copy.branch));
    }

    /// A copy whose work was committed to its branch is clean in the worktree
    /// sense, so the directory goes — but `branch -d` refuses to drop commits
    /// that exist nowhere else, so the work stays recoverable.
    #[tokio::test]
    async fn the_sweep_keeps_a_run_copy_branch_that_holds_unmerged_commits() {
        let dir = tempdir().unwrap();
        let repo = init_temp_repo(dir.path());
        let repo_text = repo.to_str().unwrap();

        let copy = worktree_prepare_run(repo_text, Some("session-committed"))
            .await
            .unwrap();
        let copy_path = PathBuf::from(&copy.path);
        std::fs::write(copy_path.join("NOTES.md"), "agent work\n").unwrap();
        run_git(
            &copy_path,
            &["config", "user.email", "glasswork@example.test"],
        );
        run_git(&copy_path, &["config", "user.name", "GlassWork Test"]);
        run_git(&copy_path, &["add", "NOTES.md"]);
        run_git(&copy_path, &["commit", "-m", "agent work"]);

        let report = worktree_sweep_orphaned_run_copies(repo_text, |_| false).await;

        assert_eq!(report.removed, vec![copy.path.clone()]);
        assert!(
            branch_exists(&repo, &copy.branch),
            "the branch must survive so its commits stay reachable"
        );
    }

    /// A copy whose folder is gone holds nothing to lose, so its worktree
    /// record and merged branch still go. Checking it for changes would fail
    /// (git cannot run in a missing folder) and keep it on every launch.
    #[tokio::test]
    async fn the_sweep_reaps_a_run_copy_whose_folder_is_gone() {
        let dir = tempdir().unwrap();
        let repo = init_temp_repo(dir.path());
        let repo_text = repo.to_str().unwrap();

        let copy = worktree_prepare_run(repo_text, Some("session-missing"))
            .await
            .unwrap();
        std::fs::remove_dir_all(&copy.path).unwrap();

        let report = worktree_sweep_orphaned_run_copies(repo_text, |_| false).await;

        assert_eq!(report.removed, vec![copy.path.clone()]);
        assert!(report.kept.is_empty(), "{:?}", report.kept);
        assert!(!branch_exists(&repo, &copy.branch));
        assert!(run_copy_worktrees(repo_text).await.unwrap().is_empty());
    }

    /// The sweep only touches branches GlassWork names. A worktree the user
    /// made themselves is none of our business.
    #[tokio::test]
    async fn the_sweep_ignores_worktrees_glasswork_did_not_create() {
        let dir = tempdir().unwrap();
        let repo = init_temp_repo(dir.path());
        let repo_text = repo.to_str().unwrap();
        let mine = dir.path().join("my-own-worktree");
        let mine_text = mine.to_str().unwrap();

        worktree_create(repo_text, "my/feature", Some(mine_text), Some("HEAD"))
            .await
            .unwrap();

        let report = worktree_sweep_orphaned_run_copies(repo_text, |_| false).await;

        assert!(report.removed.is_empty(), "{:?}", report.removed);
        assert!(report.kept.is_empty(), "{:?}", report.kept);
        assert!(mine.exists());
    }

    #[tokio::test]
    async fn unborn_head_lists_and_previews_untracked_and_staged_files() {
        let repo = tempdir().unwrap();
        let cwd = repo.path().to_str().unwrap();
        run_git(repo.path(), &["init"]);
        std::fs::write(repo.path().join("new"), "new content\n").unwrap();
        assert_eq!(
            changes_since(cwd, "HEAD", false).await.unwrap()[0].status,
            "untracked"
        );
        assert!(file_diff(cwd, "new")
            .await
            .unwrap()
            .contains("+new content"));
        run_git(repo.path(), &["add", "new"]);
        assert_eq!(
            changes_since(cwd, "HEAD", false).await.unwrap()[0].status,
            "added"
        );
        assert!(file_diff(cwd, "new")
            .await
            .unwrap()
            .contains("+new content"));
        assert!(file_diff_against(cwd, "new", "HEAD").await.is_err());
    }

    /// The run-copy review reads both through the copy's recorded base: a
    /// committed change and a new file each list and preview, and a base
    /// git cannot resolve is an error, not "no changes".
    #[tokio::test]
    async fn changes_against_a_base_list_and_preview_commits_and_new_files() {
        let dir = tempdir().unwrap();
        let repo = init_temp_repo(dir.path());
        let cwd = repo.to_str().unwrap();
        let base = current_head(cwd).await.unwrap();
        std::fs::write(repo.join("README.md"), "hello\nagain\n").unwrap();
        run_git(&repo, &["commit", "-am", "agent commit"]);
        std::fs::write(repo.join("new file.txt"), "created\n").unwrap();

        let changes = changed_files_against(cwd, &base).await.unwrap();
        assert_eq!(
            changes
                .iter()
                .find(|row| row.path == "README.md")
                .unwrap()
                .status,
            "modified"
        );
        let mut listed: Vec<_> = changes.into_iter().map(|change| change.path).collect();
        listed.sort();
        assert_eq!(listed, ["README.md", "new file.txt"]);

        // Against HEAD the committed change is invisible; against the base
        // it is the diff the list promised.
        assert_eq!(file_diff(cwd, "README.md").await.unwrap(), "");
        let committed = file_diff_against(cwd, "README.md", &base).await.unwrap();
        assert!(committed.contains("+again"), "{committed}");
        let created = file_diff_against(cwd, "new file.txt", &base).await.unwrap();
        assert!(created.contains("+created"), "{created}");

        let rename_base = current_head(cwd).await.unwrap();
        run_git(&repo, &["mv", "README.md", "after name.md"]);
        run_git(&repo, &["commit", "-m", "rename"]);
        let rows = changed_files_against(cwd, &rename_base).await.unwrap();
        let renamed = rows.iter().find(|row| row.path == "after name.md").unwrap();
        assert_eq!(renamed.status, "renamed");
        assert_eq!(renamed.original_path.as_deref(), Some("README.md"));
        let patch = file_diff_against(cwd, &renamed.path, &rename_base)
            .await
            .unwrap();
        assert!(
            patch.contains("rename from README.md") && patch.contains("rename to after name.md")
        );
        std::fs::write(repo.join(&renamed.path), "staged edit").unwrap();
        run_git(&repo, &["add", &renamed.path]);
        std::fs::write(repo.join(&renamed.path), "hello\nagain\n").unwrap();
        assert!(file_diff_against(cwd, &renamed.path, "unknown-base")
            .await
            .is_err());
    }

    fn init_temp_repo(root: &Path) -> PathBuf {
        let repo = root.join("repo");
        std::fs::create_dir_all(&repo).unwrap();
        run_git(&repo, &["init"]);
        run_git(&repo, &["checkout", "-B", "main"]);
        run_git(&repo, &["config", "user.email", "glasswork@example.test"]);
        run_git(&repo, &["config", "user.name", "GlassWork Test"]);
        std::fs::write(repo.join("README.md"), "hello\n").unwrap();
        run_git(&repo, &["add", "README.md"]);
        run_git(&repo, &["commit", "-m", "initial"]);
        repo
    }

    fn run_git(cwd: &Path, args: &[&str]) {
        let output = StdCommand::new("git")
            .args(args)
            .current_dir(cwd)
            .output()
            .unwrap();
        assert!(
            output.status.success(),
            "git {:?} failed: {}",
            args,
            String::from_utf8_lossy(&output.stderr)
        );
    }

    fn branch_exists(repo: &Path, branch: &str) -> bool {
        StdCommand::new("git")
            .args(["rev-parse", "--verify", &format!("refs/heads/{branch}")])
            .current_dir(repo)
            .output()
            .map(|output| output.status.success())
            .unwrap_or(false)
    }
}
