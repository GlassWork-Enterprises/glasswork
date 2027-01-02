//! Host-side registry of the PDF reader's open handles.
//!
//! The reader used to name a document by path on every call, which meant
//! reopening it through PDFium for every page, thumbnail and search. The
//! obvious fix — hold a `glass_pdf::PdfDocument` per open reader — is a
//! memory decision before it is a speed one, and the measurements say so:
//! reopening a 48 MB scan is not what a page costs (the render is; a 1696 px
//! scan page takes the same order of time held or reopened, see
//! `isolated_large_scan_open_and_render`), while a live PDFium document
//! retains its file several times over: an owned handle keeps two copies of
//! the bytes (`PdfDocument` keeps a source copy because PDFium takes the
//! vector it is given) and PDFium's page and image cache grows on top as
//! pages are touched — 2.9–3.0x the file after the open and the same after
//! thumbnails, full-resolution renders and page content, measured in-tree
//! on the shipped dylib (`isolated_resident_retention_through_a_full_pass`,
//! which is also where the number's noise floor is explained). So this
//! registry's job is not speed. It is:
//!
//! * identity — a `pdf_id` names exactly one `(path, revision)` and never
//!   advances; a new revision is a new open and a new id;
//! * staleness safety — every call is stat-checked and nothing is served
//!   under a changed file;
//! * a hard, explicit memory ceiling — bytes are pinned only for files at or
//!   under [`RESIDENT_FILE_LIMIT_BYTES`], each accounted at
//!   [`RESIDENT_COST_MULTIPLIER`] times its size, under
//!   [`RESIDENT_BUDGET_BYTES`] in total, with idle least-recently-used
//!   eviction. Anything larger holds nothing but a ~300 B binding and reads
//!   through the path adapters exactly as before.
//!
//! A document opened with the reader's password is the exception to the
//! eviction, not to the budget. GlassWork keeps no password (the pinned
//! `PdfDocument` holds the one copy, for its own writes), so a path read
//! could never open it again: it is *unlocked* and lives only as a
//! resident. So it must fit the resident limit (a larger one is refused
//! before anyone is asked for a password), budget eviction never takes it,
//! and it is admitted only when every unlocked resident together, itself
//! included, stays within the budget. To make that room, admission releases
//! the least recently used idle unlocked residents; a reader still showing
//! one hears [`PdfHandleError::PasswordReleased`] on its next call and asks
//! its user again, saying why. Nothing unlocked is dropped silently.
//!
//! Two costs are accepted on purpose and worth knowing about:
//!
//! * A touch that leaves the bytes unchanged (same content, new mtime) is
//!   reported as `Changed`, the reader reloads, and the new id carries the
//!   same content hash. The frontend caches key on that hash, so the false
//!   positive costs one open and no re-rasterization. Hashing on the hot
//!   path to avoid it would cost more than it saves.
//! * Two readers on the same small file hold two residents. They stay under
//!   the budget together (two 8 MiB files account for 80 MiB); a
//!   `(canonical path, hash)` dedupe is the obvious refinement if it shows up.
//!
//! Locking: the registry mutex is a leaf held only for map reads and
//! writes. The PDFium guard is never taken while it is held, and every
//! `Arc<PdfDocument>` this module lets go of — closed or evicted — is
//! collected under the lock and dropped after it, because
//! `PdfDocument::drop` takes the guard.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Instant;

use once_cell::sync::Lazy;
use parking_lot::Mutex;
use serde::Serialize;

use crate::glass_pdf::{
    self, PdfAnchor, PdfDescriptor, PdfDocument, PdfError, PdfErrorKind, PdfFileRevision,
    PdfFormat, PdfHostCapabilities, PdfLimits, PdfPageContent, PdfPassword, PdfResolvedAnchor,
    PdfSearchHit,
};

/// Files at or under this size are pinned in memory for the life of the
/// reader. 8 MiB covers every statement, filing and memo in the user's
/// working corpus (largest 2.66 MB, measured 2026-09-07) and keeps the
/// worst single resident at 40 MiB accounted. Scans run 20–200 MB and are
/// excluded on purpose: holding one would cost ~225 MB after a scroll.
pub(crate) const RESIDENT_FILE_LIMIT_BYTES: u64 = 8 << 20;

/// What one resident is charged, as a multiple of its file size: the
/// handle's source copy (1x), PDFium's owned copy (1x), and what PDFium
/// keeps of the parse on top. Measured in-tree against the shipped dylib
/// (`isolated_resident_retention_through_a_full_pass`, 17-page 47.8 MiB
/// JPEG scan, settled footprint, debug build, five consecutive runs on
/// 2026-09-07): 2.89–3.01x after the open, 2.89–3.03x after thumbnails,
/// 2.89–3.03x after a full-resolution pass with page content, +0.01x left
/// after close. An earlier version of the gate read the unsettled
/// footprint on a 5.6 MiB file and got 1.55x–8.21x for the same pass —
/// the kernel's reclaim lag on freed render buffers, not retention — which
/// is why the constant is cited from the large-file number. 5x leaves 1.65x
/// of headroom over the measurement; the gate fails if a pass crosses it.
pub(crate) const RESIDENT_COST_MULTIPLIER: u64 = 5;

/// Ceiling on the accounted cost of every resident together, whatever the
/// number of open readers. 128 MiB is three 8 MiB files, or the whole
/// 12-file, 5.1 MB working corpus with room to spare, on an 8 GB laptop.
pub(crate) const RESIDENT_BUDGET_BYTES: u64 = 128 << 20;

/// Leak guard for bindings whose reader never ran its cleanup (a crash, a
/// hot reload). A binding is ~300 B, so 64 bounds the leak at ~20 KB; the
/// evicted id costs the reader one automatic reload.
pub(crate) const MAX_BINDINGS: usize = 64;

/// Compile-time pin of the vendored `unsafe impl Send/Sync` for
/// pdfium-render's document (`packages/glasspdf/vendor/pdfium-render/src/pdf/document.rs`),
/// which sharing an `Arc<PdfDocument>` between command threads relies on.
const _: () = {
    const fn assert_send_sync<T: Send + Sync>() {}
    assert_send_sync::<PdfDocument>();
};

/// Why a handle call did not produce a result. Serialized with a `kind`
/// tag so the reader can map each one to its own recovery: `changed` and
/// `missing` to the existing banners, `unknown_handle` to one automatic
/// reload, the three password kinds to its password prompt, `failed` to the
/// message. The reader keeps each unit variant's message verbatim
/// (`HANDLE_ERROR_MESSAGES`, locked by `pdf_handle_error_kinds_agree_across_the_boundary`).
#[derive(Debug, Clone, Serialize, thiserror::Error)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub(crate) enum PdfHandleError {
    #[error("The document handle is no longer open. Reload the document.")]
    UnknownHandle,
    #[error("The source file changed outside GlassWork. Reload to view the external version.")]
    Changed,
    #[error("The source file was moved or deleted outside GlassWork.")]
    Missing,
    /// The file is encrypted with a user password and was opened without
    /// one: the reader asks its user and opens again with the answer.
    #[error("This PDF is protected by a password. Enter it to open the document.")]
    PasswordRequired,
    /// The password opens the file neither as its user nor as its owner.
    #[error("Incorrect password.")]
    PasswordIncorrect,
    /// A call on an unlocked handle whose document GlassWork no longer
    /// holds: admission released it for another unlocked document, or the
    /// file went missing. No password was kept, so only the user can bring
    /// it back.
    #[error("GlassWork released this password-protected PDF from memory and keeps no password. Enter the password to reopen it.")]
    PasswordReleased,
    #[error("{message}")]
    Failed {
        message: String,
        /// The GlassPDF kind when the core refused, `None` for a host
        /// failure (a file read, a worker). Host-side only: the reader's
        /// wire shape is unchanged and still maps `failed` to its message.
        #[serde(skip)]
        cause: Option<PdfErrorKind>,
    },
}

impl PdfHandleError {
    /// A failure of the host's own, such as a file read. Takes a `String`,
    /// not `impl Into<String>`, so a core `PdfError` cannot slip in through
    /// its `String` conversion and lose its kind: that goes through `From`.
    pub(crate) fn failed(message: String) -> Self {
        Self::Failed {
            message,
            cause: None,
        }
    }
}

impl From<PdfError> for PdfHandleError {
    fn from(error: PdfError) -> Self {
        match error.kind {
            PdfErrorKind::PasswordRequired => Self::PasswordRequired,
            PdfErrorKind::PasswordIncorrect => Self::PasswordIncorrect,
            kind => Self::Failed {
                message: error.message,
                cause: Some(kind),
            },
        }
    }
}

struct PdfBinding {
    path: PathBuf,
    revision: PdfFileRevision,
    resident: Option<Arc<PdfDocument>>,
    /// Opened with a password GlassWork did not keep: the resident is the
    /// only way to read the document, so budget eviction never takes it and
    /// a call after it is gone answers `PasswordReleased`, never a path read.
    unlocked: bool,
    last_used: Instant,
    /// Set once a stat check found the file changed; every later call on
    /// this id answers `Changed` without touching the disk again.
    stale: bool,
}

/// What `resolve` hands a command that reads the file itself (edits, the
/// form listing) rather than through the registry's own calls.
pub(crate) struct PdfHandleTarget {
    pub(crate) path: PathBuf,
    pub(crate) revision: PdfFileRevision,
    /// The pinned document of an unlocked handle: the only way to open it
    /// again, since GlassWork kept no password. `None` for every other
    /// handle, which the command opens from the file's bytes.
    pub(crate) unlocked: Option<Arc<PdfDocument>>,
}

pub(crate) struct PdfHandleRegistry {
    bindings: Mutex<HashMap<String, PdfBinding>>,
    resident_file_limit: u64,
    resident_budget: u64,
}

static REGISTRY: Lazy<PdfHandleRegistry> =
    Lazy::new(|| PdfHandleRegistry::new(RESIDENT_FILE_LIMIT_BYTES, RESIDENT_BUDGET_BYTES));

/// The process-wide registry. A static rather than Tauri managed state so
/// the agent follow-up (a prebound `pdf_id`) and tests reach it without an
/// `AppHandle`; instances stay constructible for tests with other limits.
pub(crate) fn registry() -> &'static PdfHandleRegistry {
    &REGISTRY
}

enum PdfSource {
    Resident(Arc<PdfDocument>),
    Path(PathBuf),
}

/// What `stat` says about a file: enough to notice a change without
/// hashing, at the cost of the rewrite-that-preserves-size-and-mtime blind
/// spot `file_status` already accepts.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct FileStamp {
    size: u64,
    modified_millis: u64,
}

impl FileStamp {
    fn matches(self, revision: &PdfFileRevision) -> bool {
        self.size == revision.byte_size && self.modified_millis == revision.modified_millis
    }
}

fn stamp(path: &Path) -> Result<FileStamp, PdfHandleError> {
    match std::fs::metadata(path) {
        Ok(metadata) if metadata.is_file() => Ok(FileStamp {
            size: metadata.len(),
            modified_millis: glass_pdf::modified_millis(&metadata)?,
        }),
        Ok(_) => Err(PdfHandleError::Missing),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Err(PdfHandleError::Missing),
        Err(error) => Err(PdfHandleError::failed(format!(
            "Could not inspect document file: {error}"
        ))),
    }
}

/// A limit as the reader's refusals name it.
fn size_label(bytes: u64) -> String {
    if bytes >= 1 << 20 {
        format!("{} MiB", bytes >> 20)
    } else {
        format!("{bytes} bytes")
    }
}

fn file_title(path: &Path) -> String {
    path.file_name()
        .and_then(|value| value.to_str())
        .unwrap_or("PDF document")
        .to_string()
}

impl PdfHandleRegistry {
    pub(crate) fn new(resident_file_limit: u64, resident_budget: u64) -> Self {
        Self {
            bindings: Mutex::new(HashMap::new()),
            resident_file_limit,
            resident_budget,
        }
    }

    /// Opens `path`, mints an id for exactly this revision of it, and pins
    /// the bytes when the file is small enough. Fails rather than binding
    /// an id to a mix of revisions if the file changes during the open.
    ///
    /// `password` is the host's (the reader's prompt), given only after an
    /// open without one answered `PasswordRequired`. It opens the document
    /// *unlocked*: pinned whole, never evicted for the budget, and admitted
    /// only within it (see the module doc). The password lives on only
    /// inside that document, for its writes; this registry keeps none.
    pub(crate) fn open(
        &self,
        path: &Path,
        password: Option<PdfPassword>,
    ) -> Result<(String, PdfDescriptor), PdfHandleError> {
        let before = stamp(path)?;
        let unlocked = password.is_some();
        let pinned = before.size <= self.resident_file_limit;
        if unlocked && !pinned {
            return Err(self.too_large_to_unlock());
        }
        let (descriptor, resident) = if pinned {
            let bytes = std::fs::read(path).map_err(|error| {
                PdfHandleError::failed(format!(
                    "Could not read PDF: {}",
                    crate::utils::describe_read_error(&error)
                ))
            })?;
            let document = match password {
                Some(password) => {
                    PdfDocument::open_with_password(bytes, password, glass_pdf::hooks_for(None))?
                }
                None => PdfDocument::open(bytes)?,
            };
            let revision = document.revision()?;
            let capabilities = document.capabilities()?;
            let descriptor = PdfDescriptor {
                path: path.to_string_lossy().into_owned(),
                title: file_title(path),
                format: PdfFormat::Pdf,
                host_capabilities: PdfHostCapabilities::for_document(&capabilities),
                capabilities,
                permissions: document.permissions(),
                limits: PdfLimits::CURRENT,
                revision: PdfFileRevision {
                    byte_size: revision.byte_size,
                    modified_millis: before.modified_millis,
                    content_hash: revision.content_hash.clone(),
                },
                pages: document.pages()?,
            };
            (descriptor, Some(Arc::new(document)))
        } else {
            // The reader has no run to stop: the system hooks.
            match glass_pdf::open(&path.to_string_lossy(), &glass_pdf::hooks_for(None)) {
                Ok(descriptor) => (descriptor, None),
                // Asking for the password would not help: this file is past
                // the size an unlocked document may be pinned at.
                Err(error) if error.kind == PdfErrorKind::PasswordRequired => {
                    return Err(self.too_large_to_unlock())
                }
                Err(error) => return Err(error.into()),
            }
        };
        let after = stamp(path)?;
        if after != before || !after.matches(&descriptor.revision) {
            return Err(PdfHandleError::failed(
                "The PDF changed while it was being opened. Try again.".to_string(),
            ));
        }

        let id = format!("pdf_{}", uuid::Uuid::new_v4().simple());
        let released = {
            let mut bindings = self.bindings.lock();
            let mut released = if unlocked {
                self.admit_unlocked(&mut bindings, &descriptor.revision)?
            } else {
                Vec::new()
            };
            bindings.insert(
                id.clone(),
                PdfBinding {
                    path: path.to_path_buf(),
                    revision: descriptor.revision.clone(),
                    resident,
                    unlocked,
                    last_used: Instant::now(),
                    stale: false,
                },
            );
            released.extend(self.evict(&mut bindings, &id));
            released
        };
        // After the lock: each drop takes the PDFium guard.
        drop(released);
        Ok((id, descriptor))
    }

    /// Why a password-protected file is not opened at all, said before its
    /// user is asked for a password that could not help.
    fn too_large_to_unlock(&self) -> PdfHandleError {
        PdfHandleError::failed(format!(
            "GlassWork's reader opens password-protected PDFs up to {}: it keeps no password, \
             so it holds the whole document in memory, and this file is larger. Open it in \
             another app.",
            size_label(self.resident_file_limit)
        ))
    }

    /// Makes room for a document opened with a password, which can live
    /// only as a resident: every unlocked resident together, the new one
    /// included, must stay within the budget. Releases the least recently
    /// used idle ones until it does (each one's reader hears
    /// `PasswordReleased` on its next call) and returns them for the caller
    /// to drop outside the lock. Refuses, releasing nothing, when even
    /// releasing every idle one would not make room.
    fn admit_unlocked(
        &self,
        bindings: &mut HashMap<String, PdfBinding>,
        revision: &PdfFileRevision,
    ) -> Result<Vec<Arc<PdfDocument>>, PdfHandleError> {
        let cost = |revision: &PdfFileRevision| {
            revision.byte_size.saturating_mul(RESIDENT_COST_MULTIPLIER)
        };
        let unlocked = bindings
            .iter()
            .filter(|(_, binding)| binding.unlocked && binding.resident.is_some());
        let mut total = unlocked
            .clone()
            .map(|(_, binding)| cost(&binding.revision))
            .sum::<u64>()
            .saturating_add(cost(revision));
        let mut idle = unlocked
            .filter(|(_, binding)| {
                binding
                    .resident
                    .as_ref()
                    .is_some_and(|document| Arc::strong_count(document) == 1)
            })
            .map(|(id, binding)| (binding.last_used, id.clone(), cost(&binding.revision)))
            .collect::<Vec<_>>();
        idle.sort();
        let mut victims = Vec::new();
        for (_, id, freed) in idle {
            if total <= self.resident_budget {
                break;
            }
            total -= freed;
            victims.push(id);
        }
        if total > self.resident_budget {
            return Err(PdfHandleError::failed(format!(
                "GlassWork's reader has no room for another password-protected PDF: the ones \
                 open now fill its {} memory budget and are in use. Close one and try again.",
                size_label(self.resident_budget)
            )));
        }
        Ok(victims
            .iter()
            .filter_map(|id| bindings.get_mut(id)?.resident.take())
            .collect())
    }

    pub(crate) fn render_page(
        &self,
        id: &str,
        page_number: usize,
        target_width_px: u32,
    ) -> Result<Vec<u8>, PdfHandleError> {
        self.read(id, |source| match source {
            PdfSource::Resident(document) => document.render_page(page_number, target_width_px),
            PdfSource::Path(path) => {
                glass_pdf::render_page(&path.to_string_lossy(), page_number, target_width_px)
            }
        })
    }

    pub(crate) fn page_content(
        &self,
        id: &str,
        page_number: usize,
    ) -> Result<PdfPageContent, PdfHandleError> {
        self.read(id, |source| match source {
            PdfSource::Resident(document) => document.page_content(page_number),
            PdfSource::Path(path) => glass_pdf::page_content(&path.to_string_lossy(), page_number),
        })
    }

    pub(crate) fn search(
        &self,
        id: &str,
        query: &str,
        max_results: usize,
    ) -> Result<Vec<PdfSearchHit>, PdfHandleError> {
        self.read(id, |source| match source {
            PdfSource::Resident(document) => document.search(query, max_results),
            PdfSource::Path(path) => glass_pdf::search(&path.to_string_lossy(), query, max_results),
        })
    }

    pub(crate) fn resolve_anchor(
        &self,
        id: &str,
        anchor: &PdfAnchor,
    ) -> Result<PdfResolvedAnchor, PdfHandleError> {
        self.read(id, |source| match source {
            PdfSource::Resident(document) => document.resolve_anchor(anchor),
            PdfSource::Path(path) => glass_pdf::resolve_anchor(&path.to_string_lossy(), anchor),
        })
    }

    /// Forgets `id`. Idempotent: an unknown id is already closed.
    pub(crate) fn close(&self, id: &str) {
        let removed = self.bindings.lock().remove(id);
        drop(removed);
    }

    /// The file and revision an id names, and an unlocked handle's pinned
    /// document, for a command that reads the file itself (an edit, the
    /// form listing) instead of through the calls above. A handle a call
    /// already found changed answers `Changed`, as every call on it does.
    /// Otherwise not stat-checked: the caller checks the bytes it reads
    /// against the revision. The one exception is an unlocked handle that
    /// lost its resident: a change or delete that took it is what its reader
    /// must hear, so `PasswordReleased` answers only while the file matches.
    pub(crate) fn resolve(&self, id: &str) -> Result<PdfHandleTarget, PdfHandleError> {
        let (target, released) = {
            let bindings = self.bindings.lock();
            let binding = bindings.get(id).ok_or(PdfHandleError::UnknownHandle)?;
            if binding.stale {
                return Err(PdfHandleError::Changed);
            }
            let target = PdfHandleTarget {
                path: binding.path.clone(),
                revision: binding.revision.clone(),
                unlocked: if binding.unlocked {
                    binding.resident.clone()
                } else {
                    None
                },
            };
            (target, binding.unlocked && binding.resident.is_none())
        };
        if released {
            self.verify_unchanged(id, &target.path, &target.revision)?;
            return Err(PdfHandleError::PasswordReleased);
        }
        Ok(target)
    }

    /// One stat-checked call. The source leaves the lock before the PDFium
    /// work; a second stat afterwards refuses a result the file may have
    /// moved under, so the reader hears about a change on this call rather
    /// than on the next status poll.
    fn read<T>(
        &self,
        id: &str,
        call: impl FnOnce(&PdfSource) -> Result<T, PdfError>,
    ) -> Result<T, PdfHandleError> {
        let (source, path, revision) = self.checked_source(id)?;
        let result = call(&source).map_err(PdfHandleError::from);
        let unchanged = self.verify_unchanged(id, &path, &revision);
        // Opens can temporarily exceed the budget while every older handle is
        // active. Release this call's Arc before retrying idle-LRU eviction, on
        // both success and error, so the excess does not survive the last read.
        drop(source);
        let evicted = self.evict(&mut self.bindings.lock(), "");
        drop(evicted);
        unchanged?;
        result
    }

    fn checked_source(
        &self,
        id: &str,
    ) -> Result<(PdfSource, PathBuf, PdfFileRevision), PdfHandleError> {
        let (path, revision, resident, unlocked) = {
            let mut bindings = self.bindings.lock();
            let binding = bindings.get_mut(id).ok_or(PdfHandleError::UnknownHandle)?;
            if binding.stale {
                return Err(PdfHandleError::Changed);
            }
            binding.last_used = Instant::now();
            (
                binding.path.clone(),
                binding.revision.clone(),
                binding.resident.clone(),
                binding.unlocked,
            )
        };
        self.verify_unchanged(id, &path, &revision)?;
        let source = match resident {
            Some(document) => PdfSource::Resident(document),
            // A path read cannot open what only a password opened.
            None if unlocked => return Err(PdfHandleError::PasswordReleased),
            None => PdfSource::Path(path.clone()),
        };
        Ok((source, path, revision))
    }

    /// `Ok` while the file still carries the recorded size and mtime. A
    /// changed or missing file releases the resident on the call that
    /// notices it, so a file that went away frees its memory at once. A
    /// change also marks the binding stale — the id named the old revision
    /// and nothing can bring it back — while a missing file may return with
    /// its stamp intact (moved away and back), so that binding stays live
    /// and serves by path if the file reappears.
    fn verify_unchanged(
        &self,
        id: &str,
        path: &Path,
        revision: &PdfFileRevision,
    ) -> Result<(), PdfHandleError> {
        let refusal = match stamp(path) {
            Ok(current) if current.matches(revision) => return Ok(()),
            Ok(_) => PdfHandleError::Changed,
            Err(PdfHandleError::Missing) => PdfHandleError::Missing,
            Err(error) => return Err(error),
        };
        let released = {
            let mut bindings = self.bindings.lock();
            bindings.get_mut(id).and_then(|binding| {
                if matches!(refusal, PdfHandleError::Changed) {
                    binding.stale = true;
                }
                binding.resident.take()
            })
        };
        drop(released);
        Err(refusal)
    }

    fn resident_cost(bindings: &HashMap<String, PdfBinding>) -> u64 {
        bindings
            .values()
            .filter(|binding| binding.resident.is_some())
            .map(|binding| {
                binding
                    .revision
                    .byte_size
                    .saturating_mul(RESIDENT_COST_MULTIPLIER)
            })
            .sum()
    }

    /// Brings the registry back within its limits after an open. Returns
    /// the residents it let go of so the caller can drop them outside the
    /// lock. `keep` is the id just opened and is never the victim.
    ///
    /// Only idle residents are evicted (`Arc::strong_count == 1` under the
    /// lock means no call is mid-flight on them). If every resident is in
    /// use the registry stays over budget — a transient state, never worth
    /// pulling a document out from under a render. Unlocked residents are
    /// never evicted here: admission already holds them within the budget,
    /// and nothing but their user could bring them back. The leak guard
    /// still forgets whole bindings, unlocked or not, and their readers ask
    /// again on the reload `UnknownHandle` starts.
    fn evict(
        &self,
        bindings: &mut HashMap<String, PdfBinding>,
        keep: &str,
    ) -> Vec<Arc<PdfDocument>> {
        let mut released = Vec::new();
        while bindings.len() > MAX_BINDINGS {
            let Some(oldest) = bindings
                .iter()
                .filter(|(id, _)| id.as_str() != keep)
                .min_by_key(|(_, binding)| binding.last_used)
                .map(|(id, _)| id.clone())
            else {
                break;
            };
            if let Some(binding) = bindings.remove(&oldest) {
                released.extend(binding.resident);
            }
        }
        while Self::resident_cost(bindings) > self.resident_budget {
            let Some(victim) = bindings
                .iter_mut()
                .filter(|(id, binding)| {
                    id.as_str() != keep
                        && !binding.unlocked
                        && binding
                            .resident
                            .as_ref()
                            .is_some_and(|document| Arc::strong_count(document) == 1)
                })
                .min_by_key(|(_, binding)| binding.last_used)
                .map(|(_, binding)| binding)
            else {
                break;
            };
            released.extend(victim.resident.take());
        }
        released
    }

    #[cfg(test)]
    fn resident(&self, id: &str) -> Option<Arc<PdfDocument>> {
        self.bindings.lock().get(id)?.resident.clone()
    }

    #[cfg(test)]
    fn is_bound(&self, id: &str) -> bool {
        self.bindings.lock().contains_key(id)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Duration;

    /// The core's default edit-session budget cites this registry's
    /// resident budget (`PdfSessionLimits::default`); a change to either
    /// fails here instead of leaving the citation stale.
    #[test]
    fn the_core_session_budget_is_the_resident_budget() {
        assert_eq!(
            crate::glass_pdf::PdfSessionLimits::default().max_retained_bytes,
            RESIDENT_BUDGET_BYTES
        );
    }

    fn text_pdf(dir: &Path, name: &str, lines: usize, needle: &str) -> PathBuf {
        let path = dir.join(name);
        let body = (1..=lines)
            .map(|line| {
                if line == lines.saturating_sub(10).max(1) {
                    needle.to_string()
                } else {
                    format!("{name} line {line}")
                }
            })
            .collect::<Vec<_>>()
            .join("\n");
        crate::document_extract::create_text_pdf(&path, name, &body).unwrap();
        path
    }

    fn open_or_skip(registry: &PdfHandleRegistry, path: &Path) -> Option<(String, PdfDescriptor)> {
        match registry.open(path, None) {
            Ok(opened) => Some(opened),
            Err(PdfHandleError::Failed {
                message,
                cause: Some(PdfErrorKind::BackendUnavailable),
            }) => {
                eprintln!("Skipping PDFium-backed registry assertion: {message}");
                None
            }
            Err(error) => panic!("Could not open {}: {error:?}", path.display()),
        }
    }

    fn anchor(page_number: usize, text: &str) -> PdfAnchor {
        PdfAnchor::Pdf {
            page_number,
            bbox: None,
            text: Some(text.to_string()),
        }
    }

    /// Both sources, pinned bytes and the path read, hand the reader the
    /// core's kind, so host code can tell a damaged file from a missing
    /// library without reading the message.
    #[test]
    fn a_rejected_file_keeps_its_core_kind_through_either_source() {
        let dir = tempfile::tempdir().unwrap();
        let junk = dir.path().join("junk.pdf");
        std::fs::write(&junk, b"%PDF-1.4\nnot a pdf at all\n".repeat(64)).unwrap();
        for (source, resident_file_limit) in [("bytes", 1 << 20), ("path", 16)] {
            let registry = PdfHandleRegistry::new(resident_file_limit, RESIDENT_BUDGET_BYTES);
            match registry.open(&junk, None) {
                Err(PdfHandleError::Failed {
                    cause: Some(PdfErrorKind::BackendUnavailable),
                    message,
                }) => {
                    eprintln!("Skipping PDFium-backed registry assertion: {message}");
                    return;
                }
                Err(PdfHandleError::Failed { cause, message }) => {
                    assert_eq!(cause, Some(PdfErrorKind::Malformed), "{source}: {message}")
                }
                other => panic!("{source}: junk opened as {other:?}"),
            }
        }
    }

    #[test]
    fn small_files_pin_bytes_and_large_files_hold_nothing() {
        let dir = tempfile::tempdir().unwrap();
        let registry = PdfHandleRegistry::new(4 << 10, RESIDENT_BUDGET_BYTES);
        let large = text_pdf(dir.path(), "large.pdf", 120, "large needle here");
        let small = text_pdf(dir.path(), "small.pdf", 1, "small needle here");
        assert!(std::fs::metadata(&large).unwrap().len() > 4 << 10);
        assert!(std::fs::metadata(&small).unwrap().len() <= 4 << 10);

        let Some((large_id, large_descriptor)) = open_or_skip(&registry, &large) else {
            return;
        };
        assert!(large_id.starts_with("pdf_"));
        assert!(
            registry.resident(&large_id).is_none(),
            "a large file holds nothing"
        );
        assert_eq!(large_descriptor.pages.len(), 3);
        assert_eq!(
            large_descriptor.revision,
            glass_pdf::open(&large.to_string_lossy(), &crate::glass_pdf::hooks_for(None))
                .unwrap()
                .revision
        );
        let png = registry.render_page(&large_id, 3, 400).unwrap();
        assert_eq!(&png[..8], b"\x89PNG\r\n\x1a\n");
        let content = registry.page_content(&large_id, 3).unwrap();
        assert_eq!(
            content,
            glass_pdf::page_content(&large.to_string_lossy(), 3).unwrap()
        );
        assert_eq!(
            registry
                .search(&large_id, "large needle here", 10)
                .unwrap()
                .len(),
            1
        );
        assert_eq!(
            registry
                .resolve_anchor(&large_id, &anchor(3, "large needle here"))
                .unwrap()
                .page_number,
            3
        );

        let (small_id, small_descriptor) = registry.open(&small, None).unwrap();
        let resident = registry
            .resident(&small_id)
            .expect("a small file is pinned");
        assert_eq!(
            Arc::strong_count(&resident),
            2,
            "the registry and this test"
        );
        drop(resident);
        let via_path =
            glass_pdf::open(&small.to_string_lossy(), &crate::glass_pdf::hooks_for(None)).unwrap();
        assert_eq!(
            small_descriptor, via_path,
            "resident descriptors match the path adapter"
        );
        let small_text = small.to_string_lossy();
        assert_eq!(
            registry.page_content(&small_id, 1).unwrap(),
            glass_pdf::page_content(&small_text, 1).unwrap()
        );
        assert_eq!(
            registry.search(&small_id, "small needle", 10).unwrap(),
            glass_pdf::search(&small_text, "small needle", 10).unwrap()
        );
        assert_eq!(
            registry
                .resolve_anchor(&small_id, &anchor(1, "small needle"))
                .unwrap(),
            glass_pdf::resolve_anchor(&small_text, &anchor(1, "small needle")).unwrap()
        );
        assert_eq!(
            &registry.render_page(&small_id, 1, 300).unwrap()[..8],
            b"\x89PNG\r\n\x1a\n"
        );
        let resident = registry.resident(&small_id).unwrap();
        assert_eq!(
            Arc::strong_count(&resident),
            2,
            "every call returns its clone; only the registry (and this test) hold the document"
        );
        assert_eq!(registry.resolve(&small_id).unwrap().path, small);
    }

    #[test]
    fn budget_evicts_idle_residents_lru_and_never_one_in_use() {
        let dir = tempfile::tempdir().unwrap();
        let paths = ["a", "b", "c", "d"]
            .map(|name| text_pdf(dir.path(), &format!("{name}.pdf"), 30, "needle"));
        let sizes = paths
            .iter()
            .map(|path| std::fs::metadata(path).unwrap().len())
            .collect::<Vec<_>>();
        // Any two files fit; three never do.
        let budget = RESIDENT_COST_MULTIPLIER * (sizes[0] + sizes[1] + sizes[2]) - 1;
        assert!(RESIDENT_COST_MULTIPLIER * (sizes[0] + sizes[1]) <= budget);
        assert!(RESIDENT_COST_MULTIPLIER * (sizes[1] + sizes[2]) <= budget);
        let registry = PdfHandleRegistry::new(RESIDENT_FILE_LIMIT_BYTES, budget);

        let Some((a, _)) = open_or_skip(&registry, &paths[0]) else {
            return;
        };
        std::thread::sleep(Duration::from_millis(2));
        let (b, _) = registry.open(&paths[1], None).unwrap();
        std::thread::sleep(Duration::from_millis(2));
        let (c, _) = registry.open(&paths[2], None).unwrap();
        assert!(
            registry.resident(&a).is_none(),
            "A was the least recently used"
        );
        assert!(registry.resident(&b).is_some());
        assert!(registry.resident(&c).is_some());
        assert!(registry.is_bound(&a), "the binding outlives its resident");
        assert_eq!(
            registry.search(&a, "needle", 5).unwrap().len(),
            1,
            "A serves by path"
        );

        // A caller mid-render on B: the registry must not pull B, and the
        // eviction drop must not deadlock inside a caller-held PDFium guard.
        let in_use = registry.resident(&b).unwrap();
        let _guard = crate::glass_pdf::operation_guard();
        let (d, _) = registry.open(&paths[3], None).unwrap();
        assert!(registry.resident(&b).is_some(), "B is in use and survives");
        assert!(
            registry.resident(&c).is_none(),
            "C was the idle least-recently-used"
        );
        assert!(
            registry.resident(&d).is_some(),
            "the just-opened handle is never the victim"
        );
        drop(in_use);
        assert!(!registry.render_page(&c, 1, 200).unwrap().is_empty());
    }

    #[test]
    fn a_finished_read_restores_the_budget_after_busy_handles_prevent_eviction() {
        let dir = tempfile::tempdir().unwrap();
        let a_path = text_pdf(dir.path(), "a.pdf", 30, "needle");
        let b_path = text_pdf(dir.path(), "b.pdf", 30, "needle");
        let budget = std::fs::metadata(&a_path)
            .unwrap()
            .len()
            .max(std::fs::metadata(&b_path).unwrap().len())
            * RESIDENT_COST_MULTIPLIER;
        let registry = PdfHandleRegistry::new(RESIDENT_FILE_LIMIT_BYTES, budget);
        let Some((a, _)) = open_or_skip(&registry, &a_path) else {
            return;
        };
        let mut b = None;
        registry
            .read(&a, |_| {
                b = Some(registry.open(&b_path, None).unwrap().0);
                assert!(
                    PdfHandleRegistry::resident_cost(&registry.bindings.lock()) > budget,
                    "the active A cannot be evicted while B is opened"
                );
                Ok(())
            })
            .unwrap();
        assert!(
            PdfHandleRegistry::resident_cost(&registry.bindings.lock()) <= budget,
            "finishing A must settle the deferred eviction without requiring another open"
        );
        assert!(
            registry.resident(&a).is_none(),
            "A is now idle and least recently used"
        );
        assert!(registry.resident(&b.unwrap()).is_some());
        assert_eq!(registry.search(&a, "needle", 5).unwrap().len(), 1);
    }

    /// The committed probe encrypted with the user password `glasspdf`
    /// (owner `glass-owner-probe`), copied to `dir` as `name`.
    fn encrypted_user_pdf(dir: &Path, name: &str) -> PathBuf {
        let path = dir.join(name);
        std::fs::copy(
            Path::new(env!("CARGO_MANIFEST_DIR")).join("fixtures/pdf/generated/encrypted-user.pdf"),
            &path,
        )
        .unwrap();
        path
    }

    fn password(value: &str) -> Option<PdfPassword> {
        Some(PdfPassword::new(value.to_string()).unwrap())
    }

    /// Probes PDFium on an unencrypted file, so a skip never rests on the
    /// password path under test.
    fn pdfium_available(dir: &Path) -> bool {
        let probe = text_pdf(dir, "probe.pdf", 1, "probe");
        match PdfDocument::open(std::fs::read(probe).unwrap()) {
            Ok(_) => true,
            Err(error) => {
                assert!(error.is_backend_unavailable(), "{error}");
                eprintln!("Skipping PDFium-backed password assertion: {error}");
                false
            }
        }
    }

    #[test]
    fn a_user_password_pdf_asks_refuses_a_wrong_password_and_opens_unlocked() {
        let dir = tempfile::tempdir().unwrap();
        if !pdfium_available(dir.path()) {
            return;
        }
        let registry = PdfHandleRegistry::new(RESIDENT_FILE_LIMIT_BYTES, RESIDENT_BUDGET_BYTES);
        let path = encrypted_user_pdf(dir.path(), "locked.pdf");
        assert!(matches!(
            registry.open(&path, None),
            Err(PdfHandleError::PasswordRequired)
        ));
        assert!(matches!(
            registry.open(&path, password("not-the-password")),
            Err(PdfHandleError::PasswordIncorrect)
        ));
        assert!(
            registry.bindings.lock().is_empty(),
            "a refusal binds nothing"
        );

        for (secret, name) in [("glasspdf", "user"), ("glass-owner-probe", "owner")] {
            let (id, descriptor) = registry.open(&path, password(secret)).unwrap();
            let permissions = descriptor.permissions.expect("R2 permissions read");
            assert!(permissions.encrypted, "{name}: {permissions:?}");
            assert!(registry.resident(&id).is_some(), "{name}: pinned");
            assert!(registry.bindings.lock()[&id].unlocked, "{name}");
            let png = registry.render_page(&id, 1, 400).unwrap();
            assert_eq!(&png[..8], b"\x89PNG\r\n\x1a\n", "{name}");
            let content = registry.page_content(&id, 1).unwrap();
            assert!(
                content
                    .text_spans
                    .iter()
                    // PDFium's Linux build joins the line into one span.
                    .any(|span| span.text.contains("user probe")),
                "{name}: {content:?}"
            );
            assert_eq!(
                registry
                    .search(&id, "encrypted user probe", 5)
                    .unwrap()
                    .len(),
                1,
                "{name}"
            );
            let target = registry.resolve(&id).unwrap();
            assert!(
                target.unlocked.is_some(),
                "{name}: edits get the pinned document"
            );
            drop(target);
            registry.close(&id);
        }
    }

    /// The reader's policy for what only a password opens: past the
    /// resident limit nothing is asked (the answer could not help), with or
    /// without a password. An unencrypted file that size still opens by
    /// path.
    #[test]
    fn a_password_pdf_past_the_resident_limit_is_refused_before_any_prompt() {
        let dir = tempfile::tempdir().unwrap();
        if !pdfium_available(dir.path()) {
            return;
        }
        let path = encrypted_user_pdf(dir.path(), "locked.pdf");
        let size = std::fs::metadata(&path).unwrap().len();
        let registry = PdfHandleRegistry::new(size - 1, RESIDENT_BUDGET_BYTES);
        for password in [None, password("glasspdf")] {
            let given = password.is_some();
            match registry.open(&path, password) {
                Err(PdfHandleError::Failed { message, cause }) => {
                    assert_eq!(cause, None, "the host refuses, not the core: {message}");
                    assert!(
                        message.contains(&format!("up to {} bytes", size - 1)),
                        "password given {given}: {message}"
                    );
                }
                other => panic!("password given {given}: {other:?}"),
            }
        }
        let plain = text_pdf(dir.path(), "plain.pdf", 40, "plain needle");
        assert!(std::fs::metadata(&plain).unwrap().len() > size - 1);
        let (id, _) = registry.open(&plain, None).unwrap();
        assert!(registry.resident(&id).is_none(), "served by path as before");
    }

    /// Budget eviction never takes an unlocked resident; admitting another
    /// unlocked one releases the least recently used idle one, whose next
    /// call says why, and refuses when every unlocked one is in use.
    #[test]
    fn unlocked_residents_stay_within_the_budget_and_are_released_only_with_a_reason() {
        let dir = tempfile::tempdir().unwrap();
        if !pdfium_available(dir.path()) {
            return;
        }
        let paths =
            ["a.pdf", "b.pdf", "c.pdf", "d.pdf"].map(|name| encrypted_user_pdf(dir.path(), name));
        let cost = std::fs::metadata(&paths[0]).unwrap().len() * RESIDENT_COST_MULTIPLIER;
        // Room for two unlocked residents and nothing more.
        let registry = PdfHandleRegistry::new(RESIDENT_FILE_LIMIT_BYTES, 2 * cost);
        let (a, _) = registry.open(&paths[0], password("glasspdf")).unwrap();
        std::thread::sleep(Duration::from_millis(2));
        let (b, _) = registry.open(&paths[1], password("glasspdf")).unwrap();

        // An unencrypted resident puts the registry over budget; the reads
        // that settle it evict that one, never an unlocked one.
        let plain = text_pdf(dir.path(), "plain.pdf", 1, "plain needle");
        let (p, _) = registry.open(&plain, None).unwrap();
        registry.render_page(&p, 1, 200).unwrap();
        registry.render_page(&a, 1, 200).unwrap();
        assert!(
            registry.resident(&p).is_none(),
            "the unencrypted one serves by path"
        );
        assert!(registry.resident(&a).is_some() && registry.resident(&b).is_some());
        assert!(PdfHandleRegistry::resident_cost(&registry.bindings.lock()) <= 2 * cost);

        // A third unlocked open releases the idle least recently used (B:
        // A was just read), and B says why on its next call and to edits.
        let (c, _) = registry.open(&paths[2], password("glasspdf")).unwrap();
        assert!(registry.resident(&b).is_none(), "B was released for C");
        assert!(registry.resident(&a).is_some() && registry.resident(&c).is_some());
        assert!(matches!(
            registry.render_page(&b, 1, 200),
            Err(PdfHandleError::PasswordReleased)
        ));
        assert!(matches!(
            registry.resolve(&b),
            Err(PdfHandleError::PasswordReleased)
        ));

        // Both residents in use: a fourth is refused and nothing is released.
        let busy = (registry.resident(&a), registry.resident(&c));
        match registry.open(&paths[3], password("glasspdf")) {
            Err(PdfHandleError::Failed {
                message,
                cause: None,
            }) => {
                assert!(message.contains("in use"), "{message}")
            }
            other => panic!("a fourth unlocked open must be refused: {other:?}"),
        }
        assert!(registry.resident(&a).is_some() && registry.resident(&c).is_some());
        drop(busy);
        let (d, _) = registry.open(&paths[3], password("glasspdf")).unwrap();
        assert!(registry.resident(&d).is_some());
        assert!(PdfHandleRegistry::resident_cost(&registry.bindings.lock()) <= 2 * cost);
        // Closing frees the room without asking anyone.
        registry.close(&a);
        registry.close(&c);
        registry.close(&d);
    }

    /// A change or delete that releases an unlocked resident is what edits
    /// and the form listing report too, so the reader keeps its Changed or
    /// Missing notice instead of asking for a password. Only a file that
    /// still matches, with no resident, answers `PasswordReleased`.
    #[test]
    fn an_unlocked_handle_reports_a_change_or_delete_before_the_released_password() {
        let dir = tempfile::tempdir().unwrap();
        if !pdfium_available(dir.path()) {
            return;
        }
        let registry = PdfHandleRegistry::new(RESIDENT_FILE_LIMIT_BYTES, RESIDENT_BUDGET_BYTES);

        let changed = encrypted_user_pdf(dir.path(), "changed.pdf");
        let (id, _) = registry.open(&changed, password("glasspdf")).unwrap();
        std::thread::sleep(Duration::from_millis(5));
        std::fs::copy(text_pdf(dir.path(), "other.pdf", 3, "other"), &changed).unwrap();
        assert!(matches!(
            registry.render_page(&id, 1, 200),
            Err(PdfHandleError::Changed)
        ));
        assert!(registry.resident(&id).is_none(), "the change released it");
        assert!(matches!(
            registry.resolve(&id),
            Err(PdfHandleError::Changed)
        ));

        let moved = encrypted_user_pdf(dir.path(), "moved.pdf");
        let (id, _) = registry.open(&moved, password("glasspdf")).unwrap();
        let parked = dir.path().join("parked.pdf");
        std::fs::rename(&moved, &parked).unwrap();
        assert!(matches!(
            registry.render_page(&id, 1, 200),
            Err(PdfHandleError::Missing)
        ));
        assert!(registry.resident(&id).is_none(), "the delete released it");
        assert!(matches!(
            registry.resolve(&id),
            Err(PdfHandleError::Missing)
        ));
        // Back with its stamp intact: the file is fine, but only its user
        // can open it again.
        std::fs::rename(&parked, &moved).unwrap();
        assert!(matches!(
            registry.resolve(&id),
            Err(PdfHandleError::PasswordReleased)
        ));
        assert!(matches!(
            registry.render_page(&id, 1, 200),
            Err(PdfHandleError::PasswordReleased)
        ));
    }

    #[test]
    fn a_changed_file_is_refused_on_the_next_call_not_served_stale() {
        let dir = tempfile::tempdir().unwrap();
        let registry = PdfHandleRegistry::new(RESIDENT_FILE_LIMIT_BYTES, RESIDENT_BUDGET_BYTES);
        let path = text_pdf(dir.path(), "doc.pdf", 20, "first needle");
        let Some((id, descriptor)) = open_or_skip(&registry, &path) else {
            return;
        };
        assert!(registry.resident(&id).is_some());
        assert_eq!(registry.search(&id, "first needle", 5).unwrap().len(), 1);

        std::thread::sleep(Duration::from_millis(5));
        let replacement = text_pdf(dir.path(), "replacement.pdf", 40, "second needle");
        std::fs::copy(&replacement, &path).unwrap();

        assert!(matches!(
            registry.render_page(&id, 1, 300),
            Err(PdfHandleError::Changed)
        ));
        assert!(
            registry.resident(&id).is_none(),
            "a changed file frees its memory at once"
        );
        assert!(matches!(
            registry.page_content(&id, 1),
            Err(PdfHandleError::Changed)
        ));
        assert!(matches!(
            registry.search(&id, "second needle", 5),
            Err(PdfHandleError::Changed)
        ));
        assert!(matches!(
            registry.resolve_anchor(&id, &anchor(1, "second needle")),
            Err(PdfHandleError::Changed)
        ));
        assert!(
            matches!(registry.resolve(&id), Err(PdfHandleError::Changed)),
            "edits and the form listing hear the change too"
        );

        let (reopened, reopened_descriptor) = registry.open(&path, None).unwrap();
        assert_ne!(reopened, id);
        assert_ne!(
            reopened_descriptor.revision.content_hash,
            descriptor.revision.content_hash
        );
        assert_eq!(
            registry
                .search(&reopened, "second needle", 5)
                .unwrap()
                .len(),
            1
        );

        // A touch with unchanged bytes: one false positive, one reopen,
        // the same content hash, so the reader's caches all hit.
        std::fs::File::options()
            .write(true)
            .open(&path)
            .unwrap()
            .set_modified(std::time::SystemTime::now() + Duration::from_secs(5))
            .unwrap();
        assert!(matches!(
            registry.page_content(&reopened, 1),
            Err(PdfHandleError::Changed)
        ));
        let (touched, touched_descriptor) = registry.open(&path, None).unwrap();
        assert_ne!(touched, reopened);
        assert_eq!(
            touched_descriptor.revision.content_hash,
            reopened_descriptor.revision.content_hash
        );
        assert_ne!(
            touched_descriptor.revision.modified_millis,
            reopened_descriptor.revision.modified_millis
        );
        registry.close(&touched);
    }

    #[test]
    fn missing_files_report_missing_close_is_idempotent_unknown_ids_are_refused() {
        let dir = tempfile::tempdir().unwrap();
        let registry = PdfHandleRegistry::new(RESIDENT_FILE_LIMIT_BYTES, RESIDENT_BUDGET_BYTES);
        assert!(matches!(
            registry.open(&dir.path().join("absent.pdf"), None),
            Err(PdfHandleError::Missing)
        ));
        assert!(matches!(
            registry.render_page("pdf_nope", 1, 300),
            Err(PdfHandleError::UnknownHandle)
        ));
        assert!(matches!(
            registry.page_content("", 1),
            Err(PdfHandleError::UnknownHandle)
        ));
        assert!(matches!(
            registry.resolve("pdf_nope"),
            Err(PdfHandleError::UnknownHandle)
        ));
        registry.close("pdf_nope");

        let path = text_pdf(dir.path(), "doc.pdf", 5, "needle");
        let Some((id, _)) = open_or_skip(&registry, &path) else {
            return;
        };
        assert!(registry.resident(&id).is_some());
        // Moved away: refused as missing, and the resident goes at once
        // rather than sitting accounted behind the reader's banner.
        let parked = dir.path().join("parked.pdf");
        std::fs::rename(&path, &parked).unwrap();
        assert!(matches!(
            registry.render_page(&id, 1, 300),
            Err(PdfHandleError::Missing)
        ));
        assert!(
            registry.resident(&id).is_none(),
            "a missing file frees its memory on the call that notices it"
        );
        assert!(matches!(
            registry.search(&id, "needle", 5),
            Err(PdfHandleError::Missing)
        ));
        // Moved back with its stamp intact: the id was never stale, so the
        // binding serves by path again.
        std::fs::rename(&parked, &path).unwrap();
        assert_eq!(registry.search(&id, "needle", 5).unwrap().len(), 1);
        assert!(registry.resident(&id).is_none(), "released stays released");
        std::fs::remove_file(&path).unwrap();
        assert!(matches!(
            registry.page_content(&id, 1),
            Err(PdfHandleError::Missing)
        ));

        registry.close(&id);
        assert!(!registry.is_bound(&id));
        registry.close(&id);
        assert!(matches!(
            registry.page_content(&id, 1),
            Err(PdfHandleError::UnknownHandle)
        ));

        let error = serde_json::to_value(PdfHandleError::failed("boom".to_string())).unwrap();
        assert_eq!(
            error,
            serde_json::json!({ "kind": "failed", "message": "boom" })
        );
        // A core refusal keeps its kind for host code and changes nothing
        // on the reader's wire.
        let refused = PdfHandleError::from(PdfError::new(PdfErrorKind::Malformed, "boom"));
        assert!(matches!(
            &refused,
            PdfHandleError::Failed {
                cause: Some(PdfErrorKind::Malformed),
                ..
            }
        ));
        assert_eq!(serde_json::to_value(refused).unwrap(), error);
        assert_eq!(
            serde_json::to_value(PdfHandleError::UnknownHandle).unwrap(),
            serde_json::json!({ "kind": "unknown_handle" })
        );
    }

    /// The leak guard: a reader that never ran its cleanup leaves a binding
    /// behind, and past `MAX_BINDINGS` the least recently used one goes.
    /// The reader maps the resulting `UnknownHandle` to one automatic
    /// reload, so the evicted id must answer that, not `Changed` or a panic.
    #[test]
    fn bindings_past_the_leak_guard_evict_the_least_recently_used() {
        let dir = tempfile::tempdir().unwrap();
        // Nothing is ever pinned, so this measures the binding map alone.
        let registry = PdfHandleRegistry::new(0, RESIDENT_BUDGET_BYTES);
        let path = text_pdf(dir.path(), "leaked.pdf", 1, "needle");
        let Some((first, _)) = open_or_skip(&registry, &path) else {
            return;
        };
        std::thread::sleep(Duration::from_millis(2));
        let (second, _) = registry.open(&path, None).unwrap();
        std::thread::sleep(Duration::from_millis(2));
        // Using `first` makes `second` the least recently used.
        assert!(!registry
            .page_content(&first, 1)
            .unwrap()
            .text_spans
            .is_empty());
        let mut ids = vec![first.clone(), second.clone()];
        while ids.len() < MAX_BINDINGS {
            ids.push(registry.open(&path, None).unwrap().0);
        }
        assert!(registry.is_bound(&first) && registry.is_bound(&second));
        assert_eq!(registry.bindings.lock().len(), MAX_BINDINGS);

        let (overflow, _) = registry.open(&path, None).unwrap();
        assert_eq!(registry.bindings.lock().len(), MAX_BINDINGS);
        assert!(
            registry.is_bound(&overflow),
            "the just-opened id is never the victim"
        );
        assert!(registry.is_bound(&first), "recently used ids survive");
        assert!(
            !registry.is_bound(&second),
            "the least recently used binding is the one that goes"
        );
        assert!(matches!(
            registry.page_content(&second, 1),
            Err(PdfHandleError::UnknownHandle)
        ));
        assert!(!registry
            .page_content(&first, 1)
            .unwrap()
            .text_spans
            .is_empty());
        for id in ids.iter().chain([&overflow]) {
            registry.close(id);
        }
        assert!(registry.bindings.lock().is_empty());
    }

    #[test]
    fn concurrent_page_thumbnail_and_content_calls_on_one_id_all_succeed() {
        let dir = tempfile::tempdir().unwrap();
        let registry = PdfHandleRegistry::new(RESIDENT_FILE_LIMIT_BYTES, RESIDENT_BUDGET_BYTES);
        let path = text_pdf(dir.path(), "shared.pdf", 100, "shared needle");
        let Some((id, descriptor)) = open_or_skip(&registry, &path) else {
            return;
        };
        assert_eq!(descriptor.pages.len(), 3);
        let widths = [160u32, 224, 1696];
        std::thread::scope(|scope| {
            let workers = (0..8)
                .map(|worker| {
                    let registry = &registry;
                    let id = id.as_str();
                    scope.spawn(move || {
                        for round in 0..3 {
                            let page = (worker + round) % 3 + 1;
                            if worker % 2 == 0 {
                                let png = registry
                                    .render_page(id, page, widths[(worker + round) % 3])
                                    .unwrap();
                                assert_eq!(&png[..8], b"\x89PNG\r\n\x1a\n");
                            } else {
                                let content = registry.page_content(id, page).unwrap();
                                assert_eq!(content.page_number, page);
                                assert!(!content.text_spans.is_empty());
                            }
                        }
                    })
                })
                .collect::<Vec<_>>();
            for worker in workers {
                worker.join().unwrap();
            }
        });
        let resident = registry.resident(&id).unwrap();
        assert_eq!(Arc::strong_count(&resident), 2);
    }

    /// A hand-written scan-like PDF: every page is one DCTDecode image
    /// carrying its own copy of `jpeg`, so the file is `page_count` times
    /// the JPEG and PDFium decodes a fresh image per page, as it would for
    /// a real scanner's output.
    ///
    /// Streamed to disk rather than assembled in a `Vec`: the peak-RSS gate
    /// below measures growth of the process high-water mark, and a fixture
    /// that had once held the whole file in memory would raise that mark by
    /// one file size before the measurement starts, hiding exactly the
    /// whole-file read the gate exists to catch. Probed 2026-09-07 by
    /// putting `std::fs::read` back into `file_revision`: the streaming
    /// open grows the peak by 1.04–1.15x the file (six runs), the
    /// whole-file one by 2.13x, against the 1.5x line.
    fn write_scan_like_pdf(path: &Path, page_count: usize, jpeg: &[u8], width: u32, height: u32) {
        use std::io::Write;
        struct Counted {
            out: std::io::BufWriter<std::fs::File>,
            written: usize,
            offsets: Vec<usize>,
        }
        impl Counted {
            fn put(&mut self, bytes: &[u8]) {
                self.out.write_all(bytes).unwrap();
                self.written += bytes.len();
            }
            fn object(&mut self, parts: &[&[u8]]) {
                self.offsets.push(self.written);
                let header = format!("{} 0 obj\n", self.offsets.len());
                self.put(header.as_bytes());
                for part in parts {
                    self.put(part);
                }
                self.put(b"\nendobj\n");
            }
        }
        let mut out = Counted {
            out: std::io::BufWriter::with_capacity(1 << 20, std::fs::File::create(path).unwrap()),
            written: 0,
            offsets: Vec::new(),
        };
        out.put(b"%PDF-1.5\n%\xE2\xE3\xCF\xD3\n");
        out.object(&[b"<< /Type /Catalog /Pages 2 0 R >>"]);
        let kids = (0..page_count)
            .map(|index| format!("{} 0 R", 3 + index * 3))
            .collect::<Vec<_>>()
            .join(" ");
        out.object(&[format!("<< /Type /Pages /Kids [{kids}] /Count {page_count} >>").as_bytes()]);
        let content = b"q 612 0 0 792 0 0 cm /Im0 Do Q";
        for index in 0..page_count {
            let page = 3 + index * 3;
            out.object(&[format!(
                "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 612 792] \
                 /Resources << /XObject << /Im0 {} 0 R >> >> /Contents {} 0 R >>",
                page + 2,
                page + 1
            )
            .as_bytes()]);
            out.object(&[
                format!("<< /Length {} >>\nstream\n", content.len()).as_bytes(),
                content,
                b"\nendstream",
            ]);
            out.object(&[
                format!(
                    "<< /Type /XObject /Subtype /Image /Width {width} /Height {height} \
                     /ColorSpace /DeviceRGB /BitsPerComponent 8 /Filter /DCTDecode \
                     /Length {} >>\nstream\n",
                    jpeg.len()
                )
                .as_bytes(),
                jpeg,
                b"\nendstream",
            ]);
        }
        let xref = out.written;
        let object_count = out.offsets.len() + 1;
        out.put(format!("xref\n0 {object_count}\n0000000000 65535 f \n").as_bytes());
        let offsets = std::mem::take(&mut out.offsets);
        for offset in offsets {
            out.put(format!("{offset:010} 00000 n \n").as_bytes());
        }
        out.put(
            format!("trailer\n<< /Size {object_count} /Root 1 0 R >>\nstartxref\n{xref}\n%%EOF\n")
                .as_bytes(),
        );
        out.out.flush().unwrap();
    }

    fn noise_jpeg(width: u32, height: u32) -> Vec<u8> {
        let mut state = 0x2545_F491_4F6C_DD1Du64;
        let pixels = (0..(width * height * 3))
            .map(|_| {
                state ^= state << 13;
                state ^= state >> 7;
                state ^= state << 17;
                (state >> 56) as u8
            })
            .collect::<Vec<_>>();
        let image = image::RgbImage::from_raw(width, height, pixels).unwrap();
        let mut jpeg = Vec::new();
        image::codecs::jpeg::JpegEncoder::new_with_quality(&mut jpeg, 80)
            .encode_image(&image)
            .unwrap();
        jpeg
    }

    #[cfg(target_os = "macos")]
    fn peak_rss_bytes() -> Option<u64> {
        let mut usage = std::mem::MaybeUninit::<libc::rusage>::uninit();
        // SAFETY: getrusage initializes `usage` on a zero return code.
        (unsafe { libc::getrusage(libc::RUSAGE_SELF, usage.as_mut_ptr()) } == 0)
            .then(|| unsafe { usage.assume_init().ru_maxrss as u64 })
    }

    #[cfg(all(unix, not(target_os = "macos")))]
    fn peak_rss_bytes() -> Option<u64> {
        let mut usage = std::mem::MaybeUninit::<libc::rusage>::uninit();
        // SAFETY: getrusage initializes `usage` on a zero return code; Linux
        // reports ru_maxrss in KiB.
        (unsafe { libc::getrusage(libc::RUSAGE_SELF, usage.as_mut_ptr()) } == 0)
            .then(|| unsafe { usage.assume_init().ru_maxrss as u64 * 1_024 })
    }

    #[cfg(not(unix))]
    fn peak_rss_bytes() -> Option<u64> {
        None
    }

    /// The physical footprint, not the resident size. macOS frees large
    /// regions by marking them reusable and leaves them resident until it
    /// needs the pages, so `resident_size` counts every render buffer a
    /// pass ever freed; the footprint is what the kernel charges the process
    /// now, and what Activity Monitor shows.
    #[cfg(target_os = "macos")]
    fn current_rss_bytes() -> Option<u64> {
        let mut info = std::mem::MaybeUninit::<libc::rusage_info_v4>::uninit();
        // SAFETY: proc_pid_rusage fills a V4 record on a zero return code.
        let status = unsafe {
            libc::proc_pid_rusage(
                std::process::id() as i32,
                libc::RUSAGE_INFO_V4,
                info.as_mut_ptr().cast::<libc::rusage_info_t>(),
            )
        };
        (status == 0).then(|| unsafe { info.assume_init().ri_phys_footprint })
    }

    #[cfg(all(unix, not(target_os = "macos")))]
    fn current_rss_bytes() -> Option<u64> {
        let statm = std::fs::read_to_string("/proc/self/statm").ok()?;
        let pages = statm.split_whitespace().nth(1)?.parse::<u64>().ok()?;
        Some(pages * 4_096)
    }

    #[cfg(not(unix))]
    fn current_rss_bytes() -> Option<u64> {
        None
    }

    fn mib(bytes: u64) -> f64 {
        bytes as f64 / (1u64 << 20) as f64
    }

    /// Hands the allocator's freed-but-kept regions back to the kernel so a
    /// footprint sample counts what is live, not what a render freed a
    /// moment ago. Without it the same full pass read 1.55x–8.21x on one
    /// machine — reclaim timing, not retention. The allocator's own live
    /// counter is no substitute: macOS `mstats().bytes_used` read 1.10x with
    /// two file copies provably live, so it is not a metric here either.
    #[cfg(target_os = "macos")]
    fn settle_allocator() {
        extern "C" {
            fn malloc_zone_pressure_relief(zone: *mut libc::malloc_zone_t, goal: usize) -> usize;
        }
        // SAFETY: a null zone means every zone, a zero goal means all it
        // can; the call touches only the allocator's own bookkeeping.
        unsafe {
            malloc_zone_pressure_relief(std::ptr::null_mut(), 0);
        }
    }

    #[cfg(all(target_os = "linux", target_env = "gnu"))]
    fn settle_allocator() {
        // SAFETY: `malloc_trim` takes a pad size and touches only glibc's
        // own arenas.
        unsafe {
            libc::malloc_trim(0);
        }
    }

    #[cfg(not(any(target_os = "macos", all(target_os = "linux", target_env = "gnu"))))]
    fn settle_allocator() {}

    /// The footprint after [`settle_allocator`]: the number the retention
    /// gate asserts on.
    fn settled_footprint_bytes() -> Option<u64> {
        settle_allocator();
        current_rss_bytes()
    }

    const RESIDENT_PROBE: &str =
        "pdf_handles::tests::isolated_resident_retention_through_a_full_pass";
    const ISOLATED_ENV: &str = "GLASSWORK_PDF_HANDLES_ISOLATED";

    /// Exit code of an isolated child that could not measure — no PDFium,
    /// no counter on this platform. Distinct from a failure so the parent
    /// can tell "the gate did not run" from "the gate failed"; it is never
    /// reported as a pass.
    const UNVERIFIED_EXIT: i32 = 75;

    /// Every measurement line a child prints starts with this. The parent
    /// requires it in a green child's output, so a child that exits 0
    /// without measuring anything cannot be mistaken for a pass.
    const MEASURED: &str = "measured:";

    fn unverified(reason: &str) -> ! {
        eprintln!("UNVERIFIED: {reason}");
        std::process::exit(UNVERIFIED_EXIT)
    }

    /// The isolated children open without the in-process skip: a PDFium
    /// error here means the library is absent, which is reported as
    /// unverified — never as a pass.
    fn open_isolated(registry: &PdfHandleRegistry, path: &Path) -> (String, PdfDescriptor) {
        match registry.open(path, None) {
            Ok(opened) => opened,
            Err(PdfHandleError::Failed {
                message,
                cause: Some(PdfErrorKind::BackendUnavailable),
            }) => unverified(&format!(
                "PDFium is unavailable in the isolated child: {message}"
            )),
            Err(error) => panic!("Could not open {}: {error:?}", path.display()),
        }
    }

    /// Runs one `#[ignore]`d measurement below in a fresh copy of this test
    /// binary. Memory counters are process-wide: in the shared test process a
    /// parallel test's allocations, or the deferred reclaim of a previous
    /// measurement's freed pages, land in the delta. A child process starts
    /// from a clean baseline and its peak is its own.
    ///
    /// A green child must print a [`MEASURED`] line; a child that could not
    /// measure exits [`UNVERIFIED_EXIT`] and is reported as such here, not as
    /// a pass.
    fn run_isolated(test_name: &str) {
        let mut child = std::process::Command::new(std::env::current_exe().unwrap());
        // macOS can keep freed page bitmaps in its large-allocation cache
        // even after pressure relief. Disable that cache at process startup
        // only for the retention probe. The peak RSS probe uses normal malloc.
        #[cfg(target_os = "macos")]
        if test_name == RESIDENT_PROBE {
            child.env("MallocLargeCache", "0");
        }
        let output = child
            .args([
                test_name,
                "--exact",
                "--ignored",
                "--nocapture",
                "--test-threads=1",
            ])
            .env(ISOLATED_ENV, "1")
            .output()
            .unwrap();
        let stdout = String::from_utf8_lossy(&output.stdout);
        let stderr = String::from_utf8_lossy(&output.stderr);
        eprint!("{stdout}{stderr}");
        match output.status.code() {
            Some(0) => assert!(
                stdout.contains(MEASURED) || stderr.contains(MEASURED),
                "{test_name} exited green without a `{MEASURED}` line: it measured nothing"
            ),
            Some(UNVERIFIED_EXIT) => eprintln!(
                "UNVERIFIED: {test_name} could not measure (see above); the memory gate did not run"
            ),
            code => {
                panic!("{test_name} failed in its own process (exit {code:?}); its output is above")
            }
        }
    }

    /// The memory gate the constants above rest on, run against the shipped
    /// dylib rather than a Python proxy, each measurement in its own process.
    ///
    /// Opening a large file through the registry must not read it into
    /// memory: the streaming hash removed a file-size `Vec`, and PDFium's
    /// page walk is the ~1x that remains. The registry holds nothing for the
    /// file. Then a small resident's retention is measured on the heap
    /// through the reader's worst pass against the multiplier the budget
    /// charges it, and one page is timed held against reopened, so the
    /// constants stay cited rather than believed.
    #[test]
    fn opening_a_large_file_does_not_read_it_into_memory() {
        run_isolated("pdf_handles::tests::isolated_large_scan_open_and_render");
        run_isolated(RESIDENT_PROBE);
    }

    /// Peak RSS is the gate. The footprint after the open is printed but not
    /// asserted: macOS marks freed large regions reusable and keeps them in
    /// RSS until it reclaims them, so the walk's transient shows as still
    /// resident right after the open and leaves later. Only the peak says
    /// whether the file was ever held twice, and it says so only because the
    /// fixture was streamed to disk rather than built in memory first (see
    /// `write_scan_like_pdf`).
    #[test]
    #[ignore = "runs in its own process from opening_a_large_file_does_not_read_it_into_memory"]
    fn isolated_large_scan_open_and_render() {
        if std::env::var_os(ISOLATED_ENV).is_none() {
            eprintln!("Run through opening_a_large_file_does_not_read_it_into_memory.");
        }
        let dir = tempfile::tempdir().unwrap();
        let (width, height) = (1275u32, 1650);
        let jpeg = noise_jpeg(width, height);
        let target = 48u64 << 20;
        let page_count = (target / jpeg.len() as u64).max(2) as usize;
        let large = dir.path().join("scan.pdf");
        write_scan_like_pdf(&large, page_count, &jpeg, width, height);
        drop(jpeg);
        let file_size = std::fs::metadata(&large).unwrap().len();
        eprintln!(
            "scan fixture: {page_count} pages, {:.1} MiB",
            mib(file_size)
        );
        assert!(file_size > RESIDENT_FILE_LIMIT_BYTES);

        let registry = PdfHandleRegistry::new(RESIDENT_FILE_LIMIT_BYTES, RESIDENT_BUDGET_BYTES);
        let Some(peak_before) = peak_rss_bytes() else {
            unverified("no peak-RSS counter on this platform");
        };
        let footprint_before = current_rss_bytes();
        let started = Instant::now();
        let (id, descriptor) = open_isolated(&registry, &large);
        let open_elapsed = started.elapsed();
        let peak_after = peak_rss_bytes().unwrap();
        let footprint_after = current_rss_bytes();
        assert_eq!(descriptor.pages.len(), page_count);
        assert!(registry.resident(&id).is_none(), "a scan is never pinned");
        assert_eq!(descriptor.revision.byte_size, file_size);

        let growth = peak_after.saturating_sub(peak_before);
        eprintln!(
            "{MEASURED} open {:.1} MiB scan: peak RSS +{:.1} MiB ({:.2}x file) in {open_elapsed:?}",
            mib(file_size),
            mib(growth),
            growth as f64 / file_size as f64
        );
        assert!(
            (growth as f64) < 1.5 * file_size as f64,
            "open grew peak RSS by {:.1} MiB for a {:.1} MiB file: a whole-file read is back",
            mib(growth),
            mib(file_size)
        );
        if let (Some(before), Some(after)) = (footprint_before, footprint_after) {
            eprintln!(
                "footprint right after open: {:+.1} MiB against baseline (not asserted: unreclaimed pages)",
                mib(after) - mib(before)
            );
        }
        // The open's streaming hash timed on its own, so the open has a
        // named part, against the portable `sha2` over the same stream: two
        // separate timings, not a decomposition of the open. The shipped
        // hash (ring, on the ARMv8 SHA-256 instructions) measured 0.17-0.22x
        // of `sha2`'s time in a release build (evidence
        // packages/glasspdf/docs/evidence/2026-09-28-glasspdf-open-followups.json).
        // The ratio is gated on aarch64 only, where it was measured, and it
        // proves only that file_revision is still much faster than portable
        // `sha2`, i.e. not reverted to it: a debug build compares ring's
        // assembly against unoptimized `sha2` (~0.01x), so only a release
        // run bounds ring's hardware path.
        //
        // One ~20 ms sample is at the scheduler's mercy on a loaded machine
        // (a single pair read 0.71x for ring and 0.58x for identical code),
        // so the two hashes are timed in alternating rounds and the ratio
        // compares each side's minimum: preemption only adds time, so the
        // minimum is the sample nearest the hash's own cost. Debug `sha2`
        // takes seconds a pass, so debug runs fewer rounds; a pass that long
        // also drifts with the machine's load, which a minimum does not
        // remove (identical code read 0.69x as a debug minimum of three).
        // So debug gets its own ceiling, 0.2x: ~20x the ~0.01x ring
        // measures there, and a revert would need a 5x drift to pass it.
        let portable_hash = || {
            use sha2::Digest;
            let mut hasher = sha2::Sha256::new();
            std::io::copy(
                &mut std::io::BufReader::with_capacity(
                    1 << 20,
                    std::fs::File::open(&large).unwrap(),
                ),
                &mut hasher,
            )
            .unwrap();
            format!("{:x}", hasher.finalize())
        };
        let (rounds, ceiling) = if cfg!(debug_assertions) {
            (3, 0.2)
        } else {
            (5, 0.5)
        };
        let (mut shipped_ms, mut portable_ms) = (Vec::new(), Vec::new());
        for _ in 0..rounds {
            let started = Instant::now();
            let shipped = crate::glass_pdf::file_revision(&large).unwrap();
            shipped_ms.push(started.elapsed().as_secs_f64() * 1e3);
            assert_eq!(shipped.content_hash, descriptor.revision.content_hash);
            let started = Instant::now();
            let portable = portable_hash();
            portable_ms.push(started.elapsed().as_secs_f64() * 1e3);
            assert_eq!(portable, descriptor.revision.content_hash);
        }
        let min = |samples: &[f64]| samples.iter().copied().fold(f64::INFINITY, f64::min);
        let hash_ratio = min(&shipped_ms) / min(&portable_ms);
        eprintln!(
            "{MEASURED} streaming SHA-256 of the same file on its own, {rounds} alternating rounds: shipped {shipped_ms:.1?} ms, portable sha2 {portable_ms:.1?} ms (ratio of minimums {hash_ratio:.2}x, gated below {ceiling}x on aarch64; the open is this hash plus PDFium's page walks)"
        );
        #[cfg(target_arch = "aarch64")]
        assert!(
            hash_ratio < ceiling,
            "file_revision took {hash_ratio:.2}x portable sha2's time (minimum of {rounds} rounds each, ceiling {ceiling}x): it is no longer the ring hash"
        );

        // Per-call cost for the file the registry holds nothing for, and the
        // in-tree twin of the held-versus-reopened timing.
        let started = Instant::now();
        let reopened = registry.render_page(&id, 1, 1696).unwrap();
        let reopen_elapsed = started.elapsed();
        let footprint_after_render = current_rss_bytes();
        assert_eq!(&reopened[..8], b"\x89PNG\r\n\x1a\n");
        let held = PdfDocument::open(std::fs::read(&large).unwrap()).unwrap();
        held.render_page(1, 1696).unwrap();
        let started = Instant::now();
        let held_png = held.render_page(1, 1696).unwrap();
        let held_elapsed = started.elapsed();
        assert_eq!(held_png.len(), reopened.len());
        drop(held);
        eprintln!(
            "one 1696px scan page: reopened per call {reopen_elapsed:?}, held handle {held_elapsed:?} (indicative in a debug build)"
        );
        if let (Some(before), Some(after)) = (footprint_after, footprint_after_render) {
            eprintln!(
                "footprint after one non-resident render: {:+.1} MiB (not asserted)",
                mib(after) - mib(before)
            );
        }
        registry.close(&id);
    }

    /// Retention of a resident through the reader's worst pass — descriptor
    /// walk, thumbnails, full-resolution renders and page content — as a
    /// multiple of its file size, against the multiplier the budget charges.
    ///
    /// Measured on the 48 MiB scan rather than a file the registry would
    /// pin, because the footprint is only a gate-grade number when the
    /// noise is small next to the signal. The noise is the render
    /// transient: one 1696 px page frees ~30 MB of bitmaps, and what the
    /// kernel has not reclaimed of that when the sample is taken varies run
    /// to run (the same pass on a 5.6 MiB file read 1.55x–8.21x; even after
    /// `settle_allocator` it read 2.05x–3.29x). Retention scales with the
    /// file and the transient does not, so on 48 MiB the band is at most
    /// ~0.65x wide. Process-wide costs paid once (PDFium's font and module
    /// caches, ~5 MB) also stop inflating a per-resident ratio.
    #[test]
    #[ignore = "runs in its own process from opening_a_large_file_does_not_read_it_into_memory"]
    fn isolated_resident_retention_through_a_full_pass() {
        if std::env::var_os(ISOLATED_ENV).is_none() {
            eprintln!("Run through opening_a_large_file_does_not_read_it_into_memory.");
        }
        let dir = tempfile::tempdir().unwrap();
        let (width, height) = (1275u32, 1650);
        let jpeg = noise_jpeg(width, height);
        let target = 48u64 << 20;
        let page_count = (target / jpeg.len() as u64).max(2) as usize;
        let scan = dir.path().join("scan.pdf");
        write_scan_like_pdf(&scan, page_count, &jpeg, width, height);
        drop(jpeg);
        let file_size = std::fs::metadata(&scan).unwrap().len();

        // Limits that pin this file: the ratio is what is under test, and
        // the production registry would hold nothing for a scan.
        let registry = PdfHandleRegistry::new(file_size, u64::MAX);
        let Some(before) = settled_footprint_bytes() else {
            unverified("no footprint counter on this platform");
        };
        let peak_before = peak_rss_bytes();
        let started = Instant::now();
        let (id, descriptor) = open_isolated(&registry, &scan);
        let open = settled_footprint_bytes().unwrap();
        for page in 1..=page_count {
            registry.render_page(&id, page, 160).unwrap();
        }
        let thumbnails = settled_footprint_bytes().unwrap();
        for page in 1..=page_count {
            registry.render_page(&id, page, 1696).unwrap();
            registry.page_content(&id, page).unwrap();
        }
        let full = settled_footprint_bytes().unwrap();
        // Revisit every page with the same resident. A second pass must also fit
        // the original budget, even when the process has rendered every page once.
        for page in 1..=page_count {
            registry.render_page(&id, page, 1696).unwrap();
        }
        let revisit = settled_footprint_bytes().unwrap();
        let peak_full = peak_rss_bytes();
        let elapsed = started.elapsed();
        assert_eq!(descriptor.pages.len(), page_count);
        assert!(registry.resident(&id).is_some(), "the test limits pin it");

        let ratio = |after: u64| (after as f64 - before as f64) / file_size as f64;
        eprintln!(
            "{MEASURED} resident {:.1} MiB scan ({page_count} pages) retains: after open {:.2}x, thumbnails {:.2}x, full pass {:.2}x, revisit {:.2}x (budgeted {RESIDENT_COST_MULTIPLIER}x; both passes took {elapsed:?})",
            mib(file_size),
            ratio(open),
            ratio(thumbnails),
            ratio(full),
            ratio(revisit)
        );
        if let (Some(before), Some(after)) = (peak_before, peak_full) {
            eprintln!(
                "resident pass peak RSS: +{:.1} MiB ({:.2}x file; transient render buffers and unreclaimed frees included, not asserted)",
                mib(after.saturating_sub(before)),
                after.saturating_sub(before) as f64 / file_size as f64
            );
        }
        assert!(
            ratio(revisit) <= RESIDENT_COST_MULTIPLIER as f64,
            "resident retained {:.2}x its file after revisiting every page",
            ratio(revisit)
        );
        assert!(
            ratio(full) <= RESIDENT_COST_MULTIPLIER as f64,
            "a resident retained {:.2}x its file after a full pass; RESIDENT_COST_MULTIPLIER is too low",
            ratio(full)
        );
        registry.close(&id);
        eprintln!(
            "after close: {:+.2}x file against baseline",
            ratio(settled_footprint_bytes().unwrap())
        );
    }
}
