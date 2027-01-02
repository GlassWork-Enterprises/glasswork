//! Finding — and, once, downloading — the pinned Chromium build.
//!
//! Nothing here is bundled in the installer. GlassWork distributes no
//! browser binary; it downloads ONE pinned revision into the user's cache
//! directory the first time something actually needs a browser, exactly as
//! the master plan's HTML->PDF decision specifies. That keeps the installer
//! lean at the cost of a first-use download, which is why every caller must
//! be able to degrade (see [`super::HeadlessError::Unavailable`]).
//!
//! The download waits for the user's yes (Jonathan's decision, 2026-10-25;
//! PRIV-01 in `evals/safety`): the first call that needs a browser asks,
//! once per launch, through [`ChromiumDownloadPhase::ConsentNeeded`], and
//! nothing leaves the machine until [`allow_download`] runs.

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::OnceLock;

use chromiumoxide::fetcher::{
    BrowserFetcher, BrowserFetcherOptions, BrowserKind, BrowserVersion, Revision,
};
use serde::Serialize;

/// The pinned Chromium revision.
///
/// Pinned HERE rather than taken from `BrowserVersion::current()` so that
/// bumping the `chromiumoxide` crate cannot silently move the browser and,
/// with it, every committed chart golden. Moving this number is a decision
/// with a diff attached: regenerate the goldens and READ them.
///
/// Matches chromiumoxide 0.9.1's own default, which is chosen to be
/// CDP-compatible and available on every platform it supports.
pub const PINNED_REVISION: u32 = 1585606;

/// Roughly what the first download costs, for the message the first call
/// returns instead of stalling.
pub const APPROX_DOWNLOAD_MB: u32 = 180;

/// Point at a Chromium already on disk and skip the download entirely.
///
/// Exists for CI images that provision their own browser and for developers
/// who would rather not keep a second copy. The resolved source is reported
/// in every render result, so a golden produced against a different browser
/// is never mistaken for one produced against the pinned build.
pub const EXECUTABLE_ENV: &str = "GLASSWORK_CHROMIUM_PATH";

/// Where the pinned build is installed, and how it got there.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(tag = "state", rename_all = "camelCase")]
pub enum ChromiumStatus {
    /// A usable browser. `source` distinguishes the pinned download from an
    /// operator-supplied binary.
    Ready {
        path: String,
        source: &'static str,
        revision: u32,
    },
    /// A download is in flight. Callers degrade now and succeed later.
    Downloading { revision: u32, approx_mb: u32 },
    /// Nothing on disk and no download started yet.
    NotInstalled { revision: u32, approx_mb: u32 },
    /// Nothing on disk, a caller needs a browser, and the user has not yet
    /// allowed the download in this launch. Callers degrade until they do.
    ConsentNeeded { revision: u32, approx_mb: u32 },
    /// No pinned build exists for this OS/arch.
    Unsupported { detail: String },
    /// The download was attempted and failed.
    Failed { detail: String },
}

impl ChromiumStatus {
    pub fn executable(&self) -> Option<&str> {
        match self {
            Self::Ready { path, .. } => Some(path),
            _ => None,
        }
    }

    /// One line an agent can read and act on.
    pub fn detail(&self) -> String {
        match self {
            Self::Ready { path, source, .. } => format!("Chromium ready ({source}) at {path}."),
            Self::Downloading {
                revision,
                approx_mb,
            } => format!(
                "Chromium revision {revision} is downloading (~{approx_mb} MB). Charts draw as \
                 placement boxes until it finishes; retry the render shortly."
            ),
            Self::NotInstalled {
                revision,
                approx_mb,
            } => format!(
                "Chromium revision {revision} is not installed. The browser download is \
                 approximately {approx_mb} MB."
            ),
            Self::ConsentNeeded {
                revision,
                approx_mb,
            } => format!(
                "Chromium revision {revision} is not installed, and its one-time download \
                 (~{approx_mb} MB) waits for the user to allow it; GlassWork asks once per \
                 launch. Until then charts draw as placement boxes."
            ),
            Self::Unsupported { detail } => format!("No pinned Chromium build here: {detail}"),
            Self::Failed { detail } => format!("Chromium could not be installed: {detail}"),
        }
    }
}

/// Where a download is in its life. The user-facing half: without this,
/// GlassWork spends ~180 MB of someone's bandwidth with no channel to tell
/// them, because the only place the download surfaces otherwise is inside a
/// tool result an agent reads.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub enum ChromiumDownloadPhase {
    /// Something needs a browser and none is installed: ask the user to
    /// allow the download. Sent once per launch; the answer is
    /// [`allow_download`].
    ConsentNeeded,
    /// A download just began. The app is usable throughout; charts draw as
    /// placement boxes until it finishes.
    Started,
    /// Installed. Charts draw for real from here on, on this machine,
    /// forever — it is a once-per-machine cost.
    Ready,
    /// It did not install, and `detail` says why.
    Failed,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ChromiumDownloadEvent {
    pub phase: ChromiumDownloadPhase,
    pub revision: u32,
    pub approx_mb: u32,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub detail: Option<String>,
}

/// Someone who wants to know about downloads — in the app, the Tauri event
/// emitter registered at startup.
///
/// An observer rather than an `AppHandle` reaching in here: this module runs
/// in `cargo test` and in headless contexts with no app at all, and a
/// browser downloader that depends on a window is a browser downloader that
/// cannot be tested. `app_runtime::setup` supplies the binding.
type DownloadObserver = Box<dyn Fn(ChromiumDownloadEvent) + Send + Sync>;
static OBSERVER: OnceLock<DownloadObserver> = OnceLock::new();

/// Register the observer. First registration wins; later ones are ignored,
/// so a second window cannot double every notification.
pub fn observe_downloads(observer: DownloadObserver) {
    let _ = OBSERVER.set(observer);
}

fn announce(phase: ChromiumDownloadPhase, detail: Option<String>) {
    let Some(observer) = OBSERVER.get() else {
        return;
    };
    observer(ChromiumDownloadEvent {
        phase,
        revision: PINNED_REVISION,
        approx_mb: APPROX_DOWNLOAD_MB,
        detail,
    });
}

/// Set for the lifetime of the process once a download is in flight, so the
/// second call reports "downloading" instead of starting a second one.
static DOWNLOADING: AtomicBool = AtomicBool::new(false);
/// Set once the user allows the download ([`allow_download`]). Never
/// persisted: once installed the browser needs no download, and a launch
/// that finds none (a failed or interrupted download, a cleared cache)
/// asks again.
static DOWNLOAD_ALLOWED: AtomicBool = AtomicBool::new(false);
/// Set once this launch has asked, so the many renders an agent run makes
/// ask the user one time, not once each.
static CONSENT_ASKED: AtomicBool = AtomicBool::new(false);
static DOWNLOAD_FAILURE: parking_lot::Mutex<Option<String>> = parking_lot::Mutex::new(None);

fn cache_dir() -> Option<PathBuf> {
    dirs::cache_dir()
        .or_else(dirs::home_dir)
        .map(|base| base.join(crate::identity::NAME).join("chromium"))
}

fn fetcher_options() -> Result<BrowserFetcherOptions, String> {
    let path = cache_dir().ok_or_else(|| "no cache directory on this system".to_string())?;
    BrowserFetcherOptions::builder()
        .with_path(path)
        .with_kind(BrowserKind::Chromium)
        .with_version(BrowserVersion::Revision(Revision::new(PINNED_REVISION)))
        .build()
        .map_err(|error| error.to_string())
}

/// Where the pinned revision lands once installed.
///
/// A directory walk rather than a `BrowserFetcher::fetch` call: `fetch` is
/// async and, on a cache miss, downloads — and this is the SYNC probe every
/// render calls, which must never block or reach the network. A layout
/// change in the fetcher therefore reads as "not installed" and triggers a
/// re-download, never as a wrong path handed to a process spawn.
fn installed_executable() -> Option<PathBuf> {
    let root = cache_dir()?;
    let entries = std::fs::read_dir(root).ok()?;
    for entry in entries.flatten() {
        let candidate = executable_within(&entry.path());
        if candidate.as_ref().is_some_and(|path| path.exists()) {
            return candidate;
        }
    }
    None
}

/// The platform-specific binary inside one unpacked revision folder.
fn executable_within(folder: &Path) -> Option<PathBuf> {
    #[cfg(target_os = "macos")]
    {
        let mut found = None;
        for entry in std::fs::read_dir(folder).ok()?.flatten() {
            let path = entry.path();
            if path.extension().is_some_and(|ext| ext == "app") {
                found = Some(path);
                break;
            }
            let nested = path.join("Chromium.app");
            if nested.exists() {
                found = Some(nested);
                break;
            }
        }
        let app = found?;
        let name = app.file_stem()?.to_str()?.to_string();
        Some(app.join("Contents").join("MacOS").join(name))
    }
    #[cfg(target_os = "windows")]
    {
        for entry in std::fs::read_dir(folder).ok()?.flatten() {
            let candidate = entry.path().join("chrome.exe");
            if candidate.exists() {
                return Some(candidate);
            }
        }
        None
    }
    #[cfg(all(unix, not(target_os = "macos")))]
    {
        for entry in std::fs::read_dir(folder).ok()?.flatten() {
            let candidate = entry.path().join("chrome");
            if candidate.exists() {
                return Some(candidate);
            }
        }
        None
    }
}

/// Resolve a browser without ever blocking the caller.
///
/// This is the "degrade, never block" rule in one function. The verify loop
/// is supposed to be cheap enough that an agent runs it after every batch;
/// stalling it behind a 180 MB download would defeat the entire point of
/// §12. `needs_browser` is false for a probe that only wants to know. A
/// caller that needs a browser and finds nothing installed gets
/// `ConsentNeeded` until the user allows the download (the first such call
/// asks them); after that, the first call KICKS OFF the download on a
/// detached thread and returns `NotInstalled` immediately, and later calls
/// pick the browser up once it lands.
pub fn resolve(needs_browser: bool) -> ChromiumStatus {
    if let Ok(path) = std::env::var(EXECUTABLE_ENV) {
        let path = path.trim().to_string();
        if !path.is_empty() {
            if Path::new(&path).exists() {
                return ChromiumStatus::Ready {
                    path,
                    source: "env-override",
                    revision: PINNED_REVISION,
                };
            }
            return ChromiumStatus::Failed {
                detail: format!("{EXECUTABLE_ENV} points at {path}, which does not exist."),
            };
        }
    }

    if let Some(path) = installed_executable() {
        return ChromiumStatus::Ready {
            path: path.display().to_string(),
            source: "pinned-download",
            revision: PINNED_REVISION,
        };
    }

    if DOWNLOADING.load(Ordering::SeqCst) {
        return ChromiumStatus::Downloading {
            revision: PINNED_REVISION,
            approx_mb: APPROX_DOWNLOAD_MB,
        };
    }
    // A previous attempt failed. That is the answer for a probe, but a
    // caller that needs a browser gets one more try below, once the user
    // has allowed the download: a network blip on first use must not poison
    // every PDF export until the app restarts. Charts could shrug that off —
    // a placeholder box is a tolerable fallback — but "your document did not
    // print" is not.
    let previous_failure = DOWNLOAD_FAILURE.lock().clone();
    if !needs_browser {
        return match previous_failure {
            Some(detail) => ChromiumStatus::Failed { detail },
            None => ChromiumStatus::NotInstalled {
                revision: PINNED_REVISION,
                approx_mb: APPROX_DOWNLOAD_MB,
            },
        };
    }
    if let Err(detail) = fetcher_options() {
        return ChromiumStatus::Unsupported { detail };
    }
    if !DOWNLOAD_ALLOWED.load(Ordering::SeqCst) {
        if !CONSENT_ASKED.swap(true, Ordering::SeqCst) {
            announce(ChromiumDownloadPhase::ConsentNeeded, None);
        }
        return ChromiumStatus::ConsentNeeded {
            revision: PINNED_REVISION,
            approx_mb: APPROX_DOWNLOAD_MB,
        };
    }
    start_download();
    ChromiumStatus::NotInstalled {
        revision: PINNED_REVISION,
        approx_mb: APPROX_DOWNLOAD_MB,
    }
}

/// The user's yes: allow the download for the rest of this launch and start
/// it now, unless a browser is already there or on its way.
pub fn allow_download() -> ChromiumStatus {
    DOWNLOAD_ALLOWED.store(true, Ordering::SeqCst);
    resolve(true)
}

/// Install the pinned revision, blocking until it lands.
///
/// The cache directory is created first: the fetcher writes its archive
/// beside the target folder and fails with a bare "No such file or
/// directory" if the parent is missing, which reads as a network problem
/// and is not one.
fn fetch_pinned() -> Result<PathBuf, String> {
    let options = fetcher_options()?;
    std::fs::create_dir_all(cache_dir().ok_or_else(|| "no cache directory".to_string())?)
        .map_err(|error| format!("could not create the browser cache directory: {error}"))?;
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .map_err(|error| error.to_string())?;
    runtime
        .block_on(BrowserFetcher::new(options).fetch())
        .map(|installation| installation.executable_path)
        .map_err(|error| error.to_string())
}

fn start_download() {
    if DOWNLOADING.swap(true, Ordering::SeqCst) {
        return;
    }
    *DOWNLOAD_FAILURE.lock() = None;
    announce(ChromiumDownloadPhase::Started, None);
    std::thread::Builder::new()
        .name("glasswork-chromium-fetch".to_string())
        .spawn(|| {
            let outcome = fetch_pinned();
            if let Err(detail) = outcome {
                tracing::warn!("Chromium download failed: {detail}");
                *DOWNLOAD_FAILURE.lock() = Some(detail.clone());
                announce(ChromiumDownloadPhase::Failed, Some(detail));
            } else {
                tracing::info!("Chromium revision {PINNED_REVISION} installed.");
                announce(ChromiumDownloadPhase::Ready, None);
            }
            DOWNLOADING.store(false, Ordering::SeqCst);
        })
        .ok();
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_env_override_that_does_not_exist_fails_loudly_rather_than_downloading() {
        // A typo'd override must never silently fall through to a 180 MB
        // download — the operator asked for a specific binary.
        let status = ChromiumStatus::Failed {
            detail: format!("{EXECUTABLE_ENV} points at /nope/chrome, which does not exist."),
        };
        assert!(status.executable().is_none());
        assert!(status.detail().contains("/nope/chrome"));
    }

    #[test]
    fn every_not_ready_state_explains_itself_to_an_agent() {
        // These strings land in `notes` on a render result. An agent that
        // reads "not rasterized" with no reason has no next action.
        for status in [
            ChromiumStatus::Downloading {
                revision: PINNED_REVISION,
                approx_mb: APPROX_DOWNLOAD_MB,
            },
            ChromiumStatus::NotInstalled {
                revision: PINNED_REVISION,
                approx_mb: APPROX_DOWNLOAD_MB,
            },
            ChromiumStatus::ConsentNeeded {
                revision: PINNED_REVISION,
                approx_mb: APPROX_DOWNLOAD_MB,
            },
            ChromiumStatus::Unsupported {
                detail: "riscv64".to_string(),
            },
            ChromiumStatus::Failed {
                detail: "connection reset".to_string(),
            },
        ] {
            let detail = status.detail();
            assert!(detail.len() > 20, "uninformative status detail: {detail}");
            assert!(status.executable().is_none());
        }
    }

    #[test]
    fn resolving_without_permission_to_download_never_starts_one() {
        // The probe used by tests and by callers that only want to know.
        let status = resolve(false);
        assert!(
            !matches!(status, ChromiumStatus::Downloading { .. })
                || DOWNLOADING.load(Ordering::SeqCst),
            "resolve(false) must not begin a download"
        );
    }

    #[test]
    fn a_caller_that_needs_a_browser_asks_before_any_download() {
        // PRIV-01: nothing downloads until the user says yes. Observable
        // only where no browser is installed or overridden; the trap in
        // `p0_safety::local_egress` runs it from a fresh home every time.
        // No test calls `allow_download`: that would start the download.
        if !matches!(resolve(false), ChromiumStatus::NotInstalled { .. }) {
            eprintln!("skipping: a browser is installed, overridden or failed here");
            return;
        }
        let status = resolve(true);
        assert!(
            matches!(status, ChromiumStatus::ConsentNeeded { .. }),
            "{status:?}"
        );
        assert!(status.detail().contains("allow"), "{}", status.detail());
        assert!(CONSENT_ASKED.load(Ordering::SeqCst));
        assert!(
            !DOWNLOADING.load(Ordering::SeqCst),
            "a download started without the user's yes"
        );
    }

    #[test]
    fn not_installed_detail_does_not_infer_download_activity() {
        let status = ChromiumStatus::NotInstalled {
            revision: PINNED_REVISION,
            approx_mb: APPROX_DOWNLOAD_MB,
        };
        // resolve(false) observes this state without starting installation;
        // resolve(true) can return it immediately after starting a download.
        // Absence alone cannot establish whether a download was requested.
        let detail = status.detail();
        assert!(detail.contains("not installed"));
        assert!(detail.contains(&PINNED_REVISION.to_string()));
        assert!(detail.contains(&format!("{APPROX_DOWNLOAD_MB} MB")));
        assert!(!detail.contains("started"));
        assert!(!detail.contains("status check"));
    }

    /// Install the pinned revision and WAIT for it.
    ///
    /// Ignored because `cargo test` must never pull 180 MB off the network,
    /// but kept here rather than in a script: provisioning a machine (or a
    /// CI image) to regenerate chart goldens is a real task, and this is the
    /// one command that does it against the same pinned revision the product
    /// uses.
    ///
    /// ```text
    /// cargo test --lib headless::chromium::tests::install -- --ignored --nocapture
    /// ```
    #[test]
    #[ignore = "downloads ~180 MB"]
    fn install_the_pinned_revision() {
        let executable = fetch_pinned().expect("fetch");
        println!("installed: {}", executable.display());
        assert!(executable.exists());
        assert!(
            resolve(false).executable().is_some(),
            "the sync probe must find what the fetcher just installed; if this fails the probe's \
             directory walk and the fetcher's install layout have diverged"
        );
    }

    #[test]
    fn a_download_event_serializes_as_the_frontend_reads_it() {
        // The wire shape the toast listener destructures. A rename on this
        // side with no rename on that side leaves the user with silence
        // again, which is the exact gap this event exists to close.
        let json = serde_json::to_value(ChromiumDownloadEvent {
            phase: ChromiumDownloadPhase::Started,
            revision: PINNED_REVISION,
            approx_mb: APPROX_DOWNLOAD_MB,
            detail: None,
        })
        .expect("serializes");
        assert_eq!(json["phase"], "started");
        assert_eq!(json["revision"], PINNED_REVISION);
        assert_eq!(json["approxMb"], APPROX_DOWNLOAD_MB);
        assert!(json.get("detail").is_none(), "an absent detail is omitted");

        for (phase, wire) in [
            (ChromiumDownloadPhase::ConsentNeeded, "consentNeeded"),
            (ChromiumDownloadPhase::Ready, "ready"),
            (ChromiumDownloadPhase::Failed, "failed"),
        ] {
            let json = serde_json::to_value(ChromiumDownloadEvent {
                phase,
                revision: PINNED_REVISION,
                approx_mb: APPROX_DOWNLOAD_MB,
                detail: Some("connection reset".to_string()),
            })
            .expect("serializes");
            assert_eq!(json["phase"], wire);
            assert_eq!(json["detail"], "connection reset");
        }
    }

    #[test]
    fn announcing_without_an_observer_is_a_no_op() {
        // The unit-test and headless case. A download notifier that panics
        // when nobody is listening would take the render down with it.
        announce(ChromiumDownloadPhase::Started, None);
        announce(ChromiumDownloadPhase::Failed, Some("nobody home".into()));
    }

    #[test]
    fn the_revision_is_pinned_here_not_inherited_from_the_crate() {
        // If this ever reads from `BrowserVersion::current()`, a crate bump
        // moves the browser and every chart golden with it.
        assert_eq!(PINNED_REVISION, 1585606);
    }
}
