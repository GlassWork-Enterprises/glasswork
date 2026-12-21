#!/usr/bin/env python3
"""Independent background and artwork check: what LibreOffice draws beneath slides.

GlassSlides resolves each slide's background (the nearest p:bg of the slide, its
layout and its master) and draws layout and master artwork beneath the slide. This
probe asks a second reader, with the same private-profile, scrubbed-environment
headless LibreOffice as libreoffice_geometry_probe.py. For each deck it reports:

- from an ODP conversion, each master page's background fill (solid colour, or a
  gradient's style, angle and colours) and its objects that are not placeholders
  (kind, name, fill, and whether it holds an image), and for each slide its
  master page, whether that master's objects show on it
  (`presentation:background-objects-visible`), and a fill of its own;
- from a PNG conversion of the first slide, the colour at each sample point given
  in slide points, so a raster from GlassSlides can be compared pixel for pixel;
- with --compare, the colour at the same points of GlassSlides' raster of that
  slide, DECK.png beside the deck (artwork_decks_export_for_the_libreoffice_probe
  writes both), and the largest channel difference between the two rasters.

Standard library only; prints JSON.

    python3 libreoffice_artwork_probe.py [--compare] DECK.pptx [--sample X,Y ...] [DECK.pptx ...]
"""
from hashlib import sha256
from pathlib import Path
import json
import struct
import subprocess
import sys
import tempfile
import xml.etree.ElementTree as ET
import zlib
from zipfile import ZipFile

from libreoffice_geometry_probe import NS, TIMEOUT_SECONDS, attr, soffice, version


def convert(binary, deck, work, target):
    profile = Path(work, "profile").as_uri()
    command = [binary, f"-env:UserInstallation={profile}", "--headless", "--nologo", "--nodefault",
               "--norestore", "--nolockcheck", "--convert-to", target, "--outdir", work, str(deck)]
    subprocess.run(command, check=True, capture_output=True, env={"HOME": work, "PATH": "/usr/bin:/bin"},
                   timeout=TIMEOUT_SECONDS)
    return Path(work, f"{deck.stem}.{target}")


def styles_by_name(*roots):
    found = {}
    for root in roots:
        for style in root.iter(f"{{{NS['style']}}}style"):
            found[(attr(style, "style", "family"), attr(style, "style", "name"))] = style
    return found


def gradients(root):
    return {attr(node, "draw", "name"): {
        "style": attr(node, "draw", "style"),
        "angle": attr(node, "draw", "angle"),
        "start": attr(node, "draw", "start-color"),
        "end": attr(node, "draw", "end-color"),
    } for node in root.iter(f"{{{NS['draw']}}}gradient")}


def fill(properties, named_gradients):
    """A drawing-page or graphic style's fill, as LibreOffice resolved it."""
    if properties is None:
        return None
    kind = attr(properties, "draw", "fill")
    if kind is None:
        return None
    if kind == "solid":
        return {"kind": "solid", "color": attr(properties, "draw", "fill-color")}
    if kind == "gradient":
        return {"kind": "gradient", **named_gradients.get(attr(properties, "draw", "fill-gradient-name"), {})}
    if kind == "bitmap":
        return {"kind": "bitmap", "image": attr(properties, "draw", "fill-image-name")}
    return {"kind": kind}


def page_properties(styles, name):
    style = styles.get(("drawing-page", name))
    return None if style is None else style.find(f"{{{NS['style']}}}drawing-page-properties")


def objects(page, styles, named_gradients):
    """A page's objects that are not placeholders."""
    found = []
    for node in page:
        drawing = node.tag.startswith(f"{{{NS['draw']}}}")
        if not drawing or attr(node, "presentation", "class") or attr(node, "presentation", "placeholder"):
            continue
        tag = node.tag.split("}")[1]
        style = styles.get(("graphic", attr(node, "draw", "style-name")))
        properties = None if style is None else style.find(f"{{{NS['style']}}}graphic-properties")
        found.append({
            "kind": tag,
            "name": attr(node, "draw", "name"),
            "fill": fill(properties, named_gradients) if tag != "frame" else None,
            "image": node.find(f"{{{NS['draw']}}}image") is not None,
        })
    return found


def read_png(path):
    """An 8-bit RGB or RGBA, non-interlaced PNG as (width, height, rows of RGB)."""
    data = path.read_bytes()
    position, chunks, header = 8, [], None
    while position < len(data):
        length, kind = struct.unpack(">I4s", data[position:position + 8])
        body = data[position + 8:position + 8 + length]
        if kind == b"IHDR":
            header = struct.unpack(">IIBBBBB", body)
        elif kind == b"IDAT":
            chunks.append(body)
        position += 12 + length
    width, height, depth, colour, _, _, interlace = header
    if depth != 8 or colour not in (2, 6) or interlace:
        sys.exit(f"libreoffice_artwork_probe.py: unsupported PNG (depth {depth}, colour {colour})")
    channels = 3 if colour == 2 else 4
    raw, stride, rows, previous = zlib.decompress(b"".join(chunks)), width * channels, [], bytes(width * channels)
    for row in range(height):
        kind, line = raw[row * (stride + 1)], bytearray(raw[row * (stride + 1) + 1:(row + 1) * (stride + 1)])
        for index in range(stride):
            left = line[index - channels] if index >= channels else 0
            up = previous[index]
            corner = previous[index - channels] if index >= channels else 0
            if kind == 1:
                line[index] = (line[index] + left) & 255
            elif kind == 2:
                line[index] = (line[index] + up) & 255
            elif kind == 3:
                line[index] = (line[index] + (left + up) // 2) & 255
            elif kind == 4:
                guess = left + up - corner
                near = min((abs(guess - left), 0, left), (abs(guess - up), 1, up), (abs(guess - corner), 2, corner))
                line[index] = (line[index] + near[2]) & 255
        rows.append([tuple(line[at:at + 3]) for at in range(0, stride, channels)])
        previous = bytes(line)
    return width, height, rows


def slide_width_points(deck):
    """The deck's slide width (`p:sldSz` `cx`) in points."""
    with ZipFile(deck) as package:
        presentation = ET.fromstring(package.read("ppt/presentation.xml"))
    size = presentation.find("{http://schemas.openxmlformats.org/presentationml/2006/main}sldSz")
    return int(size.get("cx")) / 12700


def sample_png(path, width_points, samples):
    """The colour of the PNG at `path` at each sample point, in slide points."""
    width, height, rows = read_png(path)
    scale = width / width_points
    return {f"{x},{y}": "#%02X%02X%02X" % rows[min(height - 1, int(y * scale))][min(width - 1, int(x * scale))]
            for x, y in samples}


def largest_difference(ours, theirs):
    """The largest channel difference, 0 to 255, between two sample sets."""
    channels = lambda colour: [int(colour[at:at + 2], 16) for at in (1, 3, 5)]
    return max((abs(a - b) for point in ours for a, b in zip(channels(ours[point]), channels(theirs[point]))),
               default=0)


def probe(binary, deck, samples, compare):
    with tempfile.TemporaryDirectory() as work:
        with ZipFile(convert(binary, deck, work, "odp")) as package:
            content = ET.fromstring(package.read("content.xml"))
            style_root = ET.fromstring(package.read("styles.xml"))
        styles = styles_by_name(content, style_root)
        named_gradients = {**gradients(style_root), **gradients(content)}
        masters = {}
        for master in style_root.iter(f"{{{NS['style']}}}master-page"):
            masters[attr(master, "style", "name")] = {
                "background": fill(page_properties(styles, attr(master, "draw", "style-name")), named_gradients),
                "objects": objects(master, styles, named_gradients),
            }
        slides = []
        for page in content.iter(f"{{{NS['draw']}}}page"):
            properties = page_properties(styles, attr(page, "draw", "style-name"))
            slides.append({
                "master": attr(page, "draw", "master-page-name"),
                "master_objects_visible": None if properties is None
                else attr(properties, "presentation", "background-objects-visible"),
                "own_background": fill(properties, named_gradients),
            })
        raster = convert(binary, deck, work, "png")
        width, height, _ = read_png(raster)
        colours = sample_png(raster, slide_width_points(deck), samples)
    used = {slide["master"] for slide in slides}
    result = {"deck": deck.name, "sha256": sha256(deck.read_bytes()).hexdigest(),
              "masters": {name: master for name, master in masters.items() if name in used},
              "slides": slides, "first_slide_png": {"width": width, "height": height, "samples": colours}}
    if compare:
        ours_png = deck.with_suffix(".png")
        if not ours_png.exists():
            sys.exit(f"libreoffice_artwork_probe.py: --compare needs GlassSlides' raster {ours_png}; "
                     "run artwork_decks_export_for_the_libreoffice_probe with GLASSSLIDES_PREVIEW_OUTPUT")
        ours = sample_png(ours_png, slide_width_points(deck), samples)
        result["glassslides_png"] = {"samples": ours, "largest_difference": largest_difference(ours, colours)}
    return result


def main(arguments):
    decks, samples, compare = [], [], False
    iterator = iter(arguments)
    for argument in iterator:
        if argument == "--sample":
            x, y = next(iterator).split(",")
            samples.append((float(x), float(y)))
        elif argument == "--compare":
            compare = True
        else:
            decks.append(Path(argument))
    if not decks:
        sys.exit(__doc__)
    binary = soffice()
    with tempfile.TemporaryDirectory() as home:
        libreoffice = version(binary, home)
    print(json.dumps({"libreoffice": libreoffice,
                      "decks": [probe(binary, deck, samples, compare) for deck in decks]}, indent=2))


if __name__ == "__main__":
    main(sys.argv[1:])
