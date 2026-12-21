#!/usr/bin/env python3
"""Audit the resolved Rust dependency licenses without linking an audit service.

A copy of packages/glassdocx/scripts/dependency-audit.py (same ALLOWED set)
over this workspace, so the SDK audits itself when relocated. Three
additions: it resolves all features; it fails unless every crate Cargo.lock
resolves was audited; and it fails unless the clean-room consumer's own
Cargo.lock resolves only crates, at versions, the workspace lock does, so
the audit covers the consumer too. That covers the pdfium-render fork and
glass-tabular; the PDFium library a host binds at run time is not a crate,
and its licenses ship in GlassWork's NOTICE and resources/pdfium.

It prints the audited crates as JSON on stdout; to keep a record:
python3 scripts/dependency-audit.py > glasspdf-rust-license-audit-<date>.json
"""
import json
from pathlib import Path
import re
import shutil
import subprocess
import sys
import tomllib

ALLOWED = {"Apache-2.0", "MIT", "BSD-2-Clause", "BSD-3-Clause", "0BSD", "ISC", "Zlib", "BSL-1.0", "CC0-1.0", "Unlicense", "Unicode-3.0", "Unicode-DFS-2016"}

def permitted(expression):
    tokens = re.findall(r"\(|\)|AND|OR|[^\s()]+", expression.replace("/", " OR "))
    position = 0
    def primary():
        nonlocal position
        if position >= len(tokens):
            raise ValueError("incomplete license expression")
        token = tokens[position]
        position += 1
        if token == "(":
            result = alternative()
            if position >= len(tokens) or tokens[position] != ")":
                raise ValueError("unclosed license expression")
            position += 1
            return result
        result = token in ALLOWED
        if position < len(tokens) and tokens[position] == "WITH":
            position += 1
            if position >= len(tokens):
                raise ValueError("missing license exception")
            exception = tokens[position]
            position += 1
            result = result and token == "Apache-2.0" and exception == "LLVM-exception"
        return result
    def conjunction():
        nonlocal position
        result = primary()
        while position < len(tokens) and tokens[position] == "AND":
            position += 1
            right = primary()
            result = result and right
        return result
    def alternative():
        nonlocal position
        result = conjunction()
        while position < len(tokens) and tokens[position] == "OR":
            position += 1
            right = conjunction()
            result = result or right
        return result
    try:
        result = alternative()
        return result and position == len(tokens)
    except ValueError:
        return False

root = Path(__file__).resolve().parents[1]
cargo = shutil.which("cargo") or str(Path.home() / ".cargo/bin/cargo")
# --all-features: the optional schemars graph (the `schema` feature GlassWork
# enables) is resolved, locked and shipped too.
metadata = json.loads(subprocess.check_output([cargo, "metadata", "--locked", "--all-features", "--format-version", "1", "--manifest-path", str(root / "Cargo.toml")]))
rows = [{"name": item["name"], "version": item["version"], "license": item.get("license"), "permitted": permitted(item.get("license") or "")} for item in metadata["packages"]]
print(json.dumps(sorted(rows, key=lambda row: (row["name"], row["version"])), indent=2))
# Every crate Cargo.lock resolves is audited, or the audit is not the graph.
locked = {(package["name"], package["version"]) for package in tomllib.loads((root / "Cargo.lock").read_text())["package"]}
unaudited = locked - {(row["name"], row["version"]) for row in rows}
if unaudited:
    print("Cargo.lock resolves crates the audit did not read: " + ", ".join(f"{name} {version}" for name, version in sorted(unaudited)), file=sys.stderr)
    sys.exit(1)
# The consumer keeps its own lock; after a workspace `cargo update` it would
# still build, --locked, on versions this audit no longer reads.
consumer = root / "examples" / "consumer"
consumer_name = tomllib.loads((consumer / "Cargo.toml").read_text())["package"]["name"]
drifted = {(package["name"], package["version"]) for package in tomllib.loads((consumer / "Cargo.lock").read_text())["package"] if package["name"] != consumer_name} - locked
if drifted:
    print("examples/consumer/Cargo.lock resolves crates packages/glasspdf/Cargo.lock does not: " + ", ".join(f"{name} {version}" for name, version in sorted(drifted)), file=sys.stderr)
    sys.exit(1)
failed = [row for row in rows if not row["permitted"]]
if failed:
    print("Unreviewed or incompatible dependency license: " + ", ".join(row["name"] for row in failed), file=sys.stderr)
    sys.exit(1)
