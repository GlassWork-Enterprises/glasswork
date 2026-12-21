#!/usr/bin/env python3
"""Independent text-layout check: where LibreOffice breaks each text box's lines.

GlassSlides lays preview text out itself, in bundled faces that share Calibri's,
Cambria's, Arial's, Times New Roman's and Courier New's advance widths. LibreOffice
substitutes the same metric-compatible faces (Carlito, Caladea, Liberation) for
those typefaces, so its line breaks are a second reader's answer to the same
question. This probe exports each deck's slides to SVG with the same private-profile,
scrubbed-environment headless LibreOffice as libreoffice_geometry_probe.py, then
reports every text shape's lines on the first slide: the text, the left edge and
baseline, and the advance width LibreOffice measured (`textLength`), in points.
Each shape also lists its paragraphs' marks in order: a bullet character's left
edge and baseline (LibreOffice draws it as a glyph outline, so its width is not
reported), or an automatic number's text, left edge, baseline and width. A line's
left edge is where its text starts, after any mark. Standard library only; prints
JSON.

    python3 libreoffice_text_probe.py DECK.pptx [DECK.pptx ...]
"""
from hashlib import sha256
from pathlib import Path
import json
import subprocess
import sys
import tempfile
import xml.etree.ElementTree as ET

from libreoffice_geometry_probe import TIMEOUT_SECONDS, soffice, version

SVG = "{http://www.w3.org/2000/svg}"
# LibreOffice writes SVG coordinates in hundredths of a millimetre.
POINTS_PER_UNIT = 72 / 2540


def export_svg(binary, deck, work):
    profile = Path(work, "profile").as_uri()
    command = [binary, f"-env:UserInstallation={profile}", "--headless", "--nologo", "--nodefault",
               "--norestore", "--nolockcheck", "--convert-to", "svg", "--outdir", work, str(deck)]
    subprocess.run(command, check=True, capture_output=True, env={"HOME": work, "PATH": "/usr/bin:/bin"},
                   timeout=TIMEOUT_SECONDS)
    return Path(work, deck.stem + ".svg")


def points(value):
    return round(float(value) * POINTS_PER_UNIT, 3)


def mark(position, numbering):
    """A list item's first text position, which holds its bullet or number."""
    x, y = points(position.get("x")), points(position.get("y"))
    if numbering == "bullet-style":
        return {"kind": "bullet", "x": x, "baseline": y}
    portions = [portion for portion in position.findall(f"{SVG}tspan") if portion.get("textLength")]
    return {"kind": "number", "text": "".join(portion.text or "" for portion in portions), "x": x,
            "baseline": y, "width": points(sum(float(portion.get("textLength")) for portion in portions))}


def shape_lines(text):
    """Portions on the same baseline form one line, ordered left to right. The
    portions inside one text position follow each other from its x. A list item's
    first text position is its mark, reported apart from the lines."""
    lines = {}
    marks = []
    for item in text.iter(f"{SVG}tspan"):
        numbering = item.get("{http://xml.openoffice.org/svg/export}numbering-type")
        if item.get("class") == "ListItem" and numbering in ("bullet-style", "number-style"):
            first = item.find(f"{SVG}tspan")
            if first is not None and first.get("class") == "TextPosition":
                marks.append(mark(first, numbering))
                first.set("class", "Mark")
    for position in text.iter(f"{SVG}tspan"):
        if position.get("class") != "TextPosition":
            continue
        x = float(position.get("x"))
        for portion in position.findall(f"{SVG}tspan"):
            if portion.get("textLength") is None:
                continue
            length = float(portion.get("textLength"))
            lines.setdefault(position.get("y"), []).append(
                (x, length, portion.text or "", portion.get("font-family"), portion.get("font-size")))
            x += length
    result = []
    for y, portions in sorted(lines.items(), key=lambda item: float(item[0])):
        portions.sort()
        left = portions[0][0]
        right = max(x + length for x, length, *_ in portions)
        result.append({
            "text": "".join(text for _, _, text, *_ in portions),
            "x": points(left),
            "baseline": points(y),
            "width": points(right - left),
            "fonts": sorted({f"{family} {size}" for *_, family, size in portions}),
        })
    return result, marks


def first_slide_text(svg):
    root = ET.parse(svg).getroot()
    slide = next(node for node in root.iter(f"{SVG}g") if node.get("class") == "Slide"
                 and node.get("id") != "dummy-slide")
    shapes = []
    for group in slide.iter(f"{SVG}g"):
        box = group.find(f"{SVG}rect")
        text = group.find(f"{SVG}text")
        if box is None or text is None or box.get("class") != "BoundingBox":
            continue
        lines, marks = shape_lines(text)
        shapes.append({
            "box": [points(box.get(key)) for key in ("x", "y", "width", "height")],
            "lines": lines,
            "marks": marks,
        })
    return shapes


def main():
    if len(sys.argv) < 2:
        sys.exit("usage: libreoffice_text_probe.py DECK.pptx [...]")
    binary = soffice()
    report = {"soffice": binary, "decks": []}
    with tempfile.TemporaryDirectory() as work:
        report["version"] = version(binary, work)
        for path in sys.argv[1:]:
            deck = Path(path).resolve()
            report["decks"].append({
                "deck": path,
                "sha256": sha256(deck.read_bytes()).hexdigest(),
                "shapes": first_slide_text(export_svg(binary, deck, work)),
            })
    print(json.dumps(report, indent=1, ensure_ascii=False))


if __name__ == "__main__":
    main()
