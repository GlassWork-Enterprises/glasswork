//! Resource identity and resolution — the shared decision layer between
//! "the agent named a target" and "a substrate module acts on it".
//!
//! Narrow by design (a deliberate scope decision, 2026-07-31): this module
//! owns **identity** (which artifact family a path belongs to),
//! **resolution** (which existing live model a target maps to, if any),
//! and — as the tool facades land — **authorization and lifecycle** for
//! resolved handles. It does NOT own format parsing, import execution,
//! hashing utilities, or extraction helpers; those stay in their substrate
//! modules. Resolution returns a verdict; the substrate executes it.
//!
//! Stage A scope: spreadsheet targets. The same shape extends to other
//! substrates when their adapters need shared resolution.

use crate::storage::spreadsheet_model::{self, LiveSpreadsheetModel, SpreadsheetModelReuse};
use std::path::Path;

pub use crate::storage::artifact_versions::version_family_key;

/// Where a spreadsheet target resolves. Ordering is part of the contract
/// and is deliberate:
///
/// 1. `Live` — the newest live Workbench model in the target's version
///    family. Resolved FIRST, before exact path/hash affinity: an old
///    `Plan.xlsx` model may still exist after Workbench advanced to
///    `Plan_v02.xlsx`, and returning that exact match would be stale.
/// 2. `Reusable` — a byte-identical prior import of this exact path
///    (path + SHA-256 match; truncated models never reuse, or a larger
///    re-import would become impossible).
/// 3. `BoundCreated` — a model created against this target, which does not
///    exist on disk until export. Only consulted for an absent file, so it
///    can never shadow real workbook bytes.
/// 4. `Fresh` — no existing model owns the target; the caller imports.
///
/// Resolution only DECIDES. It performs no sandbox checks, no approvals,
/// and no imports — the consent boundary (sandbox Read check plus any
/// required approval) belongs to the caller acting on the verdict, and a
/// handle may enter a run's authorized scope only through that path.
#[derive(Debug)]
pub enum SpreadsheetResolution {
    Live(LiveSpreadsheetModel),
    Reusable(SpreadsheetModelReuse),
    BoundCreated(SpreadsheetModelReuse),
    Fresh,
}

impl SpreadsheetResolution {
    /// The existing model this target resolves to, when one exists.
    pub fn existing_model_id(&self) -> Option<&str> {
        match self {
            SpreadsheetResolution::Live(live) => Some(&live.model_id),
            SpreadsheetResolution::Reusable(reuse) | SpreadsheetResolution::BoundCreated(reuse) => {
                Some(&reuse.model_id)
            }
            SpreadsheetResolution::Fresh => None,
        }
    }
}

/// Resolve a spreadsheet source path to the model that should serve it.
/// Lookup failures degrade to `Fresh` — storage errors must not turn a
/// read into a hard failure; the import path reports real problems.
pub fn resolve_spreadsheet_source(path: &Path) -> SpreadsheetResolution {
    let source = path.to_string_lossy();
    if let Ok(Some(live)) = spreadsheet_model::find_live_workbench_model_for_version_family(&source)
    {
        return SpreadsheetResolution::Live(live);
    }
    if let Some(hash) = spreadsheet_model::source_file_hash(path) {
        if let Ok(Some(reuse)) = spreadsheet_model::find_reusable_model(&source, &hash) {
            return SpreadsheetResolution::Reusable(reuse);
        }
    }
    // An absent path is either a created model's export target or a genuine
    // miss. Checked last and only when the file is absent, so a real
    // workbook always wins.
    if !path.exists() {
        if let Ok(Some(created)) = spreadsheet_model::find_bound_created_model(&source) {
            return SpreadsheetResolution::BoundCreated(created);
        }
    }
    SpreadsheetResolution::Fresh
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn version_family_key_strips_version_suffixes_case_insensitively() {
        let family = |path: &str| version_family_key(path);
        assert_eq!(
            family("/tmp/Plan_v02.xlsx"),
            Some(("/tmp".into(), "plan".into(), "xlsx".into()))
        );
        assert_eq!(family("/tmp/Plan.xlsx"), family("/tmp/plan_V03.XLSX"));
        // A bare `_v` with no digits is part of the name, not a version.
        assert_eq!(
            family("/tmp/model_v.xlsx"),
            Some(("/tmp".into(), "model_v".into(), "xlsx".into()))
        );
        // No extension → no family (identity requires a concrete format).
        assert_eq!(family("/tmp/Plan"), None);
    }

    #[test]
    fn resolution_reports_fresh_for_unknown_paths() {
        // No storage rows exist for this path in a unit-test process; the
        // verdict must degrade to Fresh, never error.
        let verdict = resolve_spreadsheet_source(Path::new("/nonexistent/never-imported.xlsx"));
        assert!(matches!(verdict, SpreadsheetResolution::Fresh));
        assert!(verdict.existing_model_id().is_none());
    }
}
