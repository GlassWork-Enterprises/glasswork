"""
GlassWork stdlib — tiny Python module the `python` tool exposes to the agent.

The minimalist core deliberately keeps the tool surface compact and delegates
specialised work (Excel manipulation, PDF extraction, balance
reconciliation) to scripts the agent writes inside the `python` tool. To
give the agent ergonomic helpers for the failure modes that *don't* go away
as models improve — provenance, balance assertions, citation tracing — this
module exposes a handful of small, well-tested utilities the agent is told
about in the system prompt.

The agent imports from it like:

    from glasswork import assert_balanced, cite, extract_pdf_table

Anything more elaborate the agent writes itself. The model can also drop
its own helpers into `~/.glasswork/snippets/` and import them on subsequent
calls — that's the hot-reload extension path (in lieu of a QuickJS runtime).

Keep this module small. Each addition is a feature the model can no longer
reason freely about.
"""

from __future__ import annotations

from dataclasses import dataclass, field
from typing import Iterable


# ── Balance reconciliation ──────────────────────────────────────────


@dataclass
class FinancialStatement:
    """A flat representation of a financial statement for reconciliation.

    `lines` maps line-item label to signed amount. Positive = debit on the
    balance sheet / inflow on cash flow. The agent constructs these from
    whatever source (spreadsheet, extracted PDF table) and then calls
    `assert_balanced` to surface drift.
    """

    name: str
    lines: dict[str, float] = field(default_factory=dict)

    def total(self) -> float:
        return sum(self.lines.values())


def assert_balanced(
    statements: Iterable[FinancialStatement],
    tolerance: float = 0.01,
) -> None:
    """Raise AssertionError unless every statement nets to zero within tolerance.

    For the canonical financial reconciliation task: balance sheet must
    balance (Assets - Liabilities - Equity == 0), income statement totals
    should match the cash flow's reconciliation, and the indirect method
    cash flow's start + change should equal end cash.

    Tolerance defaults to one cent so rounding differences in line items
    don't trip the assertion, but a missing $40k plug will.
    """
    failed = []
    for stmt in statements:
        diff = stmt.total()
        if abs(diff) > tolerance:
            failed.append(f"{stmt.name!r} nets to {diff:+.2f} (tolerance ±{tolerance})")
    if failed:
        raise AssertionError("Statements do not balance:\n  " + "\n  ".join(failed))


# ── Provenance / citation tracking ──────────────────────────────────


@dataclass
class Citation:
    """A pointer back to where a piece of data originated.

    `source` is a filesystem path or URL; `page` is 1-indexed for PDFs and
    optional for HTML; `bbox` is the (x0, y0, x1, y1) bounding box on the
    source page where the cited text was extracted from, optional for
    non-spatial sources.
    """

    source: str
    page: int | None = None
    bbox: tuple[float, float, float, float] | None = None
    quote: str | None = None


def cite(
    source: str,
    page: int | None = None,
    bbox: tuple[float, float, float, float] | None = None,
    quote: str | None = None,
) -> Citation:
    """Construct a Citation. Use this for every number/quote the agent emits.

    A verification extension can walk the produced `sources.json` and
    re-extract each cited bbox to confirm the quoted number actually
    appears there. This catches the silent-gaming class of failure where
    the agent confidently emits a number that doesn't trace back to any
    source.
    """
    return Citation(source=source, page=page, bbox=bbox, quote=quote)


# ── PDF helpers ─────────────────────────────────────────────────────


def extract_pdf_table(
    path: str,
    page: int,
    bbox: tuple[float, float, float, float] | None = None,
):
    """Extract a tabular region from a PDF page.

    Thin wrapper around `pdfplumber.open(path).pages[page-1]`. Returns a
    list of rows (list of strings). Raises if pdfplumber isn't available.

    For dense / scanned PDFs the model should fall back to OCR via
    `pytesseract` or to writing its own extraction logic — this helper
    handles the easy case.
    """
    import pdfplumber  # type: ignore[import-not-found]

    with pdfplumber.open(path) as pdf:
        target = pdf.pages[page - 1]
        if bbox is not None:
            target = target.crop(bbox)
        return target.extract_table() or []


# ── Chart artifacts ─────────────────────────────────────────────────


def _chart_slug(title: str) -> str:
    """Filesystem-safe slug for a chart title. Lowercase, hyphenated."""
    import re

    slug = re.sub(r"[^a-z0-9]+", "-", str(title).lower()).strip("-")
    return slug or "chart"


def _publish(target, write):
    """Stage complete output beside its destination and claim a name exclusively."""
    import os
    import tempfile
    from pathlib import Path

    with tempfile.TemporaryDirectory(dir=target.parent) as staging:
        ready = Path(staging) / target.name
        write(ready)
        candidate = target
        while True:
            try:
                os.link(ready, candidate)
                return candidate
            except FileExistsError:
                candidate = versioned_path(candidate)
            except OSError:
                # No hard links on this volume (exFAT, SMB): copy under an
                # exclusive create, which claims the name the same way.
                try:
                    with candidate.open("xb") as out:
                        try:
                            out.write(ready.read_bytes())
                        except BaseException:
                            candidate.unlink(missing_ok=True)
                            raise
                    return candidate
                except FileExistsError:
                    candidate = versioned_path(candidate)


def _append_chart_entry(path, entry):
    """Serialize manifest updates across independent Python runs."""
    import json
    import os
    import tempfile
    from pathlib import Path

    with path.with_suffix(".lock").open("a+b") as lock:
        if os.name == "nt":
            import msvcrt
            lock.seek(0)
            msvcrt.locking(lock.fileno(), msvcrt.LK_LOCK, 1)
        else:
            import fcntl
            fcntl.flock(lock, fcntl.LOCK_EX)
        # A manifest that is missing, empty or unreadable starts over: the
        # chart is already published and must still be registered.
        try:
            entries = json.loads(path.read_text(encoding="utf-8"))
        except (FileNotFoundError, ValueError):
            entries = []
        if not isinstance(entries, list):
            entries = []
        entries.append(entry)
        with tempfile.TemporaryDirectory(dir=path.parent) as staging:
            ready = Path(staging) / path.name
            ready.write_text(json.dumps(entries, indent=2), encoding="utf-8")
            os.replace(ready, path)


def save_chart(fig, title: str, directory: str = "artifacts/charts"):
    """Save a matplotlib figure as a registered chart artifact.

    The sanctioned path for every chart the agent produces. Instead of
    `plt.savefig("out.png")` scattering stray files, this helper:

      1. saves the figure as PNG under `directory` (created if missing),
         using the `_vNN` versioning convention so reruns never overwrite;
      2. appends an entry (title, path, ISO timestamp) to
         `<directory>/manifest.json` so the host can register the chart
         as a first-class artifact;
      3. prints a `GLASSWORK_CHART: <path>` marker line the host parses.

    Returns the saved Path. Charts saved this way surface in the Output
    panel and can be embedded by the report composer.
    """
    import datetime
    from pathlib import Path

    out_dir = Path(directory)
    out_dir.mkdir(parents=True, exist_ok=True)

    candidate = out_dir / f"{_chart_slug(title)}.png"
    candidate = _publish(candidate, lambda ready: fig.savefig(ready, dpi=150, bbox_inches="tight"))
    _append_chart_entry(out_dir / "manifest.json",
        {
            "kind": "chart",
            "title": str(title),
            "path": str(candidate),
            "savedAt": datetime.datetime.now(datetime.timezone.utc).isoformat(),
        }
    )

    print(f"GLASSWORK_CHART: {candidate}")
    return candidate


# ── Report composer ─────────────────────────────────────────────────


def _markdown_to_html(text: str) -> str:
    """Tiny, dependency-free markdown subset → HTML.

    Supports #/##/### headings, **bold**, `code`, and paragraphs. This is
    deliberately minimal — reports needing richer markup should emit HTML
    blocks directly. Everything else is escaped.
    """
    import html as _html
    import re

    out = []
    for block in re.split(r"\n\s*\n", text.strip()):
        block = block.strip()
        if not block:
            continue
        heading = re.match(r"^(#{1,3})\s+(.*)$", block)
        if heading:
            level = len(heading.group(1))
            out.append(f"<h{level}>{_html.escape(heading.group(2))}</h{level}>")
            continue
        escaped = _html.escape(block)
        escaped = re.sub(r"\*\*(.+?)\*\*", r"<strong>\1</strong>", escaped)
        escaped = re.sub(r"`([^`]+)`", r"<code>\1</code>", escaped)
        out.append(f"<p>{escaped.replace(chr(10), '<br>')}</p>")
    return "\n".join(out)


def build_report(title: str, blocks: list, directory: str = "artifacts/reports"):
    """Compose a self-contained HTML report from typed blocks.

    The deliverable layer: charts saved via `save_chart`, tables, and
    narrative assemble into ONE portable HTML file (images inlined as
    base64 so the report survives being moved or emailed).

    `blocks` is a list of dicts:
      {"kind": "markdown", "text": "## Findings\\n..."}
      {"kind": "chart", "path": "artifacts/charts/q1.png",
       "caption": "Q1 revenue by region"}
      {"kind": "table", "columns": ["Region", "Revenue"],
       "rows": [["EMEA", "$1.2M"]], "caption": "..."}

    Returns the saved Path and prints a `GLASSWORK_REPORT: <path>` marker
    line the host parses. Reuses the `_vNN` convention — reruns never
    overwrite.
    """
    import base64
    import html as _html
    from pathlib import Path

    out_dir = Path(directory)
    out_dir.mkdir(parents=True, exist_ok=True)

    parts = []
    for block in blocks:
        kind = block.get("kind")
        if kind == "markdown":
            parts.append(_markdown_to_html(str(block.get("text", ""))))
        elif kind == "chart":
            chart_path = Path(str(block.get("path", "")))
            caption = _html.escape(str(block.get("caption", block.get("title", ""))))
            if chart_path.exists():
                encoded = base64.b64encode(chart_path.read_bytes()).decode("ascii")
                suffix = chart_path.suffix.lstrip(".").lower() or "png"
                mime = "image/svg+xml" if suffix == "svg" else f"image/{suffix}"
                parts.append(
                    f'<figure><img src="data:{mime};base64,{encoded}" '
                    f'alt="{caption}"><figcaption>{caption}</figcaption></figure>'
                )
            else:
                parts.append(
                    f"<p><em>Missing chart: {_html.escape(str(chart_path))}</em></p>"
                )
        elif kind == "table":
            columns = [str(c) for c in block.get("columns", [])]
            rows = block.get("rows", [])
            caption = _html.escape(str(block.get("caption", "")))
            head = "".join(f"<th>{_html.escape(c)}</th>" for c in columns)
            body = "".join(
                "<tr>" + "".join(f"<td>{_html.escape(str(cell))}</td>" for cell in row) + "</tr>"
                for row in rows
            )
            caption_html = f"<caption>{caption}</caption>" if caption else ""
            parts.append(
                f"<table>{caption_html}<thead><tr>{head}</tr></thead><tbody>{body}</tbody></table>"
            )
        else:
            raise ValueError(f"Unknown report block kind: {kind!r}")

    import html as _h

    document = (
        "<!DOCTYPE html><html><head><meta charset=\"utf-8\">"
        f"<title>{_h.escape(str(title))}</title>"
        "<style>body{font-family:-apple-system,Segoe UI,sans-serif;max-width:860px;"
        "margin:2rem auto;padding:0 1rem;line-height:1.55;color:#1a1f2b}"
        "table{border-collapse:collapse;width:100%;margin:1rem 0}"
        "th,td{border:1px solid #d4d9e2;padding:6px 10px;text-align:left;font-size:14px}"
        "figure{margin:1.5rem 0}img{max-width:100%}"
        "figcaption{font-size:12px;color:#5b6678;margin-top:4px}</style></head><body>"
        f"<h1>{_h.escape(str(title))}</h1>" + "\n".join(parts) + "</body></html>"
    )

    candidate = out_dir / f"{_chart_slug(title)}.html"
    candidate = _publish(candidate, lambda ready: ready.write_text(document, encoding="utf-8"))
    print(f"GLASSWORK_REPORT: {candidate}")
    return candidate


# ── Jupyter notebook writer ─────────────────────────────────────────


def save_notebook(cells: list, path: str):
    """Write a valid Jupyter notebook (nbformat 4) without requiring jupyter.

    `cells` is a list of dicts: {"type": "code"|"markdown", "source": "..."}.
    Code cells are written unexecuted (no outputs) — run them through the
    `python` tool and embed key results in adjacent markdown cells, or
    execute the notebook later with `jupyter nbconvert --execute` where
    Jupyter is installed.

    Returns the saved Path and prints `GLASSWORK_NOTEBOOK: <path>`.
    """
    import json
    import uuid
    from pathlib import Path

    nb_cells = []
    for cell in cells:
        cell_type = cell.get("type", "markdown")
        if cell_type not in ("code", "markdown"):
            raise ValueError(f"Unknown cell type: {cell_type!r}")
        source = str(cell.get("source", ""))
        entry = {
            "id": uuid.uuid4().hex[:8],
            "cell_type": cell_type,
            "metadata": {},
            "source": source.splitlines(keepends=True) or [source],
        }
        if cell_type == "code":
            entry["execution_count"] = None
            entry["outputs"] = []
        nb_cells.append(entry)

    notebook = {
        "nbformat": 4,
        "nbformat_minor": 5,
        "metadata": {
            "kernelspec": {"display_name": "Python 3", "language": "python", "name": "python3"},
            "language_info": {"name": "python", "version": "3"},
        },
        "cells": nb_cells,
    }

    target = Path(str(path))
    if target.suffix != ".ipynb":
        target = target.with_suffix(".ipynb")
    target.parent.mkdir(parents=True, exist_ok=True)
    target = _publish(target, lambda ready: ready.write_text(json.dumps(notebook, indent=1), encoding="utf-8"))
    print(f"GLASSWORK_NOTEBOOK: {target}")
    return target


# ── Document parsing router (Tier 1) ────────────────────────────────


def parse_document(path: str, prefer: str = "auto") -> dict:
    """Quality-tier document → Markdown extraction with telemetry.

    Routing (the typed routing rule, not substring magic):
      1. `docling`  — structure: tables, reading order, page provenance.
      2. `markitdown` — token-efficient Markdown for Office/HTML/EPUB.
      3. Neither installed → raises RuntimeError telling the caller to use
         the host `inspect` tool (`open_docx` for DOCX) or
         `pip install docling` / `pip install markitdown`.

    `prefer` may be "auto", "docling", or "markitdown". Never bundles or
    auto-installs anything; never calls the network. Returns a dict:
      {"backend", "markdown", "chars", "estTokens", "path"}
    and prints a `GLASSWORK_PARSE: {json}` telemetry line (backend used,
    chars, estimated tokens) so token cost is measured, not felt.
    """
    import json
    from pathlib import Path

    source = Path(str(path))
    if not source.exists():
        raise FileNotFoundError(f"No such document: {source}")

    attempts = ["docling", "markitdown"] if prefer == "auto" else [prefer]
    errors = []
    markdown = None
    backend = None

    for engine in attempts:
        if engine == "docling":
            try:
                from docling.document_converter import DocumentConverter  # type: ignore[import-not-found]

                result = DocumentConverter().convert(str(source))
                markdown = result.document.export_to_markdown()
                backend = "docling"
                break
            except ImportError as exc:
                errors.append(f"docling unavailable: {exc}")
            except Exception as exc:  # pragma: no cover - engine-specific
                errors.append(f"docling failed: {exc}")
        elif engine == "markitdown":
            try:
                from markitdown import MarkItDown  # type: ignore[import-not-found]

                converter = MarkItDown(enable_plugins=False)
                markdown = converter.convert(str(source)).text_content
                backend = "markitdown"
                break
            except ImportError as exc:
                errors.append(f"markitdown unavailable: {exc}")
            except Exception as exc:  # pragma: no cover - engine-specific
                errors.append(f"markitdown failed: {exc}")
        else:
            raise ValueError(f"Unknown engine: {engine!r}")

    if markdown is None:
        raise RuntimeError(
            "No Tier-1 document engine succeeded ("
            + "; ".join(errors)
            + "). Read the document with the host `inspect` tool (`open_docx` "
            "for DOCX), or install one: "
            "`pip install docling` (best tables/provenance, MIT) or "
            "`pip install markitdown` (Office → Markdown, MIT)."
        )

    chars = len(markdown)
    telemetry = {
        "backend": backend,
        "path": str(source),
        "chars": chars,
        "estTokens": chars // 4,
    }
    print(f"GLASSWORK_PARSE: {json.dumps(telemetry)}")
    return {**telemetry, "markdown": markdown}


# ── Artifact versioning ─────────────────────────────────────────────


_OFFICE_EXTS = frozenset(
    {".docx", ".doc", ".docm", ".xlsx", ".xls", ".xlsm", ".xlsb",
     ".pptx", ".ppt", ".pptm", ".potx"}
)
_VERSIONED_ARTIFACT_EXTS = _OFFICE_EXTS | frozenset({".pdf"})


def is_office_file(path) -> bool:
    """True iff `path` has a Microsoft Office extension."""
    from pathlib import Path
    return Path(str(path)).suffix.lower() in _OFFICE_EXTS


def is_versioned_artifact_file(path) -> bool:
    """True iff `path` should use GlassWork's `_vNN` artifact convention."""
    from pathlib import Path
    return Path(str(path)).suffix.lower() in _VERSIONED_ARTIFACT_EXTS


def versioned_path(original):
    """Return a sibling Path with an incremented `_v<N>` suffix.

    The convention: the original file is implicitly v01. A first save
    becomes `_v02`. Subsequent saves walk `_v03`, `_v04`, ..., `_v99`,
    `_v100`, `_v101`, ... — two-digit zero-padding below 100, no
    padding above.

        versioned_path("Final_Project.docx")        → Final_Project_v02.docx
        versioned_path("Final_Project_v02.docx")    → Final_Project_v03.docx
        versioned_path("Final_Project_v99.docx")    → Final_Project_v100.docx
        versioned_path("report.xlsx")               → report_v02.xlsx
        versioned_path("/abs/path/deck.pptx")       → /abs/path/deck_v02.pptx

    Use this whenever you save a modified Office or PDF artifact. Never
    overwrite the original; it is the user's recovery point.
    """
    import re
    from pathlib import Path

    p = Path(str(original))
    stem = p.stem
    suffix = p.suffix

    match = re.match(r"^(.*?)_v(\d+)$", stem)
    if match:
        base = match.group(1)
        next_n = int(match.group(2)) + 1
    else:
        base = stem
        next_n = 2  # original is implicitly v01

    version_token = f"v{next_n:02d}" if next_n < 100 else f"v{next_n}"
    return p.with_name(f"{base}_{version_token}{suffix}")


def next_available_versioned_path(original):
    """Like `versioned_path` but skips versions that already exist on disk.

    If `versioned_path(original)` returns a path that already exists,
    keep incrementing until a free filename is found. Use this when
    you're not sure whether prior versions exist already (e.g., the
    user has been iterating with you over multiple sessions).

        # original.docx exists; original_v02.docx exists; original_v03.docx doesn't
        next_available_versioned_path("original.docx")  → original_v03.docx
    """
    candidate = versioned_path(original)
    while candidate.exists():
        candidate = versioned_path(candidate)
    return candidate


# ── Public surface ──────────────────────────────────────────────────


__all__ = [
    "Citation",
    "FinancialStatement",
    "assert_balanced",
    "cite",
    "extract_pdf_table",
    "save_chart",
    "build_report",
    "save_notebook",
    "parse_document",
    "is_office_file",
    "is_versioned_artifact_file",
    "versioned_path",
    "next_available_versioned_path",
]


# ── Tests ─────────────────────────────────────────────────────────


def _self_test():
    """Locked behaviour for the versioning helpers. Runs via:

        python3 glasswork_stdlib.py

    Or via the Rust test that invokes this module's _self_test through
    the Python tool. Failures crash so CI catches drift.
    """
    from pathlib import Path

    # is_office_file: positive cases
    assert is_office_file("Final_Project.docx")
    assert is_office_file("/abs/path/sheet.XLSX")  # case-insensitive
    assert is_office_file("deck.pptx")
    assert is_office_file("legacy.xls")
    assert not is_office_file("report.pdf")
    # is_office_file: negative cases
    assert not is_office_file("notes.txt")
    assert not is_office_file("script.py")
    assert not is_office_file("README")

    # is_versioned_artifact_file: office + PDF
    assert is_versioned_artifact_file("Final_Project.docx")
    assert is_versioned_artifact_file("Model.xlsx")
    assert is_versioned_artifact_file("Board_Update.pptx")
    assert is_versioned_artifact_file("Report.pdf")
    assert not is_versioned_artifact_file("notes.txt")

    # versioned_path: original → _v02
    assert versioned_path("Final_Project.docx") == Path("Final_Project_v02.docx")
    # versioned_path: _v02 → _v03
    assert versioned_path("Final_Project_v02.docx") == Path("Final_Project_v03.docx")
    # versioned_path: _v09 → _v10 (still 2-digit)
    assert versioned_path("doc_v09.xlsx") == Path("doc_v10.xlsx")
    # versioned_path: _v99 → _v100 (loses padding above 100)
    assert versioned_path("doc_v99.pptx") == Path("doc_v100.pptx")
    assert versioned_path("doc_v100.pptx") == Path("doc_v101.pptx")
    # versioned_path: preserves directory
    assert versioned_path("/Users/jc/docs/Q4.xlsx") == Path("/Users/jc/docs/Q4_v02.xlsx")
    # versioned_path: PDFs use the same artifact convention
    assert versioned_path("Report.pdf") == Path("Report_v02.pdf")
    # versioned_path: handles names with underscores in the base
    assert versioned_path("my_quarterly_report.docx") == Path("my_quarterly_report_v02.docx")
    assert versioned_path("my_quarterly_report_v05.docx") == Path("my_quarterly_report_v06.docx")
    # versioned_path: edge — base ending in "_v" without digits is not a version
    assert versioned_path("backup_v.docx") == Path("backup_v_v02.docx")

    # _chart_slug: filesystem-safe, never empty
    assert _chart_slug("Q1 Revenue by Region") == "q1-revenue-by-region"
    assert _chart_slug("  ALL CAPS & punctuation!! ") == "all-caps-punctuation"
    assert _chart_slug("???") == "chart"

    # _markdown_to_html: headings, bold, code, escaping
    html_out = _markdown_to_html("# Title\n\nBody with **bold** and `code` & <tags>")
    assert "<h1>Title</h1>" in html_out
    assert "<strong>bold</strong>" in html_out
    assert "<code>code</code>" in html_out
    assert "&lt;tags&gt;" in html_out  # raw HTML is escaped

    # build_report + save_notebook + parse_document: end-to-end in a temp dir
    import json
    import tempfile

    with tempfile.TemporaryDirectory() as tmp:
        report = build_report(
            "Self Test Report",
            [
                {"kind": "markdown", "text": "## Findings\n\nAll **good**."},
                {"kind": "table", "columns": ["K", "V"], "rows": [["rows", 2]], "caption": "t"},
                {"kind": "chart", "path": f"{tmp}/missing.png", "caption": "absent"},
            ],
            directory=f"{tmp}/reports",
        )
        text = report.read_text()
        assert report.suffix == ".html" and "<h2>Findings</h2>" in text
        assert "<td>rows</td>" in text and "Missing chart" in text
        # rerun versions instead of overwriting
        report2 = build_report("Self Test Report", [], directory=f"{tmp}/reports")
        assert report2 != report

        nb_path = save_notebook(
            [
                {"type": "markdown", "source": "# Analysis"},
                {"type": "code", "source": "print('hi')\nx = 1"},
            ],
            f"{tmp}/analysis",
        )
        nb = json.loads(nb_path.read_text())
        assert nb_path.suffix == ".ipynb"
        assert nb["nbformat"] == 4
        assert [c["cell_type"] for c in nb["cells"]] == ["markdown", "code"]
        assert nb["cells"][1]["outputs"] == []

        from concurrent.futures import ThreadPoolExecutor
        from threading import Barrier
        from unittest.mock import patch

        barrier = Barrier(2)
        write_text = Path.write_text

        def synchronized_write(path, *args, **kwargs):
            barrier.wait(timeout=10)
            return write_text(path, *args, **kwargs)

        def notebook(source):
            return save_notebook([{"type": "code", "source": source}], f"{tmp}/race")

        class Figure:
            def savefig(self, path, **kwargs):
                barrier.wait()
                path.write_bytes(b"chart")

        with ThreadPoolExecutor(max_workers=2) as pool:
            with patch.object(Path, "write_text", synchronized_write):
                notebooks = list(pool.map(notebook, ["A", "B"]))
            assert len(set(notebooks)) == 2
            assert ["".join(json.loads(p.read_text())["cells"][0]["source"]) for p in notebooks] == ["A", "B"]
            charts = list(pool.map(lambda _: save_chart(Figure(), "race", tmp), range(2)))
            manifest = json.loads((charts[0].parent / "manifest.json").read_text())
            assert len(set(charts)) == 2
            assert {entry["path"] for entry in manifest} == {str(chart) for chart in charts}

        # parse_document: missing file raises FileNotFoundError; with no
        # engines installed the router raises an actionable RuntimeError.
        try:
            parse_document(f"{tmp}/nope.pdf")
            raise AssertionError("expected FileNotFoundError")
        except FileNotFoundError:
            pass
        probe = f"{tmp}/probe.txt"
        with open(probe, "w") as fh:
            fh.write("hello")
        try:
            result = parse_document(probe)
            # engines installed in this environment — sanity-check telemetry
            assert result["backend"] in ("docling", "markitdown")
            assert result["estTokens"] == result["chars"] // 4
        except RuntimeError as exc:
            assert "`inspect`" in str(exc)

    print("glasswork_stdlib self-test passed")


if __name__ == "__main__":
    _self_test()
