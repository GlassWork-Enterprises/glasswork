//! The expansion budget every spreadsheet package reader applies before it
//! reads a part.
//!
//! `SpreadsheetOperationContext::check_uncompressed_zip_bytes` owns the limit
//! (`DEFAULT_MAX_UNCOMPRESSED_ZIP_BYTES`). [`open_package`] sums the size
//! every entry declares and applies that check before any part is
//! decompressed, so an oversized or bomb-shaped workbook is refused with the
//! streaming importer's own typed error. zip 9 stops each part at the size it
//! declares, so the same check also caps every part a reader takes whole: no
//! part can yield more than the budget, and a part that lies about its size
//! is refused at the first byte past the lie.
//!
//! Calamine 0.40 uses ZIP 9. This boundary still applies the host's shared
//! expansion budget and proves declared sizes before a compatibility read;
//! library defaults do not replace the operation's resource limit.

use std::fs::File;
use std::io::BufReader;
use std::path::Path;

use super::operation::SpreadsheetOperationContext;

/// Open a spreadsheet package for reading, refused before any part is read
/// when its entries declare more expanded bytes than `context` allows.
pub(crate) fn open_package(
    path: &Path,
    context: &SpreadsheetOperationContext,
) -> Result<zip::ZipArchive<File>, String> {
    let input = File::open(path).map_err(|error| {
        format!(
            "Could not open spreadsheet package: {}",
            crate::utils::describe_read_error(&error)
        )
    })?;
    let archive = zip::ZipArchive::new(input)
        .map_err(|error| format!("Could not read spreadsheet package: {error}"))?;
    check_declared_bytes(&archive, context)?;
    Ok(archive)
}

/// Open a workbook with Calamine once its package is proven to fit the
/// default budget. A file zip 9 cannot read as a package (a legacy compound
/// XLS) goes to Calamine unchanged: Calamine reads those without zip. The
/// one gap: a file zip 9 rejects but zip 0.6 accepts reaches Calamine
/// unchecked.
pub(crate) fn open_calamine_workbook(
    path: &Path,
) -> Result<calamine::Sheets<BufReader<File>>, String> {
    validate_calamine_input(File::open(path).map_err(|error| error.to_string())?)?;
    calamine::open_workbook_auto(path).map_err(|error| error.to_string())
}

pub(crate) fn open_calamine_bytes(
    bytes: &[u8],
) -> Result<calamine::Sheets<std::io::Cursor<&[u8]>>, String> {
    let cursor = std::io::Cursor::new(bytes);
    validate_calamine_input(cursor.clone())?;
    calamine::open_workbook_auto_from_rs(cursor).map_err(|error| error.to_string())
}

fn validate_calamine_input<R: std::io::Read + std::io::Seek>(input: R) -> Result<(), String> {
    if let Ok(mut archive) = zip::ZipArchive::new(input) {
        check_declared_bytes(&archive, &SpreadsheetOperationContext::default())?;
        prove_declared_sizes(&mut archive)?;
    }
    Ok(())
}

fn check_declared_bytes<R: std::io::Read + std::io::Seek>(
    archive: &zip::ZipArchive<R>,
    context: &SpreadsheetOperationContext,
) -> Result<(), String> {
    let mut declared_bytes = 0u64;
    for index in 0..archive.len() {
        let entry = archive
            .by_index_data(index)
            .map_err(|error| format!("Could not inspect spreadsheet package: {error}"))?;
        declared_bytes = declared_bytes.saturating_add(entry.size());
    }
    context
        .check_uncompressed_zip_bytes(declared_bytes)
        .map_err(|error| error.to_string())
}

/// Inflate every part through zip 9, which refuses a part at the first byte
/// past its declared size. After `check_declared_bytes`, no reader of these
/// bytes can then inflate more than the budget.
fn prove_declared_sizes<R: std::io::Read + std::io::Seek>(
    archive: &mut zip::ZipArchive<R>,
) -> Result<(), String> {
    for index in 0..archive.len() {
        let mut part = archive
            .by_index(index)
            .map_err(|error| format!("Could not read spreadsheet package: {error}"))?;
        if let Err(error) = std::io::copy(&mut part, &mut std::io::sink()) {
            let name = String::from_utf8_lossy(part.name_raw()).into_owned();
            return Err(format!(
                "Could not read spreadsheet package part {name}: {error}"
            ));
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use std::io::{Read, Write};
    use std::path::{Path, PathBuf};

    use super::*;
    use crate::spreadsheet::operation::DEFAULT_MAX_UNCOMPRESSED_ZIP_BYTES;

    const LIE: &str = "larger than its declared uncompressed size";

    fn budget_refusal() -> String {
        SpreadsheetOperationContext::default()
            .check_uncompressed_zip_bytes(DEFAULT_MAX_UNCOMPRESSED_ZIP_BYTES + 1)
            .unwrap_err()
            .to_string()
    }

    fn ordinary_workbook(dir: &Path) -> PathBuf {
        let path = dir.join("ordinary.xlsx");
        let mut workbook = rust_xlsxwriter::Workbook::new();
        let sheet = workbook.add_worksheet().set_name("Data").unwrap();
        sheet.write_string(0, 0, "Revenue").unwrap();
        sheet.write_number(1, 0, 42.0).unwrap();
        sheet.write_formula(2, 0, "=A2*2").unwrap();
        workbook.save(&path).unwrap();
        path
    }

    /// Copy `source` part by part, letting `edit` replace a part's bytes.
    /// Returns each part's length as written, for `declare_size`.
    fn rewrite(
        source: &Path,
        target: &Path,
        edit: impl Fn(&str, Vec<u8>) -> Vec<u8>,
    ) -> Vec<(String, usize)> {
        let mut archive = zip::ZipArchive::new(File::open(source).unwrap()).unwrap();
        let mut writer = zip::ZipWriter::new(File::create(target).unwrap());
        let options = zip::write::SimpleFileOptions::default()
            .compression_method(zip::CompressionMethod::Deflated);
        let mut lengths = Vec::new();
        for index in 0..archive.len() {
            let mut part = archive.by_index(index).unwrap();
            let name = part.name().unwrap().into_owned();
            let mut bytes = Vec::new();
            part.read_to_end(&mut bytes).unwrap();
            let bytes = edit(&name, bytes);
            writer.start_file(name.as_str(), options).unwrap();
            writer.write_all(&bytes).unwrap();
            lengths.push((name, bytes.len()));
        }
        writer.finish().unwrap();
        lengths
    }

    /// Set the uncompressed size `name` declares, in its local header and in
    /// its central directory record, without touching its deflate stream.
    fn declare_size(path: &Path, name: &str, size: u32) {
        let mut bytes = std::fs::read(path).unwrap();
        let mut patched = 0;
        for offset in 0..bytes.len().saturating_sub(46) {
            let (size_at, name_length_at, name_at) = match &bytes[offset..offset + 4] {
                b"PK\x03\x04" => (offset + 22, offset + 26, offset + 30),
                b"PK\x01\x02" => (offset + 24, offset + 28, offset + 46),
                _ => continue,
            };
            let name_length =
                u16::from_le_bytes([bytes[name_length_at], bytes[name_length_at + 1]]) as usize;
            if bytes.get(name_at..name_at + name_length) == Some(name.as_bytes()) {
                bytes[size_at..size_at + 4].copy_from_slice(&size.to_le_bytes());
                patched += 1;
            }
        }
        assert_eq!(patched, 2, "{name} needs one local header and one record");
        std::fs::write(path, bytes).unwrap();
    }

    /// Two parts that each fit the budget but together declare one byte
    /// more than it: the check is on the package, not on any one part.
    fn over_declared_workbook(dir: &Path, ordinary: &Path, extension: &str) -> PathBuf {
        let path = dir.join(format!("over-declared.{extension}"));
        rewrite(ordinary, &path, |_, bytes| bytes);
        let half = u32::try_from(DEFAULT_MAX_UNCOMPRESSED_ZIP_BYTES / 2).unwrap();
        declare_size(&path, "xl/styles.xml", half);
        declare_size(&path, "xl/worksheets/sheet1.xml", half + 1);
        path
    }

    /// Valid XML that inflates to a MiB more than its parts declare. Calamine
    /// alone reads it to the end (`calamine_alone_trusts_a_lying_part`).
    fn lying_workbook(dir: &Path, ordinary: &Path, extension: &str) -> PathBuf {
        let path = dir.join(format!("lying.{extension}"));
        let liars = ["xl/workbook.xml", "xl/worksheets/sheet1.xml"];
        let lengths = rewrite(ordinary, &path, |name, bytes| {
            if !liars.contains(&name) {
                return bytes;
            }
            let xml = String::from_utf8(bytes).unwrap();
            let close = xml.rfind("</").unwrap();
            format!("{}{}{}", &xml[..close], " ".repeat(1 << 20), &xml[close..]).into_bytes()
        });
        for (name, length) in lengths {
            if liars.contains(&name.as_str()) {
                let honest = length - (1 << 20);
                declare_size(&path, &name, u32::try_from(honest).unwrap());
            }
        }
        path
    }

    /// Every way GlassWork reads a spreadsheet package from a path, each
    /// reduced to whether it refused.
    fn entry_points(path: &Path, ordinary: &Path) -> Vec<(&'static str, Result<(), String>)> {
        let context = SpreadsheetOperationContext::default();
        let ordinary_plan = crate::spreadsheet::plan_xlsx_stream(ordinary, &context).unwrap();
        vec![
            (
                "plan_xlsx_stream",
                crate::spreadsheet::plan_xlsx_stream(path, &context).map(drop),
            ),
            (
                "stream_xlsx_cells",
                crate::spreadsheet::stream_xlsx_cells(path, &ordinary_plan, &context, &mut |_| {
                    Ok(())
                }),
            ),
            (
                "read_xlsx_import_metadata_with_progress",
                crate::spreadsheet::read_xlsx_import_metadata_with_progress(path, |_, _, _| Ok(()))
                    .map(drop),
            ),
            (
                "read_xlsx_number_format_maps",
                crate::spreadsheet::read_xlsx_number_format_maps(path).map(drop),
            ),
            (
                "read_xlsx_shared_formula_maps",
                crate::spreadsheet::read_xlsx_shared_formula_maps(path).map(drop),
            ),
            (
                "read_xlsx_workbook_features",
                crate::spreadsheet::read_xlsx_workbook_features(path).map(drop),
            ),
            (
                "inspect_workbook_integrity",
                crate::spreadsheet::package_integrity::inspect_workbook_integrity(path).map(drop),
            ),
            (
                "open_calamine_workbook",
                open_calamine_workbook(path).map(drop),
            ),
            (
                "open_calamine_bytes",
                open_calamine_bytes(&std::fs::read(path).unwrap()).map(drop),
            ),
            (
                "parse_spreadsheet_workbook_model",
                crate::artifact_import::parse_spreadsheet_workbook_model(path.to_str().unwrap())
                    .map(drop),
            ),
            (
                "workbook_tools::inspect_workbook",
                crate::agent::workbook_tools::inspect_workbook(path, 10).map(drop),
            ),
        ]
    }

    fn assert_every_reader_refuses(
        readers: Vec<(&'static str, Result<(), String>)>,
        expected: &str,
    ) {
        let failures: Vec<_> = readers
            .into_iter()
            .filter_map(|(reader, result)| match result {
                Err(error) if error.contains(expected) => None,
                Err(error) => Some(format!("{reader} refused with: {error}")),
                Ok(()) => Some(format!("{reader} read the package")),
            })
            .collect();
        assert!(
            failures.is_empty(),
            "every reader must refuse with `{expected}`:\n{}",
            failures.join("\n")
        );
    }

    #[test]
    fn a_package_declaring_more_than_the_budget_is_refused_on_every_entry_point() {
        let dir = tempfile::tempdir().unwrap();
        let ordinary = ordinary_workbook(dir.path());
        let refusal = budget_refusal();
        let package = over_declared_workbook(dir.path(), &ordinary, "xlsx");
        let mut readers = entry_points(&package, &ordinary);
        readers.push((
            "read_xlsx_manifest",
            crate::spreadsheet::xlsx_manifest::read_xlsx_manifest(&package)
                .map(drop)
                .map_err(|error| error.to_string()),
        ));
        // The compatibility parser reaches XLSB and ODS through Calamine alone.
        for extension in ["xlsb", "ods"] {
            let other = over_declared_workbook(dir.path(), &ordinary, extension);
            readers.push((
                "parse_spreadsheet_workbook_model (Calamine only)",
                crate::artifact_import::parse_spreadsheet_workbook_model(other.to_str().unwrap())
                    .map(drop),
            ));
        }
        assert_every_reader_refuses(readers, &refusal);
    }

    #[test]
    fn a_part_that_outgrows_its_declared_size_is_refused_on_every_entry_point() {
        let dir = tempfile::tempdir().unwrap();
        let ordinary = ordinary_workbook(dir.path());
        let package = lying_workbook(dir.path(), &ordinary, "xlsx");
        let mut readers = entry_points(&package, &ordinary);
        for extension in ["xlsb", "ods"] {
            let other = lying_workbook(dir.path(), &ordinary, extension);
            readers.push((
                "parse_spreadsheet_workbook_model (Calamine only)",
                crate::artifact_import::parse_spreadsheet_workbook_model(other.to_str().unwrap())
                    .map(drop),
            ));
        }
        assert_every_reader_refuses(readers, LIE);
    }

    /// `artifact_verify` reads every XML part of a package whole to check
    /// it, so it applies the same budget before it reads one: a package
    /// declaring more is refused unread, and a part that outgrows what it
    /// declares stops at the first byte past it.
    #[test]
    fn artifact_verify_reads_no_package_past_the_budget() {
        let dir = tempfile::tempdir().unwrap();
        let ordinary = ordinary_workbook(dir.path());
        let verify = |path: &Path| {
            tokio::runtime::Runtime::new()
                .unwrap()
                .block_on(crate::agent::artifact_verify_tool::verify_artifact(
                    path,
                    &[],
                    false,
                    None,
                ))
                .unwrap()
        };
        assert_eq!(verify(&ordinary)["package"]["ok"], true);
        let over = verify(&over_declared_workbook(dir.path(), &ordinary, "xlsx"));
        assert_eq!(over["package"]["ok"], false, "{over}");
        assert!(
            over["package"]["error"]
                .as_str()
                .is_some_and(|error| error.contains("its parts were not read")),
            "{over}"
        );
        let lying = verify(&lying_workbook(dir.path(), &ordinary, "xlsx"));
        assert_eq!(lying["package"]["ok"], false, "{lying}");
        assert!(
            lying["package"]["error"]
                .as_str()
                .is_some_and(|error| error.contains(LIE)),
            "{lying}"
        );
    }

    /// ZIP 9 rejects under-declared entries itself; our bounded door must
    /// continue rejecting them before any workbook is returned to callers.
    #[test]
    fn calamine_and_host_reject_a_lying_part() {
        let dir = tempfile::tempdir().unwrap();
        let ordinary = ordinary_workbook(dir.path());
        let package = lying_workbook(dir.path(), &ordinary, "xlsx");
        assert!(calamine::open_workbook_auto(&package).is_err());
        assert!(open_calamine_workbook(&package)
            .err()
            .is_some_and(|error| error.contains(LIE)));
    }

    /// WORKBOOK BUDGET LOCK: declared sizes alone do not bound workbook work,
    /// so nothing but this module may open a workbook with it. Test code
    /// included: tests that reread exports through the bounded door also
    /// prove it refuses no ordinary workbook.
    #[test]
    fn only_this_module_opens_a_workbook_with_calamine() {
        fn rust_files(dir: &Path, out: &mut Vec<PathBuf>) {
            for entry in std::fs::read_dir(dir).unwrap().flatten() {
                let path = entry.path();
                if path.is_dir() {
                    rust_files(&path, out);
                } else if path.extension().is_some_and(|extension| extension == "rs") {
                    out.push(path);
                }
            }
        }
        let opener = regex::Regex::new(
            r"\b(?:open_workbook(?:_auto)?(?:_from_rs)?\s*(?:\(|::<)|(?:Xlsx|Xlsb|Xls|Ods)::new\s*\()",
        )
        .unwrap();
        let source = Path::new(env!("CARGO_MANIFEST_DIR")).join("src");
        let mut files = Vec::new();
        rust_files(&source, &mut files);
        let offenders: Vec<_> = files
            .iter()
            .filter(|path| !path.ends_with("spreadsheet/package_budget.rs"))
            .filter(|path| opener.is_match(&std::fs::read_to_string(path).unwrap()))
            .map(|path| path.strip_prefix(&source).unwrap().display().to_string())
            .collect();
        assert!(
            offenders.is_empty(),
            "these files open workbooks with Calamine directly; call \
             crate::spreadsheet::open_calamine_workbook: {offenders:?}"
        );
    }

    #[test]
    fn an_ordinary_workbook_reads_on_every_entry_point() {
        let dir = tempfile::tempdir().unwrap();
        let ordinary = ordinary_workbook(dir.path());
        for (reader, result) in entry_points(&ordinary, &ordinary) {
            result.unwrap_or_else(|error| panic!("{reader} refused an ordinary workbook: {error}"));
        }
        let model =
            crate::artifact_import::parse_spreadsheet_workbook_model(ordinary.to_str().unwrap())
                .unwrap();
        assert_eq!(model.sheets[0].name, "Data");
        assert_eq!(
            model.sheets[0].formulas.get("A3").map(String::as_str),
            Some("=A2*2")
        );
    }
}
