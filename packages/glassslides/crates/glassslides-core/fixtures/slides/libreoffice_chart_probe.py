#!/usr/bin/env python3
"""Independent chart check: how LibreOffice places and draws GlassSlides' charts.

GlassSlides draws a chart as a group of shapes (bars, custom-outline lines and pie
wedges, labels) and previews it itself. This probe asks a second reader. For each
deck it runs a headless LibreOffice on a private profile and a scrubbed environment
(so it never talks to a running LibreOffice) twice: once converting to ODP, to read
where LibreOffice places every member of each group on the first page (the group
probe's reading, `libreoffice_group_probe.py`), and once to PNG, LibreOffice's own
render of the first slide.

It needs GlassSlides' reading beside each DECK.pptx, written by the core test
`chart_decks_export_for_the_libreoffice_probe`: DECK.charts.json (each member's
name, box, fill and a sample point inside each bar, legend key and wedge) and
DECK.png (GlassSlides' render of slide 1). It reports, per member, which placement
fields agree with LibreOffice's (centre, size, turn, within the group probe's
tolerances), and, per sample point, the colour LibreOffice and GlassSlides each
draw there against the member's fill. Standard library only; prints JSON.

    python3 libreoffice_chart_probe.py DECK.pptx [DECK.pptx ...]
"""
from hashlib import sha256
from pathlib import Path
import json
import subprocess
import sys
import tempfile
import zlib
from zipfile import ZipFile

sys.path.insert(0, str(Path(__file__).resolve().parent))
from libreoffice_group_probe import TIMEOUT_SECONDS, compare, convert, measure, soffice, version  # noqa: E402

# Channel difference (0-255) within which two pixels count as the same colour:
# both renderers anti-alias edges, but a sample point sits well inside its shape.
COLOUR_TOLERANCE = 6


def render_png(binary, deck, work):
    """LibreOffice's PNG of the deck's first slide, on the same private profile."""
    profile = Path(work, "profile").as_uri()
    out = Path(work, "png")
    out.mkdir(exist_ok=True)
    command = [binary, f"-env:UserInstallation={profile}", "--headless", "--nologo", "--nodefault",
               "--norestore", "--nolockcheck", "--convert-to", "png", "--outdir", str(out), str(deck)]
    subprocess.run(command, check=True, capture_output=True, env={"HOME": work, "PATH": "/usr/bin:/bin"},
                   timeout=TIMEOUT_SECONDS)
    return out / (deck.stem + ".png")


def read_png(path):
    """(width, height, rows of (r, g, b) tuples) of an 8-bit RGB or RGBA PNG."""
    data = Path(path).read_bytes()
    if data[:8] != b"\x89PNG\r\n\x1a\n":
        sys.exit(f"libreoffice_chart_probe.py: {path} is not a PNG")
    at, idat, header = 8, b"", None
    while at < len(data):
        length = int.from_bytes(data[at:at + 4], "big")
        kind, body = data[at + 4:at + 8], data[at + 8:at + 8 + length]
        if kind == b"IHDR":
            header = body
        elif kind == b"IDAT":
            idat += body
        at += 12 + length
    width, height = int.from_bytes(header[0:4], "big"), int.from_bytes(header[4:8], "big")
    depth, colour, interlace = header[8], header[9], header[12]
    if depth != 8 or colour not in (2, 6) or interlace:
        sys.exit(f"libreoffice_chart_probe.py: {path} is not an 8-bit, non-interlaced RGB(A) PNG")
    step = 3 if colour == 2 else 4
    raw, stride = zlib.decompress(idat), width * step
    rows, previous, offset = [], bytearray(stride), 0
    for _ in range(height):
        kind, line = raw[offset], bytearray(raw[offset + 1:offset + 1 + stride])
        offset += 1 + stride
        for index in range(stride):
            left = line[index - step] if index >= step else 0
            up = previous[index]
            corner = previous[index - step] if index >= step else 0
            if kind == 1:
                line[index] = (line[index] + left) & 0xFF
            elif kind == 2:
                line[index] = (line[index] + up) & 0xFF
            elif kind == 3:
                line[index] = (line[index] + (left + up) // 2) & 0xFF
            elif kind == 4:
                guess = left + up - corner
                near = min((abs(guess - left), left), (abs(guess - up), up), (abs(guess - corner), corner),
                           key=lambda pair: pair[0])
                line[index] = (line[index] + near[1]) & 0xFF
        rows.append([tuple(line[x:x + 3]) for x in range(0, stride, step)])
        previous = line
    return width, height, rows


def pixel(image, slide_width, point):
    """The colour `image` draws at `point`, in slide points, as #RRGGBB."""
    width, height, rows = image
    scale = width / slide_width
    x = min(width - 1, max(0, int(point[0] * scale)))
    y = min(height - 1, max(0, int(point[1] * scale)))
    return "#{:02X}{:02X}{:02X}".format(*rows[y][x])


def same(first, second):
    return all(abs(int(first[at:at + 2], 16) - int(second[at:at + 2], 16)) <= COLOUR_TOLERANCE for at in (1, 3, 5))


def slide_width(deck):
    """The deck's slide width in points."""
    with ZipFile(deck) as package:
        presentation = package.read("ppt/presentation.xml").decode()
    size = presentation.split("<p:sldSz", 1)[1]
    return int(size.split('cx="', 1)[1].split('"', 1)[0]) / 12700


def kind_of(name):
    """How the report groups a member: filled shapes, lines, labels and rules."""
    if name.startswith(("Bar ", "Wedge ", "Legend key")):
        return "filled"
    if name.startswith("Line "):
        return "line"
    if name in ("Axis line",) or name.startswith("Gridline"):
        return "rule"
    return "label"


def main():
    decks = sys.argv[1:]
    if not decks:
        sys.exit("usage: libreoffice_chart_probe.py DECK.pptx [DECK.pptx ...]")
    binary = soffice()
    report = {"soffice": binary, "decks": []}
    with tempfile.TemporaryDirectory() as work:
        report["version"] = version(binary, work)
        for argument in decks:
            deck = Path(argument).resolve()
            ours = json.loads(deck.with_suffix(".charts.json").read_text())
            groups = measure(convert(binary, deck, work))
            libreoffice = pixels = None
            libreoffice = read_png(render_png(binary, deck, work))
            pixels = read_png(deck.with_suffix(".png"))
            width = slide_width(deck)
            result = {"deck": argument, "sha256": sha256(deck.read_bytes()).hexdigest(),
                      "libreoffice_png": list(libreoffice[:2]), "glassslides_png": list(pixels[:2]),
                      "charts": []}
            for chart in ours:
                theirs = next((group for group in groups if group["name"] == chart["name"]), None)
                entry = {"chart": chart["name"], "members": len(chart["members"])}
                if theirs is None:
                    entry["missing_in_libreoffice"] = True
                    result["charts"].append(entry)
                    continue
                placed = {member["name"]: member for member in theirs["members"]}
                entry["libreoffice_members"] = len(theirs["members"])
                placement, colours = {}, []
                for member in chart["members"]:
                    kind = kind_of(member["name"])
                    tally = placement.setdefault(kind, {"members": 0, "missing": 0, "fields_compared": 0,
                                                        "fields_agreeing": 0, "differences": []})
                    tally["members"] += 1
                    if member["name"] not in placed:
                        tally["missing"] += 1
                        continue
                    ours_member = {"rect": member["rect"], "flip_h": False, "flip_v": False}
                    compared = compare(placed[member["name"]], ours_member)
                    tally["fields_compared"] += compared["fields_compared"]
                    tally["fields_agreeing"] += compared["fields_agreeing"]
                    tally["differences"] += [{"member": member["name"], **difference}
                                             for difference in compared["differences"]]
                    if member.get("sample") and member.get("fill"):
                        drawn_by_libreoffice = pixel(libreoffice, width, member["sample"])
                        drawn_by_glassslides = pixel(pixels, width, member["sample"])
                        colours.append({
                            "member": member["name"], "fill": member["fill"],
                            "libreoffice": drawn_by_libreoffice, "glassslides": drawn_by_glassslides,
                            "agree": same(drawn_by_libreoffice, member["fill"]) and same(drawn_by_glassslides, member["fill"]),
                        })
                entry["placement"] = placement
                entry["colours"] = {"samples": len(colours), "agreeing": sum(sample["agree"] for sample in colours),
                                    "disagreeing": [sample for sample in colours if not sample["agree"]]}
                result["charts"].append(entry)
            report["decks"].append(result)
    print(json.dumps(report, indent=2))


if __name__ == "__main__":
    main()
