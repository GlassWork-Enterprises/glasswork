#!/usr/bin/env python3
"""Independent table check: how LibreOffice reads each deck's tables.

GlassSlides reads a graphic frame's `a:tbl` into columns, rows and cells. This probe
asks a second reader. It converts each deck to ODP with a headless LibreOffice on a
private profile and a scrubbed environment (so it never talks to a running
LibreOffice) and reports, for every table: its frame box, column widths and row
heights in points, and each cell's text, spans, whether it is covered by a merge,
fill, vertical alignment, padding, edges, and its runs' font sizes and colours.

With --compare, each DECK.pptx needs GlassSlides' reading beside it as
DECK.tables.json (written by the core test
`table_decks_export_for_the_libreoffice_probe`), and the report adds, per table,
which fields agree and every difference. Fills and edges are compared only where
the cell sets its own: LibreOffice applies built-in table styles, GlassSlides does
not. Standard library only; prints JSON.

    python3 libreoffice_table_probe.py [--compare] DECK.pptx [DECK.pptx ...]
"""
from hashlib import sha256
from pathlib import Path
import json
import shutil
import subprocess
import sys
import tempfile
import xml.etree.ElementTree as ET
from zipfile import ZipFile

MAC_SOFFICE = "/Applications/LibreOffice.app/Contents/MacOS/soffice"
TIMEOUT_SECONDS = 180
TOLERANCE_PT = 0.05
NS = {
    "style": "urn:oasis:names:tc:opendocument:xmlns:style:1.0",
    "draw": "urn:oasis:names:tc:opendocument:xmlns:drawing:1.0",
    "fo": "urn:oasis:names:tc:opendocument:xmlns:xsl-fo-compatible:1.0",
    "svg": "urn:oasis:names:tc:opendocument:xmlns:svg-compatible:1.0",
    "table": "urn:oasis:names:tc:opendocument:xmlns:table:1.0",
    "text": "urn:oasis:names:tc:opendocument:xmlns:text:1.0",
    "loext": "urn:org:documentfoundation:names:experimental:office:xmlns:loext:1.0",
}


def tag(prefix, name):
    return f"{{{NS[prefix]}}}{name}"


def attr(node, prefix, name):
    return None if node is None else node.get(tag(prefix, name))


def points(value):
    """An ODF length in points."""
    for unit, factor in (("cm", 72 / 2.54), ("mm", 72 / 25.4), ("in", 72.0), ("pt", 1.0)):
        if value.endswith(unit):
            return round(float(value[: -len(unit)]) * factor, 3)
    sys.exit(f"libreoffice_table_probe.py: unexpected length {value!r}")


def soffice():
    found = shutil.which("soffice") or (MAC_SOFFICE if Path(MAC_SOFFICE).exists() else None)
    if found is None:
        sys.exit("libreoffice_table_probe.py: LibreOffice (soffice) is not installed")
    return found


def version(binary, home):
    result = subprocess.run([binary, "--version"], capture_output=True, text=True,
                            env={"HOME": home, "PATH": "/usr/bin:/bin"}, timeout=TIMEOUT_SECONDS)
    return result.stdout.strip()


def convert(binary, deck, work):
    profile = Path(work, "profile").as_uri()
    command = [binary, f"-env:UserInstallation={profile}", "--headless", "--nologo", "--nodefault",
               "--norestore", "--nolockcheck", "--convert-to", "odp", "--outdir", work, str(deck)]
    subprocess.run(command, check=True, capture_output=True, env={"HOME": work, "PATH": "/usr/bin:/bin"},
                   timeout=TIMEOUT_SECONDS)
    return Path(work, deck.stem + ".odp")


def edge(value):
    """`0.48pt solid #000000` as [width_pt, style, colour]; `none` as None."""
    if value is None or value == "none":
        return None
    width, style, colour = value.split()
    return [points(width), style, colour.upper()]


def cell_entry(node, styles, fallback_style):
    style = styles.get(attr(node, "table", "style-name") or fallback_style)
    graphic = style.find("loext:graphic-properties", NS) if style is not None else None
    paragraph = style.find("style:paragraph-properties", NS) if style is not None else None
    fill = attr(graphic, "draw", "fill")
    edges = {}
    for side in ("left", "right", "top", "bottom"):
        edges[side] = edge(attr(paragraph, "fo", f"border-{side}") or attr(paragraph, "fo", "border"))
    runs = []
    for span in node.iter(tag("text", "span")):
        properties = styles.get(attr(span, "text", "style-name"))
        properties = properties.find("style:text-properties", NS) if properties is not None else None
        runs.append({"text": "".join(span.itertext()),
                     "font_size_pt": points(attr(properties, "fo", "font-size")) if attr(properties, "fo", "font-size") else None,
                     "color": (attr(properties, "fo", "color") or "").upper() or None})
    return {
        "text": "\n".join("".join(paragraph.itertext()) for paragraph in node.findall("text:p", NS)),
        "covered": node.tag == tag("table", "covered-table-cell"),
        "columns_spanned": int(attr(node, "table", "number-columns-spanned") or 1),
        "rows_spanned": int(attr(node, "table", "number-rows-spanned") or 1),
        "fill": {"kind": fill, "color": (attr(graphic, "draw", "fill-color") or "").upper() or None},
        "vertical_align": attr(graphic, "draw", "textarea-vertical-align"),
        "padding_pt": [points(attr(graphic, "fo", f"padding-{side}")) if attr(graphic, "fo", f"padding-{side}") else None
                       for side in ("left", "top", "right", "bottom")],
        "edges": edges,
        "runs": runs,
    }


def measure(odp):
    with ZipFile(odp) as package:
        content = ET.fromstring(package.read("content.xml"))
    styles = {attr(style, "style", "name"): style for style in content.iter(tag("style", "style"))}
    tables = []
    for page_number, page in enumerate(content.iter(tag("draw", "page")), start=1):
        for frame in page.iter(tag("draw", "frame")):
            table = frame.find("table:table", NS)
            if table is None:
                continue
            columns = []
            for column in table.findall("table:table-column", NS):
                properties = styles[attr(column, "table", "style-name")].find("style:table-column-properties", NS)
                columns += [points(attr(properties, "style", "column-width"))] * int(
                    attr(column, "table", "number-columns-repeated") or 1)
            rows, cells = [], []
            for row in table.findall("table:table-row", NS):
                properties = styles[attr(row, "table", "style-name")].find("style:table-row-properties", NS)
                rows.append(points(attr(properties, "style", "row-height") or attr(properties, "style", "min-row-height")))
                fallback = attr(row, "table", "default-cell-style-name")
                cells.append([cell_entry(node, styles, fallback) for node in row
                              if node.tag in (tag("table", "table-cell"), tag("table", "covered-table-cell"))])
            tables.append({"page": page_number, "name": attr(frame, "draw", "name"),
                           "box_pt": [points(attr(frame, "svg", key)) for key in ("x", "y", "width", "height")],
                           "columns_pt": columns, "rows_pt": rows, "cells": cells})
    return tables


def close(left, right):
    return left is not None and right is not None and abs(left - right) <= TOLERANCE_PT


def compare(libreoffice, glassslides):
    """Which fields agree for one table, and each difference."""
    agree, differences = {}, []

    def check(field, where, same, theirs, ours):
        agree.setdefault(field, [0, 0])
        agree[field][1] += 1
        if same:
            agree[field][0] += 1
        else:
            differences.append({"field": field, "cell": where, "libreoffice": theirs, "glassslides": ours})

    table = glassslides["table"]
    rect = glassslides["rect"]
    ours_box = [rect["x"], rect["y"], rect["width"], rect["height"]]
    check("frame_box", None, all(close(a, b) for a, b in zip(libreoffice["box_pt"], ours_box)),
          libreoffice["box_pt"], ours_box)
    check("columns", None, len(libreoffice["columns_pt"]) == len(table["columns"]) and all(
        close(a, b) for a, b in zip(libreoffice["columns_pt"], table["columns"])), libreoffice["columns_pt"], table["columns"])
    heights = [row["height"] for row in table["rows"]]
    check("row_heights", None, len(libreoffice["rows_pt"]) == len(heights) and all(
        close(a, b) for a, b in zip(libreoffice["rows_pt"], heights)), libreoffice["rows_pt"], heights)
    for r, (theirs_row, our_row) in enumerate(zip(libreoffice["cells"], table["rows"])):
        for c, (theirs, ours) in enumerate(zip(theirs_row, our_row["cells"])):
            where = [r, c]
            check("merged", where, theirs["covered"] == ours["merged"], theirs["covered"], ours["merged"])
            if ours["merged"]:
                continue
            our_text = "\n".join("".join(run["text"] for run in paragraph["runs"]) for paragraph in ours["paragraphs"])
            check("text", where, theirs["text"] == our_text, theirs["text"], our_text)
            check("spans", where, [theirs["columns_spanned"], theirs["rows_spanned"]] == [ours["grid_span"], ours["row_span"]],
                  [theirs["columns_spanned"], theirs["rows_spanned"]], [ours["grid_span"], ours["row_span"]])
            body = ours["text_body"]
            our_padding = [body["left_inset"], body["top_inset"], body["right_inset"], body["bottom_inset"]]
            check("padding", where, all(close(a, b) for a, b in zip(theirs["padding_pt"], our_padding)),
                  theirs["padding_pt"], our_padding)
            anchor = {"top": "top", "middle": "middle", "bottom": "bottom"}[body["anchor"]]
            check("vertical_align", where, theirs["vertical_align"] == anchor, theirs["vertical_align"], anchor)
            our_sizes = [run["size"] for paragraph in ours["paragraphs"] for run in paragraph["runs"] if run["text"]]
            their_sizes = [run["font_size_pt"] for run in theirs["runs"] if run["text"]]
            check("font_sizes", where, len(our_sizes) == len(their_sizes) and all(
                close(a, b) for a, b in zip(their_sizes, our_sizes)), their_sizes, our_sizes)
            if ours["fill"] is not None:
                their_fill = theirs["fill"]["color"] if theirs["fill"]["kind"] == "solid" else theirs["fill"]["kind"]
                check("own_fill", where, their_fill == ours["fill"].upper(), their_fill, ours["fill"])
            for side, border in ours["borders"].items():
                if border["kind"] == "solid":
                    their_edge = theirs["edges"][side]
                    check("own_solid_edge_colour", [r, c, side], their_edge is not None and their_edge[2] == border["color"].upper(),
                          their_edge, [border["width"], "solid", border["color"]])
    return {"agree": {field: f"{counts[0]}/{counts[1]}" for field, counts in agree.items()},
            "differences": differences}


def main():
    arguments = sys.argv[1:]
    comparing = "--compare" in arguments
    decks = [argument for argument in arguments if argument != "--compare"]
    if not decks:
        sys.exit("usage: libreoffice_table_probe.py [--compare] DECK.pptx [DECK.pptx ...]")
    binary = soffice()
    report = {"soffice": binary, "decks": []}
    with tempfile.TemporaryDirectory() as work:
        report["version"] = version(binary, work)
        for argument in decks:
            deck = Path(argument).resolve()
            result = {"deck": argument, "sha256": sha256(deck.read_bytes()).hexdigest(),
                      "tables": measure(convert(binary, deck, work))}
            if comparing:
                ours = json.loads(deck.with_suffix(".tables.json").read_text())
                result["comparison"] = []
                for table in ours:
                    theirs = [candidate for candidate in result["tables"]
                              if candidate["page"] == table["slide"] and candidate["name"] == table["name"]]
                    if len(theirs) != 1:
                        sys.exit(f"libreoffice_table_probe.py: {argument} has no single LibreOffice table "
                                 f"{table['name']!r} on page {table['slide']}")
                    result["comparison"].append({"page": table["slide"], "name": table["name"],
                                                 **compare(theirs[0], table)})
            report["decks"].append(result)
    print(json.dumps(report, indent=2))


if __name__ == "__main__":
    main()
