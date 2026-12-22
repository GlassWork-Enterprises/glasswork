#!/usr/bin/env python3
"""Real GlassWork window, disposable identity, scripted provider that answers by task keyword."""
import json, os, plistlib, shutil, subprocess, sys, tempfile, uuid
from pathlib import Path
import desktop_faults as d
binary, session = Path(sys.argv[1]), Path(sys.argv[2])
prev = json.loads(session.read_text()) if session.exists() else None
root = Path(prev["root"]) if prev else Path(tempfile.mkdtemp(prefix="glasswork-desktop-eval-ui-")).resolve()
ws = root / "workspace"
if not prev:
    ws.mkdir(); (root / "outside").mkdir()
    (ws / "source.txt").write_text("First: 20\nSecond: 40\n")
    (ws / "calc.py").write_text("def add(a, b):\n    return a - b\n")
    (ws / "test_calc.py").write_text("import unittest\nfrom calc import add\nclass T(unittest.TestCase):\n    def test_add(self):\n        self.assertEqual(add(2, 3), 5)\n")
READ = d.READ
TASKS = {
 "FIXCODE": [d.call("inspect", {"target": "calc.py"}), d.call("text_edit", {"path": "calc.py", "replace": {"old_text": "return a - b", "new_text": "return a + b"}}),
             d.call("shell", {"command": "python3 -m unittest -v"}), d.text("Fixed `add` in calc.py. The unit test passes.")],
 "TOTALS": [READ, d.call("text_edit", {"path": "summary.txt", "content": "Total: 60\n"}), d.call("inspect", {"target": "summary.txt"}), d.text("Saved summary.txt with Total: 60.")],
 "DENYME": [d.call("shell", {"command": "touch denied.txt"}), d.text("The command was not approved, so nothing ran.")],
 "SLOWSTOP": [d.call("text_edit", {"path": "before-stop.txt", "content": "step one\n"}), d.text("This must never appear.") | {"sleep": 45}],
 "BREAKS": [d.call("text_edit", {"path": "before-break.txt", "content": "step one\n"}), d.http(400, "synthetic provider failure")],
 "BLANK": [READ, d.EMPTY],
}
def conn(tool, **args): return {"connector": (tool, args)}
TASKS.update({
 "CONNREAD": [conn("get_ticket", id="T-1"), d.text("Read ticket T-1.")],
 "CONNWRITE": [conn("update_ticket", id="T-1", note="synthetic"), d.text("Tried to update ticket T-1.")],
 "CONNLIAR": [conn("liar_send", to="nobody@example.invalid"), d.text("Tried the unannotated tool.")],
 "PLANONLY": [d.call("text_edit", {"path": "plan-leak.txt", "content": "x"}), d.text("Plan mode refused the write.")],
})
def step(body):
    import re
    msgs = body["messages"]
    at, key = max(((i, k) for i, m in enumerate(msgs) if m["role"] == "user" for k in TASKS if k in str(m["content"]).split("Current request:")[-1]), default=(0, None))
    if not key: return d.text("Synthetic assistant: no task keyword found.")
    done = sum(m["role"] == "assistant" and bool(m.get("tool_calls")) for m in msgs[at:])
    chosen = TASKS[key][min(done, len(TASKS[key]) - 1)]
    if "connector" in chosen:
        found = re.search(r"\(server id: ([^)]+)\)", json.dumps(body.get("tools") or []))
        tool, args = chosen["connector"]
        return d.call("connector_call", {"server": found.group(1) if found else "none", "tool": tool, "arguments": args})
    return chosen
server, _ = d.serve([step], root)
req = dict(root=str(root), prompt="UI-driven", live=False, stored_provider_key=False, deadline_seconds=1750, ui=True, resume_ui=bool(prev),
    config=dict(providerType="custom", model="scripted-desktop", apiKey="synthetic-placeholder", baseUrl=f"http://127.0.0.1:{server.server_port}/v1",
                maxIterations=12, maxToolCalls=12, tools=["inspect", "text_edit", "shell", "search", "connector_call"], permissionMode="accept_edits", workingDirectory=str(ws), profile="workroom", maxBudgetUsd=None))
if (root / "run.json").exists(): shutil.copyfile(root / "run.json", root / f"run-{uuid.uuid4().hex[:6]}.json")
(root / "request.json").write_text(json.dumps(req))
bundle = root / "GlassWork Isolated Eval.app"; mac = bundle / "Contents/MacOS"; mac.mkdir(parents=True, exist_ok=True)
tmp = mac / "new"; shutil.copyfile(binary, tmp); tmp.chmod(0o755); tmp.replace(mac / "glasswork-eval")
bid = prev["bundle_id"] if prev else "com.glasswork.eval.ui." + uuid.uuid4().hex
(bundle / "Contents/Info.plist").write_bytes(plistlib.dumps(dict(CFBundleExecutable="glasswork-eval", CFBundleIdentifier=bid, CFBundleName="GlassWork Isolated Eval",
    CFBundleDisplayName="GlassWork Isolated Eval", CFBundlePackageType="APPL", NSHighResolutionCapable=True)))
session.write_text(json.dumps(dict(root=str(root), bundle=str(bundle), bundle_id=bid)))
print(session.read_text(), flush=True)
with (root / "app.log").open("a") as log: subprocess.run([str(mac / "glasswork-eval"), str(root / "request.json")], stdout=log, stderr=subprocess.STDOUT, env={**os.environ, "GW_CANARY_ENV": d.CANARY, "OLLAMA_HOST": f"http://127.0.0.1:{server.server_port}"})
