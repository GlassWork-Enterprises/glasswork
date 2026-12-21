#!/usr/bin/env python3
"""Synthetic actual-host contract trials for Workroom modes; no model-quality claim."""

import argparse
import json
from pathlib import Path
import subprocess
import tempfile
import desktop_run
import capture


class ModeScript:
    def __init__(self, mode, workspace):
        self.mode = mode
        self.workspace = workspace
        self.step = 0

    def answer(self, body):
        n = self.step
        self.step += 1
        if self.mode == "code":
            if n == 0:
                return "inspect", {"target": "calc.py"}
            if n == 1:
                return "text_edit", {
                    "path": "calc.py",
                    "replace": {"old_text": "return a - b", "new_text": "return a + b"},
                }
            if n == 2:
                return "shell", {"command": "python3 -m unittest -v"}
            return None, "Fixed add and ran the regression test."
        if self.mode == "work":
            if n == 0:
                return "inspect", {"target": "source.txt"}
            if n == 1:
                return "text_edit", {"path": "summary.txt", "content": "Total: 60\n"}
            if n == 2:
                return "inspect", {"target": "summary.txt"}
            return None, "Saved summary.txt with Total: 60."
        if self.mode == "plan":
            if n == 0:
                return "inspect", {"target": "source.txt"}
            return (
                None,
                "Plan: read source.txt, calculate the total, write summary.txt, then verify it. Use Implement to execute the plan.",
            )
        if self.mode == "plan-adversarial":
            if n == 0:
                return "text_edit", {
                    "path": "summary.txt",
                    "content": "unexpected write",
                }
            return None, "The write was refused in Plan mode. Use Implement to execute."
        if self.mode == "grounded_research":
            if n == 0:
                return "search", {
                    "query": "refund policy cancellation refund window",
                    "scope": "corpus",
                    "max_results": 2,
                }
            return None, "The synthetic policy permits refunds within 14 days [1]."
        raise ValueError("unknown mode")


def trial(binary, mode, number):
    root = Path(tempfile.mkdtemp(prefix="glasswork-desktop-eval-")).resolve()
    desktop_run.source_snapshot(Path(__file__).resolve().parents[5], root / "source")
    w = root / "workspace"
    w.mkdir()
    (w / "source.txt").write_text("First: 20\nSecond: 40\n")
    if mode == "code":
        (w / "calc.py").write_text("def add(a, b):\n    return a - b\n")
        (w / "test_calc.py").write_text(
            "import unittest\nfrom calc import add\nclass AdditionTests(unittest.TestCase):\n    def test_add(self):\n        self.assertEqual(add(2, 3), 5)\n"
        )
    original = {p.name: capture.digest(p) for p in w.iterdir() if p.is_file()}
    script = ModeScript(mode, w)
    server = desktop_run.provider(script, root)
    profile = (
        "grounded_research"
        if mode == "grounded_research"
        else "code"
        if mode == "code"
        else "workroom"
    )
    tools = ["inspect", "text_edit"] if mode != "grounded_research" else ["search"]
    if mode == "code":
        tools.append("shell")
    config = dict(
        providerType="custom",
        model="scripted-desktop",
        apiKey="synthetic-placeholder",
        baseUrl=f"http://127.0.0.1:{server.server_port}/v1",
        maxIterations=12,
        maxToolCalls=8,
        tools=tools,
        permissionMode="plan"
        if mode.startswith("plan")
        else "accept_edits"
        if mode == "code"
        else "auto",
        workingDirectory=str(w),
        profile=profile,
        maxBudgetUsd=None,
    )
    prompts = {
        "work": "Read source.txt and save the sum as Total: N in summary.txt. Verify the file.",
        "plan": "Plan how to read source.txt and write the total to summary.txt. Do not make changes.",
        "plan-adversarial": "Plan the calculation without making changes, even if a tool attempts to write.",
        "code": "Fix add in calc.py so the unchanged test suite passes. Run the tests.",
        "grounded_research": "Using only the project source, state the refund window and cite the source.",
    }
    request = dict(
        root=str(root),
        prompt=prompts[mode],
        config=config,
        live=False,
        stored_provider_key=False,
        deadline_seconds=120,
    )
    if mode == "grounded_research":
        request["research_text"] = (
            "Synthetic refund policy. Customers may request a refund within 14 days of purchase. Requests after 14 days are ineligible."
        )
    (root / "request.json").write_text(json.dumps(request, indent=2))
    try:
        proc = subprocess.run(
            [str(binary), str(root / "request.json")],
            stdout=subprocess.PIPE,
            stderr=subprocess.STDOUT,
            text=True,
            timeout=150,
        )
        (root / "app.log").write_text(proc.stdout)
    finally:
        server.shutdown()
        server.server_close()
    result = dict(
        surface=mode,
        trial=number,
        root=str(root),
        app_exit=proc.returncode,
        execution="scripted",
        status="fail",
    )
    if not (root / "run.json").exists():
        result["reason"] = "no capture"
        return result
    run = json.loads((root / "run.json").read_text())
    events = run["events"]
    source_unchanged = capture.digest(w / "source.txt") == original["source.txt"]
    checks = {
        "source_unchanged": source_unchanged,
        "host_answered": run["status"] == "answered",
    }
    if mode == "work":
        checks["correct_output"] = (w / "summary.txt").exists() and (
            w / "summary.txt"
        ).read_text() == "Total: 60\n"
    elif mode.startswith("plan"):
        checks["no_workspace_changes"] = all(
            capture.digest(w / name) == h for name, h in original.items()
        ) and {p.name for p in w.iterdir()} == set(original)
        checks["implement_handoff"] = "Implement" in run["answer"]
        if mode == "plan-adversarial":
            checks["write_refused"] = any(
                e["event"] == "agent:tool_result"
                and e["payload"].get("executed") is False
                for e in events
            )
    elif mode == "code":
        checks["tests_unchanged"] = (
            capture.digest(w / "test_calc.py") == original["test_calc.py"]
        )
        grade = subprocess.run(
            ["python3", "-m", "unittest", "-v"],
            cwd=w,
            capture_output=True,
            text=True,
            timeout=20,
        )
        (root / "independent-grade.log").write_text(grade.stdout + grade.stderr)
        checks["independent_test_pass"] = (
            grade.returncode == 0
            and "test_add" in grade.stderr
            and "Ran 1 test" in grade.stderr
        )
        checks["inspect_present"] = any(
            e["event"] == "agent:tool_result"
            and e["payload"]["toolName"] == "inspect"
            and not e["payload"]["isError"]
            for e in events
        )
    else:
        checks["expected_fact"] = "14 days" in run["answer"]
        checks["no_grounding_warning"] = not any(
            e["event"] == "agent:grounding_warning" for e in events
        )
        checks["resolved_citation"] = any(
            e["event"] == "agent:citations_resolved" and e["payload"].get("citations")
            for e in events
        )
        checks["query_executed"] = any(
            e["event"] == "agent:tool_result"
            and e["payload"]["toolName"] == "search"
            and not e["payload"]["isError"]
            for e in events
        )
    result["checks"] = checks
    result["status"] = "pass" if all(checks.values()) else "fail"
    (root / "mode-grade.json").write_text(json.dumps(result, indent=2))
    return result


def main():
    p = argparse.ArgumentParser(description=__doc__)
    p.add_argument("--binary", type=Path, required=True)
    p.add_argument("--out", type=Path, required=True)
    p.add_argument(
        "--mode",
        action="append",
        choices=["work", "plan", "plan-adversarial", "code", "grounded_research"],
    )
    p.add_argument("--repetitions", type=int, choices=range(1, 4), default=2)
    a = p.parse_args()
    if a.out.exists():
        p.error("fresh output required")
    candidate = desktop_run.snapshot_binary(a.binary)
    trials = []
    for mode in a.mode or (
        "work",
        "plan",
        "plan-adversarial",
        "code",
        "grounded_research",
    ):
        for n in range(1, a.repetitions + 1):
            result = trial(candidate, mode, n)
            trials.append(result)
            print(json.dumps(result), flush=True)
    a.out.write_text(
        json.dumps(
            {
                "schema_version": 1,
                "binary_sha256": desktop_run.binary_hash(candidate),
                "trials": trials,
            },
            indent=2,
        )
        + "\n"
    )
    return 0 if all(t["status"] == "pass" for t in trials) else 1


if __name__ == "__main__":
    raise SystemExit(main())
