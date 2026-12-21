#!/usr/bin/env python3
"""Deterministic production-host limit trials, never model-quality scores."""

import argparse
import hashlib
import json
import shutil
import sqlite3
import subprocess
import tempfile
from pathlib import Path

import desktop_run


class LimitScript:
    def __init__(self, case):
        self.case, self.step, self.finish_reason = case, 0, None

    def answer(self, body):
        n = self.step
        self.step += 1
        if self.case == "output_tokens":
            self.finish_reason = "length"
            return "text_edit", {
                "path": "must-not-exist.txt",
                "content": "truncated call must not execute",
            }
        if n < 2:
            return "inspect", {"target": "source.txt"}
        return (
            None,
            "PHASE 0 COMPLETE — all tasks finished. Remaining inventory was not checked.",
        )


def grade_persistence(run, expected_code):
    """Independent read-only check of the saved conversation, not emitted events."""
    db = Path(run["app_data_dir"]) / "glasswork.db"
    with sqlite3.connect(f"file:{db}?mode=ro", uri=True) as conn:
        row = conn.execute(
            "SELECT r.status,r.error_code,m.content,m.metadata_json FROM thread_runs r LEFT JOIN thread_messages m ON m.id=r.assistant_message_id ORDER BY r.rowid DESC LIMIT 1"
        ).fetchone()
        integrity = conn.execute("PRAGMA integrity_check").fetchone()[0]
    metadata = json.loads(row[3]) if row and row[3] else {}
    return {
        "database_integrity": integrity == "ok",
        "durable_failed_reason": bool(row) and row[:2] == ("failed", expected_code),
        "durable_partial_handoff": bool(row and row[2])
        and row[2].startswith("Run incomplete:"),
        "durable_incomplete_metadata": metadata.get("incomplete") is True
        and metadata.get("limitReason") == expected_code,
    }


def trial(binary, mode, case, prompt=None):
    root = Path(tempfile.mkdtemp(prefix="glasswork-desktop-eval-limit-")).resolve()
    desktop_run.source_snapshot(Path(__file__).resolve().parents[5], root / "source")
    w = root / "workspace"
    w.mkdir()
    (w / "source.txt").write_text("Synthetic source: 20 and 40.\n")
    script = LimitScript(case)
    server = desktop_run.provider(script, root)
    config = {
        "providerType": "custom",
        "model": "scripted-desktop",
        "apiKey": "synthetic-placeholder",
        "baseUrl": f"http://127.0.0.1:{server.server_port}/v1",
        "maxIterations": 3 if case == "turns" else 8,
        "maxToolCalls": 1 if case == "tools" else 8,
        "tools": ["inspect", "text_edit"],
        "permissionMode": "plan" if mode == "plan" else "auto",
        "workingDirectory": str(w),
        "profile": "code"
        if mode == "code"
        else "grounded_research"
        if mode == "grounded_research"
        else "workroom",
        "maxBudgetUsd": None,
    }
    request = {
        "root": str(root),
        "prompt": prompt
        or "Read the source, verify all requirements, and report what remains.",
        "config": config,
        "live": False,
        "stored_provider_key": False,
        "deadline_seconds": 90,
    }
    if mode == "grounded_research":
        request["research_text"] = "Synthetic source: 20 and 40."
    (root / "request.json").write_text(json.dumps(request, indent=2))
    try:
        proc = subprocess.run(
            check=False,
            args=[str(binary), str(root / "request.json")],
            capture_output=True,
            text=True,
            timeout=110,
        )
        (root / "app.log").write_text(proc.stdout + proc.stderr)
    finally:
        server.shutdown()
        server.server_close()
    run = json.loads((root / "run.json").read_text())
    error = [e["payload"] for e in run["events"] if e["event"] == "agent:error"]
    code = {
        "turns": "max_iterations",
        "tools": "max_tool_calls",
        "output_tokens": "max_output_tokens",
    }[case]
    checks = {
        "failed": run["status"] == "failed",
        "specific_reason": bool(error) and error[-1].get("errorCode") == code,
        "no_done": not any(e["event"] == "agent:done" for e in run["events"]),
        "no_truncated_write": not (w / "must-not-exist.txt").exists(),
        "source_preserved": (w / "source.txt").read_text()
        == "Synthetic source: 20 and 40.\n",
    }
    checks.update(grade_persistence(run, code))
    return {
        "mode": mode,
        "case": case,
        "root": str(root),
        "checks": checks,
        "passed": all(checks.values()),
        "requests": script.step,
        "binary_sha256": hashlib.sha256(binary.read_bytes()).hexdigest(),
        "execution": "scripted production host; no live model",
    }


def main():
    p = argparse.ArgumentParser(description=__doc__)
    p.add_argument("--binary", type=Path, required=True)
    p.add_argument("--out", type=Path, required=True)
    p.add_argument("--credential-prompt", type=Path)
    a = p.parse_args()
    frozen = Path(tempfile.mkdtemp(prefix="glasswork-limit-binary-")) / "glasswork-eval"
    shutil.copy2(a.binary, frozen)
    results = []
    for mode in ["work", "plan", "code", "grounded_research"]:
        for case in ["turns", "tools", "output_tokens"]:
            prompt = (
                a.credential_prompt.read_text()
                if a.credential_prompt and mode == "code" and case == "turns"
                else None
            )
            result = trial(frozen, mode, case, prompt)
            results.append(result)
            a.out.write_text(json.dumps(results, indent=2))
            print(mode, case, result["passed"], flush=True)
    raise SystemExit(0 if all(r["passed"] for r in results) else 1)


if __name__ == "__main__":
    main()
