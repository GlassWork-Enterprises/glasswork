//! What runs now, and the approval each run waits for.
//!
//! The one record of live work. The page draws its lanes and approval cards
//! from it when it loads, so a reload loses neither; the Dock icon and the
//! questions before closing and quitting count from it (`keep_working.rs`).
//!
//! A card is asked, answered and withdrawn under this record's one lock, so
//! exactly one of them comes first. Nothing here approves by itself: a wait
//! that ends without an answer is a refusal.
//!
//! Memory only. A tool's input can hold secrets, so nothing here logs it,
//! stores it or derives `Debug` over it.

use super::types::{AgentApprovalDecision, PermissionMode, ToolCategory};
use super::{AgentConfig, AgentRunProfile};
use parking_lot::Mutex;
use serde::Serialize;
use std::sync::atomic::AtomicBool;
use std::sync::{Arc, OnceLock};
use std::time::Duration;
use tokio::sync::{oneshot, watch};

/// Frontend event: the record changed. It carries the change's number alone;
/// the page reads the record itself with `agent_live_runs`.
pub const LIVE_RUNS_CHANGED_EVENT: &str = "agent:live_runs_changed";

pub const ALREADY_ANSWERED: &str = "This approval was already answered. The first answer counts.";
pub const NOT_WAITING: &str = "No run waits for this approval any more, so nothing was approved.";

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum LiveRunState {
    Working,
    WaitingForApproval,
    Stopping,
}

/// An approval card, as the page draws it.
#[derive(Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct PendingApproval {
    /// Correlates this card with the decision the frontend sends back.
    pub request_id: String,
    pub tool_name: String,
    pub tool_input: serde_json::Value,
    pub side_effects: String,
    pub category: ToolCategory,
    /// Why the gate asks.
    pub reason: String,
}

#[derive(Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct LiveRun {
    pub session_id: String,
    /// The conversation ledger thread and, with it, `run_id` as the ledger
    /// run. None when the page keeps the ledger itself (Grounded Research).
    pub thread_id: Option<String>,
    pub run_id: String,
    pub surface: &'static str,
    pub mode: &'static str,
    /// Milliseconds since the Unix epoch.
    pub started_at: i64,
    pub state: LiveRunState,
    pub pending_approval: Option<PendingApproval>,
}

impl LiveRun {
    pub fn starting(
        session_id: &str,
        run_id: &str,
        config: &AgentConfig,
        profile: AgentRunProfile,
    ) -> Self {
        let (surface, mode) = match profile {
            AgentRunProfile::Workroom if config.permission_mode == Some(PermissionMode::Plan) => {
                ("workroom", "plan")
            }
            AgentRunProfile::Workroom => ("workroom", "work"),
            AgentRunProfile::Code => ("workroom", "code"),
            AgentRunProfile::GroundedResearch => ("workroom", "grounded_research"),
            AgentRunProfile::Workbench => ("workbench", "workmate"),
            AgentRunProfile::Chat => ("chat", "chat"),
        };
        Self {
            session_id: session_id.to_string(),
            thread_id: config.conversation_thread_id.clone(),
            run_id: run_id.to_string(),
            surface,
            mode,
            started_at: chrono::Utc::now().timestamp_millis(),
            state: LiveRunState::Working,
            pending_approval: None,
        }
    }
}

/// Every live run, oldest first, as of change `number`.
#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct LiveRunsSnapshot {
    pub number: u64,
    pub runs: Vec<LiveRun>,
}

struct Entry {
    id: u64,
    run: LiveRun,
    /// The run's own cancel flag. A stopped run can outlive its Stop while a
    /// newer run holds the same session id, so Stop names a run by its flag.
    cancel: Arc<AtomicBool>,
    /// Where the answer to `run.pending_approval` goes, and the card's place
    /// in the order of asking.
    answer: Option<(u64, oneshot::Sender<AgentApprovalDecision>)>,
    /// Cards of this run the user answered.
    answered: Vec<String>,
}

impl Entry {
    /// Take the card off. The sender it returns is the only way left to
    /// answer it; dropping that ends the wait unanswered.
    fn close_card(&mut self) -> Option<oneshot::Sender<AgentApprovalDecision>> {
        self.run.pending_approval = None;
        if self.run.state == LiveRunState::WaitingForApproval {
            self.run.state = LiveRunState::Working;
        }
        self.answer.take().map(|(_, sender)| sender)
    }

    fn waits_for(&self, request_id: &str) -> bool {
        self.run
            .pending_approval
            .as_ref()
            .is_some_and(|card| card.request_id == request_id)
    }
}

#[derive(Default)]
struct Runs {
    /// Oldest first.
    live: Vec<Entry>,
    /// Runs ever started. Only grows, so an ended run's id names no other.
    started: u64,
    /// Cards ever asked. Only grows.
    asked: u64,
    /// Changes ever made.
    number: u64,
}

/// How many runs are live, and of those, how many wait for the user.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct RunCounts {
    pub live: usize,
    pub waiting: usize,
}

type Announce = Box<dyn Fn(u64) + Send + Sync>;

pub struct LiveRuns {
    runs: Mutex<Runs>,
    announce: OnceLock<Announce>,
    window_hidden: watch::Sender<bool>,
}

impl Default for LiveRuns {
    fn default() -> Self {
        Self {
            runs: Mutex::default(),
            announce: OnceLock::new(),
            window_hidden: watch::channel(false).0,
        }
    }
}

impl LiveRuns {
    /// Call `announce` with the number of every change from now on.
    pub fn announce_with(&self, announce: impl Fn(u64) + Send + Sync + 'static) {
        let _ = self.announce.set(Box::new(announce));
    }

    /// The one way to change the record. `change` says whether it did; then
    /// the change takes the next number, announced once the lock is free.
    fn change(&self, change: impl FnOnce(&mut Runs) -> bool) {
        let number = {
            let mut runs = self.runs.lock();
            if !change(&mut runs) {
                return;
            }
            runs.number += 1;
            runs.number
        };
        if let Some(announce) = self.announce.get() {
            announce(number);
        }
    }

    pub fn snapshot(&self) -> LiveRunsSnapshot {
        let runs = self.runs.lock();
        LiveRunsSnapshot {
            number: runs.number,
            runs: runs.live.iter().map(|entry| entry.run.clone()).collect(),
        }
    }

    pub fn start(self: &Arc<Self>, run: LiveRun, cancel: Arc<AtomicBool>) -> LiveRunHandle {
        let mut id = 0;
        self.change(|runs| {
            runs.started += 1;
            id = runs.started;
            runs.live.push(Entry {
                id,
                run,
                cancel,
                answer: None,
                answered: Vec::new(),
            });
            true
        });
        LiveRunHandle {
            runs: self.clone(),
            id,
        }
    }

    /// The user pressed Stop on the run that owns `cancel`. Its card, if any,
    /// goes unanswered, which wakes the run.
    pub fn stop(&self, cancel: &Arc<AtomicBool>) {
        self.change(|runs| {
            let stopped = runs.live.iter_mut().find(|entry| {
                Arc::ptr_eq(&entry.cancel, cancel) && entry.run.state != LiveRunState::Stopping
            });
            let Some(entry) = stopped else { return false };
            drop(entry.close_card());
            entry.run.state = LiveRunState::Stopping;
            true
        });
    }

    /// Deliver the user's answer. The first one to a card counts; any other
    /// changes nothing and says why.
    pub fn answer(&self, session_id: &str, decision: AgentApprovalDecision) -> Result<(), String> {
        let mut outcome = Err(NOT_WAITING.to_string());
        self.change(|runs| {
            let request_id = decision.request_id.clone();
            let mut of_session = runs
                .live
                .iter_mut()
                .filter(|entry| entry.run.session_id == session_id);
            let Some(entry) = of_session
                .find(|entry| entry.waits_for(&request_id) || entry.answered.contains(&request_id))
            else {
                return false;
            };
            if entry.answered.contains(&request_id) {
                outcome = Err(ALREADY_ANSWERED.to_string());
                return false;
            }
            let Some(sender) = entry.close_card() else {
                return false;
            };
            // Sending fails when the wait is gone: then nobody was answered.
            if sender.send(decision).is_ok() {
                entry.answered.push(request_id);
                outcome = Ok(());
            }
            true
        });
        outcome
    }

    pub fn counts(&self) -> RunCounts {
        let runs = self.runs.lock();
        RunCounts {
            live: runs.live.len(),
            waiting: runs
                .live
                .iter()
                .filter(|entry| entry.answer.is_some())
                .count(),
        }
    }

    /// The session whose card has waited longest.
    pub fn first_waiting(&self) -> Option<String> {
        let runs = self.runs.lock();
        runs.live
            .iter()
            .filter_map(|entry| Some((entry.answer.as_ref()?.0, &entry.run.session_id)))
            .min()
            .map(|(_, session_id)| session_id.clone())
    }

    pub fn cards_asked(&self) -> u64 {
        self.runs.lock().asked
    }

    pub fn window_hidden(&self) -> bool {
        *self.window_hidden.borrow()
    }

    pub fn set_window_hidden(&self, hidden: bool) {
        self.window_hidden.send_if_modified(|current| {
            let changed = *current != hidden;
            *current = hidden;
            changed
        });
    }

    /// Returns once the window has been shown for `time` without a break.
    ///
    /// The clock of a card. With the window hidden nobody can see one, so no
    /// time is counted against it: the clock stops, and starts again in full
    /// when the window shows. A stopped clock only waits longer.
    pub async fn shown_for(&self, time: Duration) {
        let mut hidden = self.window_hidden.subscribe();
        // `wait_for` fails only when the sender is gone, and `self` owns it.
        while hidden.wait_for(|hidden| !hidden).await.is_ok() {
            let hidden_again = hidden.wait_for(|hidden| *hidden);
            if tokio::time::timeout(time, hidden_again).await.is_err() {
                return;
            }
        }
    }
}

/// One run's own entry in the record.
#[derive(Clone)]
pub struct LiveRunHandle {
    runs: Arc<LiveRuns>,
    id: u64,
}

impl LiveRunHandle {
    pub fn runs(&self) -> &LiveRuns {
        &self.runs
    }

    /// Put a card on the run. None when the run is stopping or over: nobody
    /// may approve anything for it.
    pub fn ask(&self, card: PendingApproval) -> Option<OpenCard> {
        let request_id = card.request_id.clone();
        let (sender, answer) = oneshot::channel();
        let mut asked = false;
        self.runs.change(|runs| {
            let found = runs
                .live
                .iter_mut()
                .find(|entry| entry.id == self.id && entry.run.state != LiveRunState::Stopping);
            let Some(entry) = found else { return false };
            runs.asked += 1;
            // A run asks one thing at a time. Were there an older card, this
            // drops its sender, and so refuses it.
            entry.answer = Some((runs.asked, sender));
            entry.run.pending_approval = Some(card);
            entry.run.state = LiveRunState::WaitingForApproval;
            asked = true;
            true
        });
        asked.then(|| OpenCard {
            run: self.clone(),
            request_id,
            answer,
        })
    }

    fn withdraw(&self, request_id: &str) {
        self.runs.change(|runs| {
            let open = runs
                .live
                .iter_mut()
                .find(|entry| entry.id == self.id && entry.waits_for(request_id));
            open.is_some_and(|entry| {
                drop(entry.close_card());
                true
            })
        });
    }

    /// The run is over: it leaves no record, whatever the page did.
    pub fn end(&self) {
        self.runs.change(|runs| {
            let before = runs.live.len();
            runs.live.retain(|entry| entry.id != self.id);
            runs.live.len() != before
        });
    }
}

/// One unanswered card. Dropping it, on whichever way the wait ends, takes
/// it off the record.
pub struct OpenCard {
    run: LiveRunHandle,
    request_id: String,
    answer: oneshot::Receiver<AgentApprovalDecision>,
}

impl OpenCard {
    /// The user's answer, or None when the run stopped first.
    pub async fn answered(&mut self) -> Option<AgentApprovalDecision> {
        (&mut self.answer).await.ok()
    }

    /// Stop waiting. An answer the record took before this still counts,
    /// because the page was told that it does.
    pub fn give_up(&mut self) -> Option<AgentApprovalDecision> {
        self.run.withdraw(&self.request_id);
        self.answer.try_recv().ok()
    }
}

impl Drop for OpenCard {
    fn drop(&mut self) {
        self.run.withdraw(&self.request_id);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn run(session_id: &str) -> LiveRun {
        LiveRun::starting(
            session_id,
            &format!("run-{session_id}"),
            &AgentConfig::default(),
            AgentRunProfile::Workroom,
        )
    }

    fn start(runs: &Arc<LiveRuns>, session_id: &str) -> LiveRunHandle {
        runs.start(run(session_id), Arc::default())
    }

    fn card(request_id: &str) -> PendingApproval {
        PendingApproval {
            request_id: request_id.to_string(),
            tool_name: "shell".to_string(),
            tool_input: serde_json::json!({ "command": format!("echo {request_id}") }),
            side_effects: "Runs a command".to_string(),
            category: ToolCategory::Destructive,
            reason: "Every shell command asks first.".to_string(),
        }
    }

    fn decision(request_id: &str, approved: bool) -> AgentApprovalDecision {
        AgentApprovalDecision {
            request_id: request_id.to_string(),
            approved,
            edited_input: None,
        }
    }

    type Shown = (String, LiveRunState, Option<String>);

    /// What the page would show: session, state, and the card's request id.
    fn shown(runs: &LiveRuns) -> Vec<Shown> {
        runs.snapshot()
            .runs
            .into_iter()
            .map(|run| {
                let request_id = run.pending_approval.map(|card| card.request_id);
                (run.session_id, run.state, request_id)
            })
            .collect()
    }

    fn working(session: &str) -> Shown {
        (session.to_string(), LiveRunState::Working, None)
    }

    fn waiting(session: &str, request_id: &str) -> Shown {
        (
            session.to_string(),
            LiveRunState::WaitingForApproval,
            Some(request_id.to_string()),
        )
    }

    #[test]
    fn each_change_takes_the_next_number_and_is_announced_with_it() {
        let runs = Arc::new(LiveRuns::default());
        let announced = Arc::new(Mutex::new(Vec::new()));
        let heard = announced.clone();
        runs.announce_with(move |number| heard.lock().push(number));

        let cancel = Arc::new(AtomicBool::new(false));
        let live = runs.start(run("a"), cancel.clone());
        let open = live.ask(card("1")).expect("the run is live");
        runs.answer("a", decision("1", true)).unwrap();
        // None of these changes anything.
        drop(open);
        assert!(runs.answer("a", decision("1", false)).is_err());
        assert!(runs.answer("a", decision("nobody", true)).is_err());
        runs.stop(&Arc::default());
        assert_eq!(*announced.lock(), vec![1, 2, 3]);

        runs.stop(&cancel);
        runs.stop(&cancel);
        live.end();
        live.end();
        assert_eq!(*announced.lock(), vec![1, 2, 3, 4, 5]);
        assert_eq!(runs.snapshot().number, 5);
        assert!(runs.snapshot().runs.is_empty());
    }

    #[tokio::test]
    async fn the_first_answer_counts_and_a_second_changes_nothing() {
        let runs = Arc::new(LiveRuns::default());
        let live = start(&runs, "a");
        let mut open = live.ask(card("1")).unwrap();
        assert_eq!(runs.answer("a", decision("1", false)), Ok(()));
        assert_eq!(
            runs.answer("a", decision("1", true)),
            Err(ALREADY_ANSWERED.to_string())
        );
        assert!(!open.answered().await.expect("answered").approved);
        assert_eq!(shown(&runs), vec![working("a")]);

        // Nor does it reach the next card.
        let mut next = live.ask(card("2")).unwrap();
        assert!(runs.answer("a", decision("1", true)).is_err());
        assert_eq!(shown(&runs), vec![waiting("a", "2")]);
        assert!(next.give_up().is_none());
    }

    /// Every answer that races for one card agrees on which one counted.
    #[test]
    fn of_many_answers_at_once_exactly_one_is_taken() {
        for _ in 0..50 {
            let runs = Arc::new(LiveRuns::default());
            let live = start(&runs, "a");
            let mut open = live.ask(card("1")).unwrap();
            let taken: Vec<bool> = std::thread::scope(|scope| {
                let answers: Vec<_> = (0..8)
                    .map(|index| {
                        let runs = &runs;
                        scope.spawn(move || {
                            runs.answer("a", decision("1", index % 2 == 0))
                                .is_ok()
                                .then_some(index % 2 == 0)
                        })
                    })
                    .collect();
                answers
                    .into_iter()
                    .filter_map(|answer| answer.join().unwrap())
                    .collect()
            });
            let counted = open.give_up().expect("one answer was taken").approved;
            assert_eq!(taken, vec![counted]);
        }
    }

    #[test]
    fn an_answer_nobody_waits_for_is_refused() {
        let runs = Arc::new(LiveRuns::default());
        let live = start(&runs, "a");
        start(&runs, "b");
        let refused = Err(NOT_WAITING.to_string());
        assert_eq!(runs.answer("a", decision("1", true)), refused);
        let mut open = live.ask(card("1")).unwrap();
        assert_eq!(runs.answer("a", decision("2", true)), refused);
        assert_eq!(runs.answer("b", decision("1", true)), refused);
        // Timed out: too late, and the run hears of nothing.
        assert!(open.give_up().is_none());
        assert_eq!(runs.answer("a", decision("1", true)), refused);
        assert!(open.give_up().is_none());
        // The run ended.
        drop(open);
        live.end();
        assert_eq!(runs.answer("a", decision("1", true)), refused);
    }

    /// The clock runs out just after the user answered: the page was told
    /// that the answer counts, so it does.
    #[test]
    fn an_answer_taken_before_the_wait_gives_up_still_counts() {
        let runs = Arc::new(LiveRuns::default());
        let live = start(&runs, "a");
        let mut open = live.ask(card("1")).unwrap();
        assert_eq!(runs.answer("a", decision("1", true)), Ok(()));
        assert!(open.give_up().expect("the answer counts").approved);
    }

    #[test]
    fn three_runs_keep_their_own_cards() {
        let runs = Arc::new(LiveRuns::default());
        let (a, b, c) = (start(&runs, "a"), start(&runs, "b"), start(&runs, "c"));
        // Asked in another order than started.
        let card_b = b.ask(card("for-b")).unwrap();
        let _card_a = a.ask(card("for-a")).unwrap();
        let mut card_c = c.ask(card("for-c")).unwrap();
        assert_eq!(
            shown(&runs),
            vec![
                waiting("a", "for-a"),
                waiting("b", "for-b"),
                waiting("c", "for-c")
            ]
        );
        assert_eq!(
            runs.snapshot().runs[1]
                .pending_approval
                .as_ref()
                .unwrap()
                .tool_input,
            serde_json::json!({ "command": "echo for-b" })
        );
        assert_eq!(
            runs.counts(),
            RunCounts {
                live: 3,
                waiting: 3
            }
        );
        assert_eq!(runs.first_waiting().as_deref(), Some("b"));

        runs.answer("c", decision("for-c", true)).unwrap();
        drop(card_b);
        assert!(card_c.give_up().unwrap().approved);
        assert_eq!(
            shown(&runs),
            vec![waiting("a", "for-a"), working("b"), working("c")]
        );
        assert_eq!(runs.first_waiting().as_deref(), Some("a"));

        a.end();
        assert_eq!(
            runs.counts(),
            RunCounts {
                live: 2,
                waiting: 0
            }
        );
        assert_eq!(runs.first_waiting(), None);
        assert_eq!(runs.cards_asked(), 3, "an answer takes nothing back");
    }

    /// A stopped run can outlive its Stop while a newer one is live on the
    /// same session id.
    #[tokio::test]
    async fn stop_ends_its_own_runs_wait_and_leaves_a_newer_run_alone() {
        let runs = Arc::new(LiveRuns::default());
        let cancel = Arc::new(AtomicBool::new(false));
        let old = runs.start(run("s"), cancel.clone());
        let mut old_card = old.ask(card("old")).unwrap();
        runs.stop(&cancel);
        assert!(old_card.answered().await.is_none(), "Stop never approves");
        assert!(old.ask(card("too late")).is_none());

        let newer = start(&runs, "s");
        let _newer_card = newer.ask(card("new")).unwrap();
        runs.stop(&cancel);
        drop(old_card);
        assert!(runs.answer("s", decision("old", true)).is_err());
        assert_eq!(
            shown(&runs),
            vec![
                ("s".to_string(), LiveRunState::Stopping, None),
                waiting("s", "new")
            ]
        );
        old.end();
        assert_eq!(runs.answer("s", decision("new", true)), Ok(()));
    }

    #[test]
    fn a_run_that_is_over_leaves_nothing_and_asks_nothing() {
        let runs = Arc::new(LiveRuns::default());
        let live = start(&runs, "a");
        let mut open = live.ask(card("1")).unwrap();
        live.end();
        assert_eq!(runs.counts(), RunCounts::default());
        assert!(live.ask(card("2")).is_none());
        assert!(open.give_up().is_none());
    }

    /// The page restores a lane by surface and mode.
    #[test]
    fn a_record_says_where_the_run_belongs() {
        let plan = AgentConfig {
            permission_mode: Some(PermissionMode::Plan),
            conversation_thread_id: Some("thread".to_string()),
            ..AgentConfig::default()
        };
        let work = AgentConfig::default();
        for (config, profile, surface, mode) in [
            (&work, AgentRunProfile::Workroom, "workroom", "work"),
            (&plan, AgentRunProfile::Workroom, "workroom", "plan"),
            (&work, AgentRunProfile::Code, "workroom", "code"),
            (
                &work,
                AgentRunProfile::GroundedResearch,
                "workroom",
                "grounded_research",
            ),
            (&work, AgentRunProfile::Workbench, "workbench", "workmate"),
            (&work, AgentRunProfile::Chat, "chat", "chat"),
        ] {
            let run = LiveRun::starting("s", "r", config, profile);
            assert_eq!((run.surface, run.mode), (surface, mode));
            assert_eq!(run.thread_id, config.conversation_thread_id);
        }
    }
}
