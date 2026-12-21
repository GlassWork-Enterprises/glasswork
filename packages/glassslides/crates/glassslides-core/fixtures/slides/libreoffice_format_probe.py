#!/usr/bin/env python3
"""Independent check of text formatting: what LibreOffice reads for each text span.

GlassSlides' set_text_format writes bold, italic, a solid colour and alignment on
every run and paragraph of one object. This probe asks a second reader, with the
same private-profile, scrubbed-environment headless LibreOffice as
libreoffice_geometry_probe.py. For every object with text on each slide of each
deck (placeholders included), it reports, from an ODP conversion: the object's
name and presentation class, and each paragraph's alignment (`fo:text-align`) and
spans: the text, weight (`fo:font-weight`), style (`fo:font-style`), colour
(`fo:color`) and the hyperlink the span sits in. A span's value comes from its own
automatic style, else its paragraph's; null means neither sets it, so the object's
or the master's style applies. Standard library only; prints JSON.

    python3 libreoffice_format_probe.py DECK.pptx [DECK.pptx ...]
"""
from hashlib import sha256
from pathlib import Path
import json
import sys
import tempfile
import xml.etree.ElementTree as ET
from zipfile import ZipFile

from libreoffice_artwork_probe import convert, styles_by_name
from libreoffice_geometry_probe import NS, attr, soffice, version

TEXT = "urn:oasis:names:tc:opendocument:xmlns:text:1.0"
XLINK = "http://www.w3.org/1999/xlink"
PROPERTIES = {"weight": "font-weight", "style": "font-style", "color": "color"}


def properties(styles, family, name, kind):
    style = styles.get((family, name))
    return None if style is None else style.find(f"{{{NS['style']}}}{kind}-properties")


def value(found, key):
    return None if found is None else found.get(f"{{{NS['fo']}}}{key}")


def spans(paragraph, styles, paragraph_text):
    """(text, properties, href) for each stretch of the paragraph's text."""
    found = []

    def walk(node, own, href):
        if node.text:
            found.append((node.text, own, href))
        for child in node:
            if child.tag == f"{{{TEXT}}}span":
                walk(child, properties(styles, "text", child.get(f"{{{TEXT}}}style-name"), "text"), href)
            elif child.tag == f"{{{TEXT}}}a":
                walk(child, own, child.get(f"{{{XLINK}}}href"))
            elif child.tag == f"{{{TEXT}}}line-break":
                found.append(("\n", own, href))
            else:
                walk(child, own, href)
            if child.tail:
                found.append((child.tail, own, href))

    walk(paragraph, None, None)
    return [{
        "text": text,
        **{name: value(own, key) or value(paragraph_text, key) for name, key in PROPERTIES.items()},
        "href": href,
    } for text, own, href in found if text]


def probe(binary, deck):
    with tempfile.TemporaryDirectory() as work:
        with ZipFile(convert(binary, deck, work, "odp")) as package:
            content = ET.fromstring(package.read("content.xml"))
            style_root = ET.fromstring(package.read("styles.xml"))
    styles = styles_by_name(content, style_root)
    slides = []
    for page in content.iter(f"{{{NS['draw']}}}page"):
        objects = []
        for node in page:
            paragraphs = []
            for paragraph in node.iter(f"{{{TEXT}}}p"):
                name = paragraph.get(f"{{{TEXT}}}style-name")
                paragraphs.append({
                    "align": value(properties(styles, "paragraph", name, "paragraph"), "text-align"),
                    "spans": spans(paragraph, styles, properties(styles, "paragraph", name, "text")),
                })
            if any(paragraph["spans"] for paragraph in paragraphs):
                objects.append({
                    "name": attr(node, "draw", "name"),
                    "class": attr(node, "presentation", "class"),
                    "paragraphs": paragraphs,
                })
        slides.append(objects)
    return {"deck": str(deck), "sha256": sha256(deck.read_bytes()).hexdigest(), "slides": slides}


def main(arguments):
    if not arguments:
        sys.exit(__doc__)
    binary = soffice()
    with tempfile.TemporaryDirectory() as home:
        libreoffice = version(binary, home)
    print(json.dumps({"soffice": binary, "libreoffice": libreoffice,
                      "decks": [probe(binary, Path(argument)) for argument in arguments]}, indent=2))


if __name__ == "__main__":
    main(sys.argv[1:])
