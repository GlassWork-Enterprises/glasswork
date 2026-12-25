//! What the reader last read from disk, so that moving between slides does
//! not read, hash and reopen the presentation each time.
//!
//! Two bounded records, both apart from the undo histories in `sessions`:
//!
//! - Which revision a file hashed to, with the size and modified time it had
//!   then ([`FileStamp`]). While the file still has both, a READ (render,
//!   checks, layout check, PDF export, file status) takes that revision
//!   without hashing the file again. A write never does: apply, undo and
//!   redo read and hash the file every time.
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
/// coarsest file-system clock (2 s on FAT) is hashed every time.
const SETTLED: Duration = Duration::from_secs(2);

/// A file's size and modified time.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct FileStamp {
    len: u64,
    modified: SystemTime,
}

impl FileStamp {
    /// The stamp of the file at `path`, taken BEFORE its bytes are read.
    /// `None` when it cannot be read or the file is not [`SETTLED`]: such a
    /// file is never trusted by its stamp.
    pub fn settled(path: &Path) -> Option<Self> {
        let metadata = std::fs::metadata(path).ok()?;
        let modified = metadata.modified().ok()?;
        (modified.elapsed().ok()? >= SETTLED).then_some(Self {
            len: metadata.len(),
            modified,
        })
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

    /// The revision the file at `path` hashed to when it last had `stamp`,
    /// the stamp it has now.
    pub fn revision(&self, path: &Path, stamp: Option<FileStamp>) -> Option<&SlidesRevision> {
        let stamp = stamp?;
        self.checked
            .iter()
            .find(|checked| checked.path == path && checked.stamp == stamp)
            .map(|checked| &checked.revision)
    }

    /// Record that the bytes of `path`, read after it had `stamp`, hashed to
    /// `revision`. A document held for it at another revision is dropped.
    pub fn checked(&mut self, path: &Path, stamp: Option<FileStamp>, revision: &SlidesRevision) {
        self.hashed += 1;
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
