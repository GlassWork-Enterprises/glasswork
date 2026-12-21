"""The relocated layout the isolation and package checks build from.

glassslides-core reaches exactly one path package outside this workspace:
glass-opc. glass-opc inherits its version, licence and dependency versions
from the GlassDocx workspace manifest, so that manifest travels with it; the
other GlassDocx members do not. Adding a path dependency means adding it here
on purpose, or the isolation check fails.
"""
import json
from pathlib import Path
import shutil
import subprocess

SLIDES = Path(__file__).resolve().parents[1]
PACKAGES = SLIDES.parent
# Path package name -> the files it needs, relative to packages/.
EXTERNAL = {"glass-opc": ["glassdocx/crates/glass-opc", "glassdocx/Cargo.toml"]}
IGNORED = shutil.ignore_patterns("target", "node_modules", ".git", "__pycache__")


def cargo():
    return shutil.which("cargo") or str(Path.home() / ".cargo/bin/cargo")


def relocate(destination):
    """Copy the slides workspace and EXTERNAL's files, nothing else, into
    destination at the same relative paths; return the slides copy."""
    shutil.copytree(SLIDES, destination / SLIDES.name, ignore=IGNORED)
    for paths in EXTERNAL.values():
        for relative in paths:
            source = PACKAGES / relative
            target = destination / relative
            target.parent.mkdir(parents=True, exist_ok=True)
            if source.is_dir():
                shutil.copytree(source, target, ignore=IGNORED)
            else:
                shutil.copy2(source, target)
    return destination / SLIDES.name


def path_packages(manifest):
    """Each path (non-registry) package the manifest resolves: name -> directory."""
    metadata = json.loads(subprocess.check_output([cargo(), "metadata", "--locked", "--format-version", "1", "--manifest-path", str(manifest)]))
    return {item["name"]: Path(item["manifest_path"]).resolve().parent for item in metadata["packages"] if item["source"] is None}
