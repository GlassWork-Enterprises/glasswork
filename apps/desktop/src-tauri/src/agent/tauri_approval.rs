//! # TauriApprovalGate — production binding for the approval trait
//!
//! Wires the trait-abstracted `ApprovalGate` to the desktop UI via Tauri
//! events. When a destructive tool fires, the gate:
//!
//! 1. Emits `agent:approval_needed` with a fresh `requestId`, plus the tool
//!    name, input, side-effects and session_id. The frontend's approval
//!    modal listens for this event and renders the prompt.
//! 2. Awaits the `AgentApprovalDecision` carrying that SAME `requestId`.
//!    Decisions for any other request are stale — a double click, or a card
//!    that already timed out — and are dropped rather than applied to
//!    whatever call happens to be waiting.
//!
//! The wait has a time limit, which counts only while the window shows
//! (`approval_waits.rs`): a hidden window can show nobody the card.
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
use super::approval_waits::ApprovalWaits;
use super::types::AgentApprovalDecision;
use async_trait::async_trait;
use serde::Serialize;
use std::sync::Arc;
use std::time::Duration;
use tauri::{AppHandle, Emitter};
use tokio::sync::{mpsc, Mutex};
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

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
struct ApprovalNeededPayload {
    session_id: String,
    /// Correlates this card with the decision the frontend sends back.
    request_id: String,
    tool_name: String,
    tool_input: serde_json::Value,
    side_effects: String,
    category: super::types::ToolCategory,
    /// Why the gate asks, for the card.
    reason: String,
}

// ── TauriApprovalGate ─────────────────────────────────────────────

pub struct TauriApprovalGate {
    emitter: Arc<dyn EventEmitter>,
    /// Per-session mpsc receiver for `AgentApprovalDecision`. Wrapped in
    /// a `Mutex` because the receiver needs `&mut self` to recv, but
    /// `ApprovalGate::request_approval` takes `&self`. Tokio's Mutex (not
    /// parking_lot) so we can hold it across await points.
    approval_rx: Mutex<mpsc::Receiver<AgentApprovalDecision>>,
    /// Hard cap on how long the gate waits for the user's approval. After
    /// this, the gate returns Timeout and the tool is refused.
    approval_timeout: Duration,
    /// Counts this gate's waits, and stops their clock while the window is
    /// hidden.
    waits: Arc<ApprovalWaits>,
}

impl TauriApprovalGate {
    pub fn new(
        emitter: Arc<dyn EventEmitter>,
        approval_rx: mpsc::Receiver<AgentApprovalDecision>,
    ) -> Self {
        Self {
            emitter,
            approval_rx: Mutex::new(approval_rx),
            approval_timeout: Duration::from_secs(DEFAULT_APPROVAL_TIMEOUT_SECS),
            waits: Arc::default(),
        }
    }

    /// Share the app's waits, which know whether the window is hidden.
    pub fn with_waits(mut self, waits: Arc<ApprovalWaits>) -> Self {
        self.waits = waits;
        self
    }

    pub fn with_approval_timeout(mut self, t: Duration) -> Self {
        self.approval_timeout = t;
        self
    }
}

#[async_trait]
impl ApprovalGate for TauriApprovalGate {
    async fn request_approval(&self, request: ApprovalRequest) -> ApprovalDecision {
        // 1. Emit the approval-needed card, tagged so the answer can be
        //    matched back to it.
        let request_id = format!("approval-{}", Uuid::new_v4());
        let needed = ApprovalNeededPayload {
            session_id: request.session_id.clone(),
            request_id: request_id.clone(),
            tool_name: request.tool_name.clone(),
            tool_input: request.tool_input.clone(),
            side_effects: request.side_effects.clone(),
            category: request.category,
            reason: request.reason.clone(),
        };
        let _wait = self.waits.begin(&request.session_id);
        self.emitter
            .emit(
                APPROVAL_NEEDED_EVENT,
                serde_json::to_value(&needed).unwrap_or(serde_json::json!({})),
            )
            .await;

        // 2. Await the decision for THIS request, with a hard timeout.
        //    Anything else on the channel answers a card that is no longer
        //    outstanding; applying it here would authorize a call the user
        //    never saw.
        let answer = async {
            let mut rx = self.approval_rx.lock().await;
            loop {
                match rx.recv().await {
                    Some(decision) if decision.request_id == request_id => break Some(decision),
                    Some(stale) => {
                        tracing::debug!(
                            target: "agent::tauri_approval",
                            "discarding approval for {} while awaiting {}",
                            stale.request_id,
                            request_id
                        );
                    }
                    None => break None,
                }
            }
        };
        let answered = tokio::select! {
            biased;
            answered = answer => answered,
            () = self.waits.shown_for(self.approval_timeout) => return ApprovalDecision::Timeout,
        };
        let Some(decision) = answered else {
            return ApprovalDecision::InvalidResponse {
                edited: false,
                reason: "approval channel closed before user responded".to_string(),
            };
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
    use super::*;
    use crate::agent::types::ToolCategory;
    use parking_lot::Mutex as PlMutex;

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

    fn build_gate(
        approval_timeout: Duration,
    ) -> (
        TauriApprovalGate,
        mpsc::Sender<AgentApprovalDecision>,
        Arc<RecordingEmitter>,
    ) {
        let emitter = Arc::new(RecordingEmitter::new());
        let (approval_tx, approval_rx) = mpsc::channel::<AgentApprovalDecision>(4);
        let gate = TauriApprovalGate::new(emitter.clone(), approval_rx)
            .with_approval_timeout(approval_timeout);
        (gate, approval_tx, emitter)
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
        let (gate, approval_tx, emitter) = build_gate(Duration::from_secs(5));
        let probe = emitter.clone();
        tokio::spawn(async move {
            // Wait for the card so the id is known.
            for _ in 0..200 {
                if probe.count(APPROVAL_NEEDED_EVENT) > 0 {
                    break;
                }
                tokio::time::sleep(Duration::from_millis(5)).await;
            }
            approval_tx
                .send(AgentApprovalDecision {
                    request_id: emitted_request_id(&probe),
                    approved: true,
                    edited_input: None,
                })
                .await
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
        let (gate, _approval_tx, emitter) = build_gate(Duration::from_millis(50));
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

    /// The gate used to take whatever arrived next on the channel, so a
    /// decision left over from an earlier card approved the NEXT tool call.
    #[tokio::test]
    async fn a_stale_decision_does_not_approve_the_next_call() {
        let (gate, approval_tx, _emitter) = build_gate(Duration::from_millis(300));
        approval_tx
            .send(AgentApprovalDecision {
                request_id: "approval-from-a-previous-card".to_string(),
                approved: true,
                edited_input: None,
            })
            .await
            .unwrap();

        // Nothing answers THIS card, so it must time out rather than consume
        // the queued approval meant for a different one.
        let decision = gate.request_approval(make_request()).await;
        assert!(
            matches!(decision, ApprovalDecision::Timeout),
            "a queued decision for another request must not authorize this one"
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
            let (gate, approval_tx, emitter) = build_gate(Duration::from_secs(5));
            let probe = emitter.clone();
            tokio::spawn(async move {
                for _ in 0..200 {
                    if probe.count(APPROVAL_NEEDED_EVENT) > 0 {
                        break;
                    }
                    tokio::time::sleep(Duration::from_millis(5)).await;
                }
                approval_tx
                    .send(AgentApprovalDecision {
                        request_id: emitted_request_id(&probe),
                        approved: true,
                        edited_input: Some(raw.into()),
                    })
                    .await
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
        let (gate, approval_tx, _) = build_gate(Duration::from_millis(50));
        drop(approval_tx);
        assert!(matches!(
            gate.request_approval(make_request()).await,
            ApprovalDecision::InvalidResponse { edited: false, .. }
        ));
    }

    #[tokio::test]
    async fn denial_is_reported_as_denied() {
        let (gate, approval_tx, emitter) = build_gate(Duration::from_secs(5));
        let probe = emitter.clone();
        tokio::spawn(async move {
            for _ in 0..200 {
                if probe.count(APPROVAL_NEEDED_EVENT) > 0 {
                    break;
                }
                tokio::time::sleep(Duration::from_millis(5)).await;
            }
            approval_tx
                .send(AgentApprovalDecision {
                    request_id: emitted_request_id(&probe),
                    approved: false,
                    edited_input: None,
                })
                .await
                .unwrap();
        });
        assert!(matches!(
            gate.request_approval(make_request()).await,
            ApprovalDecision::Denied { .. }
        ));
    }

    #[tokio::test]
    async fn no_decision_times_out() {
        let (gate, _approval_tx, _emitter) = build_gate(Duration::from_millis(80));
        assert!(matches!(
            gate.request_approval(make_request()).await,
            ApprovalDecision::Timeout
        ));
    }

    /// An approved destructive call returns immediately. It used to block
    /// for ten seconds on an undo window whose UI was never built.
    #[tokio::test]
    async fn an_approved_destructive_call_is_not_delayed() {
        let (gate, approval_tx, emitter) = build_gate(Duration::from_secs(5));
        let probe = emitter.clone();
        tokio::spawn(async move {
            for _ in 0..200 {
                if probe.count(APPROVAL_NEEDED_EVENT) > 0 {
                    break;
                }
                tokio::time::sleep(Duration::from_millis(5)).await;
            }
            approval_tx
                .send(AgentApprovalDecision {
                    request_id: emitted_request_id(&probe),
                    approved: true,
                    edited_input: None,
                })
                .await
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
        let (gate, approval_tx, emitter) = build_gate(Duration::from_secs(5));
        let probe = emitter.clone();
        tokio::spawn(async move {
            for _ in 0..200 {
                if probe.count(APPROVAL_NEEDED_EVENT) > 0 {
                    break;
                }
                tokio::time::sleep(Duration::from_millis(5)).await;
            }
            approval_tx
                .send(AgentApprovalDecision {
                    request_id: emitted_request_id(&probe),
                    approved: true,
                    edited_input: Some("{\"command\":\"ls\"}".to_string()),
                })
                .await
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
        waits: Arc<ApprovalWaits>,
        answers: Option<mpsc::Sender<AgentApprovalDecision>>,
        emitter: Arc<RecordingEmitter>,
        wait: tokio::task::JoinHandle<ApprovalDecision>,
    }

    impl HiddenWindow {
        async fn ask() -> Self {
            let (gate, answers, emitter) =
                build_gate(Duration::from_secs(DEFAULT_APPROVAL_TIMEOUT_SECS));
            let waits = Arc::new(ApprovalWaits::default());
            let gate = gate.with_waits(waits.clone());
            let wait = tokio::spawn(async move { gate.request_approval(make_request()).await });
            let asked = Self {
                waits,
                answers: Some(answers),
                emitter,
                wait,
            };
            asked.pass(1).await;
            assert_eq!(asked.waits.waiting_runs(), 1);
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
        asked.waits.set_window_hidden(true);
        asked.pass(24 * 60 * 60).await;
        assert!(!asked.wait.is_finished(), "a hidden wait never runs out");

        asked.waits.set_window_hidden(false);
        asked.pass(DEFAULT_APPROVAL_TIMEOUT_SECS - 1).await;
        assert!(!asked.wait.is_finished(), "the clock starts again in full");
        asked.pass(2).await;
        assert!(asked.wait.is_finished());
        assert_eq!(asked.waits.waiting_runs(), 0);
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
        let mut asked = HiddenWindow::ask().await;
        asked.waits.set_window_hidden(true);
        asked.pass(3600).await;
        // Stop drops the run's registered sender.
        asked.answers.take();
        asked.pass(1).await;
        assert_eq!(asked.waits.waiting_runs(), 0);
        assert!(matches!(
            asked.wait.await.unwrap(),
            ApprovalDecision::InvalidResponse { edited: false, .. }
        ));
    }

    #[tokio::test(start_paused = true)]
    async fn an_answer_after_a_long_hidden_wait_still_counts() {
        let asked = HiddenWindow::ask().await;
        asked.waits.set_window_hidden(true);
        asked.pass(3600).await;
        asked.waits.set_window_hidden(false);
        asked
            .answers
            .as_ref()
            .unwrap()
            .send(AgentApprovalDecision {
                request_id: emitted_request_id(&asked.emitter),
                approved: true,
                edited_input: None,
            })
            .await
            .unwrap();
        assert!(matches!(
            asked.wait.await.unwrap(),
            ApprovalDecision::Approved { edited_input: None }
        ));
    }
}
