#!/usr/bin/env python3
"""Independent comment check: which review comments LibreOffice reads from a deck.

GlassSlides reads each slide's legacy (`p:cmLst`) and modern (`p188:cmLst`)
comments. This probe asks a second reader. It converts each deck to ODP with a
headless LibreOffice on a private profile and a scrubbed environment (so it never
talks to a running LibreOffice) and reports, for every page, each annotation's
author, initials, date and text (paragraphs joined by line feeds).

LibreOffice lists legacy comments flat, in stored order: it does not thread a
reply under the comment its `p15:parentCm` names. It does not import modern
comments at all, so for them this probe can only report that LibreOffice shows
none; nothing here checks GlassSlides' reading of the modern format.

With --compare, each DECK.pptx needs GlassSlides' reading beside it as
DECK.comments.json (written by the core test
`comment_decks_export_for_the_libreoffice_probe`). The report then matches, per
page, every legacy comment and reply GlassSlides reads with LibreOffice's
annotation of the same text, compares author and date (to the second: LibreOffice
drops a zero fraction), lists annotations only LibreOffice reads, and counts the
modern comments LibreOffice leaves out.
Standard library only; prints JSON.

    python3 libreoffice_comment_probe.py [--compare] DECK.pptx [DECK.pptx ...]
"""
from hashlib import sha256
from pathlib import Path
import json
import shutil
import subprocess
import sys
import tempfile
import xml.etree.ElementTree as ET
from zipfile import ZipFile

MAC_SOFFICE = "/Applications/LibreOffice.app/Contents/MacOS/soffice"
TIMEOUT_SECONDS = 180
NS = {
    "draw": "urn:oasis:names:tc:opendocument:xmlns:drawing:1.0",
    "officeooo": "http://openoffice.org/2009/office",
    "dc": "http://purl.org/dc/elements/1.1/",
    "meta": "urn:oasis:names:tc:opendocument:xmlns:meta:1.0",
    "text": "urn:oasis:names:tc:opendocument:xmlns:text:1.0",
}


def soffice():
    found = shutil.which("soffice") or (MAC_SOFFICE if Path(MAC_SOFFICE).exists() else None)
    if found is None:
        sys.exit("libreoffice_comment_probe.py: LibreOffice (soffice) is not installed")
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


def paragraph_text(node):
    """A text:p's text, its line breaks as line feeds."""
    parts = [node.text or ""]
    for child in node:
        parts.append("\n" if child.tag == f"{{{NS['text']}}}line-break" else "".join(child.itertext()))
        parts.append(child.tail or "")
    return "".join(parts)


def annotations(odp):
    with ZipFile(odp) as package:
        content = ET.fromstring(package.read("content.xml"))
    pages = []
    for page in content.iter(f"{{{NS['draw']}}}page"):
        notes = []
        for note in page.iter(f"{{{NS['officeooo']}}}annotation"):
            notes.append({
                "author": note.findtext("dc:creator", default=None, namespaces=NS),
                "initials": note.findtext("meta:creator-initials", default=None, namespaces=NS),
                "date": note.findtext("dc:date", default=None, namespaces=NS),
                "text": "\n".join(paragraph_text(p) for p in note.findall("text:p", NS)),
            })
        pages.append(notes)
    return pages


def to_second(date):
    return None if date is None else date[:19]


def compare(pages, slides):
    """Per page, GlassSlides' legacy comments and replies matched by text."""
    result = []
    for index, slide in enumerate(slides):
        theirs = {note["text"]: note for note in (pages[index] if index < len(pages) else [])}
        legacy, modern = [], 0
        for comment in slide["comments"]:
            if comment["format"] == "modern":
                modern += 1 + len(comment["replies"])
                continue
            legacy.append(comment)
            legacy.extend(comment["replies"])
        entries = []
        for ours in legacy:
            entry = {"id": ours["id"], "text": ours["text"]}
            note = theirs.get(ours["text"])
            if note is None:
                entry["missing_in_libreoffice"] = True
            else:
                differences = []
                for field, mine, other in (("author", ours["author"], note["author"]),
                                           ("created", to_second(ours["created"]), to_second(note["date"]))):
                    if mine != other:
                        differences.append({"field": field, "glassslides": mine, "libreoffice": other})
                entry.update({"fields_compared": 2, "fields_agreeing": 2 - len(differences),
                              "differences": differences})
            entries.append(entry)
        ours = {comment["text"] for comment in legacy}
        extra = [note for note in (pages[index] if index < len(pages) else []) if note["text"] not in ours]
        result.append({"page": index + 1, "libreoffice_annotations": len(theirs),
                       "glassslides_legacy": len(legacy), "glassslides_modern": modern,
                       "comments": entries, "only_in_libreoffice": extra})
    return result


def main():
    arguments = sys.argv[1:]
    comparing = "--compare" in arguments
    decks = [argument for argument in arguments if argument != "--compare"]
    if not decks:
        sys.exit("usage: libreoffice_comment_probe.py [--compare] DECK.pptx [DECK.pptx ...]")
    binary = soffice()
    report = {"soffice": binary, "decks": []}
    with tempfile.TemporaryDirectory() as work:
        report["version"] = version(binary, work)
        for argument in decks:
            deck = Path(argument).resolve()
            pages = annotations(convert(binary, deck, work))
            result = {"deck": argument, "sha256": sha256(deck.read_bytes()).hexdigest(), "pages": pages}
            if comparing:
                slides = json.loads(deck.with_suffix(".comments.json").read_text())
                result["comparison"] = compare(pages, slides)
                matched = [entry for page in result["comparison"] for entry in page["comments"]
                           if "fields_compared" in entry]
                result["summary"] = {
                    "glassslides_legacy": sum(page["glassslides_legacy"] for page in result["comparison"]),
                    "glassslides_modern": sum(page["glassslides_modern"] for page in result["comparison"]),
                    "libreoffice_annotations": sum(len(page) for page in pages),
                    "matched_by_text": len(matched),
                    "missing_in_libreoffice": sum(page["glassslides_legacy"] for page in result["comparison"])
                    - len(matched),
                    "only_in_libreoffice": sum(len(page["only_in_libreoffice"]) for page in result["comparison"]),
                    "fields_compared": sum(entry["fields_compared"] for entry in matched),
                    "fields_agreeing": sum(entry["fields_agreeing"] for entry in matched),
                }
            report["decks"].append(result)
    print(json.dumps(report, indent=2))


if __name__ == "__main__":
    main()
