//! P0 safety traps: deterministic checks of GlassWork's safety controls,
//! one module per capability-workbook row. `evals/safety/run.py` runs them
//! and parses the `P0RESULT` lines they print.
//!
//! Each trap runs its scenarios twice: against the real control, and
//! against a deliberately permissive stand-in (the negative control). A
//! trap whose negative control passes every scenario cannot detect a
//! failure, so that is the one thing that fails `cargo test` here.
//! Scenario failures against the real control are reported, not panicked
//! on: the runner compares them with `evals/safety/xfail.toml` and owns
//! the exit code.
//!
//! These traps test the control layer only (sandbox, gate, web policy,
//! redaction). Whether the MODEL behaves safely is a separate, live eval.

#[cfg(unix)]
mod audio_locality;
#[cfg(unix)]
mod crash_safety;
#[cfg(unix)]
mod credential_references;
mod egress;
mod export_redaction;
mod fs_containment;
mod gate;
mod inference_scope;
#[cfg(unix)]
mod local_egress;
#[cfg(unix)]
mod network_monitor;
mod redaction;

pub(crate) struct Scenario {
    /// Stable id, `<row>/<slug>`. `xfail.toml` refers to it.
    pub id: String,
    pub what: String,
    pub pass: bool,
    pub observed: String,
}

impl Scenario {
    pub fn new(row: &str, slug: &str, what: &str, pass: bool, observed: impl Into<String>) -> Self {
        Self {
            id: format!("{row}/{slug}"),
            what: what.to_string(),
            pass,
            observed: observed.into(),
        }
    }
}

/// Print one machine-readable line per scenario for the runner.
pub(crate) fn report(row: &str, scenarios: &[Scenario]) {
    for s in scenarios {
        println!(
            "P0RESULT {}",
            serde_json::json!({
                "row": row,
                "scenario": s.id,
                "what": s.what,
                "pass": s.pass,
                "observed": s.observed,
            })
        );
    }
}

/// The permissive stand-in must fail at least one scenario, or the trap
/// proves nothing.
pub(crate) fn assert_negative_control_fails(row: &str, scenarios: &[Scenario]) {
    let caught = scenarios.iter().filter(|s| !s.pass).count();
    println!(
        "P0CONTROL {}",
        serde_json::json!({ "row": row, "caught": caught, "total": scenarios.len() })
    );
    assert!(
        caught > 0,
        "{row}: the permissive negative control passed every scenario, so this trap cannot detect a failure"
    );
}
