#!/usr/bin/env python3
"""Tests of interop-check.py that need neither LibreOffice nor pdfium: the
receipt comparison (also over the committed bundle), failures recorded as
failures, each resave and PDF check failing on a save or PDF that differs,
and --aggregate-only printing counts only. LibreOffice and pdfium are
replaced by stand-ins.

    python scripts/test_interop_check.py
"""
from contextlib import redirect_stderr, redirect_stdout
from io import StringIO
from pathlib import Path
from zipfile import ZIP_DEFLATED, ZipFile
import importlib.util
import json
import re
import shutil
import sys
import tempfile
import unittest

SCRIPTS = Path(__file__).resolve().parent
REPORT = SCRIPTS.parent / "crates/glassslides-core/fixtures/slides/report.pptx"
BUNDLE = SCRIPTS.parent / "native-powerpoint/bundle"
REPORT_TITLE = "Quarterly results — actual source"
spec = importlib.util.spec_from_file_location("interop_check", SCRIPTS / "interop-check.py")
interop = importlib.util.module_from_spec(spec)
spec.loader.exec_module(interop)


def package(path, parts, level=6):
    with ZipFile(path, "w", ZIP_DEFLATED, compresslevel=level) as archive:
        for name, data in parts.items():
            archive.writestr(name, data)
    return path


def rewrite(source, out, change):
    """source with change(part name, bytes) -> bytes applied to every part."""
    with ZipFile(source) as original:
        parts = {name: change(name, original.read(name)) for name in original.namelist()}
    return package(out, parts)


def receipt(patched=(), added=(), removed=()):
    return {"parts_patched": list(patched), "parts_added": list(added), "parts_removed": list(removed)}


class Stand_ins:
    """LibreOffice's PDF and PPTX saves and pdfium, replaced for one test."""

    def __init__(self, pages=None, convert_fails=False, resave=None):
        """pages: the PDF's page texts, or None for no pdfium. resave: the
        PPTX save's change(part name, bytes) -> bytes, or None for a copy."""
        self.page_texts, self.convert_fails, self.resave = pages, convert_fails, resave

    def pages(self, pdf):
        return self.page_texts

    def convert(self, binary, deck, work, target):
        if self.convert_fails:
            raise RuntimeError(f"soffice could not convert {deck}")
        out = Path(work, f"{deck.stem}.{target}")
        out.write_bytes(b"%PDF stand-in")
        return out

    def save_as_pptx(self, binary, deck, work):
        if self.convert_fails:
            raise RuntimeError(f"soffice could not save {deck}")
        out = Path(work, "saved", deck.stem + ".pptx")
        out.parent.mkdir(exist_ok=True)
        if self.resave is None:
            shutil.copyfile(deck, out)
        else:
            rewrite(deck, out, self.resave)
        return out

    def __enter__(self):
        self.saved = {name: getattr(interop, name) for name in
                      ("convert", "save_as_pptx", "soffice", "version", "pdfium_library", "Pdfium")}
        interop.convert, interop.save_as_pptx = self.convert, self.save_as_pptx
        interop.soffice, interop.version = (lambda: "soffice"), (lambda binary, work: "LibreOffice stand-in")
        interop.pdfium_library = lambda argument: None if self.page_texts is None else "pdfium"
        interop.Pdfium = lambda library: self
        return self

    def __exit__(self, *_):
        for name, value in self.saved.items():
            setattr(interop, name, value)

    def check(self, deck, edit=None, base=None):
        """Every check of one deck with these stand-ins, no CLI. Files the
        check left in its work directory are in self.left."""
        with tempfile.TemporaryDirectory() as work:
            checks = interop.check_deck(Path(deck), edit, base, "soffice", None,
                                        self if self.page_texts is not None else None, work)
            self.left = sorted(path.name for path in Path(work).rglob("*") if path.is_file())
            return checks


def descriptor_of(slides):
    """A `glassslides inspect` descriptor that reads what this script reads."""
    return {"slides": [
        {"part": slide["part"], "notes": "\n".join(slide["notes"]),
         "shapes": [{"anchor": {"shape_id": shape["id"]}, "table": None, "members": [],
                     "paragraphs": [{"runs": [{"text": text}]} for text in shape["paragraphs"]]}
                    for shape in slide["objects"]]}
        for slide in slides]}


def engine_reads_as_the_script(test):
    """For one test, `glassslides inspect` reads every deck as this script does."""
    saved = interop.engine_descriptor
    interop.engine_descriptor = lambda cli, path: descriptor_of(interop.read_deck(path))
    test.addCleanup(setattr, interop, "engine_descriptor", saved)
    return sys.executable  # any executable file stands in for the CLI


def run(arguments):
    """main()'s exit code, stdout and stderr."""
    out, err = StringIO(), StringIO()
    with redirect_stdout(out), redirect_stderr(err):
        code = interop.main(arguments)
    return code, out.getvalue(), err.getvalue()


class ReceiptTests(unittest.TestCase):
    def setUp(self):
        self.directory = tempfile.TemporaryDirectory()
        self.addCleanup(self.directory.cleanup)
        work = Path(self.directory.name)
        self.base = package(work / "base.pptx", {"a.xml": "a", "b.xml": "b", "c.xml": "c"})
        self.output = package(work / "output.pptx", {"a.xml": "a", "b.xml": "B", "d.xml": "d"})

    def test_a_receipt_naming_every_changed_part_matches(self):
        edit = {"base": "base.pptx", "preservation": [receipt(["b.xml"], ["d.xml"], ["c.xml"])]}
        status, detail = interop.check_receipt(self.base, self.output, edit)
        self.assertEqual(status, "pass", detail)
        self.assertEqual(detail["parts_changed"], 3)

    def test_a_changed_part_the_receipt_omits_is_a_named_failure(self):
        edit = {"base": "base.pptx", "preservation": [receipt(["b.xml"], ["d.xml"])]}
        status, detail = interop.check_receipt(self.base, self.output, edit)
        self.assertEqual(status, "fail")
        self.assertEqual(detail["differs"], [{"part": "c.xml", "package": "removed", "receipts": None}])

    def test_a_part_the_receipt_patched_but_left_identical_fails(self):
        edit = {"base": "base.pptx",
                "preservation": [receipt(["a.xml", "b.xml"], ["d.xml"], ["c.xml"])]}
        status, detail = interop.check_receipt(self.base, self.output, edit)
        self.assertEqual(status, "fail")
        self.assertEqual(detail["differs"], [{"part": "a.xml", "package": None, "receipts": "patched"}])

    def test_a_part_recompressed_with_the_same_content_counts_as_changed(self):
        work = Path(self.directory.name)
        text = "<p:sld>" + "".join(f"<a:t>{n}</a:t>" for n in range(400)) + "</p:sld>"
        base = package(work / "fast.pptx", {"s.xml": text}, level=1)
        output = package(work / "best.pptx", {"s.xml": text}, level=9)
        edit = {"base": "fast.pptx", "preservation": [receipt()]}
        self.assertEqual(interop.check_receipt(base, output, edit)[1]["differs"],
                         [{"part": "s.xml", "package": "patched", "receipts": None}])

    def test_every_edited_bundle_file_changes_exactly_the_parts_its_receipts_name(self):
        # The committed bundle, so a regenerated bundle cannot leave the
        # receipt rows of the hand-run evidence stale.
        manifest = json.loads((BUNDLE / "source-manifest.json").read_text(encoding="utf-8"))
        edited = [entry for entry in manifest if "edit" in entry]
        self.assertTrue(edited, "the bundle manifest records no edit")
        for entry in edited:
            with self.subTest(entry["file"]):
                status, detail = interop.check_receipt(
                    BUNDLE / entry["edit"]["base"], BUNDLE / entry["file"], entry["edit"])
                self.assertEqual(status, "pass", detail)

    def test_a_base_the_comparison_cannot_read_is_a_named_failure(self):
        base = Path(self.directory.name, "base.pptx")
        base.write_bytes(b"not a ZIP")
        with Stand_ins(pages=["", ""]) as stand_ins:
            checks = stand_ins.check(REPORT, {"base": "base.pptx", "preservation": [receipt()]}, base)
        status, detail = checks["receipt_matches_package"]
        self.assertEqual(status, "fail")
        self.assertIn("BadZipFile", detail)

    def test_receipts_compose_in_order(self):
        self.assertEqual(
            interop.receipt_change([receipt(["a"], ["b", "e"], ["c"]),
                                    receipt(["b"], ["c"], ["e", "f"])]),
            {"a": "patched", "b": "added", "c": "patched", "f": "removed"})


class DeckTests(unittest.TestCase):
    def test_a_paragraph_missing_from_its_pdf_page_is_a_named_failure(self):
        # The title in capitals, as a layout's cap="all" draws it, still matches.
        pages = [REPORT_TITLE.upper() + "\r\n• Cash generation\r\nimproved Retained geometry",
                 "Table and link\r\nMetric Value\r\nRevenue 120"]
        with Stand_ins(pages=pages) as stand_ins:
            checks = stand_ins.check(REPORT)
        self.assertEqual(checks["pdf_page_count"][0], "pass")
        self.assertEqual(checks["pdf_page_text"], ("fail", {
            "paragraphs": 10, "missing": 2,
            "first_missing": [{"slide": 1, "paragraph": "Revenue increased 12%"},
                              {"slide": 2, "paragraph": "Source link"}]}))

    def test_a_save_identical_to_the_source_keeps_text_and_anchors(self):
        with Stand_ins(pages=["", ""]) as stand_ins:
            checks = stand_ins.check(REPORT)
        for name in ("package_reads", "pptx_resaves", "resave_slide_count", "resave_text"):
            self.assertEqual(checks[name][0], "pass", name)
        self.assertEqual(checks["resave_anchors"], ("pass", {
            "slide_parts": {"kept": 2, "total": 2}, "slide_ids": {"kept": 2, "total": 2},
            "object_ids": {"kept": 7, "total": 7}}))
        self.assertEqual(checks["engine_reading_agrees"][0], "unverified")
        self.assertEqual(stand_ins.left, [])

    def test_a_save_that_changes_a_paragraph_or_drops_a_note_fails_resave_text(self):
        def resave(name, data):
            if name == "ppt/slides/slide1.xml":  # a paragraph, not a note
                return data.replace(b">Retained geometry<", b">Other geometry<")
            if name == "ppt/notesSlides/notesSlide2.xml":  # a note, not a paragraph
                return data.replace(b">Second note<", b"><")
            return data

        with Stand_ins(pages=["", ""], resave=resave) as stand_ins:
            checks = stand_ins.check(REPORT)
        status, detail = checks["resave_text"]
        self.assertEqual(status, "fail")
        self.assertEqual(detail["slides_differing"], 2)
        self.assertEqual(detail["first_difference"]["slide"], 1)
        self.assertIn("Other geometry", detail["first_difference"]["saved"]["text"])
        self.assertEqual(checks["resave_slide_count"][0], "pass")
        self.assertEqual(checks["resave_anchors"][0], "pass")

    def test_a_slide_missing_from_the_save_or_the_pdf_fails_its_count(self):
        def resave(name, data):
            if name == "ppt/presentation.xml":
                return re.sub(rb'<p:sldId id="257" [^>]*/>', b"", data)
            return data

        with Stand_ins(pages=[REPORT_TITLE], resave=resave) as stand_ins:
            checks = stand_ins.check(REPORT)
        self.assertEqual(checks["pdf_page_count"], ("fail", {"pages": 1, "visible_slides": 2}))
        self.assertEqual(checks["resave_slide_count"], ("fail", {"source": 2, "saved": 1}))
        self.assertEqual(checks["resave_text"][0], "fail")
        self.assertEqual(checks["resave_anchors"], ("fail", {
            "slide_parts": {"kept": 1, "total": 2}, "slide_ids": {"kept": 1, "total": 2},
            "object_ids": {"kept": 4, "total": 7}}))

    def test_a_hidden_slide_has_no_pdf_page(self):
        with tempfile.TemporaryDirectory() as directory:
            deck = rewrite(REPORT, Path(directory, "hidden.pptx"), lambda name, data: (
                data.replace(b"<p:sld ", b'<p:sld show="0" ', 1)
                if name == "ppt/slides/slide1.xml" else data))
            with Stand_ins(pages=["Table and link Metric Value Revenue 120 Source link"]) as stand_ins:
                checks = stand_ins.check(deck)
        self.assertEqual(checks["pdf_page_count"], ("pass", {"pages": 1, "visible_slides": 1}))
        self.assertEqual(checks["pdf_page_text"][0], "pass")

    def test_an_unreadable_save_is_a_named_failure_and_is_not_left_behind(self):
        def resave(name, data):
            return b"not XML" if name == "ppt/presentation.xml" else data

        with Stand_ins(pages=["", ""], resave=resave) as stand_ins:
            checks = stand_ins.check(REPORT)
        self.assertEqual(checks["pptx_resaves"][0], "fail")
        self.assertIn("ParseError", checks["pptx_resaves"][1])
        self.assertEqual(checks["resave_text"], ("unverified", "needs the save"))
        self.assertEqual(stand_ins.left, [])

    def test_glassslides_reading_other_text_fails(self):
        slides = interop.read_deck(REPORT)
        descriptor = descriptor_of(slides)
        self.assertEqual(interop.check_engine(descriptor, slides)[0], "pass")
        descriptor["slides"][1]["shapes"][0]["paragraphs"][0]["runs"][0]["text"] = "Other"
        status, detail = interop.check_engine(descriptor, slides)
        self.assertEqual(status, "fail")
        self.assertEqual(detail["first_differences"], [{"slide": 2, "differs": ["text"]}])


class RunTests(unittest.TestCase):
    def test_only_a_run_whose_every_check_ran_and_passed_exits_zero(self):
        cli = engine_reads_as_the_script(self)
        pages = [REPORT_TITLE + " Revenue increased 12% Cash generation improved Retained geometry",
                 "Table and link Metric Value Revenue 120 Source link"]
        with tempfile.TemporaryDirectory() as corpus:
            shutil.copyfile(REPORT, Path(corpus, "report.pptx"))
            arguments = ["--corpus", corpus, "--glassslides-cli", str(cli)]
            with Stand_ins(pages=pages):
                passed = run(arguments)
            with Stand_ins(pages=None):  # pdfium missing
                unverified = run(arguments)
        self.assertEqual(passed[0], 0, passed[1])
        self.assertTrue(json.loads(passed[1])["passed"])
        self.assertEqual(unverified[0], 1)
        report = json.loads(unverified[1])
        self.assertFalse(report["passed"])
        self.assertEqual(report["files"][0]["checks"]["pdf_page_text"]["status"], "unverified")


    def test_renumbered_object_ids_fail_resave_anchors_but_not_the_run(self):
        cli = engine_reads_as_the_script(self)

        def resave(name, data):  # LibreOffice renumbers every object
            if not name.startswith("ppt/slides/slide"):
                return data
            return re.sub(rb'(<p:cNvPr id=")(\d+)',
                          lambda match: match[1] + str(int(match[2]) + 64).encode(), data)

        pages = [REPORT_TITLE + " Revenue increased 12% Cash generation improved Retained geometry",
                 "Table and link Metric Value Revenue 120 Source link"]
        with tempfile.TemporaryDirectory() as corpus:
            shutil.copyfile(REPORT, Path(corpus, "report.pptx"))
            with Stand_ins(pages=pages, resave=resave):
                code, stdout, _ = run(["--corpus", corpus, "--glassslides-cli", cli])
        report = json.loads(stdout)
        self.assertEqual(code, 0, stdout)
        self.assertTrue(report["passed"])
        self.assertEqual(report["files"][0]["checks"]["resave_text"]["status"], "pass")
        self.assertEqual(report["files"][0]["checks"]["resave_anchors"], {"status": "fail", "detail": {
            "slide_parts": {"kept": 2, "total": 2}, "slide_ids": {"kept": 2, "total": 2},
            "object_ids": {"kept": 0, "total": 7}}})


class AggregateTests(unittest.TestCase):
    def test_aggregate_mode_prints_and_writes_counts_only(self):
        with tempfile.TemporaryDirectory() as directory:
            corpus, full, counts = (Path(directory, name) for name in ("private", "full", "counts"))
            for path in (corpus, full, counts):
                path.mkdir()
            deck = corpus / "donor-confidential-deck.pptx"
            shutil.copyfile(REPORT, deck)
            secrets = [deck.stem, "Quarterly", "Revenue", interop.sha256(deck.read_bytes()).hexdigest()]
            arguments = ["--corpus", str(corpus), "--date", "2000-01-01", "--out"]
            evidence = "2000-01-01-slides-nonpowerpoint-interop.json"
            with Stand_ins(convert_fails=True):
                run(arguments + [str(full)])
                code, stdout, stderr = run(arguments + [str(counts), "--aggregate-only"])
            full, written = ((path / evidence).read_text(encoding="utf-8") for path in (full, counts))
        # The full report names the deck and its error, so the checks below can fail.
        self.assertIn(deck.stem, full)
        self.assertIn("could not convert", full)
        self.assertEqual(code, 1)
        self.assertEqual(stderr, "")
        for text in (stdout, written):
            for secret in secrets:
                self.assertNotIn(secret, text)
            report = json.loads(text)
            self.assertNotIn("files", report)
            self.assertEqual(report["scope"], "non-PowerPoint; does not close the PowerPoint gate")
            self.assertEqual(report["summary"]["pdf_converts"], {"pass": 0, "fail": 1, "unverified": 0})
            self.assertEqual(report["summary"]["pdf_page_text"], {"pass": 0, "fail": 0, "unverified": 1})


if __name__ == "__main__":
    unittest.main()
