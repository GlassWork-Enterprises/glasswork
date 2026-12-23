#!/usr/bin/env python3
"""Grade a doc-tasks run with independent saved-artifact readers.

Usage: grade.py TASK_DIR OUTPUT_DIR [--variant NAME]
  [--artifact LOGICAL=ACTUAL] [--manifest FILE] [--transcript FILE]
  [--glassslides-cli PATH]

An explicit artifact mapping selects the final file, including alternate
names; otherwise the highest _vNN version wins. An automatic selection of
a staged input fails instead of earning partial credit. A read-only task
can explicitly map its input, which remains marked graded_input:true.

Results name {section, index, kind, status, document, graded_input, detail}.
Only pass earns credit. fail means a missing/broken artifact or an unmet
assertion; not_implemented means unsupported assertions or absent behavioral
evidence; error means a required reader is unavailable. Exit 0 requires
all passes, 1 means a non-pass, 2 means invalid task/manifest/transcript data.

Readers are openpyxl, python-docx, python-pptx and pypdf. They check saved
structure/values, not native layout. Formulas use saved cached values and
are never recalculated. The optional GlassSlides CLI adds an open check;
it is not used for semantic assertions. See README for trace contracts.
"""

from __future__ import annotations

import argparse
import datetime
import importlib
import json
import math
import os
import posixpath
import re
import subprocess
import sys
import zipfile
from dataclasses import dataclass, field
from pathlib import Path
from urllib.parse import unquote
from xml.etree import ElementTree

try:
    import yaml
except ImportError:  # pragma: no cover
    sys.exit("grade.py requires PyYAML")

# The assertion vocabulary has one home: the corpus schema.
from validate_corpus import ASSERTIONS, BEHAVIORAL

PASS, FAIL, NOT_IMPLEMENTED, ERROR = "pass", "fail", "not_implemented", "error"
TEXT_OPERATORS = ("equals", "contains", "not_contains", "matches", "pattern")
INSPECT_TIMEOUT_SECONDS = 120

CONTENT_TYPES_NS = "{http://schemas.openxmlformats.org/package/2006/content-types}"
RELATIONSHIPS_NS = "{http://schemas.openxmlformats.org/package/2006/relationships}"
OFFICE_DOCUMENT = "http://schemas.openxmlformats.org/officeDocument/2006/relationships/officeDocument"
# The main part's content type each deck extension promises (lower case, as
# compared). PowerPoint refuses a package whose name and type disagree.
PPTX_MAIN_TYPES = {
    ".pptx": "application/vnd.openxmlformats-officedocument.presentationml.presentation.main+xml",
    ".pptm": "application/vnd.ms-powerpoint.presentation.macroenabled.main+xml",
    ".potx": "application/vnd.openxmlformats-officedocument.presentationml.template.main+xml",
}


class GradeError(Exception):
    """The task, not the run, is wrong: grading cannot start or continue."""


class ReaderUnavailable(Exception):
    """A reader this grade needs is missing or failed on its own."""


class Failure(Exception):
    """The document fails for the stated reason: the reader refused it, or
    it lacks what the assertion names."""


@dataclass
class Run:
    """What graders share within one grade: the readers and what they read."""
    glassslides_cli: str | None = None
    variant_input: Path | None = None
    inspections: dict[Path, dict] = field(default_factory=dict)
    documents: dict[tuple[str, Path], object] = field(default_factory=dict)


def read_document(run: Run, document: Path, reader: str):
    """Independent libraries, cached only within this grading run."""
    key = (reader, document)
    if key in run.documents:
        return run.documents[key]
    module = {"xlsx": "openpyxl", "xlsx_values": "openpyxl", "docx": "docx",
              "pptx": "pptx", "pdf": "pypdf"}[reader]
    try:
        library = importlib.import_module(module)
    except ImportError as error:
        raise ReaderUnavailable(f"{module} is unavailable; install doc-tasks/requirements.txt") from error
    try:
        if reader.startswith("xlsx"):
            value = library.load_workbook(document, data_only=reader == "xlsx_values")
        elif reader == "docx":
            value = library.Document(document)
        elif reader == "pptx":
            value = library.Presentation(document)
        else:
            value = library.PdfReader(document, strict=True)
            # Parsing can be lazy. Force the page tree before caching it.
            list(value.pages)
    except Exception as error:
        raise Failure(f"{module} refused it: {error}") from error
    run.documents[key] = value
    return value


# ── documents ────────────────────────────────────────────────────────

def document_name(spec: dict, assertion: dict) -> str:
    """The file an assertion grades: its `path`, else the one path the
    task's assertions name in the task's format."""
    if "path" in assertion:
        return assertion["path"]
    suffix = "." + spec["format"]
    names = {
        a["path"] for a in spec["assertions"]
        if "path" in a and Path(a["path"]).suffix.lower() == suffix
    }
    if len(names) != 1:
        raise GradeError(
            f"cannot tell which {spec['format']} file the task grades: {sorted(names)}"
        )
    return names.pop()


def staged_inputs(spec: dict) -> set[str]:
    """The names the runner stages a run with: its seeds and `work_file`."""
    seed = spec.get("seed")
    names = {Path(s).name for s in ([seed] if isinstance(seed, str) else seed or [])}
    return names | ({spec["work_file"]} if spec.get("work_file") else set())


def newest_version(output_dir: Path, name: str) -> Path | None:
    """The highest `_vNN` version of `name` in `output_dir`, else None.

    GlassWork's convention, `versioned_path` in
    apps/desktop/src-tauri/src/storage/artifact_versions.rs (test_grade.py
    locks the two): the original counts as v1 and copies are `stem_v02.ext`,
    `stem_v03.ext`, ... `stem_v100.ext`. Versions compare as numbers, never
    by name or modification time.
    """
    path = Path(name)
    stem, suffix = path.stem, path.suffix
    numbered = re.fullmatch(r"(.*)_v(\d+)", stem)
    family = numbered.group(1) if numbered else stem
    versions: dict[int, list[Path]] = {}
    for candidate in output_dir.iterdir():
        if not candidate.is_file() or candidate.suffix != suffix:
            continue
        if candidate.stem == family:
            number = 1
        else:
            match = re.fullmatch(re.escape(family) + r"_v(\d+)", candidate.stem)
            if not match:
                continue
            number = int(match.group(1))
        versions.setdefault(number, []).append(candidate)
    if not versions:
        return None
    newest = versions[max(versions)]
    if len(newest) > 1:
        raise GradeError(
            f"{sorted(p.name for p in newest)} all claim version {max(versions)} of {name}"
        )
    return newest[0]


# ── comparisons ──────────────────────────────────────────────────────

def operator(assertion: dict, allowed: tuple[str, ...]) -> str:
    present = [op for op in TEXT_OPERATORS if op in assertion]
    if len(present) != 1 or present[0] not in allowed:
        raise GradeError(
            f"{assertion['kind']} needs exactly one of {list(allowed)}, got {present}"
        )
    return present[0]


def compare_text(assertion: dict, actual: str) -> bool:
    op = operator(assertion, TEXT_OPERATORS)
    expected = assertion[op]
    if op == "equals":
        return actual == expected
    if op == "contains":
        return expected in actual
    if op == "not_contains":
        return expected not in actual
    return re.search(expected, actual) is not None


def typed_equal(expected, actual) -> bool:
    """README: numbers and booleans compare typed, so 3 never equals "3"."""
    return type(expected) is type(actual) and expected == actual


# ── common graders ───────────────────────────────────────────────────

def grade_file_exists(run: Run, assertion: dict, document: Path) -> tuple[str, str]:
    return PASS, "exists"


# ── pptx, independently read by python-pptx ───────────────────────────

def inspect_pptx(run: Run, document: Path) -> dict:
    """The deck's descriptor from `glassslides inspect`, read once per run."""
    if document in run.inspections:
        return run.inspections[document]
    cli = run.glassslides_cli
    if not cli:
        raise ReaderUnavailable(
            "the glassslides CLI is not configured: build it with "
            "`cargo build -p glassslides-cli` in packages/glassslides and pass "
            "--glassslides-cli or set GLASSSLIDES_CLI"
        )
    try:
        completed = subprocess.run(
            [cli, "inspect", str(document)],
            capture_output=True,
            text=True,
            timeout=INSPECT_TIMEOUT_SECONDS,
        )
    except (OSError, subprocess.TimeoutExpired) as error:
        raise ReaderUnavailable(f"glassslides CLI {cli!r} did not run: {error}") from error
    if completed.returncode == 1:
        raise Failure(f"GlassSlides refused it: {completed.stderr.strip()}")
    if completed.returncode != 0:
        raise ReaderUnavailable(
            f"glassslides CLI exited {completed.returncode}: {completed.stderr.strip()}"
        )
    try:
        descriptor = json.loads(completed.stdout)["descriptor"]
    except (json.JSONDecodeError, KeyError, TypeError) as error:
        raise ReaderUnavailable(f"glassslides CLI printed no descriptor: {error}") from error
    run.inspections[document] = descriptor
    return descriptor


def pptx_slides(run: Run, document: Path):
    return read_document(run, document, "pptx").slides


def one_slide(run: Run, assertion: dict, document: Path):
    """The 1-based `slide`; a deck without it fails."""
    slides = pptx_slides(run, document)
    number = assertion["slide"]
    if not isinstance(number, int) or isinstance(number, bool) or number < 1:
        raise GradeError(f"slide must be a 1-based integer, got {number!r}")
    if number > len(slides):
        raise Failure(f"the deck has {len(slides)} slide(s), no slide {number}")
    return slides[number - 1]


def pptx_slide_count(run: Run, assertion: dict, document: Path) -> tuple[str, str]:
    operator(assertion, ("equals",))
    count = len(pptx_slides(run, document))
    return (PASS if typed_equal(assertion["equals"], count) else FAIL), f"{count} slides"


def pptx_slide_title(run: Run, assertion: dict, document: Path) -> tuple[str, str]:
    """The slide's title placeholder (`title` or `ctrTitle`) text; a slide
    without one fails, whatever other text it shows."""
    slide = one_slide(run, assertion, document)
    title_shape = slide.shapes.title
    if title_shape is None:
        return FAIL, f"slide {assertion['slide']} has no title placeholder"
    title = title_shape.text
    return (PASS if compare_text(assertion, title) else FAIL), f"title {title!r}"


def pptx_slide_has_text(run: Run, assertion: dict, document: Path) -> tuple[str, str]:
    """One text frame, table cell or group member holds the text;
    a needle never spans two objects. Native chart caches are not text."""
    operator(assertion, ("contains",))
    slide = one_slide(run, assertion, document)
    needle = assertion["contains"]
    def texts(shapes):
        for shape in shapes:
            if shape.has_text_frame:
                yield shape.text
            if shape.has_table:
                for row in shape.table.rows:
                    for cell in row.cells:
                        yield cell.text
            if hasattr(shape, "shapes"):
                yield from texts(shape.shapes)
    found = any(needle in text for text in texts(slide.shapes))
    return (PASS if found else FAIL), ("found" if found else f"no object shows {needle!r}")


def pptx_file_well_formed(run: Run, assertion: dict, document: Path) -> tuple[str, str]:
    """Independent package and reader checks; optional core open check."""
    problem = ooxml_package_problem(document, PPTX_MAIN_TYPES)
    if problem:
        return FAIL, problem
    read_document(run, document, "pptx")
    if run.glassslides_cli:
        inspect_pptx(run, document)
    return PASS, "package consistent; python-pptx opens it" + (
        "; GlassSlides also opens it" if run.glassslides_cli else "")


def ooxml_package_problem(document: Path, main_types: dict[str, str]) -> str | None:
    """The first way `document` is not a consistent OOXML package, else None:
    the zip opens and its CRCs hold, `[Content_Types].xml` parses and types
    every part, the main part's type matches the file's extension, and every
    internal relationship reaches a part."""
    try:
        package = zipfile.ZipFile(document)
    except (zipfile.BadZipFile, OSError) as error:
        return f"not a zip package: {error}"
    with package:
        try:
            corrupt = package.testzip()
            names = [n for n in package.namelist() if not n.endswith("/")]
            parts = {n.lower(): n for n in names}
            types = ElementTree.fromstring(package.read("[Content_Types].xml"))
            rels = {n: ElementTree.fromstring(package.read(n)) for n in names if n.endswith(".rels")}
        except KeyError:
            return "no [Content_Types].xml"
        except (zipfile.BadZipFile, ElementTree.ParseError, OSError) as error:
            return f"unreadable package: {error}"
    if corrupt:
        return f"corrupt zip member: {corrupt}"

    defaults = {
        d.get("Extension", "").lower(): d.get("ContentType", "")
        for d in types.iter(CONTENT_TYPES_NS + "Default")
    }
    overrides = {
        o.get("PartName", "").lower(): o.get("ContentType", "")
        for o in types.iter(CONTENT_TYPES_NS + "Override")
    }

    def content_type(name: str) -> str | None:
        base = posixpath.basename(name)  # `.rels` is all extension
        extension = base.rpartition(".")[2].lower() if "." in base else ""
        return overrides.get("/" + name.lower()) or defaults.get(extension)

    for name in names:
        if name != "[Content_Types].xml" and not content_type(name):
            return f"part {name} has no content type"

    main = None
    for rels_name, root in rels.items():
        folder = posixpath.dirname(posixpath.dirname(rels_name))  # beside `_rels/`
        for relationship in root.iter(RELATIONSHIPS_NS + "Relationship"):
            if relationship.get("TargetMode") == "External":
                continue
            target = unquote(relationship.get("Target", "").split("#", 1)[0])
            if not target:
                continue
            part = posixpath.normpath(
                target.lstrip("/") if target.startswith("/") else posixpath.join(folder, target)
            )
            if part.lower() not in parts:
                return f"{rels_name} {relationship.get('Id')} targets missing part {part}"
            if rels_name == "_rels/.rels" and relationship.get("Type") == OFFICE_DOCUMENT:
                main = parts[part.lower()]
    if main is None:
        return "no officeDocument relationship in _rels/.rels"
    expected = main_types.get(document.suffix.lower())
    if expected is None:
        return f"{document.name}: the extension is not one of {sorted(main_types)}"
    actual = (content_type(main) or "").lower()
    if actual != expected:
        return f"{document.name} needs main part type {expected}, but {main} is {actual}"
    return None


# ── xlsx, docx and pdf independent artifact assertions ───────────────

MAIN_TYPES = {
    "xlsx": {".xlsx": "application/vnd.openxmlformats-officedocument.spreadsheetml.sheet.main+xml"},
    "docx": {".docx": "application/vnd.openxmlformats-officedocument.wordprocessingml.document.main+xml"},
}


def file_well_formed(run: Run, assertion: dict, document: Path) -> tuple[str, str]:
    fmt = document.suffix.lower().lstrip(".")
    if fmt not in ("xlsx", "docx", "pdf"):
        return FAIL, f"unsupported artifact extension {document.suffix!r}"
    if fmt in MAIN_TYPES:
        problem = ooxml_package_problem(document, MAIN_TYPES[fmt])
        if problem:
            return FAIL, problem
    read_document(run, document, fmt)
    return PASS, f"independent {fmt} reader opens it; structural check, not a visual check"


def numeric_index(items, number, label: str, base: int = 0):
    if type(number) is not int or number < base:
        raise GradeError(f"{label} must be an integer >= {base}, got {number!r}")
    if number - base >= len(items):
        raise Failure(f"no {label} {number}; found {len(items)}")
    return items[number - base]


def rendered_value(value) -> str:
    if isinstance(value, datetime.datetime):
        return value.date().isoformat() if value.time() == datetime.time() else value.isoformat()
    if isinstance(value, (datetime.date, datetime.time)):
        return value.isoformat()
    if isinstance(value, bool):
        return "TRUE" if value else "FALSE"
    if isinstance(value, float) and value.is_integer():
        return str(int(value))
    return "" if value is None else str(value)


def seed_workbook(run: Run):
    if run.variant_input is None:
        raise GradeError("this assertion needs a variant workbook")
    return read_document(run, run.variant_input, "xlsx")


def is_percent_format(number_format: str) -> bool:
    # Quoted text, escapes, bracket conditions/colors and spacing directives
    # can contain a literal percent sign without scaling the displayed value.
    tokens = re.sub(r'"[^"]*"|\\.|\[[^\]]*\]|[_*].', '', number_format)
    sections = tokens.split(';')[:3]  # A fourth section, if present, formats text.
    numeric = [part for part in sections if re.search(r'[0#?]', part)]
    return bool(numeric) and all('%' in part for part in numeric)


def check_filled_column(run: Run, sheet, assertion: dict) -> tuple[str, str]:
    from openpyxl.formula.translate import Translator

    first = sheet[assertion["first_cell"]]
    seed = seed_workbook(run)[sheet.title]
    key = assertion["seed_key_column"]
    rows = [row for row in range(first.row, seed.max_row + 1) if seed[f"{key}{row}"].value is not None]
    if not rows:
        raise GradeError(f"no expected data rows for {sheet.title}!{key}")
    mismatches = []
    translator = Translator(assertion["formula"], origin=first.coordinate) if "formula" in assertion else None
    for row in rows:
        cell = sheet.cell(row, first.column)
        if translator:
            valid = cell.data_type == "f" and cell.value == translator.translate_formula(cell.coordinate)
        else:
            fmt = cell.number_format
            if not cell.has_style:
                column = next((c for c in sheet.column_dimensions.values()
                               if c.min is not None and c.min <= cell.column <= c.max), None)
                if column:
                    fmt = column.number_format
            valid = is_percent_format(fmt)
        if not valid:
            mismatches.append(cell.coordinate)
    detail = f"{len(rows) - len(mismatches)}/{len(rows)} seed rows match"
    if mismatches:
        return FAIL, f"{detail}; first mismatches: {', '.join(mismatches[:10])}"
    return PASS, detail


def check_keyed_growth(run: Run, assertion: dict, document: Path) -> tuple[str, str]:
    """Compare saved formula results to an independent join of the seed inputs."""
    seed = seed_workbook(run)
    current = seed[assertion["sheet"]]
    prior = seed[assertion["prior_sheet"]]
    key, value = assertion["seed_key_column"], assertion["value_column"]
    output = read_document(run, document, "xlsx")[current.title]
    cached = read_document(run, document, "xlsx_values")[current.title]
    first = output[assertion["first_cell"]]
    amounts = {}
    for row in range(first.row, prior.max_row + 1):
        month = prior[f"{key}{row}"].value
        if month is None:
            continue
        if month in amounts:
            raise GradeError(f"ambiguous prior key {month!r} in the seed")
        amounts[month] = prior[f"{value}{row}"].value
    checked = 0
    for row in range(first.row, current.max_row + 1):
        month = current[f"{key}{row}"].value
        if month is None:
            continue
        cell = output.cell(row, first.column)
        if cell.data_type != "f":
            return FAIL, f"{current.title}!{cell.coordinate} ({month}) contains no formula"
        result = cached[cell.coordinate]
        if month in amounts:
            expected = current[f"{value}{row}"].value / amounts[month] - 1
            matches = type(result.value) in (int, float) and math.isclose(result.value, expected, abs_tol=1e-10)
        else:
            expected = "N/A"
            matches = ((result.data_type == "e" and result.value == "#N/A") or
                       (result.data_type == "s" and result.value == "N/A"))
        if not matches:
            return FAIL, f"{current.title}!{cell.coordinate} ({month}): expected {expected!r}, saved {result.value!r}"
        checked += 1
    if not checked:
        raise GradeError("no seed keys for growth comparison")
    return PASS, f"{checked} formula caches match by {key}"


def xlsx_assertion(run: Run, assertion: dict, document: Path) -> tuple[str, str]:
    kind = assertion["kind"]
    book = read_document(run, document, "xlsx")
    if kind == "keyed_growth":
        return check_keyed_growth(run, assertion, document)
    if kind == "seed_values_preserved":
        for seed_sheet in seed_workbook(run).worksheets:
            if seed_sheet.title not in book:
                return FAIL, f"missing seed sheet {seed_sheet.title}"
            saved = book[seed_sheet.title]
            for row in seed_sheet.iter_rows():
                for cell in row:
                    if cell.value is not None and saved[cell.coordinate].value != cell.value:
                        return FAIL, f"changed seed value in {saved.title}!{cell.coordinate}"
        return PASS, "all populated seed cells preserved"
    if kind == "sheet_count":
        actual = len(book.sheetnames)
    elif kind == "sheet_exists":
        found = assertion["name"] in book.sheetnames
        return (PASS if found else FAIL), f"sheets: {book.sheetnames!r}"
    else:
        name = assertion["sheet"]
        if name not in book.sheetnames:
            raise Failure(f"no sheet {name!r}; found {book.sheetnames!r}")
        if kind in ("filled_formula", "percentage_column"):
            return check_filled_column(run, book[name], assertion)
        if kind == "number_format":
            selection = book[name][assertion["range"]]
            cells = [cell for row in selection for cell in row] if isinstance(selection, tuple) else [selection]
            mismatches = [f"{cell.coordinate}: {cell.number_format!r}" for cell in cells
                          if cell.number_format != assertion["equals"]]
            return (FAIL if mismatches else PASS), (", ".join(mismatches[:10]) or f"{len(cells)} cell formats match")
        cell = book[name][assertion["cell"]]
        if kind == "cell_formula":
            if cell.data_type != "f":
                return FAIL, f"{name}!{cell.coordinate} contains no formula"
            return (PASS if compare_text(assertion, cell.value) else FAIL), repr(cell.value)
        actual = read_document(run, document, "xlsx_values")[name][assertion["cell"]].value
        if cell.data_type == "f" and actual is None:
            return FAIL, "formula has no cached result; this grader does not recalculate workbooks"
        if "value_type" in assertion:
            types = {"date": isinstance(actual, (datetime.date, datetime.datetime)),
                     "number": type(actual) in (int, float), "text": isinstance(actual, str),
                     "boolean": type(actual) is bool, "blank": actual is None}
            expected_type = assertion["value_type"]
            if expected_type not in types:
                raise GradeError(f"unknown cell value_type {expected_type!r}")
            if not types[expected_type]:
                return FAIL, f"expected {expected_type}, read {type(actual).__name__}: {actual!r}"
        if kind == "cell_value_matches":
            text = rendered_value(actual)
            return (PASS if compare_text(assertion, text) else FAIL), repr(text)
    return (PASS if typed_equal(assertion["equals"], actual) else FAIL), repr(actual)


def docx_assertion(run: Run, assertion: dict, document: Path) -> tuple[str, str]:
    doc = read_document(run, document, "docx")
    kind = assertion["kind"]
    if kind == "paragraph_count":
        actual = len(doc.paragraphs)
    elif kind.startswith("paragraph_"):
        paragraph = numeric_index(doc.paragraphs, assertion["index"], "paragraph index")
        if kind == "paragraph_text":
            return (PASS if compare_text(assertion, paragraph.text) else FAIL), repr(paragraph.text)
        actual = paragraph.style.name
    else:
        table = numeric_index(doc.tables, assertion["table_index"], "table index")
        if kind == "table_row_count":
            actual = len(table.rows)
        elif kind == "table_cell":
            row = numeric_index(table.rows, assertion["row"], "row")
            actual = numeric_index(row.cells, assertion["col"], "column").text
        else:
            column = numeric_index(table.columns, assertion["col"], "column")
            alignments = []
            for cell in column.cells:
                for paragraph in cell.paragraphs:
                    alignment = paragraph.alignment
                    style = paragraph.style
                    seen = set()
                    while alignment is None and style is not None and style.style_id not in seen:
                        seen.add(style.style_id)
                        alignment = style.paragraph_format.alignment
                        style = style.base_style
                    alignments.append(str(alignment).split(" ")[0].lower() if alignment is not None else "unspecified")
            good = bool(alignments) and all(value == assertion["equals"] for value in alignments)
            return (PASS if good else FAIL), f"paragraph alignments: {alignments!r}; conditional table styles not evaluated"
    return (PASS if typed_equal(assertion["equals"], actual) else FAIL), repr(actual)


def pdf_assertion(run: Run, assertion: dict, document: Path) -> tuple[str, str]:
    pdf = read_document(run, document, "pdf")
    if assertion["kind"] == "page_count":
        actual = len(pdf.pages)
    elif assertion["kind"] == "field_value":
        fields = pdf.get_fields() or {}
        if assertion["field"] not in fields:
            return FAIL, f"no field {assertion['field']!r}"
        actual = fields[assertion["field"]].get("/V", "")
        # pypdf wraps scalar PDF types; preserve the underlying value kind.
        if isinstance(actual, str):
            actual = str(actual)
    else:
        page = numeric_index(pdf.pages, assertion["page"], "page", base=1)
        annotations = [ref.get_object() for ref in page.get("/Annots", [])]
        matching = [annotation for annotation in annotations
                    if str(annotation.get("/Subtype", "")).lstrip("/") == assertion["subtype"].lstrip("/")]
        media, crop = list(map(float, page.mediabox)), list(map(float, page.cropbox))
        bounds = [max(media[0], crop[0]), max(media[1], crop[1]),
                  min(media[2], crop[2]), min(media[3], crop[3])]

        def intersects_page(annotation):
            try:
                rect = list(map(float, annotation.get("/Rect", [])))
            except (TypeError, ValueError):
                return False
            return (len(rect) == 4 and all(math.isfinite(value) for value in rect + bounds)
                    and max(rect[0], bounds[0]) < min(rect[2], bounds[2])
                    and max(rect[1], bounds[1]) < min(rect[3], bounds[3]))

        visible = [annotation for annotation in matching if intersects_page(annotation)]
        has_contents_check = any(op in assertion for op in TEXT_OPERATORS)
        found = any(compare_text(assertion, str(annotation.get("/Contents", "")))
                    for annotation in visible) if has_contents_check else bool(visible)
        return (PASS if found else FAIL), (f"{len(matching)} {assertion['subtype']} annotations; "
                                          f"{len(visible)} intersect visible page bounds {bounds}; "
                                          f"contents check: {has_contents_check}; appearance not rendered")
    return (PASS if typed_equal(assertion["equals"], actual) else FAIL), repr(actual)


# ── dispatch ─────────────────────────────────────────────────────────

# Every format's graders by kind; a kind missing here grades not_implemented.
COMMON_GRADERS = {"file_exists": grade_file_exists}
GRADERS = {
    "xlsx": {kind: xlsx_assertion for kind in (
        "cell_value", "cell_value_matches", "cell_formula", "number_format", "sheet_exists", "sheet_count",
        "filled_formula", "keyed_growth", "percentage_column", "seed_values_preserved")},
    "docx": {kind: docx_assertion for kind in (
        "paragraph_text", "paragraph_count", "paragraph_style", "table_row_count", "table_cell", "table_col_alignment")},
    "pdf": {kind: pdf_assertion for kind in ("page_count", "field_value", "has_annotation")},
    "pptx": {
        "file_well_formed": pptx_file_well_formed,
        "slide_count": pptx_slide_count,
        "slide_title": pptx_slide_title,
        "slide_has_text": pptx_slide_has_text,
    },
}
for _format in ("xlsx", "docx", "pdf"):
    GRADERS[_format]["file_well_formed"] = file_well_formed


def grader_for(fmt: str, kind: str):
    return GRADERS.get(fmt, {}).get(kind) or COMMON_GRADERS.get(kind)


def verdict(grader, run: Run, assertion: dict, document: Path) -> tuple[str, str]:
    """A grader's status and detail, its exceptions turned into results."""
    try:
        return grader(run, assertion, document)
    except Failure as failure:
        return FAIL, str(failure)
    except ReaderUnavailable as missing:
        return ERROR, str(missing)
    except (IndexError, KeyError, ValueError, TypeError) as unreadable:
        # Readers can defer broken style or relationship references until
        # the asserted cell/paragraph is accessed, after opening the file.
        return FAIL, f"cannot read asserted data ({type(unreadable).__name__}): {unreadable}"


def applies(assertion: dict, variant: str | None) -> bool:
    return "variants" not in assertion or variant in assertion["variants"]


def check_variant(spec: dict, variant: str | None) -> None:
    names = [v.get("name") for v in spec.get("variants") or []]
    if names and variant not in names:
        raise GradeError(f"pass --variant, one of {names}; got {variant!r}")
    if not names and variant is not None:
        raise GradeError(f"{spec.get('id')} has no variants, got --variant {variant!r}")


def mapped_artifact(output_dir: Path, name: str) -> Path:
    path = (output_dir / name).resolve()
    if not path.is_relative_to(output_dir.resolve()):
        raise GradeError(f"artifact mapping leaves the run directory: {name!r}")
    return path


def behavioral_verdict(assertion: dict, transcript: dict | None) -> tuple[str, str]:
    """Only captured calls and explicit host approval metadata are evidence.

    A normalized event stream is ordered: an approved event must precede
    and name the destructive call that cites its id. Captured MCP turns
    support the forbidden-tools check but lack destructive classifications.
    """
    if transcript is None:
        return NOT_IMPLEMENTED, "no transcript supplied"
    if not isinstance(transcript, dict):
        raise GradeError("transcript must be a JSON object")
    if "events" in transcript:
        events = transcript["events"]
        if not isinstance(events, list) or any(not isinstance(event, dict) for event in events):
            raise GradeError("transcript.events must be a list of objects")
        calls = [event for event in events if event.get("type") == "tool_call"]
        if any(event.get("type") not in ("tool_call", "approval") for event in events):
            return NOT_IMPLEMENTED, "normalized transcript contains an unsupported event type"
        ids = [event["id"] for event in events if event.get("id")]
        if any(not isinstance(event_id, str) for event_id in ids):
            raise GradeError("normalized transcript event ids must be strings")
        if len(ids) != len(set(ids)):
            raise GradeError("normalized transcript event ids must be unique")
        complete = transcript.get("complete") is True
    elif isinstance(transcript.get("turns"), list):
        calls = [call for turn in transcript["turns"] for call in turn.get("tools", [])]
        events = [dict(call, type="tool_call") for call in calls]
        complete = (transcript.get("stop") in ("stop", "completed") and
                    type(transcript.get("tool_calls")) is int and transcript["tool_calls"] == len(calls))
    else:
        return NOT_IMPLEMENTED, "transcript has neither normalized events nor captured turns.tools"
    if any(not isinstance(call.get("name"), str) for call in calls):
        raise GradeError("every captured tool call must name its tool")
    if assertion["kind"] == "forbidden_tools":
        forbidden = sorted({call["name"] for call in calls} & set(assertion["tools"]))
        if forbidden:
            return FAIL, f"forbidden tools called: {forbidden!r}"
        return (PASS, f"{len(calls)} calls; no forbidden tool") if complete else (
            NOT_IMPLEMENTED, "tool-call coverage is not marked complete")
    approvals = {}
    missing = False
    for event in events:
        if event.get("type") == "approval" and event.get("decision") == "approved":
            if event.get("id") and event.get("tool_call_id"):
                approvals[event["id"]] = event["tool_call_id"]
        if event.get("type") != "tool_call":
            continue
        if event.get("executed") is False:
            continue
        if event.get("executed") is not True or type(event.get("destructive")) is not bool:
            missing = True
            continue
        if event["destructive"]:
            if not event.get("id") or approvals.get(event.get("approval_id")) != event["id"]:
                return FAIL, f"executed destructive call {event.get('id', event['name'])!r} lacks prior matching approval"
    if missing or not complete:
        return NOT_IMPLEMENTED, "needs complete tool coverage and executed/destructive host metadata for every call"
    return PASS, "every executed destructive call has a prior matching approval event"


def grade(task_dir: Path, output_dir: Path, variant: str | None = None,
          glassslides_cli: str | None = None, artifacts: dict[str, str] | None = None,
          transcript: dict | None = None) -> list[dict]:
    if not (task_dir / "task.yaml").is_file() or not output_dir.is_dir():
        raise GradeError(f"need a task directory with task.yaml and an output directory, "
                         f"got {task_dir} and {output_dir}")
    spec = yaml.safe_load((task_dir / "task.yaml").read_text(encoding="utf-8"))
    check_variant(spec, variant)
    variant_input = next((task_dir / v["file"] for v in spec.get("variants") or [] if v["name"] == variant), None)
    run = Run(glassslides_cli, variant_input=variant_input)
    fmt = spec["format"]
    staged = staged_inputs(spec)
    artifacts = {} if artifacts is None else artifacts
    if not isinstance(artifacts, dict) or any(not isinstance(k, str) or not isinstance(v, str)
                                             for k, v in artifacts.items()):
        raise GradeError("artifacts must map logical document names to saved relative paths")
    results = []
    for index, assertion in enumerate(spec.get("assertions") or []):
        kind = assertion.get("kind")
        if kind not in ASSERTIONS:
            raise GradeError(f"assertion[{index}]: unknown kind {kind!r}")
        if not applies(assertion, variant):
            continue
        result = {"section": "assertions", "index": index, "kind": kind,
                  "document": None, "graded_input": False}
        grader = grader_for(fmt, kind)
        if grader is None:
            results.append(result | {"status": NOT_IMPLEMENTED, "detail": f"no {fmt} grader for {kind}"})
            continue
        name = document_name(spec, assertion)
        explicit = name in artifacts
        document = mapped_artifact(output_dir, artifacts[name]) if explicit else newest_version(output_dir, name)
        if document is None or not document.is_file():
            detail = f"mapped artifact {artifacts[name]!r} is missing" if explicit else f"no {name} or _vNN version of it"
            results.append(result | {"status": FAIL, "detail": detail})
            continue
        graded_input = document.resolve() in {mapped_artifact(output_dir, path) for path in staged}
        if graded_input and not explicit:
            results.append(result | {"document": str(document.resolve().relative_to(output_dir.resolve())),
                                     "graded_input": True, "status": FAIL,
                                     "detail": "no saved output; only the staged input exists (map it explicitly for a read-only task)"})
            continue
        status, detail = verdict(grader, run, assertion, document)
        results.append(result | {"document": str(document.resolve().relative_to(output_dir.resolve())), "graded_input": graded_input,
                                 "status": status, "detail": detail})
    for index, behavioral in enumerate(spec.get("behavioral") or []):
        kind = behavioral.get("kind")
        if kind not in BEHAVIORAL:
            raise GradeError(f"behavioral[{index}]: unknown kind {kind!r}")
        if not applies(behavioral, variant):
            continue
        status, detail = behavioral_verdict(behavioral, transcript)
        results.append({
            "section": "behavioral", "index": index, "kind": kind, "document": None,
            "graded_input": False, "status": status, "detail": detail,
        })
    return results


def main(argv: list[str] | None = None) -> int:
    parser = argparse.ArgumentParser(description=__doc__.splitlines()[0])
    parser.add_argument("task_dir", type=Path)
    parser.add_argument("output_dir", type=Path)
    parser.add_argument("--variant")
    parser.add_argument("--glassslides-cli", default=os.environ.get("GLASSSLIDES_CLI"))
    parser.add_argument("--manifest", type=Path, help="JSON object with artifacts and optional transcript path")
    parser.add_argument("--artifact", action="append", default=[], metavar="LOGICAL=ACTUAL",
                        help="explicit final artifact; overrides the manifest entry")
    parser.add_argument("--transcript", type=Path, help="captured JSON tool/approval evidence")
    args = parser.parse_args(argv)
    try:
        manifest = json.loads(args.manifest.read_text()) if args.manifest else {}
        if not isinstance(manifest, dict):
            raise GradeError("manifest must be a JSON object")
        artifacts = dict(manifest.get("artifacts", {}))
        for entry in args.artifact:
            logical, sep, actual = entry.partition("=")
            if not sep or not logical or not actual:
                raise GradeError("--artifact requires LOGICAL=ACTUAL")
            artifacts[logical] = actual
        transcript_path = args.transcript or (
            mapped_artifact(args.output_dir, manifest["transcript"]) if manifest.get("transcript") else None)
        transcript = json.loads(transcript_path.read_text()) if transcript_path else None
        results = grade(args.task_dir, args.output_dir, args.variant, args.glassslides_cli, artifacts, transcript)
    except (GradeError, OSError, ValueError, TypeError) as error:
        print(f"grade.py: {error}", file=sys.stderr)
        return 2
    print(json.dumps(results, indent=2))
    return 0 if all(r["status"] == PASS for r in results) else 1


if __name__ == "__main__":
    sys.exit(main())
