#!/usr/bin/env python3
"""Generate a current-engine native PowerPoint bundle and pack it, its runner
and its instructions into a portable, hashed ZIP.

The bundle comes from the core's `native_bundle` example, run into a temporary
directory, so the ZIP holds what today's engine writes; the committed bundle
must match it too (`tests/bundle_fresh.rs`). Nothing here opens PowerPoint:
the ZIP's README.md (docs/native-powerpoint.md) says how to run
macos-powerpoint.sh on a Mac that has it.
"""
import argparse
import hashlib
import json
import os
from pathlib import Path
import re
import shutil
import subprocess
import tempfile
import zipfile

parser = argparse.ArgumentParser(description=__doc__)
parser.add_argument("output", type=Path, help="New ZIP path (an existing file refuses)")
parser.add_argument(
    "--platform",
    choices=("macos", "windows"),
    default="macos",
    help="Which PowerPoint runner and instructions to pack (only macos exists)",
)
args = parser.parse_args()
if args.platform == "windows":
    parser.error(
        "--platform windows is reserved: there is no Windows PowerPoint runner, "
        "and Windows validation is out of scope for this build"
    )
root = Path(__file__).resolve().parents[1]
cargo = shutil.which("cargo") or str(Path.home() / ".cargo/bin/cargo")
output = args.output.resolve()
if output.exists():
    parser.error("Choose a new ZIP path; earlier evidence must not be overwritten")
output.parent.mkdir(parents=True, exist_ok=True)

with tempfile.TemporaryDirectory(prefix="glassslides-native-powerpoint-") as temporary:
    top = Path(temporary) / "GlassSlides-macOS-PowerPoint"
    bundle = top / "bundle"
    subprocess.run([
        cargo, "run", "--locked", "--quiet", "--manifest-path", str(root / "Cargo.toml"),
        "-p", "glassslides-core", "--example", "native_bundle", "--", str(bundle),
    ], check=True, stdout=subprocess.DEVNULL)
    shutil.copy(root / "scripts" / "macos-powerpoint.sh", top)
    shutil.copy(root / "LICENSE", top)
    shutil.copy(root / "docs" / "native-powerpoint.md", top / "README.md")

    manifest = json.loads((bundle / "source-manifest.json").read_text())
    listed = {entry["file"]: entry["sha256"] for entry in manifest}
    written = {path.name for path in bundle.iterdir()} - {"source-manifest.json"}
    if written != set(listed):
        raise SystemExit(f"Bundle files and manifest differ: {sorted(written ^ set(listed))}")
    for name, sha256 in listed.items():
        if hashlib.sha256((bundle / name).read_bytes()).hexdigest() != sha256:
            raise SystemExit(f"{name} does not match its manifest SHA-256")
    readme = (top / "README.md").read_text()
    documented = set(re.findall(r"^\| `([^`]+\.ppt[xm])` \|", readme, re.MULTILINE))
    if documented != set(listed):
        raise SystemExit(
            f"The instructions' table and the bundle differ: {sorted(documented ^ set(listed))}"
        )

    if not os.access(top / "macos-powerpoint.sh", os.X_OK):
        raise SystemExit("scripts/macos-powerpoint.sh is not executable")

    with zipfile.ZipFile(output, "x", zipfile.ZIP_DEFLATED) as archive:
        for path in sorted(top.rglob("*")):
            if path.is_file():
                archive.write(path, path.relative_to(top.parent))
    problem = None
    with zipfile.ZipFile(output) as archive:
        if archive.testzip() is not None:
            problem = "ZIP integrity failure"
        for name, sha256 in listed.items():
            data = archive.read(f"{top.name}/bundle/{name}")
            if hashlib.sha256(data).hexdigest() != sha256:
                problem = f"{name} changed inside the ZIP"
    if problem:
        output.unlink()
        raise SystemExit(f"{problem}; removed {output}")
print(f"Verified {len(listed)} bundle files (macos, NOT RUN in PowerPoint): {output}")
