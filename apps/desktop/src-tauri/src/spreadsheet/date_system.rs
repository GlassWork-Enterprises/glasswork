//! Workbook-wide date epoch admission. Never infer dates from number formats.
use super::operation::SpreadsheetOperationContext;
use crate::storage::spreadsheet_model;
use quick_xml::{events::Event, name::ResolveResult, NsReader};
use std::path::Path;

pub(crate) use crate::storage::spreadsheet_model::DATE_SYSTEM_METADATA_KEY as METADATA_KEY;
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum WorkbookDateSystem {
    Excel1900,
    Excel1904,
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DateSystemError {
    Unsupported1904,
    Unverified,
}
impl std::fmt::Display for DateSystemError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(match self {
            Self::Unsupported1904 => "GW-DATE-SYSTEM-1904: This workbook uses Excel's 1904 date system, which GlassWork cannot yet calculate or export safely. The original was not changed. Use another spreadsheet application or a separately verified compatible copy; do not just toggle the date-system setting.",
            Self::Unverified => "GW-DATE-SYSTEM-UNVERIFIED: The workbook date system could not be verified. Editing, calculation and export are paused to protect its dates. Restore the retained original or use another spreadsheet application. Nothing was written by this action.",
        })
    }
}
impl std::error::Error for DateSystemError {}
impl WorkbookDateSystem {
    pub(crate) fn require_supported(self) -> Result<(), DateSystemError> {
        match self {
            Self::Excel1900 => Ok(()),
            Self::Excel1904 => Err(DateSystemError::Unsupported1904),
        }
    }
    pub(crate) fn flag(self) -> &'static str {
        match self {
            Self::Excel1900 => "1900",
            Self::Excel1904 => "1904",
        }
    }
}

pub(crate) fn parse(xml: &str) -> Result<WorkbookDateSystem, DateSystemError> {
    let mut reader = NsReader::from_str(xml);
    let mut depth = 0usize;
    let mut root = false;
    let mut found = false;
    let mut epoch = WorkbookDateSystem::Excel1900;
    loop {
        let (namespace, event) = reader
            .read_resolved_event()
            .map_err(|_| DateSystemError::Unverified)?;
        let native = matches!(namespace, ResolveResult::Bound(n) if matches!(n.as_ref(), b"http://schemas.openxmlformats.org/spreadsheetml/2006/main" | b"http://purl.oclc.org/ooxml/spreadsheetml/main"));
        match event {
            Event::Start(ref e) | Event::Empty(ref e) => {
                if depth == 0 {
                    if root || !native || e.local_name().as_ref() != b"workbook" {
                        return Err(DateSystemError::Unverified);
                    }
                    root = true;
                } else if depth == 1 && native && e.local_name().as_ref() == b"workbookPr" {
                    if found {
                        return Err(DateSystemError::Unverified);
                    }
                    found = true;
                    for attr in e.attributes() {
                        let attr = attr.map_err(|_| DateSystemError::Unverified)?;
                        if attr.key.as_ref() == b"date1904" {
                            let value = attr
                                .normalized_value(quick_xml::XmlVersion::Implicit1_0)
                                .map_err(|_| DateSystemError::Unverified)?;
                            epoch = match value.trim() {
                                "1" | "true" => WorkbookDateSystem::Excel1904,
                                "0" | "false" => WorkbookDateSystem::Excel1900,
                                _ => return Err(DateSystemError::Unverified),
                            };
                        }
                    }
                }
                if matches!(event, Event::Start(_)) {
                    depth += 1;
                }
            }
            Event::End(_) => {
                depth = depth.checked_sub(1).ok_or(DateSystemError::Unverified)?;
            }
            Event::Eof => break,
            _ => {}
        }
    }
    if !root || depth != 0 {
        return Err(DateSystemError::Unverified);
    }
    Ok(epoch)
}

pub(crate) fn package(path: &Path) -> Result<WorkbookDateSystem, DateSystemError> {
    let mut zip =
        super::package_budget::open_package(path, &SpreadsheetOperationContext::default())
            .map_err(|_| DateSystemError::Unverified)?;
    let xml = crate::ooxml::zip_text(&mut zip, "xl/workbook.xml")
        .map_err(|_| DateSystemError::Unverified)?;
    parse(&xml)
}

/// Newly imported workbooks carry a checked immutable flag. Any recorded
/// retained package is also checked; a flag cannot override contrary evidence.
/// Never substitute the mutable user source path for the retained original.
/// No flag AND no recorded package means unknown legacy provenance: not covered.
pub(crate) fn require_model(model_id: &str) -> Result<(), DateSystemError> {
    if let Some(flag) = spreadsheet_model::model_date_system_flag(model_id)
        .map_err(|_| DateSystemError::Unverified)?
    {
        match flag.as_str() {
            "1900" => {}
            "1904" => return Err(DateSystemError::Unsupported1904),
            _ => return Err(DateSystemError::Unverified),
        }
    }
    let Some(path) = spreadsheet_model::model_recorded_source_package(model_id)
        .map_err(|_| DateSystemError::Unverified)?
    else {
        return Ok(());
    };
    // A missing/mutated recorded original cannot establish a safe epoch.
    let record =
        spreadsheet_model::get_model_record(model_id).map_err(|_| DateSystemError::Unverified)?;
    if let Some(expected) = record.source_hash {
        if spreadsheet_model::source_file_hash(Path::new(&path)).as_deref()
            != Some(expected.as_str())
        {
            return Err(DateSystemError::Unverified);
        }
    }
    package(Path::new(&path))?.require_supported()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::spreadsheet::{
        export::{export_model_artifact, ModelExportError, ModelExportRequest},
        ops::SpreadsheetModelOperation,
    };
    use crate::storage::artifact_versions::ArtifactPublication;
    use std::{
        collections::BTreeMap,
        fs,
        io::{Read, Write},
    };

    fn xml(properties: &str) -> String {
        format!(
            r#"<workbook xmlns="http://schemas.openxmlformats.org/spreadsheetml/2006/main">{properties}<sheets/></workbook>"#
        )
    }
    #[test]
    fn epoch_boolean_and_namespace_controls() {
        for property in [
            "",
            "<workbookPr/>",
            "<workbookPr date1904='0'/>",
            "<workbookPr date1904='false'></workbookPr>",
        ] {
            assert_eq!(parse(&xml(property)), Ok(WorkbookDateSystem::Excel1900));
        }
        for value in ["1", "true", " true "] {
            assert_eq!(
                parse(&xml(&format!("<workbookPr date1904='{value}'/>"))),
                Ok(WorkbookDateSystem::Excel1904)
            );
        }
        assert_eq!(
            parse(
                r#"<s:workbook xmlns:s="http://schemas.openxmlformats.org/spreadsheetml/2006/main"><s:workbookPr date1904="true"/></s:workbook>"#
            ),
            Ok(WorkbookDateSystem::Excel1904)
        );
        assert_eq!(
            parse(
                r#"<s:workbook xmlns:s="http://purl.oclc.org/ooxml/spreadsheetml/main"><s:workbookPr date1904="1"/></s:workbook>"#
            ),
            Ok(WorkbookDateSystem::Excel1904)
        );
        assert_eq!(
            parse(&xml(
                "<x:workbookPr xmlns:x='urn:unrelated' date1904='true'/>"
            )),
            Ok(WorkbookDateSystem::Excel1900)
        );
        for property in [
            "<workbookPr date1904='TRUE'/>",
            "<workbookPr date1904='bad'/>",
            "<workbookPr date1904='0' date1904='1'/>",
            "<workbookPr/><workbookPr date1904='1'/>",
        ] {
            assert!(parse(&xml(property)).is_err());
        }
    }

    fn fixture(path: &Path, epoch: bool, value: Option<&str>) {
        let bytes: &[u8] = if epoch {
            include_bytes!("../../tests/fixtures/date-epoch-1904.xlsx")
        } else {
            include_bytes!("../../tests/fixtures/date-epoch-1900.xlsx")
        };
        let mut zip = zip::ZipArchive::new(std::io::Cursor::new(bytes)).unwrap();
        let mut out = zip::ZipWriter::new(fs::File::create(path).unwrap());
        for i in 0..zip.len() {
            let mut entry = zip.by_index(i).unwrap();
            let name = entry.name().unwrap().into_owned();
            let mut data = Vec::new();
            entry.read_to_end(&mut data).unwrap();
            if name == "xl/workbook.xml" {
                let text = String::from_utf8(data).unwrap();
                let attr = if epoch {
                    "date1904=\"1\""
                } else {
                    "date1904=\"0\""
                };
                data = text
                    .replace(
                        attr,
                        &value
                            .map(|v| format!("date1904=\"{v}\""))
                            .unwrap_or_default(),
                    )
                    .into_bytes();
            }
            out.start_file(name, zip::write::SimpleFileOptions::default())
                .unwrap();
            out.write_all(&data).unwrap();
        }
        out.finish().unwrap();
    }
    fn import(
        root: &Path,
        path: &Path,
    ) -> Result<spreadsheet_model::SpreadsheetModelCreated, String> {
        crate::spreadsheet::import_spreadsheet_file_streaming(
            crate::spreadsheet::SpreadsheetFileImportRequest {
                model_root: root,
                path,
                project_id: None,
                session_id: None,
                title: "Epoch safety".into(),
            },
            &SpreadsheetOperationContext::default(),
        )
        .map(|x| x.unwrap())
    }
    fn export(
        model_id: &str,
        path: &Path,
        format: &str,
        confirm: bool,
    ) -> Result<super::super::export::ModelExportReceipt, ModelExportError> {
        export_model_artifact(
            path,
            ModelExportRequest {
                model_id,
                snapshot_id: None,
                sheet_name: None,
                format,
                confirm_rebuild: confirm,
            },
            ArtifactPublication::Replace,
            &SpreadsheetOperationContext::default(),
            |_| Ok(()),
        )
    }
    fn init() {
        let _ = crate::storage::db::init_with_connection(
            rusqlite::Connection::open_in_memory().unwrap(),
        );
    }
    fn legacy(root: &Path, source: Option<&Path>, flag: Option<&str>) -> String {
        let mut metadata = BTreeMap::new();
        if let Some(flag) = flag {
            metadata.insert(METADATA_KEY.into(), flag.into());
        }
        spreadsheet_model::create_model(
            root,
            spreadsheet_model::SpreadsheetModelCreateInput {
                project_id: None,
                session_id: None,
                title: "Legacy epoch".into(),
                source_path: source.map(|p| p.to_string_lossy().into_owned()),
                format: "xlsx".into(),
                sheets: vec![spreadsheet_model::SpreadsheetModelSheetInput {
                    name: "Model".into(),
                    rows: vec![vec!["1".into()]],
                    formulas: BTreeMap::new(),
                    number_formats: BTreeMap::new(),
                    start_row: Some(1),
                    start_column: Some(1),
                }],
                sources: vec![],
                imported_metadata: metadata,
            },
        )
        .unwrap()
        .model_id
    }
    #[test]
    fn real_1904_import_refuses_before_model_directory_or_events() {
        init();
        let temp = tempfile::tempdir().unwrap();
        for value in ["1", "true"] {
            let source = temp.path().join(format!("input-{value}.xlsx"));
            fixture(&source, true, Some(value));
            let bytes = fs::read(&source).unwrap();
            let models = temp.path().join(format!("models-{value}"));
            let error = import(&models, &source).unwrap_err();
            assert!(error.starts_with("GW-DATE-SYSTEM-1904:"), "{error}");
            assert!(!models.exists());
            assert_eq!(fs::read(&source).unwrap(), bytes);
        }
    }
    #[test]
    fn real_1900_default_and_false_import_calc_and_retained_export_work() {
        init();
        let temp = tempfile::tempdir().unwrap();
        for (i, value) in [None, Some("0"), Some("false")].iter().enumerate() {
            let source = temp.path().join(format!("input-{i}.xlsx"));
            fixture(&source, false, *value);
            let before = fs::read(&source).unwrap();
            let model = import(&temp.path().join(format!("models-{i}")), &source).unwrap();
            assert_eq!(
                spreadsheet_model::model_date_system_flag(&model.model_id)
                    .unwrap()
                    .as_deref(),
                Some("1900")
            );
            crate::spreadsheet::warm_session(&model.model_id).unwrap();
            crate::spreadsheet::apply_operations(
                &model.model_id,
                "user",
                vec![SpreadsheetModelOperation::SetCell {
                    sheet: "Model".into(),
                    cell: "B3".into(),
                    value: Some(serde_json::json!(145)),
                    formula: None,
                }],
            )
            .unwrap();
            let path = temp.path().join(format!("saved-{i}.xlsx"));
            let receipt = export(&model.model_id, &path, "xlsx", false).unwrap();
            assert!(
                receipt.message.starts_with("Lossless in-place export:"),
                "{}",
                receipt.message
            );
            assert!(path.exists());
            assert_eq!(fs::read(source).unwrap(), before);
        }
    }
    #[test]
    fn preexisting_retained_1904_blocks_calc_edits_and_all_export_controls() {
        init();
        let temp = tempfile::tempdir().unwrap();
        let source = temp.path().join("legacy.xlsx");
        fixture(&source, true, Some("1"));
        let before = fs::read(&source).unwrap();
        let model = legacy(&temp.path().join("models"), Some(&source), None);
        let retained = spreadsheet_model::model_recorded_source_package(&model)
            .unwrap()
            .unwrap();
        let retained_bytes = fs::read(&retained).unwrap();
        let batches = spreadsheet_model::model_applied_batches(&model).unwrap();
        let error = crate::spreadsheet::warm_session(&model).unwrap_err();
        assert_eq!(
            error.downcast_ref::<DateSystemError>(),
            Some(&DateSystemError::Unsupported1904)
        );
        for op in [
            SpreadsheetModelOperation::SetCell {
                sheet: "Model".into(),
                cell: "A1".into(),
                value: Some(serde_json::json!(2)),
                formula: None,
            },
            SpreadsheetModelOperation::AddComment {
                sheet: "Model".into(),
                cell: "A1".into(),
                body: "test".into(),
                author: None,
            },
        ] {
            assert!(
                crate::spreadsheet::apply_operations(&model, "user", vec![op])
                    .unwrap_err()
                    .to_string()
                    .starts_with("GW-DATE-SYSTEM-1904:")
            );
        }
        for format in ["xlsx", "csv"] {
            for confirm in [false, true] {
                let new = temp.path().join(format!("new-{format}-{confirm}.{format}"));
                assert!(matches!(
                    export(&model, &new, format, confirm),
                    Err(ModelExportError::DateSystem(
                        DateSystemError::Unsupported1904
                    ))
                ));
                assert!(!new.exists());
                let existing = temp
                    .path()
                    .join(format!("existing-{format}-{confirm}.{format}"));
                fs::write(&existing, b"protected destination").unwrap();
                assert!(export(&model, &existing, format, confirm).is_err());
                assert_eq!(fs::read(existing).unwrap(), b"protected destination");
            }
        }
        assert!(super::super::export::stage_model_workbook(
            &model,
            &temp.path().join("pdf-stage.xlsx"),
            true
        )
        .is_err());
        assert!(!temp.path().join("pdf-stage.xlsx").exists());
        assert!(crate::spreadsheet::export_model_with_surgery(
            &model,
            Path::new(&retained),
            &temp.path().join("direct.xlsx"),
            &|| Ok(0)
        )
        .is_err());
        assert!(!temp.path().join("direct.xlsx").exists());
        assert_eq!(
            spreadsheet_model::model_applied_batches(&model).unwrap(),
            batches
        );
        assert_eq!(fs::read(source).unwrap(), before);
        assert_eq!(fs::read(retained).unwrap(), retained_bytes);
    }
    #[tokio::test]
    async fn script_and_print_staging_refuse_before_execution_or_output() {
        init();
        let temp = tempfile::tempdir().unwrap();
        let source = temp.path().join("script.xlsx");
        fixture(&source, true, Some("true"));
        let model = legacy(&temp.path().join("models"), Some(&source), None);
        let error = crate::spreadsheet::run_script(
            &model,
            Some("Model"),
            "raise AssertionError('must not execute')",
        )
        .await
        .unwrap_err();
        assert!(error.starts_with("GW-DATE-SYSTEM-1904:"));
        let destination = temp.path().join("print.xlsx");
        assert!(
            super::super::pdf_export::prepare_print_copy(&source, &destination, &[])
                .unwrap_err()
                .starts_with("GW-DATE-SYSTEM-1904:")
        );
        assert!(!destination.exists());
    }

    #[test]
    fn durable_flag_blocks_without_source_and_missing_recorded_source_is_unverified() {
        init();
        let temp = tempfile::tempdir().unwrap();
        let flagged = legacy(&temp.path().join("flagged"), None, Some("1904"));
        assert_eq!(
            require_model(&flagged),
            Err(DateSystemError::Unsupported1904)
        );
        let malformed = legacy(&temp.path().join("malformed"), None, Some("unknown"));
        assert_eq!(require_model(&malformed), Err(DateSystemError::Unverified));
        let unknown = legacy(&temp.path().join("unknown"), None, None);
        assert!(require_model(&unknown).is_ok()); // no retroactive epoch claim
        let source = temp.path().join("lost.xlsx");
        fixture(&source, true, Some("true"));
        let contrary = legacy(&temp.path().join("contrary"), Some(&source), Some("1900"));
        assert_eq!(
            require_model(&contrary),
            Err(DateSystemError::Unsupported1904)
        );
        let model = legacy(&temp.path().join("lost"), Some(&source), None);
        assert_eq!(require_model(&model), Err(DateSystemError::Unsupported1904));
        let retained = spreadsheet_model::model_recorded_source_package(&model)
            .unwrap()
            .unwrap();
        fs::rename(&retained, format!("{retained}.held-test-backup")).unwrap();
        assert_eq!(require_model(&model), Err(DateSystemError::Unverified));
    }
}
