#!/usr/bin/env python3
"""Non-PowerPoint interoperability check of GlassSlides decks.

Every deck in the native PowerPoint bundle (--bundle, listed by its
source-manifest.json) and every .pptx, .pptm and .potx in a corpus directory
(--corpus) is checked by readers other than GlassSlides. Nothing here is
PowerPoint, so no result closes the PowerPoint gate
(packages/glassslides/docs/native-powerpoint.md).

Checks, per deck:

- package_reads: this script's own ZIP and XML reader lists the slides in
  presentation order and each slide's paragraphs, object ids and notes.
- engine_reading_agrees: GlassSlides' own reading (`glassslides inspect`, the
  internal CLI) names the same slide parts in order, the same object ids (the
  anchors) and the same paragraphs and notes.
- receipt_matches_package (bundle files with an `edit` record only): the parts
  that differ between the base file and this one, compared entry by entry on
  compressed bytes, CRC and method, are exactly the parts the engine's
  receipts say they patched, added and removed, composed in order.
- pdf_converts, pdf_page_count, pdf_page_text: LibreOffice saves the deck as
  PDF; pdfium (GlassPDF's engine, loaded with ctypes) counts one page per
  visible slide and finds every paragraph of each slide in its page's text.
- pptx_resaves, resave_engine_reads, resave_slide_count, resave_text:
  LibreOffice saves the deck as PPTX; GlassSlides reads the save as this
  script's reader does, and the save has the same slide count, and the same
  paragraphs and speaker notes on each slide in order.
- resave_anchors: the save keeps each slide part, `p:sldId` id and object
  `cNvPr` id, so GlassSlides anchors still resolve; the detail counts how
  many of each it kept. A measurement of LibreOffice, not of the deck: its
  failure does not fail the run.

Text compares after NFKC normalisation with whitespace, control and format
characters removed, so line wrapping and bidirectional marks do not count.
PDF text also compares case-insensitively: a layout's `cap="all"` draws a
title in capitals.
LibreOffice runs headless on a private profile with a scrubbed environment,
so it never talks to a running LibreOffice. A check that cannot run is
`unverified`, never `pass`, and names what it lacked.

Exits 1 when any check other than resave_anchors fails or is unverified.
--aggregate-only (for private donor decks) prints and writes counts only: no
file name, hash, text or error message. Standard library only.

    interop-check.py [--bundle DIR] [--corpus DIR] [--out DIR] [--date YYYY-MM-DD]
                     [--glassslides-cli PATH] [--pdfium LIBRARY] [--aggregate-only]

Build the CLI with `cargo build -p glassslides-cli` in packages/glassslides
and pass --glassslides-cli or set GLASSSLIDES_CLI.
"""
from datetime import date
from hashlib import sha256
from pathlib import Path
import argparse
import ctypes
import json
import os
import posixpath
import subprocess
import sys
import tempfile
import unicodedata
import xml.etree.ElementTree as ET
from zipfile import ZipFile

FIXTURES = Path(__file__).resolve().parents[1] / "crates/glassslides-core/fixtures/slides"
sys.path.insert(0, str(FIXTURES))
from libreoffice_artwork_probe import convert  # noqa: E402
from libreoffice_assertion_probe import save_as_pptx  # noqa: E402
from libreoffice_geometry_probe import TIMEOUT_SECONDS, soffice, version  # noqa: E402

SCOPE = "non-PowerPoint; does not close the PowerPoint gate"
CHECKS = ["package_reads", "engine_reading_agrees", "receipt_matches_package",
          "pdf_converts", "pdf_page_count", "pdf_page_text",
          "pptx_resaves", "resave_engine_reads", "resave_slide_count", "resave_text", "resave_anchors"]
# Checks whose failure describes the other application, not the deck.
MEASUREMENTS = {"resave_anchors"}
DECK_SUFFIXES = {".pptx", ".pptm", ".potx"}
DETAIL_LIMIT = 5

P = "{http://schemas.openxmlformats.org/presentationml/2006/main}"
A = "{http://schemas.openxmlformats.org/drawingml/2006/main}"
R = "{http://schemas.openxmlformats.org/officeDocument/2006/relationships}"
PACKAGE_RELATIONSHIPS = "{http://schemas.openxmlformats.org/package/2006/relationships}"
NOTES_SLIDE = "http://schemas.openxmlformats.org/officeDocument/2006/relationships/notesSlide"
GROUP_PROPERTIES = {"nvGrpSpPr", "grpSpPr", "extLst"}


def local(tag):
    return tag.rsplit("}", 1)[-1]


def squash(text):
    """Text as compared: NFKC, without whitespace, control or format characters."""
    return "".join(ch for ch in unicodedata.normalize("NFKC", text)
                   if not ch.isspace() and unicodedata.category(ch) not in ("Cc", "Cf"))


# --- this script's own reader ------------------------------------------------

def relationships(package, part):
    """A part's relationships: id -> (type, part name)."""
    folder, name = posixpath.split(part)
    rels = posixpath.join(folder, "_rels", name + ".rels")
    if rels not in package.namelist():
        return {}
    found = {}
    for rel in ET.fromstring(package.read(rels)).iter(PACKAGE_RELATIONSHIPS + "Relationship"):
        if rel.get("TargetMode") == "External":
            continue
        target = rel.get("Target")
        target = target.lstrip("/") if target.startswith("/") else posixpath.normpath(
            posixpath.join(folder, target))
        found[rel.get("Id")] = (rel.get("Type"), target)
    return found


def paragraphs(node):
    """Each `a:p` under node, in document order, as text; `a:br` is a line
    break. `mc:Fallback` repeats its `mc:Choice`, so it is skipped."""
    found = []

    def walk(element):
        if local(element.tag) == "Fallback":
            return
        if element.tag == A + "p":
            found.append("".join("\n" if child.tag == A + "br" else child.text or ""
                                 for child in element.iter() if child.tag in (A + "t", A + "br")))
            return
        for child in element:
            walk(child)

    walk(node)
    return found


def read_deck(path):
    """Each slide in presentation order: its part, `p:sldId` id, visibility,
    top-level objects (`cNvPr` id and paragraphs) and notes paragraphs."""
    with ZipFile(path) as package:
        presentation = ET.fromstring(package.read("ppt/presentation.xml"))
        targets = relationships(package, "ppt/presentation.xml")
        slides = []
        for slide_id in presentation.find(P + "sldIdLst"):
            part = targets[slide_id.get(R + "id")][1]
            root = ET.fromstring(package.read(part))
            objects = []
            for child in root.find(P + "cSld").find(P + "spTree"):
                if local(child.tag) in GROUP_PROPERTIES:
                    continue
                properties = child.find(".//" + P + "cNvPr")
                objects.append({"id": None if properties is None else properties.get("id"),
                                "paragraphs": paragraphs(child)})
            notes = []
            for kind, target in relationships(package, part).values():
                if kind == NOTES_SLIDE:
                    tree = ET.fromstring(package.read(target)).find(P + "cSld").find(P + "spTree")
                    for shape in tree.iter(P + "sp"):
                        placeholder = shape.find(".//" + P + "ph")
                        if placeholder is not None and placeholder.get("type") == "body":
                            notes += paragraphs(shape)
            slides.append({"part": part, "slide_id": slide_id.get("id"),
                           "visible": root.get("show") not in ("0", "false"),
                           "objects": objects, "notes": notes})
        return slides


def slide_text(slide):
    """A slide's non-empty paragraphs, in object order."""
    return [text for shape in slide["objects"] for text in shape["paragraphs"] if squash(text)]


def compared(slide):
    """What a resave must keep of a slide: its paragraphs and notes, compared form."""
    return ([squash(text) for text in slide_text(slide)],
            [squash(text) for text in slide["notes"] if squash(text)])


# --- GlassSlides' own reading ------------------------------------------------

def engine_descriptor(cli, path):
    """The deck's descriptor from `glassslides inspect`."""
    completed = subprocess.run([cli, "inspect", str(path)], capture_output=True, text=True,
                               timeout=TIMEOUT_SECONDS)
    if completed.returncode != 0:
        raise RuntimeError(f"glassslides inspect exited {completed.returncode}")
    return json.loads(completed.stdout)["descriptor"]


def engine_paragraphs(shape):
    """A descriptor shape's paragraphs: its own, its table cells', then its
    group members', in order."""
    found = ["".join(run["text"] for run in paragraph["runs"]) for paragraph in shape["paragraphs"]]
    for row in (shape["table"] or {}).get("rows", []):
        for cell in row["cells"]:
            found += ["".join(run["text"] for run in paragraph["runs"]) for paragraph in cell["paragraphs"]]
    for member in shape["members"]:
        found += engine_paragraphs(member)
    return found


def check_engine(descriptor, slides):
    """Where GlassSlides' reading and this script's differ, slide by slide."""
    def ours(slide):
        return {"part": slide["part"], "object_ids": [shape["id"] for shape in slide["objects"]],
                "text": [[squash(text) for text in shape["paragraphs"] if squash(text)]
                         for shape in slide["objects"]],
                "notes": squash("".join(slide["notes"]))}

    def theirs(slide):
        return {"part": slide["part"],
                "object_ids": [shape["anchor"]["shape_id"] for shape in slide["shapes"]],
                "text": [[squash(text) for text in engine_paragraphs(shape) if squash(text)]
                         for shape in slide["shapes"]],
                "notes": squash(slide["notes"] or "")}

    differences = [{"slide": index + 1, "differs": [key for key in a if a[key] != b[key]]}
                   for index, (a, b) in enumerate(zip(map(ours, slides), map(theirs, descriptor["slides"])))
                   if a != b]
    detail = {"slides": [len(slides), len(descriptor["slides"])], "slides_differing": len(differences),
              "first_differences": differences[:DETAIL_LIMIT]}
    return ("pass" if not differences and len(slides) == len(descriptor["slides"]) else "fail"), detail


# --- receipts against the packages -------------------------------------------

def raw_entries(path):
    """Each entry's compression method, CRC and compressed bytes."""
    entries = {}
    with open(path, "rb") as handle, ZipFile(path) as package:
        for info in package.infolist():
            if info.is_dir():
                continue
            handle.seek(info.header_offset)
            header = handle.read(30)
            name_length = int.from_bytes(header[26:28], "little")
            extra_length = int.from_bytes(header[28:30], "little")
            handle.seek(info.header_offset + 30 + name_length + extra_length)
            entries[info.filename] = (info.compress_type, info.CRC, handle.read(info.compress_size))
    return entries


def package_change(base, output):
    """part -> patched | added | removed, for every entry that differs."""
    before, after = raw_entries(base), raw_entries(output)
    change = {}
    for name in before.keys() | after.keys():
        if name not in after:
            change[name] = "removed"
        elif name not in before:
            change[name] = "added"
        elif before[name] != after[name]:
            change[name] = "patched"
    return change


def receipt_change(preservation):
    """The net change of transactions applied in order. A part's presence in
    the base follows from the first receipt naming it, and in the output from
    the last."""
    first, last = {}, {}
    for report in preservation:
        for kind in ("patched", "added", "removed"):
            for part in report[f"parts_{kind}"]:
                first.setdefault(part, kind)
                last[part] = kind
    change = {}
    for part, kind in first.items():
        in_base, in_output = kind != "added", last[part] != "removed"
        if in_base or in_output:
            change[part] = "patched" if in_base and in_output else "added" if in_output else "removed"
    return change


def check_receipt(base, output, edit):
    package, receipts = package_change(base, output), receipt_change(edit["preservation"])
    differs = sorted(part for part in package.keys() | receipts.keys()
                     if package.get(part) != receipts.get(part))
    detail = {"base": edit["base"], "transactions": len(edit["preservation"]),
              "parts_changed": len(package)}
    if differs:
        detail["differs"] = [{"part": part, "package": package.get(part), "receipts": receipts.get(part)}
                             for part in differs[:DETAIL_LIMIT]]
    return ("pass" if not differs else "fail"), detail


# --- pdfium ------------------------------------------------------------------

def pdfium_library(argument):
    """The pdfium library: --pdfium, else GLASSWORK_PDFIUM_LIB_DIR (as the
    desktop reads it), else the repository's resources/pdfium."""
    names = ["libpdfium.dylib", "libpdfium.so", "pdfium.dll"]
    candidates = [Path(argument)] if argument else []
    if os.environ.get("GLASSWORK_PDFIUM_LIB_DIR"):
        candidates.append(Path(os.environ["GLASSWORK_PDFIUM_LIB_DIR"]))
    candidates += sorted(path for path in Path(__file__).resolve().parents[3].glob("resources/pdfium/*")
                         if path.is_dir())
    for candidate in candidates:
        for path in [candidate] if candidate.is_file() else [candidate / name for name in names]:
            if path.is_file():
                return path
    return None


class Pdfium:
    def __init__(self, path):
        self.lib = lib = ctypes.CDLL(str(path))
        lib.FPDF_LoadDocument.restype = ctypes.c_void_p
        lib.FPDF_LoadDocument.argtypes = [ctypes.c_char_p, ctypes.c_char_p]
        lib.FPDF_GetPageCount.argtypes = [ctypes.c_void_p]
        lib.FPDF_LoadPage.restype = ctypes.c_void_p
        lib.FPDF_LoadPage.argtypes = [ctypes.c_void_p, ctypes.c_int]
        lib.FPDFText_LoadPage.restype = ctypes.c_void_p
        lib.FPDFText_LoadPage.argtypes = [ctypes.c_void_p]
        lib.FPDFText_CountChars.argtypes = [ctypes.c_void_p]
        lib.FPDFText_GetText.argtypes = [ctypes.c_void_p, ctypes.c_int, ctypes.c_int, ctypes.c_void_p]
        lib.FPDFText_ClosePage.argtypes = [ctypes.c_void_p]
        lib.FPDF_ClosePage.argtypes = [ctypes.c_void_p]
        lib.FPDF_CloseDocument.argtypes = [ctypes.c_void_p]
        lib.FPDF_InitLibrary()

    def pages(self, path):
        """Each page's text."""
        lib = self.lib
        document = lib.FPDF_LoadDocument(str(path).encode(), None)
        if not document:
            raise ValueError("pdfium could not open the PDF")
        try:
            texts = []
            for index in range(lib.FPDF_GetPageCount(document)):
                page = lib.FPDF_LoadPage(document, index)
                text = lib.FPDFText_LoadPage(page)
                count = lib.FPDFText_CountChars(text)
                buffer = ctypes.create_string_buffer((count + 1) * 2)
                written = lib.FPDFText_GetText(text, 0, count, buffer)
                texts.append(buffer.raw[:max(written - 1, 0) * 2].decode("utf-16-le"))
                lib.FPDFText_ClosePage(text)
                lib.FPDF_ClosePage(page)
            return texts
        finally:
            lib.FPDF_CloseDocument(document)


# --- one deck ----------------------------------------------------------------

def unverified(why):
    return "unverified", why


def described(error):
    return f"{type(error).__name__}: {error}"


def engine_agrees(cli, path, slides):
    """GlassSlides' reading of path against this script's (`slides`)."""
    if slides is None:
        return unverified("needs the deck's own reading")
    if cli is None:
        return unverified("glassslides CLI not configured; build glassslides-cli and pass "
                          "--glassslides-cli or set GLASSSLIDES_CLI")
    try:
        return check_engine(engine_descriptor(cli, path), slides)
    except Exception as error:  # GlassSlides refusing the deck is the finding
        return "fail", described(error)


def check_deck(path, edit, base, binary, cli, pdfium, work):
    """Every check of one deck: name -> (status, detail)."""
    results = {}
    try:
        slides = read_deck(path)
        results["package_reads"] = "pass", {"slides": len(slides)}
    except Exception as error:  # an unreadable package is the finding
        results["package_reads"] = "fail", described(error)
        slides = None
    results["engine_reading_agrees"] = engine_agrees(cli, path, slides)
    if edit is not None and base is None:
        results["receipt_matches_package"] = unverified(f"base {edit['base']} is not in the bundle")
    elif edit is not None:
        try:
            results["receipt_matches_package"] = check_receipt(base, path, edit)
        except Exception as error:  # a package the comparison cannot read is the finding
            results["receipt_matches_package"] = "fail", described(error)

    try:
        pdf = convert(binary, path, work, "pdf")
        if not pdf.is_file():
            raise FileNotFoundError("LibreOffice exited 0 and wrote no PDF")
        results["pdf_converts"] = "pass", None
    except Exception as error:
        results["pdf_converts"] = "fail", described(error)
        pdf = None
    pages, why = None, None
    if pdf is None:
        why = "needs the PDF"
    elif slides is None:
        why = "needs the deck's own reading"
    elif pdfium is None:
        why = "pdfium library not found; set GLASSWORK_PDFIUM_LIB_DIR or pass --pdfium"
    else:
        try:
            pages = pdfium.pages(pdf)
        except Exception as error:
            why = f"pdfium could not read LibreOffice's PDF: {described(error)}"
    if pdf is not None:
        pdf.unlink()
    if pages is None:
        results["pdf_page_count"] = results["pdf_page_text"] = unverified(why)
    else:
        visible = [slide for slide in slides if slide["visible"]]
        results["pdf_page_count"] = ("pass" if len(pages) == len(visible) else "fail",
                                     {"pages": len(pages), "visible_slides": len(visible)})
        missing = [{"slide": index + 1, "paragraph": text}
                   for index, (slide, page) in enumerate(zip(visible, pages))
                   for text in slide_text(slide)
                   if squash(text).casefold() not in squash(page).casefold()]
        checked = sum(len(slide_text(slide)) for slide in visible[:len(pages)])
        results["pdf_page_text"] = ("pass" if pages and not missing else "fail",
                                    {"paragraphs": checked, "missing": len(missing),
                                     "first_missing": missing[:DETAIL_LIMIT]})

    saved_path = None
    try:
        saved_path = save_as_pptx(binary, path, work)
        if not saved_path.is_file():
            raise FileNotFoundError("LibreOffice exited 0 and wrote no PPTX")
        saved = read_deck(saved_path)
        results["pptx_resaves"] = "pass", None
        results["resave_engine_reads"] = engine_agrees(cli, saved_path, saved)
    except Exception as error:
        results["pptx_resaves"] = "fail", described(error)
        saved = None
    finally:  # a later deck with the same name must never read this save as its own
        if saved_path is not None:
            saved_path.unlink(missing_ok=True)
    if saved is None or slides is None:
        missing = "the save" if saved is None else "the deck's own reading"
        for name in ("resave_engine_reads", "resave_slide_count", "resave_text", "resave_anchors"):
            results.setdefault(name, unverified(f"needs {missing}"))
        return results
    results["resave_slide_count"] = ("pass" if len(saved) == len(slides) else "fail",
                                     {"source": len(slides), "saved": len(saved)})
    pairs = list(zip(slides, saved))
    differing = [index for index, (a, b) in enumerate(pairs) if compared(a) != compared(b)]
    detail = {"slides_compared": len(pairs), "slides_differing": len(differing)}
    if differing:
        a, b = pairs[differing[0]]
        detail["first_difference"] = {
            "slide": differing[0] + 1,
            "source": {"text": slide_text(a), "notes": a["notes"]},
            "saved": {"text": slide_text(b), "notes": b["notes"]}}
    results["resave_text"] = ("pass" if not differing and len(saved) == len(slides) else "fail",
                              detail)
    # Kept: the same slide part or `p:sldId` id at the same slide position, and
    # the same `cNvPr` id at the same object position on that slide.
    kept = {"slide_parts": {"kept": sum(a["part"] == b["part"] for a, b in pairs),
                            "total": len(slides)},
            "slide_ids": {"kept": sum(a["slide_id"] == b["slide_id"] for a, b in pairs),
                          "total": len(slides)},
            "object_ids": {"kept": sum(ours["id"] == theirs["id"] for a, b in pairs
                                       for ours, theirs in zip(a["objects"], b["objects"])),
                           "total": sum(len(slide["objects"]) for slide in slides)}}
    every_kept = all(count["kept"] == count["total"] for count in kept.values())
    results["resave_anchors"] = ("pass" if every_kept and len(saved) == len(slides) else "fail", kept)
    return results


# --- the run -----------------------------------------------------------------

def decks(arguments):
    """(set, path, edit record, base path) for every deck to check."""
    found = []
    if arguments.bundle:
        bundle = Path(arguments.bundle)
        for entry in json.loads((bundle / "source-manifest.json").read_text(encoding="utf-8")):
            path = bundle / entry["file"]
            edit = entry.get("edit")
            if sha256(path.read_bytes()).hexdigest() != entry["sha256"]:
                sys.exit(f"interop-check.py: {path} does not match source-manifest.json; regenerate the bundle")
            base = bundle / edit["base"] if edit and (bundle / edit["base"]).is_file() else None
            found.append(("bundle", path, edit, base))
    if arguments.corpus:
        for path in sorted(Path(arguments.corpus).iterdir()):
            if path.suffix in DECK_SUFFIXES and path.is_file():
                found.append(("corpus", path, None, None))
    return found


def summarise(files):
    summary = {name: {"pass": 0, "fail": 0, "unverified": 0} for name in CHECKS}
    for entry in files:
        for name, (status, _) in entry["checks"].items():
            summary[name][status] += 1
    return {name: counts for name, counts in summary.items() if any(counts.values())}


def main(argv=None):
    parser = argparse.ArgumentParser(description=__doc__.split("\n")[0])
    parser.add_argument("--bundle", help="the native PowerPoint bundle directory")
    parser.add_argument("--corpus", help="a directory of .pptx, .pptm and .potx decks")
    parser.add_argument("--out", help="write <date>-slides-nonpowerpoint-interop.json here")
    parser.add_argument("--date", default=date.today().isoformat(),
                        help="the date that names the evidence file (default: today)")
    parser.add_argument("--glassslides-cli", default=os.environ.get("GLASSSLIDES_CLI"),
                        help="the internal glassslides CLI (default: GLASSSLIDES_CLI)")
    parser.add_argument("--pdfium", help="the pdfium library, or a directory holding it")
    parser.add_argument("--aggregate-only", action="store_true",
                        help="report counts only: no file name, hash, text or error")
    arguments = parser.parse_args(argv)
    if not (arguments.bundle or arguments.corpus):
        parser.error("name --bundle, --corpus or both")
    if arguments.glassslides_cli and not os.access(arguments.glassslides_cli, os.X_OK):
        parser.error(f"--glassslides-cli {arguments.glassslides_cli} is not an executable file")
    targets = decks(arguments)
    binary = soffice()
    library = pdfium_library(arguments.pdfium)
    pdfium = Pdfium(library) if library else None
    files = []
    with tempfile.TemporaryDirectory() as work:
        reader = version(binary, work)
        for index, (deck_set, path, edit, base) in enumerate(targets, 1):
            if not arguments.aggregate_only:
                print(f"[{index}/{len(targets)}] {deck_set} {path.name}", file=sys.stderr)
            checks = check_deck(path.resolve(), edit, base, binary, arguments.glassslides_cli,
                                pdfium, work)
            files.append({"set": deck_set, "file": path.name,
                          "sha256": sha256(path.read_bytes()).hexdigest(),
                          "checks": {name: checks[name] for name in CHECKS if name in checks}})
    summary = summarise(files)
    failed = any(counts["fail"] or counts["unverified"]
                 for name, counts in summary.items() if name not in MEASUREMENTS)
    report = {"scope": SCOPE, "run_date": date.today().isoformat(),
              "readers": {"libreoffice": reader,
                          "glassslides": "glassslides inspect" if arguments.glassslides_cli else "not configured",
                          "pdf_text": "pdfium via ctypes" if pdfium else "not found",
                          "package": "interop-check.py's ZIP and XML reader"},
              "measurements": sorted(MEASUREMENTS), "decks": len(files), "summary": summary,
              "passed": not failed}
    if not arguments.aggregate_only:
        report["files"] = [entry | {"checks": {name: {"status": status, "detail": detail}
                                               for name, (status, detail) in entry["checks"].items()}}
                           for entry in files]
    text = json.dumps(report, indent=2, ensure_ascii=False) + "\n"
    if arguments.out:
        Path(arguments.out, f"{arguments.date}-slides-nonpowerpoint-interop.json").write_text(
            text, encoding="utf-8")
    print(text if not arguments.out or arguments.aggregate_only else json.dumps(summary, indent=2))
    return 1 if failed else 0


if __name__ == "__main__":
    sys.exit(main())
