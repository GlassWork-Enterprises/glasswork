#!/usr/bin/env python3
"""Independent check of added pictures and stacking order: what LibreOffice reads.

GlassSlides' insert_image adds a `p:pic` wired through an image relationship to a new
`ppt/media/imageN` part, with the description in `descr`; set_z_order moves an object
within its slide's shape tree. This probe asks a second reader, with the same
private-profile, scrubbed-environment headless LibreOffice as
libreoffice_geometry_probe.py (which reports the boxes). From an ODP conversion it
lists every slide's objects in the order LibreOffice stacks them (back first): the
name, the element, and for a picture frame the SHA-256 of the image bytes LibreOffice
kept and the description (`svg:desc`) and title (`svg:title`) it imported. It also
lists the SHA-256 of each `ppt/media/` part of the source deck, read from the zip
directly, so the two can be compared. Standard library only; prints JSON.

    python3 libreoffice_picture_probe.py DECK.pptx [DECK.pptx ...]
"""
from hashlib import sha256
from pathlib import Path
import json
import sys
import tempfile
import xml.etree.ElementTree as ET
from zipfile import ZipFile

from libreoffice_artwork_probe import convert
from libreoffice_geometry_probe import NS, attr, soffice, version

XLINK = "http://www.w3.org/1999/xlink"


def text_of(node, prefix, local):
    found = node.find(f"{prefix}:{local}", NS)
    return None if found is None else "".join(found.itertext())


def page_objects(page, package):
    objects = []
    for node in page:
        if attr(node, "svg", "x") is None and node.tag != f"{{{NS['draw']}}}g":
            continue
        entry = {"name": attr(node, "draw", "name"), "element": node.tag.split("}")[1],
                 "class": attr(node, "presentation", "class")}
        image = node.find("draw:image", NS)
        if image is not None:
            href = image.get(f"{{{XLINK}}}href")
            entry["image_href"] = href
            entry["image_sha256"] = (sha256(package.read(href)).hexdigest()
                                     if href in package.namelist() else None)
            entry["title"] = text_of(node, "svg", "title")
            entry["description"] = text_of(node, "svg", "desc")
        objects.append(entry)
    return objects


def probe(binary, deck):
    with ZipFile(deck) as source:
        media = {name: sha256(source.read(name)).hexdigest()
                 for name in source.namelist() if name.startswith("ppt/media/")}
    with tempfile.TemporaryDirectory() as work:
        with ZipFile(convert(binary, deck, work, "odp")) as package:
            content = ET.fromstring(package.read("content.xml"))
            slides = [page_objects(page, package) for page in content.iter(f"{{{NS['draw']}}}page")]
    return {"deck": str(deck), "sha256": sha256(deck.read_bytes()).hexdigest(),
            "source_media_sha256": media, "slides": slides}


def main(arguments):
    if not arguments:
        sys.exit(__doc__)
    binary = soffice()
    with tempfile.TemporaryDirectory() as home:
        libreoffice = version(binary, home)
    print(json.dumps({"soffice": binary, "libreoffice": libreoffice,
                      "decks": [probe(binary, Path(argument).resolve()) for argument in arguments]},
                     indent=2))


if __name__ == "__main__":
    main(sys.argv[1:])
