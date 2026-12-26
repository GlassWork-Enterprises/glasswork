//! One terminal's output on its way to the web view.
//!
//! The reader thread appends raw bytes, the sender thread joins them into
//! messages, and the view acknowledges each message once xterm.js has parsed
//! it. The reader waits while a view is `WINDOW_BYTES` behind, which slows the
//! shell instead of losing output. With no view attached nothing waits.
//!
//! `History` reads every byte, view or not. A view that attaches first gets a
//! snapshot of it as one message, and then the output that follows.

use super::history::History;
use parking_lot::{Condvar, Mutex};
use std::time::{Duration, Instant};
use tauri::ipc::{Channel, InvokeResponseBody};

/// The most one read takes.
pub const READ_BYTES: usize = 64 * 1024;
/// Bytes read for a view and not yet acknowledged by it, at most.
pub const WINDOW_BYTES: usize = 2 * 1024 * 1024;
/// The sender joins output until it holds this much...
const MESSAGE_BYTES: usize = 256 * 1024;
/// ...or this long has passed since it saw the first byte.
const JOIN_TIME: Duration = Duration::from_millis(4);

/// The web view's end of a terminal. The view chooses `id` before it asks to
/// attach, because output can arrive before that call returns.
#[derive(Clone)]
pub struct OutputView {
    pub id: String,
    pub channel: Channel<InvokeResponseBody>,
    pub cols: u16,
    pub rows: u16,
    /// How many lines scroll back.
    pub scrollback_lines: usize,
}

#[derive(Default)]
struct State {
    /// From the first attach until the output ends or the session closes.
    history: Option<History>,
    view: Option<OutputView>,
    pending: Vec<u8>,
    /// How much of `pending` is the snapshot, which goes out as one message.
    snapshot: usize,
    unacknowledged: usize,
    /// The reader has read its last byte.
    ended: bool,
    /// The session is closed: nothing is sent and nothing waits.
    closed: bool,
}

impl State {
    /// Forgets everything owed to the current view and installs the next one.
    /// Returns the old view so that it drops outside the lock.
    fn replace_view(&mut self, view: Option<OutputView>) -> Option<OutputView> {
        self.pending = Vec::new();
        self.snapshot = 0;
        self.unacknowledged = 0;
        std::mem::replace(&mut self.view, view)
    }

    fn is_current(&self, view_id: &str) -> bool {
        self.view.as_ref().is_some_and(|view| view.id == view_id)
    }

    fn room(&self) -> usize {
        if self.view.is_none() {
            return READ_BYTES;
        }
        WINDOW_BYTES
            .saturating_sub(self.pending.len() + self.unacknowledged)
            .min(READ_BYTES)
    }
}

#[derive(Default)]
pub struct OutputFlow {
    state: Mutex<State>,
    /// Signals the reader: there may be room again.
    room: Condvar,
    /// Signals the sender: bytes, the end, or a close.
    output: Condvar,
}

impl OutputFlow {
    /// Makes `view` the only view, once `resize_shell` has given the shell's
    /// terminal its size. Returns false when no more output will come.
    pub fn attach<E>(
        &self,
        view: OutputView,
        resize_shell: impl FnOnce() -> Result<(), E>,
    ) -> Result<bool, E> {
        let mut state = self.state.lock();
        if state.ended || state.closed {
            return Ok(false);
        }
        resize_shell()?;
        let (cols, rows, lines) = (view.cols, view.rows, view.scrollback_lines);
        let previous = state.replace_view(Some(view));
        let history = state
            .history
            .get_or_insert_with(|| History::new(cols, rows, lines));
        history.resize(cols, rows);
        history.keep(lines);
        state.pending = history.snapshot();
        state.snapshot = state.pending.len();
        drop(state);
        self.room.notify_one();
        self.output.notify_one();
        drop(previous);
        Ok(true)
    }

    /// Resizes the history with the shell's terminal, between two reads.
    pub fn resize<E>(
        &self,
        cols: u16,
        rows: u16,
        resize_shell: impl FnOnce() -> Result<(), E>,
    ) -> Result<(), E> {
        let mut state = self.state.lock();
        resize_shell()?;
        if let Some(history) = &mut state.history {
            history.resize(cols, rows);
        }
        Ok(())
    }

    /// Drops the view, unless another has replaced it.
    pub fn detach(&self, view_id: &str) {
        let mut state = self.state.lock();
        if !state.is_current(view_id) {
            return;
        }
        let previous = state.replace_view(None);
        drop(state);
        self.room.notify_one();
        drop(previous);
    }

    /// Frees `bytes` of the window, unless another view has replaced this one.
    pub fn acknowledge(&self, view_id: &str, bytes: usize) {
        let mut state = self.state.lock();
        if state.is_current(view_id) {
            state.unacknowledged = state.unacknowledged.saturating_sub(bytes);
            self.room.notify_one();
        }
    }

    pub fn close(&self) {
        let mut state = self.state.lock();
        state.closed = true;
        let previous = (state.replace_view(None), state.history.take());
        drop(state);
        self.room.notify_one();
        self.output.notify_one();
        drop(previous);
    }

    /// Tells the sender that no more bytes will come.
    pub fn end(&self) {
        let mut state = self.state.lock();
        state.ended = true;
        let history = state.history.take();
        drop(state);
        drop(history);
        self.output.notify_one();
    }

    /// True while a view holds the shell back.
    pub fn is_full(&self) -> bool {
        self.state.lock().room() == 0
    }

    /// Waits until the reader may read, and returns how much.
    pub fn wait_for_room(&self) -> usize {
        let mut state = self.state.lock();
        while state.room() == 0 {
            self.room.wait(&mut state);
        }
        state.room()
    }

    pub fn push(&self, bytes: &[u8]) {
        let mut state = self.state.lock();
        if let Some(history) = &mut state.history {
            history.feed(bytes);
        }
        if state.view.is_none() {
            return;
        }
        let was_empty = state.pending.is_empty();
        state.pending.extend_from_slice(bytes);
        // A wake per read would cost the sender a context switch per read.
        if was_empty || state.pending.len() >= MESSAGE_BYTES {
            self.output.notify_one();
        }
    }

    /// Sends until the output ends or the session closes.
    pub fn send_all(&self) {
        while let Some((view, message)) = self.next_message() {
            if let Err(error) = view.channel.send(InvokeResponseBody::Raw(message)) {
                // The web view is gone, so it will never acknowledge.
                tracing::warn!("Terminal view stopped receiving output: {error}");
                self.detach(&view.id);
            }
        }
    }

    fn next_message(&self) -> Option<(OutputView, Vec<u8>)> {
        let mut state = self.state.lock();
        loop {
            while state.pending.is_empty() {
                if state.ended || state.closed {
                    return None;
                }
                self.output.wait(&mut state);
            }
            let deadline = Instant::now() + JOIN_TIME;
            while state.snapshot == 0
                && state.pending.len() < MESSAGE_BYTES
                && !state.ended
                && !state.closed
            {
                if self.output.wait_until(&mut state, deadline).timed_out() {
                    break;
                }
            }
            // The view may have gone while the lock was released.
            let Some(view) = state.view.clone() else {
                continue;
            };
            let length = match std::mem::take(&mut state.snapshot) {
                0 => state.pending.len().min(MESSAGE_BYTES),
                snapshot => snapshot,
            };
            if length == 0 {
                continue;
            }
            let rest = state.pending.split_off(length);
            let message = std::mem::replace(&mut state.pending, rest);
            state.unacknowledged += length;
            return Some((view, message));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Arc;

    fn view(id: &str) -> OutputView {
        OutputView {
            id: id.to_string(),
            channel: Channel::new(|_| Ok(())),
            cols: 80,
            rows: 24,
            scrollback_lines: 100,
        }
    }

    fn attach(flow: &OutputFlow, view: OutputView) {
        assert_eq!(flow.attach(view, || Ok::<_, ()>(())), Ok(true));
    }

    fn next_text(flow: &OutputFlow) -> String {
        String::from_utf8(flow.next_message().unwrap().1).unwrap()
    }

    /// Pushes until the flow is full, sending as it goes.
    fn fill(flow: &OutputFlow) {
        while !flow.is_full() {
            flow.push(&vec![b'x'; flow.wait_for_room()]);
            while !flow.state.lock().pending.is_empty() {
                flow.next_message();
            }
        }
        assert_eq!(flow.state.lock().unacknowledged, WINDOW_BYTES);
    }

    #[test]
    fn only_the_current_view_frees_the_window() {
        let flow = OutputFlow::default();
        attach(&flow, view("old"));
        fill(&flow);
        attach(&flow, view("new"));
        assert!(!flow.is_full(), "a new view starts with an empty window");
        fill(&flow);

        flow.acknowledge("old", WINDOW_BYTES);
        flow.detach("old");
        assert!(flow.is_full());

        flow.acknowledge("new", 10);
        assert_eq!(flow.wait_for_room(), 10);
    }

    #[test]
    fn detach_and_close_wake_a_waiting_reader() {
        for release in [
            (|flow: &OutputFlow| flow.detach("a")) as fn(&OutputFlow),
            OutputFlow::close,
        ] {
            let flow = Arc::new(OutputFlow::default());
            attach(&flow, view("a"));
            fill(&flow);
            let waiting = flow.clone();
            let reader = std::thread::spawn(move || waiting.wait_for_room());
            std::thread::sleep(Duration::from_millis(50));
            assert!(!reader.is_finished());
            release(&flow);
            assert_eq!(
                crate::pty::join_within(reader, Duration::from_secs(20), "reader did not wake"),
                READ_BYTES
            );
        }
    }

    #[test]
    fn a_view_gets_what_it_missed_as_one_message_and_then_the_rest() {
        let flow = OutputFlow::default();
        attach(&flow, view("a"));
        flow.push(b"seen ");
        flow.detach("a");
        flow.push(b"missed");
        assert!(flow.state.lock().pending.is_empty());

        attach(&flow, view("b"));
        flow.push(b"after");
        assert!(next_text(&flow).contains("seen missed"));
        assert_eq!(next_text(&flow), "after");
    }

    #[test]
    fn a_view_that_takes_over_gets_unsent_output_once() {
        let flow = OutputFlow::default();
        attach(&flow, view("a"));
        flow.push(b"unsent");
        attach(&flow, view("b"));
        assert_eq!(next_text(&flow).matches("unsent").count(), 1);
        assert!(flow.state.lock().pending.is_empty());
    }

    #[test]
    fn a_failed_resize_leaves_the_old_view_attached() {
        let flow = OutputFlow::default();
        attach(&flow, view("a"));
        assert_eq!(
            flow.attach(view("b"), || Err("no terminal")),
            Err("no terminal")
        );
        assert!(flow.state.lock().is_current("a"));
    }

    #[test]
    fn the_history_goes_when_the_output_ends_or_the_session_closes() {
        for finish in [OutputFlow::end as fn(&OutputFlow), OutputFlow::close] {
            let flow = OutputFlow::default();
            attach(&flow, view("a"));
            finish(&flow);
            assert!(flow.state.lock().history.is_none());
            assert_eq!(flow.attach(view("b"), || Ok::<_, ()>(())), Ok(false));
        }
    }

    #[test]
    fn a_failed_send_detaches_the_view() {
        let flow = OutputFlow::default();
        let mut gone = view("gone");
        gone.channel = Channel::new(|_| Err(tauri::Error::WebviewNotFound));
        attach(&flow, gone);
        flow.push(b"lost");
        flow.end();
        flow.send_all();
        assert!(flow.state.lock().view.is_none());
    }
}
