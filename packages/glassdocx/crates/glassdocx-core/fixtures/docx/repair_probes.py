#!/usr/bin/env python3
"""The bisection ladder that found the Word repair prompt, and the record of it.

THE FINDING, in one line: a synthetic part no reader understands makes Word 365
refuse the package, in EITHER placement, and it has been removed from the
corpus.

ROUND 1 (walked by hand 2026-09-10, Word 365 on macOS). Word opened the
then-checked-in `report.docx` with *"Word found unreadable content ... Do you
want to recover the contents of this document?"*, recovered it, and then showed
a document that looked correct. Every static audit of the package was clean, so
the cause was found the only way a closed-source consumer can be questioned:
rung by rung. p01 through p11 opened CLEANLY. The first rung to prompt added
exactly one thing: `word/glasswork-unknown.xml`, an `application/xml` override
for it, and a `urn:glasswork:fixture/unknown` relationship to it from the MAIN
DOCUMENT part's rels.

ROUND 2 (same day). The obvious reading — "Word polices its own `word/` part
space" — was wrong. The part was moved to package level (`glasswork/unknown.xml`
reached from `_rels/.rels`), the corpus regenerated, and Word STILL prompted on
the regenerated `report.docx`. Placement is not the variable; the construct is.

RESOLUTION. The corpus exists to be real Word documents — that is the entire
basis on which the conformance gates mean anything — so the part was removed
from `generate.py` altogether. The zip-preservation claim it used to carry ("an
opaque part with an unknown content type and an unknown relationship type
survives an edit byte for byte") is a statement about our own machinery, not
about Word interop, and now lives in a synthetic package test in
`src/glass_docx/mod.rs`. This ladder keeps the evidence.

THE LADDER NOW. p01 through p11 build up to the shipped `report.docx` one
feature at a time — **p11 is asserted to be `report.docx` byte for byte**, so
opening p11 IS opening the fixture and no separate control copy is needed. The
last two rungs are no longer part of the corpus: p12 adds the unknown part at
PACKAGE level and p13 adds it inside `word/`, so the file records both answers
instead of losing them. Both prompted in Word 365 on macOS on 2026-09-10.

Open p01..p11 in order; the FIRST file Word objects to names a regression, and
p11 objecting means the corpus itself has broken. p12 and p13 are expected to
prompt — they are the recorded negative results, not candidates.

Every rung reuses `generate.py`'s own XML strings and its own zip writer, so
a probe is never a paraphrase of the fixture — it is a prefix of it. The
unknown-part XML and wiring live HERE, in the two rungs that still use them,
because nothing in the corpus carries them any more.

    python3 repair_probes.py "$HOME/Desktop/GlassDocx hand-test/00-repair-probes"
    python3 repair_probes.py --verify-only <dir>   # re-check without rewriting

Deterministic except for one thing, on purpose: probe 1 is written by
python-docx's own `Document.save()`, which stamps the zip with the wall
clock. That writer is the variable probe 2 controls for, so it is not
replaced. Part CONTENT is identical on every run; the script asserts that.
"""

from __future__ import annotations

import io
import posixpath
import sys
import zipfile
from pathlib import Path

from docx import Document
from docx.enum.text import WD_BREAK
from docx.oxml import parse_xml
from docx.oxml.ns import nsdecls
from docx.shared import Inches, Pt
from lxml import etree

import generate  # the corpus generator; reused, never modified

HERE = Path(__file__).resolve().parent
REPORT = HERE / "report.docx"

CT_NS = "{http://schemas.openxmlformats.org/package/2006/content-types}"
REL_NS = "{http://schemas.openxmlformats.org/package/2006/relationships}"
W = generate.W
R_NS = "http://schemas.openxmlformats.org/officeDocument/2006/relationships"
W14_PARA_ID = "{http://schemas.microsoft.com/office/word/2010/wordml}paraId"

# The rung at which the ladder equals the shipped fixture byte for byte.
FIXTURE_LEVEL = 11

# The construct Word rejects, kept here and nowhere else. `generate.py` used to
# own these; the corpus no longer carries them, and only rungs 12 and 13 do.
UNKNOWN_PART_XML = (
    '<?xml version="1.0" encoding="UTF-8"?>'
    '<glasswork:unknown xmlns:glasswork="urn:glasswork:fixture">'
    'A part no reader understands must survive every save byte for byte.'
    '</glasswork:unknown>'
)
UNKNOWN_REL_TYPE = "urn:glasswork:fixture/unknown"
# Rung 12: package level, reached from `_rels/.rels`.
PACKAGE_UNKNOWN_PART = "glasswork/unknown.xml"
# Rung 13: inside `word/`, reached from the main document part's rels — the
# original placement round 1 caught.
WORD_UNKNOWN_PART = "word/glasswork-unknown.xml"


def unknown_override(part: str) -> str:
    return f'<Override PartName="/{part}" ContentType="application/xml"/>'


def unknown_relationship(target: str) -> str:
    return f'<Relationship Id="rIdGwUnknown" Type="{UNKNOWN_REL_TYPE}" Target="{target}"/>'


# level -> (filename stem, what this rung adds over the one before it)
LADDER: list[tuple[int, str, str]] = [
    (1, "p01 — python-docx template", "python-docx's default template and one Title paragraph, written by python-docx's own save()"),
    (2, "p02 — our zip writer", "the same parts re-zipped through generate.py's ZipInfo path (fixed timestamps, mixed methods)"),
    (3, "p03 — styled body text", "the report's headings, list-styled paragraphs, non-ASCII runs and explicit page break"),
    (4, "p04 — header and footer field", "word/header1.xml, word/footer1.xml and the footer's w:fldSimple PAGE field"),
    (5, "p05 — merged-cell table", "the 4x3 table whose last row merges two of three grid columns (w:gridSpan)"),
    (6, "p06 — one-pixel image", "word/media/image1.png as a STORED zip entry plus its w:drawing and image relationship"),
    (7, "p07 — external hyperlink", "the external hyperlink relationship and its w:hyperlink run"),
    (8, "p08 — w14 paraId", 'w14:paraId="0A1B2C3D" on the first paragraph, with no w14:textId beside it'),
    (9, "p09 — tracked change and bookmark", "the w:del + w:ins pair and the balanced w:bookmarkStart/w:bookmarkEnd"),
    (10, "p10 — comments part", "word/comments.xml, its content-type override, its relationship and the comment range + reference"),
    (11, "p11 — footnotes part", "word/footnotes.xml, its content-type override, its relationship and the footnote reference run — THIS RUNG IS report.docx BYTE FOR BYTE, so it doubles as the fixture control"),
    (12, "p12 — NEGATIVE — unknown part at package level (Word prompted 2026-09-10)", 'glasswork/unknown.xml, its application/xml override and the "urn:glasswork:fixture/unknown" relationship in _rels/.rels — NOT in the corpus'),
    (13, "p13 — NEGATIVE — unknown part inside the word folder (Word prompted 2026-09-10)", 'word/glasswork-unknown.xml, its application/xml override and the same relationship type in word/_rels/document.xml.rels — the round-1 placement; NOT in the corpus'),
]


# --------------------------------------------------------------------------
# The ladder's document: report_document() with every feature behind a level.
# --------------------------------------------------------------------------


def probe_document(level: int) -> Document:
    """`generate.report_document()` truncated to `level`.

    The guards follow that function statement for statement and in its order,
    so level 12 reconstructs the fixture exactly; `emit()` asserts it does.
    """
    doc = Document()
    generate.define_reference_styles(doc)
    core = doc.core_properties
    core.title = "GlassDocx conformance report"
    core.author = "GlassWork fixtures"

    if level >= 4:
        section = doc.sections[0]
        section.header.paragraphs[0].text = "GlassDocx corpus — header"
        footer = section.footer.paragraphs[0]
        footer.text = "Page "
        footer._p.append(
            parse_xml(f'<w:fldSimple {nsdecls("w")} w:instr=" PAGE "><w:r><w:t>1</w:t></w:r></w:fldSimple>')
        )

    doc.add_paragraph("GlassDocx conformance report", style="Title")
    if level < 3:
        return doc

    doc.add_heading("1. Purpose", level=1)
    intro = doc.add_paragraph()
    intro.add_run("This document exercises the ")
    intro.add_run("retained-package reader").bold = True
    intro.add_run(" with ")
    intro.add_run("styles, runs").italic = True
    intro.add_run(", tables, lists, images, links, notes and review markup. ")
    intro.add_run("Curly quotes “like these”, an em dash — and £1.00 for café survive.")

    doc.add_heading("1.1 Lists", level=2)
    for item in ("Bulleted alpha", "Bulleted beta", "Bulleted gamma"):
        doc.add_paragraph(item, style="List Bullet")
    for item in ("Numbered one", "Numbered two"):
        doc.add_paragraph(item, style="List Number")

    doc.add_heading("2. Figures", level=1)

    if level >= 5:
        table = doc.add_table(rows=4, cols=3)
        table.style = "Table Grid"
        cells = [
            ("Quarter", "Revenue", "Margin"),
            ("Q1 2026", "1,250", "41.0%"),
            ("Q2 2026", "1,410", "42.5%"),
            ("Total", "2,660", ""),
        ]
        for row, values in zip(table.rows, cells):
            for cell, value in zip(row.cells, values):
                cell.text = value
        merged = table.rows[3].cells[1].merge(table.rows[3].cells[2])
        merged.text = "2,660 (merged)"

    caption = doc.add_paragraph("Figure 1: ")
    caption.add_run("quarterly figures").underline = True

    if level >= 6:
        doc.add_picture(io.BytesIO(generate.PNG_1X1), width=Inches(0.5))
        doc.add_paragraph("Image above is a one-pixel PNG part.")

    if level >= 7:
        link_paragraph = doc.add_paragraph("External reference: ")
        generate.add_hyperlink(link_paragraph, "https://example.com/glassdocx", "example.com")

    doc.add_heading("3. Review", level=1)
    reviewed = doc.add_paragraph()
    reviewed.add_run("This sentence carries a comment and a tracked change: ")
    reviewed.add_run("the original figure").strike = False
    doc.add_paragraph("Bookmarked terms paragraph.")
    doc.add_paragraph("Footnoted claim.")

    break_paragraph = doc.add_paragraph("Second page starts after this explicit break.")
    break_paragraph.add_run().add_break(WD_BREAK.PAGE)
    doc.add_heading("4. Closing", level=1)
    closing = doc.add_paragraph("Closing paragraph on page two with ")
    closing.add_run("bold").bold = True
    closing.add_run(" and ")
    closing.add_run("italic").italic = True
    closing.add_run(" runs.")
    closing.paragraph_format.space_after = Pt(0)
    return doc


def splice(doc: Document, level: int) -> None:
    """`generate.splice_review_markup()` truncated to `level`.

    Element order inside the reviewed paragraph is the fixture's order:
    run, commentRangeStart, del, ins, commentRangeEnd, commentReference run.
    """
    if level < 3:
        if level >= 8:
            doc.paragraphs[0]._p.set(W14_PARA_ID, "0A1B2C3D")
        return

    by_text = {paragraph.text: paragraph._p for paragraph in doc.paragraphs}

    if level >= 9:
        reviewed = by_text["This sentence carries a comment and a tracked change: the original figure"]
        reviewed.remove(reviewed.findall(f"{{{W}}}r")[-1])
        if level >= 10:
            reviewed.append(parse_xml(f'<w:commentRangeStart {nsdecls("w")} w:id="0"/>'))
        reviewed.append(parse_xml(
            f'<w:del {nsdecls("w")} w:id="100" w:author="Reviewer" w:date="2026-09-07T00:00:00Z">'
            f'<w:r><w:delText>the original figure</w:delText></w:r></w:del>'
        ))
        reviewed.append(parse_xml(
            f'<w:ins {nsdecls("w")} w:id="101" w:author="Reviewer" w:date="2026-09-07T00:00:00Z">'
            f'<w:r><w:t>the revised figure</w:t></w:r></w:ins>'
        ))
        if level >= 10:
            reviewed.append(parse_xml(f'<w:commentRangeEnd {nsdecls("w")} w:id="0"/>'))
            reviewed.append(parse_xml(
                f'<w:r {nsdecls("w")}><w:rPr><w:rStyle w:val="CommentReference"/></w:rPr>'
                f'<w:commentReference w:id="0"/></w:r>'
            ))

        bookmarked = by_text["Bookmarked terms paragraph."]
        bookmarked.insert(0, parse_xml(f'<w:bookmarkStart {nsdecls("w")} w:id="7" w:name="terms"/>'))
        bookmarked.append(parse_xml(f'<w:bookmarkEnd {nsdecls("w")} w:id="7"/>'))

    if level >= 11:
        footnoted = by_text["Footnoted claim."]
        footnoted.append(parse_xml(
            f'<w:r {nsdecls("w")}><w:rPr><w:rStyle w:val="FootnoteReference"/></w:rPr>'
            f'<w:footnoteReference w:id="1"/></w:r>'
        ))

    if level >= 8:
        doc.paragraphs[0]._p.set(W14_PARA_ID, "0A1B2C3D")


def probe_bytes(level: int) -> bytes:
    """The package for one rung, written the way the fixture is written."""
    doc = probe_document(level)
    splice(doc, level)

    buffer = io.BytesIO()
    doc.save(buffer)
    if level < 2:
        # The rung under test IS python-docx's own writer: keep its zip.
        return buffer.getvalue()

    source = zipfile.ZipFile(io.BytesIO(buffer.getvalue()))
    entries = {name: source.read(name) for name in source.namelist()}

    overrides = ""
    relationships = ""
    if level >= 10:
        overrides += f'<Override PartName="/word/comments.xml" ContentType="{generate.CT_BASE}.comments+xml"/>'
        relationships += f'<Relationship Id="rIdGwComments" Type="{generate.REL_BASE}/comments" Target="comments.xml"/>'
    if level >= 11:
        overrides += f'<Override PartName="/word/footnotes.xml" ContentType="{generate.CT_BASE}.footnotes+xml"/>'
        relationships += f'<Relationship Id="rIdGwFootnotes" Type="{generate.REL_BASE}/footnotes" Target="footnotes.xml"/>'
    # Rungs 12 and 13 are the recorded negative results: the same opaque part,
    # the same custom relationship type, two placements. Neither is in the
    # corpus; both made Word 365 on macOS offer to recover the file.
    if level == 12:
        overrides += unknown_override(PACKAGE_UNKNOWN_PART)
    if level == 13:
        overrides += unknown_override(WORD_UNKNOWN_PART)
        relationships += unknown_relationship("glasswork-unknown.xml")

    if overrides:
        entries["[Content_Types].xml"] = (
            entries["[Content_Types].xml"].decode().replace("</Types>", overrides + "</Types>").encode()
        )
    if relationships:
        entries["word/_rels/document.xml.rels"] = (
            entries["word/_rels/document.xml.rels"]
            .decode()
            .replace("</Relationships>", relationships + "</Relationships>")
            .encode()
        )
    if level >= 10:
        entries["word/comments.xml"] = generate.COMMENTS_XML.encode()
    if level >= 11:
        entries["word/footnotes.xml"] = generate.FOOTNOTES_XML.encode()
    if level == 12:
        entries["_rels/.rels"] = (
            entries["_rels/.rels"]
            .decode()
            .replace(
                "</Relationships>",
                unknown_relationship(PACKAGE_UNKNOWN_PART) + "</Relationships>",
            )
            .encode()
        )
        entries[PACKAGE_UNKNOWN_PART] = UNKNOWN_PART_XML.encode()
    if level == 13:
        entries[WORD_UNKNOWN_PART] = UNKNOWN_PART_XML.encode()

    out = io.BytesIO()
    with zipfile.ZipFile(out, "w") as archive:
        for name, data in entries.items():
            info = zipfile.ZipInfo(name, date_time=generate.FIXED_DATE)
            info.compress_type = (
                zipfile.ZIP_STORED if name.endswith((".png", ".bin")) else zipfile.ZIP_DEFLATED
            )
            archive.writestr(info, data)
    return out.getvalue()


# --------------------------------------------------------------------------
# Verification: a probe that fails for an unrelated reason would mislead the
# hand test, so every emitted package is checked before the user is asked to
# open it. These are the invariants GlassDocx's own package/reader layer
# enforces, restated here so the check needs no cargo build.
# --------------------------------------------------------------------------


def verify(path: Path) -> list[str]:
    problems: list[str] = []
    try:
        archive = zipfile.ZipFile(path)
    except Exception as error:  # noqa: BLE001 - report, do not raise
        return [f"not a zip: {error}"]

    if archive.testzip() is not None:
        problems.append(f"corrupt entry {archive.testzip()}")
    names = archive.namelist()
    if len(names) != len(set(names)):
        problems.append("duplicate zip entries")
    if not names or names[0] != "[Content_Types].xml":
        problems.append(f"[Content_Types].xml is not the first entry (first is {names[0] if names else 'none'})")

    types = etree.fromstring(archive.read("[Content_Types].xml"))
    defaults = {e.get("Extension").lower() for e in types.findall(CT_NS + "Default")}
    overrides = {e.get("PartName") for e in types.findall(CT_NS + "Override")}
    for part in overrides:
        if part.lstrip("/") not in names:
            problems.append(f"content-type override for a missing part: {part}")
    for name in names:
        if name == "[Content_Types].xml":
            continue
        if "/" + name in overrides or name.rsplit(".", 1)[-1].lower() in defaults:
            continue
        problems.append(f"part with no content type: {name}")

    parsed: dict[str, object] = {}
    for name in names:
        if not name.endswith((".xml", ".rels")):
            continue
        try:
            parsed[name] = etree.fromstring(archive.read(name))
        except Exception as error:  # noqa: BLE001
            problems.append(f"{name} is not well-formed XML: {error}")
    if "word/document.xml" not in parsed:
        # Nothing below can run, and a probe this broken must not be opened.
        problems.append("word/document.xml is missing or unparseable; the rest of the check was skipped")
        return problems

    rel_ids: dict[str, set[str]] = {}
    for name in names:
        if not name.endswith(".rels"):
            continue
        base = "" if name == "_rels/.rels" else name.replace("_rels/", "").rsplit("/", 1)[0]
        owner = "word/document.xml" if name == "word/_rels/document.xml.rels" else name
        rel_ids[owner] = set()
        for rel in parsed[name]:
            rel_ids[owner].add(rel.get("Id"))
            if rel.get("TargetMode") == "External":
                continue
            target = posixpath.normpath(posixpath.join(base, rel.get("Target").lstrip("/")))
            if target not in names:
                problems.append(f"{name}: relationship {rel.get('Id')} targets missing {target}")

    document = parsed["word/document.xml"]
    body = document.find(f"{{{W}}}body")
    if body is None or not body.findall(f"{{{W}}}p"):
        problems.append("word/document.xml has no body paragraphs")
    if body is not None:
        children = [etree.QName(child).localname for child in body if isinstance(child.tag, str)]
        if "sectPr" in children and children[-1] != "sectPr":
            problems.append("w:sectPr is not the last child of w:body")

    known = rel_ids.get("word/document.xml", set())
    for element in document.iter():
        if not isinstance(element.tag, str):
            continue
        for attribute, value in element.attrib.items():
            if attribute.startswith(f"{{{R_NS}}}") and value not in known:
                problems.append(f"document.xml references unknown relationship {value}")

    problems += _reference_ids(archive, names, document)
    problems += _balanced(document)

    # A second, independent consumer opens the package and walks it. A probe
    # that only one reader can open would make the hand test say nothing.
    try:
        paragraphs = len(Document(str(path)).paragraphs)
    except Exception as error:  # noqa: BLE001
        problems.append(f"an independent OOXML reader could not open it: {error}")
    else:
        if paragraphs == 0:
            problems.append("an independent OOXML reader read zero paragraphs")
    return problems


def _reference_ids(archive: zipfile.ZipFile, names: list[str], document) -> list[str]:
    problems: list[str] = []
    for part, reference, container in (
        ("word/comments.xml", "commentReference", "comment"),
        ("word/footnotes.xml", "footnoteReference", "footnote"),
        ("word/endnotes.xml", "endnoteReference", "endnote"),
    ):
        wanted = {e.get(f"{{{W}}}id") for e in document.iter(f"{{{W}}}{reference}")}
        if not wanted:
            continue
        if part not in names:
            problems.append(f"{reference} present but {part} is missing")
            continue
        have = {e.get(f"{{{W}}}id") for e in etree.fromstring(archive.read(part)).iter(f"{{{W}}}{container}")}
        for missing in sorted(wanted - have):
            problems.append(f"{reference} w:id={missing} has no {container} in {part}")
    return problems


def _balanced(document) -> list[str]:
    problems: list[str] = []
    for start, end, label in (
        ("commentRangeStart", "commentRangeEnd", "comment range"),
        ("bookmarkStart", "bookmarkEnd", "bookmark"),
    ):
        opened = [e.get(f"{{{W}}}id") for e in document.iter(f"{{{W}}}{start}")]
        closed = [e.get(f"{{{W}}}id") for e in document.iter(f"{{{W}}}{end}")]
        if sorted(opened) != sorted(closed):
            problems.append(f"unbalanced {label}: starts {opened} ends {closed}")
    ids = [e.get(f"{{{W}}}id") for tag in ("ins", "del") for e in document.iter(f"{{{W}}}{tag}")]
    duplicates = sorted({i for i in ids if ids.count(i) > 1})
    if duplicates:
        problems.append(f"duplicate w:ins/w:del ids {duplicates}")
    return problems


# --------------------------------------------------------------------------


def emit(directory: Path) -> list[Path]:
    directory.mkdir(parents=True, exist_ok=True)
    # A rung whose stem changed leaves its old file behind, and --verify-only
    # globs p*.docx: two p12s would make the hand test ambiguous. Prune first.
    keep = {f"{stem}.docx" for _, stem, _ in LADDER}
    for stale in directory.glob("p*.docx"):
        if stale.name not in keep:
            stale.unlink()
            print(f"removed stale probe {stale.name}")
    written: list[Path] = []
    for level, stem, _ in LADDER:
        data = probe_bytes(level)
        if level == FIXTURE_LEVEL:
            # The ladder must still END at the shipped corpus. p11 is that rung
            # now that the unknown part is gone: p12 and p13 add a construct the
            # corpus deliberately does not carry.
            expected = REPORT.read_bytes()
            if data != expected:
                raise SystemExit(
                    f"probe {FIXTURE_LEVEL} is not report.docx byte for byte, so the ladder does "
                    "not reach the fixture; diff the packages before trusting any rung.\n"
                    f"  probe {FIXTURE_LEVEL}: {len(data)} bytes\n"
                    f"  report.docx: {len(expected)} bytes"
                )
        path = directory / f"{stem}.docx"
        path.write_bytes(data)
        written.append(path)
    return written


def report(paths: list[Path]) -> int:
    failures = 0
    adds = {stem: what for _, stem, what in LADDER}
    for path in paths:
        problems = verify(path)
        status = "ok  " if not problems else "FAIL"
        if problems:
            failures += 1
        print(f"{status} {path.name:44s} {path.stat().st_size:>7d} bytes  adds: {adds.get(path.stem, '')}")
        for problem in problems:
            print(f"       ! {problem}")
    return failures


def main(argv: list[str]) -> None:
    verify_only = "--verify-only" in argv
    rest = [a for a in argv if a != "--verify-only"]
    if len(rest) != 1:
        raise SystemExit(__doc__)
    directory = Path(rest[0]).expanduser()

    if verify_only:
        paths = sorted(directory.glob("p*.docx"))
        if not paths:
            raise SystemExit(f"no probes in {directory}")
    else:
        paths = emit(directory)

    failures = report(paths)
    print()
    print(f"{len(paths)} probes in {directory}")
    if failures:
        raise SystemExit(f"{failures} probe(s) failed the package check; fix them before hand-testing")
    print(f"Open p01..p{FIXTURE_LEVEL} in order. The FIRST one Word offers to recover names the")
    print(f"cause; p{FIXTURE_LEVEL} is report.docx byte for byte, so it must open cleanly.")
    print("p12 and p13 are RECORDED NEGATIVES — the unknown part at package level and inside")
    print("word/. Both prompted in Word 365 on macOS on 2026-09-10, which is why neither is")
    print("in the corpus. Expect them to prompt; that is the finding, not a regression.")


if __name__ == "__main__":
    main(sys.argv[1:])
