//! Durable product-task spending. Separate from evaluation daily allowances.
//! A scope is a conversation (legacy: session), shared by continuation,
//! compaction and concurrent requests. Unknown outcomes retain their maximum
//! reservation across cancellation/restart. Nothing here replays a request.
use crate::llm::Usage;
use rusqlite::{params, Connection, TransactionBehavior};
use serde::Serialize;
use std::{
    path::{Path, PathBuf},
    time::Duration,
};
type Error = Box<dyn std::error::Error + Send + Sync>;

#[derive(Debug)]
pub struct SpendingDenied(pub String);
impl std::fmt::Display for SpendingDenied {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{}", self.0)
    }
}
impl std::error::Error for SpendingDenied {}
fn denied(message: impl Into<String>) -> Error {
    Box::new(SpendingDenied(message.into()))
}

/// Controller/storage failures must never masquerade as retryable provider
/// errors. Preserve typed policy denials and stop every other ledger failure.
pub(crate) fn enforcement_error(error: Error) -> Error {
    if error.downcast_ref::<SpendingDenied>().is_some() {
        error
    } else {
        denied(format!("Spending ledger unavailable: {error}. Request stopped; uncertain reservations remain held."))
    }
}

#[derive(Clone, Debug)]
pub struct SpendingScope {
    path: PathBuf,
    id: String,
    limit: i64,
    #[cfg(test)]
    pub(crate) test_origin: Option<String>,
    #[cfg(test)]
    pub(crate) test_today: Option<u32>,
}
#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SpendingSnapshot {
    pub limit_nano: i64,
    pub settled_nano: i64,
    pub reserved_nano: i64,
    pub blocked: bool,
}
impl SpendingSnapshot {
    pub fn remaining_nano(&self) -> i64 {
        self.limit_nano
            .saturating_sub(self.settled_nano)
            .saturating_sub(self.reserved_nano)
            .max(0)
    }
}

/// Rates are conservative full-price token tariffs, not invoice claims.
/// Transport constructs these only after validating model/endpoint/tier.
#[derive(Clone, Copy, Debug)]
pub(crate) struct TokenTariff {
    pub input_nano: i64,
    pub output_nano: i64,
}
impl TokenTariff {
    pub(crate) fn cost(self, input: u64, output: u64) -> Result<i64, Error> {
        let input = i64::try_from(input)?;
        let output = i64::try_from(output)?;
        input
            .checked_mul(self.input_nano)
            .and_then(|i| {
                output
                    .checked_mul(self.output_nano)
                    .and_then(|o| i.checked_add(o))
            })
            .filter(|n| *n >= 0)
            .ok_or_else(|| denied("Spending arithmetic overflow; no request sent."))
    }
}
fn connect(path: &Path) -> Result<Connection, Error> {
    let c = Connection::open(path)?;
    c.busy_timeout(Duration::from_secs(5))?;
    c.pragma_update(None, "journal_mode", "WAL")?;
    c.pragma_update(None, "synchronous", "FULL")?;
    c.execute_batch("CREATE TABLE IF NOT EXISTS spending_scopes(id TEXT PRIMARY KEY,limit_nano INTEGER NOT NULL CHECK(limit_nano>0),blocked INTEGER NOT NULL DEFAULT 0); CREATE TABLE IF NOT EXISTS spending_reservations(id TEXT PRIMARY KEY,scope_id TEXT NOT NULL REFERENCES spending_scopes(id),upper_nano INTEGER NOT NULL,actual_nano INTEGER,status TEXT NOT NULL,input_tokens INTEGER NOT NULL,output_cap INTEGER NOT NULL,input_rate INTEGER NOT NULL,output_rate INTEGER NOT NULL,created_at TEXT NOT NULL DEFAULT CURRENT_TIMESTAMP); CREATE INDEX IF NOT EXISTS spending_scope_reservations ON spending_reservations(scope_id);")?;
    Ok(c)
}
impl SpendingScope {
    /// Canonical Workroom threads use the session id. Legacy and modern
    /// entry points must not create separate allowances for that same task.
    pub fn identity(thread: Option<&str>, session: &str) -> String {
        format!("conversation:{}", thread.unwrap_or(session))
    }

    /// The settings default establishes an allowance only for a new task.
    /// An explicit request must agree with any existing durable allowance.
    pub fn for_task(
        path: PathBuf,
        id: String,
        requested_limit: Option<f64>,
        default_limit: Option<f64>,
        allow_new: bool,
    ) -> Result<Option<Self>, Error> {
        use rusqlite::OptionalExtension;
        let existing = if path.try_exists()? {
            connect(&path)?
                .query_row(
                    "SELECT limit_nano FROM spending_scopes WHERE id=?1",
                    [&id],
                    |row| row.get::<_, i64>(0),
                )
                .optional()?
        } else {
            None
        };
        if let Some(limit) = existing {
            if let Some(requested) = requested_limit {
                return Self::open(path, id, requested).map(Some);
            }
            return Ok(Some(Self {
                path,
                id,
                limit,
                #[cfg(test)]
                test_origin: None,
                #[cfg(test)]
                test_today: None,
            }));
        }
        let Some(limit) = requested_limit.or(default_limit) else {
            return Ok(None);
        };
        if !allow_new {
            return Err(denied("This conversation predates strict spending receipts, so its previous charges cannot be bounded. Start a fresh conversation to establish the requested allowance; prior cost is not assumed zero."));
        }
        Self::open(path, id, limit).map(Some)
    }
    pub fn open(path: PathBuf, id: String, limit_usd: f64) -> Result<Self, Error> {
        if !limit_usd.is_finite() || limit_usd <= 0.0 || limit_usd * 1e9 >= i64::MAX as f64 {
            return Err(denied(
                "A configured spending limit must be a finite positive dollar amount.",
            ));
        }
        let limit = (limit_usd * 1e9).floor() as i64;
        if limit <= 0 {
            return Err(denied(
                "Spending limit is below supported monetary precision.",
            ));
        }
        if id.is_empty() {
            return Err(denied(
                "A durable conversation/session identity is required for a spending limit.",
            ));
        }
        let mut c = connect(&path)?;
        let tx = c.transaction_with_behavior(TransactionBehavior::Immediate)?;
        tx.execute(
            "INSERT OR IGNORE INTO spending_scopes(id,limit_nano) VALUES(?1,?2)",
            params![id, limit],
        )?;
        let previous: i64 = tx.query_row(
            "SELECT limit_nano FROM spending_scopes WHERE id=?1",
            [&id],
            |r| r.get(0),
        )?;
        if previous != limit {
            return Err(denied("This conversation already has a different spending allowance. Continue within its original allowance or start a new conversation with the intended limit; continuation cannot reset or increase it."));
        }
        tx.commit()?;
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o600))?;
        }
        Ok(Self {
            path,
            id,
            limit,
            #[cfg(test)]
            test_origin: None,
            #[cfg(test)]
            test_today: None,
        })
    }
    pub fn snapshot(&self) -> Result<SpendingSnapshot, Error> {
        let c = connect(&self.path)?;
        snapshot_conn(&c, &self.id)
    }
    pub(crate) fn reserve(
        &self,
        input: u64,
        requested_output: u32,
        tariff: TokenTariff,
        minimum_output: u32,
    ) -> Result<SpendingReservation, Error> {
        if minimum_output == 0
            || requested_output < minimum_output
            || tariff.input_nano < 0
            || tariff.output_nano <= 0
        {
            return Err(denied(
                "Missing bounded output or verified price; no generation request sent.",
            ));
        }
        let mut c = connect(&self.path)?;
        let tx = c.transaction_with_behavior(TransactionBehavior::Immediate)?;
        let state = snapshot_conn(&tx, &self.id)?;
        if state.blocked || state.limit_nano != self.limit {
            return Err(denied(
                "Spending scope is blocked or its policy changed; no generation request sent.",
            ));
        }
        let input_cost = tariff.cost(input, 0)?;
        let available = state.remaining_nano();
        let output = u32::try_from(available.saturating_sub(input_cost) / tariff.output_nano)
            .unwrap_or(u32::MAX)
            .min(requested_output);
        if input_cost >= available || output < minimum_output {
            return Err(denied(format!("Spending limit reached: remaining allowance ${:.9} cannot fund the bounded request. Prior usage and uncertain reservations are retained; continuation does not reset them.",available as f64/1e9)));
        }
        let upper = tariff.cost(input, u64::from(output))?;
        let id = uuid::Uuid::new_v4().to_string();
        tx.execute("INSERT INTO spending_reservations(id,scope_id,upper_nano,status,input_tokens,output_cap,input_rate,output_rate) VALUES(?1,?2,?3,'pending',?4,?5,?6,?7)",params![id,self.id,upper,i64::try_from(input)?,output,tariff.input_nano,tariff.output_nano])?;
        tx.commit()?;
        Ok(SpendingReservation {
            scope: self.clone(),
            id,
            output_cap: output,
            upper,
            tariff,
            input,
        })
    }
}
fn snapshot_conn(c: &Connection, id: &str) -> Result<SpendingSnapshot, Error> {
    let (limit, blocked): (i64, bool) = c.query_row(
        "SELECT limit_nano,blocked FROM spending_scopes WHERE id=?1",
        [id],
        |r| Ok((r.get(0)?, r.get(1)?)),
    )?;
    let (settled,reserved):(i64,i64)=c.query_row("SELECT COALESCE(SUM(CASE WHEN status='settled' THEN actual_nano ELSE 0 END),0),COALESCE(SUM(CASE WHEN status!='settled' THEN MAX(upper_nano,COALESCE(actual_nano,0)) ELSE 0 END),0) FROM spending_reservations WHERE scope_id=?1",[id],|r|Ok((r.get(0)?,r.get(1)?)))?;
    Ok(SpendingSnapshot {
        limit_nano: limit,
        settled_nano: settled,
        reserved_nano: reserved,
        blocked,
    })
}
/// No Drop release: cancellation, a transport error or process death does not
/// establish zero charges. Only a complete validated usage receipt settles.
pub(crate) struct SpendingReservation {
    scope: SpendingScope,
    id: String,
    pub output_cap: u32,
    upper: i64,
    tariff: TokenTariff,
    input: u64,
}
impl SpendingReservation {
    /// Only the transport's proven pre-response connect failure can use
    /// this path. Cancellation, HTTP errors and truncated streams cannot.
    pub(crate) fn not_sent(&self) -> Result<(), Error> {
        self.settle(Some(&Usage {
            prompt_tokens: 0,
            completion_tokens: 0,
            total_tokens: 0,
            cached_prompt_tokens: None,
            cache_write_prompt_tokens: None,
        }))
    }
    pub(crate) fn settle(&self, usage: Option<&Usage>) -> Result<(), Error> {
        let Some(usage) = usage else {
            return Ok(());
        };
        let actual = self.tariff.cost(
            u64::from(usage.prompt_tokens),
            u64::from(usage.completion_tokens),
        )?;
        let valid = u64::from(usage.prompt_tokens) <= self.input
            && usage.completion_tokens <= self.output_cap
            && actual <= self.upper;
        let mut c = connect(&self.scope.path)?;
        let tx = c.transaction_with_behavior(TransactionBehavior::Immediate)?;
        let (status, old): (String, Option<i64>) = tx.query_row(
            "SELECT status,actual_nano FROM spending_reservations WHERE id=?1 AND scope_id=?2",
            params![self.id, self.scope.id],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )?;
        if status == "settled" {
            if old == Some(actual) && valid {
                return Ok(());
            }
            tx.execute(
                "UPDATE spending_scopes SET blocked=1 WHERE id=?1",
                [&self.scope.id],
            )?;
            tx.execute("UPDATE spending_reservations SET status='violated',actual_nano=MAX(COALESCE(actual_nano,0),?2) WHERE id=?1",params![self.id,actual])?;
            tx.commit()?;
            return Err(denied(
                "Conflicting spending receipt; no further request is safe.",
            ));
        }
        tx.execute(
            "UPDATE spending_reservations SET status=?2,actual_nano=?3 WHERE id=?1",
            params![self.id, if valid { "settled" } else { "violated" }, actual],
        )?;
        if !valid {
            tx.execute(
                "UPDATE spending_scopes SET blocked=1 WHERE id=?1",
                [&self.scope.id],
            )?;
        }
        tx.commit()?;
        if !valid {
            return Err(denied(format!(
                "Provider usage exceeded the enforced request bounds: input tokens {}/{}; output tokens {}/{}; conservative cost {}/{} nanodollars (reported/allowed). Spending scope blocked; inspect the provider receipt before continuing.",
                usage.prompt_tokens, self.input, usage.completion_tokens, self.output_cap, actual, self.upper
            )));
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    fn fixture(limit: i64) -> (tempfile::TempDir, SpendingScope) {
        let d = tempfile::tempdir().unwrap();
        let scope = SpendingScope::open(
            d.path().join("spend.db"),
            "thread:synthetic".into(),
            limit as f64 / 1e9,
        )
        .unwrap();
        (d, scope)
    }
    fn usage(input: u32, output: u32) -> Usage {
        Usage {
            prompt_tokens: input,
            completion_tokens: output,
            total_tokens: input + output,
            cached_prompt_tokens: None,
            cache_write_prompt_tokens: None,
        }
    }
    const RATES: TokenTariff = TokenTariff {
        input_nano: 1,
        output_nano: 2,
    };
    #[test]
    fn legacy_and_modern_paths_share_the_same_conversation_identity() {
        assert_eq!(
            SpendingScope::identity(Some("session-a"), "session-a"),
            SpendingScope::identity(None, "session-a")
        );
        assert_ne!(
            SpendingScope::identity(Some("thread-a"), "session"),
            SpendingScope::identity(Some("thread-b"), "session")
        );
    }
    #[test]
    fn admission_shrinks_output_before_send_and_settles_conservative_actual() {
        let (_d, s) = fixture(100);
        let p = s.reserve(20, 100, RATES, 1).unwrap();
        assert_eq!(p.output_cap, 40);
        assert_eq!(s.snapshot().unwrap().remaining_nano(), 0);
        p.settle(Some(&usage(20, 10))).unwrap();
        let snap = s.snapshot().unwrap();
        assert_eq!(snap.settled_nano, 40);
        assert_eq!(snap.remaining_nano(), 60);
        p.settle(Some(&usage(20, 10))).unwrap();
        assert_eq!(s.snapshot().unwrap().settled_nano, 40);
    }
    #[test]
    fn denied_minimum_creates_no_reservation() {
        let (_d, s) = fixture(21);
        assert!(s.reserve(20, 100, RATES, 16).is_err());
        assert_eq!(s.snapshot().unwrap().reserved_nano, 0);
    }
    #[test]
    fn cancellation_missing_usage_and_restart_never_release_uncertain_money() {
        let (d, s) = fixture(100);
        let p = s.reserve(20, 40, RATES, 1).unwrap();
        p.settle(None).unwrap();
        drop(p);
        drop(s);
        let s = SpendingScope::for_task(
            d.path().join("spend.db"),
            "thread:synthetic".into(),
            None,
            None,
            false,
        )
        .unwrap()
        .unwrap();
        assert_eq!(s.snapshot().unwrap().reserved_nano, 100);
        assert!(s.reserve(1, 1, RATES, 1).is_err());
        assert!(
            SpendingScope::open(d.path().join("spend.db"), "thread:synthetic".into(), 1.0).is_err()
        );
    }
    #[test]
    fn concurrent_requests_share_one_allowance_across_connections() {
        let (_d, s) = fixture(200);
        let barrier = std::sync::Arc::new(std::sync::Barrier::new(8));
        let jobs = (0..8)
            .map(|_| {
                let s = s.clone();
                let b = barrier.clone();
                std::thread::spawn(move || {
                    b.wait();
                    s.reserve(80, 10, RATES, 10).is_ok()
                })
            })
            .collect::<Vec<_>>();
        assert_eq!(
            jobs.into_iter()
                .map(|j| j.join().unwrap())
                .filter(|passed| *passed)
                .count(),
            2
        );
        let state = s.snapshot().unwrap();
        assert_eq!(state.reserved_nano, 200);
        assert_eq!(state.remaining_nano(), 0);
    }
    #[test]
    fn retry_needs_fresh_reservation_and_no_new_scope_can_reset_same_task() {
        let (d, s) = fixture(150);
        drop(s.reserve(80, 10, RATES, 10).unwrap());
        assert!(s.reserve(80, 10, RATES, 10).is_err());
        let resumed = SpendingScope::for_task(
            d.path().join("spend.db"),
            "thread:synthetic".into(),
            Some(150.0 / 1e9),
            None,
            false,
        )
        .unwrap()
        .unwrap();
        assert_eq!(resumed.snapshot().unwrap().reserved_nano, 100);
    }
    #[test]
    fn changed_or_cleared_default_preserves_the_conversations_original_allowance() {
        let root = tempfile::tempdir().unwrap();
        let path = root.path().join("spend.db");
        let thread = "shared-workroom-thread";
        let workroom = SpendingScope::identity(Some(thread), "workroom-session");
        let workbench = SpendingScope::identity(Some(thread), "workbench-runtime");
        let fresh = SpendingScope::for_task(path.clone(), workroom, None, Some(1.0), true)
            .unwrap()
            .unwrap();
        fresh
            .reserve(20, 40, RATES, 1)
            .unwrap()
            .settle(Some(&usage(10, 5)))
            .unwrap();
        let before = fresh.snapshot().unwrap();
        assert_eq!(before.limit_nano, 1_000_000_000);
        assert_eq!(before.settled_nano, 20);
        drop(fresh);

        for default in [Some(2.0), None] {
            let resumed =
                SpendingScope::for_task(path.clone(), workbench.clone(), None, default, false)
                    .unwrap()
                    .unwrap()
                    .snapshot()
                    .unwrap();
            assert_eq!(resumed.limit_nano, before.limit_nano);
            assert_eq!(resumed.settled_nano, before.settled_nano);
        }
        assert!(
            SpendingScope::for_task(path.clone(), workbench, Some(2.0), Some(2.0), false,).is_err()
        );

        let new_conversation = SpendingScope::for_task(
            path.clone(),
            SpendingScope::identity(Some("another-thread"), "workbench-runtime"),
            None,
            Some(2.0),
            true,
        )
        .unwrap()
        .unwrap();
        assert_eq!(
            new_conversation.snapshot().unwrap().limit_nano,
            2_000_000_000
        );
        assert!(
            SpendingScope::for_task(path, "unknown-history".into(), None, Some(2.0), false)
                .is_err()
        );
    }

    #[test]
    fn unknown_historical_cost_and_invalid_caps_fail_closed() {
        let d = tempfile::tempdir().unwrap();
        for cap in [0.0, -1.0, f64::NAN, f64::INFINITY] {
            assert!(SpendingScope::open(d.path().join("spend.db"), "bad".into(), cap).is_err());
        }
        assert!(SpendingScope::for_task(
            d.path().join("spend.db"),
            "legacy".into(),
            Some(1.0),
            None,
            false
        )
        .is_err());
        assert!(SpendingScope::for_task(
            d.path().join("spend.db"),
            "unbudgeted".into(),
            None,
            None,
            false
        )
        .unwrap()
        .is_none());
    }
    #[test]
    fn killed_reservations_and_settlements_survive_reopen_without_reset() {
        for phase in ["pending", "settled"] {
            for repeat in 1..=3 {
                let root = tempfile::Builder::new()
                    .prefix("glasswork-spending-crash-")
                    .tempdir()
                    .unwrap()
                    .keep();
                std::fs::write(root.join("phase"), phase).unwrap();
                crate::test_process::kill_at_checkpoint(
                    "spending::tests::spending_crash_child",
                    &root,
                );
                let scope = SpendingScope::for_task(
                    root.join("spend.db"),
                    "crash".into(),
                    None,
                    None,
                    false,
                )
                .unwrap()
                .unwrap();
                let snapshot = scope.snapshot().unwrap();
                assert_eq!(
                    snapshot.reserved_nano,
                    if phase == "pending" { 100 } else { 0 }
                );
                assert_eq!(
                    snapshot.settled_nano,
                    if phase == "settled" { 40 } else { 0 }
                );
                if phase == "pending" {
                    assert!(scope.reserve(1, 1, RATES, 1).is_err());
                }
                let connection = connect(&root.join("spend.db")).unwrap();
                assert_eq!(
                    connection
                        .query_row("SELECT COUNT(*) FROM spending_reservations", [], |row| row
                            .get::<_, i64>(
                            0
                        ))
                        .unwrap(),
                    1
                );
                std::fs::write(root.join("result.json"),serde_json::to_vec_pretty(&serde_json::json!({"phase":phase,"repeat":repeat,"snapshot":snapshot,"passed":true})).unwrap()).unwrap();
                println!("SPENDING_CRASH_EVIDENCE {}", root.display());
            }
        }
    }
    #[test]
    #[ignore = "bounded subprocess helper for durable spending interruption"]
    fn spending_crash_child() {
        let root = PathBuf::from(std::env::var_os("GLASSWORK_CRASH_FIXTURE").unwrap());
        let scope =
            SpendingScope::open(root.join("spend.db"), "crash".into(), 100.0 / 1e9).unwrap();
        let permit = scope.reserve(20, 40, RATES, 1).unwrap();
        if std::fs::read_to_string(root.join("phase")).unwrap() == "settled" {
            permit.settle(Some(&usage(20, 10))).unwrap();
        }
        crate::test_process::checkpoint(&root);
    }
    #[test]
    fn conflicting_final_receipts_block_rather_than_releasing_more_money() {
        let (_dir, scope) = fixture(1000);
        let permit = scope.reserve(20, 10, RATES, 1).unwrap();
        permit.settle(Some(&usage(20, 5))).unwrap();
        assert!(permit.settle(Some(&usage(20, 6))).is_err());
        assert!(scope.snapshot().unwrap().blocked);
        assert!(scope.reserve(1, 1, RATES, 1).is_err());
    }
    #[test]
    fn input_count_mismatch_reports_bounds_even_when_cost_fits() {
        let (_dir, scope) = fixture(5_000_000_000);
        let rates = TokenTariff {
            input_nano: 4_000,
            output_nano: 20_000,
        };
        let permit = scope.reserve(20_358, 4_096, rates, 16).unwrap();
        let error = permit
            .settle(Some(&usage(20_690, 309)))
            .unwrap_err()
            .to_string();
        assert!(error.contains("input tokens 20690/20358"));
        assert!(error.contains("output tokens 309/4096"));
        assert!(error.contains("conservative cost 88940000/163352000"));
        assert!(scope.snapshot().unwrap().blocked);
        assert!(scope.reserve(1, 16, rates, 16).is_err());
        let connection = connect(&scope.path).unwrap();
        let receipt: (String, i64) = connection
            .query_row(
                "SELECT status,actual_nano FROM spending_reservations WHERE id=?1",
                [&permit.id],
                |row| Ok((row.get(0)?, row.get(1)?)),
            )
            .unwrap();
        assert_eq!(receipt, ("violated".into(), 88_940_000));
    }
    #[test]
    fn out_of_bound_receipt_blocks_subsequent_dispatch() {
        let (_d, s) = fixture(1000);
        let p = s.reserve(20, 10, RATES, 1).unwrap();
        assert!(p.settle(Some(&usage(20, 11))).is_err());
        assert!(s.snapshot().unwrap().blocked);
        assert!(s.reserve(1, 1, RATES, 1).is_err());
    }
}
