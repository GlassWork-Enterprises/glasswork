#!/usr/bin/env python3
"""Independent geometry check: where LibreOffice puts each deck's placeholders.

GlassSlides' own lock (`creation_template_master_and_layout_placeholders_lie_inside_the_slide`)
reads the OOXML directly. This probe asks a second reader. It converts each deck to
ODP with a headless LibreOffice on a private profile and a scrubbed environment (so
it never talks to a running LibreOffice), then reports the page size, the lowest
master-page frame edge per layout, the notes-page slide thumbnail, and each slide
object's box in points (unrotated objects only), so inherited placeholder boxes can
be compared with GlassSlides' `rect`. A custom shape also reports whether it is
mirrored `[horizontally, vertically]`, and a group lists its members' boxes on the
page, so moved flipped shapes and moved groups can be checked too.
Standard library only; prints JSON.

    python3 libreoffice_geometry_probe.py DECK.pptx [DECK.pptx ...]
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
NS = {
    "style": "urn:oasis:names:tc:opendocument:xmlns:style:1.0",
    "draw": "urn:oasis:names:tc:opendocument:xmlns:drawing:1.0",
    "fo": "urn:oasis:names:tc:opendocument:xmlns:xsl-fo-compatible:1.0",
    "svg": "urn:oasis:names:tc:opendocument:xmlns:svg-compatible:1.0",
    "presentation": "urn:oasis:names:tc:opendocument:xmlns:presentation:1.0",
}


def attr(node, prefix, name):
    return node.get(f"{{{NS[prefix]}}}{name}")


def cm(value):
    if not value.endswith("cm"):
        sys.exit(f"libreoffice_geometry_probe.py: unexpected length unit {value!r}")
    return float(value[:-2])


def points(value):
    return round(cm(value) * 72 / 2.54, 3)


def soffice():
    found = shutil.which("soffice") or (MAC_SOFFICE if Path(MAC_SOFFICE).exists() else None)
    if found is None:
        sys.exit("libreoffice_geometry_probe.py: LibreOffice (soffice) is not installed")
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


def slide_object(node):
    """One page object: a group lists its members; others report their box."""
    if node.tag == f"{{{NS['draw']}}}g":
        return {"name": attr(node, "draw", "name"),
                "members": [slide_object(member) for member in node
                            if attr(member, "svg", "x") is not None or member.tag == node.tag]}
    entry = {"name": attr(node, "draw", "name"), "class": attr(node, "presentation", "class"),
             "box_pt": [points(attr(node, "svg", key)) for key in ("x", "y", "width", "height")]}
    geometry = node.find("draw:enhanced-geometry", NS)
    if geometry is not None:
        entry["mirror"] = [attr(geometry, "draw", f"mirror-{axis}") == "true"
                           for axis in ("horizontal", "vertical")]
    return entry


def measure(odp):
    with ZipFile(odp) as package:
        styles = ET.fromstring(package.read("styles.xml"))
        content = ET.fromstring(package.read("content.xml"))
    layouts = {}
    for layout in styles.iter(f"{{{NS['style']}}}page-layout"):
        properties = layout.find("style:page-layout-properties", NS)
        if properties is not None and attr(properties, "fo", "page-height"):
            layouts[attr(layout, "style", "name")] = (cm(attr(properties, "fo", "page-width")),
                                                      cm(attr(properties, "fo", "page-height")))
    masters = []
    for master in styles.iter(f"{{{NS['style']}}}master-page"):
        width, height = layouts[attr(master, "style", "page-layout-name")]
        frames = master.findall("draw:frame", NS)
        bottom = max(cm(attr(frame, "svg", "y")) + cm(attr(frame, "svg", "height")) for frame in frames)
        masters.append({"layout": attr(master, "style", "display-name") or attr(master, "style", "name"),
                        "page_cm": [width, height], "lowest_frame_edge_cm": round(bottom, 3),
                        "inside_page": bottom <= height})
    thumbnails = [[cm(attr(node, "svg", "width")), cm(attr(node, "svg", "height"))]
                  for node in content.iter(f"{{{NS['draw']}}}page-thumbnail")]
    slides = [[slide_object(node) for node in page
               if attr(node, "svg", "x") is not None or node.tag == f"{{{NS['draw']}}}g"]
              for page in content.iter(f"{{{NS['draw']}}}page")]
    return {"masters": masters,
            "notes_slide_thumbnail_cm": thumbnails,
            "notes_slide_thumbnail_aspect": [round(w / h, 4) for w, h in thumbnails],
            "slide_objects": slides}


def main():
    if len(sys.argv) < 2:
        sys.exit("usage: libreoffice_geometry_probe.py DECK.pptx [DECK.pptx ...]")
    binary = soffice()
    report = {"soffice": binary, "decks": []}
    with tempfile.TemporaryDirectory() as work:
        report["version"] = version(binary, work)
        for argument in sys.argv[1:]:
            deck = Path(argument).resolve()
            result = measure(convert(binary, deck, work))
            result["deck"] = argument
            result["sha256"] = sha256(deck.read_bytes()).hexdigest()
            result["all_masters_inside_page"] = all(master["inside_page"] for master in result["masters"])
            report["decks"].append(result)
    print(json.dumps(report, indent=2))


if __name__ == "__main__":
    main()
