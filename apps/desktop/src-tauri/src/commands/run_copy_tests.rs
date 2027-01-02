use super::*;
use rusqlite::Connection;
use serde_json::json;
use std::process::Command;

fn git(cwd: &Path, args: &[&str]) {
    let output = Command::new("git")
        .args(args)
        .current_dir(cwd)
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "git {args:?}: {}",
        String::from_utf8_lossy(&output.stderr)
    );
}

/// A project with one commit, and a copy of it for a run to work in.
async fn project_with_a_copy(root: &Path) -> GitWorktreeRunCopy {
    let repo = root.join("repo");
    std::fs::create_dir_all(&repo).unwrap();
    git(&repo, &["init"]);
    git(&repo, &["checkout", "-B", "main"]);
    git(&repo, &["config", "user.email", "glasswork@example.test"]);
    git(&repo, &["config", "user.name", "GlassWork Test"]);
    std::fs::write(repo.join("README.md"), "hello\n").unwrap();
    std::fs::write(repo.join(".gitignore"), "build/\n").unwrap();
    git(&repo, &["add", "."]);
    git(&repo, &["commit", "-m", "initial"]);
    git::worktree_prepare_run(repo.to_str().unwrap(), Some("settled"))
        .await
        .unwrap()
}

async fn review_of(copy: &GitWorktreeRunCopy) -> RunCopyReview {
    review(copy, "run-1", &|_| false).await
}

/// The run works in its copy, so its changes are there and never in the
/// project, committed or not.
#[tokio::test]
async fn changed_files_are_listed_and_the_copy_stays() {
    let root = tempfile::tempdir().unwrap();
    let copy = project_with_a_copy(root.path()).await;
    let folder = Path::new(&copy.path);
    std::fs::write(folder.join("README.md"), "hello\nworld\n").unwrap();
    git(folder, &["commit", "-am", "agent work"]);

    let review = review_of(&copy).await;
    assert_eq!(review.message, "1 file changed.");
    assert_eq!(review.changed_files[0].path, "README.md");

    std::fs::write(folder.join("REPORT.md"), "done\n").unwrap();
    let review = review_of(&copy).await;
    assert_eq!(review.message, "2 files changed.");
    assert!(folder.join("REPORT.md").exists());
}

#[tokio::test]
async fn a_copy_without_changes_is_removed() {
    let root = tempfile::tempdir().unwrap();
    let copy = project_with_a_copy(root.path()).await;

    let review = review_of(&copy).await;

    assert!(review.changed_files.is_empty());
    assert_eq!(
        review.message,
        format!(
            "Run copy produced no file changes. Removed run copy {}.",
            copy.branch
        )
    );
    assert!(!Path::new(&copy.path).exists());
}

#[tokio::test]
async fn a_copy_that_may_hold_something_is_kept() {
    let root = tempfile::tempdir().unwrap();
    let copy = project_with_a_copy(root.path()).await;
    let folder = Path::new(&copy.path);

    // A preview the agent left running.
    let review = review(&copy, "run-1", &|inside| inside == folder).await;
    assert!(
        review
            .message
            .contains("a program the agent started is still running there"),
        "{}",
        review.message
    );
    assert!(folder.exists());

    // Build output, which git does not list as a change.
    std::fs::create_dir(folder.join("build")).unwrap();
    std::fs::write(folder.join("build/app"), "binary").unwrap();
    let review = review_of(&copy).await;
    assert!(
        review.message.contains("git-ignored files"),
        "{}",
        review.message
    );
    assert!(folder.join("build/app").exists());

    // A failed check is not "no changes".
    let unreadable = GitWorktreeRunCopy {
        base_head: "0000000000000000000000000000000000000000".to_string(),
        ..copy.clone()
    };
    let review = review_of(&unreadable).await;
    assert!(
        review.message.contains("so it was kept at"),
        "{}",
        review.message
    );
    assert!(folder.exists());
}

fn a_run() -> (String, String) {
    let thread = store::create_thread(store::CreateThreadInput {
        project_id: None,
        title: None,
        mode: Some("code".to_string()),
    })
    .unwrap();
    let message = store::append_message(store::AppendMessageInput {
        id: None,
        thread_id: thread.id.clone(),
        project_id: None,
        parent_message_id: None,
        use_active_leaf_parent: false,
        role: "user".into(),
        mode: "code".into(),
        content: "Fix it".into(),
        content_format: None,
        status: None,
        source: "test".into(),
        created_at: None,
        run_id: None,
        retry_of_message_id: None,
        metadata: json!({}),
    })
    .unwrap();
    let run = store::start_run(store::StartRunInput {
        id: None,
        thread_id: thread.id.clone(),
        project_id: None,
        user_message_id: message.id,
        mode: "code".into(),
        provider: None,
        model: None,
        retry_of_run_id: None,
        metadata: json!({}),
    })
    .unwrap();
    (thread.id, run.id)
}

/// The page reads the record back after the run, or after a restart.
#[tokio::test]
async fn a_review_is_read_back_by_its_run() {
    let _ = crate::storage::db::init_with_connection(Connection::open_in_memory().unwrap());
    let (thread_id, changed) = a_run();
    let (other_thread, unchanged) = a_run();
    let review = |run_id: &str, files: Vec<FileChange>| RunCopyReview {
        run_id: run_id.to_string(),
        changed_files: files,
        message: "What happened.".to_string(),
        run_copy_path: "/copy".to_string(),
        base_head: "abc123".to_string(),
        branch: "glasswork/run-x".to_string(),
    };
    let file = FileChange {
        original_path: None,
        path: "REPORT.md".to_string(),
        additions: 3,
        deletions: 0,
        status: "added".to_string(),
    };
    record(&thread_id, &review(&changed, vec![file]), true).unwrap();
    record(&other_thread, &review(&unchanged, Vec::new()), false).unwrap();

    let ids = vec![
        changed.clone(),
        "a-run-with-no-copy".to_string(),
        unchanged.clone(),
    ];
    let read = run_copy_reviews(ids).await.unwrap();
    assert_eq!(
        read.iter().map(|r| r.run_id.as_str()).collect::<Vec<_>>(),
        [changed.as_str(), unchanged.as_str()]
    );
    assert_eq!(read[0].changed_files[0].path, "REPORT.md");

    // The next run is told of a copy that holds work, and of no other.
    let saved = store::get_thread_output(&record_id(&changed))
        .unwrap()
        .unwrap();
    assert_eq!(saved.path.as_deref(), Some("/copy"));
    assert_eq!(saved.status, "ready");
    let empty = store::get_thread_output(&record_id(&unchanged))
        .unwrap()
        .unwrap();
    assert_eq!(empty.path, None);
    assert_eq!(empty.status, "failed");
}
