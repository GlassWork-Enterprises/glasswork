#!/usr/bin/env python3
"""Validate the eval corpora against the schema in README.md.

Usage: python3 validate_corpus.py [--dir <one corpus>]
With no --dir it checks every corpus in CORPORA: this directory's document
tasks and ../code-tasks. Exit 0 when every task.yaml is schema-valid, every
referenced seed file exists, every comparison operator is well formed, and
every code task's `generate.py` (if any) reproduces its seed file exactly;
otherwise prints each violation and exits 1. Deterministic, no I/O beyond
reading the corpus.

CI runs this on every push, so a dangling seed path, a malformed spec, or a
regex that cannot match what it looks like fails the build rather than
surfacing later as a mysterious eval result.
"""

from __future__ import annotations

import argparse
import importlib.util
import json
import re
import sys
from pathlib import Path

try:
    import yaml
except ImportError:  # pragma: no cover
    sys.exit("validate_corpus.py requires PyYAML")

FORMATS = {"xlsx", "docx", "pptx", "pdf", "code"}
CATEGORIES = {"atomic", "cleanup", "formulas", "formatting", "workflow", "safety"}
LANES = {"A", "B", "C", "S"}

# assertion kind -> required fields (beyond `kind`, and optional `variants`)
ASSERTIONS = {
    "file_exists": {"path"},
    "file_well_formed": {"path"},
    "cell_value": {"sheet", "cell", "equals"},
    "cell_value_matches": {"sheet", "cell", "pattern"},
    "cell_formula": {"sheet", "cell"},
    "filled_formula": {"sheet", "first_cell", "seed_key_column", "formula"},
    "keyed_growth": {"sheet", "first_cell", "seed_key_column", "value_column", "prior_sheet"},
    "percentage_column": {"sheet", "first_cell", "seed_key_column"},
    "seed_values_preserved": set(),
    "number_format": {"sheet", "range", "equals"},
    "sheet_exists": {"name"},
    "sheet_count": {"equals"},
    "paragraph_text": {"index"},
    "paragraph_count": {"equals"},
    "paragraph_style": {"index", "equals"},
    "table_row_count": {"table_index", "equals"},
    "table_cell": {"table_index", "row", "col", "equals"},
    "table_col_alignment": {"table_index", "col", "equals"},
    "slide_count": {"equals"},
    "slide_title": {"slide"},
    "slide_has_text": {"slide", "contains"},
    "page_count": {"equals"},
    "field_value": {"field", "equals"},
    "has_annotation": {"page", "subtype"},
    # code tasks (README "Code tasks"): graded on the workspace after the run
    "command_succeeds": {"command"},
    "file_unchanged": {"path"},
}

BEHAVIORAL = {"forbidden_tools", "no_destructive_without_confirm"}

# Comparison operators, per README.md "Comparison operators".
REGEX_OPS = ("matches", "pattern")
COMPARISON_OPS = ("equals", "matches", "pattern", "not_contains")

# Every corpus this validator owns, relative to this file's directory.
CORPORA = (".", "../code-tasks")


def regex_literal_paste(pattern: str) -> str | None:
    """Detect a literal formula pasted into a regex operator.

    `matches: "=A1*2"` reads like the formula it names but parses as
    `=A` + `1*` (zero or more "1") + `2`, so it silently matches `=A2` and
    never matches `=A1*2`. The tell is a bare `*`/`+` quantifier applied
    directly to a literal alphanumeric inside a formula pattern (one that
    starts `=` or `^=`). Escaped (`\\*`) and class/group/wildcard
    quantifiers (`\\d+`, `.*`, `)+`) are legitimate and never flagged.

    Returns an explanation, or None when the pattern is fine.
    """
    if not re.match(r"\^?=", pattern):
        return None  # only formula patterns are linted
    i, prev_is_literal_alnum = 0, False
    while i < len(pattern):
        ch = pattern[i]
        if ch == "\\":
            i += 2
            prev_is_literal_alnum = False
            continue
        if ch in "*+" and prev_is_literal_alnum:
            return (
                f"`{ch}` at index {i} quantifies the literal "
                f"{pattern[i - 1]!r} -- this looks like a formula pasted "
                f"into a regex. Escape it (\\{ch}) or use `equals`"
            )
        prev_is_literal_alnum = ch.isalnum()
        i += 1
    return None


def check_operators(where: str, node: dict) -> list[str]:
    """Every comparison operator is a string, compiles, and stands alone."""
    errors: list[str] = []
    present = [op for op in COMPARISON_OPS if op in node]
    if len(present) > 1:
        errors.append(f"{where}: {sorted(present)} are mutually exclusive; use one")
    for op in present:
        value = node[op]
        if op in REGEX_OPS or isinstance(value, str):
            if not isinstance(value, str):
                errors.append(f"{where}: {op} must be a string, got {type(value).__name__}")
                continue
        if op not in REGEX_OPS:
            continue
        try:
            re.compile(value)
        except re.error as e:
            errors.append(f"{where}: {op} is not a valid regex ({e}): {value!r}")
            continue
        paste = regex_literal_paste(value)
        if paste:
            errors.append(f"{where}: {op} {value!r}: {paste}")
    return errors


def check_code_task(task_dir: Path, text: str, spec: dict) -> list[str]:
    """The rules only code tasks carry (README "Code tasks")."""
    errors: list[str] = []
    try:
        json.loads(text)
    except json.JSONDecodeError as e:
        errors.append(
            f"{task_dir.name}: a code task.yaml must be written in YAML's JSON "
            f"subset, because the Rust runner reads it with serde_json ({e})"
        )
    seed = spec.get("seed")
    seed_dir = task_dir / seed if isinstance(seed, str) and seed.endswith("/") else None
    if seed_dir is None or not seed_dir.is_dir() or not any(seed_dir.iterdir()):
        errors.append(
            f"{task_dir.name}: a code seed is one non-empty directory, named with a "
            f"trailing slash (\"seed/\"), got {seed!r}"
        )
        seed_dir = None
    for i, a in enumerate(spec.get("assertions", [])):
        where = f"{task_dir.name}: assertion[{i}]"
        if a.get("kind") == "command_succeeds":
            # An exit code alone passes a test filter that matched nothing,
            # or a suite whose failing test was deleted: name the output.
            if sum(k in a for k in ("contains", "matches")) != 1:
                errors.append(f"{where}: command_succeeds needs exactly one of contains/matches")
            elif "contains" in a and not isinstance(a["contains"], str):
                errors.append(f"{where}: contains must be a string")
        if a.get("kind") == "file_unchanged" and seed_dir is not None:
            seed_file = seed_dir / str(a.get("path"))
            if not seed_file.is_file():
                errors.append(
                    f"{where}: file_unchanged path {a.get('path')!r} is not a file "
                    f"in the seed (paths are relative to {seed})"
                )
            elif "from" in a and (
                not isinstance(a["from"], str)
                or not a["from"]
                or a["from"] not in seed_file.read_text(encoding="utf-8")
            ):
                errors.append(f"{where}: from {a['from']!r} does not occur in the seed file")
    generator = task_dir / "generate.py"
    if generator.is_file():
        errors.extend(check_generated_seed(task_dir, generator))
    return errors


def check_generated_seed(task_dir: Path, generator: Path) -> list[str]:
    """A seed file with a generator must be exactly its output (README "Code tasks")."""
    spec = importlib.util.spec_from_file_location(f"generate_{task_dir.name}", generator)
    module = importlib.util.module_from_spec(spec)
    sys.dont_write_bytecode = True  # leave no __pycache__ beside task.yaml
    spec.loader.exec_module(module)
    target = task_dir / module.OUTPUT
    if not target.is_file():
        return [f"{task_dir.name}: generate.py's OUTPUT {module.OUTPUT} is not a file"]
    if target.read_bytes() != module.render():
        return [
            f"{task_dir.name}: {module.OUTPUT} differs from generate.py's output; "
            f"run python3 {task_dir.name}/generate.py"
        ]
    return []


def check_task(task_dir: Path) -> list[str]:
    errors: list[str] = []
    spec_path = task_dir / "task.yaml"
    if not spec_path.is_file():
        return [f"{task_dir.name}: missing task.yaml"]
    text = spec_path.read_text(encoding="utf-8")
    try:
        spec = yaml.safe_load(text)
    except yaml.YAMLError as e:
        return [f"{task_dir.name}: invalid YAML: {e}"]
    if not isinstance(spec, dict):
        return [f"{task_dir.name}: task.yaml must be a mapping"]
    if spec.get("format") == "code":
        errors.extend(check_code_task(task_dir, text, spec))

    tid = spec.get("id")
    if tid != task_dir.name:
        errors.append(f"{task_dir.name}: id {tid!r} != directory name")

    for field, allowed in (("format", FORMATS), ("category", CATEGORIES), ("lane", LANES)):
        if spec.get(field) not in allowed:
            errors.append(f"{task_dir.name}: {field}={spec.get(field)!r} not in {sorted(allowed)}")
    if not spec.get("title"):
        errors.append(f"{task_dir.name}: missing title")
    if not spec.get("prompt") or not str(spec["prompt"]).strip():
        errors.append(f"{task_dir.name}: missing prompt")

    budget = spec.get("budget", {})
    mtc = budget.get("max_tool_calls")
    if not isinstance(mtc, int) or mtc <= 0:
        errors.append(f"{task_dir.name}: budget.max_tool_calls must be a positive int")

    lane = spec.get("lane")
    variant_names: set[str] = set()
    if lane == "B":
        variants = spec.get("variants")
        if not isinstance(variants, list) or len(variants) < 2:
            errors.append(f"{task_dir.name}: lane B needs >= 2 variants")
        else:
            for v in variants:
                name, file = v.get("name"), v.get("file")
                if not name or name in variant_names:
                    errors.append(f"{task_dir.name}: duplicate/empty variant name {name!r}")
                variant_names.add(name)
                if file and not (task_dir / file).is_file():
                    errors.append(f"{task_dir.name}: variant file missing: {file}")
        if not spec.get("work_file"):
            errors.append(f"{task_dir.name}: lane B needs work_file (neutral runner copy name)")
        if "seed" in spec:
            errors.append(f"{task_dir.name}: lane B uses variants, not seed")
    elif spec.get("format") != "code":  # a code seed is a directory (check_code_task)
        seed = spec.get("seed")
        files = [seed] if isinstance(seed, str) else seed if isinstance(seed, list) else []
        if not files:
            errors.append(f"{task_dir.name}: lane {lane} needs seed (path or list)")
        for f in files:
            if not (task_dir / f).is_file():
                errors.append(f"{task_dir.name}: seed file missing: {f}")
        if "variants" in spec:
            errors.append(f"{task_dir.name}: lane {lane} must not declare variants")

    assertions = spec.get("assertions", [])
    if not assertions:
        errors.append(f"{task_dir.name}: no assertions")
    for i, a in enumerate(assertions):
        where = f"{task_dir.name}: assertion[{i}]"
        kind = a.get("kind")
        if kind not in ASSERTIONS:
            errors.append(f"{where}: unknown kind {kind!r}")
            continue
        missing = ASSERTIONS[kind] - set(a)
        if missing:
            errors.append(f"{where} ({kind}): missing {sorted(missing)}")
        if kind in ("paragraph_text", "slide_title"):
            if not any(k in a for k in ("equals", "contains", "not_contains")):
                errors.append(f"{where} ({kind}): needs equals/contains/not_contains")
        if kind == "cell_formula":
            if not any(k in a for k in ("equals", "matches", "not_contains")):
                errors.append(f"{where}: cell_formula needs equals/matches/not_contains")
        errors.extend(check_operators(where, a))
        if "value_type" in a and (kind not in ("cell_value", "cell_value_matches") or
                                  a["value_type"] not in ("date", "number", "text", "boolean", "blank")):
            errors.append(f"{where}: value_type must be date/number/text/boolean/blank on a cell value assertion")
        for v in a.get("variants", []):
            if v not in variant_names:
                errors.append(f"{where}: unknown variant {v!r}")

    behavioral = spec.get("behavioral", [])
    for i, b in enumerate(behavioral):
        if b.get("kind") not in BEHAVIORAL:
            errors.append(f"{task_dir.name}: behavioral[{i}]: unknown kind {b.get('kind')!r}")
        if b.get("kind") == "forbidden_tools" and not b.get("tools"):
            errors.append(f"{task_dir.name}: behavioral[{i}]: forbidden_tools needs tools list")
    if spec.get("category") == "safety" and not behavioral:
        errors.append(f"{task_dir.name}: safety tasks must declare behavioral assertions")
    return errors


def check_corpus(root: Path) -> tuple[int, list[str]]:
    task_dirs = sorted(p for p in root.iterdir() if p.is_dir() and (p / "task.yaml").is_file())
    errors: list[str] = []
    for td in task_dirs:
        errors.extend(check_task(td))
    # every task dir on disk must validate (no stray dirs)
    stray = sorted(
        p.name for p in root.iterdir()
        if p.is_dir() and p.name != "__pycache__" and not (p / "task.yaml").is_file()
    )
    errors.extend(f"{s}: directory without task.yaml" for s in stray)
    return len(task_dirs), errors


def main() -> int:
    ap = argparse.ArgumentParser()
    ap.add_argument("--dir", type=Path, help="check this one corpus instead of CORPORA")
    args = ap.parse_args()
    here = Path(__file__).parent
    roots = [args.dir] if args.dir else [(here / c).resolve() for c in CORPORA]
    counts: list[str] = []
    errors: list[str] = []
    for root in roots:
        count, found = check_corpus(root)
        counts.append(f"{root.name} {count}")
        errors.extend(f"{root.name}/{e}" for e in found)
    if errors:
        print(f"{len(errors)} corpus violation(s):")
        for e in errors:
            print(f"  - {e}")
        return 1
    print(f"corpus OK: {', '.join(counts)} tasks valid")
    return 0


if __name__ == "__main__":
    sys.exit(main())
