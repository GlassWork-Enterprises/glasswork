#!/usr/bin/env python3
"""Independent check of decks holding GlassSlides assertions: does a second reader
accept them, and does its save keep them?

GlassSlides stores a deck's assertions in the presentation's tags part
(p:presentation/p:custDataLst/p:tags naming ppt/tags/tagN.xml, whose p:tag
GLASSSLIDES_ASSERTIONS_V1 holds the list) and verifies them with its own reader.
This probe asks LibreOffice, headless on a private profile and a scrubbed
environment (so it never talks to a running LibreOffice), two questions per deck:

1. Reopen: converting the deck to ODP succeeds and LibreOffice reads the same slide
   titles, in order, that GlassSlides read (DECK.assertions.json, written beside
   DECK.pptx by the core test `assertion_decks_export_for_the_libreoffice_probe`).
2. Save: converting the deck back to PPTX (LibreOffice's "Impress MS PowerPoint
   2007 XML" filter, a third-party save), whether the saved package still holds
   the GLASSSLIDES_ASSERTIONS_V1 tag, a presentation customer data list, and any
   other tag (such as an add-in's ADDIN_STATE) the source held.

Exits 1 only when a reopen fails or its titles differ; what the save keeps is a
measurement, reported either way. Standard library only; prints JSON.

    python3 libreoffice_assertion_probe.py DECK.pptx [DECK.pptx ...]
"""
from hashlib import sha256
from pathlib import Path
import json
import re
import subprocess
import sys
import tempfile
import xml.etree.ElementTree as ET
from zipfile import ZipFile

sys.path.insert(0, str(Path(__file__).resolve().parent))
from libreoffice_geometry_probe import TIMEOUT_SECONDS, convert, soffice, version  # noqa: E402
from libreoffice_reopen_probe import pages  # noqa: E402

TAG = "GLASSSLIDES_ASSERTIONS_V1"


def save_as_pptx(binary, deck, work):
    """LibreOffice's own PPTX save of the deck, on the same private profile."""
    profile = Path(work, "profile").as_uri()
    out = Path(work, "saved")
    out.mkdir(exist_ok=True)
    command = [binary, f"-env:UserInstallation={profile}", "--headless", "--nologo", "--nodefault",
               "--norestore", "--nolockcheck", "--convert-to", "pptx:Impress MS PowerPoint 2007 XML",
               "--outdir", str(out), str(deck)]
    subprocess.run(command, check=True, capture_output=True, env={"HOME": work, "PATH": "/usr/bin:/bin"},
                   timeout=TIMEOUT_SECONDS)
    return out / (deck.stem + ".pptx")


def tags_in(package_path):
    """Every p:tag name in every part of the package, and whether the presentation
    part holds a customer data list."""
    names = set()
    with ZipFile(package_path) as package:
        for name in package.namelist():
            if name.endswith(".xml"):
                names.update(re.findall(rb'<p:tag[^>]*\sname="([^"]+)"', package.read(name)))
        presentation = package.read("ppt/presentation.xml")
    return sorted(name.decode() for name in names), b"custDataLst" in presentation


def main():
    if len(sys.argv) < 2:
        sys.exit("usage: libreoffice_assertion_probe.py DECK.pptx [DECK.pptx ...]")
    binary = soffice()
    report = {"soffice": binary, "decks": []}
    failed = False
    with tempfile.TemporaryDirectory() as work:
        report["version"] = version(binary, work)
        for argument in sys.argv[1:]:
            deck = Path(argument).resolve()
            expected = json.loads(deck.with_suffix(".assertions.json").read_text())
            source_tags, source_list = tags_in(deck)
            result = {"deck": argument, "sha256": sha256(deck.read_bytes()).hexdigest(),
                      "source_tags": source_tags, "source_customer_data": source_list,
                      "glassslides_titles": expected["titles"],
                      "glassslides_assertions": [item["id"] for item in expected["assertions"]]}
            try:
                titles = [page["title"] for page in pages(convert(binary, deck, work))]
                result["libreoffice_titles"] = titles
                result["reopen_titles_agree"] = titles == expected["titles"]
                failed = failed or not result["reopen_titles_agree"]
            except (subprocess.SubprocessError, OSError, KeyError, ET.ParseError) as error:
                result["reopen_error"] = f"{type(error).__name__}: {error}"
                failed = True
            try:
                saved_tags, saved_list = tags_in(save_as_pptx(binary, deck, work))
                result["saved_tags"] = saved_tags
                result["saved_customer_data"] = saved_list
                result["assertions_tag_after_save"] = TAG in saved_tags
            except (subprocess.SubprocessError, OSError, KeyError) as error:
                result["save_error"] = f"{type(error).__name__}: {error}"
            report["decks"].append(result)
    report["reopen_passed"] = not failed
    print(json.dumps(report, indent=2, ensure_ascii=False))
    sys.exit(1 if failed else 0)


if __name__ == "__main__":
    main()
