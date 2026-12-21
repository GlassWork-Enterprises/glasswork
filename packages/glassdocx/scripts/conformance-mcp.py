#!/usr/bin/env python3
"""Run the GlassDocx conformance cases against an MCP server over stdio.

Standard library only. The server command must serve the five canonical
GlassDocx tools as newline-delimited JSON-RPC on stdin and stdout, and return
tool results and errors as structuredContent. The report has the schema that
`glassdocx conformance` writes (docs/conformance.md). The cases mirror
glassdocx-agent's src/conformance.rs by hand. glassdocx-cli's
tests/conformance_mcp.rs locks only part of that copy: the case names, flags,
pass states and versions against `glassdocx mcp`, and the first refusal each
case expects, against a server that never refuses. The other checks inside a
case are not locked.

A server message the driver cannot read fails the case it arrived in; the
driver still writes the report.

The kit has no fixture files. It creates its two-paragraph source with
open_docx and save_docx, then opens the reference save_docx returned, so the
server must resolve its own saved outputs as sources.

    python3 scripts/conformance-mcp.py --server-cmd 'glassdocx mcp --root DIR' [--report FILE]
"""
import argparse
import json
import queue
import shlex
import subprocess
import sys
import threading

TOOL_NAMES = ["open_docx", "inspect_docx", "apply_docx_edits", "verify_docx_edits", "save_docx"]
TYPED_OPERATIONS = ["set_paragraph_text", "replace_text_range", "resolve_change", "reply_comment"]
RESPONSE_TIMEOUT_SECONDS = 60


class CaseFailed(Exception):
    pass


class ToolError(Exception):
    def __init__(self, tool, code, message):
        super().__init__(message)
        self.tool, self.code, self.message = tool, code, message


def ensure(condition, detail):
    if not condition:
        raise CaseFailed(detail)


def describe(failure):
    """A case's failure as report detail; every exception is recorded, none escapes."""
    if isinstance(failure, CaseFailed):
        return str(failure)
    if isinstance(failure, OSError):
        return f"could not run the server: {failure}"
    if isinstance(failure, (KeyError, IndexError, TypeError, AttributeError)):
        return f"unexpected response shape: {type(failure).__name__}: {failure}"
    return f"driver error: {type(failure).__name__}: {failure}"


class Server:
    """One server process: a fresh process is a fresh DocxToolServer."""

    def __init__(self, argv, initialize=True):
        self.process = subprocess.Popen(argv, stdin=subprocess.PIPE, stdout=subprocess.PIPE)
        self.messages = queue.Queue()
        self.next_id = 0
        self.server_info = None
        threading.Thread(target=self._read, daemon=True).start()
        if initialize:
            self.initialize()

    def _read(self):
        for line in self.process.stdout:
            try:
                self.messages.put(json.loads(line.decode("utf-8")))
            except ValueError:
                self.messages.put({"unparsed": line.decode("utf-8", "replace")})
        self.messages.put(None)

    def send(self, message):
        try:
            self.process.stdin.write(json.dumps(message).encode("utf-8") + b"\n")
            self.process.stdin.flush()
        except OSError as failure:
            raise CaseFailed(f"the server exited or closed its input: {failure}")

    def request(self, method, params=None):
        """The response to this request, and any other messages that came first."""
        self.next_id += 1
        message = {"jsonrpc": "2.0", "id": self.next_id, "method": method}
        if params is not None:
            message["params"] = params
        self.send(message)
        before = []
        while True:
            try:
                received = self.messages.get(timeout=RESPONSE_TIMEOUT_SECONDS)
            except queue.Empty:
                raise CaseFailed(f"{method}: no response within {RESPONSE_TIMEOUT_SECONDS} s")
            if received is None:
                raise CaseFailed(f"{method}: the server exited (status {self.process.poll()})")
            if isinstance(received, dict) and received.get("id") == self.next_id:
                return received, before
            before.append(received)

    def initialize(self):
        response, _ = self.request("initialize", {"protocolVersion": "2025-06-18", "capabilities": {}, "clientInfo": {"name": "glassdocx-conformance", "version": "1"}})
        result = response.get("result")
        ensure(isinstance(result, dict) and isinstance(result.get("protocolVersion"), str), f"initialize returned no protocolVersion: {response}")
        info = result.get("serverInfo")
        self.server_info = info if isinstance(info, dict) else {}
        self.send({"jsonrpc": "2.0", "method": "notifications/initialized"})

    def call(self, tool, arguments):
        """The tool's structured result; raises ToolError when isError is set."""
        response, _ = self.request("tools/call", {"name": tool, "arguments": arguments})
        ensure("result" in response, f"{tool}: JSON-RPC error {response.get('error')}")
        result = response["result"]
        ensure(isinstance(result, dict), f"{tool}: the result is not an object: {result!r}")
        content = result.get("structuredContent")
        if result.get("isError"):
            error = content.get("error") if isinstance(content, dict) else None
            if isinstance(error, dict):
                code, message = error.get("code"), error.get("message")
            else:
                code, message = None, (None if error is None else str(error))
            raise ToolError(tool, code, message or str(result.get("content")))
        ensure(isinstance(content, dict), f"{tool}: the result has no structuredContent")
        return content

    def close(self):
        try:
            self.process.stdin.close()
            self.process.wait(timeout=10)
        except (OSError, subprocess.TimeoutExpired):
            self.process.kill()
            self.process.wait()


def ok(server, tool, arguments):
    try:
        return server.call(tool, arguments)
    except ToolError as failure:
        raise CaseFailed(f"{tool} failed ({failure.code}): {failure.message}")


def refused(server, tool, arguments):
    try:
        server.call(tool, arguments)
    except ToolError as failure:
        return failure
    raise CaseFailed(f"{tool} succeeded; expected a refusal")


def refused_with(server, tool, arguments, expected):
    failure = refused(server, tool, arguments)
    ensure(failure.code == expected, f"{tool} refused with {failure.code}; expected {expected}")


class Kit:
    def __init__(self, argv):
        self.argv = argv
        self.servers = []
        self.source = None
        self.bootstrap_error = None
        self.engine_version = None
        self.contract_version = None

    def server(self, initialize=True):
        server = Server(self.argv, initialize)
        self.servers.append(server)
        if server.server_info is not None and self.engine_version is None:
            self.engine_version = server.server_info.get("version")
        return server

    def close(self):
        while self.servers:
            self.servers.pop().close()

    def bootstrap(self):
        """Create and publish the source fixture; its output reference is the kit's source."""
        try:
            server = self.server()
            created = ok(server, "open_docx", {"create": {"paragraphs": [{"text": "First"}, {"text": "Second"}]}})
            self.contract_version = created.get("contract_version")
            saved = ok(server, "save_docx", {"docx_id": created["docx_id"], "revision": created["revision"]})
            self.source = saved["output"]["reference"]
        except Exception as failure:
            self.bootstrap_error = f"bootstrap: {describe(failure)}"
        finally:
            self.close()

    def source_reference(self):
        ensure(self.source is not None, self.bootstrap_error or "bootstrap: no source")
        return self.source

    def open_source(self, server):
        return ok(server, "open_docx", {"source": self.source_reference()})


def first_page(server, opened):
    return ok(server, "inspect_docx", {"docx_id": opened["docx_id"], "revision": opened["revision"], "query": {"kind": "paragraphs"}, "limit": 1})


def set_text(server, opened, anchor, text):
    return ok(server, "apply_docx_edits", {"docx_id": opened["docx_id"], "transaction": {"base_revision": opened["revision"], "edits": [{"op": "set_paragraph_text", "anchor": anchor, "text": text}]}})


def mcp_lifecycle(kit):
    server = kit.server(initialize=False)
    early, _ = server.request("tools/list")
    ensure(isinstance(early.get("error"), dict), f"tools/list before initialize was not refused: {early}")
    server.initialize()
    listed, before = server.request("tools/list")
    ensure(not any(isinstance(m, dict) and ("result" in m or "error" in m) for m in before), f"notifications/initialized was answered: {before}")
    tools = listed.get("result", {}).get("tools", [])
    names = [tool.get("name") for tool in tools]
    ensure(names == TOOL_NAMES, f"tools/list named {names}; expected {TOOL_NAMES}")
    schema = json.dumps(tools[2]["inputSchema"])
    for operation in TYPED_OPERATIONS:
        ensure(operation in schema, f"apply_docx_edits schema lacks {operation}")
    ensure("patch_part" not in schema, "apply_docx_edits schema advertises the host-only patch_part")
    missing, _ = server.request("tools/call", {"name": "open_docx", "arguments": {"source": "glassdocx-conformance-missing.docx"}})
    ensure(missing.get("result", {}).get("isError") is True, f"a failed tool call was not an isError result: {missing}")


def canonical_workflow(kit):
    server = kit.server()
    opened = kit.open_source(server)
    page = first_page(server, opened)
    ensure(page["items"][0]["text"] == "First", f"first paragraph page was {page['items']}")
    ensure(page["complete"] is False and str(page.get("next_cursor")).startswith("v1:1:"), f"a one-record page did not continue with a v1:1: cursor: {page}")
    applied = set_text(server, opened, page["items"][0]["anchor"], "Edited")
    ensure(applied["revision"] != opened["revision"], "the edit did not change the revision")
    request = {"docx_id": opened["docx_id"], "revision": applied["revision"]}
    verified = ok(server, "verify_docx_edits", request)
    ensure(verified["semantic_verified"] is True and verified["rendered_pages_verified"] is False, f"verify must state semantic true, rendered false: {verified}")
    saved = ok(server, "save_docx", request)
    ensure(saved["completion_state"] == "saved", f"save completed as {saved['completion_state']}")
    ensure(saved["output"]["revision"] == applied["revision"], "the published revision differs from the edited revision")
    reopened = kit.open_source(server)
    ensure(reopened["revision"] == opened["revision"], "saving changed the source document")


def unknown_fields_refuse(kit):
    server = kit.server()
    refused_with(server, "open_docx", {"source": kit.source_reference(), "surprise": True}, "invalid_request")


def creation_styles_and_image_sizes(kit):
    server = kit.server()
    listed, _ = server.request("tools/list")
    try:
        styles = listed["result"]["tools"][0]["inputSchema"]["definitions"]["DocxNewParagraph"]["properties"]["style"]["enum"]
    except (KeyError, IndexError, TypeError):
        raise CaseFailed("open_docx does not advertise the paragraph style enum")
    for style in styles:
        ok(server, "open_docx", {"create": {"paragraphs": [{"text": "Heading", "style": style}]}})
    ok(server, "open_docx", {"create": {"paragraphs": [{"text": "Default style"}]}})
    unknown = refused(server, "open_docx", {"create": {"paragraphs": [{"text": "Heading", "style": "Heading 1"}]}})
    ensure("Heading1" in unknown.message, f"an unknown style did not name the valid one: {unknown.message}")
    for field in ["width_twips", "height_twips"]:
        asset = {"placement": {"kind": "body", "after_paragraph": 0}, "source_ref": "chart.png", "format": "png", "width_twips": 1440, "height_twips": 720, "alt_text": "Chart"}
        del asset[field]
        missing = refused(server, "open_docx", {"create": {"paragraphs": [{"text": "Chart"}]}, "create_assets": [asset]})
        ensure(field in missing.message, f"an image without {field} was refused without naming it: {missing.message}")


def stale_revision_refused(kit):
    server = kit.server()
    opened = kit.open_source(server)
    page = first_page(server, opened)
    set_text(server, opened, page["items"][0]["anchor"], "Edited")
    refused_with(server, "inspect_docx", {"docx_id": opened["docx_id"], "revision": opened["revision"], "query": {"kind": "structure"}}, "stale_revision")
    refused_with(server, "save_docx", {"docx_id": opened["docx_id"], "revision": opened["revision"]}, "stale_revision")


def continuation_tokens_bound(kit):
    server = kit.server()
    opened = kit.open_source(server)
    page = first_page(server, opened)
    query = {"docx_id": opened["docx_id"], "revision": opened["revision"], "query": {"kind": "paragraphs"}, "limit": 1, "cursor": page["next_cursor"]}
    second = ok(server, "inspect_docx", query)
    ensure(second["items"][0]["text"] == "Second" and second["complete"] is True, f"the continuation page was {second}")
    refused_with(server, "inspect_docx", dict(query, query={"kind": "find", "text": "Second"}), "invalid_request")
    other = kit.open_source(server)
    refused(server, "inspect_docx", dict(query, docx_id=other["docx_id"]))
    refused(server, "inspect_docx", dict(query, cursor=1))
    changed = set_text(server, opened, page["items"][0]["anchor"], "Updated")
    moved = refused(server, "inspect_docx", dict(query, revision=changed["revision"]))
    ensure("cursor" in moved.message, f"a cursor from an older revision was refused without naming the cursor: {moved.message}")


def oversized_destination_and_host_only_operations_refused(kit):
    server = kit.server()
    opened = kit.open_source(server)
    refused_with(server, "save_docx", {"docx_id": opened["docx_id"], "revision": opened["revision"], "destination": "x" * 4097}, "resource_limit")
    refused_with(server, "apply_docx_edits", {"docx_id": opened["docx_id"], "transaction": {"base_revision": opened["revision"], "edits": [{"op": "patch_part", "part": "word/document.xml", "xml": "<w:p/>"}]}}, "invalid_request")


def handles_do_not_alias_across_servers(kit):
    first, second = kit.server(), kit.server()
    previous = kit.open_source(first)
    current = kit.open_source(second)
    ensure(previous["revision"] == current["revision"], "one source opened at two revisions")
    ensure(previous["docx_id"] != current["docx_id"], "two servers issued the same docx_id")
    refused(second, "save_docx", {"docx_id": previous["docx_id"], "revision": previous["revision"]})


def save_never_overwrites_an_existing_output(kit):
    server = kit.server()
    opened = kit.open_source(server)
    page = first_page(server, opened)
    applied = set_text(server, opened, page["items"][0]["anchor"], "Edited")
    request = {"docx_id": opened["docx_id"], "revision": applied["revision"]}
    saved = ok(server, "save_docx", request)
    refused_with(server, "save_docx", dict(request, destination=saved["output"]["reference"]), "edit_refused")


# (name, host_specific, case): the order and flags of src/conformance.rs.
CASES = [
    ("mcp_lifecycle", False, mcp_lifecycle),
    ("canonical_workflow", False, canonical_workflow),
    ("unknown_fields_refuse", False, unknown_fields_refuse),
    ("creation_styles_and_image_sizes", False, creation_styles_and_image_sizes),
    ("stale_revision_refused", False, stale_revision_refused),
    ("continuation_tokens_bound", False, continuation_tokens_bound),
    ("oversized_destination_and_host_only_operations_refused", False, oversized_destination_and_host_only_operations_refused),
    ("handles_do_not_alias_across_servers", False, handles_do_not_alias_across_servers),
    ("save_never_overwrites_an_existing_output", True, save_never_overwrites_an_existing_output),
]


def run(argv):
    kit = Kit(argv)
    kit.bootstrap()
    cases = []
    for name, host_specific, case in CASES:
        detail = None
        try:
            case(kit)
        except Exception as failure:
            detail = describe(failure)
        finally:
            kit.close()
        cases.append({"name": name, "host_specific": host_specific, "passed": detail is None, "detail": detail})
    return {
        "contract_version": kit.contract_version,
        "engine_version": kit.engine_version,
        "passed": all(case["passed"] or case["host_specific"] for case in cases),
        "cases": cases,
    }


def main():
    parser = argparse.ArgumentParser(description=__doc__.splitlines()[0])
    parser.add_argument("--server-cmd", required=True, help="the MCP server command line, split with shlex")
    parser.add_argument("--report", help="also write the report to this file")
    args = parser.parse_args()
    report = run(shlex.split(args.server_cmd))
    text = json.dumps(report, indent=2) + "\n"
    if args.report:
        with open(args.report, "w", encoding="utf-8") as file:
            file.write(text)
    sys.stdout.write(text)
    return 0 if report["passed"] else 1


if __name__ == "__main__":
    sys.exit(main())
