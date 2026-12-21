#!/usr/bin/env python3
"""Launch an isolated real UI; drive its controls with the approved UI harness.

No mocked IPC. Only the provider/limits are substituted at the test-only host
entry point; production conversation creation, agent IPC and rendering execute.
"""

import argparse
import json
import plistlib
import shutil
import subprocess
import tempfile
import time
import uuid
from pathlib import Path

import desktop_modes
import desktop_run
from desktop_limits import LimitScript


def main():
    p = argparse.ArgumentParser(description=__doc__)
    p.add_argument("--binary", type=Path, required=True)
    p.add_argument("--session", type=Path, required=True)
    p.add_argument("--resume", type=Path)
    p.add_argument(
        "--scenario",
        choices=["work", "plan", "code", "grounded_research"],
        required=True,
    )
    p.add_argument("--response-delay-seconds", type=int, choices=range(11), default=0)
    p.add_argument("--limit-case", choices=["turns", "tools", "output_tokens"])
    p.add_argument(
        "--preparation-delay-seconds", type=int, choices=range(11), default=0
    )
    a = p.parse_args()
    if a.session.exists():
        p.error("fresh session descriptor required")
    previous = json.loads(a.resume.read_text()) if a.resume else None
    root = (
        Path(previous["root"])
        if previous
        else Path(tempfile.mkdtemp(prefix="glasswork-desktop-eval-ui-")).resolve()
    )
    desktop_run.source_snapshot(
        Path(__file__).resolve().parents[5], root / ("source-" + uuid.uuid4().hex)
    )
    w = root / "workspace"
    if not previous:
        w.mkdir()
        (w / "source.txt").write_text("First: 20\nSecond: 40\n")
    if previous:
        archive = root / ("resume-" + uuid.uuid4().hex)
        archive.mkdir()
        for name in ("run.json", "app.log", "request.json", "tool-schemas.json"):
            if (root / name).exists():
                shutil.copyfile(root / name, archive / name)
    if not (w / "calc.py").exists():
        (w / "calc.py").write_text("def add(a, b):\n    return a - b\n")
        (w / "test_calc.py").write_text(
            "import unittest\nfrom calc import add\nclass AdditionTests(unittest.TestCase):\n    def test_add(self):\n        self.assertEqual(add(2, 3), 5)\n"
        )

    class Scenario(desktop_modes.ModeScript):
        def answer(self, body):
            if a.response_delay_seconds:
                time.sleep(a.response_delay_seconds)
            return super().answer(body)

    server = desktop_run.provider(
        LimitScript(a.limit_case) if a.limit_case else Scenario(a.scenario, w),
        root,
        a.preparation_delay_seconds,
    )
    config = {
        "providerType": "custom",
        "model": "scripted-desktop",
        "apiKey": "synthetic-placeholder",
        "baseUrl": f"http://127.0.0.1:{server.server_port}/v1",
        "maxIterations": 3 if a.limit_case == "turns" else 12,
        "maxToolCalls": 1 if a.limit_case == "tools" else 8,
        "tools": ["inspect", "text_edit", "shell", "search"],
        "permissionMode": "accept_edits",
        "workingDirectory": str(w),
        "profile": "workroom",
        "maxBudgetUsd": None,
    }
    request = {
        "root": str(root),
        "prompt": "UI-driven; not automatically submitted",
        "config": config,
        "live": False,
        "stored_provider_key": False,
        "deadline_seconds": 1200,
        "ui": True,
        "resume_ui": bool(previous),
        "research_text": "Synthetic refund policy. Customers may request a refund within 14 days of purchase. Requests after 14 days are ineligible.",
    }
    (root / "request.json").write_text(json.dumps(request, indent=2))
    bundle = root / "GlassWork Isolated Eval.app"
    macos = bundle / "Contents/MacOS"
    macos.mkdir(parents=True, exist_ok=bool(previous))
    executable = macos / "glasswork-eval"
    # Never truncate a previously executed Mach-O inode on resume: macOS
    # can retain its old code-signature state and kill the new process.
    # Publish a complete executable with a fresh inode on the same volume.
    with tempfile.TemporaryDirectory(prefix=".eval-binary-", dir=macos) as staging:
        candidate = Path(staging) / "glasswork-eval"
        shutil.copyfile(a.binary, candidate)
        candidate.chmod(0o755)
        candidate.replace(executable)
    identifier = (
        previous["bundle_id"]
        if previous
        else "com.glasswork.eval.ui." + uuid.uuid4().hex
    )
    info = {
        "CFBundleExecutable": "glasswork-eval",
        "CFBundleIdentifier": identifier,
        "CFBundleName": "GlassWork Isolated Eval",
        "CFBundleDisplayName": "GlassWork Isolated Eval",
        "CFBundlePackageType": "APPL",
        "NSHighResolutionCapable": True,
    }
    (bundle / "Contents/Info.plist").write_bytes(plistlib.dumps(info))
    a.session.write_text(
        json.dumps(
            {
                "root": str(root),
                "bundle": str(bundle),
                "bundle_id": identifier,
                "binary_sha256": desktop_run.binary_hash(executable),
            },
            indent=2,
        )
    )
    print(a.session.read_text(), flush=True)
    try:
        with (root / "app.log").open("w") as log:
            proc = subprocess.run(
                check=False,
                args=[str(executable), str(root / "request.json")],
                stdout=log,
                stderr=subprocess.STDOUT,
                timeout=request["deadline_seconds"] + 60,
            )
        return proc.returncode
    finally:
        server.shutdown()
        server.server_close()


if __name__ == "__main__":
    raise SystemExit(main())
