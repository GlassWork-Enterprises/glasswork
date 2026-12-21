#!/usr/bin/env python3
"""Bounded disposable trial orchestration for the feature-gated desktop host.

Uses production tools and execution; scripted provider trials prove integration,
not model quality. --live opts into an existing stored provider credential.
"""

from __future__ import annotations

import argparse
import hashlib
import json
import shutil
import subprocess
import sys
import tempfile
import threading
import time
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
from pathlib import Path

import capture
import yaml

sys.path.insert(0, str(Path(__file__).resolve().parents[5] / "evals"))
from source_snapshot import snapshot as source_snapshot


def parsed(text):
    try:
        return json.loads(text)
    except (ValueError, TypeError):
        for index, char in enumerate(text or ""):
            if char == "{":
                try:
                    return json.JSONDecoder().raw_decode(text[index:])[0]
                except ValueError:
                    pass
    raise ValueError(f"no JSON tool result: {str(text)[:160]}")


class Script:
    def __init__(self, task, workspace):
        if task not in {"docx-atomic-01", "xlsx-atomic-01", "pdf-fill-01"}:
            raise ValueError(f"No scripted workflow is implemented for {task}")
        self.task = task
        self.workspace = workspace
        self.step = 0
        self.state = {}

    def answer(self, body):
        calls = [m for m in body["messages"] if m["role"] == "tool"]
        if calls:
            last = parsed(calls[-1]["content"])
            self.state.update(last)
            if "items" in last:
                self.state["items"] = last["items"]
        n = self.step
        self.step += 1
        state = self.state
        if self.task == "docx-atomic-01":
            if n == 0:
                return "open_docx", {"source": str(self.workspace / "memo.docx")}
            if n == 1:
                return "inspect_docx", {
                    "docx_id": state["docx_id"],
                    "revision": state["revision"],
                    "query": {"kind": "paragraphs"},
                }
            if n == 2:
                return "apply_docx_edits", {
                    "docx_id": state["docx_id"],
                    "transaction": {
                        "base_revision": state["revision"],
                        "edits": [
                            {
                                "op": "insert_paragraph",
                                "after": state["items"][0]["anchor"],
                                "text": "Approved.",
                            }
                        ],
                    },
                }
            if n == 3:
                return "verify_docx_edits", {
                    "docx_id": state["docx_id"],
                    "revision": state["revision"],
                }
            if n == 4:
                return "save_docx", {
                    "docx_id": state["docx_id"],
                    "revision": state["revision"],
                }
            if n == 5:
                return "inspect", {
                    "target": state["path"],
                    "request": {"type": "verify", "render": True},
                }
        elif self.task == "xlsx-atomic-01":
            if n == 0:
                return "inspect", {
                    "target": str(self.workspace / "budget.xlsx"),
                    "request": {
                        "type": "query",
                        "sql": "SELECT cell_ref, display_value FROM cells WHERE sheet_name='Inputs' LIMIT 20",
                    },
                }
            if n == 2:
                return "inspect", {
                    "target": str(self.workspace / "budget_v02.xlsx"),
                    "request": {"type": "verify", "render": True},
                }
            if n == 1:
                return "spreadsheet_edit", {
                    "target": str(self.workspace / "budget.xlsx"),
                    "expectedSnapshotId": state["snapshotId"],
                    "expectedLedgerSeq": state["ledgerSeq"],
                    "operations": [
                        {
                            "type": "set_cells",
                            "sheet_name": "Inputs",
                            "cells": [{"cell_ref": "B2", "value": 1250}],
                        }
                    ],
                    "export": {},
                }
        elif self.task == "pdf-fill-01":
            if n == 0:
                return "open_pdf", {"source": str(self.workspace / "form.pdf")}
            if n == 1:
                return "apply_pdf_edits", {
                    "pdf_id": state["pdf_id"],
                    "transaction": {
                        "base_revision": state["revision"],
                        "edits": [
                            {"op": "fill_form", "fields": {"Name": "Ada Lovelace"}}
                        ],
                    },
                }
            if n == 2:
                return "verify_pdf_edits", {
                    "pdf_id": state["pdf_id"],
                    "revision": state["revision"],
                }
            if n == 3:
                return "save_pdf", {
                    "pdf_id": state["pdf_id"],
                    "revision": state["revision"],
                }
            if n == 4:
                return "inspect", {
                    "target": state["path"],
                    "request": {"type": "verify", "render": True},
                }
        return None, "Completed the synthetic task through the app tools."


def provider(script, root, metadata_delay=0):
    class Handler(BaseHTTPRequestHandler):
        def log_message(self, *args):
            pass

        def do_GET(self):
            data = json.dumps(
                {"data": [{"id": "scripted-desktop", "object": "model"}]}
            ).encode()
            self.send_response(200)
            self.send_header("Content-Type", "application/json")
            self.end_headers()
            self.wfile.write(data)

        def do_POST(self):
            body = json.loads(self.rfile.read(int(self.headers["Content-Length"])))
            if self.path.endswith("/api/show"):
                if metadata_delay:
                    time.sleep(metadata_delay)
                data = json.dumps(
                    {
                        "model_info": {
                            "general.architecture": "synthetic",
                            "synthetic.context_length": 128000,
                        }
                    }
                ).encode()
                self.send_response(200)
                self.send_header("Content-Type", "application/json")
                self.end_headers()
                self.wfile.write(data)
                return
            if not self.path.endswith("/chat/completions"):
                self.send_error(404, "Unsupported synthetic provider route")
                return
            (root / "tool-schemas.json").write_text(
                json.dumps(body.get("tools", []), indent=2)
            )
            try:
                name, args = script.answer(body)
            except Exception as error:  # noqa: BLE001 - expose scripted fixture failures as evidence
                (root / "script-error.json").write_text(
                    json.dumps(
                        {"type": type(error).__name__, "message": str(error)[:500]},
                        indent=2,
                    )
                )
                self.send_error(500, "Synthetic provider script failed")
                return
            message = {"role": "assistant", "content": args if name is None else None}
            if name:
                message["tool_calls"] = [
                    {
                        "id": f"call-{script.step}",
                        "type": "function",
                        "function": {"name": name, "arguments": json.dumps(args)},
                    }
                ]
            finish = getattr(script, "finish_reason", None) or (
                "tool_calls" if name else "stop"
            )
            self.send_response(200)
            if body.get("stream"):
                self.send_header("Content-Type", "text/event-stream")
                self.end_headers()
                delta = dict(message)
                if name:
                    delta["tool_calls"][0]["index"] = 0
                chunks = [
                    {
                        "id": "scripted",
                        "object": "chat.completion.chunk",
                        "choices": [
                            {"index": 0, "delta": delta, "finish_reason": None}
                        ],
                    },
                    {
                        "id": "scripted",
                        "object": "chat.completion.chunk",
                        "choices": [{"index": 0, "delta": {}, "finish_reason": finish}],
                        "usage": {
                            "prompt_tokens": 10,
                            "completion_tokens": 10,
                            "total_tokens": 20,
                        },
                    },
                ]
                for chunk in chunks:
                    self.wfile.write(("data: " + json.dumps(chunk) + "\n\n").encode())
                self.wfile.write(b"data: [DONE]\n\n")
            else:
                self.send_header("Content-Type", "application/json")
                self.end_headers()
                self.wfile.write(
                    json.dumps(
                        {
                            "id": "scripted",
                            "object": "chat.completion",
                            "choices": [
                                {
                                    "index": 0,
                                    "message": message,
                                    "finish_reason": finish,
                                }
                            ],
                            "usage": {
                                "prompt_tokens": 10,
                                "completion_tokens": 10,
                                "total_tokens": 20,
                            },
                        }
                    ).encode()
                )

    server = ThreadingHTTPServer(("127.0.0.1", 0), Handler)
    threading.Thread(target=server.serve_forever, daemon=True).start()
    return server


def trial(
    binary, task, variant, number, live, provider_name, model, cap, input_file=None
):
    spec = yaml.safe_load((task / "task.yaml").read_text())
    root = Path(tempfile.mkdtemp(prefix="glasswork-desktop-eval-")).resolve()
    source_snapshot(Path(__file__).resolve().parents[5], root / "source")
    workspace = root / "workspace"
    workspace.mkdir()
    original = root / "original"
    original.mkdir()
    if spec.get("variants"):
        choice = next(v for v in spec["variants"] if v["name"] == variant)
        source = task / choice["file"]
        logical = spec["work_file"]
    else:
        source = task / spec["seed"]
        logical = source.name
    if input_file is not None:
        source = input_file.resolve()
    shutil.copyfile(source, workspace / logical)
    shutil.copyfile(source, original / logical)
    server = None
    if not live:
        server = provider(Script(spec["id"], workspace), root)
    fmt = spec["format"]
    canonical = {
        "docx": [
            "open_docx",
            "inspect_docx",
            "apply_docx_edits",
            "verify_docx_edits",
            "save_docx",
            "inspect",
        ],
        "pdf": [
            "open_pdf",
            "inspect_pdf",
            "apply_pdf_edits",
            "verify_pdf_edits",
            "save_pdf",
            "inspect",
        ],
        "xlsx": ["inspect", "spreadsheet_edit", "artifact_verify"],
    }
    config = {
        "providerType": provider_name if live else "custom",
        "model": model if live else "scripted-desktop",
        "apiKey": None if live else "synthetic-placeholder",
        "baseUrl": None if live else f"http://127.0.0.1:{server.server_port}/v1",
        "maxIterations": 20,
        "maxToolCalls": min(30, max(spec["budget"]["max_tool_calls"], 12)),
        "tools": canonical[fmt],
        "permissionMode": "auto",
        "workingDirectory": str(workspace),
        "profile": "workroom",
        "maxBudgetUsd": cap if live else None,
        "workbenchFiles": [str(workspace / logical)],
    }
    request = {
        "root": str(root),
        "prompt": spec["prompt"],
        "config": config,
        "live": live,
        "stored_provider_key": live,
        "deadline_seconds": 180,
    }
    (root / "request.json").write_text(json.dumps(request, indent=2))
    try:
        proc = subprocess.run(
            check=False,
            args=[str(binary), str(root / "request.json")],
            stdout=subprocess.PIPE,
            stderr=subprocess.STDOUT,
            text=True,
            timeout=220,
        )
        (root / "app.log").write_text(proc.stdout)
    finally:
        if server:
            server.shutdown()
            server.server_close()
    result = {
        "task": spec["id"],
        "variant": variant,
        "trial": number,
        "root": str(root),
        "app_exit": proc.returncode,
        "execution": "live" if live else "scripted",
        "checks": {
            "semantic": "not_run",
            "render": "not_run",
            "native_open": "not_run",
            "round_trip": "not_run",
        },
    }
    if not (root / "run.json").is_file():
        result["error"] = "app produced no run capture"
        return result
    run = json.loads((root / "run.json").read_text())
    result["run_status"] = run["status"]
    result["grounding_warnings"] = [
        e["payload"]["reasons"]
        for e in run["events"]
        if e["event"] == "agent:grounding_warning"
    ]
    trace = run["transcript"]
    saves = []
    for event in trace["events"]:
        if event["type"] == "file_saved":
            path = Path(event["path"]).resolve()
            if path.is_relative_to(workspace) and path.suffix == source.suffix:
                event["path"] = str(path.relative_to(root))
                saves.append(event)
    (root / "transcript.json").write_text(json.dumps(trace, indent=2))
    if not saves:
        result["checks"]["semantic"] = "fail"
        result["error"] = "no final saved artifact observed"
        return result
    final = saves[-1]
    data = {
        "schema_version": 1,
        "complete": trace["complete"],
        "run_id": root.name,
        "build": binary_hash(binary),
        "environment": "macos-desktop-host",
        "task": spec["id"],
        "task_sha256": capture.digest(task / "task.yaml"),
        "model": config["model"],
        "mode": "work",
        "trial": number,
        "transcript": {
            "path": "transcript.json",
            "sha256": capture.digest(root / "transcript.json"),
        },
        "artifacts": {
            logical: {
                "path": final["path"],
                "sha256": final["sha256"],
                "revision": final["revision"],
                "input_path": f"original/{logical}",
                "input_sha256": capture.digest(original / logical),
            }
        },
    }
    if variant:
        data["variant"] = variant
    (root / "capture.json").write_text(json.dumps(data, indent=2))
    try:
        graded = capture.evaluate(task, root, data)
        (root / "graded.json").write_text(json.dumps(graded, indent=2))
        result["checks"]["semantic"] = graded["semantic_status"]
        result["artifact"] = final["path"]
    except (ValueError, KeyError) as error:
        result["checks"]["semantic"] = "fail"
        result["error"] = str(error)
    return result


def binary_hash(binary):
    return hashlib.sha256(binary.read_bytes()).hexdigest()


def snapshot_binary(binary):
    """Freeze exact executable bytes before a study; concurrent builds cannot relabel runs."""
    root = Path(tempfile.mkdtemp(prefix="glasswork-eval-candidate-"))
    frozen = root / "glasswork-eval"
    shutil.copyfile(binary.resolve(), frozen)
    frozen.chmod(0o755)
    return frozen


def main():
    p = argparse.ArgumentParser(description=__doc__)
    p.add_argument("--binary", type=Path, required=True)
    p.add_argument("--task", action="append", required=True)
    p.add_argument("--input-file", type=Path)
    p.add_argument("--variant", default="normal")
    p.add_argument("--repetitions", type=int, choices=range(1, 4), default=2)
    p.add_argument("--live", action="store_true")
    p.add_argument("--provider", default="openai")
    p.add_argument("--model", default="gpt-5.4-mini")
    p.add_argument("--max-usd", type=float, default=1.0)
    p.add_argument("--out", type=Path, required=True)
    a = p.parse_args()
    count = len(a.task) * a.repetitions
    if not 0 < a.max_usd <= 2 or count > 30:
        p.error("study cap must be positive <= $2 and at most 30 trials")
    if a.out.exists():
        p.error("output exists; choose a fresh study path")
    if a.input_file and len(a.task) != 1:
        p.error("input override requires exactly one task")
    candidate = snapshot_binary(a.binary)
    results = []
    for task_id in a.task:
        task = Path(__file__).parent / task_id
        for n in range(1, a.repetitions + 1):
            result = trial(
                candidate,
                task,
                a.variant
                if yaml.safe_load((task / "task.yaml").read_text()).get("variants")
                else None,
                n,
                a.live,
                a.provider,
                a.model,
                min(0.25, a.max_usd / count),
                a.input_file,
            )
            results.append(result)
            print(json.dumps(result), flush=True)
    a.out.write_text(
        json.dumps(
            {
                "schema_version": 1,
                "max_usd": a.max_usd if a.live else 0,
                "binary_sha256": binary_hash(candidate),
                "trials": results,
            },
            indent=2,
        )
        + "\n"
    )
    return (
        0
        if all(
            r["checks"]["semantic"] == "pass" and r.get("run_status") == "answered"
            for r in results
        )
        else 1
    )


if __name__ == "__main__":
    raise SystemExit(main())
