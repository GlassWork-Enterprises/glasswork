#!/usr/bin/env python3
"""Independent group check: where LibreOffice places each group's members.

GlassSlides places a group's members on the slide through the group's transform
(child space, flips, rotation). This probe asks a second reader. It converts each
deck to ODP with a headless LibreOffice on a private profile and a scrubbed
environment (so it never talks to a running LibreOffice) and reports, for every
group on the first page, each member's centre, size and clockwise rotation in
points and degrees, and, for a custom shape, whether it is mirrored. A member
group's own members are listed in its place, in order.

LibreOffice turns a shape mirrored one way by the angle of the mirrored shape,
where DrawingML turns the shape and then mirrors it: DrawingML's `rot="20°"` with
`flipH` is ODF's `rotate` by -20° with `mirror-horizontal`. The probe reports
rotations in DrawingML's terms, so they compare with `rot` directly.

With --compare, each DECK.pptx needs GlassSlides' placement beside it as
DECK.groups.json (written by the core test
`group_decks_export_for_the_libreoffice_probe`), and the report adds, per member,
every field that differs. Members are matched by name. Standard library only;
prints JSON.

    python3 libreoffice_group_probe.py [--compare] DECK.pptx [DECK.pptx ...]
"""
from hashlib import sha256
from pathlib import Path
import json
import math
import re
import shutil
import subprocess
import sys
import tempfile
import xml.etree.ElementTree as ET
from zipfile import ZipFile

MAC_SOFFICE = "/Applications/LibreOffice.app/Contents/MacOS/soffice"
TIMEOUT_SECONDS = 180
# LibreOffice writes lengths in thousandths of a centimetre (0.03 pt).
TOLERANCE_PT = 0.06
TOLERANCE_DEGREES = 0.01
NS = {
    "draw": "urn:oasis:names:tc:opendocument:xmlns:drawing:1.0",
    "svg": "urn:oasis:names:tc:opendocument:xmlns:svg-compatible:1.0",
}


def tag(prefix, name):
    return f"{{{NS[prefix]}}}{name}"


def attr(node, prefix, name):
    return node.get(tag(prefix, name))


def points(value):
    """An ODF length in points."""
    for unit, factor in (("cm", 72 / 2.54), ("mm", 72 / 25.4), ("in", 72.0), ("pt", 1.0)):
        if value.endswith(unit):
            return float(value[: -len(unit)]) * factor
    sys.exit(f"libreoffice_group_probe.py: unexpected length {value!r}")


def soffice():
    found = shutil.which("soffice") or (MAC_SOFFICE if Path(MAC_SOFFICE).exists() else None)
    if found is None:
        sys.exit("libreoffice_group_probe.py: LibreOffice (soffice) is not installed")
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


def placement(node):
    """A member's centre, size and clockwise rotation from its ODF box.

    An unrotated object carries svg:x and svg:y; a rotated one carries
    draw:transform="rotate (a) translate (x y)", which turns its box about its
    top-left corner by a radians counter-clockwise, then moves that corner.
    """
    width, height = points(attr(node, "svg", "width")), points(attr(node, "svg", "height"))
    transform = attr(node, "draw", "transform")
    if transform is None:
        x, y, angle = points(attr(node, "svg", "x")), points(attr(node, "svg", "y")), 0.0
        centre = (x + width / 2, y + height / 2)
    else:
        match = re.fullmatch(r"\s*rotate \(([-0-9.e]+)\) translate \(([-0-9.a-z]+) ([-0-9.a-z]+)\)\s*",
                             transform)
        if match is None:
            sys.exit(f"libreoffice_group_probe.py: unexpected transform {transform!r}")
        angle = float(match.group(1))
        x, y = points(match.group(2)), points(match.group(3))
        sin, cos = math.sin(angle), math.cos(angle)
        half_width, half_height = width / 2, height / 2
        centre = (x + half_width * cos + half_height * sin, y - half_width * sin + half_height * cos)
    clockwise = math.degrees(-angle)
    entry = {"centre": [round(value, 3) for value in centre], "size": [round(width, 3), round(height, 3)]}
    geometry = node.find("draw:enhanced-geometry", NS)
    if geometry is not None:
        entry["mirror"] = [attr(geometry, "draw", f"mirror-{axis}") == "true"
                           for axis in ("horizontal", "vertical")]
        # One mirror reverses the turn; two are a half turn, which commutes.
        if entry["mirror"][0] != entry["mirror"][1]:
            clockwise = -clockwise
    entry["rotation"] = round(clockwise % 360, 3)
    return entry


def leaves(group, out):
    for member in group:
        if member.tag == tag("draw", "g"):
            leaves(member, out)
        elif attr(member, "svg", "width") is not None:
            out.append({"name": attr(member, "draw", "name"), **placement(member)})
    return out


def measure(odp):
    with ZipFile(odp) as package:
        content = ET.fromstring(package.read("content.xml"))
    page = next(content.iter(tag("draw", "page")))
    return [{"name": attr(group, "draw", "name"), "members": leaves(group, [])}
            for group in page if group.tag == tag("draw", "g")]


def compare(theirs, ours):
    """Fields of one member that differ, GlassSlides' against LibreOffice's."""
    rect = ours["rect"]
    mine = {"centre": [rect["x"] + rect["width"] / 2, rect["y"] + rect["height"] / 2],
            "size": [rect["width"], rect["height"]], "rotation": rect["rotation"] % 360,
            "mirror": [ours["flip_h"], ours["flip_v"]]}
    differences = []
    for field in ("centre", "size"):
        if any(abs(a - b) > TOLERANCE_PT for a, b in zip(theirs[field], mine[field])):
            differences.append({"field": field, "libreoffice": theirs[field],
                                "glassslides": [round(value, 3) for value in mine[field]]})
    turn = abs(theirs["rotation"] - mine["rotation"]) % 360
    if min(turn, 360 - turn) > TOLERANCE_DEGREES:
        differences.append({"field": "rotation", "libreoffice": theirs["rotation"],
                            "glassslides": round(mine["rotation"], 3)})
    if "mirror" in theirs and theirs["mirror"] != mine["mirror"]:
        differences.append({"field": "mirror", "libreoffice": theirs["mirror"], "glassslides": mine["mirror"]})
    fields = 3 + ("mirror" in theirs)
    return {"fields_compared": fields, "fields_agreeing": fields - len(differences), "differences": differences}


def main():
    arguments = sys.argv[1:]
    comparing = "--compare" in arguments
    decks = [argument for argument in arguments if argument != "--compare"]
    if not decks:
        sys.exit("usage: libreoffice_group_probe.py [--compare] DECK.pptx [DECK.pptx ...]")
    binary = soffice()
    report = {"soffice": binary, "decks": []}
    with tempfile.TemporaryDirectory() as work:
        report["version"] = version(binary, work)
        for argument in decks:
            deck = Path(argument).resolve()
            result = {"deck": argument, "sha256": sha256(deck.read_bytes()).hexdigest(),
                      "groups": measure(convert(binary, deck, work))}
            if comparing:
                ours = json.loads(deck.with_suffix(".groups.json").read_text())
                theirs = {member["name"]: member for group in result["groups"] for member in group["members"]}
                result["comparison"] = []
                for group in ours:
                    for member in group["members"]:
                        entry = {"group": group["name"], "member": member["name"]}
                        if member["name"] not in theirs:
                            entry["missing_in_libreoffice"] = True
                        else:
                            entry.update(compare(theirs[member["name"]], member))
                        result["comparison"].append(entry)
                compared = [entry for entry in result["comparison"] if "fields_compared" in entry]
                result["summary"] = {
                    "members": len(result["comparison"]),
                    "missing_in_libreoffice": len(result["comparison"]) - len(compared),
                    "fields_compared": sum(entry["fields_compared"] for entry in compared),
                    "fields_agreeing": sum(entry["fields_agreeing"] for entry in compared),
                }
            report["decks"].append(result)
    print(json.dumps(report, indent=2))


if __name__ == "__main__":
    main()
