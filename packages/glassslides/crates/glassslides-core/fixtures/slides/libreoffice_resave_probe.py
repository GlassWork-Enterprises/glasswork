#!/usr/bin/env python3
"""Do GlassSlides anchors survive a third-party save?

A GlassSlides anchor names a slide part and an object's `cNvPr` id. This probe has
LibreOffice, headless on a private profile and a scrubbed environment (so it never
talks to a running LibreOffice), save each deck as PPTX (its "Impress MS PowerPoint
2007 XML" filter), then reads both packages directly and reports, per slide in
presentation order: the slide part, the `p:sldId` id, and each top-level object's
element, `cNvPr` id and name. It also lists the source parts the save holds under
no part of the same name: dropped, or renamed (LibreOffice renumbers media).
`--keep DIR` copies each saved deck into DIR as `<stem>.libreoffice.pptx`.

Exits 1 only when a save fails or changes the slide count; which anchors survive is
a measurement, reported either way. Standard library only; prints JSON.

    python3 libreoffice_resave_probe.py [--keep DIR] DECK [DECK ...]
"""
from hashlib import sha256
from pathlib import Path
import json
import posixpath
import shutil
import sys
import tempfile
import xml.etree.ElementTree as ET
from zipfile import ZipFile

sys.path.insert(0, str(Path(__file__).resolve().parent))
from libreoffice_assertion_probe import save_as_pptx  # noqa: E402
from libreoffice_geometry_probe import soffice, version  # noqa: E402

P = "{http://schemas.openxmlformats.org/presentationml/2006/main}"
R = "{http://schemas.openxmlformats.org/officeDocument/2006/relationships}"
GROUP_PROPERTIES = {"nvGrpSpPr", "grpSpPr", "extLst"}


def local(tag):
    return tag.rsplit("}", 1)[-1]


def slides(path):
    """Each slide in presentation order: part, sldId id, and its top-level objects."""
    with ZipFile(path) as package:
        presentation = ET.fromstring(package.read("ppt/presentation.xml"))
        relationships = ET.fromstring(package.read("ppt/_rels/presentation.xml.rels"))
        targets = {rel.get("Id"): rel.get("Target") for rel in relationships}
        result = []
        for slide_id in presentation.find(P + "sldIdLst"):
            target = targets[slide_id.get(R + "id")]
            part = target.lstrip("/") if target.startswith("/") else posixpath.normpath(
                posixpath.join("ppt", target))
            tree = ET.fromstring(package.read(part)).find(P + "cSld").find(P + "spTree")
            objects = []
            for child in tree:
                if local(child.tag) in GROUP_PROPERTIES:
                    continue
                properties = child.find(".//" + P + "cNvPr")
                objects.append([local(child.tag),
                                None if properties is None else properties.get("id"),
                                None if properties is None else properties.get("name")])
            result.append({"part": part, "slide_id": slide_id.get("id"), "objects": objects})
        return result, set(package.namelist())


def main():
    arguments = sys.argv[1:]
    keep = None
    if arguments[:1] == ["--keep"]:
        keep, arguments = Path(arguments[1]), arguments[2:]
    if not arguments:
        sys.exit("usage: libreoffice_resave_probe.py [--keep DIR] DECK [DECK ...]")
    binary = soffice()
    report = {"soffice": binary, "decks": []}
    failed = False
    with tempfile.TemporaryDirectory() as work:
        report["version"] = version(binary, work)
        for argument in arguments:
            deck = Path(argument).resolve()
            source, source_parts = slides(deck)
            result = {"deck": deck.name, "sha256": sha256(deck.read_bytes()).hexdigest()}
            try:
                saved_path = save_as_pptx(binary, deck, work)
                saved, saved_parts = slides(saved_path)
            except Exception as error:  # a save that fails is the finding
                result["saved"] = False
                result["error"] = f"{type(error).__name__}: {error}"
                failed = True
                report["decks"].append(result)
                continue
            result["saved"] = True
            if keep is not None:
                shutil.copyfile(saved_path, keep / f"{deck.stem}.libreoffice.pptx")
            pairs = list(zip(source, saved))
            result["slide_count"] = [len(source), len(saved)]
            result["slide_parts_kept"] = all(a["part"] == b["part"] for a, b in pairs)
            result["slide_ids_kept"] = all(a["slide_id"] == b["slide_id"] for a, b in pairs)
            result["object_ids_kept"] = all(
                [o[1] for o in a["objects"]] == [o[1] for o in b["objects"]] for a, b in pairs)
            result["object_names_kept"] = all(
                [o[2] for o in a["objects"]] == [o[2] for o in b["objects"]] for a, b in pairs)
            result["source_parts_absent"] = sorted(source_parts - saved_parts)
            # Large decks list only their first three slides.
            result["slides"] = [{"source": a, "saved": b} for a, b in pairs[:3]]
            if len(source) != len(saved):
                failed = True
            report["decks"].append(result)
    print(json.dumps(report, indent=2, ensure_ascii=False))
    sys.exit(1 if failed else 0)


if __name__ == "__main__":
    main()
