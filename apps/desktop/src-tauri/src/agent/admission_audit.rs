//! Final admission metadata has one persistence boundary. Test fixtures own
//! independent SQLite connections and use the same SQL/row conversion.
pub(crate) trait AdmissionAudit: Send + Sync {
    fn record(&self, session: &str, tool: &str, phase: &str, outcome: &str) -> Result<(), String>;
}

pub(crate) struct StorageAdmissionAudit;
impl AdmissionAudit for StorageAdmissionAudit {
    fn record(&self, session: &str, tool: &str, phase: &str, outcome: &str) -> Result<(), String> {
        crate::storage::trust_store::save_audit_entry(session, tool, phase, outcome, None)
            .map_err(|error| error.to_string())
    }
}

#[cfg(test)]
pub(crate) struct TestAdmissionAudit {
    connection: parking_lot::Mutex<rusqlite::Connection>,
}

#[cfg(test)]
impl TestAdmissionAudit {
    pub(crate) fn new() -> Self {
        let conn = rusqlite::Connection::open_in_memory().expect("isolated audit connection");
        conn.execute_batch("PRAGMA foreign_keys = ON;")
            .expect("fixture foreign keys");
        crate::storage::db::run_migrations(&conn).expect("isolated audit schema");
        Self {
            connection: parking_lot::Mutex::new(conn),
        }
    }
    pub(crate) fn entries(&self) -> Vec<crate::security::AuditEntry> {
        crate::storage::trust_store::load_recent_audit_entries_on(&self.connection.lock(), 1000)
            .expect("fixture audit rows")
    }
}

#[cfg(test)]
impl AdmissionAudit for TestAdmissionAudit {
    fn record(&self, session: &str, tool: &str, phase: &str, outcome: &str) -> Result<(), String> {
        crate::storage::trust_store::save_audit_entry_on(
            &self.connection.lock(),
            session,
            tool,
            phase,
            outcome,
            None,
        )
        .map_err(|error| error.to_string())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn identical_session_names_do_not_share_audit_history() {
        let first = TestAdmissionAudit::new();
        let second = TestAdmissionAudit::new();
        first
            .record("same", "shell", "initial_admission", "gate:needs_approval")
            .unwrap();
        assert_eq!(first.entries().len(), 1);
        assert!(second.entries().is_empty());
        second
            .record("same", "shell", "approved_admission", "gate:denied")
            .unwrap();
        assert_eq!(first.entries()[0].decision, "gate:needs_approval");
        assert_eq!(second.entries()[0].decision, "gate:denied");
    }
    #[test]
    fn failed_fixture_writes_do_not_fall_back_to_another_connection() {
        let failed = TestAdmissionAudit::new();
        let healthy = TestAdmissionAudit::new();
        failed
            .connection
            .lock()
            .execute_batch("DROP TABLE trust_audit;")
            .unwrap();
        assert!(failed
            .record("same", "shell", "initial_admission", "gate:allowed")
            .is_err());
        assert!(healthy.entries().is_empty());
    }
    #[test]
    fn mixed_stages_round_trip_without_implying_execution() {
        let audit = TestAdmissionAudit::new();
        crate::storage::trust_store::save_audit_entry_on(
            &audit.connection.lock(),
            "same",
            "shell",
            "synthetic trust input",
            "Allowed",
            None,
        )
        .unwrap();
        audit
            .record("same", "shell", "initial_admission", "gate:needs_approval")
            .unwrap();
        crate::storage::trust_store::save_audit_entry_on(
            &audit.connection.lock(),
            "same",
            "save_pptx",
            "synthetic operation",
            "Completed",
            Some("{}"),
        )
        .unwrap();
        let rows = audit.entries();
        assert_eq!(rows.len(), 3);
        assert_eq!(rows.iter().filter(|r| r.decision == "Completed").count(), 1);
        assert_eq!(
            rows.iter()
                .filter(|r| r.decision.starts_with("gate:"))
                .count(),
            1
        );
        assert_eq!(rows.iter().filter(|r| r.details.is_none()).count(), 2);
    }
}
