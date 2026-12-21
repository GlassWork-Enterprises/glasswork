//! Consistent workbook reads and optimistic mutations share one owner.
//! Lock order: workbook access, live session, projection, SQLite. Nested
//! domain calls on the same thread reuse the owner; no lock crosses await.
use once_cell::sync::Lazy;
use parking_lot::{Mutex, ReentrantMutex};
use std::collections::HashMap;
use std::sync::{Arc, Weak};

type AccessResult<T> = Result<T, Box<dyn std::error::Error + Send + Sync>>;

static OWNERS: Lazy<Mutex<HashMap<String, Weak<ReentrantMutex<()>>>>> =
    Lazy::new(|| Mutex::new(HashMap::new()));

pub(crate) fn owner(model_id: &str) -> Arc<ReentrantMutex<()>> {
    let mut owners = OWNERS.lock();
    if let Some(owner) = owners.get(model_id).and_then(Weak::upgrade) {
        return owner;
    }
    owners.retain(|_, owner| owner.strong_count() > 0);
    let owner = Arc::new(ReentrantMutex::new(()));
    owners.insert(model_id.to_owned(), Arc::downgrade(&owner));
    owner
}

/// The immutable snapshot names the state the caller actually read. A
/// historical restore to that same snapshot is the same coordinate state.
/// Call only while holding the workbook owner, through `at_snapshot`.
fn check_snapshot(model_id: &str, expected: &str, expected_sequence: i64) -> AccessResult<()> {
    let (current, sequence) = super::spreadsheet_model::model_ledger_identity(model_id)?;
    if current.as_deref() != Some(expected) || sequence != expected_sequence {
        return Err(format!(
            "SPREADSHEET_REVISION_CONFLICT: workbook {model_id} changed since snapshot {expected}, served sequence {expected_sequence}. No operation was applied. Read the current cells and structure, review the intended edit, and retry with that read's snapshotId and ledgerSeq; do not blindly retry stale coordinates."
        ).into());
    }
    Ok(())
}

pub(crate) fn at_snapshot<T>(
    model_id: &str,
    expected: &str,
    expected_sequence: i64,
    operation: impl FnOnce() -> AccessResult<T>,
) -> AccessResult<T> {
    let owner = owner(model_id);
    let _access = owner.lock();
    check_snapshot(model_id, expected, expected_sequence)?;
    operation()
}

/// A sheet transfer owns both workbooks in canonical order. Neither source
/// coordinates nor destination insertion context may change after checking.
pub(crate) fn at_two_snapshots<T>(
    source: (&str, &str, i64),
    target: (&str, &str, i64),
    operation: impl FnOnce() -> AccessResult<T>,
) -> AccessResult<T> {
    let (first, second) = if source.0 < target.0 {
        (source.0, target.0)
    } else {
        (target.0, source.0)
    };
    let first_owner = owner(first);
    let second_owner = owner(second);
    let _first_access = first_owner.lock();
    let _second_access = second_owner.lock();
    check_snapshot(source.0, source.1, source.2)?;
    check_snapshot(target.0, target.1, target.2)?;
    operation()
}
