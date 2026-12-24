//! A dedicated process gives this test its own file-backed application database.
use crate::agent::event_sink::{AgentEvent, EventSink, LedgerEventSink};
use crate::{conversation::store, storage::db};
use async_trait::async_trait;
use rusqlite::Connection;
use serde_json::json;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};

#[derive(Default)]
struct Live(Mutex<Vec<AgentEvent>>);

#[async_trait]
impl EventSink for Live {
    async fn emit(&self, event: AgentEvent) {
        self.0.lock().unwrap().push(event);
    }
}

fn progress(content: &str) -> AgentEvent {
    AgentEvent::Progress {
        session_id: "s".into(),
        iteration: 1,
        phase: "model_waiting".into(),
        content: content.into(),
    }
}

async fn emit_outcome(sink: &LedgerEventSink) {
    let (session_id, tool_name, result) =
        ("s".to_string(), "inspect".to_string(), "Found".to_string());
    sink.emit_tool_outcome(
        AgentEvent::ToolExecutionEnd {
            session_id: session_id.clone(),
            tool_name: tool_name.clone(),
            result: result.clone(),
            activity: json!({}),
            is_error: false,
            duration_ms: 1,
        },
        AgentEvent::ToolResult {
            session_id,
            tool_name,
            result,
            activity: json!({}),
            is_error: false,
            executed: true,
        },
    )
    .await;
}

fn outcome_phases(run_id: &str) -> Vec<String> {
    store::load_run_events(run_id)
        .unwrap()
        .iter()
        .filter(|row| row.event_type == "tool_result")
        .map(|row| row.detail["phase"].as_str().unwrap().to_string())
        .collect()
}

static COMMITS: AtomicUsize = AtomicUsize::new(0);

unsafe extern "C" fn count_commit(_: *mut std::ffi::c_void) -> std::ffi::c_int {
    COMMITS.fetch_add(1, Ordering::Relaxed);
    0
}

fn done() -> AgentEvent {
    AgentEvent::Done {
        session_id: "s".into(),
        content: "Finished".into(),
        assistant_message_id: None,
    }
}

#[test]
fn competing_writer_is_detected_before_the_ledger_reads_a_snapshot() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("reservation.db");
    let writer = Connection::open(&path).unwrap();
    writer.pragma_update(None, "journal_mode", "WAL").unwrap();
    let contender = Connection::open(path).unwrap();
    contender.busy_timeout(std::time::Duration::ZERO).unwrap();
    writer.execute_batch("BEGIN IMMEDIATE").unwrap();
    let mut entered = false;
    let result = crate::conversation::ledger::with_conversation_savepoint(&contender, || {
        entered = true;
        Ok(())
    });
    assert!(result.is_err());
    assert!(
        !entered,
        "a deferred transaction would start reading before its write reservation"
    );
}

#[tokio::test]
async fn held_writer_preserves_live_previews_durable_order_and_terminal_drain() {
    // Other unit tests install their own process-global database. This case
    // needs the migrated temporary WAL file and a second physical connection.
    const CHILD: &str = "GLASSWORK_TEST_HELD_LEDGER_WRITER";
    if std::env::var_os(CHILD).is_none() {
        let name = "agent::event_sink::ledger_delivery_tests::held_writer_preserves_live_previews_durable_order_and_terminal_drain";
        let output = std::process::Command::new(std::env::current_exe().unwrap())
            .args([name, "--exact", "--nocapture"])
            .env(CHILD, "1")
            .output()
            .unwrap();
        assert!(
            output.status.success() && String::from_utf8_lossy(&output.stdout).contains("1 passed"),
            "isolated ledger check failed: {}{}",
            String::from_utf8_lossy(&output.stdout),
            String::from_utf8_lossy(&output.stderr)
        );
        return;
    }
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("fixture.db");
    let db = Connection::open(&path).unwrap();
    db.pragma_update(None, "journal_mode", "WAL").unwrap();
    db::init_with_connection(db).unwrap();
    let thread = store::ensure_thread(store::EnsureThreadInput {
        id: "t".into(),
        project_id: None,
        title: None,
        mode: Some("work".into()),
    })
    .unwrap();
    let prompt = store::append_message(store::AppendMessageInput {
        id: None,
        thread_id: thread.id.clone(),
        project_id: None,
        parent_message_id: None,
        use_active_leaf_parent: false,
        role: "user".into(),
        mode: "work".into(),
        content: "Hello".into(),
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
        user_message_id: prompt.id,
        mode: "work".into(),
        provider: None,
        model: None,
        retry_of_run_id: None,
        metadata: json!({}),
    })
    .unwrap();
    let live = Arc::new(Live::default());
    let sink = LedgerEventSink::new(live.clone(), thread.id.clone(), run.id.clone());
    let writer = Connection::open(&path).unwrap();
    writer.execute_batch("BEGIN IMMEDIATE").unwrap();
    sink.emit(progress("First")).await;
    sink.emit(progress("Second")).await;
    sink.emit(AgentEvent::AnswerDelta {
        session_id: "s".into(),
        iteration: 1,
        delta: "Hello".into(),
    })
    .await;
    assert_eq!(
        live.0
            .lock()
            .unwrap()
            .iter()
            .map(AgentEvent::name)
            .collect::<Vec<_>>(),
        ["agent:progress", "agent:progress", "agent:answer_delta"]
    );
    let tool_started = sink.emit(AgentEvent::ToolExecutionStart {
        session_id: "s".into(),
        tool_name: "inspect".into(),
        tool_input: "{}".into(),
    });
    tokio::pin!(tool_started);
    assert!(
        futures::poll!(tool_started.as_mut()).is_pending(),
        "tool execution evidence must wait for its durable receipt"
    );
    writer.execute_batch("ROLLBACK").unwrap();
    tool_started.await;
    let calls = store::list_tool_calls(&run.id).unwrap();
    assert_eq!(calls.len(), 1);
    assert_eq!(calls[0].tool_name, "inspect");
    assert_eq!(calls[0].status, "running");

    // The end and the result of a call share one commit, in order.
    db::with_db(|conn| {
        // SAFETY: the hook takes no context, and the connection lives for the process.
        unsafe {
            rusqlite::ffi::sqlite3_commit_hook(
                conn.handle(),
                Some(count_commit),
                std::ptr::null_mut(),
            );
        }
        Ok(())
    })
    .unwrap();
    emit_outcome(&sink).await;
    assert_eq!(COMMITS.load(Ordering::Relaxed), 1);
    assert_eq!(outcome_phases(&run.id), ["finished", "result"]);
    let calls = store::list_tool_calls(&run.id).unwrap();
    assert_eq!(calls.len(), 1);
    assert_eq!(calls[0].status, "complete");
    assert_eq!(calls[0].input_json, json!({}));

    // A result that cannot be saved does not take the call's end with it.
    db::with_db(|conn| {
        conn.execute_batch(
            "CREATE TEMP TRIGGER refuse_result BEFORE INSERT ON main.run_events
             WHEN json_extract(NEW.detail_json, '$.phase') = 'result'
             BEGIN SELECT RAISE(ABORT, 'refused'); END",
        )?;
        Ok(())
    })
    .unwrap();
    let refused =
        LedgerEventSink::new(Arc::new(Live::default()), thread.id.clone(), run.id.clone());
    emit_outcome(&refused).await;
    db::with_db(|conn| Ok(conn.execute_batch("DROP TRIGGER refuse_result")?)).unwrap();
    assert_eq!(outcome_phases(&run.id), ["finished", "result", "finished"]);

    sink.emit(done()).await;
    let rows = store::load_run_events(&run.id).unwrap();
    let progress_rows: Vec<_> = rows
        .iter()
        .filter(|r| r.event_type == "progress")
        .map(|r| r.summary.as_str())
        .collect();
    assert_eq!(progress_rows, ["First", "Second"]);
    let reopened = Connection::open(&path).unwrap();
    let committed: i64 = reopened
        .query_row(
            "SELECT COUNT(*) FROM run_events WHERE run_id = ?1 AND event_type = 'progress'",
            [&run.id],
            |row| row.get(0),
        )
        .unwrap();
    assert_eq!(
        committed, 2,
        "both updates must be visible on reopening the file"
    );
    assert_eq!(rows.last().unwrap().event_type, "output_created");
    assert!(rows
        .windows(2)
        .all(|pair| pair[0].sequence < pair[1].sequence));
    assert_eq!(
        live.0.lock().unwrap().last().map(AgentEvent::name),
        Some("agent:done")
    );

    // A permanent error is visible once; a broken history write cannot turn an answer into a failed run.
    let broken = LedgerEventSink::new(live.clone(), thread.id, "missing-run".into());
    broken.emit(progress("First")).await;
    broken.emit(progress("Second")).await;
    broken.flush().await;
    assert_eq!(
        live.0
            .lock()
            .unwrap()
            .iter()
            .filter(|e| matches!(e,AgentEvent::Progress {phase,..} if phase=="ledger_write_failed"))
            .count(),
        1
    );
}
