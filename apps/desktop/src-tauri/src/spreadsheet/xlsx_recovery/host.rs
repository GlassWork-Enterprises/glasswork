//! Host-only snapshot and strict read-only import validation. No model writes.
use super::package::{publish_new_copy, recover_copy_bytes, Publication, RecoveredCopy};
use sha2::{Digest, Sha256};
use std::{
    fs::{File, Metadata},
    io::{Read, Write},
    path::{Path, PathBuf},
};

pub(crate) struct CapturedSource {
    path: PathBuf,
    metadata: Metadata,
    bytes: Vec<u8>,
    pub extension: String,
}

fn same_identity(a: &Metadata, b: &Metadata) -> bool {
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        a.dev() == b.dev()
            && a.ino() == b.ino()
            && a.len() == b.len()
            && a.modified().ok() == b.modified().ok()
    }
    #[cfg(not(unix))]
    {
        a.is_file()
            && b.is_file()
            && a.len() == b.len()
            && a.modified().ok() == b.modified().ok()
            && a.created().ok() == b.created().ok()
    }
}

impl CapturedSource {
    pub(crate) fn read(path: &Path) -> Result<Self, String> {
        let extension = path
            .extension()
            .and_then(|x| x.to_str())
            .unwrap_or("")
            .to_ascii_lowercase();
        if !matches!(extension.as_str(), "xlsx" | "xlsm") {
            return Err("Recovery supports XLSX and XLSM workbooks only.".into());
        }
        if !std::fs::metadata(path)
            .map_err(|_| "Could not inspect the selected workbook.")?
            .is_file()
        {
            return Err("Select a regular workbook file for recovery.".into());
        }
        let mut file = File::open(path).map_err(|_| "Could not read the selected workbook.")?;
        let before = file
            .metadata()
            .map_err(|_| "Could not inspect the workbook.")?;
        if !before.is_file() || before.len() > 32 * 1024 * 1024 {
            return Err("Workbook is not eligible for bounded recovery.".into());
        }
        let mut bytes = Vec::new();
        Read::by_ref(&mut file)
            .take(32 * 1024 * 1024 + 1)
            .read_to_end(&mut bytes)
            .map_err(|_| "Could not read the selected workbook.")?;
        let after = file
            .metadata()
            .map_err(|_| "Could not recheck the workbook.")?;
        if bytes.len() > 32 * 1024 * 1024
            || !same_identity(&before, &after)
            || bytes.len() as u64 != after.len()
        {
            return Err("Workbook changed while it was being read. Select it again.".into());
        }
        let captured = Self {
            path: path.to_path_buf(),
            metadata: after,
            bytes,
            extension,
        };
        captured.require_unchanged()?;
        Ok(captured)
    }
    pub(crate) fn require_unchanged(&self) -> Result<(), String> {
        let current = Self::read_current(&self.path)?;
        if !same_identity(&self.metadata, &current.0)
            || Sha256::digest(&self.bytes) != Sha256::digest(&current.1)
        {
            return Err("Workbook changed during recovery. No recovery copy was published; select the workbook again.".into());
        }
        Ok(())
    }
    fn read_current(path: &Path) -> Result<(Metadata, Vec<u8>), String> {
        let mut f =
            File::open(path).map_err(|_| "The original workbook is no longer available.")?;
        let a = f
            .metadata()
            .map_err(|_| "Could not recheck the original workbook.")?;
        if !a.is_file() || a.len() > 32 * 1024 * 1024 {
            return Err("Original workbook changed.".into());
        }
        let mut b = Vec::new();
        Read::by_ref(&mut f)
            .take(32 * 1024 * 1024 + 1)
            .read_to_end(&mut b)
            .map_err(|_| "Could not recheck original workbook bytes.")?;
        let after = f
            .metadata()
            .map_err(|_| "Could not recheck original workbook identity.")?;
        if !same_identity(&a, &after) || b.len() > 32 * 1024 * 1024 || b.len() as u64 != after.len()
        {
            return Err("Original workbook changed.".into());
        }
        Ok((after, b))
    }
    pub(crate) fn recover(&self) -> Result<RecoveredCopy, String> {
        self.require_unchanged()?;
        recover_copy_bytes(&self.bytes, true, |bytes| {
            strict_validate(bytes, &self.extension)
        })
    }
    pub(crate) fn publish(
        &self,
        copy: &RecoveredCopy,
        destination: &Path,
    ) -> Result<Publication, String> {
        if copy.source_sha256() != format!("{:x}", Sha256::digest(&self.bytes)) {
            return Err("Recovery output does not belong to this captured source.".into());
        }
        if !destination
            .extension()
            .and_then(|x| x.to_str())
            .is_some_and(|x| x.eq_ignore_ascii_case(&self.extension))
        {
            return Err("Keep the original XLSX or XLSM file type for the recovered copy.".into());
        }
        self.require_unchanged()?;
        publish_new_copy(copy, destination)
    }
}

fn strict_validate(bytes: &[u8], extension: &str) -> Result<(), String> {
    let mut snapshot = tempfile::Builder::new()
        .prefix("glasswork-recovery-validation-")
        .suffix(&format!(".{extension}"))
        .tempfile()
        .map_err(|_| "Could not stage recovery validation.")?;
    snapshot
        .write_all(bytes)
        .map_err(|_| "Could not stage recovery bytes.")?;
    snapshot
        .flush()
        .map_err(|_| "Could not finish staging recovery bytes.")?;
    let context = crate::spreadsheet::operation::SpreadsheetOperationContext::default();
    let plan = crate::spreadsheet::plan_xlsx_stream(snapshot.path(), &context)?;
    crate::spreadsheet::stream_xlsx_cells(snapshot.path(), &plan, &context, &mut |_| Ok(()))?;
    Ok(())
}

pub struct WorkbookRecoveryReceipt {
    pub changed_parts: Vec<String>,
    pub source_sha256: String,
    pub durability_uncertain: bool,
}

/// Explicit caller-selected recovery only, never an ordinary-import fallback.
pub fn recover_workbook_copy_to_new_path(
    source: &Path,
    destination: &Path,
) -> Result<WorkbookRecoveryReceipt, String> {
    let captured = CapturedSource::read(source)?;
    let copy = captured.recover()?;
    let publication = captured.publish(&copy, destination)?;
    Ok(WorkbookRecoveryReceipt {
        changed_parts: copy.changed_parts().to_vec(),
        source_sha256: copy.source_sha256().to_owned(),
        durability_uncertain: publication == Publication::PublishedDurabilityUncertain,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn stale_or_missing_source_refuses_without_changing_destination() {
        let dir = tempfile::tempdir().unwrap();
        let source = dir.path().join("source.xlsx");
        std::fs::write(&source, b"synthetic source").unwrap();
        let captured = CapturedSource::read(&source).unwrap();
        std::fs::write(&source, b"changed source!").unwrap();
        assert!(captured.require_unchanged().is_err());
        std::fs::remove_file(&source).unwrap();
        assert!(captured.require_unchanged().is_err());
    }
    #[test]
    fn source_changed_after_validation_refuses_before_publication() {
        let dir = tempfile::tempdir().unwrap();
        let source = dir.path().join("source.xlsx");
        std::fs::write(&source, include_bytes!("fixtures/valid-deflate.xlsx")).unwrap();
        let captured = CapturedSource::read(&source).unwrap();
        let copy = captured.recover().expect("strict recovery validation");
        std::fs::write(&source, b"synthetic external replacement").unwrap();
        let destination = dir.path().join("recovered.xlsx");
        assert!(captured.publish(&copy, &destination).is_err());
        assert!(!destination.exists());
        assert_eq!(
            std::fs::read(&source).unwrap(),
            b"synthetic external replacement"
        );
    }
}
