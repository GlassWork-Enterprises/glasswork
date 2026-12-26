//! Formula text for compatibility imports. XLSB array context is not
//! represented by Calamine's formula text (nor by this editable model).
//! A failed XLSB formula read must never turn a sheet into cached constants.

use calamine::{Range, Reader, Sheets};
use std::io::{Read, Seek};

pub(crate) fn compatibility_formula_range<RS: Read + Seek>(
    workbook: &mut Sheets<RS>,
    sheet: &str,
) -> Result<Option<Range<String>>, String> {
    let require_formulas = matches!(workbook, Sheets::Xlsb(_));
    match workbook.worksheet_formula(sheet) {
        Ok(formulas) => Ok(Some(formulas)),
        Err(error) if require_formulas => Err(format!(
            "Could not safely import XLSB formulas in {sheet}: {error}. Save the workbook as XLSX in Excel or LibreOffice and try again."
        )),
        Err(_) => Ok(None),
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use calamine::Data;
    use std::fs::File;
    use std::io::{BufReader, Cursor, Write};

    const SHEET: &str = "Control";

    // Synthetic minimal workbook and worksheet BIFF12 records inside an OPC
    // package; no Office application, macros, external links or customer data.
    // Worksheet entries are shared ordinary formula, array formula, missing
    // shared definition, malformed mixed PtgExp, or ordinary formulas.
    #[derive(Clone, Copy)]
    pub(crate) enum FormulaKind {
        Shared,
        SparseShared,
        Array,
        Missing,
        Mixed,
        WrongRow,
        WrongColumn,
        MissingExtra,
        Empty,
        Unreadable,
        InvalidRow,
        Ordinary,
    }

    fn uint(out: &mut Vec<u8>, value: u32) {
        out.extend(value.to_le_bytes());
    }

    fn wide(out: &mut Vec<u8>, value: &str) {
        let units: Vec<_> = value.encode_utf16().collect();
        uint(out, units.len() as u32);
        for unit in units {
            out.extend(unit.to_le_bytes());
        }
    }

    fn varint(out: &mut Vec<u8>, mut value: u32) {
        while value >= 128 {
            out.push((value as u8 & 127) | 128);
            value >>= 7;
        }
        out.push(value as u8);
    }

    fn record(out: &mut Vec<u8>, kind: u32, bytes: &[u8]) {
        varint(out, kind);
        varint(out, bytes.len() as u32);
        out.extend(bytes);
    }

    fn cell_value(column: u32, value: f64) -> Vec<u8> {
        let mut cell = Vec::new();
        uint(&mut cell, column);
        uint(&mut cell, 0); // format and flags
        cell.extend(value.to_le_bytes());
        cell
    }

    fn formula_tokens(out: &mut Vec<u8>, rgce: &[u8], extra: &[u8]) {
        uint(out, rgce.len() as u32);
        out.extend(rgce);
        uint(out, extra.len() as u32);
        out.extend(extra);
    }

    pub(crate) fn xlsb_fixture(kind: FormulaKind) -> Vec<u8> {
        let mut book = Vec::new();
        record(&mut book, 0x0083, &[]); // BrtBeginBook
        record(&mut book, 0x008F, &[]); // BrtBeginBundleShs
        let mut bundle = Vec::new();
        uint(&mut bundle, 0); // visible
        uint(&mut bundle, 1); // tab ID
        wide(&mut bundle, "rId1");
        wide(&mut bundle, SHEET);
        record(&mut book, 0x009C, &bundle); // BrtBundleSh
        record(&mut book, 0x0090, &[]); // BrtEndBundleShs
        record(&mut book, 0x0084, &[]); // BrtEndBook

        let mut sheet = Vec::new();
        record(&mut sheet, 0x0081, &[]); // BrtBeginSheet
        let mut dimensions = Vec::new();
        for value in [0, 1, 0, 1] {
            uint(&mut dimensions, value);
        }
        record(&mut sheet, 0x0094, &dimensions); // BrtWsDim
        record(&mut sheet, 0x0091, &[]); // BrtBeginSheetData

        // Shared ordinary formula references the cell immediately to its
        // left, using relative PtgRefN, then adds one. B1=A1+1; B2=A2+1.
        let shared = [0x4C, 0, 0, 0, 0, 0xFF, 0xFF, 0x1E, 1, 0, 0x03];
        // Array constant with a two-cell array context. Formula text alone
        // lacks that context even where this particular cached value agrees.
        let array = [0x1E, 5, 0];
        let expansion = [0x01, 0, 0, 0, 0]; // PtgExp anchor row 0
        for row in 0..2 {
            let mut row_header = Vec::new();
            uint(
                &mut row_header,
                if row == 1 && matches!(kind, FormulaKind::InvalidRow) {
                    1_048_576
                } else {
                    row
                },
            );
            row_header.extend([0; 9]);
            uint(&mut row_header, 1); // one A:B column span
            uint(&mut row_header, 0);
            uint(&mut row_header, 1);
            record(&mut sheet, 0x0000, &row_header); // BrtRowHdr
            if row == 0 && matches!(kind, FormulaKind::Unreadable) {
                let mut invalid_error = vec![0; 8];
                invalid_error.push(0xFF); // unsupported BrtCellError code
                record(&mut sheet, 0x0003, &invalid_error);
            } else {
                record(&mut sheet, 0x0005, &cell_value(0, f64::from(row) + 1.0));
            }

            let expected = if matches!(kind, FormulaKind::Array) {
                5.0
            } else {
                f64::from(row) + 2.0
            };
            let mut formula = cell_value(1, expected);
            formula.extend([0; 2]); // flags
            match kind {
                FormulaKind::Ordinary => {
                    // PtgRef relative flags, direct row/column, plus one.
                    let mut tokens = vec![0x44];
                    tokens.extend(row.to_le_bytes());
                    tokens.extend([0, 0xC0, 0x1E, 1, 0, 0x03]);
                    formula_tokens(&mut formula, &tokens, &[]);
                }
                FormulaKind::Mixed => {
                    let mut invalid = expansion.to_vec();
                    invalid.push(0x03);
                    formula_tokens(&mut formula, &invalid, &1u32.to_le_bytes());
                }
                FormulaKind::Empty => formula_tokens(&mut formula, &[], &[]),
                FormulaKind::WrongRow if row == 1 => {
                    let wrong = [0x01, 1, 0, 0, 0]; // points to B2, not the actual definition at B1
                    formula_tokens(&mut formula, &wrong, &1u32.to_le_bytes());
                }
                FormulaKind::WrongColumn if row == 1 => {
                    formula_tokens(&mut formula, &expansion, &0u32.to_le_bytes());
                }
                FormulaKind::MissingExtra if row == 1 => {
                    formula_tokens(&mut formula, &expansion, &[]);
                }
                _ => formula_tokens(&mut formula, &expansion, &1u32.to_le_bytes()),
            }
            record(&mut sheet, 0x0009, &formula); // BrtFmlaNum
            if row == 0
                && matches!(
                    kind,
                    FormulaKind::Array
                        | FormulaKind::Shared
                        | FormulaKind::SparseShared
                        | FormulaKind::WrongRow
                        | FormulaKind::WrongColumn
                        | FormulaKind::MissingExtra
                )
            {
                let mut definition = dimensions.clone();
                // The sparse shared range has a non-formula top-left cell
                // A1; BrtShrFmla follows the actual anchor B1 in both cases.
                if !matches!(kind, FormulaKind::SparseShared) {
                    definition[8..12].copy_from_slice(&1u32.to_le_bytes());
                }
                match kind {
                    FormulaKind::Array => {
                        definition.push(0); // array flags
                        formula_tokens(&mut definition, &array, &[]);
                        record(&mut sheet, 0x01AA, &definition); // BrtArrFmla
                    }
                    _ => {
                        formula_tokens(&mut definition, &shared, &[]);
                        record(&mut sheet, 0x01AB, &definition); // BrtShrFmla
                    }
                }
            }
        }
        record(&mut sheet, 0x0092, &[]); // BrtEndSheetData
        record(&mut sheet, 0x0082, &[]); // BrtEndSheet

        let mut zip = zip::ZipWriter::new(Cursor::new(Vec::new()));
        let options = zip::write::SimpleFileOptions::default();
        for (path, bytes) in [
            ("xl/workbook.bin", book.as_slice()),
            ("xl/worksheets/sheet1.bin", sheet.as_slice()),
            (
                "xl/_rels/workbook.bin.rels",
                br#"<Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships"><Relationship Id="rId1" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/worksheet" Target="worksheets/sheet1.bin"/></Relationships>"#,
            ),
            (
                "_rels/.rels",
                br#"<Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships"><Relationship Id="rId1" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/officeDocument" Target="xl/workbook.bin"/></Relationships>"#,
            ),
            (
                "[Content_Types].xml",
                br#"<Types xmlns="http://schemas.openxmlformats.org/package/2006/content-types"><Default Extension="rels" ContentType="application/vnd.openxmlformats-package.relationships+xml"/><Override PartName="/xl/workbook.bin" ContentType="application/vnd.ms-excel.sheet.binary.macroEnabled.main"/><Override PartName="/xl/worksheets/sheet1.bin" ContentType="application/vnd.ms-excel.worksheet"/></Types>"#,
            ),
        ] {
            zip.start_file(path, options).unwrap();
            zip.write_all(bytes).unwrap();
        }
        zip.finish().unwrap().into_inner()
    }

    fn open(kind: FormulaKind) -> (tempfile::TempDir, Sheets<BufReader<File>>) {
        let directory = tempfile::tempdir().unwrap();
        let source = directory.path().join("Control.xlsb");
        std::fs::write(&source, xlsb_fixture(kind)).unwrap();
        let book = crate::spreadsheet::open_calamine_workbook(&source).unwrap();
        assert!(matches!(book, Sheets::Xlsb(_)));
        (directory, book)
    }

    #[test]
    fn shared_and_ordinary_xlsb_formulas_keep_relative_references() {
        for kind in [
            FormulaKind::Shared,
            FormulaKind::SparseShared,
            FormulaKind::Ordinary,
        ] {
            let (_directory, mut workbook) = open(kind);
            let raw = workbook.worksheet_range(SHEET).unwrap();
            assert_eq!(raw.get_value((0, 1)), Some(&Data::Float(2.0)));
            assert_eq!(raw.get_value((1, 1)), Some(&Data::Float(3.0)));
            let formulas = compatibility_formula_range(&mut workbook, SHEET)
                .unwrap()
                .unwrap();
            assert_eq!(formulas.get_value((0, 1)), Some(&"A1+1".to_string()));
            assert_eq!(formulas.get_value((1, 1)), Some(&"A2+1".to_string()));
        }
    }

    #[test]
    fn array_xlsb_formulas_are_refused_but_cached_read_only_values_survive() {
        let (_directory, mut workbook) = open(FormulaKind::Array);
        let raw = workbook.worksheet_range(SHEET).unwrap();
        assert_eq!(raw.get_value((0, 1)), Some(&Data::Float(5.0)));
        assert_eq!(raw.get_value((1, 1)), Some(&Data::Float(5.0)));
        assert!(matches!(
            workbook.worksheet_formula(SHEET),
            Err(calamine::Error::Xlsb(
                calamine::XlsbError::UnsupportedArrayFormula
            ))
        ));
        let error = compatibility_formula_range(&mut workbook, SHEET).unwrap_err();
        assert!(
            error.contains("XLSB array formulas are not supported"),
            "{error}"
        );
        assert!(error.contains("Save the workbook as XLSX"), "{error}");
        let after = workbook.worksheet_range(SHEET).unwrap();
        assert_eq!(after.get_value((0, 1)), Some(&Data::Float(5.0)));
        assert_eq!(after.get_value((1, 1)), Some(&Data::Float(5.0)));
    }

    #[test]
    fn unresolved_and_mixed_xlsb_expansions_are_refused() {
        for kind in [
            FormulaKind::Missing,
            FormulaKind::Mixed,
            FormulaKind::WrongRow,
            FormulaKind::WrongColumn,
            FormulaKind::MissingExtra,
            FormulaKind::Empty,
        ] {
            let (_directory, mut workbook) = open(kind);
            let error = compatibility_formula_range(&mut workbook, SHEET).unwrap_err();
            assert!(error.contains("Save the workbook as XLSX"), "{error}");
        }
    }
    #[test]
    fn unreadable_xlsb_values_do_not_return_partial_sheet() {
        for kind in [FormulaKind::Unreadable, FormulaKind::InvalidRow] {
            let (_directory, mut workbook) = open(kind);
            assert!(workbook.worksheet_range(SHEET).is_err());
        }
        let (_directory, mut workbook) = open(FormulaKind::InvalidRow);
        assert!(compatibility_formula_range(&mut workbook, SHEET).is_err());
    }
}
