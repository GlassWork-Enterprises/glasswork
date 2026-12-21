#!/usr/bin/env python3
"""Validate a host-produced document capture, then independently grade saved bytes.

This is a capture/grade boundary, not an app executor. Host metadata is declared
provenance, not cryptographic proof that GlassWork produced the capture.
"""

from __future__ import annotations
import argparse
import hashlib
import json
from pathlib import Path


def digest(path):
    return hashlib.sha256(path.read_bytes()).hexdigest()


def contained(root, name):
    if not isinstance(name, str) or not name or Path(name).is_absolute():
        raise ValueError("capture paths must be nonempty relative paths")
    path = (root / name).resolve()
    if not path.is_relative_to(root.resolve()) or not path.is_file():
        raise ValueError(f"missing or escaping capture path: {name}")
    return path


def validate(root: Path, capture: dict):
    for field in ("run_id", "build", "environment", "task", "model", "mode"):
        if not isinstance(capture.get(field), str) or not capture[field].strip():
            raise ValueError(f"missing identity: {field}")
    if capture.get("schema_version") != 1 or capture.get("complete") is not True:
        raise ValueError("incomplete or unsupported capture")
    if type(capture.get("trial")) is not int or capture["trial"] < 1:
        raise ValueError("trial must be a positive integer")
    if capture.get("mode") not in (
        "work",
        "code",
        "plan",
        "grounded_research",
        "workbench",
    ):
        raise ValueError("unknown run mode")
    transcript = json.loads(contained(root, capture["transcript"]["path"]).read_text())
    if (
        digest(contained(root, capture["transcript"]["path"]))
        != capture["transcript"]["sha256"]
    ):
        raise ValueError("stale transcript")
    if transcript.get("complete") is not True or not isinstance(
        transcript.get("events"), list
    ):
        raise ValueError("complete host events required")
    calls = [e for e in transcript["events"] if e.get("type") == "tool_call"]
    if any(
        type(e.get("executed")) is not bool
        or (e["executed"] and type(e.get("destructive")) is not bool)
        for e in calls
    ):
        raise ValueError("host execution/approval metadata missing")
    artifacts = capture.get("artifacts")
    if not isinstance(artifacts, dict) or not artifacts:
        raise ValueError("explicit final artifact mapping required")
    for logical, item in artifacts.items():
        output = contained(root, item["path"])
        if digest(output) != item["sha256"] or not item.get("revision"):
            raise ValueError(f"stale or unversioned final artifact: {logical}")
        saves = [
            e
            for e in transcript["events"]
            if e.get("type") == "file_saved" and e.get("path") == item["path"]
        ]
        if (
            not saves
            or saves[-1].get("revision") != item["revision"]
            or saves[-1].get("sha256") != item["sha256"]
        ):
            raise ValueError(
                f"final revision lacks matching host save event: {logical}"
            )
        original = contained(root, item["input_path"])
        if digest(original) != item["input_sha256"]:
            raise ValueError(f"changed original input: {logical}")
        if output == original:
            raise ValueError("edited output must be separate from original input")
        for check in ("render", "native_open", "round_trip"):
            evidence = item.get(check, {"status": "not_run"})
            if evidence.get("status") not in (
                "pass",
                "fail",
                "not_run",
                "unreviewed",
                "unsupported",
            ):
                raise ValueError(f"invalid {check} status")
            if evidence.get("status") in ("pass", "fail", "unreviewed"):
                proof = contained(root, evidence["path"])
                if (
                    digest(proof) != evidence["sha256"]
                    or evidence["artifact_sha256"] != item["sha256"]
                ):
                    raise ValueError(f"stale {check} evidence")
                if evidence["status"] in ("pass", "fail") and not evidence.get(
                    "reviewer"
                ):
                    raise ValueError(f"{check} verdict requires reviewer identity")
    return transcript


def evaluate(task_dir, root, capture):
    transcript = validate(root, capture)
    import grade
    import yaml

    spec = yaml.safe_load((task_dir / "task.yaml").read_text())
    if capture["task"] != spec["id"] or capture["task_sha256"] != digest(
        task_dir / "task.yaml"
    ):
        raise ValueError("task identity/hash mismatch")
    results = grade.grade(
        task_dir,
        root,
        variant=capture.get("variant"),
        artifacts={k: v["path"] for k, v in capture["artifacts"].items()},
        transcript=transcript,
    )
    return {
        "schema_version": 1,
        "run_id": capture["run_id"],
        "semantic_status": "pass"
        if results and all(r["status"] == "pass" for r in results)
        else "fail",
        "assertions": results,
        "verification": {
            k: {
                c: v.get(c, {"status": "not_run"})["status"]
                for c in ("render", "native_open", "round_trip")
            }
            for k, v in capture["artifacts"].items()
        },
        "note": "Semantic pass alone is not end-to-end certification.",
    }


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("task", type=Path)
    parser.add_argument("trial", type=Path)
    args = parser.parse_args()
    capture = json.loads((args.trial / "capture.json").read_text())
    result = evaluate(args.task, args.trial, capture)
    print(json.dumps(result, indent=2))
    return 0 if result["semantic_status"] == "pass" else 1


if __name__ == "__main__":
    raise SystemExit(main())
