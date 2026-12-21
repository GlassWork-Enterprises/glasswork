#!/usr/bin/env python3
"""Build a relocated source distribution; no GlassWork source tree is available."""
from pathlib import Path
import shutil
import subprocess
import tempfile
root = Path(__file__).resolve().parents[1]
cargo = shutil.which("cargo") or str(Path.home() / ".cargo/bin/cargo")
with tempfile.TemporaryDirectory(prefix="glassdocx-isolation-") as temporary:
    target = Path(temporary) / "glassdocx"
    shutil.copytree(root, target, ignore=shutil.ignore_patterns("target", "node_modules", ".git", "dist"))
    subprocess.run([cargo, "test", "--locked", "--workspace", "--manifest-path", str(target / "Cargo.toml")], check=True)
    subprocess.run([cargo, "run", "--locked", "--manifest-path", str(target / "examples/consumer/Cargo.toml")], check=True)
print("Relocated SDK workspace and independent consumer passed.")
