//! The slides reader's editing sessions: which working versions this
//! process forked, and a bounded undo/redo history for each.
//!
//! Host state on purpose. Undo restores exact bytes, and the only other
//! place to keep them is on disk as one `_vNN` per batch — the clutter a
//! working version exists to remove. The UI holds no bytes. So the host
//! keeps them, bounded: at most [`MAX_SESSIONS`] histories and
//! [`MAX_RETAINED_BYTES`] across them, dropping the least recently used
//! history first. Its undo then refuses and says so. While a history is
//! held, the reader renders the working version from it instead of
//! reopening the file.
//!
//! The working-version set is never populated from the wire, so no request
//! can claim a file it did not create. A restart forgets it, and the next
//! edit forks a fresh version, which is the safe direction to fail in.
//! GlassDocx and GlassPDF keep their own copies of this set and of
//! [`save_working_version`]; moving all three onto one helper is a
//! follow-up, not this module's job.

use super::shown::{stage, FileStamp};
use crate::glass_slides::{
    EditSessionError, EditSessionErrorCode, SlidesDocument, SlidesRevision, SlidesSession,
    SlidesSessionLimits,
};
use crate::storage::artifact_versions::{publish_artifact_with, ArtifactPublication};
use std::collections::HashMap;
use std::path::{Path, PathBuf};

const MIB: usize = 1024 * 1024;
/// Presentations whose undo history is held at once.
pub const MAX_SESSIONS: usize = 8;
/// Bytes every held history retains together: snapshots, their
/// descriptors, and the batches and receipts behind them.
pub const MAX_RETAINED_BYTES: usize = 512 * MIB;
/// Applied batches one presentation can undo.
pub const MAX_UNDO_BATCHES: usize = 32;
/// History one presentation retains before its oldest batch stops being
/// undoable. A deck near the 128 MiB source ceiling keeps one step.
pub const MAX_SESSION_HISTORY_BYTES: usize = 256 * MIB;

fn session_limits() -> SlidesSessionLimits {
    // The host reads no session events; one keeps the journal valid.
    SlidesSessionLimits::new(MAX_UNDO_BATCHES, MAX_SESSION_HISTORY_BYTES, 1)
}

/// Why undo or redo is unavailable for a working version whose history
/// this process no longer holds.
pub const HISTORY_RELEASED: &str = "Undo history for this presentation was released to bound memory. Earlier files are in Versions.";

struct WorkingVersion {
    /// `None` once evicted: the file is still this process's to save into,
    /// but it can no longer be undone.
    history: Option<SlidesSession>,
    last_used: u64,
}

pub struct WorkingSessions {
    versions: HashMap<PathBuf, WorkingVersion>,
    clock: u64,
    max_sessions: usize,
    max_retained_bytes: usize,
}

impl Default for WorkingSessions {
    fn default() -> Self {
        Self::new(MAX_SESSIONS, MAX_RETAINED_BYTES)
    }
}

impl WorkingSessions {
    pub fn new(max_sessions: usize, max_retained_bytes: usize) -> Self {
        Self {
            versions: HashMap::new(),
            clock: 0,
            max_sessions,
            max_retained_bytes,
        }
    }

    /// True for a file this process forked as a working version.
    pub fn is_forked(&self, path: &Path) -> bool {
        self.versions.contains_key(path)
    }

    /// A new session over `document`, the bytes a working version starts from.
    pub fn start(document: SlidesDocument) -> Result<SlidesSession, String> {
        SlidesSession::new(document, session_limits()).map_err(|error| error.to_string())
    }

    /// Record a version this process just forked, with its history.
    pub fn insert(&mut self, path: PathBuf, history: SlidesSession) {
        let last_used = self.tick();
        self.versions.insert(
            path,
            WorkingVersion {
                history: Some(history),
                last_used,
            },
        );
        self.bound();
    }

    /// The history of a forked version whose live revision is `bytes`. A
    /// history that no longer describes the file (another program saved
    /// over it, and the caller has reloaded) restarts from those bytes.
    pub fn resume(&mut self, path: &Path, bytes: &[u8]) -> Result<&mut SlidesSession, String> {
        let last_used = self.tick();
        let version = self
            .versions
            .get_mut(path)
            .ok_or("This file is not a working version this session saved")?;
        version.last_used = last_used;
        let current = SlidesRevision::of(bytes);
        let describes_file = version
            .history
            .as_ref()
            .and_then(|history| history.document().ok())
            .is_some_and(|document| document.revision() == &current);
        if !describes_file {
            let document =
                SlidesDocument::open(bytes.to_vec()).map_err(|error| error.to_string())?;
            version.history = Some(Self::start(document)?);
        }
        version
            .history
            .as_mut()
            .ok_or_else(|| HISTORY_RELEASED.to_string())
    }

    /// The history held for a forked version, or `None` once released.
    pub fn history(&mut self, path: &Path) -> Option<&mut SlidesSession> {
        let last_used = self.tick();
        let version = self.versions.get_mut(path)?;
        version.last_used = last_used;
        version.history.as_mut()
    }

    /// The document a forked version holds at `revision`, for reading
    /// without reopening its file. `None` once its history is released, or
    /// when the history is at another revision. Reading does not count as
    /// use for the eviction order.
    pub fn held(&self, path: &Path, revision: &SlidesRevision) -> Option<&SlidesDocument> {
        self.versions
            .get(path)?
            .history
            .as_ref()?
            .document()
            .ok()
            .filter(|document| document.revision() == revision)
    }

    /// Whether `path` can undo and redo now, after the budget is enforced.
    pub fn steps(&mut self, path: &Path) -> (bool, bool) {
        self.bound();
        self.versions
            .get(path)
            .and_then(|version| version.history.as_ref())
            .map_or((false, false), |history| {
                (history.can_undo(), history.can_redo())
            })
    }

    fn tick(&mut self) -> u64 {
        self.clock += 1;
        self.clock
    }

    /// Release least-recently-used histories until the held ones fit both
    /// bounds. The forked files stay working versions.
    fn bound(&mut self) {
        loop {
            let held: Vec<_> =
                self.versions
                    .iter()
                    .filter_map(|(path, version)| {
                        version.history.as_ref().map(|history| {
                            (path.clone(), version.last_used, history.retained_bytes())
                        })
                    })
                    .collect();
            let bytes: usize = held.iter().map(|(_, _, bytes)| bytes).sum();
            if held.len() <= self.max_sessions && bytes <= self.max_retained_bytes {
                return;
            }
            let Some((oldest, _, _)) = held.into_iter().min_by_key(|(_, used, _)| *used) else {
                return;
            };
            if let Some(version) = self.versions.get_mut(&oldest) {
                version.history = None;
            }
        }
    }
}

/// Replace a working version with new bytes — but only if the file still
/// holds exactly the bytes the change was composed against. This closes the
/// gap between that read and the write, so another program's save is never
/// silently overwritten. Returns the stamp of the file it wrote.
pub fn save_working_version(
    path: &Path,
    read: &[u8],
    bytes: &[u8],
) -> Result<Option<FileStamp>, String> {
    let on_disk = std::fs::read(path)
        .map_err(|error| format!("Could not re-read the presentation: {error}"))?;
    if on_disk != read {
        return Err(
            "The presentation changed on disk while this change was being saved; nothing was written. Reload it and retry"
                .into(),
        );
    }
    publish_artifact_with(path, ArtifactPublication::Replace, |staging| {
        stage(staging, bytes)
    })
    .map(|(_, stamp)| stamp)
    .map_err(|error| format!("Could not save the working version: {error}"))
}

/// An `EditSession` admission refusal carrying a host message verbatim.
pub fn refused(message: String) -> EditSessionError {
    EditSessionError::new(EditSessionErrorCode::EditRefused, message)
}
