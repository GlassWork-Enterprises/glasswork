use crate::agent::approval_waits::ApprovalWaits;
use crate::agent::run_queue::{AgentRunQueue, QueueDrainMode};
use crate::agent::{AgentApprovalDecision, AgentConfig};
use crate::managed_programs::ProgramManager;
use crate::security::TrustManager;
use async_trait::async_trait;
use parking_lot::Mutex;
use std::collections::{HashMap, VecDeque};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use tokio::sync::mpsc;

#[derive(Default)]
struct RuntimeAgentQueue {
    steer: VecDeque<String>,
    follow_up: VecDeque<String>,
}

impl RuntimeAgentQueue {
    fn messages(&mut self, mode: QueueDrainMode) -> &mut VecDeque<String> {
        match mode {
            QueueDrainMode::Steer => &mut self.steer,
            QueueDrainMode::FollowUp => &mut self.follow_up,
        }
    }
}

/// Messages typed while one run is live, waiting for its next drain seam.
///
/// Owned by that run. The run drains this queue directly instead of looking
/// its session up, so it can never take a message typed for a newer run on
/// the same session id; and whatever is still here when the run ends dies
/// with the run instead of reaching the next one as if just typed.
#[derive(Default)]
pub struct RunMessageQueue {
    messages: Mutex<RuntimeAgentQueue>,
    /// "Send now": the waiting steer messages should interrupt the model
    /// turn in flight. Cleared when they drain or the last is withdrawn.
    interrupt: AtomicBool,
}

impl RunMessageQueue {
    /// Remove the first exact match from the queue for `mode`.
    fn remove(&self, mode: QueueDrainMode, prompt: &str) -> bool {
        let mut queue = self.messages.lock();
        let messages = queue.messages(mode);
        let Some(index) = messages.iter().position(|entry| entry == prompt) else {
            return false;
        };
        messages.remove(index);
        if queue.steer.is_empty() {
            self.interrupt.store(false, Ordering::Release);
        }
        true
    }

    /// Ask the loop to deliver the waiting steer messages now. False when
    /// none is waiting: there is nothing to interrupt the model for.
    fn request_interrupt(&self) -> bool {
        let queue = self.messages.lock();
        if queue.steer.is_empty() {
            return false;
        }
        self.interrupt.store(true, Ordering::Release);
        true
    }
}

#[async_trait]
impl AgentRunQueue for RunMessageQueue {
    /// The session id is not needed to find this queue: it is the run's own.
    async fn drain(&self, _session_id: &str, mode: QueueDrainMode) -> Vec<String> {
        let mut queue = self.messages.lock();
        if mode == QueueDrainMode::Steer {
            self.interrupt.store(false, Ordering::Release);
        }
        queue.messages(mode).drain(..).collect()
    }

    fn interrupt_requested(&self) -> bool {
        self.interrupt.load(Ordering::Acquire) && !self.messages.lock().steer.is_empty()
    }
}

pub struct AgentState {
    pub approval_txs: Mutex<HashMap<String, mpsc::Sender<AgentApprovalDecision>>>,
    /// Per-session run-cancel flags. `agent_stop` sets a flag; SimpleLoop
    /// checks it at the top of each iteration and exits the run.
    pub cancel_flags: Mutex<HashMap<String, Arc<AtomicBool>>>,
    /// The live run's message queue per session id: enqueue and withdraw
    /// reach the newest run registered under that id.
    runtime_queues: Mutex<HashMap<String, Arc<RunMessageQueue>>>,
    /// The approval cards nobody has answered, over every run.
    pub(crate) approval_waits: Arc<ApprovalWaits>,
}

impl AgentState {
    pub fn new() -> Self {
        Self {
            approval_txs: Mutex::new(HashMap::new()),
            cancel_flags: Mutex::new(HashMap::new()),
            runtime_queues: Mutex::new(HashMap::new()),
            approval_waits: Arc::default(),
        }
    }

    /// Register the queue of a run starting on `session_id`. It replaces an
    /// older run's entry: a message typed from now on is for the new run.
    pub(crate) fn register_run_queue(&self, session_id: &str) -> Arc<RunMessageQueue> {
        let queue = Arc::new(RunMessageQueue::default());
        self.runtime_queues
            .lock()
            .insert(session_id.to_string(), queue.clone());
        queue
    }

    /// Unregister `queue` when it is still the session's live queue. A newer
    /// run's queue under the same session id stays in place.
    pub(crate) fn remove_owned_run_queue(&self, session_id: &str, queue: &Arc<RunMessageQueue>) {
        let mut queues = self.runtime_queues.lock();
        if queues
            .get(session_id)
            .is_some_and(|live| Arc::ptr_eq(live, queue))
        {
            queues.remove(session_id);
        }
    }

    pub(crate) fn enqueue_runtime_message(
        &self,
        session_id: &str,
        mode: QueueDrainMode,
        prompt: String,
    ) -> Result<(), String> {
        let prompt = prompt.trim().to_string();
        if prompt.is_empty() {
            return Err("Queued message cannot be empty".to_string());
        }
        let queues = self.runtime_queues.lock();
        let Some(queue) = queues.get(session_id) else {
            return Err(format!("No active agent for session: {session_id}"));
        };
        queue.messages.lock().messages(mode).push_back(prompt);
        Ok(())
    }

    /// Sessions with a run still registered: quitting now would end each
    /// one, and the next launch sweeps it to `failed/app_quit`.
    pub fn active_run_count(&self) -> usize {
        self.cancel_flags.lock().len()
    }

    /// Of those, the ones that wait for the user's approval. With
    /// `active_run_count`, all that the Dock badge and the questions before
    /// closing and quitting know about runs (`keep_working.rs`).
    pub fn waiting_run_count(&self) -> usize {
        self.approval_waits.waiting_runs()
    }

    /// Interrupt the live run's model turn so its waiting steer messages
    /// land now. False when the session has no live run or no steer waits.
    fn request_steer_interrupt(&self, session_id: &str) -> bool {
        self.runtime_queues
            .lock()
            .get(session_id)
            .is_some_and(|queue| queue.request_interrupt())
    }

    /// Remove the first exact match from the live queue for `mode`.
    /// Returns false when the session has no live run or the prompt is absent.
    fn remove_runtime_message(&self, session_id: &str, mode: QueueDrainMode, prompt: &str) -> bool {
        self.runtime_queues
            .lock()
            .get(session_id)
            .is_some_and(|queue| queue.remove(mode, prompt.trim()))
    }
}

impl Default for AgentState {
    fn default() -> Self {
        Self::new()
    }
}

/// Kick off an agent run using the minimalist SimpleLoop core. After the
/// strangler-fig migration the elaborate orchestration scaffolding lives
/// in optional extensions; the production path is SimpleLoop. Frontend keeps
/// calling `agent_start` exactly as before; the approval events are
/// identical so the existing UI works unchanged.
#[tauri::command]
#[allow(clippy::too_many_arguments)]
pub async fn agent_start(
    session_id: String,
    task: String,
    config: AgentConfig,
    app: tauri::AppHandle,
    agent_state: tauri::State<'_, Arc<AgentState>>,
    trust_manager: tauri::State<'_, Arc<Mutex<TrustManager>>>,
) -> Result<(), String> {
    #[cfg(feature = "eval-runner")]
    let config = {
        let mut config = config;
        crate::desktop_eval::prepare_ui_config(&app, &mut config, &session_id)?;
        config
    };
    let agent_state_arc = agent_state.inner().clone();
    let trust_manager_arc = trust_manager.inner().clone();
    let profile = config.profile.unwrap_or_default();
    let pinned_constraints = config.pinned_constraints.clone();
    crate::commands::simple_loop::spawn_simple_loop_task(
        session_id,
        task,
        config,
        pinned_constraints,
        app,
        agent_state_arc,
        trust_manager_arc,
        profile,
    );

    Ok(())
}

#[tauri::command]
pub async fn agent_approve(
    session_id: String,
    request_id: String,
    approved: bool,
    edited_input: Option<String>,
    agent_state: tauri::State<'_, Arc<AgentState>>,
) -> Result<(), String> {
    let tx = {
        let txs = agent_state.approval_txs.lock();
        txs.get(&session_id).cloned()
    };
    if let Some(tx) = tx {
        tx.send(AgentApprovalDecision {
            request_id,
            approved,
            // Preserve absent versus supplied input. Only the approval gate parses
            // JSON; blank supplied input must never approve the original call.
            edited_input,
        })
        .await
        .map_err(|e| format!("Failed to send approval: {}", e))?;
        Ok(())
    } else {
        Err(format!("No active agent for session: {}", session_id))
    }
}

#[tauri::command]
pub async fn agent_runtime_queue_message(
    session_id: String,
    mode: QueueDrainMode,
    prompt: String,
    agent_state: tauri::State<'_, Arc<AgentState>>,
) -> Result<(), String> {
    agent_state.enqueue_runtime_message(&session_id, mode, prompt)
}

/// Remove one queued runtime message before the loop drains it. Returns
/// true when a matching prompt was removed from the session's queue.
#[tauri::command]
pub async fn agent_runtime_queue_remove(
    session_id: String,
    mode: QueueDrainMode,
    prompt: String,
    agent_state: tauri::State<'_, Arc<AgentState>>,
) -> Result<bool, String> {
    Ok(agent_state.remove_runtime_message(&session_id, mode, &prompt))
}

/// "Send now" for waiting steer messages: the loop drops the model turn in
/// flight and starts the next one with them. A running tool still finishes;
/// the messages land at its boundary as usual. Returns false when no steer
/// message is waiting on a live run.
#[tauri::command]
pub async fn agent_runtime_steer_now(
    session_id: String,
    agent_state: tauri::State<'_, Arc<AgentState>>,
) -> Result<bool, String> {
    Ok(agent_state.request_steer_interrupt(&session_id))
}

#[tauri::command]
pub async fn agent_stop(
    session_id: String,
    agent_state: tauri::State<'_, Arc<AgentState>>,
    programs: tauri::State<'_, Arc<ProgramManager>>,
) -> Result<(), String> {
    stop_run(&agent_state, &programs, &session_id).await;
    Ok(())
}

/// Stop the run registered for `session_id`, if any, and return once it has
/// released: after its terminal events, durable state reconciliation, and
/// any active tool worker. The programs that run started stop with it; an
/// earlier run's stay. Shared by Stop and by deleting the run's thread.
pub(crate) async fn stop_run(
    agent_state: &AgentState,
    programs: &Arc<ProgramManager>,
    session_id: &str,
) {
    // Capture the exact run registration. A newer run may replace it while
    // this waits, and a stop must neither wait for nor cancel that run.
    let stopped_run = agent_state.cancel_flags.lock().get(session_id).cloned();
    #[cfg(feature = "eval-runner")]
    crate::desktop_eval::stop_requested(session_id, stopped_run.is_some());
    if let Some(flag) = &stopped_run {
        flag.store(true, Ordering::Release);
    }
    // Dropping the sender wakes a run waiting for approval.
    agent_state.approval_txs.lock().remove(session_id);
    // A stopped run takes no more messages; the composer has already handed
    // its undelivered chips back to the draft.
    agent_state.runtime_queues.lock().remove(session_id);

    // The frontend labels the run Stopped only after Stop resolves.
    if let Some(flag) = stopped_run {
        wait_for_run_release(agent_state, session_id, &flag).await;
        // Once the run has released, it can start nothing more.
        let programs = programs.clone();
        let _ = tokio::task::spawn_blocking(move || programs.stop_started_by(&flag)).await;
    }
}

/// Stop a thread's run and every program the thread has running, before the
/// thread goes away.
pub(crate) async fn stop_thread(
    agent_state: &AgentState,
    programs: &Arc<ProgramManager>,
    thread_id: &str,
) {
    stop_run(agent_state, programs, thread_id).await;
    let (programs, thread_id) = (programs.clone(), thread_id.to_string());
    let _ = tokio::task::spawn_blocking(move || programs.stop_thread(&thread_id)).await;
}

async fn wait_for_run_release(agent_state: &AgentState, session_id: &str, run: &Arc<AtomicBool>) {
    loop {
        let still_registered = agent_state
            .cancel_flags
            .lock()
            .get(session_id)
            .is_some_and(|registered| Arc::ptr_eq(registered, run));
        if !still_registered {
            return;
        }
        tokio::time::sleep(std::time::Duration::from_millis(10)).await;
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::managed_programs::tests::Fixture as ProgramFixture;

    #[tokio::test]
    async fn repeated_stop_waiters_finish_only_after_the_owned_run_releases() {
        let state = Arc::new(AgentState::new());
        let run = Arc::new(AtomicBool::new(false));
        state
            .cancel_flags
            .lock()
            .insert("session".to_string(), run.clone());

        let first_state = state.clone();
        let first_run = run.clone();
        let first = tokio::spawn(async move {
            first_run.store(true, Ordering::Release);
            wait_for_run_release(&first_state, "session", &first_run).await;
        });
        let second_state = state.clone();
        let second_run = run.clone();
        let second = tokio::spawn(async move {
            second_run.store(true, Ordering::Release);
            wait_for_run_release(&second_state, "session", &second_run).await;
        });

        tokio::task::yield_now().await;
        assert!(run.load(Ordering::Acquire));
        assert!(!first.is_finished());
        assert!(!second.is_finished());
        state.cancel_flags.lock().remove("session");
        tokio::time::timeout(std::time::Duration::from_secs(1), async {
            first.await.unwrap();
            second.await.unwrap();
        })
        .await
        .expect("all Stop waiters observed terminal cleanup");
    }

    /// What deleting a thread relies on: the stop sets the run's flag and
    /// returns only once that run has released its registration.
    #[tokio::test]
    async fn stop_run_cancels_the_registered_run_and_waits_for_its_release() {
        let state = Arc::new(AgentState::new());
        let run = Arc::new(AtomicBool::new(false));
        state
            .cancel_flags
            .lock()
            .insert("thread".to_string(), run.clone());
        let loop_state = state.clone();
        let loop_run = run.clone();
        let released = Arc::new(AtomicBool::new(false));
        let loop_released = released.clone();
        tokio::spawn(async move {
            while !loop_run.load(Ordering::Acquire) {
                tokio::time::sleep(std::time::Duration::from_millis(1)).await;
            }
            loop_released.store(true, Ordering::Release);
            loop_state.cancel_flags.lock().remove("thread");
        });
        let programs = ProgramFixture::new();
        let earlier = programs.server("thread", Some(Arc::default()));
        let started = programs.server("thread", Some(run.clone()));

        stop_run(&state, &programs.manager, "thread").await;
        assert!(run.load(Ordering::Acquire));
        assert!(released.load(Ordering::Acquire));
        started.assert_gone();
        // No run registered: nothing to wait for, and an earlier run's
        // preview stays until its thread goes.
        stop_run(&state, &programs.manager, "thread").await;
        assert!(earlier.answers());
        stop_thread(&state, &programs.manager, "thread").await;
        earlier.assert_gone();
    }

    #[tokio::test]
    async fn stop_wait_does_not_follow_a_replacement_run() {
        let state = Arc::new(AgentState::new());
        let old = Arc::new(AtomicBool::new(true));
        let newer = Arc::new(AtomicBool::new(false));
        state
            .cancel_flags
            .lock()
            .insert("session".to_string(), old.clone());
        let waiter_state = state.clone();
        let waiter = tokio::spawn(async move {
            wait_for_run_release(&waiter_state, "session", &old).await;
        });

        state
            .cancel_flags
            .lock()
            .insert("session".to_string(), newer.clone());
        tokio::time::timeout(std::time::Duration::from_secs(1), waiter)
            .await
            .expect("the old Stop did not wait for the replacement")
            .unwrap();
        assert!(!newer.load(Ordering::Acquire));
    }

    #[tokio::test]
    async fn queue_remove_drops_first_exact_match_and_leaves_the_rest() {
        let state = AgentState::new();
        let queue = state.register_run_queue("s1");
        state
            .enqueue_runtime_message("s1", QueueDrainMode::FollowUp, "first".to_string())
            .expect("enqueue first");
        state
            .enqueue_runtime_message("s1", QueueDrainMode::FollowUp, "second".to_string())
            .expect("enqueue second");

        assert!(state.remove_runtime_message("s1", QueueDrainMode::FollowUp, "first"));
        assert!(
            !state.remove_runtime_message("s1", QueueDrainMode::FollowUp, "first"),
            "already-removed prompt should report false"
        );
        assert!(
            !state.remove_runtime_message("s1", QueueDrainMode::Steer, "second"),
            "removal is scoped to the requested queue"
        );
        assert!(!state.remove_runtime_message("missing", QueueDrainMode::FollowUp, "second"));

        assert_eq!(
            queue.drain("s1", QueueDrainMode::FollowUp).await,
            vec!["second".to_string()]
        );
    }

    #[tokio::test]
    async fn steer_now_interrupts_only_while_a_steer_waits() {
        let state = AgentState::new();
        let queue = state.register_run_queue("s1");
        assert!(!state.request_steer_interrupt("s1"), "nothing waits");
        state
            .enqueue_runtime_message("s1", QueueDrainMode::FollowUp, "later".to_string())
            .expect("enqueue follow-up");
        assert!(
            !state.request_steer_interrupt("s1"),
            "a follow-up never interrupts"
        );

        state
            .enqueue_runtime_message("s1", QueueDrainMode::Steer, "now".to_string())
            .expect("enqueue steer");
        assert!(
            !queue.interrupt_requested(),
            "plain steers wait for the boundary"
        );
        assert!(state.request_steer_interrupt("s1"));
        assert!(queue.interrupt_requested());

        // Draining delivers the message and spends the interrupt.
        assert_eq!(
            queue.drain("s1", QueueDrainMode::Steer).await,
            vec!["now".to_string()]
        );
        assert!(!queue.interrupt_requested());
        state
            .enqueue_runtime_message("s1", QueueDrainMode::Steer, "next".to_string())
            .expect("enqueue steer");
        assert!(
            !queue.interrupt_requested(),
            "a spent interrupt does not carry over"
        );

        // Withdrawing the last steer spends it too.
        assert!(state.request_steer_interrupt("s1"));
        assert!(state.remove_runtime_message("s1", QueueDrainMode::Steer, "next"));
        state
            .enqueue_runtime_message("s1", QueueDrainMode::Steer, "again".to_string())
            .expect("enqueue steer");
        assert!(!queue.interrupt_requested());
        assert!(!state.request_steer_interrupt("missing"));
    }

    /// A follow-up queued during a run that ended before its answer branch
    /// (provider error, iteration limit, a stop policy) used to sit in the
    /// session's queue until the NEXT run on that session drained it as if
    /// the user had just typed it.
    #[tokio::test]
    async fn an_ended_runs_undelivered_messages_never_reach_a_later_run() {
        let state = AgentState::new();
        let run_a = state.register_run_queue("s1");
        state
            .enqueue_runtime_message("s1", QueueDrainMode::FollowUp, "for A".to_string())
            .expect("A is live");
        state
            .enqueue_runtime_message("s1", QueueDrainMode::Steer, "steer A".to_string())
            .expect("A is live");

        state.remove_owned_run_queue("s1", &run_a);
        assert!(
            state
                .enqueue_runtime_message("s1", QueueDrainMode::FollowUp, "late".to_string())
                .unwrap_err()
                .contains("No active agent"),
            "an ended run takes no more messages"
        );

        let run_b = state.register_run_queue("s1");
        assert!(run_b.drain("s1", QueueDrainMode::FollowUp).await.is_empty());
        assert!(run_b.drain("s1", QueueDrainMode::Steer).await.is_empty());
    }

    /// A stopped run can outlive its stop by a model round-trip while a new
    /// run on the same session is already live: the old run must neither
    /// drain the new run's messages nor unregister its queue.
    #[tokio::test]
    async fn an_overlapping_newer_run_keeps_its_own_queue() {
        let state = AgentState::new();
        let run_a = state.register_run_queue("s1");
        let run_b = state.register_run_queue("s1");
        state
            .enqueue_runtime_message("s1", QueueDrainMode::FollowUp, "for B".to_string())
            .expect("B is live");

        assert!(run_a.drain("s1", QueueDrainMode::FollowUp).await.is_empty());
        state.remove_owned_run_queue("s1", &run_a);
        state
            .enqueue_runtime_message("s1", QueueDrainMode::Steer, "steer B".to_string())
            .expect("B is still live after A's cleanup");

        assert_eq!(
            run_b.drain("s1", QueueDrainMode::FollowUp).await,
            vec!["for B".to_string()]
        );
        assert_eq!(
            run_b.drain("s1", QueueDrainMode::Steer).await,
            vec!["steer B".to_string()]
        );
    }
}
