#!/usr/bin/env python3
"""Check what a published glassslides-core would ship, offline.

The library must build from exactly the packaged file set: a relocated copy
deletes every core file `cargo package --list` leaves out, and every other
file of the slides workspace except its manifest and lockfile, then compiles
the library from what remains. Every file an `include_bytes!` or
`include_str!` reads, including macro-built paths and paths that climb out
of the crate, so comes from the compiler, not a hand-written list. Legal
files and every license file the NOTICE names must ship; test fixtures,
tests and the native bundle generator must not.

Not covered: an include of the slides workspace manifest or lockfile, or of
glass-opc and the GlassDocx manifest it inherits from, which the build
needs beside the core.

A verifying `cargo package` cannot run until glass-opc is on a registry, so
this check never runs one.
"""
import io
import re
import shutil
import subprocess
import sys
import tarfile
import tempfile
from pathlib import Path

from relocate import SLIDES, cargo, relocate

CORE = Path("crates/glassslides-core")
# Entries cargo generates into the .crate rather than copying from the tree.
GENERATED = {".cargo_vcs_info.json", "Cargo.lock", "Cargo.toml.orig"}
REQUIRED = {"Cargo.toml", "LICENSE", "NOTICE", "README.md"}
EXCLUDED_DIRS = ("fixtures/", "tests/", "examples/", "native-powerpoint/")
# crates.io refuses a .crate (a gzipped tar) over 10 MiB.
MAX_CRATE_BYTES = 10 * 1024 * 1024


def fail(message):
    print(message, file=sys.stderr)
    sys.exit(1)


listing = subprocess.check_output([cargo(), "package", "--list", "--offline", "--allow-dirty", "-p", "glassslides-core", "--manifest-path", str(SLIDES / "Cargo.toml")], text=True)
packaged = {line.strip().replace("\\", "/") for line in listing.splitlines() if line.strip()}
files = packaged - GENERATED

notice = (SLIDES / CORE / "NOTICE").read_text()
cited = set(re.findall(r"assets/[A-Za-z0-9_./-]+\.[A-Za-z0-9]+", notice))
missing = sorted((REQUIRED | cited) - files)
if missing:
    fail(f"the package leaves out {missing}")
shipped_excluded = sorted(path for path in files if path.startswith(EXCLUDED_DIRS))
if shipped_excluded:
    fail(f"the package ships repository-only files {shipped_excluded}")
archive = io.BytesIO()
with tarfile.open(fileobj=archive, mode="w:gz") as tar:
    for path in sorted(files):
        tar.add(SLIDES / CORE / path, arcname=path)
size = len(archive.getvalue())
if size > MAX_CRATE_BYTES:
    fail(f"the packaged files gzip to {size} bytes, over crates.io's {MAX_CRATE_BYTES}-byte .crate limit")


def remove(path):
    if path.is_dir():
        shutil.rmtree(path)
    else:
        path.unlink()


def locked_packages(lockfile):
    return set(re.findall(r'^name = "([^"]+)"\nversion = "([^"]+)"$', lockfile.read_text(), re.MULTILINE))


with tempfile.TemporaryDirectory(prefix="glassslides-package-") as temporary:
    workspace = relocate(Path(temporary).resolve())
    # A .crate holds only the packaged files, so nothing else of the slides
    # workspace may stay beside the core: an include that climbs out of the
    # crate (to the workspace README, say) must fail here as it would for a
    # crates.io user.
    for path in workspace.iterdir():
        if path.name not in ("Cargo.toml", "Cargo.lock", "crates"):
            remove(path)
    for path in (workspace / "crates").iterdir():
        if path.name != CORE.name:
            remove(path)
    manifest = workspace / "Cargo.toml"
    text, count = re.subn(r"^members = \[[^\]]*\]$", f'members = ["{CORE.as_posix()}"]', manifest.read_text(), flags=re.MULTILINE)
    if count != 1:
        fail("the slides workspace manifest has no one-line `members = [...]` to narrow to the core")
    manifest.write_text(text)
    core = workspace / CORE
    for path in sorted(core.rglob("*"), reverse=True):
        relative = path.relative_to(core).as_posix()
        if path.is_file() and relative not in files:
            path.unlink()
        elif path.is_dir() and not any(path.iterdir()):
            path.rmdir()
    # --offline, not --locked: dropping the other members prunes the
    # lockfile. Cargo keeps every remaining locked version, which the subset
    # check below confirms.
    locked = locked_packages(workspace / "Cargo.lock")
    if not locked:
        fail("found no packages in the slides Cargo.lock")
    subprocess.run([cargo(), "check", "--offline", "--lib", "--all-features", "-p", "glassslides-core", "--manifest-path", str(manifest)], check=True)
    drifted = sorted(locked_packages(workspace / "Cargo.lock") - locked)
    if drifted:
        fail(f"building the core alone resolved versions the workspace lockfile does not pin: {drifted}")

print(f"glassslides-core packages {len(files)} files (about {size} bytes gzipped; {len(cited)} NOTICE-cited assets) and its library builds from them with nothing else of the slides workspace beside it but its manifest and lockfile.")
print("Not run: a verifying `cargo package` fails until glass-opc is published to a registry; publication is an owner action.")
