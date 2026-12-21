#!/usr/bin/env python3
"""Audit the resolved Rust dependency licenses without linking an audit service."""
import json
from pathlib import Path
import re
import shutil
import subprocess
import sys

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
metadata = json.loads(subprocess.check_output([cargo, "metadata", "--locked", "--format-version", "1", "--manifest-path", str(root / "Cargo.toml")]))
rows = [{"name": item["name"], "version": item["version"], "license": item.get("license"), "permitted": permitted(item.get("license") or "")} for item in metadata["packages"]]
print(json.dumps(sorted(rows, key=lambda row: (row["name"], row["version"])), indent=2))
failed = [row for row in rows if not row["permitted"]]
if failed:
    print("Unreviewed or incompatible dependency license: " + ", ".join(row["name"] for row in failed), file=sys.stderr)
    sys.exit(1)
