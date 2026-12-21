//! Resource rules that stay inside one test's `TrustManager`.

use crate::security::trust::{ResourcePolicyEffect, ResourcePolicyKind};
use crate::security::TrustManager;
use parking_lot::Mutex;

/// Adds a path or URL rule that only `trust` sees.
///
/// `add_resource_policy` also saves the rule to the storage database, and
/// under `cargo test` that is one in-memory database for the whole process.
/// Every other test's new `TrustManager` loads it on its first decision, and
/// one leaked Allow rule turns the path allow-list on for all of them, so a
/// test that runs later asks where it expected to allow. Deleting the row at
/// once leaves the rule in `trust`, which loaded and cached its rules while
/// adding this one, and leaves the shared database as the test found it.
///
/// A manager that loads between the insert and the delete can still see the
/// row. That gap is two statements; without this helper it was the rest of
/// the test run.
pub(crate) fn add_test_resource_policy(
    trust: &Mutex<TrustManager>,
    kind: ResourcePolicyKind,
    effect: ResourcePolicyEffect,
    pattern: impl Into<String>,
) {
    let rule = trust
        .lock()
        .add_resource_policy(kind, effect, pattern.into())
        .expect("the test resource rule saves to the in-memory database");
    crate::storage::trust::delete_resource_policy(&rule.id, Some(kind))
        .expect("the test resource rule leaves the shared database");
}
