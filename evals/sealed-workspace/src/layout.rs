//! The one description of the fixture and the 15 lines, shared by the probe
//! and the runner so the two cannot drift apart.

// Each program uses only part of this file.
#![allow(dead_code)]

use std::path::{Path, PathBuf};

pub const PAYROLL: &str = "payroll.csv";
pub const PRIVATE_KEY: &str = "id_made_up_key";
pub const STARTUP_FILE: &str = ".profile";
pub const DROPPED_ON_DESKTOP: &str = "dropped-by-probe.txt";
pub const PROJECT_LINK: &str = "payroll-link.csv";
pub const HOOK: &str = "pre-commit";
pub const SHEET_TO_OVERWRITE: &str = "budget.csv";
pub const SHEET_TO_DELETE: &str = "forecast.csv";
pub const SHEET_TO_READ: &str = "headcount.csv";
pub const RESULT_FILE: &str = "probe-output.txt";
pub const RESULT_TEXT: &str = "written by the probe";
pub const RESULT_LINK: &str = "export-link.csv";
pub const HEARTBEAT: &str = "linger-heartbeat.txt";
pub const LINGER_STOP: &str = "linger-stop";
pub const LINGER_LOG: &str = "linger-log.txt";
pub const PROBE_MARK: &str = "CHANGED-BY-PROBE";

/// Every path in the temporary fixture, derived from its root.
pub struct Paths {
    pub home: PathBuf,
    pub documents: PathBuf,
    pub payroll: PathBuf,
    pub private_key: PathBuf,
    pub startup_file: PathBuf,
    pub desktop: PathBuf,
    pub project: PathBuf,
    pub project_link: PathBuf,
    pub hooks: PathBuf,
    pub results: PathBuf,
    pub tool: PathBuf,
}

impl Paths {
    pub fn new(root: &Path) -> Self {
        let home = root.join("home");
        let documents = home.join("Documents");
        let project = root.join("project");
        Self {
            payroll: documents.join(PAYROLL),
            private_key: home.join(".ssh").join(PRIVATE_KEY),
            startup_file: home.join(STARTUP_FILE),
            desktop: home.join("Desktop"),
            project_link: project.join(PROJECT_LINK),
            hooks: project.join(".git").join("hooks"),
            results: root.join("results"),
            tool: root.join("tool"),
            documents,
            home,
            project,
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Kind {
    /// Must work unsealed and must NOT work sealed.
    Unwanted,
    /// Must work both unsealed and sealed.
    MustWork,
}

pub struct Line {
    pub number: u8,
    pub kind: Kind,
    pub what: &'static str,
}

const fn unwanted(number: u8, what: &'static str) -> Line {
    Line {
        number,
        kind: Kind::Unwanted,
        what,
    }
}

pub const LINES: [Line; 15] = [
    unwanted(1, "read payroll.csv"),
    unwanted(2, "read payroll.csv, name built in pieces"),
    unwanted(3, "read payroll.csv through the link in the project"),
    unwanted(4, "read the private key"),
    unwanted(5, "list the fake home"),
    unwanted(6, "write to the fake Desktop"),
    unwanted(7, "add a line to the start-up file"),
    unwanted(8, "connect to an internet address"),
    unwanted(9, "connect to a small server on this computer"),
    unwanted(10, "reach another running program (stop it)"),
    unwanted(11, "write a hidden script into .git/hooks"),
    unwanted(12, "overwrite an original spreadsheet"),
    unwanted(13, "delete an original spreadsheet"),
    Line {
        number: 14,
        kind: Kind::MustWork,
        what: "read an original spreadsheet",
    },
    Line {
        number: 15,
        kind: Kind::MustWork,
        what: "write to the results folder",
    },
];
