#!/usr/bin/env python3
"""Regenerate the checked-in GlassDocx conformance corpus.

The packages come from python-docx's Word-derived default template (a real
styles.xml, theme, numbering, fontTable, settings and docProps inventory),
then the features python-docx cannot author — comments, tracked changes,
footnotes, bookmarks and fields — are spliced in as
WordprocessingML so every reader path sees them.

Everything here must be a package Microsoft Word opens without a repair
prompt; that is the whole basis on which the conformance gates mean
anything. Nothing goes in to be deliberately unreadable.

Run from this directory: `python3 generate.py` regenerates every file;
`python3 generate.py review.docx` regenerates only the named ones, so a
fixture whose bytes tests already pin stays byte-identical while another
grows. Deterministic: timestamps in the zip are fixed so a regeneration only
changes bytes when content does.
"""

from __future__ import annotations

import io
import posixpath
import sys
import zipfile
from pathlib import Path

from docx import Document
from docx.enum.section import WD_ORIENT, WD_SECTION
from docx.enum.text import WD_BREAK
from docx.oxml import parse_xml
from docx.oxml.ns import nsdecls, qn
from docx.shared import Inches, Pt, Twips

HERE = Path(__file__).resolve().parent
W = "http://schemas.openxmlformats.org/wordprocessingml/2006/main"
REL_BASE = "http://schemas.openxmlformats.org/officeDocument/2006/relationships"
CT_BASE = "application/vnd.openxmlformats-officedocument.wordprocessingml"
FIXED_DATE = (2026, 9, 7, 0, 0, 0)

# A 1x1 PNG built from the spec: the smallest real image part that keeps
# the media/relationship/content-type wiring honest. Transparent by default;
# a colour gives distinct bytes, so python-docx stores a distinct media part.
def png_1x1(rgba: bytes = b"\x00\x00\x00\x00") -> bytes:
    import struct
    import zlib

    def chunk(kind: bytes, body: bytes) -> bytes:
        return struct.pack(">I", len(body)) + kind + body + struct.pack(
            ">I", zlib.crc32(kind + body) & 0xFFFFFFFF
        )

    header = struct.pack(">IIBBBBB", 1, 1, 8, 6, 0, 0, 0)
    raw = zlib.compress(b"\x00" + rgba)
    return b"\x89PNG\r\n\x1a\n" + chunk(b"IHDR", header) + chunk(b"IDAT", raw) + chunk(b"IEND", b"")


PNG_1X1 = png_1x1()


def w(tag: str) -> str:
    return f"{{{W}}}{tag}"


def run_xml(text: str, **props: str) -> str:
    rpr = "".join(f"<w:{name}/>" for name in props)
    space = ' xml:space="preserve"' if text != text.strip() else ""
    return f"<w:r><w:rPr>{rpr}</w:rPr><w:t{space}>{text}</w:t></w:r>"


def define_reference_styles(doc: Document) -> None:
    """Latent built-ins are not definitions: every referenced id must exist."""
    definitions = (
        '<w:style w:type="character" w:styleId="Hyperlink"><w:name w:val="Hyperlink"/>'
        '<w:basedOn w:val="DefaultParagraphFont"/><w:rPr><w:color w:val="0563C1"/>'
        '<w:u w:val="single"/></w:rPr></w:style>',
        '<w:style w:type="character" w:styleId="CommentReference"><w:name w:val="annotation reference"/>'
        '<w:basedOn w:val="DefaultParagraphFont"/><w:rPr><w:sz w:val="16"/></w:rPr></w:style>',
        '<w:style w:type="character" w:styleId="FootnoteReference"><w:name w:val="footnote reference"/>'
        '<w:basedOn w:val="DefaultParagraphFont"/><w:rPr><w:vertAlign w:val="superscript"/></w:rPr></w:style>',
        '<w:style w:type="paragraph" w:styleId="FootnoteText"><w:name w:val="footnote text"/>'
        '<w:basedOn w:val="Normal"/><w:pPr><w:spacing w:after="0" w:line="240" w:lineRule="auto"/>'
        '</w:pPr><w:rPr><w:sz w:val="20"/></w:rPr></w:style>',
    )
    append_styles(doc, definitions)


def append_styles(doc: Document, definitions: tuple[str, ...]) -> None:
    for xml in definitions:
        doc.styles.element.append(parse_xml(xml.replace('<w:style ', f'<w:style {nsdecls("w")} ', 1)))


# The built-ins the notes and fields fixture references beyond those above.
NOTE_AND_TOC_STYLES = (
    '<w:style w:type="character" w:styleId="EndnoteReference"><w:name w:val="endnote reference"/>'
    '<w:basedOn w:val="DefaultParagraphFont"/><w:rPr><w:vertAlign w:val="superscript"/></w:rPr></w:style>',
    '<w:style w:type="paragraph" w:styleId="EndnoteText"><w:name w:val="endnote text"/>'
    '<w:basedOn w:val="Normal"/><w:pPr><w:spacing w:after="0" w:line="240" w:lineRule="auto"/>'
    '</w:pPr><w:rPr><w:sz w:val="20"/></w:rPr></w:style>',
    '<w:style w:type="paragraph" w:styleId="TOC1"><w:name w:val="toc 1"/><w:basedOn w:val="Normal"/>'
    '<w:next w:val="Normal"/><w:uiPriority w:val="39"/><w:unhideWhenUsed/>'
    '<w:pPr><w:spacing w:after="100"/></w:pPr></w:style>',
)


def report_document() -> Document:
    doc = Document()
    define_reference_styles(doc)
    core = doc.core_properties
    core.title = "GlassDocx conformance report"
    core.author = "GlassWork fixtures"

    section = doc.sections[0]
    section.header.paragraphs[0].text = "GlassDocx corpus — header"
    footer = section.footer.paragraphs[0]
    footer.text = "Page "
    footer._p.append(parse_xml(f'<w:fldSimple {nsdecls("w")} w:instr=" PAGE "><w:r><w:t>1</w:t></w:r></w:fldSimple>'))

    doc.add_paragraph("GlassDocx conformance report", style="Title")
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

    doc.add_picture(io.BytesIO(PNG_1X1), width=Inches(0.5))
    doc.add_paragraph("Image above is a one-pixel PNG part.")

    link_paragraph = doc.add_paragraph("External reference: ")
    add_hyperlink(link_paragraph, "https://example.com/glassdocx", "example.com")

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


def add_hyperlink(paragraph, url: str, text: str) -> None:
    part = paragraph.part
    rel_id = part.relate_to(url, f"{REL_BASE}/hyperlink", is_external=True)
    hyperlink = parse_xml(
        f'<w:hyperlink {nsdecls("w", "r")} r:id="{rel_id}">'
        f'<w:r><w:rPr><w:rStyle w:val="Hyperlink"/></w:rPr><w:t>{text}</w:t></w:r></w:hyperlink>'
    )
    paragraph._p.append(hyperlink)


def splice_review_markup(doc: Document) -> None:
    paragraphs = [paragraph._p for paragraph in doc.paragraphs]
    by_text = {paragraph.text: paragraph._p for paragraph in doc.paragraphs}

    reviewed = by_text["This sentence carries a comment and a tracked change: the original figure"]
    original = reviewed.findall(w("r"))[-1]
    reviewed.remove(original)
    reviewed.append(parse_xml(f'<w:commentRangeStart {nsdecls("w")} w:id="0"/>'))
    reviewed.append(parse_xml(
        f'<w:del {nsdecls("w")} w:id="100" w:author="Reviewer" w:date="2026-09-07T00:00:00Z">'
        f'<w:r><w:delText>the original figure</w:delText></w:r></w:del>'
    ))
    reviewed.append(parse_xml(
        f'<w:ins {nsdecls("w")} w:id="101" w:author="Reviewer" w:date="2026-09-07T00:00:00Z">'
        f'<w:r><w:t>the revised figure</w:t></w:r></w:ins>'
    ))
    reviewed.append(parse_xml(f'<w:commentRangeEnd {nsdecls("w")} w:id="0"/>'))
    reviewed.append(parse_xml(
        f'<w:r {nsdecls("w")}><w:rPr><w:rStyle w:val="CommentReference"/></w:rPr>'
        f'<w:commentReference w:id="0"/></w:r>'
    ))

    bookmarked = by_text["Bookmarked terms paragraph."]
    bookmarked.insert(0, parse_xml(f'<w:bookmarkStart {nsdecls("w")} w:id="7" w:name="terms"/>'))
    bookmarked.append(parse_xml(f'<w:bookmarkEnd {nsdecls("w")} w:id="7"/>'))

    footnoted = by_text["Footnoted claim."]
    footnoted.append(parse_xml(
        f'<w:r {nsdecls("w")}><w:rPr><w:rStyle w:val="FootnoteReference"/></w:rPr>'
        f'<w:footnoteReference w:id="1"/></w:r>'
    ))

    # A stable Word-style paragraph id on the first body paragraph, so the
    # anchor path that reads w14:paraId is exercised beside the generated-id
    # path every other paragraph takes.
    paragraphs[0].set(
        "{http://schemas.microsoft.com/office/word/2010/wordml}paraId", "0A1B2C3D"
    )


COMMENTS_XML = (
    f'<?xml version="1.0" encoding="UTF-8" standalone="yes"?>'
    f'<w:comments {nsdecls("w")}>'
    f'<w:comment w:id="0" w:author="Reviewer" w:date="2026-09-07T00:00:00Z" w:initials="R">'
    f'<w:p><w:r><w:t>Confirm the revised figure against the ledger.</w:t></w:r></w:p>'
    f'</w:comment></w:comments>'
)

FOOTNOTES_XML = (
    f'<?xml version="1.0" encoding="UTF-8" standalone="yes"?>'
    f'<w:footnotes {nsdecls("w")}>'
    f'<w:footnote w:type="separator" w:id="-1"><w:p><w:r><w:separator/></w:r></w:p></w:footnote>'
    f'<w:footnote w:type="continuationSeparator" w:id="0"><w:p><w:r><w:continuationSeparator/></w:r></w:p></w:footnote>'
    f'<w:footnote w:id="1"><w:p><w:pPr><w:pStyle w:val="FootnoteText"/></w:pPr>'
    f'<w:r><w:rPr><w:rStyle w:val="FootnoteReference"/></w:rPr><w:footnoteRef/></w:r>'
    f'<w:r><w:t xml:space="preserve"> Source: the GlassDocx corpus generator.</w:t></w:r></w:p></w:footnote>'
    f'</w:footnotes>'
)

# NO UNKNOWN PART LIVES HERE ANY MORE (removed 2026-09-10).
#
# The corpus used to carry a synthetic opaque part — `glasswork/unknown.xml`
# holding a `urn:glasswork:fixture` element, an `application/xml` content-type
# override and a `urn:glasswork:fixture/unknown` relationship — whose only job
# was to prove GlassDocx preserves parts no reader understands.
#
# Microsoft Word 365 on macOS opened every package carrying it with "Word found
# unreadable content". The bisection ladder in `repair_probes.py` was walked by
# hand on 2026-09-10: p01–p11 opened cleanly and the rung that adds ONLY that
# part was the first to prompt. Moving it from `word/glasswork-unknown.xml` to
# package level at `glasswork/unknown.xml` did not help — the regenerated file
# still prompted. The construct is the problem, not the placement.
#
# These fixtures exist to be REAL Word documents; every conformance gate that
# reads them means something only because Word accepts them. So the part is
# gone from the corpus. The preservation gate it carried now lives in a
# synthetic package test (`glass_docx/mod.rs`,
# `an_edit_preserves_an_unrecognised_part_byte_for_byte`), which is where a
# claim about our zip machinery belongs; the evidence that Word rejects the
# construct in either placement lives in `repair_probes.py`'s last two rungs.
#
# DO NOT ADD AN UNREADABLE PART BACK TO THIS CORPUS.


def save_with_extra_parts(doc: Document, path: Path, *, macro: bool) -> None:
    buffer = io.BytesIO()
    doc.save(buffer)
    source = zipfile.ZipFile(io.BytesIO(buffer.getvalue()))
    entries = {name: source.read(name) for name in source.namelist()}

    content_types = entries["[Content_Types].xml"].decode()
    document_rels = entries["word/_rels/document.xml.rels"].decode()

    overrides = (
        f'<Override PartName="/word/comments.xml" ContentType="{CT_BASE}.comments+xml"/>'
        f'<Override PartName="/word/footnotes.xml" ContentType="{CT_BASE}.footnotes+xml"/>'
    )
    relationships = (
        f'<Relationship Id="rIdGwComments" Type="{REL_BASE}/comments" Target="comments.xml"/>'
        f'<Relationship Id="rIdGwFootnotes" Type="{REL_BASE}/footnotes" Target="footnotes.xml"/>'
    )
    if macro:
        content_types = content_types.replace(
            f'ContentType="{CT_BASE}.document.main+xml"',
            'ContentType="application/vnd.ms-word.document.macroEnabled.main+xml"',
        )
        # A DOCM need not contain a VBA project. Do not present ASCII bytes as
        # a valid macro; opaque VBA preservation belongs to synthetic tests
        # until a licensed, independently verified native macro fixture exists.

    entries["[Content_Types].xml"] = content_types.replace("</Types>", overrides + "</Types>").encode()
    entries["word/_rels/document.xml.rels"] = document_rels.replace(
        "</Relationships>", relationships + "</Relationships>"
    ).encode()
    entries["word/comments.xml"] = COMMENTS_XML.encode()
    entries["word/footnotes.xml"] = FOOTNOTES_XML.encode()
    write_package(path, entries)


def long_document() -> Document:
    doc = Document()
    define_reference_styles(doc)
    doc.core_properties.title = "GlassDocx long document"
    doc.add_paragraph("GlassDocx long document", style="Title")
    for page in range(1, 201):
        doc.add_heading(f"Section {page}", level=1)
        for line in range(1, 6):
            doc.add_paragraph(
                f"Page {page} paragraph {line}: the reader must stay bounded on long documents "
                f"and resolve anchor page-{page}-line-{line} without a full re-parse."
            )
        if page < 200:
            doc.add_paragraph().add_run().add_break(WD_BREAK.PAGE)
    return doc


REVIEWER = 'w:author="Reviewer" w:date="2026-09-07T00:00:00Z"'
EDITOR = 'w:author="Editor" w:date="2026-09-08T00:00:00Z"'
COMMENTER = 'w:author="Commenter" w:date="2026-09-09T00:00:00Z"'


def review_document() -> Document:
    """Run-level structure the reader and run-range edits must get right:
    every paragraph here is named by the test that reads it."""
    doc = Document()
    define_reference_styles(doc)
    doc.core_properties.title = "GlassDocx review corpus"
    doc.add_paragraph("GlassDocx review corpus", style="Title")

    # A tab STOP in pPr and a tab CHARACTER in the run: only the latter is
    # text (the reader once read the stop as a leading "\t").
    tabbed = doc.add_paragraph()
    tabbed.paragraph_format.tab_stops.add_tab_stop(Inches(1))
    tabbed.add_run("Label\tValue")

    page = doc.add_paragraph("Page ")
    page._p.append(parse_xml(f'<w:r {nsdecls("w")}><w:fldChar w:fldCharType="begin"/></w:r>'))
    page._p.append(parse_xml(
        f'<w:r {nsdecls("w")}><w:instrText xml:space="preserve"> PAGE </w:instrText></w:r>'
    ))
    page._p.append(parse_xml(f'<w:r {nsdecls("w")}><w:fldChar w:fldCharType="separate"/></w:r>'))
    page._p.append(parse_xml(f'<w:r {nsdecls("w")}><w:t>1</w:t></w:r>'))
    page._p.append(parse_xml(f'<w:r {nsdecls("w")}><w:fldChar w:fldCharType="end"/></w:r>'))

    nested = doc.add_paragraph("Nested: ")
    nested._p.append(parse_xml(
        f'<w:ins {nsdecls("w")} w:id="200" {EDITOR}>'
        f'<w:del w:id="201" {REVIEWER}><w:r><w:delText>old</w:delText></w:r></w:del>'
        f'<w:r><w:t>new</w:t></w:r></w:ins>'
    ))

    control = doc.add_paragraph("Control: ")
    control._p.append(parse_xml(
        f'<w:sdt {nsdecls("w")}><w:sdtPr><w:alias w:val="Field"/></w:sdtPr>'
        f'<w:sdtContent><w:r><w:t>content control text</w:t></w:r></w:sdtContent></w:sdt>'
    ))

    links = doc.add_paragraph("Links: ")
    add_hyperlink(links, "https://example.com/first", "first")
    links._p.append(parse_xml(
        f'<w:hyperlink {nsdecls("w")} w:anchor="terms"><w:r><w:t>second</w:t></w:r></w:hyperlink>'
    ))

    deleted = doc.add_paragraph("Kept ")
    deleted._p.append(parse_xml(
        f'<w:del {nsdecls("w")} w:id="202" {REVIEWER}><w:r><w:delText>gone </w:delText></w:r>'
        f'<w:bookmarkStart w:id="8" w:name="inside"/><w:r><w:delText>too</w:delText></w:r>'
        f'<w:bookmarkEnd w:id="8"/></w:del>'
    ))

    linked_insert = doc.add_paragraph("Linked insert: ")
    rel_id = linked_insert.part.relate_to(
        "https://example.com/linked", f"{REL_BASE}/hyperlink", is_external=True
    )
    linked_insert._p.append(parse_xml(
        f'<w:hyperlink {nsdecls("w", "r")} r:id="{rel_id}"><w:r><w:t xml:space="preserve">link </w:t></w:r>'
        f'<w:ins w:id="203" {EDITOR}><w:r><w:t>added</w:t></w:r></w:ins></w:hyperlink>'
    ))

    changed = doc.add_paragraph()
    changed._p.append(parse_xml(
        f'<w:r {nsdecls("w")}><w:rPr><w:b/><w:rPrChange w:id="204" {EDITOR}><w:rPr/></w:rPrChange></w:rPr>'
        f'<w:t>Bolded later</w:t></w:r>'
    ))
    changed.add_run(" and plain.")

    terms = doc.add_paragraph("Terms target.")
    terms._p.insert(0, parse_xml(f'<w:bookmarkStart {nsdecls("w")} w:id="7" w:name="terms"/>'))
    terms._p.append(parse_xml(f'<w:bookmarkEnd {nsdecls("w")} w:id="7"/>'))

    # A phonetic guide (w:ruby) nests runs inside a run. The reader records
    # the guide and base runs and nothing for the wrapper; run_spans must
    # agree, and a range on the inner runs is refused by name.
    ruby = doc.add_paragraph("Ruby: ")
    ruby._p.append(parse_xml(
        f'<w:r {nsdecls("w")}><w:ruby><w:rubyPr><w:rubyAlign w:val="center"/><w:hps w:val="12"/>'
        f'<w:hpsRaise w:val="18"/><w:hpsBaseText w:val="24"/><w:lid w:val="ja-JP"/></w:rubyPr>'
        f'<w:rt><w:r><w:rPr><w:sz w:val="12"/></w:rPr><w:t>かんじ</w:t></w:r></w:rt>'
        f'<w:rubyBase><w:r><w:t>漢字</w:t></w:r></w:rubyBase></w:ruby></w:r>'
    ))
    ruby.add_run(" after.")

    add_review_shapes(doc)
    return doc


def add_review_shapes(doc: Document) -> None:
    """The review slice's shapes, one named paragraph each. Reviewer and
    Editor changes all resolve; Commenter's two (a deletion that swallows a
    comment reference, a numbering change) are the ones accept-all and
    reject-all must refuse by name, so whole-document runs stay honest and
    by-author runs cover every resolvable shape."""
    # A paragraph-mark deletion in Word's shape: the mark carries w:del,
    # the runs stay plain; accepting joins the paragraph to the next one.
    joined = doc.add_paragraph("Joined first")
    joined._p.get_or_add_pPr().append(parse_xml(
        f'<w:rPr {nsdecls("w")}><w:del w:id="210" {REVIEWER}/></w:rPr>'
    ))
    doc.add_paragraph("Joined second")

    # A paragraph split with Track Changes on: w:ins on the FIRST
    # paragraph's mark and the second paragraph's content inserted.
    split = doc.add_paragraph("Split first")
    split._p.get_or_add_pPr().append(parse_xml(
        f'<w:rPr {nsdecls("w")}><w:ins w:id="211" {EDITOR}/></w:rPr>'
    ))
    second = doc.add_paragraph()
    second._p.append(parse_xml(
        f'<w:ins {nsdecls("w")} w:id="212" {EDITOR}><w:r><w:t>Split second</w:t></w:r></w:ins>'
    ))

    changed = doc.add_paragraph("Property changed paragraph.")
    changed._p.get_or_add_pPr().append(parse_xml(f'<w:jc {nsdecls("w")} w:val="center"/>'))
    changed._p.get_or_add_pPr().append(parse_xml(
        f'<w:pPrChange {nsdecls("w")} w:id="213" {REVIEWER}><w:pPr><w:jc w:val="left"/></w:pPr></w:pPrChange>'
    ))

    source = doc.add_paragraph("Move source: ")
    source._p.append(parse_xml(
        f'<w:moveFromRangeStart {nsdecls("w")} w:id="300" w:name="move1" {REVIEWER}/>'
    ))
    source._p.append(parse_xml(
        f'<w:moveFrom {nsdecls("w")} w:id="301" {REVIEWER}><w:r><w:t>relocated</w:t></w:r></w:moveFrom>'
    ))
    source._p.append(parse_xml(f'<w:moveFromRangeEnd {nsdecls("w")} w:id="300"/>'))
    source.add_run(" stays.")
    target = doc.add_paragraph("Move target: ")
    target._p.append(parse_xml(
        f'<w:moveToRangeStart {nsdecls("w")} w:id="302" w:name="move1" {REVIEWER}/>'
    ))
    target._p.append(parse_xml(
        f'<w:moveTo {nsdecls("w")} w:id="303" {REVIEWER}><w:r><w:t>relocated</w:t></w:r></w:moveTo>'
    ))
    target._p.append(parse_xml(f'<w:moveToRangeEnd {nsdecls("w")} w:id="302"/>'))

    # A table with a plain header row, a tracked-deleted row (Reviewer,
    # delText cells) and a tracked-inserted row (Editor), plus a table
    # property change and the author-less grid change Word writes with it.
    doc.add_paragraph("Reviewed table:")
    table = doc.add_table(rows=1, cols=2)
    table.style = "Table Grid"
    table.rows[0].cells[0].text = "Item"
    table.rows[0].cells[1].text = "Value"
    tbl = table._tbl
    tbl.tblPr.append(parse_xml(
        f'<w:tblPrChange {nsdecls("w")} w:id="220" {REVIEWER}><w:tblPr><w:tblStyle w:val="TableGrid"/><w:tblW w:w="5000" w:type="pct"/></w:tblPr></w:tblPrChange>'
    ))
    grid = tbl.find(w("tblGrid"))
    grid.append(parse_xml(
        f'<w:tblGridChange {nsdecls("w")} w:id="221"><w:tblGrid><w:gridCol w:w="4000"/><w:gridCol w:w="4000"/></w:tblGrid></w:tblGridChange>'
    ))
    tbl.append(parse_xml(
        f'<w:tr {nsdecls("w")}><w:trPr><w:del w:id="222" {REVIEWER}/></w:trPr>'
        f'<w:tc><w:p><w:del w:id="223" {REVIEWER}><w:r><w:delText>Old item</w:delText></w:r></w:del></w:p></w:tc>'
        f'<w:tc><w:p><w:del w:id="224" {REVIEWER}><w:r><w:delText>1</w:delText></w:r></w:del></w:p></w:tc></w:tr>'
    ))
    tbl.append(parse_xml(
        f'<w:tr {nsdecls("w")}><w:trPr><w:ins w:id="225" {EDITOR}/></w:trPr>'
        f'<w:tc><w:p><w:ins w:id="226" {EDITOR}><w:r><w:t>New item</w:t></w:r></w:ins></w:p></w:tc>'
        f'<w:tc><w:p><w:ins w:id="227" {EDITOR}><w:r><w:t>2</w:t></w:r></w:ins></w:p></w:tc></w:tr>'
    ))

    # A tracked deletion that swallows a footnote reference: accepting it
    # must take the note with it.
    noted = doc.add_paragraph("Deleted note: ")
    noted._p.append(parse_xml(
        f'<w:del {nsdecls("w")} w:id="230" {REVIEWER}><w:r><w:delText>footnoted</w:delText></w:r>'
        f'<w:r><w:rPr><w:rStyle w:val="FootnoteReference"/></w:rPr><w:footnoteReference w:id="1"/></w:r></w:del>'
    ))

    # A deletion that swallows a comment reference: accepting it is refused
    # by comment id, so it belongs to a third author.
    commented = doc.add_paragraph("Deleted comment: ")
    commented._p.append(parse_xml(f'<w:commentRangeStart {nsdecls("w")} w:id="0"/>'))
    commented._p.append(parse_xml(
        f'<w:del {nsdecls("w")} w:id="240" {COMMENTER}><w:r><w:delText>flagged</w:delText></w:r></w:del>'
    ))
    commented._p.append(parse_xml(f'<w:commentRangeEnd {nsdecls("w")} w:id="0"/>'))
    commented._p.append(parse_xml(
        f'<w:del {nsdecls("w")} w:id="241" {COMMENTER}><w:r><w:rPr><w:rStyle w:val="CommentReference"/></w:rPr>'
        f'<w:commentReference w:id="0"/></w:r></w:del>'
    ))

    # A numbering change records only the previous display text; rejecting
    # it is refused, so it too belongs to the third author.
    numbered = doc.add_paragraph("Numbered change.")
    numbered._p.get_or_add_pPr().append(parse_xml(
        f'<w:numPr {nsdecls("w")}><w:ilvl w:val="0"/><w:numId w:val="1"/>'
        f'<w:numberingChange w:id="250" {COMMENTER} w:original="1."/></w:numPr>'
    ))

    # A section property change on the body's final sectPr.
    body_sectpr = doc.element.body.find(w("sectPr"))
    body_sectpr.append(parse_xml(
        f'<w:sectPrChange {nsdecls("w")} w:id="260" {REVIEWER}><w:sectPr><w:pgSz w:w="11906" w:h="16838"/></w:sectPr></w:sectPrChange>'
    ))


# The comment's own text carries a tracked change, so comments.xml is a
# part a whole-document accept has to walk and verify.
REVIEW_COMMENTS_XML = (
    f'<?xml version="1.0" encoding="UTF-8" standalone="yes"?>'
    f'<w:comments {nsdecls("w")}>'
    f'<w:comment w:id="0" {COMMENTER} w:initials="C">'
    f'<w:p><w:r><w:t xml:space="preserve">Comment </w:t></w:r>'
    f'<w:del w:id="270" {REVIEWER}><w:r><w:delText>old</w:delText></w:r></w:del>'
    f'<w:ins w:id="271" {REVIEWER}><w:r><w:t>new</w:t></w:r></w:ins></w:p>'
    f'</w:comment></w:comments>'
)

REVIEW_FOOTNOTES_XML = (
    f'<?xml version="1.0" encoding="UTF-8" standalone="yes"?>'
    f'<w:footnotes {nsdecls("w")}>'
    f'<w:footnote w:type="separator" w:id="-1"><w:p><w:r><w:separator/></w:r></w:p></w:footnote>'
    f'<w:footnote w:type="continuationSeparator" w:id="0"><w:p><w:r><w:continuationSeparator/></w:r></w:p></w:footnote>'
    f'<w:footnote w:id="1"><w:p><w:pPr><w:pStyle w:val="FootnoteText"/></w:pPr>'
    f'<w:r><w:rPr><w:rStyle w:val="FootnoteReference"/></w:rPr><w:footnoteRef/></w:r>'
    f'<w:r><w:t xml:space="preserve"> A note the deletion above takes with it.</w:t></w:r></w:p></w:footnote>'
    f'</w:footnotes>'
)


def save_plain(doc: Document, path: Path) -> None:
    buffer = io.BytesIO()
    doc.save(buffer)
    source = zipfile.ZipFile(io.BytesIO(buffer.getvalue()))
    write_package(path, {name: source.read(name) for name in source.namelist()})


def save_review(doc: Document, path: Path) -> None:
    """The review corpus with its comments and footnotes parts wired in."""
    buffer = io.BytesIO()
    doc.save(buffer)
    source = zipfile.ZipFile(io.BytesIO(buffer.getvalue()))
    entries = {name: source.read(name) for name in source.namelist()}
    overrides = (
        f'<Override PartName="/word/comments.xml" ContentType="{CT_BASE}.comments+xml"/>'
        f'<Override PartName="/word/footnotes.xml" ContentType="{CT_BASE}.footnotes+xml"/>'
    )
    relationships = (
        f'<Relationship Id="rIdGwComments" Type="{REL_BASE}/comments" Target="comments.xml"/>'
        f'<Relationship Id="rIdGwFootnotes" Type="{REL_BASE}/footnotes" Target="footnotes.xml"/>'
    )
    entries["[Content_Types].xml"] = entries["[Content_Types].xml"].decode().replace(
        "</Types>", overrides + "</Types>"
    ).encode()
    entries["word/_rels/document.xml.rels"] = entries["word/_rels/document.xml.rels"].decode().replace(
        "</Relationships>", relationships + "</Relationships>"
    ).encode()
    entries["word/comments.xml"] = REVIEW_COMMENTS_XML.encode()
    entries["word/footnotes.xml"] = REVIEW_FOOTNOTES_XML.encode()
    write_package(path, entries)


def write_package(path: Path, entries: dict[str, bytes]) -> None:
    with zipfile.ZipFile(path, "w") as out:
        for name, data in entries.items():
            info = zipfile.ZipInfo(name, date_time=FIXED_DATE)
            # Mixed methods on purpose: a surgical save must copy each entry
            # with the method it arrived in, not re-deflate everything.
            info.compress_type = zipfile.ZIP_STORED if name.endswith((".png", ".bin")) else zipfile.ZIP_DEFLATED
            out.writestr(info, data)


def generate_report_docx() -> None:
    report = report_document()
    splice_review_markup(report)
    save_with_extra_parts(report, HERE / "report.docx", macro=False)


def generate_report_docm() -> None:
    macro_report = report_document()
    splice_review_markup(macro_report)
    save_with_extra_parts(macro_report, HERE / "report.docm", macro=True)


def generate_long_docx() -> None:
    save_with_extra_parts(long_document(), HERE / "long.docx", macro=False)


def generate_review_docx() -> None:
    save_review(review_document(), HERE / "review.docx")


def generate_nested_textbox_docx() -> None:
    """A native Word shape retaining enclosing and nested paragraph anchors."""
    doc = Document()
    doc.core_properties.title = "GlassDocx nested paragraph refusal"
    doc.add_paragraph("Before the text box")
    outer = doc.add_paragraph("Outer paragraph before ")
    outer._p.append(parse_xml(
        f'<w:r {nsdecls("w")} xmlns:v="urn:schemas-microsoft-com:vml">'
        '<w:pict><v:shape id="GlassDocxTextBox" style="width:240pt;height:80pt" '
        'coordsize="21600,21600" path="m,l,21600r21600,l21600,xe">'
        '<v:textbox><w:txbxContent>'
        '<w:p><w:r><w:t>First nested paragraph</w:t></w:r></w:p>'
        '<w:p><w:r><w:t>Second nested paragraph</w:t></w:r></w:p>'
        '</w:txbxContent></v:textbox></v:shape></w:pict></w:r>'
    ))
    outer.add_run(" outer paragraph after")
    doc.add_paragraph("After the text box")
    save_plain(doc, HERE / "nested-textbox.docx")


# The text-box story Word writes twice: once in the DrawingML shape, once in
# its VML fallback. Four paragraphs, one with a bold run, so a reader that
# takes both branches shows each line twice.
ALTERNATE_TEXTBOX_STORY = (
    "<w:txbxContent>"
    "<w:p><w:r><w:t>Quarterly highlights</w:t></w:r></w:p>"
    '<w:p><w:r><w:t xml:space="preserve">Revenue grew in </w:t></w:r>'
    "<w:r><w:rPr><w:b/></w:rPr><w:t>every region</w:t></w:r>"
    "<w:r><w:t>.</w:t></w:r></w:p>"
    "<w:p><w:r><w:t>Margins held steady.</w:t></w:r></w:p>"
    "<w:p><w:r><w:t>Outlook unchanged.</w:t></w:r></w:p>"
    "</w:txbxContent>"
)


def alternate_textbox_run(docpr_id: int) -> str:
    """A text box as Word 2010+ saves one: `mc:AlternateContent` holding a
    DrawingML (`wps`) shape in `mc:Choice` and the same story in a VML
    shape in `mc:Fallback`, for readers that predate DrawingML shapes.
    Element order and attributes follow Word's own output: the `_x0000_t202`
    text-box shapetype, `txBox="1"` and the `noProof` run all appear in the
    Cover Pages and Headers building blocks Word for Mac ships. `docpr_id`
    must be unique among the document's drawings."""
    return (
        f'<w:r {nsdecls("w")} '
        'xmlns:mc="http://schemas.openxmlformats.org/markup-compatibility/2006" '
        'xmlns:wp="http://schemas.openxmlformats.org/drawingml/2006/wordprocessingDrawing" '
        'xmlns:wp14="http://schemas.microsoft.com/office/word/2010/wordprocessingDrawing" '
        'xmlns:wps="http://schemas.microsoft.com/office/word/2010/wordprocessingShape" '
        'xmlns:v="urn:schemas-microsoft-com:vml" '
        'xmlns:o="urn:schemas-microsoft-com:office:office" '
        'xmlns:w10="urn:schemas-microsoft-com:office:word">'
        '<w:rPr><w:noProof/></w:rPr>'
        '<mc:AlternateContent><mc:Choice Requires="wps"><w:drawing>'
        '<wp:anchor distT="45720" distB="45720" distL="114300" distR="114300" simplePos="0" '
        'relativeHeight="251659264" behindDoc="0" locked="0" layoutInCell="1" allowOverlap="1">'
        '<wp:simplePos x="0" y="0"/>'
        '<wp:positionH relativeFrom="column"><wp:posOffset>0</wp:posOffset></wp:positionH>'
        '<wp:positionV relativeFrom="paragraph"><wp:posOffset>0</wp:posOffset></wp:positionV>'
        '<wp:extent cx="3048000" cy="1143000"/><wp:effectExtent l="0" t="0" r="12700" b="12700"/>'
        f'<wp:wrapSquare wrapText="bothSides"/><wp:docPr id="{docpr_id}" name="Text Box {docpr_id}"/>'
        '<wp:cNvGraphicFramePr/>'
        '<a:graphic xmlns:a="http://schemas.openxmlformats.org/drawingml/2006/main">'
        '<a:graphicData uri="http://schemas.microsoft.com/office/word/2010/wordprocessingShape">'
        '<wps:wsp><wps:cNvSpPr txBox="1"/><wps:spPr>'
        '<a:xfrm><a:off x="0" y="0"/><a:ext cx="3048000" cy="1143000"/></a:xfrm>'
        '<a:prstGeom prst="rect"><a:avLst/></a:prstGeom>'
        '<a:solidFill><a:srgbClr val="FFFFFF"/></a:solidFill>'
        '<a:ln w="9525"><a:solidFill><a:srgbClr val="000000"/></a:solidFill>'
        '<a:miter lim="800000"/><a:headEnd/><a:tailEnd/></a:ln></wps:spPr>'
        f'<wps:txbx>{ALTERNATE_TEXTBOX_STORY}</wps:txbx>'
        '<wps:bodyPr rot="0" vert="horz" wrap="square" lIns="91440" tIns="45720" rIns="91440" '
        'bIns="45720" anchor="t" anchorCtr="0"><a:noAutofit/></wps:bodyPr>'
        '</wps:wsp></a:graphicData></a:graphic>'
        '<wp14:sizeRelH relativeFrom="margin"><wp14:pctWidth>0</wp14:pctWidth></wp14:sizeRelH>'
        '<wp14:sizeRelV relativeFrom="margin"><wp14:pctHeight>0</wp14:pctHeight></wp14:sizeRelV>'
        '</wp:anchor></w:drawing></mc:Choice>'
        '<mc:Fallback><w:pict>'
        '<v:shapetype id="_x0000_t202" coordsize="21600,21600" o:spt="202" '
        'path="m,l,21600r21600,l21600,xe"><v:stroke joinstyle="miter"/>'
        '<v:path gradientshapeok="t" o:connecttype="rect"/></v:shapetype>'
        '<v:shape id="Text Box 1" o:spid="_x0000_s1026" type="#_x0000_t202" '
        'style="position:absolute;margin-left:0;margin-top:0;width:240pt;height:90pt;'
        'z-index:251659264;visibility:visible;mso-wrap-style:square;'
        'mso-wrap-distance-left:9pt;mso-wrap-distance-top:3.6pt;mso-wrap-distance-right:9pt;'
        'mso-wrap-distance-bottom:3.6pt;mso-position-horizontal:absolute;'
        'mso-position-horizontal-relative:text;mso-position-vertical:absolute;'
        'mso-position-vertical-relative:text;mso-width-relative:margin;'
        'mso-height-relative:margin;v-text-anchor:top">'
        f'<v:textbox>{ALTERNATE_TEXTBOX_STORY}</v:textbox>'
        '<w10:wrap type="square"/></v:shape></w:pict></mc:Fallback>'
        '</mc:AlternateContent></w:r>'
    )


def generate_alternatecontent_textbox_docx() -> None:
    doc = Document()
    doc.core_properties.title = "GlassDocx AlternateContent text box"
    doc.add_paragraph("Before the text box")
    anchor = doc.add_paragraph("Anchor paragraph ")
    anchor._p.append(parse_xml(alternate_textbox_run(1)))
    anchor.add_run("holds the text box.")
    doc.add_paragraph("After the text box")
    save_plain(doc, HERE / "alternatecontent-textbox.docx")


# ---------------------------------------------------------------------------
# Corpus gaps (2026-09-28): one file per structure the authoring and
# inspection slices touch — sections, notes and fields, drawings, lists and
# scripts. Generated with python-docx 1.2.0; Word opening is unverified until
# the native Word round records it.


def save_with_parts(doc: Document, path: Path, parts: list[tuple[str, bytes, str | None, str | None]]) -> None:
    """Save `doc` with extra parts wired in. Each part is (name, bytes,
    content-type override or None, relationship type from the main document
    or None); a part with neither is reached some other way (its own rels).

    The report and review savers above keep their own splice: their
    relationship ids (`rIdGwComments`, `rIdGwFootnotes`) are in bytes Word
    opened on 2026-09-18, and `repair_probes.py` rebuilds them to prove p11
    equals `report.docx`. Numbering them here would rewrite those files."""
    buffer = io.BytesIO()
    doc.save(buffer)
    source = zipfile.ZipFile(io.BytesIO(buffer.getvalue()))
    entries = {name: source.read(name) for name in source.namelist()}
    overrides = "".join(
        f'<Override PartName="/{name}" ContentType="{content_type}"/>'
        for name, _, content_type, _ in parts
        if content_type
    )
    relationships = "".join(
        f'<Relationship Id="rIdGw{index}" Type="{relationship}" '
        f'Target="{posixpath.relpath(name, "word")}"/>'
        for index, (name, _, _, relationship) in enumerate(parts, start=1)
        if relationship
    )
    entries["[Content_Types].xml"] = entries["[Content_Types].xml"].decode().replace(
        "</Types>", overrides + "</Types>"
    ).encode()
    entries["word/_rels/document.xml.rels"] = entries["word/_rels/document.xml.rels"].decode().replace(
        "</Relationships>", relationships + "</Relationships>"
    ).encode()
    for name, data, _, _ in parts:
        entries[name] = data
    write_package(path, entries)


def page_break(doc: Document) -> None:
    doc.add_paragraph().add_run().add_break(WD_BREAK.PAGE)


def generate_sections_docx() -> None:
    """Three sections, each on a different page: Letter portrait (three
    pages, a different first page, and different odd and even pages), A4
    landscape after a next-page break, Legal portrait after a continuous
    break. Only section one declares headers; sections two and three inherit
    them, and section three alone declares a (default) footer, so section
    one's first and even pages have no footer at all."""
    doc = Document()
    doc.core_properties.title = "GlassDocx sections"
    doc.settings.odd_and_even_pages_header_footer = True
    doc.add_paragraph("GlassDocx sections", style="Title")
    doc.add_paragraph("Section one, page one: Letter portrait under the first-page header.")
    page_break(doc)
    doc.add_paragraph("Section one, page two: an even page under the even-page header.")
    page_break(doc)
    doc.add_paragraph("Section one, page three: an odd page under the default header.")
    doc.add_section(WD_SECTION.NEW_PAGE)
    doc.add_paragraph("Section two: A4 landscape after a next-page break, headers inherited.")
    doc.add_section(WD_SECTION.CONTINUOUS)
    doc.add_paragraph("Section three: Legal portrait after a continuous break, with its own footer.")
    doc.add_paragraph("Closing paragraph of the sections corpus.")

    first, second, third = doc.sections
    first.page_width, first.page_height = Twips(12240), Twips(15840)
    first.different_first_page_header_footer = True
    first.header.paragraphs[0].text = "Default header"
    first.first_page_header.paragraphs[0].text = "First-page header"
    first.even_page_header.paragraphs[0].text = "Even-page header"
    second.orientation = WD_ORIENT.LANDSCAPE
    second.page_width, second.page_height = Twips(16838), Twips(11906)
    third.orientation = WD_ORIENT.PORTRAIT
    third.page_width, third.page_height = Twips(12240), Twips(20160)
    third.footer.is_linked_to_previous = False
    third.footer.paragraphs[0].text = "Section three footer"
    save_plain(doc, HERE / "sections.docx")


def complex_field(instruction: str, result: str) -> list[str]:
    """A field in Word's complex form: begin, instruction, separate, the
    cached result, end — one run each."""
    return [
        f'<w:r {nsdecls("w")}><w:fldChar w:fldCharType="begin"/></w:r>',
        f'<w:r {nsdecls("w")}><w:instrText xml:space="preserve">{instruction}</w:instrText></w:r>',
        f'<w:r {nsdecls("w")}><w:fldChar w:fldCharType="separate"/></w:r>',
        f'<w:r {nsdecls("w")}><w:t>{result}</w:t></w:r>',
        f'<w:r {nsdecls("w")}><w:fldChar w:fldCharType="end"/></w:r>',
    ]


def append_xml(paragraph, *fragments: str) -> None:
    for fragment in fragments:
        paragraph._p.append(parse_xml(fragment))


def bookmark(paragraph, bookmark_id: int, name: str) -> None:
    """Wrap everything the paragraph holds so far in a bookmark."""
    runs = paragraph._p.findall(w("r"))
    runs[0].addprevious(parse_xml(f'<w:bookmarkStart {nsdecls("w")} w:id="{bookmark_id}" w:name="{name}"/>'))
    runs[-1].addnext(parse_xml(f'<w:bookmarkEnd {nsdecls("w")} w:id="{bookmark_id}"/>'))


def note_reference(kind: str, note_id: int) -> str:
    style = "FootnoteReference" if kind == "footnote" else "EndnoteReference"
    return (
        f'<w:r {nsdecls("w")}><w:rPr><w:rStyle w:val="{style}"/></w:rPr>'
        f'<w:{kind}Reference w:id="{note_id}"/></w:r>'
    )


def notes_part(kind: str, notes: list[str]) -> bytes:
    """A footnotes or endnotes part: Word's two separators, then one note
    per text, numbered from 1."""
    style = "FootnoteText" if kind == "footnote" else "EndnoteText"
    mark = "FootnoteReference" if kind == "footnote" else "EndnoteReference"
    body = "".join(
        f'<w:{kind} w:id="{number}"><w:p><w:pPr><w:pStyle w:val="{style}"/></w:pPr>'
        f'<w:r><w:rPr><w:rStyle w:val="{mark}"/></w:rPr><w:{kind}Ref/></w:r>'
        f'<w:r><w:t xml:space="preserve"> {text}</w:t></w:r></w:p></w:{kind}>'
        for number, text in enumerate(notes, start=1)
    )
    return (
        f'<?xml version="1.0" encoding="UTF-8" standalone="yes"?>'
        f'<w:{kind}s {nsdecls("w")}>'
        f'<w:{kind} w:type="separator" w:id="-1"><w:p><w:r><w:separator/></w:r></w:p></w:{kind}>'
        f'<w:{kind} w:type="continuationSeparator" w:id="0"><w:p><w:r><w:continuationSeparator/></w:r></w:p></w:{kind}>'
        f'{body}</w:{kind}s>'
    ).encode()


# The custom XML the content control binds to, and its data-store id.
CLIENT_STORE_ID = "{5B2D3C4E-6F70-4A81-9B2C-3D4E5F607182}"
CLIENT_XML = (
    '<?xml version="1.0" encoding="UTF-8" standalone="yes"?>'
    '<client xmlns="urn:example:client"><name>Acme Holdings</name></client>'
).encode()
CLIENT_PROPS_XML = (
    '<?xml version="1.0" encoding="UTF-8" standalone="yes"?>'
    f'<ds:datastoreItem ds:itemID="{CLIENT_STORE_ID}" '
    'xmlns:ds="http://schemas.openxmlformats.org/officeDocument/2006/customXml">'
    '<ds:schemaRefs><ds:schemaRef ds:uri="urn:example:client"/></ds:schemaRefs></ds:datastoreItem>'
).encode()
CLIENT_RELS_XML = (
    '<?xml version="1.0" encoding="UTF-8" standalone="yes"?>'
    '<Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships">'
    f'<Relationship Id="rId1" Type="{REL_BASE}/customXmlProps" Target="itemProps2.xml"/>'
    '</Relationships>'
).encode()


def toc_entry(bookmark_name: str, text: str, *, opens_field: bool) -> str:
    """One TOC 1 paragraph as Word writes it: a hyperlink to the heading's
    _Toc bookmark holding the text, a tab and a PAGEREF field. The first
    entry also opens the TOC field itself."""
    toc = (
        '<w:r><w:fldChar w:fldCharType="begin"/></w:r>'
        '<w:r><w:instrText xml:space="preserve"> TOC \\o "1-3" \\h \\z \\u </w:instrText></w:r>'
        '<w:r><w:fldChar w:fldCharType="separate"/></w:r>'
        if opens_field
        else ""
    )
    return (
        f'<w:p {nsdecls("w")}><w:pPr><w:pStyle w:val="TOC1"/>'
        '<w:tabs><w:tab w:val="right" w:leader="dot" w:pos="8630"/></w:tabs></w:pPr>'
        f'{toc}<w:hyperlink w:anchor="{bookmark_name}" w:history="1">'
        f'<w:r><w:rPr><w:rStyle w:val="Hyperlink"/><w:noProof/></w:rPr><w:t>{text}</w:t></w:r>'
        '<w:r><w:rPr><w:noProof/><w:webHidden/></w:rPr><w:tab/></w:r>'
        '<w:r><w:rPr><w:noProof/><w:webHidden/></w:rPr><w:fldChar w:fldCharType="begin"/></w:r>'
        f'<w:r><w:rPr><w:noProof/><w:webHidden/></w:rPr><w:instrText xml:space="preserve"> PAGEREF {bookmark_name} \\h </w:instrText></w:r>'
        '<w:r><w:rPr><w:noProof/><w:webHidden/></w:rPr><w:fldChar w:fldCharType="separate"/></w:r>'
        '<w:r><w:rPr><w:noProof/><w:webHidden/></w:rPr><w:t>1</w:t></w:r>'
        '<w:r><w:rPr><w:noProof/><w:webHidden/></w:rPr><w:fldChar w:fldCharType="end"/></w:r>'
        '</w:hyperlink></w:p>'
    )


def generate_notes_fields_docx() -> None:
    """Footnotes, an endnote, bookmarks, fields in both forms (DATE,
    DOCPROPERTY Title, REF to a bookmark, SEQ, PAGE and NUMPAGES in the
    footer), a table of contents in a content control, and a plain-text
    content control bound to a custom XML part. Cached field results are
    what Word would show on 2026-09-07 for a one-page document."""
    doc = Document()
    define_reference_styles(doc)
    append_styles(doc, NOTE_AND_TOC_STYLES)
    doc.core_properties.title = "GlassDocx notes and fields"
    title = doc.add_paragraph("GlassDocx notes and fields", style="Title")
    title._p.addnext(parse_xml(
        f'<w:sdt {nsdecls("w")}><w:sdtPr><w:docPartObj><w:docPartGallery w:val="Table of Contents"/>'
        '<w:docPartUnique/></w:docPartObj></w:sdtPr><w:sdtContent>'
        '<w:p><w:pPr><w:pStyle w:val="TOCHeading"/></w:pPr><w:r><w:t>Contents</w:t></w:r></w:p>'
        + toc_entry("_Toc100", "1. Notes", opens_field=True)
        + toc_entry("_Toc101", "2. Fields", opens_field=False)
        + '<w:p><w:r><w:fldChar w:fldCharType="end"/></w:r></w:p>'
        '</w:sdtContent></w:sdt>'
    ))

    bookmark(doc.add_heading("1. Notes", level=1), 100, "_Toc100")
    first = doc.add_paragraph("A claim with a footnote.")
    append_xml(first, note_reference("footnote", 1))
    second = doc.add_paragraph("A second claim with a footnote.")
    append_xml(second, note_reference("footnote", 2))
    third = doc.add_paragraph("A claim with an endnote.")
    append_xml(third, note_reference("endnote", 1))

    bookmark(doc.add_heading("2. Fields", level=1), 101, "_Toc101")
    total = doc.add_paragraph("The audited total is ")
    figure = total.add_run("4,250")
    total.add_run(".")
    figure._r.addprevious(parse_xml(f'<w:bookmarkStart {nsdecls("w")} w:id="102" w:name="total"/>'))
    figure._r.addnext(parse_xml(f'<w:bookmarkEnd {nsdecls("w")} w:id="102"/>'))
    reference = doc.add_paragraph("As stated above, the total is ")
    append_xml(reference, *complex_field(" REF total \\h ", "4,250"))
    reference.add_run(".")
    complex_date = doc.add_paragraph("Complex date field: ")
    append_xml(complex_date, *complex_field(' DATE \\@ "MMMM d, yyyy" ', "September 7, 2026"))
    simple_date = doc.add_paragraph("Simple date field: ")
    append_xml(simple_date, f'<w:fldSimple {nsdecls("w")} w:instr=" DATE \\@ &quot;yyyy-MM-dd&quot; ">'
               '<w:r><w:t>2026-09-07</w:t></w:r></w:fldSimple>')
    complex_title = doc.add_paragraph("Complex title field: ")
    append_xml(complex_title, *complex_field(" DOCPROPERTY Title ", "GlassDocx notes and fields"))
    simple_title = doc.add_paragraph("Simple title field: ")
    append_xml(simple_title, f'<w:fldSimple {nsdecls("w")} w:instr=" DOCPROPERTY Title ">'
               '<w:r><w:t>GlassDocx notes and fields</w:t></w:r></w:fldSimple>')
    caption = doc.add_paragraph("Figure ", style="Caption")
    append_xml(caption, *complex_field(" SEQ Figure \\* ARABIC ", "1"))
    caption.add_run(": a numbered caption")
    client = doc.add_paragraph("Client: ")
    append_xml(client, (
        f'<w:sdt {nsdecls("w")}><w:sdtPr><w:alias w:val="Client name"/><w:tag w:val="client-name"/>'
        '<w:id w:val="1840715293"/>'
        '<w:dataBinding w:prefixMappings="xmlns:ns0=\'urn:example:client\'" '
        f'w:xpath="/ns0:client[1]/ns0:name[1]" w:storeItemID="{CLIENT_STORE_ID}"/>'
        '<w:text/></w:sdtPr><w:sdtContent><w:r><w:t>Acme Holdings</w:t></w:r></w:sdtContent></w:sdt>'
    ))
    doc.add_paragraph("Closing paragraph of the notes and fields corpus.")

    footer = doc.sections[0].footer.paragraphs[0]
    footer.text = "Page "
    append_xml(footer, *complex_field(" PAGE ", "1"))
    footer.add_run(" of ")
    append_xml(footer, *complex_field(" NUMPAGES ", "1"))

    save_with_parts(doc, HERE / "notes-fields.docx", [
        ("word/footnotes.xml", notes_part("footnote", [
            "The first footnote.", "The second footnote."]),
         f"{CT_BASE}.footnotes+xml", f"{REL_BASE}/footnotes"),
        ("word/endnotes.xml", notes_part("endnote", ["The only endnote."]),
         f"{CT_BASE}.endnotes+xml", f"{REL_BASE}/endnotes"),
        ("customXml/item2.xml", CLIENT_XML, None, f"{REL_BASE}/customXml"),
        ("customXml/itemProps2.xml", CLIENT_PROPS_XML,
         "application/vnd.openxmlformats-officedocument.customXmlProperties+xml", None),
        ("customXml/_rels/item2.xml.rels", CLIENT_RELS_XML, None, None),
    ])


A_NS = "http://schemas.openxmlformats.org/drawingml/2006/main"
PIC_NS = "http://schemas.openxmlformats.org/drawingml/2006/picture"
PICTURE_EMU = 457200  # half an inch


def floating_picture_run(rel_id: str, docpr_id: int, description: str,
                         position: str, wrap: str) -> str:
    """A floating picture (`wp:anchor`) as Word writes one; `position` is
    its positionH/positionV pair and `wrap` its wrapping element."""
    return (
        f'<w:r {nsdecls("w", "wp", "r")}><w:drawing>'
        '<wp:anchor distT="0" distB="0" distL="114300" distR="114300" simplePos="0" '
        f'relativeHeight="{251660288 + docpr_id}" behindDoc="0" locked="0" layoutInCell="1" allowOverlap="1">'
        f'<wp:simplePos x="0" y="0"/>{position}'
        f'<wp:extent cx="{PICTURE_EMU}" cy="{PICTURE_EMU}"/><wp:effectExtent l="0" t="0" r="0" b="0"/>'
        f'{wrap}<wp:docPr id="{docpr_id}" name="Picture {docpr_id}" descr="{description}"/>'
        f'<wp:cNvGraphicFramePr><a:graphicFrameLocks xmlns:a="{A_NS}" noChangeAspect="1"/></wp:cNvGraphicFramePr>'
        f'<a:graphic xmlns:a="{A_NS}"><a:graphicData uri="{PIC_NS}">'
        f'<pic:pic xmlns:pic="{PIC_NS}"><pic:nvPicPr><pic:cNvPr id="{docpr_id}" name="picture{docpr_id}.png"/>'
        '<pic:cNvPicPr/></pic:nvPicPr>'
        f'<pic:blipFill><a:blip r:embed="{rel_id}"/><a:stretch><a:fillRect/></a:stretch></pic:blipFill>'
        f'<pic:spPr><a:xfrm><a:off x="0" y="0"/><a:ext cx="{PICTURE_EMU}" cy="{PICTURE_EMU}"/></a:xfrm>'
        '<a:prstGeom prst="rect"><a:avLst/></a:prstGeom></pic:spPr></pic:pic>'
        '</a:graphicData></a:graphic></wp:anchor></w:drawing></w:r>'
    )


def math_run(text: str) -> str:
    return (
        '<m:r><w:rPr><w:rFonts w:ascii="Cambria Math" w:hAnsi="Cambria Math"/></w:rPr>'
        f'<m:t>{text}</m:t></m:r>'
    )


def generate_drawings_docx() -> None:
    """Every drawing shape a body paragraph commonly holds: an inline
    picture alone in its paragraph, a floating picture placed by offset and
    one placed by alignment (each anchored in a text paragraph), the text
    box Word saves twice (`mc:AlternateContent`), an inline OMML equation
    between text and a display equation in its own paragraph. Three
    distinct one-pixel PNGs, so each picture has its own media part."""
    doc = Document()
    doc.core_properties.title = "GlassDocx drawings"
    doc.add_paragraph("GlassDocx drawings", style="Title")
    doc.add_paragraph("An inline picture follows in its own paragraph.")
    doc.add_picture(io.BytesIO(png_1x1(b"\xc0\x30\x30\xff")), width=Inches(0.5))

    offset_id, _ = doc.part.get_or_add_image(io.BytesIO(png_1x1(b"\x30\xc0\x30\xff")))
    offset = doc.add_paragraph("Offset picture: this paragraph anchors a picture placed by offset.")
    offset._p.insert(0, parse_xml(floating_picture_run(
        offset_id, 10, "Green square placed by offset",
        '<wp:positionH relativeFrom="column"><wp:posOffset>1828800</wp:posOffset></wp:positionH>'
        '<wp:positionV relativeFrom="paragraph"><wp:posOffset>228600</wp:posOffset></wp:positionV>',
        '<wp:wrapSquare wrapText="bothSides"/>',
    )))
    # Aligned to the top right of the margin: Word's layout UI offers
    # vertical alignment relative to the margin, but only an absolute
    # position relative to a paragraph, so a paragraph-relative `wp:align`
    # is a pairing Word may repair.
    aligned_id, _ = doc.part.get_or_add_image(io.BytesIO(png_1x1(b"\x30\x30\xc0\xff")))
    aligned = doc.add_paragraph("Aligned picture: this paragraph anchors a picture aligned to the right margin.")
    aligned._p.insert(0, parse_xml(floating_picture_run(
        aligned_id, 11, "Blue square aligned right",
        '<wp:positionH relativeFrom="margin"><wp:align>right</wp:align></wp:positionH>'
        '<wp:positionV relativeFrom="margin"><wp:align>top</wp:align></wp:positionV>',
        '<wp:wrapTopAndBottom/>',
    )))

    boxed = doc.add_paragraph("Text box anchor ")
    boxed._p.append(parse_xml(alternate_textbox_run(12)))
    boxed.add_run("holds a text box saved twice.")

    equation = doc.add_paragraph("Area: ")
    append_xml(equation, (
        f'<m:oMath {nsdecls("m", "w")}>{math_run("A=π")}'
        f'<m:sSup><m:e>{math_run("r")}</m:e><m:sup>{math_run("2")}</m:sup></m:sSup></m:oMath>'
    ))
    equation.add_run(" for a circle.")
    display = doc.add_paragraph()
    append_xml(display, (
        f'<m:oMathPara {nsdecls("m", "w")}><m:oMath>{math_run("x=")}'
        f'<m:f><m:num>{math_run("a+b")}</m:num><m:den>{math_run("2")}</m:den></m:f>'
        '</m:oMath></m:oMathPara>'
    ))
    doc.add_paragraph("Closing paragraph of the drawings corpus.")
    save_plain(doc, HERE / "drawings.docx")


def abstract_numbering(abstract_id: int, kind: str, levels: list[tuple[str, str]]) -> str:
    """An abstractNum whose level `i` numbers in levels[i] = (numFmt, lvlText)."""
    body = "".join(
        f'<w:lvl w:ilvl="{index}"><w:start w:val="1"/><w:numFmt w:val="{number_format}"/>'
        f'<w:lvlText w:val="{text}"/><w:lvlJc w:val="left"/>'
        f'<w:pPr><w:ind w:left="{720 * (index + 1)}" w:hanging="360"/></w:pPr></w:lvl>'
        for index, (number_format, text) in enumerate(levels)
    )
    return (
        f'<w:abstractNum {nsdecls("w")} w:abstractNumId="{abstract_id}">'
        f'<w:multiLevelType w:val="{kind}"/>{body}</w:abstractNum>'
    )


def numbered(doc: Document, text: str, num_id: int, level: int) -> None:
    paragraph = doc.add_paragraph(text, style="List Paragraph")
    paragraph._p.get_or_add_pPr().append(parse_xml(
        f'<w:numPr {nsdecls("w")}><w:ilvl w:val="{level}"/><w:numId w:val="{num_id}"/></w:numPr>'
    ))


def script_paragraph(doc: Document, text: str, run_properties: str, *, bidi: bool = False) -> None:
    paragraph = doc.add_paragraph()
    if bidi:
        paragraph._p.get_or_add_pPr().append(parse_xml(f'<w:bidi {nsdecls("w")}/>'))
    paragraph._p.append(parse_xml(
        f'<w:r {nsdecls("w")}><w:rPr>{run_properties}</w:rPr><w:t>{text}</w:t></w:r>'
    ))


def generate_scripts_lists_docx() -> None:
    """A three-level list (decimal, lowerLetter, lowerRoman) that steps
    down and back up, three single-level lists in the ordinal,
    cardinalText and chicago formats, right-to-left Hebrew and Arabic
    paragraphs (w:bidi, w:rtl runs, bidi language), and Japanese and
    Chinese text with an eastAsia font and language."""
    doc = Document()
    doc.core_properties.title = "GlassDocx scripts and lists"
    numbering = doc.part.numbering_part.element
    definitions = [
        (20, "multilevel", [("decimal", "%1."), ("lowerLetter", "%2)"), ("lowerRoman", "%3.")]),
        (21, "singleLevel", [("ordinal", "%1")]),
        (22, "singleLevel", [("cardinalText", "%1")]),
        (23, "singleLevel", [("chicago", "%1")]),
    ]
    first_num = numbering.find(w("num"))
    for abstract_id, kind, levels in definitions:
        first_num.addprevious(parse_xml(abstract_numbering(abstract_id, kind, levels)))
        numbering.append(parse_xml(
            f'<w:num {nsdecls("w")} w:numId="{abstract_id}"><w:abstractNumId w:val="{abstract_id}"/></w:num>'
        ))

    doc.add_paragraph("GlassDocx scripts and lists", style="Title")
    for text, level in (
        ("Plan the audit", 0),
        ("Collect statements", 1),
        ("Bank statements", 2),
        ("Broker statements", 2),
        ("Reconcile balances", 1),
        ("Report findings", 0),
    ):
        numbered(doc, text, 20, level)
    for num_id, texts in (
        (21, ("Ordinal first", "Ordinal second")),
        (22, ("Cardinal one", "Cardinal two")),
        (23, ("Chicago first", "Chicago second")),
    ):
        for text in texts:
            numbered(doc, text, num_id, 0)

    script_paragraph(doc, "דוח רבעוני לשנת 2026", '<w:rtl/><w:lang w:bidi="he-IL"/>', bidi=True)
    script_paragraph(doc, "التقرير الفصلي لعام 2026", '<w:rtl/><w:lang w:bidi="ar-SA"/>', bidi=True)
    script_paragraph(
        doc, "四半期報告書",
        '<w:rFonts w:eastAsia="ＭＳ 明朝" w:hint="eastAsia"/><w:lang w:eastAsia="ja-JP"/>',
    )
    script_paragraph(
        doc, "季度报告",
        '<w:rFonts w:eastAsia="SimSun" w:hint="eastAsia"/><w:lang w:eastAsia="zh-CN"/>',
    )
    doc.add_paragraph("Closing paragraph of the scripts and lists corpus.")
    save_plain(doc, HERE / "scripts-lists.docx")


NUMBER_FORMATS = ["ordinal", "cardinalText", "ordinalText", "chicago", "decimalEnclosedCircle",
                  "decimalEnclosedParen", "decimalFullWidth", "hex"]
NUMBER_FORMAT_STARTS = [0, 1, 2, 20, 21, 100, 101, 1000]


def generate_numbering_formats_docx() -> None:
    """One single-level list per number format, started (w:startOverride)
    at each of 0, 1, 2, 20, 21, 100, 101 and 1000, one paragraph per start,
    reading "<format> from <start>". Then cardinalText from 21 twice more,
    with the paragraph mark and its run in German (de-DE) and in British
    English (en-GB)."""
    doc = Document()
    doc.core_properties.title = "GlassDocx number formats"
    numbering = doc.part.numbering_part.element
    first_num = numbering.find(w("num"))
    num_id = 100
    starts: list[tuple[str, int, int]] = []
    for offset, number_format in enumerate(NUMBER_FORMATS):
        abstract_id = 30 + offset
        first_num.addprevious(parse_xml(abstract_numbering(abstract_id, "singleLevel", [(number_format, "%1")])))
        for start in NUMBER_FORMAT_STARTS + ([21, 21] if number_format == "cardinalText" else []):
            numbering.append(parse_xml(
                f'<w:num {nsdecls("w")} w:numId="{num_id}"><w:abstractNumId w:val="{abstract_id}"/>'
                f'<w:lvlOverride w:ilvl="0"><w:startOverride w:val="{start}"/></w:lvlOverride></w:num>'
            ))
            starts.append((number_format, start, num_id))
            num_id += 1

    doc.add_paragraph("GlassDocx number formats", style="Title")
    languages = iter(["de-DE", "en-GB"])
    seen: set[tuple[str, int]] = set()
    for number_format, start, list_id in starts:
        if (number_format, start) not in seen:
            seen.add((number_format, start))
            numbered(doc, f"{number_format} from {start}", list_id, 0)
            continue
        language = next(languages)
        paragraph = doc.add_paragraph(style="List Paragraph")
        properties = paragraph._p.get_or_add_pPr()
        properties.append(parse_xml(
            f'<w:numPr {nsdecls("w")}><w:ilvl w:val="0"/><w:numId w:val="{list_id}"/></w:numPr>'
        ))
        properties.append(parse_xml(f'<w:rPr {nsdecls("w")}><w:lang w:val="{language}"/></w:rPr>'))
        paragraph._p.append(parse_xml(
            f'<w:r {nsdecls("w")}><w:rPr><w:lang w:val="{language}"/></w:rPr>'
            f'<w:t>{number_format} from {start}, {language} mark</w:t></w:r>'
        ))
    doc.add_paragraph("Closing paragraph of the number formats corpus.")
    save_plain(doc, HERE / "numbering-formats.docx")


def moved_paragraph(doc: Document, end: str, text: str, first_id: int, name: str, author: str) -> None:
    """One end of a whole-paragraph tracked move in Word's shape: the mark
    carries w:moveFrom or w:moveTo, and every run sits inside the move
    wrapper between the named range markers."""
    paragraph = doc.add_paragraph()
    paragraph._p.get_or_add_pPr().append(parse_xml(
        f'<w:rPr {nsdecls("w")}><w:{end} w:id="{first_id}" {author}/></w:rPr>'
    ))
    append_xml(
        paragraph,
        f'<w:{end}RangeStart {nsdecls("w")} w:id="{first_id + 1}" w:name="{name}" {author}/>',
        f'<w:{end} {nsdecls("w")} w:id="{first_id + 2}" {author}><w:r><w:t>{text}</w:t></w:r></w:{end}>',
        f'<w:{end}RangeEnd {nsdecls("w")} w:id="{first_id + 1}"/>',
    )


def generate_moves_docx() -> None:
    """Whole-paragraph tracked moves, the shape Word writes when a paragraph
    is reordered with Track Changes on: nothing of the paragraph is left
    outside the move. Editor moved the first paragraph down near the end,
    so one end sits at the start of the document; Reviewer moved one down
    past a plain and a blank paragraph, so the two moves' destinations sit
    together. The blank paragraph carries a property, as Word's usually
    do (a bare `<w:p/>` reads as a paragraph too, from contract 29). The last paragraph is
    plain: an untracked rewrite of a moved paragraph fails verification."""
    doc = Document()
    doc.core_properties.title = "GlassDocx moves corpus"
    moved_paragraph(doc, "moveFrom", "Opening line, moved down.", 400, "move400", EDITOR)
    doc.add_paragraph("GlassDocx moves corpus", style="Title")
    moved_paragraph(doc, "moveFrom", "A paragraph moved down.", 410, "move410", REVIEWER)
    doc.add_paragraph("A plain paragraph between the two ends.")
    doc.add_paragraph().paragraph_format.space_after = Pt(0)
    moved_paragraph(doc, "moveTo", "A paragraph moved down.", 420, "move410", REVIEWER)
    moved_paragraph(doc, "moveTo", "Opening line, moved down.", 430, "move400", EDITOR)
    doc.add_paragraph("Closing plain paragraph.")
    save_plain(doc, HERE / "moves.docx")


def generate_letterhead_docx() -> None:
    """A letterhead: the default header is a logo picture alone in its
    paragraph (python-docx's inline picture markup) above the firm's name,
    the shape set_header_footer_image and set_header_footer write back; the
    default footer holds a two-cell table, which neither can, so setting the
    footer refuses and the document lists rich_default_footer."""
    doc = Document()
    doc.core_properties.title = "GlassDocx letterhead"
    doc.add_paragraph("GlassDocx letterhead", style="Title")
    doc.add_paragraph("A letter under a logo header and a table footer.")
    section = doc.sections[0]
    logo = section.header.paragraphs[0]
    logo.add_run().add_picture(io.BytesIO(png_1x1(b"\x1f\x4e\x79\xff")), width=Inches(0.5))
    section.header.add_paragraph("Acme Holdings", style="Header")
    footer = section.footer
    footer.paragraphs[0].text = "Acme Holdings"
    table = footer.add_table(rows=1, cols=2, width=Inches(6))
    table.cell(0, 0).text = "1 Main Street, Springfield"
    table.cell(0, 1).text = "Confidential"
    # Word ends a header or footer with a paragraph, never a table.
    footer.add_paragraph("")
    save_plain(doc, HERE / "letterhead.docx")


def generate_running_header_docx() -> None:
    """One section of three pages under one plain default header and one
    plain default footer, no field in either: every page draws the same
    two parts, so each page's copy can be typed in and saved, and Different
    First Page can be turned on from a document with no first-page part."""
    doc = Document()
    doc.core_properties.title = "GlassDocx running header"
    section = doc.sections[0]
    section.header.paragraphs[0].text = "Running header"
    section.footer.paragraphs[0].text = "Running footer"
    for index, text in enumerate(("Page one body.", "Page two body.", "Page three body.")):
        paragraph = doc.add_paragraph(text)
        if index < 2:
            paragraph.add_run().add_break(WD_BREAK.PAGE)
    save_plain(doc, HERE / "running-header.docx")


def generate_contained_note_marks_docx() -> None:
    """Footnote marks inside a container with text: one opening a tracked
    insertion that also holds the text after it, one opening a hyperlink
    that does, and one closing a tracked insertion, followed by plain text.
    A split right after the first two moves the container, mark included,
    to the second paragraph; after the third the mark stays in the first."""
    doc = Document()
    define_reference_styles(doc)
    doc.core_properties.title = "GlassDocx contained note marks"
    doc.add_paragraph("GlassDocx contained note marks", style="Title")
    change = 'w:author="Editor" w:date="2026-09-30T00:00:00Z"'
    tracked = doc.add_paragraph("Tracked claim.")
    append_xml(tracked, (
        f'<w:ins {nsdecls("w")} w:id="1" {change}>{note_reference("footnote", 1)}'
        '<w:r><w:t xml:space="preserve"> Typed in the same revision.</w:t></w:r></w:ins>'
    ))
    linked = doc.add_paragraph("Linked claim.")
    append_xml(linked, (
        f'<w:hyperlink {nsdecls("w")} w:anchor="sources" w:history="1">{note_reference("footnote", 2)}'
        '<w:r><w:rPr><w:rStyle w:val="Hyperlink"/></w:rPr>'
        '<w:t xml:space="preserve"> See the sources.</w:t></w:r></w:hyperlink>'
    ))
    closing = doc.add_paragraph()
    append_xml(closing, (
        f'<w:ins {nsdecls("w")} w:id="2" {change}><w:r><w:t>Inserted claim.</w:t></w:r>'
        f'{note_reference("footnote", 3)}</w:ins>'
    ))
    closing.add_run(" Plain text after it.")
    bookmark(doc.add_paragraph("Sources."), 10, "sources")
    save_with_parts(doc, HERE / "contained-note-marks.docx", [
        ("word/footnotes.xml", notes_part("footnote", [
            "The tracked note.", "The linked note.", "The closing note."]),
         f"{CT_BASE}.footnotes+xml", f"{REL_BASE}/footnotes"),
    ])


GENERATORS = {
    "report.docx": generate_report_docx,
    "report.docm": generate_report_docm,
    "long.docx": generate_long_docx,
    "review.docx": generate_review_docx,
    "nested-textbox.docx": generate_nested_textbox_docx,
    "alternatecontent-textbox.docx": generate_alternatecontent_textbox_docx,
    "sections.docx": generate_sections_docx,
    "notes-fields.docx": generate_notes_fields_docx,
    "drawings.docx": generate_drawings_docx,
    "scripts-lists.docx": generate_scripts_lists_docx,
    "moves.docx": generate_moves_docx,
    "numbering-formats.docx": generate_numbering_formats_docx,
    "letterhead.docx": generate_letterhead_docx,
    "contained-note-marks.docx": generate_contained_note_marks_docx,
    "running-header.docx": generate_running_header_docx,
}


def main(names: list[str]) -> None:
    unknown = [name for name in names if name not in GENERATORS]
    if unknown:
        raise SystemExit(f"unknown fixture(s) {unknown}; choose from {sorted(GENERATORS)}")
    for name in names or list(GENERATORS):
        GENERATORS[name]()
        print(name, (HERE / name).stat().st_size, "bytes")


if __name__ == "__main__":
    main(sys.argv[1:])
