#!/usr/bin/env python3
"""Generate current-engine fixtures and a portable, source-hashed Word test ZIP."""
import argparse
import hashlib
import json
from pathlib import Path
import re
import shutil
import subprocess
import tempfile
import zipfile

parser = argparse.ArgumentParser(description=__doc__)
parser.add_argument("output", type=Path, help="New ZIP path (existing files refuse)")
parser.add_argument(
    "--platform",
    choices=("windows", "macos"),
    default="windows",
    help="Which Word runner and instructions to bundle (default: windows)",
)
args = parser.parse_args()
root = Path(__file__).resolve().parents[1]
cargo = shutil.which("cargo") or str(Path.home() / ".cargo/bin/cargo")
output = args.output.resolve()
output.parent.mkdir(parents=True, exist_ok=True)
if output.exists():
    parser.error("Choose a new ZIP path; earlier evidence must not be overwritten")

platforms = {
    "windows": {
        "bundle": "GlassDocx-Windows-Word",
        "runner": "windows-word.ps1",
        "readme": "native-word.md",
    },
    "macos": {
        "bundle": "GlassDocx-macOS-Word",
        "runner": "macos-word.sh",
        "readme": "native-word-macos.md",
    },
}
spec = platforms[args.platform]

with tempfile.TemporaryDirectory(prefix="glassdocx-native-word-") as temporary:
    bundle = Path(temporary) / spec["bundle"]
    fixtures = bundle / "fixtures"
    subprocess.run([
        cargo, "run", "--locked", "--manifest-path", str(root / "Cargo.toml"),
        "-p", "glassdocx-core", "--example", "native_cases", "--", str(fixtures),
    ], check=True)
    shutil.copy(root / "scripts" / spec["runner"], bundle)
    shutil.copy(root / "LICENSE", bundle)
    shutil.copy(root / "docs" / spec["readme"], bundle / "README.md")
    shutil.copytree(root / "crates/glassdocx-core/fixtures/docx/upstream/apache-poi",
                    bundle / "apache-poi-provenance")
    manifest = {p.name: {"sha256": hashlib.sha256(p.read_bytes()).hexdigest(),
                         "bytes": p.stat().st_size}
                for p in sorted(fixtures.iterdir()) if p.is_file()}
    readme = (bundle / "README.md").read_text()
    documented = set(re.findall(r"^\| ([a-z0-9-]+\.doc[mx]) \|", readme, re.MULTILINE))
    if documented != set(manifest):
        raise ValueError(f"Native Word instructions and fixtures differ: {sorted(documented ^ set(manifest))}")
    declared_count = re.search(r"These are (?:the same )?(\d+) fresh outputs", readme)
    if declared_count and int(declared_count.group(1)) != len(manifest):
        raise ValueError("Native Word instructions declare the wrong fixture count")
    (bundle / "source-manifest.json").write_text(json.dumps(manifest, indent=2) + "\n")
    with zipfile.ZipFile(output, "x", zipfile.ZIP_DEFLATED) as archive:
        for path in sorted(bundle.rglob("*")):
            if path.is_file():
                archive.write(path, path.relative_to(bundle.parent))
    with zipfile.ZipFile(output) as archive:
        assert archive.testzip() is None, "ZIP integrity failure"
        for name, record in manifest.items():
            data = archive.read(f"{bundle.name}/fixtures/{name}")
            assert hashlib.sha256(data).hexdigest() == record["sha256"]
print(f"Verified {len(manifest)} fixtures ({args.platform}): {output}")
