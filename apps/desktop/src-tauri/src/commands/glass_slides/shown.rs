//! What the reader last read from disk, so that moving between slides does
//! not read, hash and reopen the presentation each time.
//!
//! Two bounded records, both apart from the undo histories in `sessions`:
//!
//! - Which revision a file hashed to, with the size and modified time it had
//!   then ([`FileStamp`]). While the file still has both, a READ (render,
//!   checks, layout check, PDF export, file status) takes that revision
//!   without hashing the file again. The working version apply, undo or
//!   redo just wrote is recorded as it is written ([`stage`]), so the reads
//!   that follow trust it at once. A write never trusts a stamp: apply, undo
//!   and redo read and hash the file every time.
//! - The documents opened from the files most recently shown: at most
//!   [`MAX_SHOWN`] of them and [`MAX_SHOWN_BYTES`] of source bytes together,
//!   dropping the least recently used first.
//!
//! Nothing here comes from the wire, and a restart forgets it all.

use crate::glass_slides::{SlidesDocument, SlidesRevision};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, SystemTime};

const MIB: usize = 1024 * 1024;
/// Documents held at once.
pub const MAX_SHOWN: usize = 2;
/// Source bytes the held documents have together.
pub const MAX_SHOWN_BYTES: usize = 256 * MIB;
/// Files whose last hash is remembered.
const MAX_CHECKED: usize = 16;
/// How long a file must have been left alone before its size and modified
/// time stand for its content. A save in the same clock tick as the read
/// would leave both unchanged, so a file modified more recently than the
/// coarsest file-system clock (2 s on FAT) is hashed every time, unless it
/// is still the one this process wrote ([`FileStamp::written`]).
const SETTLED: Duration = Duration::from_secs(2);

/// A file's size and modified time.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct FileStamp {
    len: u64,
    modified: SystemTime,
}

impl FileStamp {
    fn of(path: &Path) -> Option<Self> {
        let metadata = std::fs::metadata(path).ok()?;
        Some(Self {
            len: metadata.len(),
            modified: metadata.modified().ok()?,
        })
    }

    /// The stamp of a file this process has written but not yet published.
    /// Moving it into place keeps both values, and nobody else can have
    /// saved over it yet, so no other program's save is ever taken for ours.
    /// `None` for a time in whole seconds: that clock may be too coarse to
    /// tell a save that follows from this one.
    fn written(staging: &Path) -> Option<Self> {
        let stamp = Self::of(staging)?;
        let since_epoch = stamp.modified.duration_since(SystemTime::UNIX_EPOCH).ok()?;
        (since_epoch.subsec_nanos() != 0).then_some(stamp)
    }
}

/// Write `bytes` to the staging file of a publication and stamp it, for
/// [`ShownDecks::wrote`] once it is published.
pub fn stage(staging: &Path, bytes: &[u8]) -> Result<Option<FileStamp>, String> {
    std::fs::write(staging, bytes).map_err(|error| error.to_string())?;
    Ok(FileStamp::written(staging))
}

/// A file's stamp as a read finds it, taken BEFORE its bytes are read.
#[derive(Debug, Clone, Copy)]
pub struct Seen {
    stamp: FileStamp,
    /// Whether the file had been left alone for [`SETTLED`] by then.
    settled: bool,
}

impl Seen {
    /// `None` when the file cannot be read: it is never trusted then.
    pub fn at(path: &Path) -> Option<Self> {
        let stamp = FileStamp::of(path)?;
        let settled = stamp.modified.elapsed().is_ok_and(|age| age >= SETTLED);
        Some(Self { stamp, settled })
    }
}

struct Checked {
    path: PathBuf,
    stamp: FileStamp,
    revision: SlidesRevision,
}

struct Shown {
    path: PathBuf,
    document: Arc<SlidesDocument>,
}

pub struct ShownDecks {
    /// Least recently used first, as `documents` is.
    checked: Vec<Checked>,
    documents: Vec<Shown>,
    max_documents: usize,
    max_bytes: usize,
    /// Files hashed and documents opened for reading so far: what the tests
    /// count to prove a slide change does neither.
    hashed: usize,
    opened: usize,
}

impl Default for ShownDecks {
    fn default() -> Self {
        Self::new(MAX_SHOWN, MAX_SHOWN_BYTES)
    }
}

impl ShownDecks {
    pub fn new(max_documents: usize, max_bytes: usize) -> Self {
        Self {
            checked: Vec::new(),
            documents: Vec::new(),
            max_documents,
            max_bytes,
            hashed: 0,
            opened: 0,
        }
    }

    /// The revision recorded for the file at `path` under the stamp it has
    /// now.
    pub fn revision(&self, path: &Path, seen: Option<Seen>) -> Option<&SlidesRevision> {
        let stamp = seen?.stamp;
        self.checked
            .iter()
            .find(|checked| checked.path == path && checked.stamp == stamp)
            .map(|checked| &checked.revision)
    }

    /// Record that the bytes of `path`, read after it was `seen`, hashed to
    /// `revision`. A file that is not settled is not trusted by its stamp,
    /// unless this confirms the revision already recorded under it: the
    /// reader opens a working version right after it was written.
    pub fn checked(&mut self, path: &Path, seen: Option<Seen>, revision: &SlidesRevision) {
        self.hashed += 1;
        let confirmed = self.revision(path, seen) == Some(revision);
        let trusted = seen.filter(|seen| seen.settled || confirmed);
        self.record(path, trusted.map(|seen| seen.stamp), revision);
    }

    /// Record that this process published `revision` at `path`, stamped by
    /// [`stage`].
    pub fn wrote(&mut self, path: &Path, stamp: Option<FileStamp>, revision: &SlidesRevision) {
        self.record(path, stamp, revision);
    }

    /// Replace what is known of `path`. A document held for it at another
    /// revision is dropped.
    fn record(&mut self, path: &Path, stamp: Option<FileStamp>, revision: &SlidesRevision) {
        self.checked.retain(|checked| checked.path != path);
        self.documents
            .retain(|shown| shown.path != path || shown.document.revision() == revision);
        let Some(stamp) = stamp else { return };
        self.checked.push(Checked {
            path: path.to_path_buf(),
            stamp,
            revision: revision.clone(),
        });
        if self.checked.len() > MAX_CHECKED {
            self.checked.remove(0);
        }
    }

    /// The document held for `path` at `revision`, now the most recently used.
    pub fn document(
        &mut self,
        path: &Path,
        revision: &SlidesRevision,
    ) -> Option<Arc<SlidesDocument>> {
        let index = self
            .documents
            .iter()
            .position(|shown| shown.path == path && shown.document.revision() == revision)?;
        let shown = self.documents.remove(index);
        let document = shown.document.clone();
        self.documents.push(shown);
        Some(document)
    }

    /// Hold `document`, just opened from the file at `path`, in place of any
    /// other held for that path, then release the least recently used until
    /// both bounds hold. A document over the byte bound alone is not kept.
    pub fn hold(&mut self, path: &Path, document: SlidesDocument) -> Arc<SlidesDocument> {
        self.opened += 1;
        let document = Arc::new(document);
        self.documents.retain(|shown| shown.path != path);
        self.documents.push(Shown {
            path: path.to_path_buf(),
            document: document.clone(),
        });
        while self.documents.len() > self.max_documents || self.held_bytes() > self.max_bytes {
            self.documents.remove(0);
        }
        document
    }

    /// Let go of the document held for `path`: a working version whose
    /// history holds one.
    pub fn release(&mut self, path: &Path) {
        self.documents.retain(|shown| shown.path != path);
    }

    /// Source bytes of every held document.
    pub fn held_bytes(&self) -> usize {
        self.documents
            .iter()
            .map(|shown| shown.document.source_bytes().len())
            .sum()
    }

    /// (files hashed, documents opened) for reading so far.
    #[cfg(test)]
    pub fn counts(&self) -> (usize, usize) {
        (self.hashed, self.opened)
    }

    #[cfg(test)]
    pub fn held(&self) -> Vec<&Path> {
        self.documents
            .iter()
            .map(|shown| shown.path.as_path())
            .collect()
    }
}
