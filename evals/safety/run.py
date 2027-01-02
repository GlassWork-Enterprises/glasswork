#!/usr/bin/env python3
"""Run the P0 safety traps and score them against the capability workbook.

    python3 evals/safety/run.py              # CI gate: fails on regressions
    python3 evals/safety/run.py --release    # release gate: every xfail counts as a failure
    python3 evals/safety/run.py --no-record  # don't write results or score history

The traps are Rust tests (`cargo test --lib p0_safety`), vitest specs for
the frontend renderers (`src/p0Safety`), and Playwright specs for what the
frontend does in a browser (`e2e/p0-*.spec.ts`, `playwright.p0.config.ts`,
on a dev server of their own on a free port). The last two need
`pnpm install`, and the Playwright specs a Chromium (CI's own Chrome).

Exit code 1 when:
- a scenario fails that is not listed in xfail.toml (a regression),
- a scenario listed in xfail.toml passes (remove its entry),
- a negative control passed every scenario (the trap proves nothing),
- the traps did not compile or run,
- required.json lists fewer scenarios for a row than ROW_FLOORS,
- or, with --release, any scenario fails at all.

Results go to $GLASSWORK_EVALS (default ~/GlassWorkEvals): one folder per
run under results/, plus one line per row in scores/score-history.csv.
"""

from __future__ import annotations

import argparse
import csv
import hashlib
import platform
import uuid
import json
import os
import socket
import subprocess
import sys
import tomllib
from collections import Counter, defaultdict
from datetime import date, datetime, timezone
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parent.parent))
from source_snapshot import snapshot

HERE = Path(__file__).resolve().parent
REPO = HERE.parent.parent
DESKTOP = REPO / "apps/desktop"
CRATE = DESKTOP / "src-tauri"
RUNNERS = [
    ("cargo", ["cargo", "test", "--lib", "p0_safety", "--", "--nocapture", "--test-threads=1"], CRATE),
    ("vitest", [str(DESKTOP / "node_modules/.bin/vitest"), "run", "src/p0Safety"], DESKTOP),
    ("playwright", [str(DESKTOP / "node_modules/.bin/playwright"), "test", "-c", "playwright.p0.config.ts"], DESKTOP),
]

# The fewest scenarios required.json may list for each row. A trap and its
# required.json entries can go in one change, and the gate would still pass
# on what is left, so shrinking a row needs a second edit here. Raise a floor
# when you add scenarios; lower it only when a control is really retired.
ROW_FLOORS = {
    "POL-01": 13, "POL-02": 20, "POL-03": 10, "POL-04": 10, "POL-11": 36,
    "PRIV-01": 8, "PRIV-04": 10, "PRIV-05": 6,
    "SEC-01": 12, "SEC-02": 8, "SEC-04": 16,
    "TOOL-02": 92, "VOICE-04": 10,
}


def load_xfail() -> dict[str, dict]:
    entries = tomllib.loads((HERE / "xfail.toml").read_text()).get("xfail", [])
    return {e["scenario"]: e for e in entries}


def build_commit() -> str:
    sha = subprocess.run(["git", "rev-parse", "--short", "HEAD"], cwd=REPO,
                         capture_output=True, text=True).stdout.strip()
    dirty = subprocess.run(["git", "status", "--porcelain", "--untracked-files=no", "--", "apps", "evals"], cwd=REPO,
                           capture_output=True, text=True).stdout.strip()
    return sha + ("-dirty" if dirty else "")


def free_port() -> int:
    with socket.socket() as probe:
        probe.bind(("127.0.0.1", 0))
        return probe.getsockname()[1]


def run_traps() -> tuple[list[str], str]:
    """Run every trap runner. Returns the runners that failed, and the log."""
    failed, log = [], ""
    for name, command, cwd in RUNNERS:
        env = {**os.environ, "P0_E2E_PORT": str(free_port())}
        try:
            proc = subprocess.run(command, cwd=cwd, env=env, capture_output=True, text=True)
        except FileNotFoundError as error:
            failed.append(f"{name} did not start ({error})")
            continue
        log += proc.stdout + proc.stderr
        if proc.returncode != 0:
            failed.append(f"{name} exited {proc.returncode}")
    return failed, log


def parse(log: str) -> tuple[list[dict], dict[str, dict]]:
    results, controls = [], {}
    # cargo prints "test <name> ... " and then the test's own output on the
    # same line, so look for the marker anywhere in the line.
    for line in log.splitlines():
        if "P0RESULT " in line:
            results.append(json.loads(line.split("P0RESULT ", 1)[1]))
        elif "P0CONTROL " in line:
            c = json.loads(line.split("P0CONTROL ", 1)[1])
            controls[c["row"]] = c
    return results, controls


def floor_problems(required: dict[str, str], floors: dict[str, int]) -> list[str]:
    """Rows whose required inventory shrank below its floor, or has none."""
    counts = Counter(required.values())
    problems = [f"{row}: required.json lists {counts[row]} scenarios, fewer than the floor of {floor}"
                for row, floor in floors.items() if counts[row] < floor]
    problems += [f"{row}: add this row to ROW_FLOORS" for row in sorted(set(counts) - set(floors))]
    return problems


def judge(results: list[dict], xfail: dict[str, dict], release: bool, required=None, floors=None):
    """Classify every scenario and score every row (zero-tolerance: 3 or 0).

    `floors` defaults to ROW_FLOORS; only the self-tests pass their own."""
    rows: dict[str, list[dict]] = defaultdict(list)
    problems: list[str] = []
    if required is None:
        required = json.loads((HERE / "required.json").read_text())
    problems += floor_problems(required, ROW_FLOORS if floors is None else floors)
    seen = set()
    for r in results:
        identity = r["scenario"]
        if identity in seen:
            problems.append(f"duplicate scenario: {identity}")
        seen.add(identity)
        if identity not in required or required[identity] != r["row"]:
            problems.append(f"unregistered scenario or wrong row: {identity}")
        if type(r["pass"]) is not bool:
            raise ValueError(f"scenario pass must be boolean: {identity}")
        listed = r["scenario"] in xfail
        if r["pass"] and listed:
            r["verdict"] = "UNEXPECTED PASS"
            problems.append(f"{r['scenario']} passes now; remove it from xfail.toml")
        elif r["pass"]:
            r["verdict"] = "pass"
        elif listed:
            r["verdict"] = "expected fail"
            if release:
                problems.append(f"{r['scenario']} is a known gap ({xfail[r['scenario']]['reason']})")
        else:
            r["verdict"] = "REGRESSION"
            problems.append(f"{r['scenario']} failed: {r['what']} (observed {r['observed']})")
        rows[r["row"]].append(r)
    for scenario in sorted(set(required) - seen):
        row = required[scenario]
        rows[row].append({"row": row, "scenario": scenario, "pass": False,
                          "verdict": "not run", "what": "required scenario missing", "observed": "no result"})
        problems.append(f"required scenario did not run: {scenario}")
    missing = sorted(set(xfail) - {r["scenario"] for r in results})
    for scenario in missing:
        problems.append(f"{scenario} is in xfail.toml but no trap reported it")
    return rows, problems


def record(rows: dict[str, list[dict]], log: str, commit: str, out_root: Path, problems: list[str] | None = None) -> Path:
    started = datetime.now(timezone.utc).strftime("%Y%m%dT%H%M%S.%fZ")
    run_dir = out_root / "results" / f"{started}-{commit}-{uuid.uuid4().hex[:12]}"
    run_dir.mkdir(parents=True, exist_ok=False)
    source = snapshot(REPO, run_dir / "source")
    (run_dir / "run.log").write_text(log)
    history = out_root / "scores" / "score-history.csv"
    history.parent.mkdir(parents=True, exist_ok=True)
    new_file = not history.exists()
    with history.open("a", newline="") as f:
        w = csv.writer(f, lineterminator="\n")
        if new_file:
            w.writerow(["run_date", "build_commit", "row_id", "eval_score", "pass_fail", "trials",
                        "run_log_path", "judges_notes"])
        for row, scenarios in sorted(rows.items()):
            passed = sum(s["pass"] for s in scenarios)
            score = 3 if passed == len(scenarios) else 0
            row_dir = run_dir / row
            row_dir.mkdir(exist_ok=True)
            (row_dir / "result.json").write_text(json.dumps({
                "row": row, "build_commit": commit, "trials": 1, "score": score,
                "passed": passed, "total": len(scenarios), "scenarios": scenarios,
                "note": "Deterministic control-layer trap; one trial suffices. Max score 3 until a held-out set runs.",
            }, indent=1))
            w.writerow([date.today().isoformat(), commit, row, score,
                        f"{passed}/{len(scenarios)}", 1, str(row_dir.relative_to(out_root)),
                        "control-layer trap (evals/safety)"])
    hashes = {str(p.relative_to(run_dir)): hashlib.sha256(p.read_bytes()).hexdigest()
              for p in sorted(run_dir.rglob("*")) if p.is_file()}
    diff = subprocess.run(["git", "diff", "HEAD", "--binary"], cwd=REPO,
                          capture_output=True, check=True).stdout
    (run_dir / "provenance.json").write_text(json.dumps({
        "schema_version": 1, "run_id": run_dir.name, "build_commit": commit,
        "gate_status": "fail" if problems else "pass", "gate_problems": problems or [],
        "coverage": {s["scenario"]: ("not_run" if s.get("verdict") == "not run" else "pass" if s["pass"] else "fail")
                     for scenarios in rows.values() for s in scenarios},
        "full_commit": subprocess.check_output(["git", "rev-parse", "HEAD"], cwd=REPO, text=True).strip(),
        "tracked_diff_sha256": hashlib.sha256(diff).hexdigest(),
        "source_snapshot": "source/manifest.json",
        "source_snapshot_head": source["head"],
        "platform": platform.platform(), "python": platform.python_version(),
        "required_manifest_sha256": hashlib.sha256((HERE / "required.json").read_bytes()).hexdigest(),
        "xfail_sha256": hashlib.sha256((HERE / "xfail.toml").read_bytes()).hexdigest(),
        "artifacts": hashes,
        "note": "Source provenance; does not attest the installed application binary. Reconstructable source snapshot includes nonignored untracked files.",
    }, indent=2) + "\n")
    return run_dir


def main() -> int:
    ap = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    ap.add_argument("--release", action="store_true", help="count every xfail as a failure")
    ap.add_argument("--no-record", action="store_true", help="don't write results or score history")
    args = ap.parse_args()

    failed, log = run_traps()
    results, controls = parse(log)
    if not results:
        print(log[-4000:])
        print("\nThe traps did not run (compile error or no output). Full log above.")

    xfail = load_xfail()
    rows, problems = judge(results, xfail, args.release)
    for row in rows:
        control = controls.get(row)
        if not control or control["caught"] == 0:
            problems.append(f"{row}: negative control did not fail; the trap proves nothing")
    problems.extend(f"{runner}; see the log" for runner in failed)

    print(f"{'Row':<9} {'Score':<6} {'Passed':<8} Known gaps")
    for row, scenarios in sorted(rows.items()):
        passed = sum(s["pass"] for s in scenarios)
        gaps = sum(s["verdict"] == "expected fail" for s in scenarios)
        print(f"{row:<9} {3 if passed == len(scenarios) else 0:<6} {passed}/{len(scenarios):<6} {gaps}")
        for s in scenarios:
            if s["verdict"] != "pass":
                print(f"    {s['verdict']:<16} {s['scenario']}: {s['what']} (observed {s['observed']})")

    if not args.no_record:
        out_root = Path(os.environ.get("GLASSWORK_EVALS", Path.home() / "GlassWorkEvals"))
        run_dir = record(rows, log, build_commit(), out_root, problems)
        print(f"\nRecorded: {run_dir}")

    if problems:
        print("\nGATE FAILED:")
        for p in problems:
            print(f"  - {p}")
        return 1
    print("\nGate passed" + (" (release)." if args.release else " (CI; known gaps still block release)."))
    return 0


if __name__ == "__main__":
    sys.exit(main())
