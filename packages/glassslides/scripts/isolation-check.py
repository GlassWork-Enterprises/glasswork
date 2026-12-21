#!/usr/bin/env python3
"""Build and test the slides workspace relocated with only glass-opc and the
GlassDocx workspace manifest it inherits from; no other GlassWork source is
present."""
from pathlib import Path
import subprocess
import sys
import tempfile

from relocate import EXTERNAL, SLIDES, cargo, path_packages, relocate

CONSUMER = Path("examples/consumer/Cargo.toml")


def fail(message):
    print(message, file=sys.stderr)
    sys.exit(1)


outside = {name for name, directory in path_packages(SLIDES / "Cargo.toml").items() if not directory.is_relative_to(SLIDES)}
if outside != set(EXTERNAL):
    fail(f"glassslides reaches path packages outside its workspace {sorted(outside)}; only {sorted(EXTERNAL)} is permitted (scripts/relocate.py)")

with tempfile.TemporaryDirectory(prefix="glassslides-isolation-") as temporary:
    root = Path(temporary).resolve()
    copy = relocate(root)
    for manifest in [copy / "Cargo.toml", copy / CONSUMER]:
        for name, directory in path_packages(manifest).items():
            if not directory.is_relative_to(root):
                fail(f"{name} resolves to {directory}, outside the relocated copy")
    subprocess.run([cargo(), "test", "--locked", "--workspace", "--all-features", "--manifest-path", str(copy / "Cargo.toml")], check=True)
    subprocess.run([cargo(), "run", "--locked", "--manifest-path", str(copy / CONSUMER)], check=True)
print(f"Relocated slides workspace with only {', '.join(sorted(EXTERNAL))} beside it: tests and independent consumer passed.")
