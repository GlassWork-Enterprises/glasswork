#!/usr/bin/env python3
"""Build and test a relocated GlassPDF SDK with no GlassWork source present.

The copy holds packages/glasspdf and, at the same relative path, the one
sibling it needs: glass-tabular and the GlassDocx workspace root, whose
[workspace.package] and [workspace.dependencies] glass-tabular inherits.
glass-tabular therefore has to publish before glasspdf-core can. The copy
has no apps/ directory.

In the copy it then:
1. checks the clean-room consumer's reach: cargo's resolved graph gives it
   exactly three direct dependencies, glasspdf-core, glasspdf-agent and
   serde_json, none renamed, dev-, build- or target-only or with features
   of its own, no route turns on glasspdf-core's test-support, and its
   source names no other crate;
2. runs the workspace tests, failing on any test that printed Skipping or
   UNVERIFIED instead of running its assertions;
3. runs the consumer, which must print result "passed".

Needs GLASSPDF_PDFIUM_LIB_DIR (the directory holding libpdfium): without it
every PDFium-backed test skips and the consumer exits UNVERIFIED, and this
check fails. Offline-safe: --locked, and every crate is in the lockfiles.
"""
from pathlib import Path
import json
import re
import shutil
import subprocess
import sys
import tempfile

ROOT = Path(__file__).resolve().parents[1]
CARGO = shutil.which("cargo") or str(Path.home() / ".cargo/bin/cargo")
IGNORE = shutil.ignore_patterns("target", "node_modules", ".git", "dist")

CONSUMER_DEPENDENCIES = {"glasspdf-core", "glasspdf-agent", "serde_json"}
# Crate roots the consumer's source may name: the SDK, the summary printer,
# the standard library and the primitive types.
CONSUMER_ROOTS = {"glasspdf_core", "glasspdf_agent", "serde_json", "std", "core", "alloc", "self", "super", "crate"} | {
    "bool", "char", "str", "f32", "f64", "usize", "isize",
    "u8", "u16", "u32", "u64", "u128", "i8", "i16", "i32", "i64", "i128",
}
# Comments, strings and char literals, matched left to right in one pass so
# a quote inside a comment (or `//` inside a string) cannot hide code.
NOT_CODE = re.compile(r'//[^\n]*|/\*.*?\*/|r(#*)".*?"\1|"(?:\\.|[^"\\])*"|\'(?:\\.|[^\'\\])\'', re.S)
TOKEN = re.compile(r"[A-Za-z_]\w*|::|\S")
IDENT = re.compile(r"[A-Za-z_]\w*")
# Keywords a leading-`::` path can follow (`use ::name`, `dyn ::name::T`);
# `crate`, `self` and `super` are path roots, not keywords, here.
KEYWORDS = {
    "as", "async", "break", "const", "continue", "dyn", "else", "enum", "extern", "fn", "for", "if", "impl",
    "in", "let", "loop", "match", "mod", "move", "mut", "pub", "ref", "return", "static", "struct", "trait",
    "type", "unsafe", "use", "where", "while",
}
SKIPPED = re.compile(r"(^|\s)(Skipping|UNVERIFIED)(\s|:|$)", re.I | re.M)


def fail(message):
    print(f"isolation-check: {message}", file=sys.stderr)
    sys.exit(1)


def named_crates(code):
    """The crate roots code names: a path's first lowercase segment
    (`name::`), the crate after a leading `::` (`::name::`, `use ::name`),
    and what a `use` or `extern crate` names (`use name;`, `use name as x`)."""
    tokens = TOKEN.findall(code)
    named = set()
    for index, token in enumerate(tokens):
        previous = tokens[index - 1] if index else ""
        if token == "use" or (token == "crate" and previous == "extern"):
            named.add(next((t for t in tokens[index + 1:] if t not in ("::", "{")), ""))
        elif token == "::" and index + 1 < len(tokens) and IDENT.fullmatch(tokens[index + 1]):
            if previous == ">":
                continue  # `<T as Trait>::item`, `f::<T>::item`: the root sits inside the `<>`
            if IDENT.fullmatch(previous) and previous not in KEYWORDS:
                if tokens[index - 2:index - 1] not in (["::"], ["."]) and previous[0].islower():
                    named.add(previous)
            else:
                named.add(tokens[index + 1])  # a leading `::` names a crate
    return named


def consumer_reach_problems(consumer):
    """What the consumer reaches beyond the public APIs of glasspdf-core and
    glasspdf-agent. Cargo's resolved graph is the authority: rustc cannot
    name a crate that is not a direct dependency, however a manifest spells,
    renames or scopes it."""
    read = subprocess.run([CARGO, "metadata", "--locked", "--format-version", "1", "--manifest-path", str(consumer / "Cargo.toml")],
                          capture_output=True, text=True)
    if read.returncode != 0:
        return [f"cargo metadata exited {read.returncode}: {read.stderr.strip()}"]
    metadata = json.loads(read.stdout)
    problems = []
    packages = {package["id"]: package for package in metadata["packages"]}
    root = packages[metadata["resolve"]["root"]]
    dependencies = root["dependencies"]
    if sorted(dependency["name"] for dependency in dependencies) != sorted(CONSUMER_DEPENDENCIES):
        problems.append(f"the consumer depends on {sorted(dependency['name'] for dependency in dependencies)}, "
                        f"not {sorted(CONSUMER_DEPENDENCIES)}")
    for dependency in dependencies:
        scoped = {key: dependency[key] for key in ("rename", "kind", "target") if dependency[key] is not None}
        if dependency["optional"]:
            scoped["optional"] = True
        if dependency["features"] or not dependency["uses_default_features"]:
            scoped["features"] = dependency["features"]
            scoped["default-features"] = dependency["uses_default_features"]
        if scoped:
            problems.append(f"the consumer takes {dependency['name']} with {scoped}, not as a plain dependency")
    # Any route (a consumer [features] entry included) that turns on
    # glasspdf-core's test-support: test scaffolding is not API. `schema` is:
    # glasspdf-agent enables it to generate its tool schemas.
    for node in metadata["resolve"]["nodes"]:
        package = packages[node["id"]]
        if package["name"] == "glasspdf-core" and "test-support" in node["features"]:
            problems.append(f"glasspdf-core resolves with test-support ({sorted(node['features'])})")
    sources = sorted((consumer / "src").rglob("*.rs"))
    if not sources:
        problems.append("the consumer has no Rust source")
    for source in sources:
        for root_name in sorted(named_crates(NOT_CODE.sub(" ", source.read_text())) - CONSUMER_ROOTS):
            problems.append(f"{source.relative_to(consumer)} names crate `{root_name}`")
    return problems


def stream(command):
    """Run command, echoing its combined output, and return that output."""
    process = subprocess.Popen(command, stdout=subprocess.PIPE, stderr=subprocess.STDOUT, text=True)
    lines = []
    for line in process.stdout:
        sys.stdout.write(line)
        lines.append(line)
    if process.wait() != 0:
        fail(f"`{' '.join(command)}` exited {process.returncode}")
    return "".join(lines)


def main():
    with tempfile.TemporaryDirectory(prefix="glasspdf-isolation-") as temporary:
        packages = Path(temporary) / "packages"
        sdk = packages / "glasspdf"
        shutil.copytree(ROOT, sdk, ignore=IGNORE)
        glassdocx = ROOT.parent / "glassdocx"
        (packages / "glassdocx").mkdir()
        shutil.copy2(glassdocx / "Cargo.toml", packages / "glassdocx" / "Cargo.toml")
        shutil.copytree(glassdocx / "crates" / "glass-tabular", packages / "glassdocx" / "crates" / "glass-tabular", ignore=IGNORE)

        problems = consumer_reach_problems(sdk / "examples" / "consumer")
        if problems:
            fail("the consumer reaches past the public APIs of glasspdf-core and glasspdf-agent:\n  " + "\n  ".join(problems))

        output = stream([CARGO, "test", "--locked", "--workspace", "--all-features", "--manifest-path", str(sdk / "Cargo.toml"),
                         "--", "--nocapture", "--test-threads=1"])
        if SKIPPED.search(output):
            fail("a test printed Skipping/UNVERIFIED instead of running its assertions (is GLASSPDF_PDFIUM_LIB_DIR set?)")

        consumer = subprocess.run([CARGO, "run", "--quiet", "--locked", "--manifest-path", str(sdk / "examples" / "consumer" / "Cargo.toml")],
                                  stdout=subprocess.PIPE, text=True)
        print(consumer.stdout)
        try:
            result = json.loads(consumer.stdout).get("result")
        except json.JSONDecodeError:
            result = None
        if consumer.returncode != 0 or result != "passed":
            fail(f"the consumer exited {consumer.returncode} with result {result!r}")
    print("Relocated GlassPDF workspace tests and the clean-room consumer passed with no GlassWork source present.")


if __name__ == "__main__":
    main()
