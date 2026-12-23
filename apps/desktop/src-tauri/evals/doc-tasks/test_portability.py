"""Independent native verification with synthetic reference and mutant artifacts."""

import shutil
import subprocess
import tempfile
import unittest
from pathlib import Path
import pypdf
from pypdf.generic import (
    DictionaryObject,
    NameObject,
    TextStringObject,
    DecodedStreamObject,
    ArrayObject,
    NumberObject,
)
import yaml
from native_verify import SOFFICE, check_growth_recalculation, missing_widget_appearances


class AppearanceRegressionTests(unittest.TestCase):
    def write(self, path, appearance):
        writer = pypdf.PdfWriter()
        page = writer.add_blank_page(300, 400)
        widget = DictionaryObject(
            {
                NameObject("/Type"): NameObject("/Annot"),
                NameObject("/Subtype"): NameObject("/Widget"),
                NameObject("/FT"): NameObject("/Tx"),
                NameObject("/T"): TextStringObject("Name"),
                NameObject("/V"): TextStringObject("Ada Lovelace"),
                NameObject("/Rect"): ArrayObject(
                    [NumberObject(n) for n in [30, 280, 270, 305]]
                ),
            }
        )
        if appearance:
            stream = DecodedStreamObject()
            stream.set_data(b"q BT /Helvetica 12 Tf 2 8 Td (Ada Lovelace) Tj ET Q")
            stream.update(
                {
                    NameObject("/Subtype"): NameObject("/Form"),
                    NameObject("/BBox"): ArrayObject(
                        [NumberObject(n) for n in [0, 0, 240, 25]]
                    ),
                }
            )
            widget[NameObject("/AP")] = writer._add_object(
                DictionaryObject({NameObject("/N"): writer._add_object(stream)})
            )
        field = writer._add_object(widget)
        page[NameObject("/Annots")] = ArrayObject([field])
        writer._root_object[NameObject("/AcroForm")] = writer._add_object(
            DictionaryObject({NameObject("/Fields"): ArrayObject([field])})
        )
        writer.write(path)

    def test_semantic_pass_does_not_hide_portability_failure(self):
        with tempfile.TemporaryDirectory() as d:
            path = Path(d) / "mutant.pdf"
            self.write(path, False)
            self.assertEqual(
                pypdf.PdfReader(path).get_fields()["Name"]["/V"], "Ada Lovelace"
            )
            self.assertEqual(missing_widget_appearances(path), ["Name"])

    def test_reference_with_indirect_appearance_is_recognized(self):
        with tempfile.TemporaryDirectory() as d:
            path = Path(d) / "reference.pdf"
            self.write(path, True)
            self.assertEqual(missing_widget_appearances(path), [])


class GrowthRecalculationTests(unittest.TestCase):
    @unittest.skipUnless(SOFFICE.is_file() or shutil.which("soffice"), "LibreOffice required for native recalculation")
    def test_reordered_missing_month_accepts_lookup_formulas_and_rejects_fixed_rows(self):
        from openpyxl import load_workbook

        task = Path(__file__).parent / "xlsx-yoy-01"
        seed = task / "variants" / "edge.xlsx"
        assertion = next(a for a in yaml.safe_load((task / "task.yaml").read_text())["assertions"]
                         if a["kind"] == "keyed_growth")
        refs = "'Prior Year'!$A$2:$A$4"
        amounts = "'Prior Year'!$B$2:$B$4"
        for name, formula, verdict in [
            ("vlookup", "=IFERROR(B{r}/VLOOKUP(A{r},'Prior Year'!$A$2:$B$4,2,FALSE)-1,\"N/A\")", "pass"),
            ("index-match", f'=IFERROR(B{{r}}/INDEX({amounts},MATCH(A{{r}},{refs},0))-1,NA())', "pass"),
            ("fixed-rows", "=B{r}/'Prior Year'!B{prior}-1", "fail"),
        ]:
            with self.subTest(name=name), tempfile.TemporaryDirectory() as temp:
                root = Path(temp)
                book = load_workbook(seed)
                for row in range(2, 6):
                    # Even this fixed-row mutant returns all four correct initial values.
                    book["Current"][f"C{row}"] = ("=NA()" if name == "fixed-rows" and row == 4
                                                else formula.format(r=row, prior=4 if row == 5 else row))
                source = root / "submitted.xlsx"
                book.save(source)
                original = source.read_bytes()

                def convert(fmt, dest, path):
                    subprocess.run([str(SOFFICE if SOFFICE.is_file() else shutil.which("soffice")),
                                    f"-env:UserInstallation={(root / 'profile').as_uri()}", "--headless",
                                    "--convert-to", fmt, "--outdir", str(dest), str(path)],
                                   capture_output=True, check=True, timeout=60)

                result = check_growth_recalculation(source, seed, root, assertion, convert)
                self.assertEqual(result["status"], verdict, result)
                self.assertEqual(source.read_bytes(), original)
                self.assertEqual(result["prior_change"], {"key": "Apr", "before": 105, "after": 100})
                if verdict == "pass":
                    calc = load_workbook(root / "growth-change" / "reopened" / "edited.xlsx", data_only=True)["Current"]
                    self.assertAlmostEqual(calc["C2"].value, 100 / 90 - 1)
                    self.assertAlmostEqual(calc["C3"].value, 110 / 95 - 1)
                    self.assertIn(calc["C4"].value, ("N/A", "#N/A"))
                    self.assertAlmostEqual(calc["C5"].value, .33)


if __name__ == "__main__":
    unittest.main()
