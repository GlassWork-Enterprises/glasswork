"""Reconstructable Git source provenance shared by local evaluation runners.

Records HEAD plus its binary patch and nonignored untracked source bytes.
It never attests that a separately supplied executable was built from them.
"""

import hashlib
import json
import os
import subprocess
from pathlib import Path


def snapshot(repo: Path, destination: Path):
    repo, destination = repo.resolve(), destination.resolve()
    destination.mkdir(parents=True, exist_ok=False)

    def git(*args):
        return subprocess.check_output(["git", *args], cwd=repo)

    head = git("rev-parse", "HEAD").decode().strip()
    patch = git("diff", "--binary", "HEAD", "--")
    (destination / "source.patch").write_bytes(patch)
    untracked = [
        os.fsdecode(name)
        for name in git("ls-files", "--others", "--exclude-standard", "-z").split(b"\0")
        if name
    ]
    files = {}
    for name in untracked:
        path = repo / name
        if (
            path.name == ".env"
            or path.name.startswith(".env.")
            or path.suffix.lower() in {".pem", ".key", ".p12", ".pfx"}
        ):
            raise ValueError(f"refusing to archive possible credential file: {name}")
        if path.is_symlink():
            files[name] = {"kind": "symlink", "target": os.readlink(path)}
            continue
        data = path.read_bytes()
        saved = destination / "untracked" / name
        saved.parent.mkdir(parents=True, exist_ok=True)
        saved.write_bytes(data)
        files[name] = {
            "kind": "file",
            "sha256": hashlib.sha256(data).hexdigest(),
            "executable": bool(path.stat().st_mode & 0o111),
        }
    manifest = {
        "schema_version": 1,
        "head": head,
        "patch_sha256": hashlib.sha256(patch).hexdigest(),
        "untracked": files,
        "note": "HEAD + binary patch + untracked bytes/links; executable build is separately identified, not attested",
    }
    (destination / "manifest.json").write_text(json.dumps(manifest, indent=2) + "\n")
    return manifest
