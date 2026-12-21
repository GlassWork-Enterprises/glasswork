//! Runtime-neutral control for potentially long spreadsheet operations.
//!
//! The spreadsheet core reports domain phases and observes cancellation,
//! deadlines, and resource limits through this type. Adapters such as Tauri
//! translate those events for their UI; the core never depends on a window,
//! event bus, or async runtime.

use std::fmt;
use std::sync::{
    atomic::{AtomicBool, Ordering},
    Arc,
};
use std::time::Instant;

use serde::Serialize;

/// Stable phases shared by open, edit, verification, render, and export.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "kebab-case")]
pub enum SpreadsheetOperationPhase {
    Opening,
    Parsing,
    Importing,
    Indexing,
    Calculating,
    Applying,
    Checking,
    Rendering,
    Exporting,
    Committing,
    Completed,
}

impl SpreadsheetOperationPhase {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Opening => "opening",
            Self::Parsing => "parsing",
            Self::Importing => "importing",
            Self::Indexing => "indexing",
            Self::Calculating => "calculating",
            Self::Applying => "applying",
            Self::Checking => "checking",
            Self::Rendering => "rendering",
            Self::Exporting => "exporting",
            Self::Committing => "committing",
            Self::Completed => "completed",
        }
    }
}

/// One bounded progress observation. `total` is absent when the source does
/// not expose it honestly; consumers must not synthesize a percentage.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SpreadsheetOperationProgress {
    pub phase: SpreadsheetOperationPhase,
    pub completed: Option<u64>,
    pub total: Option<u64>,
    pub message: String,
}

/// Expanded-bytes ceiling for a spreadsheet package, matching the OOXML
/// sibling engines (`glass_opc::PackageLimits::max_expanded_bytes`).
///
/// This is a DEFAULT rather than something callers pass, because as an opt-in
/// it was never opted into: every construction in the tree was
/// `SpreadsheetOperationLimits::default()`, so `check_uncompressed_zip_bytes`
/// existed, was called on the xlsx import path, and always passed. A safety
/// knob wired to nothing reads as protection that is not there, and it left
/// workbook import as the one package reader with no bound on expansion while
/// docx and pptx both had one.
pub const DEFAULT_MAX_UNCOMPRESSED_ZIP_BYTES: u64 = 512 * 1024 * 1024;

/// Named limits callers may tighten. `None` means the core's format or
/// operation-specific invariant is the only limit; it never means an
/// implementation may allocate without bound.
#[derive(Debug, Clone)]
pub struct SpreadsheetOperationLimits {
    pub max_occupied_cells: Option<u64>,
    pub max_formula_cells: Option<u64>,
    pub max_uncompressed_zip_bytes: Option<u64>,
    pub deadline: Option<Instant>,
}

impl Default for SpreadsheetOperationLimits {
    fn default() -> Self {
        Self {
            max_occupied_cells: None,
            max_formula_cells: None,
            // Bounded by default: see the const above for why this is not a
            // caller's decision.
            max_uncompressed_zip_bytes: Some(DEFAULT_MAX_UNCOMPRESSED_ZIP_BYTES),
            deadline: None,
        }
    }
}

/// A cheap clonable cancellation signal suitable for sync parser and engine
/// code. Cancellation is cooperative and observed at explicit safe points.
#[derive(Debug, Clone, Default)]
pub struct SpreadsheetCancellationToken(Arc<AtomicBool>);

impl SpreadsheetCancellationToken {
    pub(crate) fn from_flag(flag: Arc<AtomicBool>) -> Self {
        Self(flag)
    }

    pub fn cancel(&self) {
        self.0.store(true, Ordering::Release);
    }

    pub fn is_cancelled(&self) -> bool {
        self.0.load(Ordering::Acquire)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SpreadsheetOperationAbortKind {
    Cancelled,
    DeadlineExceeded,
    ResourceLimit,
}

/// Structured abort propagated by every controlled spreadsheet operation.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SpreadsheetOperationAbort {
    pub kind: SpreadsheetOperationAbortKind,
    pub code: &'static str,
    pub message: String,
}

impl fmt::Display for SpreadsheetOperationAbort {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(formatter, "{}: {}", self.code, self.message)
    }
}

impl std::error::Error for SpreadsheetOperationAbort {}

type ProgressSink = Arc<dyn Fn(SpreadsheetOperationProgress) + Send + Sync + 'static>;

/// One explicit control object for a complete workbook operation.
#[derive(Clone, Default)]
pub struct SpreadsheetOperationContext {
    cancellation: SpreadsheetCancellationToken,
    limits: SpreadsheetOperationLimits,
    progress: Option<ProgressSink>,
}

impl fmt::Debug for SpreadsheetOperationContext {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter
            .debug_struct("SpreadsheetOperationContext")
            .field("cancelled", &self.cancellation.is_cancelled())
            .field("limits", &self.limits)
            .field("has_progress_sink", &self.progress.is_some())
            .finish()
    }
}

impl SpreadsheetOperationContext {
    pub fn new(
        cancellation: SpreadsheetCancellationToken,
        limits: SpreadsheetOperationLimits,
    ) -> Self {
        Self {
            cancellation,
            limits,
            progress: None,
        }
    }

    pub fn with_progress(
        mut self,
        progress: impl Fn(SpreadsheetOperationProgress) + Send + Sync + 'static,
    ) -> Self {
        self.progress = Some(Arc::new(progress));
        self
    }

    pub fn limits(&self) -> &SpreadsheetOperationLimits {
        &self.limits
    }

    pub fn checkpoint(&self) -> Result<(), SpreadsheetOperationAbort> {
        if self.cancellation.is_cancelled() {
            return Err(SpreadsheetOperationAbort {
                kind: SpreadsheetOperationAbortKind::Cancelled,
                code: "spreadsheet_operation_cancelled",
                message: "The spreadsheet operation was cancelled before commit.".to_string(),
            });
        }
        if self
            .limits
            .deadline
            .is_some_and(|deadline| Instant::now() >= deadline)
        {
            return Err(SpreadsheetOperationAbort {
                kind: SpreadsheetOperationAbortKind::DeadlineExceeded,
                code: "spreadsheet_operation_deadline_exceeded",
                message: "The spreadsheet operation exceeded its deadline before commit."
                    .to_string(),
            });
        }
        Ok(())
    }

    pub fn check_occupied_cells(&self, occupied: u64) -> Result<(), SpreadsheetOperationAbort> {
        self.checkpoint()?;
        if let Some(limit) = self.limits.max_occupied_cells {
            if occupied > limit {
                return Err(SpreadsheetOperationAbort {
                    kind: SpreadsheetOperationAbortKind::ResourceLimit,
                    code: "spreadsheet_occupied_cell_limit",
                    message: format!(
                        "The workbook contains more than the configured {limit} occupied cells."
                    ),
                });
            }
        }
        Ok(())
    }

    pub fn check_formula_cells(&self, formulas: u64) -> Result<(), SpreadsheetOperationAbort> {
        self.checkpoint()?;
        if let Some(limit) = self.limits.max_formula_cells {
            if formulas > limit {
                return Err(SpreadsheetOperationAbort {
                    kind: SpreadsheetOperationAbortKind::ResourceLimit,
                    code: "spreadsheet_formula_cell_limit",
                    message: format!(
                        "The workbook contains more than the configured {limit} formula cells."
                    ),
                });
            }
        }
        Ok(())
    }

    pub fn check_uncompressed_zip_bytes(
        &self,
        bytes: u64,
    ) -> Result<(), SpreadsheetOperationAbort> {
        self.checkpoint()?;
        if let Some(limit) = self.limits.max_uncompressed_zip_bytes {
            if bytes > limit {
                return Err(SpreadsheetOperationAbort {
                    kind: SpreadsheetOperationAbortKind::ResourceLimit,
                    code: "spreadsheet_uncompressed_zip_limit",
                    message: format!(
                        "The workbook expands beyond the configured {limit} uncompressed bytes."
                    ),
                });
            }
        }
        Ok(())
    }

    pub fn report(
        &self,
        phase: SpreadsheetOperationPhase,
        completed: Option<u64>,
        total: Option<u64>,
        message: impl Into<String>,
    ) -> Result<(), SpreadsheetOperationAbort> {
        self.checkpoint()?;
        if let Some(progress) = &self.progress {
            progress(SpreadsheetOperationProgress {
                phase,
                completed,
                total,
                message: message.into(),
            });
        }
        Ok(())
    }

    /// Emit the terminal progress state after the caller's atomic commit.
    ///
    /// Cancellation is intentionally not checked here: once the durable
    /// commit has succeeded, reporting the operation as cancelled would lie
    /// to callers even though the workbook changed.
    pub fn report_committed(
        &self,
        completed: Option<u64>,
        total: Option<u64>,
        message: impl Into<String>,
    ) {
        if let Some(progress) = &self.progress {
            progress(SpreadsheetOperationProgress {
                phase: SpreadsheetOperationPhase::Completed,
                completed,
                total,
                message: message.into(),
            });
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use parking_lot::Mutex;
    use std::time::Duration;

    #[test]
    fn cancellation_and_limits_return_stable_abort_codes() {
        let token = SpreadsheetCancellationToken::default();
        let context = SpreadsheetOperationContext::new(
            token.clone(),
            SpreadsheetOperationLimits {
                max_occupied_cells: Some(10),
                ..SpreadsheetOperationLimits::default()
            },
        );
        let limit = context.check_occupied_cells(11).unwrap_err();
        assert_eq!(limit.kind, SpreadsheetOperationAbortKind::ResourceLimit);
        assert_eq!(limit.code, "spreadsheet_occupied_cell_limit");

        token.cancel();
        let cancelled = context.checkpoint().unwrap_err();
        assert_eq!(cancelled.kind, SpreadsheetOperationAbortKind::Cancelled);
        assert_eq!(cancelled.code, "spreadsheet_operation_cancelled");
    }

    #[test]
    fn deadline_and_progress_are_explicit() {
        let observations = Arc::new(Mutex::new(Vec::new()));
        let captured = observations.clone();
        let context = SpreadsheetOperationContext::default().with_progress(move |progress| {
            captured.lock().push(progress);
        });
        context
            .report(
                SpreadsheetOperationPhase::Importing,
                Some(4),
                Some(10),
                "Importing cells",
            )
            .unwrap();
        assert_eq!(observations.lock().len(), 1);

        let expired = SpreadsheetOperationContext::new(
            SpreadsheetCancellationToken::default(),
            SpreadsheetOperationLimits {
                deadline: Some(Instant::now() - Duration::from_millis(1)),
                ..SpreadsheetOperationLimits::default()
            },
        );
        assert_eq!(
            expired.checkpoint().unwrap_err().kind,
            SpreadsheetOperationAbortKind::DeadlineExceeded
        );
    }
}
