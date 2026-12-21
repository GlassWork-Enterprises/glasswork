//! Undo and redo for a DOCX working version: the exact bytes of every save
//! this process wrote into it, starting with the document it was forked
//! from. Undo writes an earlier save's bytes back, byte for byte, so it
//! needs no operation of its own and cannot drift from what was saved.
//!
//! Held in memory only: a restart forgets it, as it forgets which versions
//! this process forked, and the next edit forks a fresh version.

use crate::glass_docx::DocxRevision;
use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering};

/// How far back undo reaches in one working version: its newest saves.
pub(crate) const MAX_SAVES: usize = 100;
/// The file bytes every working version's saves may hold together, in this
/// process. Trimming drops the least recently used version's oldest saves
/// first and never a version's current save, so the total passes this
/// bound only by current saves (one per working version: the file's own
/// size). It counts file bytes retained here, not process memory.
pub(crate) const MAX_BYTES: usize = 64 * 1024 * 1024;

/// One counter for the process: save ids and use stamps. No two saves
/// anywhere share an id, so an id from another version's history is never
/// found in this one.
static CLOCK: AtomicU64 = AtomicU64::new(1);

fn tick() -> u64 {
    CLOCK.fetch_add(1, Ordering::Relaxed)
}

pub(crate) struct Save {
    /// Names this save by its place in the history, never by its content:
    /// the core writes identical bytes when typing is taken back, so two
    /// saves of one history can share a hash.
    pub(crate) id: u64,
    pub(crate) bytes: Vec<u8>,
    pub(crate) revision: DocxRevision,
}

impl Save {
    fn new(bytes: Vec<u8>) -> Self {
        let revision = DocxRevision::of(&bytes);
        Self {
            id: tick(),
            bytes,
            revision,
        }
    }
}

/// One working version's saves, oldest first, and which one the file holds.
pub(crate) struct WorkingHistory {
    saves: Vec<Save>,
    /// Index of the save the file holds now; later ones are redo.
    at: usize,
    /// When this history was last saved into, undone or redone: the least
    /// recently used one is trimmed first.
    used: u64,
}

impl WorkingHistory {
    /// A fork: the document it was forked from, then the first save.
    pub(crate) fn forked(source: Vec<u8>, first: Vec<u8>) -> Self {
        let mut history = Self {
            saves: vec![Save::new(source), Save::new(first)],
            at: 1,
            used: tick(),
        };
        history.trim();
        history
    }

    /// A save into the working version, which forgets redo. `read` is what
    /// the edit was applied to: when it is not the save the history holds
    /// now (another program saved over the file and the reader reloaded
    /// it), it is kept as its own step, so undo comes back to it rather than
    /// past it.
    pub(crate) fn record(&mut self, read: &[u8], written: Vec<u8>) {
        self.adopt(read);
        self.push(written);
    }

    /// The file holds `bytes`: when that is not the save the history holds
    /// now, another program wrote it, and it becomes the newest save.
    pub(crate) fn adopt(&mut self, bytes: &[u8]) {
        self.used = tick();
        if self.current().bytes != bytes {
            self.push(bytes.to_vec());
        }
    }

    fn push(&mut self, bytes: Vec<u8>) {
        self.saves.truncate(self.at + 1);
        self.saves.push(Save::new(bytes));
        self.at = self.saves.len() - 1;
        self.trim();
    }

    /// The save the working version should hold on disk now.
    pub(crate) fn current(&self) -> &Save {
        &self.saves[self.at]
    }

    /// The id of the save the history holds now, when the file read as
    /// `content_hash` is that save: the save a page drawn from it is bound
    /// to. `None` for anything else (another program's save not yet
    /// adopted), which no undo can name.
    pub(crate) fn holding(&self, content_hash: &str) -> Option<u64> {
        let current = self.current();
        (current.revision.content_hash == content_hash).then_some(current.id)
    }

    pub(crate) fn can_undo(&self) -> bool {
        self.at > 0
    }

    pub(crate) fn can_redo(&self) -> bool {
        self.at + 1 < self.saves.len()
    }

    /// The save an undo restores: the one before now or, when `before`
    /// names a save by id, the one before THAT save, so every save after it
    /// becomes redo. Nothing moves until [`Self::move_to`].
    pub(crate) fn undo_target(&self, before: Option<u64>) -> Result<usize, String> {
        let from = match before {
            None => self.at,
            Some(id) => self.saves[..=self.at]
                .iter()
                .position(|save| save.id == id)
                .ok_or(
                    "the save to undo past is no longer in this document's undo history; \
                     use Versions to go back further",
                )?,
        };
        from.checked_sub(1)
            .ok_or_else(|| "there is nothing further to undo in this editing session".to_string())
    }

    /// The save a redo restores: the one after now.
    pub(crate) fn redo_target(&self) -> Result<usize, String> {
        if self.can_redo() {
            Ok(self.at + 1)
        } else {
            Err("there is nothing to redo".to_string())
        }
    }

    pub(crate) fn save(&self, index: usize) -> &Save {
        &self.saves[index]
    }

    /// The file now holds save `index`.
    pub(crate) fn move_to(&mut self, index: usize) {
        self.used = tick();
        self.at = index.min(self.saves.len() - 1);
    }

    fn retained(&self) -> usize {
        self.saves.iter().map(|save| save.bytes.len()).sum()
    }

    /// Drop the oldest saves beyond [`MAX_SAVES`]; the one the file holds
    /// stays.
    fn trim(&mut self) {
        let drop = (self.saves.len().saturating_sub(MAX_SAVES)).min(self.at);
        self.saves.drain(..drop);
        self.at -= drop;
    }

    /// Drop one save that is not the one the file holds: the oldest, or
    /// with none before now, the farthest redo. The bytes freed; 0 when
    /// only the current save is left.
    fn drop_one(&mut self) -> usize {
        if self.at > 0 {
            self.at -= 1;
            self.saves.remove(0).bytes.len()
        } else if self.saves.len() > 1 {
            self.saves.pop().map_or(0, |save| save.bytes.len())
        } else {
            0
        }
    }
}

/// Bound every working version's saves together by [`MAX_BYTES`]: the
/// least recently used history gives up a save first. Run after anything
/// that adds a save.
pub(crate) fn trim_all(histories: &mut HashMap<PathBuf, WorkingHistory>) {
    let mut total: usize = histories.values().map(WorkingHistory::retained).sum();
    while total > MAX_BYTES {
        let Some(history) = histories
            .values_mut()
            .filter(|history| history.saves.len() > 1)
            .min_by_key(|history| history.used)
        else {
            break;
        };
        total -= history.drop_one();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn undo_and_redo_walk_the_saves_and_a_save_forgets_redo() {
        let mut history = WorkingHistory::forked(b"source".to_vec(), b"one".to_vec());
        history.record(b"one", b"two".to_vec());
        assert_eq!(history.current().bytes, b"two");
        assert!(!history.can_redo());

        let target = history.undo_target(None).unwrap();
        assert_eq!(history.save(target).bytes, b"one");
        history.move_to(target);
        let target = history.undo_target(None).unwrap();
        assert_eq!(history.save(target).bytes, b"source");
        history.move_to(target);
        assert!(!history.can_undo());
        assert!(history
            .undo_target(None)
            .unwrap_err()
            .contains("nothing further to undo"));

        let target = history.redo_target().unwrap();
        assert_eq!(history.save(target).bytes, b"one");
        history.move_to(target);
        assert!(history.can_redo());
        // A new save from here drops "two" for good.
        history.record(b"one", b"three".to_vec());
        assert!(!history.can_redo());
        assert!(history.redo_target().is_err());
        let target = history.undo_target(None).unwrap();
        assert_eq!(history.save(target).bytes, b"one");
    }

    /// Typing the browser undid was saved too: undoing past the save the
    /// page was drawn from skips every save after it in one step, and redo
    /// brings them back in order.
    #[test]
    fn undo_before_a_save_skips_every_save_after_it() {
        let mut history = WorkingHistory::forked(b"source".to_vec(), b"drawn".to_vec());
        let drawn = history.holding(&DocxRevision::of(b"drawn").content_hash);
        assert_eq!(drawn, Some(history.current().id));
        history.record(b"drawn", b"typed".to_vec());
        history.record(b"typed", b"untyped".to_vec());

        let target = history.undo_target(drawn).unwrap();
        assert_eq!(history.save(target).bytes, b"source");
        history.move_to(target);
        for expected in [&b"drawn"[..], b"typed", b"untyped"] {
            let target = history.redo_target().unwrap();
            assert_eq!(history.save(target).bytes, expected);
            history.move_to(target);
        }
        let elsewhere = WorkingHistory::forked(b"source".to_vec(), b"drawn".to_vec());
        assert!(history
            .undo_target(Some(elsewhere.current().id))
            .unwrap_err()
            .contains("no longer in this document's undo history"));
        assert!(history.undo_target(Some(history.save(0).id)).is_err());
        assert_eq!(
            history.holding(&DocxRevision::of(b"drawn").content_hash),
            None
        );
    }

    /// The core writes the same bytes again when typing is taken back, so
    /// the save the page was drawn from is found by its id: by content, the
    /// newest save with those bytes is the one AFTER the typing, and undo
    /// before it would bring the typing back.
    #[test]
    fn undo_before_a_save_whose_bytes_come_back_later_skips_the_typing() {
        let mut history = WorkingHistory::forked(b"source".to_vec(), b"drawn".to_vec());
        let drawn = history.current().id;
        history.record(b"drawn", b"typed".to_vec());
        history.record(b"typed", b"drawn".to_vec());
        assert_eq!(
            history.save(1).revision.content_hash,
            history.current().revision.content_hash
        );
        assert_ne!(history.current().id, drawn);

        let target = history.undo_target(Some(drawn)).unwrap();
        assert_eq!(history.save(target).bytes, b"source");
    }

    /// Another program's save that the reader reloaded and then edited is
    /// a step of its own: undo returns to it, not past it.
    #[test]
    fn an_edit_on_top_of_an_outside_save_keeps_that_save() {
        let mut history = WorkingHistory::forked(b"source".to_vec(), b"ours".to_vec());
        history.record(b"theirs", b"ours again".to_vec());
        let target = history.undo_target(None).unwrap();
        assert_eq!(history.save(target).bytes, b"theirs");
        history.move_to(target);
        let target = history.undo_target(None).unwrap();
        assert_eq!(history.save(target).bytes, b"ours");
    }

    #[test]
    fn a_history_keeps_its_newest_saves_and_never_the_current_one_goes() {
        let mut history = WorkingHistory::forked(b"0".to_vec(), b"1".to_vec());
        for index in 2..=MAX_SAVES + 20 {
            let read = (index - 1).to_string().into_bytes();
            history.record(&read, index.to_string().into_bytes());
        }
        let mut steps = 0;
        while let Ok(target) = history.undo_target(None) {
            history.move_to(target);
            steps += 1;
        }
        assert_eq!(steps, MAX_SAVES - 1);
        assert_eq!(history.current().bytes, b"21");
    }

    /// The byte bound covers every working version together: the one used
    /// least recently gives up its oldest saves first, then its redo, and
    /// no version ever loses the save its file holds.
    #[test]
    fn the_byte_bound_spans_every_working_version() {
        let big = |fill: u8| vec![fill; MAX_BYTES / 4 + 1];
        let mut histories = HashMap::new();
        histories.insert(PathBuf::from("a"), WorkingHistory::forked(big(0), big(1)));
        trim_all(&mut histories);
        histories.insert(PathBuf::from("b"), WorkingHistory::forked(big(2), big(3)));
        // Four saves pass the bound: "a", used least recently, drops its
        // oldest and keeps its current save.
        trim_all(&mut histories);
        let a = &histories[&PathBuf::from("a")];
        assert!(!a.can_undo());
        assert_eq!(a.current().bytes, big(1));
        assert!(histories[&PathBuf::from("b")].can_undo());

        // "a" saved into and undone, then "b" saved into: five saves.
        // "a" is still the least recently used and, with nothing before its
        // current save, gives up its redo first; still over, "b" gives up
        // its oldest, and keeps one undo.
        let a = histories.get_mut(&PathBuf::from("a")).unwrap();
        a.record(&big(1), big(4));
        a.move_to(0);
        assert!(a.can_redo());
        let b = histories.get_mut(&PathBuf::from("b")).unwrap();
        b.record(&big(3), big(5));
        trim_all(&mut histories);
        let a = &histories[&PathBuf::from("a")];
        assert!(!a.can_redo());
        assert_eq!(a.current().bytes, big(1));
        let b = &histories[&PathBuf::from("b")];
        assert_eq!(b.undo_target(None).unwrap(), 0);
        assert_eq!(b.save(0).bytes, big(3));
        assert_eq!(b.current().bytes, big(5));

        // A save alone over the bound is kept: it is what the file holds.
        let mut histories = HashMap::new();
        histories.insert(
            PathBuf::from("c"),
            WorkingHistory::forked(big(0), vec![9; MAX_BYTES + 1]),
        );
        trim_all(&mut histories);
        let c = histories.get_mut(&PathBuf::from("c")).unwrap();
        assert_eq!(c.current().bytes.len(), MAX_BYTES + 1);
        assert!(!c.can_undo());
        c.move_to(5);
        assert_eq!(c.current().bytes.len(), MAX_BYTES + 1);
    }
}
