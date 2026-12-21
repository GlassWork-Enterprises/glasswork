//! Test-only, cross-process OpenAI evaluation spend reservations.
//! Exact Responses input counts + explicit output cap; no unknown-price tools.
use super::llm::Usage;
use parking_lot::Mutex;
use rusqlite::{params, Connection};
use serde_json::{json, Value};
use std::{
    path::{Path, PathBuf},
    sync::OnceLock,
    time::Duration,
};

const DAY_LIMIT: u64 = 30_000_000_000; // integer nanodollars
const INPUT_RATE: u64 = 750; // $0.75 / 1M, full uncached rate
const OUTPUT_RATE: u64 = 4_500; // $4.50 / 1M, reasoning included
#[cfg(test)]
const OUTPUT_CAP: u64 = 4_096;
const MODEL: &str = "gpt-5.4-mini-2026-03-17";
const ZONE: &str = "America/New_York";
static BUDGET: OnceLock<Budget> = OnceLock::new();
struct Budget {
    path: PathBuf,
    trial: String,
    trial_limit: u64,
    output_cap: u64,
    lock: Mutex<()>,
    model: &'static str,
}
type Error = Box<dyn std::error::Error + Send + Sync>;

pub(crate) fn active() -> bool {
    BUDGET.get().is_some()
}
pub(crate) fn check_target(
    provider: &str,
    model: &str,
    base_url: Option<&str>,
) -> Result<(), Error> {
    if !active() {
        return Ok(());
    }
    if provider != "openai"
        || priced_model(model)? != BUDGET.get().unwrap().model
        || base_url.is_some()
    {
        return Err(
            "Strict eval budget refuses an unpriced provider/model or endpoint override".into(),
        );
    }
    Ok(())
}
// One fixed model policy per process; the shared monetary ledger covers every model.
fn priced_model(model: &str) -> Result<&'static str, Error> {
    match model {
        "gpt-5.4-mini" | MODEL => Ok(MODEL),
        "gpt-5.6-sol" => Ok("gpt-5.6-sol"),
        _ => Err("Strict eval budget refuses an unverified model price".into()),
    }
}
fn model_cost(model: &str, input: u64, output: u64) -> Result<u64, Error> {
    let (input_rate, output_rate) = match model {
        MODEL => (INPUT_RATE, OUTPUT_RATE),
        // Conservative upper tariff: includes >272K premium and 2.5x cache
        // writes at the maximum documented 12-hour rate, even for small requests. Settled amounts are bounds,
        // not billing invoices. Never claim cached discounts as exact spend.
        "gpt-5.6-sol" => (20_000, 30_000),
        _ => return Err("Unverified model tariff".into()),
    };
    input
        .checked_mul(input_rate)
        .and_then(|n| {
            output
                .checked_mul(output_rate)
                .and_then(|v| n.checked_add(v))
        })
        .ok_or_else(|| "Cost overflow".into())
}
fn local_day() -> Result<String, Error> {
    let zone = std::fs::read_link("/etc/localtime")?;
    if !zone.ends_with(ZONE) {
        return Err(
            "Configured timezone changed; refusing eval spend pending ledger review".into(),
        );
    }
    let output = std::process::Command::new("/bin/date")
        .arg("+%Y-%m-%d")
        .env_remove("TZ")
        .output()?;
    let day = String::from_utf8(output.stdout)?.trim().to_string();
    if !output.status.success() || day.len() != 10 {
        return Err("Cannot establish configured local calendar day".into());
    }
    Ok(day)
}
fn connect(path: &Path) -> Result<Connection, Error> {
    let connection = Connection::open(path)?;
    connection.busy_timeout(Duration::from_secs(15))?;
    connection.pragma_update(None, "journal_mode", "WAL")?;
    connection.pragma_update(None, "synchronous", "FULL")?;
    connection.execute_batch("CREATE TABLE IF NOT EXISTS policy (id INTEGER PRIMARY KEY CHECK(id=1),timezone TEXT NOT NULL,limit_nano INTEGER NOT NULL,temporary_limit_nano INTEGER NOT NULL DEFAULT 50000000000,temporary_until TEXT NOT NULL DEFAULT '2026-12-01',notify_nano INTEGER NOT NULL DEFAULT 30000000000); CREATE TABLE IF NOT EXISTS reservations(id TEXT PRIMARY KEY,trial TEXT NOT NULL,start_day TEXT NOT NULL,end_day TEXT,status TEXT NOT NULL,upper_nano INTEGER NOT NULL,actual_nano INTEGER,input_tokens INTEGER NOT NULL,output_cap INTEGER NOT NULL,created_at TEXT NOT NULL DEFAULT CURRENT_TIMESTAMP);")?;
    connection.execute(
        "INSERT OR IGNORE INTO policy(id,timezone,limit_nano) VALUES(1,?1,?2)",
        params![ZONE, DAY_LIMIT],
    )?;
    let policy:(String,u64,u64,String,u64)=connection.query_row("SELECT timezone,limit_nano,temporary_limit_nano,temporary_until,notify_nano FROM policy WHERE id=1",[],|r|Ok((r.get(0)?,r.get(1)?,r.get(2)?,r.get(3)?,r.get(4)?)))?;
    if policy
        != (
            ZONE.into(),
            DAY_LIMIT,
            50_000_000_000,
            "2026-12-01".into(),
            DAY_LIMIT,
        )
    {
        return Err("Shared ledger policy mismatch".into());
    }
    connection.execute_batch("CREATE TABLE IF NOT EXISTS notices(day TEXT NOT NULL,threshold_nano INTEGER NOT NULL,status TEXT NOT NULL DEFAULT 'pending',PRIMARY KEY(day,threshold_nano));")?;
    Ok(connection)
}
fn day_limit(conn: &Connection, day: &str) -> Result<u64, Error> {
    Ok(conn.query_row("SELECT CASE WHEN ?1 < temporary_until THEN temporary_limit_nano ELSE limit_nano END FROM policy WHERE id=1",[day],|row|row.get(0))?)
}
// Reverified 2026-11-05 against the official model and prompt-caching pages.
// Keep a short refresh interval; do not extend an unreviewed model implicitly.
fn pricing_valid_until(model: &str) -> &'static str {
    if model == "gpt-5.6-sol" {
        "2026-11-07T00:00:00Z"
    } else {
        "2026-11-02T00:00:00Z"
    }
}
fn pricing_is_current(model: &str, now: chrono::DateTime<chrono::Utc>) -> Result<bool, Error> {
    Ok(now < chrono::DateTime::parse_from_rfc3339(pricing_valid_until(model))?)
}
pub(crate) fn init(trial: &str, cap: f64, output_cap: u64, model: &str) -> Result<(), Error> {
    let model = priced_model(model)?;
    local_day()?;
    if !(1..=32_768).contains(&output_cap) {
        return Err("Eval output cap must be 1..32768 tokens".into());
    }
    if !pricing_is_current(model, chrono::Utc::now())? {
        return Err(
            "Verified eval pricing expired; recheck official model pricing before live requests"
                .into(),
        );
    }
    let path = dirs::home_dir()
        .ok_or("No home for durable ledger")?
        .join("GlassWorkEvals/.private/eval-spend.db");
    std::fs::create_dir_all(path.parent().unwrap())?;
    connect(&path)?;
    BUDGET
        .set(Budget {
            path,
            trial: trial.into(),
            trial_limit: (cap * 1_000_000_000.0).floor() as u64,
            output_cap,
            lock: Mutex::new(()),
            model,
        })
        .map_err(|_| "Eval budget already initialized")?;
    Ok(())
}
impl Budget {
    fn reserve(&self, day: &str, input: u64, output: u64) -> Result<String, Error> {
        let _guard = self.lock.lock();
        let mut conn = connect(&self.path)?;
        let tx = conn.transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
        let bound = model_cost(self.model, input, output)?;
        // Uncertain requests stay reserved across every later day/restart.
        // Requests straddling midnight are conservatively charged to both dates.
        let committed:u64=tx.query_row("SELECT COALESCE(SUM(COALESCE(actual_nano,upper_nano)),0) FROM reservations WHERE start_day=?1 OR end_day=?1 OR status='pending'",[day],|r|r.get(0))?;
        let trial:u64=tx.query_row("SELECT COALESCE(SUM(COALESCE(actual_nano,upper_nano)),0) FROM reservations WHERE trial=?1",[&self.trial],|r|r.get(0))?;
        let limit = day_limit(&tx, day)?;
        let pending: u64 = tx.query_row(
            "SELECT COALESCE(SUM(upper_nano),0) FROM reservations WHERE status='pending'",
            [],
            |row| row.get(0),
        )?;
        // Even on a $50 day, outstanding liability must fit the $30 base
        // ceiling: a request can finish after the temporary policy expires.
        if pending
            .checked_add(bound)
            .is_none_or(|amount| amount > DAY_LIMIT)
        {
            return Err("Outstanding reservations cannot fit the minimum future daily ceiling; stop and reconcile uncertain outcomes".into());
        }
        if committed.checked_add(bound).is_none_or(|n| n > limit) {
            eprintln!("EVAL_DAILY_LIMIT: reserved/known ${:.6}; next worst-case ${:.6}; ceiling ${:.0} ({ZONE}); notify user before more trials",committed as f64/1e9,bound as f64/1e9,limit as f64/1e9);
            return Err("Shared daily eval budget cannot fit the next request".into());
        }
        if trial
            .checked_add(bound)
            .is_none_or(|n| n > self.trial_limit)
        {
            return Err("Per-trial hard reservation cannot fit the next request".into());
        }
        let id = uuid::Uuid::new_v4().to_string();
        tx.execute("INSERT INTO reservations(id,trial,start_day,status,upper_nano,input_tokens,output_cap) VALUES(?1,?2,?3,'pending',?4,?5,?6)",params![id,self.trial,day,bound,input,output])?;
        tx.commit()?;
        Ok(id)
    }
    fn not_sent(&self, id: &str) -> Result<(), Error> {
        let _guard = self.lock.lock();
        let conn = connect(&self.path)?;
        let changed = conn.execute(
            "UPDATE reservations SET status='not_sent',actual_nano=0,end_day=start_day WHERE id=?1 AND trial=?2 AND status='pending'",
            params![id, self.trial],
        )?;
        if changed != 1 {
            return Err(
                "Eval reservation is not pending for this trial; accounting was not changed".into(),
            );
        }
        Ok(())
    }
    fn settle(&self, id: &str, day: &str, input: u64, output: u64) -> Result<(), Error> {
        let _guard = self.lock.lock();
        let mut conn = connect(&self.path)?;
        let tx = conn.transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
        let (bound, start_day): (u64, String) = tx.query_row(
            "SELECT upper_nano,start_day FROM reservations WHERE id=?1 AND status='pending'",
            [id],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )?;
        let actual = model_cost(self.model, input, output)?;
        if actual > bound {
            return Err("Provider usage exceeded its counted-input/output bound; reservation retained; stop and review billing".into());
        }
        tx.execute(
            "UPDATE reservations SET status='settled',actual_nano=?1,end_day=?2 WHERE id=?3",
            params![actual, day, id],
        )?;
        for affected in std::collections::BTreeSet::from([day, start_day.as_str()]) {
            let total:u64=tx.query_row("SELECT COALESCE(SUM(COALESCE(actual_nano,upper_nano)),0) FROM reservations WHERE start_day=?1 OR end_day=?1 OR status='pending'",[affected],|r|r.get(0))?;
            for threshold in [DAY_LIMIT, day_limit(&tx, affected)?] {
                if total >= threshold {
                    tx.execute(
                        "INSERT OR IGNORE INTO notices(day,threshold_nano) VALUES(?1,?2)",
                        params![affected, threshold],
                    )?;
                    eprintln!("EVAL_SPEND_NOTICE: {affected} conservative committed ${:.6}, notification threshold ${:.0}; notify user",total as f64/1e9,threshold as f64/1e9);
                }
            }
        }
        tx.commit()?;
        Ok(())
    }
}

pub(crate) async fn reserve(
    client: &reqwest::Client,
    key: Option<&str>,
    url: &str,
    body: &mut Value,
) -> Result<Option<String>, Error> {
    let Some(budget) = BUDGET.get() else {
        return Ok(None);
    };
    check_target("openai", body["model"].as_str().unwrap_or(""), None)?;
    if url != "https://api.openai.com/v1/responses" {
        return Err("Strict eval budget refuses nonstandard generation endpoint".into());
    }
    if body["tools"]
        .as_array()
        .is_some_and(|tools| tools.iter().any(|t| t["type"] != "function"))
    {
        return Err("Strict eval budget permits only local function tools; no separately billed hosted tools".into());
    }
    body["model"] = json!(budget.model);
    body["max_output_tokens"] = json!(budget.output_cap);
    body["service_tier"] = json!("default");
    let input = crate::llm::request_tokens::count_responses_input(client, key, url, body).await?;
    if input > 400_000 {
        return Err("Preflight exceeds the verified model input limit".into());
    }
    budget
        .reserve(&local_day()?, input, budget.output_cap)
        .map(Some)
}
/// Called only for product admission, before generation send is attempted.
/// Transport failures and cancellation are uncertain and must not use this path.
pub(crate) fn after_product_admission<T>(
    id: Option<&str>,
    result: Result<T, Error>,
) -> Result<T, Error> {
    reconcile_admission(BUDGET.get(), id, result)
}
fn reconcile_admission<T>(
    budget: Option<&Budget>,
    id: Option<&str>,
    result: Result<T, Error>,
) -> Result<T, Error> {
    if result.is_err() {
        if let (Some(budget), Some(id)) = (budget, id) {
            budget.not_sent(id)?;
        }
    }
    result
}
pub(crate) fn settle(id: Option<&str>, usage: Option<&Usage>) -> Result<(), Error> {
    if let (Some(budget), Some(id), Some(usage)) = (BUDGET.get(), id, usage) {
        // Charging all input at the full rate is conservative when cache hits occur.
        budget.settle(
            id,
            &local_day()?,
            usage.prompt_tokens.into(),
            usage.completion_tokens.into(),
        )?;
    }
    Ok(())
}
pub(crate) fn summary() -> Option<Value> {
    let budget = BUDGET.get()?;
    let day = local_day().ok()?;
    let conn = connect(&budget.path).ok()?;
    let (actual,pending):(u64,u64)=conn.query_row("SELECT COALESCE(SUM(actual_nano),0),COALESCE(SUM(CASE WHEN status='pending' THEN upper_nano ELSE 0 END),0) FROM reservations WHERE start_day=?1 OR end_day=?1 OR status='pending'",[&day],|r|Ok((r.get(0)?,r.get(1)?))).ok()?;
    Some(
        json!({"day":day,"timezone":ZONE,"daily_limit_usd":day_limit(&conn,&day).ok()? as f64/1e9,"base_daily_limit_usd":30,"temporary_daily_limit_usd":50,"temporary_until_local":"2026-12-01","notify_threshold_usd":30,"known_conservative_usd":actual as f64/1e9,"uncertain_reserved_usd":pending as f64/1e9,"ledger":budget.path,"model_snapshot":budget.model,"output_cap":budget.output_cap,
      "pricing_source":format!("https://developers.openai.com/api/docs/models/{}",if budget.model==MODEL {"gpt-5.4-mini"} else {budget.model}),"settlement":"conservative tariff upper bound, not invoice","pricing_valid_until":pricing_valid_until(budget.model),"condition":"Responses transport; exact input preflight; standard tier; no hosted tools; all cache input charged at full rate"}),
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    fn budget(path: PathBuf, cap: u64) -> Budget {
        Budget {
            path,
            trial: uuid::Uuid::new_v4().to_string(),
            trial_limit: cap,
            output_cap: OUTPUT_CAP,
            lock: Mutex::new(()),
            model: MODEL,
        }
    }
    #[test]
    fn pre_send_refusal_releases_only_its_pending_reservation() {
        let dir = tempfile::tempdir().unwrap();
        let b = budget(dir.path().join("spend.db"), 10_500_000);
        let id = b.reserve("2026-11-01", 1000, 1000).unwrap();
        let error: Result<(), Error> = Err("Multimodal admission refused; no request sent".into());
        assert!(reconcile_admission(Some(&b), Some(&id), error)
            .unwrap_err()
            .to_string()
            .contains("Multimodal"));
        let conn = connect(&b.path).unwrap();
        let row: (String, u64) = conn
            .query_row(
                "SELECT status,actual_nano FROM reservations WHERE id=?1",
                [&id],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )
            .unwrap();
        assert_eq!(row, ("not_sent".into(), 0));
        let other = b.reserve("2026-11-01", 2000, 2000).unwrap();
        assert!(reconcile_admission(Some(&b), Some(&other), Ok::<_, Error>(())).is_ok());
        assert_eq!(
            conn.query_row(
                "SELECT status FROM reservations WHERE id=?1",
                [&other],
                |r| r.get::<_, String>(0)
            )
            .unwrap(),
            "pending"
        );
        b.settle(&other, "2026-11-01", 1000, 1000).unwrap();
        assert!(
            b.not_sent(&other).is_err(),
            "settled spend must never be refunded"
        );
        assert!(
            b.not_sent(&id).is_err(),
            "duplicate reconciliation cannot refund another request"
        );
    }
    #[test]
    fn refresh_is_model_specific_and_expires_at_boundary() {
        let now = |value: &str| {
            chrono::DateTime::parse_from_rfc3339(value)
                .unwrap()
                .with_timezone(&chrono::Utc)
        };
        assert!(pricing_is_current("gpt-5.6-sol", now("2026-11-06T23:59:59Z")).unwrap());
        assert!(!pricing_is_current("gpt-5.6-sol", now("2026-11-07T00:00:00Z")).unwrap());
        assert!(!pricing_is_current(MODEL, now("2026-11-05T00:00:00Z")).unwrap());
        assert_eq!(
            model_cost("gpt-5.6-sol", 272001, 1000).unwrap(),
            5_470_020_000
        );
    }
    #[test]
    fn configured_default_model_is_priced_without_alias_substitution() {
        assert_eq!(priced_model("gpt-5.6-sol").unwrap(), "gpt-5.6-sol");
        assert!(priced_model("kimi-k2.6").is_err());
        assert_eq!(
            model_cost("gpt-5.6-sol", 400_000, 8192).unwrap(),
            8_245_760_000
        );
        assert_eq!(model_cost(MODEL, 1000, 1000).unwrap(), 5_250_000);
        let dir = tempfile::tempdir().unwrap();
        let mut b = budget(dir.path().join("spend.db"), 200_000_000);
        b.model = "gpt-5.6-sol";
        assert!(b.reserve("2026-11-01", 400_000, 8192).is_err());
        let id = b.reserve("2026-11-01", 1000, 1000).unwrap();
        b.settle(&id, "2026-11-01", 100, 100).unwrap();
    }
    #[test]
    fn restart_uncertainty_and_midnight_do_not_release_money() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("spend.db");
        let first = budget(path.clone(), DAY_LIMIT);
        let id = first.reserve("2026-10-31", 1_000, 1_000).unwrap();
        drop(first);
        let second = budget(path, DAY_LIMIT);
        let conn = connect(&second.path).unwrap();
        let held: u64 = conn
            .query_row(
                "SELECT SUM(upper_nano) FROM reservations WHERE status='pending'",
                [],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(held, 5_250_000);
        second.settle(&id, "2026-11-01", 500, 500).unwrap();
        let row: (String, String, u64) = conn
            .query_row(
                "SELECT start_day,end_day,actual_nano FROM reservations WHERE id=?1",
                [id],
                |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
            )
            .unwrap();
        assert_eq!(row, ("2026-10-31".into(), "2026-11-01".into(), 2_625_000));
    }
    #[test]
    fn independent_workers_cannot_reserve_past_shared_ceiling() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("spend.db");
        connect(&path).unwrap();
        let handles: Vec<_> = (0..8)
            .map(|_| {
                let path = path.clone();
                std::thread::spawn(move || {
                    budget(path, DAY_LIMIT)
                        .reserve("2026-12-01", 10_000_000, 0)
                        .is_ok()
                })
            })
            .collect();
        assert_eq!(
            handles
                .into_iter()
                .map(|h| h.join().unwrap())
                .filter(|passed| *passed)
                .count(),
            4
        ); // four * $7.50
    }
    #[test]
    fn trial_guard_and_unknown_usage_fail_closed() {
        let dir = tempfile::tempdir().unwrap();
        let b = budget(dir.path().join("spend.db"), 200_000_000);
        assert!(b.reserve("2026-10-31", 400_000, 4096).is_err());
        let id = b.reserve("2026-10-31", 100, 100).unwrap();
        assert!(b.settle(&id, "2026-10-31", 1000, 1000).is_err());
        assert_eq!(
            connect(&b.path)
                .unwrap()
                .query_row("SELECT status FROM reservations WHERE id=?1", [id], |r| {
                    r.get::<_, String>(0)
                })
                .unwrap(),
            "pending"
        );
    }
    #[test]
    fn temporary_limit_expires_on_local_december_first() {
        let dir = tempfile::tempdir().unwrap();
        let connection = connect(&dir.path().join("policy.db")).unwrap();
        assert_eq!(
            day_limit(&connection, "2026-11-30").unwrap(),
            50_000_000_000
        );
        assert_eq!(
            day_limit(&connection, "2026-12-01").unwrap(),
            30_000_000_000
        );
    }
}
