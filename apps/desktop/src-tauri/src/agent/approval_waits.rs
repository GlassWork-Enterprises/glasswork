//! Which runs wait for the user's approval, and the clock each wait runs on.
//!
//! With the window hidden nobody can see a card, so no time is counted
//! against it: the clock stops, and starts again in full when the window
//! shows. A stopped clock only waits longer. Nothing here answers a card.

use parking_lot::Mutex;
use std::collections::BTreeSet;
use std::sync::Arc;
use std::time::Duration;
use tokio::sync::watch;

pub struct ApprovalWaits {
    window_hidden: watch::Sender<bool>,
    cards: Mutex<Cards>,
}

#[derive(Default)]
struct Cards {
    /// Unanswered cards as (number, session id), oldest first.
    open: Vec<(u64, String)>,
    /// Cards ever asked. Only grows.
    asked: u64,
}

/// One unanswered card. Dropping it, on whichever way the wait ends, takes
/// the card off the count.
pub struct ApprovalWait {
    waits: Arc<ApprovalWaits>,
    number: u64,
}

impl Drop for ApprovalWait {
    fn drop(&mut self) {
        self.waits
            .cards
            .lock()
            .open
            .retain(|(number, _)| *number != self.number);
    }
}

impl Default for ApprovalWaits {
    fn default() -> Self {
        Self {
            window_hidden: watch::channel(false).0,
            cards: Mutex::default(),
        }
    }
}

impl ApprovalWaits {
    pub fn begin(self: &Arc<Self>, session_id: &str) -> ApprovalWait {
        let mut cards = self.cards.lock();
        cards.asked += 1;
        let number = cards.asked;
        cards.open.push((number, session_id.to_string()));
        ApprovalWait {
            waits: self.clone(),
            number,
        }
    }

    /// Runs, not cards: a run counts once.
    pub fn waiting_runs(&self) -> usize {
        let cards = self.cards.lock();
        let sessions: BTreeSet<&str> = cards.open.iter().map(|(_, id)| id.as_str()).collect();
        sessions.len()
    }

    /// The session whose card has waited longest.
    pub fn first_waiting(&self) -> Option<String> {
        self.cards.lock().open.first().map(|(_, id)| id.clone())
    }

    pub fn cards_asked(&self) -> u64 {
        self.cards.lock().asked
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_run_counts_once_until_its_last_card_is_gone() {
        let waits = Arc::new(ApprovalWaits::default());
        assert_eq!(waits.first_waiting(), None);
        let first = waits.begin("a");
        let second = waits.begin("a");
        let other = waits.begin("b");
        assert_eq!(waits.waiting_runs(), 2);
        assert_eq!(waits.first_waiting().as_deref(), Some("a"));
        drop(first);
        assert_eq!(waits.waiting_runs(), 2);
        drop(second);
        assert_eq!(waits.waiting_runs(), 1);
        assert_eq!(waits.first_waiting().as_deref(), Some("b"));
        drop(other);
        assert_eq!(waits.waiting_runs(), 0);
        assert_eq!(waits.cards_asked(), 3, "an answer takes nothing back");
    }
}
