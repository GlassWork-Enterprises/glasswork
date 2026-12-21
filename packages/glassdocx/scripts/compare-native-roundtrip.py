#!/usr/bin/env python3
"""Diff the semantic facts of a GlassDocx fixture and the copy Word saved.

Word rewrites a package when it saves: run boundaries, rsids, styles.xml and
settings change, so byte or XML equality says nothing. This script compares
facts a reader sees instead, read through `glassdocx inspect` (the core) and,
for page geometry and macros, straight from the package:

  paragraphs      part, style, alignment, layout (indents, spacing, line
                  spacing, keep and page-break settings), list label and
                  level, text,
                  paragraph-mark change, and the text split into spans of
                  equal formatting
                  (bold, italic, underline, strike, font, size, colour,
                  highlight, vertical alignment, link target, run change)
  tracked_changes the kinds of mark each change holds, and its authors
  comments        author, text, resolved state, the text of the parent comment
  links           kind, target, anchor text of each link run with text
  images          the distinct SHA-256s of the image parts the package uses
                  (through a relationship its source part refers to)
  pictures        each picture placement's part kind, inline or floating,
                  size in twips, alt text, position (per axis: relativeFrom,
                  offset or alignment) and the SHA-256 of the image it shows,
                  in no particular order (Word may rename header parts)
  tables          each table's rows as cell texts, spans and vertical merges,
                  its header-row count and its grid column widths
  sections        page size, orientation, margins, header/footer distances,
                  section type (absent read as nextPage, the schema's
                  default), title page, header/footer reference kinds
  macros          whether a VBA project exists, and the SHA-256 of each
                  logical stream inside it

Word's own bookkeeping is kept out of the diff, so an empty diff stays
reachable:
  - runs split differently, or empty runs, are not a diff (spans coalesce
    the non-empty runs of equal formatting); the core lists a link once per
    run, so a link's empty runs are left out too (Word added one inside a
    table of contents link, 2026-09-30);
  - renamed parts are not a diff: header, footer and note parts are compared
    as blocks ordered by their content (layout aside, so a layout difference
    stays one field and cannot reorder the blocks), not by part name, and a
    tracked change is keyed on its kinds and authors, not on its description,
    which carries renumberable move names such as "Move move400";
  - a direct layout value equal to what the paragraph would inherit anyway
    is not a diff: Word writes direct paragraph formatting only where it
    differs from the style, and dropped `w:before="0"` from a paragraph whose
    styles set no space before (2026-09-26 Word for Mac save). Where neither
    docDefaults nor the paragraph's style chain sets a value, 0, off and
    single spacing compare as absent; a list item's indent (its level may
    set one) and a table paragraph's layout (its table style may) are
    compared as written;
  - the layout of an empty paragraph in a footnote or endnote part is not
    compared: Word gives its note separators `w:after="0" w:line="240"`
    (same save);
  - the paragraphs of separator notes (`w:type` separator,
    continuationSeparator or continuationNotice) are not compared: Word for
    Mac 16.113.3 added footnotes.xml and endnotes.xml holding only those to
    every document with a header or footer it saved, and endnotes.xml to one
    with footnotes (2026-09-30 round 2). A separator note after a real note
    stops the comparison, since its paragraphs could not be told apart;
  - an image part nothing uses is not compared, and neither is how many
    parts hold the same image: Word drops the part and relationship of the
    picture a replace_image replaced, and stores identical images once
    (same round); no reader can show either;
  - a section with no `w:type` is a nextPage section, as the schema says:
    Word leaves the default out (same round);
  - a rewritten vbaProject.bin container is not a diff: Word changes its OLE
    timestamps and unused padding on every save (2026-09-18 audit,
    glassdocx-native-macro-static-audit-2026-09-18.json), so the streams are
    compared, and the container's SHA-256 is recorded per case outside the
    diff as `vba_container_sha256`.

An empty diff means Word kept every fact above. A non-empty diff is a finding
to record, not to explain away.

A scripted run cannot see a repair dialog. Each case's `repair_prompt` is
therefore true or false only when the operator answered macos-word.sh's
question (--pause-for-review); otherwise it is null and
`repair_prompt_basis` says why. `clean` is true only for a case whose diff is
empty, whose saved copy Word reopened, and whose operator saw no repair
prompt on either open.

The script runs no Word and grants nothing; it reads two folders of packages.
Standard library only.

Usage:
  compare-native-roundtrip.py --cli PATH/TO/glassdocx --sources DIR --saved DIR
      [--runner-results results.json] --operator TEXT --out OUT.json
"""
import argparse
import hashlib
import json
import os
import posixpath
import re
import struct
import subprocess
import sys
import zipfile
import xml.etree.ElementTree as ET

W = "{http://schemas.openxmlformats.org/wordprocessingml/2006/main}"
NOTE = re.compile(rb"<w:(footnote|endnote)\b([^>]*?)(?:/>|>(.*?)</w:\1>)", re.S)
# A paragraph the reader counts: it skips a self-closed `<w:p/>`.
OPEN_PARAGRAPH = re.compile(rb"<w:p(?:\s[^>]*)?(?<!/)>")
SEPARATOR_TYPES = {b"separator", b"continuationSeparator", b"continuationNotice"}
FREE, END_OF_CHAIN = 0xFFFFFFFF, 0xFFFFFFFE


def sha256(path):
    with open(path, "rb") as handle:
        return hashlib.sha256(handle.read()).hexdigest()


def inspect(cli, path):
    result = subprocess.run([cli, "inspect", path], capture_output=True, text=True)
    if result.returncode != 0:
        raise RuntimeError(f"glassdocx inspect {path}: {result.stderr.strip()}")
    return json.loads(result.stdout)


def picture_facts(placements):
    """What a reader sees of each picture, whichever part holds it."""
    if placements is None:
        return None
    return sorted(
        (
            [
                p["part_kind"],
                p["kind"],
                p["geometry"]["edit_size_twips"],
                p["alt_text"],
                p["position"],
                p["media"]["content_hash"] if p["media"] else None,
            ]
            for p in placements
        ),
        key=json.dumps,
    )


def change_key(change):
    return None if change is None else [change.get("kind"), change.get("author")]


def spans(runs):
    """Coalesce non-empty runs with equal formatting so Word's run splitting is not a diff."""
    out = []
    for run in runs:
        if not run["text"]:
            continue
        # The core leaves the five value fields out of a run that sets none.
        key = [
            bool(run["bold"]), bool(run["italic"]), bool(run["underline"]), bool(run["strike"]),
            run.get("font_family"), run.get("font_size_half_points"), run.get("color"),
            run.get("highlight"), run.get("vertical_align"),
            run["hyperlink"], change_key(run["change"]),
        ]
        if out and out[-1][1] == key:
            out[-1][0] += run["text"]
        else:
            out.append([run["text"], key])
    return [[text, *key] for text, key in out]


# Each direct layout value the core reports: its group in `layout`, the
# w:pPr element and attributes a style or docDefaults would set it with
# (None: the element alone), and the value a paragraph inherits when nothing does.
INHERITED = {
    "before_twips": ("spacing", "spacing", {"before", "beforeLines", "beforeAutospacing"}, 0),
    "after_twips": ("spacing", "spacing", {"after", "afterLines", "afterAutospacing"}, 0),
    "line": ("spacing", "spacing", {"line"}, {"kind": "multiple", "lines_x100": 100}),
    "left_twips": ("indent", "ind", {"left", "start", "leftChars", "startChars"}, 0),
    "right_twips": ("indent", "ind", {"right", "end", "rightChars", "endChars"}, 0),
    "first_line_twips": ("indent", "ind", {"firstLine", "hanging", "firstLineChars", "hangingChars"}, 0),
    "keep_with_next": (None, "keepNext", None, False),
    "keep_lines": (None, "keepLines", None, False),
    "page_break_before": (None, "pageBreakBefore", None, False),
}


def style_sets(package):
    """A function from a paragraph's style id to the layout values its styles set.

    The set holds each INHERITED key that docDefaults or the style chain
    (the style, then each w:basedOn; a missing id means the default
    paragraph style) writes.
    """
    try:
        root = ET.fromstring(package.read("word/styles.xml"))
    except KeyError:
        return lambda style_id: set()

    def sets(ppr):
        out = set()
        for key, (_, element, attributes, _) in INHERITED.items():
            found = None if ppr is None else ppr.find(W + element)
            if found is not None and (attributes is None or any(found.get(W + a) is not None for a in attributes)):
                out.add(key)
        return out

    styles = {s.get(W + "styleId"): s for s in root.findall(W + "style") if s.get(W + "type") == "paragraph"}
    default = next((i for i, s in styles.items() if s.get(W + "default") in ("1", "true", "on")), None)
    base = sets(root.find(f"{W}docDefaults/{W}pPrDefault/{W}pPr"))

    def chain(style_id):
        out, seen = set(base), set()
        style_id = style_id if style_id in styles else default
        while style_id in styles and style_id not in seen:
            seen.add(style_id)
            out |= sets(styles[style_id].find(W + "pPr"))
            based = styles[style_id].find(W + "basedOn")
            style_id = None if based is None else based.get(W + "val")
        return out

    return chain


def compared_layout(paragraph, set_by_style):
    """The paragraph's direct layout without the values Word may drop as redundant."""
    layout = paragraph.get("layout")  # the core leaves out a layout the paragraph does not set
    if not layout:
        return None
    if paragraph["part_kind"] in ("footnotes", "endnotes") and not paragraph["text"]:
        return None
    if paragraph["in_table"]:
        return layout
    keep = set_by_style(paragraph["style_id"])
    if paragraph["numbering_id"] is not None:
        keep |= {k for k, (group, *_) in INHERITED.items() if group == "indent"}
    out = {}
    for key, value in layout.items():
        if isinstance(value, dict):
            value = {k: v for k, v in value.items() if k in keep or v != INHERITED[k][3]} or None
        elif key not in keep and value == INHERITED[key][3]:
            value = None
        if value is not None:
            out[key] = value
    return out or None


def paragraph_facts(paragraph, set_by_style):
    label = paragraph["list_label"]
    return {
        "part": paragraph["part_kind"],
        "style": paragraph["style_id"],
        "alignment": paragraph["alignment"],
        "layout": compared_layout(paragraph, set_by_style),
        "list_label": None if label is None else label["text"],
        # Bullet levels 0, 3 and 6 all draw the same bullet: the label alone
        # cannot show an item Word moved to another level.
        "list_level": None if label is None else label["level"],
        "text": paragraph["text"],
        "mark_change": change_key(paragraph["mark_change"]),
        "spans": spans(paragraph["runs"]),
    }


def separator_paragraphs(package, parts):
    """How many leading paragraphs of each notes part belong to separator notes."""
    out = {}
    for part in parts:
        count, after_note = 0, False
        for note in NOTE.finditer(package.read(part)):
            kind = re.search(rb'w:type="([^"]+)"', note.group(2))
            if kind and kind.group(1) in SEPARATOR_TYPES:
                if after_note:
                    raise ValueError(f"{part}: a separator note follows a note, so its paragraphs "
                                     "cannot be told apart from the note's")
                count += len(OPEN_PARAGRAPH.findall(note.group(3) or b""))
            else:
                after_note = True
        out[part] = count
    return out


def used_images(package):
    """The distinct SHA-256s of the image parts a part refers to by relationship id."""
    names = set(package.namelist())
    parts = set()
    for rels in (n for n in names if n.endswith(".rels")):
        base = posixpath.dirname(posixpath.dirname(rels))
        owner = posixpath.join(base, posixpath.basename(rels)[:-len(".rels")])
        source = package.read(owner) if owner in names else b""
        for rel in ET.fromstring(package.read(rels)):
            if (rel.get("Type", "").endswith("/image") and rel.get("TargetMode") != "External"
                    and f'="{rel.get("Id")}"'.encode() in source):
                target = rel.get("Target", "")
                target = target[1:] if target.startswith("/") else posixpath.join(base, target)
                parts.add(posixpath.normpath(target))
    return sorted({hashlib.sha256(package.read(p)).hexdigest() for p in parts if p in names})


def ordered_paragraphs(paragraphs, set_by_style, separators=None):
    """Main-document paragraphs in order, then each other part's block ordered by content.

    The core lists header, footer and note parts by part name, and Word may
    rename those parts when it saves; ordering the blocks by their facts keeps
    a rename from shifting every later paragraph. Layout stays out of the
    order: it sorts ahead of part and text, so a layout Word adds would move
    a block and misalign every block after it.
    """
    main, blocks = [], {}
    skip = dict(separators or {})
    for paragraph in paragraphs:
        part = paragraph["anchor"]["part"]
        if skip.get(part):
            skip[part] -= 1
            continue
        facts = paragraph_facts(paragraph, set_by_style)
        if paragraph["part_kind"] == "main_document":
            main.append(facts)
        else:
            blocks.setdefault(part, []).append(facts)

    def order(block):
        return json.dumps([{k: v for k, v in f.items() if k != "layout"} for f in block], sort_keys=True)

    rest = sorted(blocks.values(), key=order)
    return main + [facts for block in rest for facts in block]


def section_facts(package):
    """Every w:sectPr in the main document, in order, as page geometry."""
    names = package.namelist()
    main = "word/document.xml" if "word/document.xml" in names else None
    if main is None:
        return None
    root = ET.fromstring(package.read(main))
    out = []
    for sect in root.iter(W + "sectPr"):
        # A sectPrChange carries the previous properties; its nested sectPr is
        # history, not a section.
        if any(sect is inner for change in root.iter(W + "sectPrChange") for inner in change):
            continue
        size = sect.find(W + "pgSz")
        margins = sect.find(W + "pgMar")
        kind = sect.find(W + "type")

        def attrs(element, keys):
            return None if element is None else {k: element.get(W + k) for k in keys}

        out.append({
            "page_size": attrs(size, ["w", "h", "orient"]),
            "margins": attrs(margins, ["top", "right", "bottom", "left", "header", "footer", "gutter"]),
            "type": "nextPage" if kind is None else kind.get(W + "val"),
            "title_page": sect.find(W + "titlePg") is not None,
            "headers": sorted(r.get(W + "type") or "default" for r in sect.findall(W + "headerReference")),
            "footers": sorted(r.get(W + "type") or "default" for r in sect.findall(W + "footerReference")),
        })
    return out


def cfb_streams(data):
    """SHA-256 of every stream in an OLE compound file, keyed by storage path.

    A minimal reader of [MS-CFB]: header, DIFAT, FAT, directory, mini FAT and
    mini stream. It reads stream bytes up to each declared size, so timestamps
    and unused sector padding never reach a hash.
    """
    if data[:8] != bytes.fromhex("d0cf11e0a1b11ae1"):
        raise ValueError("vbaProject.bin is not an OLE compound file")
    sector = 1 << struct.unpack_from("<H", data, 0x1E)[0]
    mini_sector = 1 << struct.unpack_from("<H", data, 0x20)[0]
    dir_start, cutoff, mini_fat_start = struct.unpack_from("<I4xII", data, 0x30)
    difat_start, difat_count = struct.unpack_from("<II", data, 0x44)
    difat = list(struct.unpack_from("<109I", data, 0x4C))
    for _ in range(difat_count):
        at = (difat_start + 1) * sector
        difat += struct.unpack_from(f"<{sector // 4 - 1}I", data, at)
        difat_start = struct.unpack_from("<I", data, at + sector - 4)[0]

    def read(index):
        return data[(index + 1) * sector:(index + 2) * sector]

    def chain(start, table):
        out = []
        while start not in (FREE, END_OF_CHAIN):
            if start >= len(table) or len(out) > len(table):
                raise ValueError("vbaProject.bin has a broken sector chain")
            out.append(start)
            start = table[start]
        return out

    fat = []
    for index in difat:
        if index < 0xFFFFFFFA:
            fat += struct.unpack(f"<{sector // 4}I", read(index))
    mini_fat = []
    for index in chain(mini_fat_start, fat):
        mini_fat += struct.unpack(f"<{sector // 4}I", read(index))
    directory = b"".join(read(index) for index in chain(dir_start, fat))
    entries = [directory[at:at + 128] for at in range(0, len(directory), 128)]
    mini_stream = b"".join(read(index) for index in chain(struct.unpack_from("<I", entries[0], 0x74)[0], fat))

    def body(entry):
        start, size = struct.unpack_from("<IQ", entry, 0x74)
        if size < cutoff:
            parts = [mini_stream[i * mini_sector:(i + 1) * mini_sector] for i in chain(start, mini_fat)]
        else:
            parts = [read(i) for i in chain(start, fat)]
        return b"".join(parts)[:size]

    out = {}
    pending = [(struct.unpack_from("<I", entries[0], 0x4C)[0], "")]
    seen = set()
    while pending:
        index, prefix = pending.pop()
        if index in (FREE, END_OF_CHAIN) or index >= len(entries) or index in seen:
            continue
        seen.add(index)
        entry = entries[index]
        name = entry[:max(struct.unpack_from("<H", entry, 0x40)[0] - 2, 0)].decode("utf-16-le")
        left, right, child = struct.unpack_from("<III", entry, 0x44)
        pending += [(left, prefix), (right, prefix)]
        if entry[0x42] == 2:
            out[prefix + name] = hashlib.sha256(body(entry)).hexdigest()
        elif entry[0x42] == 1:
            pending.append((child, prefix + name + "/"))
    return dict(sorted(out.items()))


def vba_parts(package):
    return sorted(n for n in package.namelist() if n.lower().endswith("vbaproject.bin"))


def macro_facts(package):
    names = vba_parts(package)
    return {
        "vba_project": bool(names),
        "vba_streams": {name: cfb_streams(package.read(name)) for name in names},
    }


def vba_container_sha256(path):
    """The raw vbaProject.bin hash: informational, never part of the diff."""
    with zipfile.ZipFile(path) as package:
        return [hashlib.sha256(package.read(n)).hexdigest() for n in vba_parts(package)]


def facts(cli, path):
    inspected = inspect(cli, path)
    descriptor = inspected["descriptor"]
    comments = {c["id"]: c for c in descriptor["comments"]}
    notes_parts = {p["anchor"]["part"] for p in descriptor["paragraphs"]
                   if p["part_kind"] in ("footnotes", "endnotes")}
    with zipfile.ZipFile(path) as package:
        sections = section_facts(package)
        macros = macro_facts(package)
        set_by_style = style_sets(package)
        separators = separator_paragraphs(package, notes_parts)
        images = used_images(package)
    return {
        "paragraphs": ordered_paragraphs(descriptor["paragraphs"], set_by_style, separators),
        "tracked_changes": sorted(
            [sorted({m["kind"] for m in t["identity"]["members"]}), sorted(t["authors"])]
            for t in descriptor["tracked_changes"]
        ),
        "comments": [
            {
                "author": c["author"],
                "text": c["text"],
                "done": c["done"],
                "parent_text": comments[c["parent_id"]]["text"] if c["parent_id"] in comments else None,
            }
            for c in descriptor["comments"]
        ],
        "links": [[l["kind"], l["target"], l["anchor"]["text"]] for l in descriptor["links"]
                  if l["anchor"]["text"]],
        "images": images,
        "pictures": picture_facts(inspected["image_placements"]),
        "tables": [
            {
                "rows": [
                    [[cell["text"], cell["column_span"], cell.get("vertical_merge")] for cell in row["cells"]]
                    for row in table["rows"]
                ],
                "header_rows": table["header_rows"],
                "column_widths_twips": table["column_widths_twips"],
            }
            for table in descriptor["tables"]
        ],
        "sections": sections,
        "macros": macros,
    }


def paragraph_diff(source, saved):
    """Name each paragraph position whose facts differ, field by field."""
    out = []
    for index in range(max(len(source), len(saved))):
        a = source[index] if index < len(source) else None
        b = saved[index] if index < len(saved) else None
        if a == b:
            continue
        if a is None or b is None:
            out.append({"index": index, "source": a, "saved": b})
            continue
        fields = {k: {"source": a[k], "saved": b[k]} for k in a if a[k] != b[k]}
        out.append({"index": index, "part": a["part"], "text": a["text"], "fields": fields})
    return out


def diff(source, saved):
    out = {}
    for category in source:
        if source[category] == saved[category]:
            continue
        if category == "paragraphs":
            out[category] = {
                "source_count": len(source[category]),
                "saved_count": len(saved[category]),
                "differences": paragraph_diff(source[category], saved[category]),
            }
        else:
            out[category] = {"source": source[category], "saved": saved[category]}
    return out


def repair_prompt(row):
    """Whether Word showed a repair prompt on either open, and why that is known or not."""
    if row is None:
        return None, "no macos-word.sh row for this case"
    answers = [row.get("repair_prompt"), row.get("round_trip_repair_prompt")]
    if True in answers:
        return True, "the operator reported a repair prompt in macos-word.sh"
    if answers == [False, False]:
        return False, "the operator saw no repair prompt on the open or the reopen"
    if "-1712" in (row.get("error") or ""):
        return None, ("Word did not answer within the AppleEvent timeout (-1712): a dialog, "
                      "possibly a repair prompt, may have been waiting")
    return None, ("not observable by script: no operator answered, and a scripted open cannot "
                  "tell a clean open from one Word repaired")


def main():
    parser = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    parser.add_argument("--cli", required=True, help="path to the glassdocx binary")
    parser.add_argument("--sources", required=True, help="folder of fixtures handed to Word")
    parser.add_argument("--saved", required=True, help="folder of the copies Word saved")
    parser.add_argument("--runner-results", help="macos-word.sh results.json to carry per case")
    parser.add_argument("--operator", required=True,
                        help="who or what operated Word, e.g. 'Jonathan Cornish, watching' or 'agent session, unattended'")
    parser.add_argument("--out", required=True, help="evidence JSON to write (must not exist)")
    args = parser.parse_args()
    if os.path.exists(args.out):
        sys.exit(f"Refusing to overwrite {args.out}")

    runner = {}
    if args.runner_results:
        with open(args.runner_results) as handle:
            runner = {row["file"]: row for row in json.load(handle)}

    cases = []
    for name in sorted(os.listdir(args.sources)):
        if not name.lower().endswith((".docx", ".docm")):
            continue
        source_path = os.path.join(args.sources, name)
        saved_path = os.path.join(args.saved, name)
        row = runner.get(name)
        case = {"file": name, "source_sha256": sha256(source_path), "runner": row}
        case["repair_prompt"], case["repair_prompt_basis"] = repair_prompt(row)
        if not os.path.exists(saved_path):
            case.update({"saved_sha256": None, "diff": None, "diff_empty": None,
                         "error": "Word saved no copy"})
        else:
            case["saved_sha256"] = sha256(saved_path)
            try:
                case["vba_container_sha256"] = {
                    "source": vba_container_sha256(source_path), "saved": vba_container_sha256(saved_path)}
                case["diff"] = diff(facts(args.cli, source_path), facts(args.cli, saved_path))
                case["diff_empty"] = not case["diff"]
                case["error"] = None
            except (RuntimeError, ValueError, struct.error, zipfile.BadZipFile, ET.ParseError) as error:
                case.update({"diff": None, "diff_empty": None, "error": str(error)})
        case["clean"] = (case["diff_empty"] is True and case["repair_prompt"] is False
                         and bool(row and row.get("round_trip_opened")))
        cases.append(case)

    builds = sorted({row.get("word_build") for row in runner.values()} - {None})
    with open(args.out, "w") as handle:
        json.dump({"operator": args.operator, "word_builds": builds, "cases": cases},
                  handle, indent=2, ensure_ascii=False)
        handle.write("\n")
    empty = sum(1 for c in cases if c["diff_empty"])
    failed = sum(1 for c in cases if c["diff_empty"] is None)
    unknown = sum(1 for c in cases if c["repair_prompt"] is None)
    clean = sum(1 for c in cases if c["clean"])
    print(f"{len(cases)} cases: {empty} with an empty diff, {len(cases) - empty - failed} with a diff, "
          f"{failed} not compared; repair prompt unknown for {unknown}; {clean} clean")


if __name__ == "__main__":
    main()
