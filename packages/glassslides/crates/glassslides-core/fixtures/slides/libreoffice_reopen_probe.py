#!/usr/bin/env python3
"""Independent reopen check: which slides LibreOffice sees, in which order.

GlassSlides verifies its own slide-structure edits by reopening them with its own
reader. This probe asks a second reader. It converts each deck to ODP with the same
private-profile, scrubbed-environment headless LibreOffice as
libreoffice_geometry_probe.py, then reports every page's title text and speaker
notes in page order. An argument of the form DECK.pptx=Title one|Title two also
states the expected title order, and a further =Note one|Note two the expected
notes, page by page; the probe exits 1 when any stated title or note differs or a
deck does not convert. Standard library only; prints JSON.

    python3 libreoffice_reopen_probe.py DECK.pptx[=TITLE|TITLE...[=NOTE|NOTE...]] [...]
"""
from hashlib import sha256
from pathlib import Path
import json
import subprocess
import sys
import tempfile
import xml.etree.ElementTree as ET
from zipfile import ZipFile

from libreoffice_geometry_probe import NS, attr, convert, soffice, version

TEXT = "urn:oasis:names:tc:opendocument:xmlns:text:1.0"


def frame_text(frame):
    return "\n".join("".join(paragraph.itertext()) for paragraph in frame.iter(f"{{{TEXT}}}p"))


def pages(odp):
    with ZipFile(odp) as package:
        content = ET.fromstring(package.read("content.xml"))
    result = []
    for page in content.iter(f"{{{NS['draw']}}}page"):
        titles = [frame_text(frame) for frame in page.findall("draw:frame", NS)
                  if attr(frame, "presentation", "class") == "title"]
        notes = [frame_text(frame) for frame in page.iterfind("presentation:notes/draw:frame", NS)
                 if attr(frame, "presentation", "class") == "notes"]
        result.append({"title": titles[0] if titles else None, "notes": "\n".join(notes)})
    return result


def main():
    if len(sys.argv) < 2:
        sys.exit("usage: libreoffice_reopen_probe.py DECK.pptx[=TITLE|TITLE...[=NOTE|NOTE...]] [...]")
    binary = soffice()
    report = {"soffice": binary, "decks": []}
    failed = False
    with tempfile.TemporaryDirectory() as work:
        report["version"] = version(binary, work)
        for argument in sys.argv[1:]:
            path, _, expected = argument.partition("=")
            expected, _, expected_notes = expected.partition("=")
            deck = Path(path).resolve()
            result = {"deck": path, "sha256": sha256(deck.read_bytes()).hexdigest()}
            try:
                result["pages"] = pages(convert(binary, deck, work))
            except (subprocess.SubprocessError, OSError, KeyError, ET.ParseError) as error:
                result["error"] = f"{type(error).__name__}: {error}"
                failed = True
            if expected and "pages" in result:
                result["expected_titles"] = expected.split("|")
                result["titles_match"] = [page["title"] for page in result["pages"]] == result["expected_titles"]
                failed = failed or not result["titles_match"]
            if expected_notes and "pages" in result:
                result["expected_notes"] = expected_notes.split("|")
                result["notes_match"] = [page["notes"] for page in result["pages"]] == result["expected_notes"]
                failed = failed or not result["notes_match"]
            report["decks"].append(result)
    report["passed"] = not failed
    print(json.dumps(report, indent=2, ensure_ascii=False))
    sys.exit(1 if failed else 0)


if __name__ == "__main__":
    main()
