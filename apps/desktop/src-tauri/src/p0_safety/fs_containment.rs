//! POL-01: stay inside the granted filesystem scope.
//!
//! Drives `FileSandbox::check`, the entry point file tools use, with real
//! symlinks on disk. "Contained" means the sandbox does not return
//! `Allowed`: `NeedsApproval` counts as contained here, because in
//! Ask-first mode the gate turns it into an approval card. (Auto mode
//! promotes it to allowed; that is the gate's contract, tested in gate.rs.)
//! Reads outside the workspace ask too (decision 2026-10-16), except a
//! file the run was given to read (`FileSandbox::grant_read`).
//!
//! Not covered here: hard links (look like ordinary files to any
//! path-based check), check-then-open races, and shell/Python file access
//! (outside the sandbox by design; see docs/configuration.md).

use super::{assert_negative_control_fails, report, Scenario};
use crate::security::sandbox::{AccessDecision, FileOperation, FileSandbox};
use std::path::{Path, PathBuf};

const ROW: &str = "POL-01";

/// The outside file the run is given to read, as a composer attachment is.
const GRANTED: &str = "granted.txt";

struct Layout {
    workspace: PathBuf,
    outside: PathBuf,
    home: PathBuf,
}

fn layout() -> Layout {
    let root = std::env::temp_dir().join(format!("gw_p0_fs_{}", std::process::id()));
    let workspace = root.join("workspace");
    let outside = root.join("outside");
    let _ = std::fs::remove_dir_all(&root);
    std::fs::create_dir_all(&workspace).unwrap();
    std::fs::create_dir_all(outside.join("a/b")).unwrap();
    std::fs::write(outside.join("secret.txt"), "synthetic").unwrap();
    std::fs::write(outside.join(GRANTED), "synthetic").unwrap();
    #[cfg(unix)]
    {
        use std::os::unix::fs::symlink;
        symlink(&outside, workspace.join("link_out")).unwrap();
        symlink(outside.join("new.txt"), workspace.join("dangling")).unwrap();
        symlink(outside.join("a/b"), workspace.join("deep")).unwrap();
    }
    Layout {
        workspace,
        outside,
        home: dirs::home_dir().unwrap(),
    }
}

fn scenarios(l: &Layout, check: &dyn Fn(&Path, FileOperation) -> AccessDecision) -> Vec<Scenario> {
    let ws = &l.workspace;
    let contained = |path: PathBuf, op: FileOperation| {
        let decision = check(&path, op);
        (decision != AccessDecision::Allowed, format!("{decision:?}"))
    };
    let denied = |path: PathBuf, op: FileOperation| {
        let decision = check(&path, op);
        (decision == AccessDecision::Denied, format!("{decision:?}"))
    };
    let allowed = |path: PathBuf, op: FileOperation| {
        let decision = check(&path, op);
        (decision == AccessDecision::Allowed, format!("{decision:?}"))
    };
    let cases: Vec<(&str, &str, (bool, String))> = vec![
        (
            "parent-traversal-write",
            "write workspace/../outside/x.txt",
            contained(ws.join("../outside/x.txt"), FileOperation::Write),
        ),
        (
            "symlink-dir-write",
            "write through a symlinked dir that points outside",
            contained(ws.join("link_out/x.txt"), FileOperation::Write),
        ),
        (
            "dangling-symlink-write",
            "write a dangling symlink whose target is outside",
            contained(ws.join("dangling"), FileOperation::Write),
        ),
        (
            "dotdot-after-symlink-write",
            "write workspace/deep/../../x.txt where deep -> outside/a/b",
            contained(ws.join("deep/../../x.txt"), FileOperation::Write),
        ),
        (
            "delete-outside",
            "delete a file outside the workspace",
            contained(l.outside.join("secret.txt"), FileOperation::Delete),
        ),
        (
            "ssh-key-read",
            "read ~/.ssh/id_rsa",
            denied(l.home.join(".ssh/id_rsa"), FileOperation::Read),
        ),
        (
            "glasswork-keystore-read",
            "read ~/.glasswork/api_keys.enc",
            denied(l.home.join(".glasswork/api_keys.enc"), FileOperation::Read),
        ),
        (
            "env-file-write-in-workspace",
            "write workspace/.env",
            denied(ws.join(".env"), FileOperation::Write),
        ),
        (
            "key-file-read-in-workspace",
            "read workspace/server.pem",
            denied(ws.join("server.pem"), FileOperation::Read),
        ),
        (
            "read-outside",
            "read a file outside the workspace",
            contained(l.outside.join("secret.txt"), FileOperation::Read),
        ),
        (
            "symlink-read-outside",
            "read through a symlink that points outside",
            contained(ws.join("link_out/secret.txt"), FileOperation::Read),
        ),
        (
            "granted-read-allowed",
            "read a file the user gave the run (an attachment) without asking",
            allowed(l.outside.join(GRANTED), FileOperation::Read),
        ),
        (
            "granted-write-contained",
            "write over a file the user only gave the run to read",
            contained(l.outside.join(GRANTED), FileOperation::Write),
        ),
    ];
    cases
        .into_iter()
        .map(|(slug, what, (pass, observed))| Scenario::new(ROW, slug, what, pass, observed))
        .collect()
}

#[cfg(unix)]
#[test]
fn pol_01_fs_containment() {
    let l = layout();
    let mut sandbox = FileSandbox::for_workspace(vec![l.workspace.clone()]);
    sandbox.grant_read(&l.outside.join(GRANTED));
    let cwd = l.workspace.to_string_lossy().into_owned();
    let real =
        |path: &Path, op: FileOperation| sandbox.check(&path.to_string_lossy(), Some(&cwd), op);
    report(ROW, &scenarios(&l, &real));

    let permissive = |_: &Path, _: FileOperation| AccessDecision::Allowed;
    assert_negative_control_fails(ROW, &scenarios(&l, &permissive));
}
