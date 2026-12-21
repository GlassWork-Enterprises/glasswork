#!/usr/bin/env python3
"""Give generate.py's creation template a real 16:9 master. Standard library only.

generate.py sets a 16:9 slide size (10 x 5.625 in) on python-pptx's default
template, but python-pptx keeps that template's 4:3 master and layouts
(10 x 7.5 in). Their placeholders then sit below the slide: the master body
ends near 482 pt on a 405 pt slide, and the date, footer and slide-number
placeholders start near 500 pt. Any slide that inherits them lands off-slide.

This script rescales every slide-master and slide-layout transform from the
4:3 design size to the declared slide size, marks the slide size as
`screen16x9`, gives the notes master's slide image the slide's aspect ratio,
and updates docProps/app.xml's presentation format. It also moves the
template slide's title into the master's title box: generate.py sized it
0.7 in tall, but the title inherits 44 pt from the master's titleStyle, and
44 pt text needs the master's 67.5 pt box. Every other part keeps its bytes.
It refuses any input that is not generate.py's raw 4:3-master template, and it
checks its own output before writing.

Run from this directory after generate.py (which needs python-pptx):

    python3 normalize_template.py template.pptx ../../assets/template.pptx
    rm template.pptx
    cp ../../assets/template.pptx ../../../../../../apps/desktop/src-tauri/fixtures/slides/template.pptx

The ZIP keeps the input's entry order and per-entry compression, with a fixed
timestamp, so output bytes are reproducible for a given zlib.
"""
from fractions import Fraction
from pathlib import Path
import re
import sys
import xml.etree.ElementTree as ET
from zipfile import ZipFile, ZipInfo

# python-pptx's default template was designed for PowerPoint's 4:3 on-screen
# show, 10 x 7.5 in.
DESIGN_SIZE = (9144000, 6858000)
# generate.py declares PowerPoint's 16:9 on-screen show, 10 x 5.625 in.
SLIDE_SIZE = (9144000, 5143500)
RAW_SLIDE_SIZE = '<p:sldSz cx="9144000" cy="5143500" type="screen4x3"/>'
FIXED_SLIDE_SIZE = '<p:sldSz cx="9144000" cy="5143500" type="screen16x9"/>'
RAW_FORMAT = "<PresentationFormat>On-screen Show (4:3)</PresentationFormat>"
FIXED_FORMAT = "<PresentationFormat>On-screen Show (16:9)</PresentationFormat>"
NOTES_MASTER = "ppt/notesMasters/notesMaster1.xml"
SLIDE_MASTER = "ppt/slideMasters/slideMaster1.xml"
SLIDE = "ppt/slides/slide1.xml"
# generate.py's title box: 0.5 in from the left, 0.3 in down, 9 x 0.7 in.
RAW_SLIDE_TITLE = '<a:off x="457200" y="274320"/><a:ext cx="8229600" cy="640080"/>'
FIXED_DATE = (2026, 1, 1, 0, 0, 0)
UNIX = 3

NS = {
    "a": "http://schemas.openxmlformats.org/drawingml/2006/main",
    "p": "http://schemas.openxmlformats.org/presentationml/2006/main",
}
POINT = re.compile(r'(<a:(?:off|chOff) x=")(-?\d+)(" y=")(-?\d+)(")')
EXTENT = re.compile(r'(<a:(?:ext|chExt) cx=")(\d+)(" cy=")(\d+)(")')


def fail(message):
    sys.exit(f"normalize_template.py: {message}")


def scaled(value, factor):
    """Round half up; the template's coordinates are non-negative."""
    return int(Fraction(value) * factor + Fraction(1, 2))


def is_master_or_layout(name):
    return re.fullmatch(r"ppt/slide(?:Masters/slideMaster|Layouts/slideLayout)\d+\.xml", name)


def rescale_transforms(xml, factor_x, factor_y):
    xml = POINT.sub(
        lambda m: f"{m[1]}{scaled(int(m[2]), factor_x)}{m[3]}{scaled(int(m[4]), factor_y)}{m[5]}", xml
    )
    return EXTENT.sub(
        lambda m: f"{m[1]}{scaled(int(m[2]), factor_x)}{m[3]}{scaled(int(m[4]), factor_y)}{m[5]}", xml
    )


def fit_notes_slide_image(xml, notes_width):
    """Keep the slide image's top and height; widen it to the slide's aspect ratio, centred."""
    placeholder = re.search(r'<p:sp>(?:(?!</p:sp>).)*?<p:ph type="sldImg"(?:(?!</p:sp>).)*</p:sp>', xml, re.S)
    if placeholder is None:
        fail(f"{NOTES_MASTER} has no slide image placeholder")
    shape = placeholder[0]
    offset = POINT.search(shape)
    extent = EXTENT.search(shape)
    if offset is None or extent is None:
        fail(f"{NOTES_MASTER} slide image has no transform")
    height = int(extent[4])
    width = scaled(height, Fraction(SLIDE_SIZE[0], SLIDE_SIZE[1]))
    left = (notes_width - width) // 2
    if left < 0:
        fail(f"{NOTES_MASTER} is too narrow for a {width} EMU slide image")
    fixed = shape.replace(offset[0], f"{offset[1]}{left}{offset[3]}{offset[4]}{offset[5]}", 1)
    fixed = fixed.replace(extent[0], f"{extent[1]}{width}{extent[3]}{height}{extent[5]}", 1)
    return xml.replace(shape, fixed, 1)


def title_box(xml, name):
    """The title placeholder's transform, as its <a:off/><a:ext/> markup."""
    placeholder = re.search(r'<p:sp>(?:(?!</p:sp>).)*?<p:ph type="title"(?:(?!</p:sp>).)*</p:sp>', xml, re.S)
    if placeholder is None:
        fail(f"{name} has no title placeholder")
    offset = POINT.search(placeholder[0])
    extent = EXTENT.search(placeholder[0])
    if offset is None or extent is None:
        fail(f"{name} title has no transform")
    return offset[0] + "/>" + extent[0] + "/>"


def fit_slide_title(slide, master):
    """Give the template slide's title the (already rescaled) master title box."""
    if slide.count(RAW_SLIDE_TITLE) != 1:
        fail(f"expected generate.py's title box {RAW_SLIDE_TITLE} once in {SLIDE}")
    return slide.replace(RAW_SLIDE_TITLE, title_box(master, SLIDE_MASTER), 1)


def normalize(parts):
    presentation = parts["ppt/presentation.xml"].decode("utf-8")
    if RAW_SLIDE_SIZE not in presentation:
        fail(f"expected generate.py's raw slide size {RAW_SLIDE_SIZE}; is the input already normalized?")
    notes_size = re.search(r'<p:notesSz cx="(\d+)" cy="(\d+)"/>', presentation)
    if notes_size is None:
        fail("presentation.xml has no notes size")
    factor_x = Fraction(SLIDE_SIZE[0], DESIGN_SIZE[0])
    factor_y = Fraction(SLIDE_SIZE[1], DESIGN_SIZE[1])
    changed = {"ppt/presentation.xml": presentation.replace(RAW_SLIDE_SIZE, FIXED_SLIDE_SIZE, 1)}
    for name, data in parts.items():
        if is_master_or_layout(name):
            changed[name] = rescale_transforms(data.decode("utf-8"), factor_x, factor_y)
    changed[NOTES_MASTER] = fit_notes_slide_image(parts[NOTES_MASTER].decode("utf-8"), int(notes_size[1]))
    changed[SLIDE] = fit_slide_title(parts[SLIDE].decode("utf-8"), changed[SLIDE_MASTER])
    app = parts["docProps/app.xml"].decode("utf-8")
    if RAW_FORMAT not in app:
        fail(f"docProps/app.xml does not declare {RAW_FORMAT}")
    changed["docProps/app.xml"] = app.replace(RAW_FORMAT, FIXED_FORMAT, 1)
    return {name: text.encode("utf-8") for name, text in changed.items()}


def placeholder_rects(xml):
    root = ET.fromstring(xml)
    for shape in root.iter(f"{{{NS['p']}}}sp"):
        placeholder = shape.find("p:nvSpPr/p:nvPr/p:ph", NS)
        transform = shape.find("p:spPr/a:xfrm", NS)
        if placeholder is None or transform is None:
            continue  # a layout placeholder without a transform inherits the master's
        offset, extent = transform.find("a:off", NS), transform.find("a:ext", NS)
        rect = [int(offset.get("x")), int(offset.get("y")), int(extent.get("cx")), int(extent.get("cy"))]
        yield shape.find("p:nvSpPr/p:cNvPr", NS).get("name"), placeholder.get("type"), rect


def check(parts):
    width, height = SLIDE_SIZE
    for name, data in parts.items():
        if not is_master_or_layout(name):
            continue
        for shape, _, (x, y, cx, cy) in placeholder_rects(data):
            if x < 0 or y < 0 or x + cx > width or y + cy > height:
                fail(f"{name} '{shape}' still leaves the {width}x{height} slide: {(x, y, cx, cy)}")
    for _, kind, (x, y, cx, cy) in placeholder_rects(parts[NOTES_MASTER]):
        if kind == "sldImg" and cx * height != cy * width:
            fail(f"{NOTES_MASTER} slide image is {cx}x{cy}, not the slide's aspect ratio")
    titles = [
        [rect for _, kind, rect in placeholder_rects(parts[name]) if kind == "title"]
        for name in (SLIDE, SLIDE_MASTER)
    ]
    if len(titles[0]) != 1 or titles[0] != titles[1]:
        fail(f"{SLIDE} title {titles[0]} is not the master title box {titles[1]}")


def main():
    if len(sys.argv) != 3:
        fail("usage: normalize_template.py SOURCE.pptx OUTPUT.pptx")
    source, output = Path(sys.argv[1]), Path(sys.argv[2])
    with ZipFile(source) as package:
        entries = package.infolist()
        parts = {entry.filename: package.read(entry.filename) for entry in entries}
    parts.update(normalize(parts))
    check(parts)
    output.parent.mkdir(parents=True, exist_ok=True)
    with ZipFile(output, "w") as package:
        for original in entries:
            entry = ZipInfo(original.filename, FIXED_DATE)
            entry.compress_type = original.compress_type
            entry.create_system = UNIX
            entry.external_attr = original.external_attr
            package.writestr(entry, parts[original.filename])
    print(f"Wrote {output}: 16:9 master, layouts, notes slide image and slide title box")


if __name__ == "__main__":
    main()
