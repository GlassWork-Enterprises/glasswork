#!/usr/bin/env python3
"""Independent check of added objects: what LibreOffice reads for each slide object.

GlassSlides' insert_text_box and insert_shape write an object with its own box, a
preset outline, a solid fill (or none for a text box), no outline stroke, and text.
This probe asks a second reader, with the same private-profile, scrubbed-environment
headless LibreOffice as libreoffice_geometry_probe.py (which reports the boxes). For
each object on the first slide of each deck that is not a placeholder, it reports,
from an ODP conversion: the name, the preset LibreOffice imported
(`draw:enhanced-geometry` `draw:type`, such as `ooxml-roundRect`), the fill and the
stroke of its graphic style, whether the box grows with its text
(`draw:auto-grow-height`), the vertical text anchor, and its text: each paragraph's
alignment, text and the font sizes of its spans. Standard library only; prints JSON.

    python3 libreoffice_shape_probe.py DECK.pptx [DECK.pptx ...]
"""
from hashlib import sha256
from pathlib import Path
import json
import sys
import tempfile
import xml.etree.ElementTree as ET
from zipfile import ZipFile

from libreoffice_artwork_probe import convert, fill, styles_by_name
from libreoffice_geometry_probe import NS, attr, soffice, version

TEXT = "urn:oasis:names:tc:opendocument:xmlns:text:1.0"


def style_property(styles, family, name, properties, key):
    """A property of the named automatic style, read from its `properties` element."""
    style = styles.get((family, name))
    found = None if style is None else style.find(f"{{{NS['style']}}}{properties}")
    if found is None:
        return None
    prefix, local = key.split(":")
    return attr(found, prefix, local)


def paragraphs(node, styles):
    found = []
    for paragraph in node.iter(f"{{{TEXT}}}p"):
        sizes = sorted({size for span in paragraph.iter(f"{{{TEXT}}}span")
                        if (size := style_property(styles, "text", span.get(f"{{{TEXT}}}style-name"),
                                                   "text-properties", "fo:font-size"))})
        found.append({
            "text": "".join(paragraph.itertext()),
            "align": style_property(styles, "paragraph", paragraph.get(f"{{{TEXT}}}style-name"),
                                    "paragraph-properties", "fo:text-align"),
            "font_sizes": sizes,
        })
    return found


def probe(binary, deck):
    with tempfile.TemporaryDirectory() as work:
        with ZipFile(convert(binary, deck, work, "odp")) as package:
            content = ET.fromstring(package.read("content.xml"))
            style_root = ET.fromstring(package.read("styles.xml"))
    styles = styles_by_name(content, style_root)
    page = next(content.iter(f"{{{NS['draw']}}}page"))
    objects = []
    for node in page:
        if attr(node, "svg", "x") is None or attr(node, "presentation", "class"):
            continue
        style = styles.get(("graphic", attr(node, "draw", "style-name")))
        properties = None if style is None else style.find(f"{{{NS['style']}}}graphic-properties")
        geometry = node.find("draw:enhanced-geometry", NS)
        objects.append({
            "name": attr(node, "draw", "name"),
            "kind": node.tag.split("}")[1],
            "preset": None if geometry is None else attr(geometry, "draw", "type"),
            "fill": fill(properties, {}),
            "stroke": None if properties is None else attr(properties, "draw", "stroke"),
            "auto_grow_height": None if properties is None else attr(properties, "draw", "auto-grow-height"),
            "vertical_align": None if properties is None else attr(properties, "draw", "textarea-vertical-align"),
            "paragraphs": paragraphs(node, styles),
        })
    return {"deck": str(deck), "sha256": sha256(deck.read_bytes()).hexdigest(), "first_slide_objects": objects}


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
