//! # TauriApprovalGate — production binding for the approval trait
//!
//! Wires the trait-abstracted `ApprovalGate` to the desktop UI via Tauri
//! events. When a destructive tool fires, the gate:
//!
//! 1. Puts the card on the run's record (`live_runs.rs`) under a fresh
//!    `requestId`, then emits `agent:approval_needed` with the tool name,
//!    input, side-effects and session_id. The frontend's approval modal
//!    listens for this event and renders the prompt; a page that loads later
//!    draws the same card from the record.
//! 2. Awaits the `AgentApprovalDecision` carrying that SAME `requestId`.
//!    The record refuses decisions for any other request — a double click, or
//!    a card that already timed out — so none reaches whatever call happens
//!    to be waiting.
//!
//! The wait has a time limit, which counts only while the window shows
//! (`LiveRuns::shown_for`): a hidden window can show nobody the card.
//!
//! There is no post-approval undo window. One existed for months: it
//! blocked every approved destructive call for ten seconds waiting for an
//! `agent_cancel_pending` that no frontend code ever sent, because the UI
//! half was never built. It contributed latency and nothing else. If an
//! undo window returns it needs its UI in the same change.
//!
//! ## Testability
//!
//! Tauri's `AppHandle::emit` is hard to mock in tests because `AppHandle`
//! itself is hard to construct outside a running Tauri app. We solve
//! that with a small `EventEmitter` trait — `AppHandleEmitter` is the
//! production binding; tests inject `RecordingEmitter` which records
//! emitted events for assertion.

#![allow(dead_code)]

use super::approval::{ApprovalDecision, ApprovalGate, ApprovalRequest};
use super::live_runs::{LiveRunHandle, PendingApproval};
use async_trait::async_trait;
use serde::Serialize;
use std::sync::Arc;
use std::time::Duration;
use tauri::{AppHandle, Emitter};
use uuid::Uuid;

const APPROVAL_NEEDED_EVENT: &str = "agent:approval_needed";

const DEFAULT_APPROVAL_TIMEOUT_SECS: u64 = 300; // 5 minutes

// ── EventEmitter trait + bindings ─────────────────────────────────

/// Thin abstraction over `AppHandle::emit` so the gate is testable. The
/// production binding wraps `AppHandle`; tests use `RecordingEmitter`.
#[async_trait]
pub trait EventEmitter: Send + Sync {
    async fn emit(&self, event: &str, payload: serde_json::Value);
}

/// Production `EventEmitter` backed by a Tauri `AppHandle`.
pub struct AppHandleEmitter {
    app: AppHandle,
}

impl AppHandleEmitter {
    pub fn new(app: AppHandle) -> Self {
        Self { app }
    }
}

#[async_trait]
impl EventEmitter for AppHandleEmitter {
    async fn emit(&self, event: &str, payload: serde_json::Value) {
        if let Err(e) = self.app.emit(event, payload) {
            tracing::warn!(target: "agent::tauri_approval", "emit({event}) failed: {e}");
        }
    }
}

// ── Wire payloads ────────────────────────────────────────────────

/// The card as the record holds it, and the session it belongs to.
#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct ApprovalNeededPayload {
    session_id: String,
    #[serde(flatten)]
    card: PendingApproval,
}

// ── TauriApprovalGate ─────────────────────────────────────────────

pub struct TauriApprovalGate {
    emitter: Arc<dyn EventEmitter>,
    /// The run that asks: its record holds the card and takes the answer.
    run: LiveRunHandle,
    /// Hard cap on how long the gate waits for the user's approval. After
    /// this, the gate returns Timeout and the tool is refused.
    approval_timeout: Duration,
}

impl TauriApprovalGate {
    pub fn new(emitter: Arc<dyn EventEmitter>, run: LiveRunHandle) -> Self {
        Self {
            emitter,
            run,
            approval_timeout: Duration::from_secs(DEFAULT_APPROVAL_TIMEOUT_SECS),
        }
    }

    pub fn with_approval_timeout(mut self, t: Duration) -> Self {
        self.approval_timeout = t;
        self
    }
}

#[async_trait]
impl ApprovalGate for TauriApprovalGate {
    async fn request_approval(&self, request: ApprovalRequest) -> ApprovalDecision {
        // 1. Put the card on the record, then announce it, tagged so the
        //    answer can be matched back to it. In this order: a page that
        //    reads the record between the two still finds the card.
        let card = PendingApproval {
            request_id: format!("approval-{}", Uuid::new_v4()),
            tool_name: request.tool_name,
            tool_input: request.tool_input,
            side_effects: request.side_effects,
            category: request.category,
            reason: request.reason,
        };
        let closed = || ApprovalDecision::InvalidResponse {
            edited: false,
            reason: "approval channel closed before user responded".to_string(),
        };
        let Some(mut open) = self.run.ask(card.clone()) else {
            return closed();
        };
        let needed = ApprovalNeededPayload {
            session_id: request.session_id,
            card,
        };
        self.emitter
            .emit(
                APPROVAL_NEEDED_EVENT,
                serde_json::to_value(&needed).unwrap_or(serde_json::json!({})),
            )
            .await;

        // 2. Await the decision for THIS card, with a hard timeout.
        let answered = tokio::select! {
            biased;
            answered = open.answered() => answered,
            () = self.run.runs().shown_for(self.approval_timeout) => match open.give_up() {
                Some(decision) => Some(decision),
                None => return ApprovalDecision::Timeout,
            },
        };
        let Some(decision) = answered else {
            return closed();
        };

        if !decision.approved {
            return ApprovalDecision::Denied {
                reason: "user denied the tool call".to_string(),
            };
        }

        // 3. Parse edited input if any. Frontend sends it as a JSON string;
        //    we deserialise so the loop receives a structured Value.
        let edited_input = match decision.edited_input.as_deref() {
            None => None,
            Some(raw) => match serde_json::from_str::<serde_json::Value>(raw) {
                Ok(input) => Some(input),
                Err(_) => {
                    return ApprovalDecision::InvalidResponse {
                        edited: true,
                        reason: "Edited approval input was not valid JSON; the original call was not approved. Submit a new request.".into(),
                    };
                }
            },
        };

        ApprovalDecision::Approved { edited_input }
    }
}

// ── Tests ─────────────────────────────────────────────────────────

#[cfg(test)]
mod tests {
    use super::super::live_runs::{LiveRun, LiveRuns, NOT_WAITING};
    use super::*;
    use crate::agent::types::{AgentApprovalDecision, ToolCategory};
    use crate::agent::{AgentConfig, AgentRunProfile};
    use parking_lot::Mutex as PlMutex;
    use std::sync::atomic::AtomicBool;

    /// `EventEmitter` that records every emitted event for inspection.
    struct RecordingEmitter {
        events: PlMutex<Vec<(String, serde_json::Value)>>,
    }

    impl RecordingEmitter {
        fn new() -> Self {
            Self {
                events: PlMutex::new(Vec::new()),
            }
        }

        fn events(&self) -> Vec<(String, serde_json::Value)> {
            self.events.lock().clone()
        }

        fn count(&self, event: &str) -> usize {
            self.events
                .lock()
                .iter()
                .filter(|(e, _)| e == event)
                .count()
        }
    }

    #[async_trait]
    impl EventEmitter for RecordingEmitter {
        async fn emit(&self, event: &str, payload: serde_json::Value) {
            self.events.lock().push((event.to_string(), payload));
        }
    }

    /// The user's side of one run: what `agent_approve` and `agent_stop` do.
    struct User {
        runs: Arc<LiveRuns>,
        cancel: Arc<AtomicBool>,
    }

    impl User {
        fn send(&self, decision: AgentApprovalDecision) -> Result<(), String> {
            self.runs.answer("test-session", decision)
        }

        fn stop(&self) {
            self.runs.stop(&self.cancel);
        }
    }

    fn build_gate(approval_timeout: Duration) -> (TauriApprovalGate, User, Arc<RecordingEmitter>) {
        let emitter = Arc::new(RecordingEmitter::new());
        let user = User {
            runs: Arc::default(),
            cancel: Arc::default(),
        };
        let run = LiveRun::starting(
            "test-session",
            "run",
            &AgentConfig::default(),
            AgentRunProfile::Workroom,
        );
        let gate =
            TauriApprovalGate::new(emitter.clone(), user.runs.start(run, user.cancel.clone()))
                .with_approval_timeout(approval_timeout);
        (gate, user, emitter)
    }

    fn make_request() -> ApprovalRequest {
        ApprovalRequest {
            tool_name: "shell".to_string(),
            tool_input: serde_json::json!({ "command": "rm -rf /tmp/foo" }),
            side_effects: "deletes files".to_string(),
            category: ToolCategory::Destructive,
            session_id: "test-session".to_string(),
            reason: "destructive tool call".to_string(),
        }
    }

    /// The emitted card carries the id the decision must quote back.
    fn emitted_request_id(emitter: &RecordingEmitter) -> String {
        emitter
            .events()
            .into_iter()
            .find(|(event, _)| event == APPROVAL_NEEDED_EVENT)
            .and_then(|(_, payload)| {
                payload
                    .get("requestId")
                    .and_then(|value| value.as_str())
                    .map(str::to_string)
            })
            .expect("approval_needed must carry a requestId")
    }

    #[tokio::test]
    async fn approval_for_the_outstanding_request_is_honoured() {
        let (gate, user, emitter) = build_gate(Duration::from_secs(5));
        let probe = emitter.clone();
        tokio::spawn(async move {
            // Wait for the card so the id is known.
            for _ in 0..200 {
                if probe.count(APPROVAL_NEEDED_EVENT) > 0 {
                    break;
                }
                tokio::time::sleep(Duration::from_millis(5)).await;
            }
            user.send(AgentApprovalDecision {
                request_id: emitted_request_id(&probe),
                approved: true,
                edited_input: None,
            })
            .unwrap();
        });
        let decision = gate.request_approval(make_request()).await;
        assert!(matches!(decision, ApprovalDecision::Approved { .. }));
        assert_eq!(emitter.count(APPROVAL_NEEDED_EVENT), 1);
    }

    /// The card says why the gate asks: the same reason the run ledger
    /// records on `approval_requested`, which the card never used to see.
    #[tokio::test]
    async fn the_card_carries_the_reason_the_gate_asks() {
        let (gate, _user, emitter) = build_gate(Duration::from_millis(50));
        let _ = gate.request_approval(make_request()).await;
        let card = emitter
            .events()
            .into_iter()
            .find(|(event, _)| event == APPROVAL_NEEDED_EVENT)
            .map(|(_, payload)| payload)
            .expect("the card is emitted");
        assert_eq!(
            card.get("reason").and_then(|value| value.as_str()),
            Some("destructive tool call"),
            "{card}"
        );
    }

    /// The gate used to take whatever arrived next on a channel, so a
    /// decision left over from an earlier card approved the NEXT tool call.
    #[tokio::test]
    async fn a_stale_decision_does_not_approve_the_next_call() {
        let (gate, user, emitter) = build_gate(Duration::from_millis(300));
        assert!(matches!(
            gate.request_approval(make_request()).await,
            ApprovalDecision::Timeout
        ));
        let late = AgentApprovalDecision {
            request_id: emitted_request_id(&emitter),
            approved: true,
            edited_input: None,
        };
        assert_eq!(user.send(late.clone()), Err(NOT_WAITING.to_string()));

        // Nothing answers THIS card, so it must time out rather than take
        // the approval meant for a different one.
        let (decision, refused) = tokio::join!(gate.request_approval(make_request()), async {
            user.send(late)
        });
        assert_eq!(refused, Err(NOT_WAITING.to_string()));
        assert!(
            matches!(decision, ApprovalDecision::Timeout),
            "a decision for another request must not authorize this one"
        );
    }

    #[tokio::test]
    async fn malformed_edited_input_refuses_instead_of_approving_original() {
        for raw in [
            "",
            " ",
            "{",
            r#"{"command":"#,
            r#"{"command":"SYNTHETIC"} trailing"#,
        ] {
            let (gate, user, emitter) = build_gate(Duration::from_secs(5));
            let probe = emitter.clone();
            tokio::spawn(async move {
                for _ in 0..200 {
                    if probe.count(APPROVAL_NEEDED_EVENT) > 0 {
                        break;
                    }
                    tokio::time::sleep(Duration::from_millis(5)).await;
                }
                user.send(AgentApprovalDecision {
                    request_id: emitted_request_id(&probe),
                    approved: true,
                    edited_input: Some(raw.into()),
                })
                .unwrap();
            });
            let decision = gate.request_approval(make_request()).await;
            assert!(
                matches!(decision, ApprovalDecision::InvalidResponse { reason, .. } if reason.contains("original call was not approved"))
            );
        }
    }

    #[tokio::test]
    async fn a_closed_channel_never_approves_the_original() {
        let (gate, user, emitter) = build_gate(Duration::from_millis(50));
        user.stop();
        assert!(matches!(
            gate.request_approval(make_request()).await,
            ApprovalDecision::InvalidResponse { edited: false, .. }
        ));
        assert_eq!(
            emitter.count(APPROVAL_NEEDED_EVENT),
            0,
            "a stopping run shows no card"
        );
    }

    #[tokio::test]
    async fn denial_is_reported_as_denied() {
        let (gate, user, emitter) = build_gate(Duration::from_secs(5));
        let probe = emitter.clone();
        tokio::spawn(async move {
            for _ in 0..200 {
                if probe.count(APPROVAL_NEEDED_EVENT) > 0 {
                    break;
                }
                tokio::time::sleep(Duration::from_millis(5)).await;
            }
            user.send(AgentApprovalDecision {
                request_id: emitted_request_id(&probe),
                approved: false,
                edited_input: None,
            })
            .unwrap();
        });
        assert!(matches!(
            gate.request_approval(make_request()).await,
            ApprovalDecision::Denied { .. }
        ));
    }

    #[tokio::test]
    async fn no_decision_times_out() {
        let (gate, _user, _emitter) = build_gate(Duration::from_millis(80));
        assert!(matches!(
            gate.request_approval(make_request()).await,
            ApprovalDecision::Timeout
        ));
    }

    /// An approved destructive call returns immediately. It used to block
    /// for ten seconds on an undo window whose UI was never built.
    #[tokio::test]
    async fn an_approved_destructive_call_is_not_delayed() {
        let (gate, user, emitter) = build_gate(Duration::from_secs(5));
        let probe = emitter.clone();
        tokio::spawn(async move {
            for _ in 0..200 {
                if probe.count(APPROVAL_NEEDED_EVENT) > 0 {
                    break;
                }
                tokio::time::sleep(Duration::from_millis(5)).await;
            }
            user.send(AgentApprovalDecision {
                request_id: emitted_request_id(&probe),
                approved: true,
                edited_input: None,
            })
            .unwrap();
        });
        let started = std::time::Instant::now();
        let decision = gate.request_approval(make_request()).await;
        assert!(matches!(decision, ApprovalDecision::Approved { .. }));
        assert!(
            started.elapsed() < Duration::from_secs(3),
            "approval must not stall on a removed undo window"
        );
    }

    #[tokio::test]
    async fn edited_input_is_parsed_into_a_value() {
        let (gate, user, emitter) = build_gate(Duration::from_secs(5));
        let probe = emitter.clone();
        tokio::spawn(async move {
            for _ in 0..200 {
                if probe.count(APPROVAL_NEEDED_EVENT) > 0 {
                    break;
                }
                tokio::time::sleep(Duration::from_millis(5)).await;
            }
            user.send(AgentApprovalDecision {
                request_id: emitted_request_id(&probe),
                approved: true,
                edited_input: Some("{\"command\":\"ls\"}".to_string()),
            })
            .unwrap();
        });
        match gate.request_approval(make_request()).await {
            ApprovalDecision::Approved {
                edited_input: Some(value),
            } => assert_eq!(value.get("command").and_then(|v| v.as_str()), Some("ls")),
            other => panic!("expected approved with edited input, got {other:?}"),
        }
    }

    /// One request against a gate with the real five minutes, on a clock the
    /// test drives: `tokio::time::sleep` moves it, no time passes.
    struct HiddenWindow {
        user: User,
        emitter: Arc<RecordingEmitter>,
        wait: tokio::task::JoinHandle<ApprovalDecision>,
    }

    impl HiddenWindow {
        async fn ask() -> Self {
            let (gate, user, emitter) =
                build_gate(Duration::from_secs(DEFAULT_APPROVAL_TIMEOUT_SECS));
            let wait = tokio::spawn(async move { gate.request_approval(make_request()).await });
            let asked = Self {
                user,
                emitter,
                wait,
            };
            asked.pass(1).await;
            assert_eq!(asked.user.runs.counts().waiting, 1);
            asked
        }

        async fn pass(&self, seconds: u64) {
            tokio::time::sleep(Duration::from_secs(seconds)).await;
        }
    }

    #[tokio::test(start_paused = true)]
    async fn a_hidden_window_does_not_use_up_the_clock_and_showing_it_starts_it_in_full() {
        let asked = HiddenWindow::ask().await;
        asked.pass(200).await;
        asked.user.runs.set_window_hidden(true);
        asked.pass(24 * 60 * 60).await;
        assert!(!asked.wait.is_finished(), "a hidden wait never runs out");

        asked.user.runs.set_window_hidden(false);
        asked.pass(DEFAULT_APPROVAL_TIMEOUT_SECS - 1).await;
        assert!(!asked.wait.is_finished(), "the clock starts again in full");
        asked.pass(2).await;
        assert!(asked.wait.is_finished());
        assert_eq!(asked.user.runs.counts().waiting, 0);
        assert!(matches!(
            asked.wait.await.unwrap(),
            ApprovalDecision::Timeout
        ));
    }

    /// Windows, Linux, older macOS and the switch off never hide the window.
    #[tokio::test(start_paused = true)]
    async fn a_shown_window_keeps_the_five_minutes() {
        let asked = HiddenWindow::ask().await;
        asked.pass(DEFAULT_APPROVAL_TIMEOUT_SECS - 2).await;
        assert!(!asked.wait.is_finished());
        asked.pass(2).await;
        assert!(matches!(
            asked.wait.await.unwrap(),
            ApprovalDecision::Timeout
        ));
    }

    #[tokio::test(start_paused = true)]
    async fn stop_ends_a_hidden_wait_without_approving() {
        let asked = HiddenWindow::ask().await;
        asked.user.runs.set_window_hidden(true);
        asked.pass(3600).await;
        asked.user.stop();
        asked.pass(1).await;
        assert_eq!(asked.user.runs.counts().waiting, 0);
        assert!(matches!(
            asked.wait.await.unwrap(),
            ApprovalDecision::InvalidResponse { edited: false, .. }
        ));
    }

    #[tokio::test(start_paused = true)]
    async fn an_answer_after_a_long_hidden_wait_still_counts() {
        let asked = HiddenWindow::ask().await;
        asked.user.runs.set_window_hidden(true);
        asked.pass(3600).await;
        asked.user.runs.set_window_hidden(false);
        asked
            .user
            .send(AgentApprovalDecision {
                request_id: emitted_request_id(&asked.emitter),
                approved: true,
                edited_input: None,
            })
            .unwrap();
        assert!(matches!(
            asked.wait.await.unwrap(),
            ApprovalDecision::Approved { edited_input: None }
        ));
    }
}
