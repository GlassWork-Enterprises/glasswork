# Conformance kit

The kit checks that a host or MCP deployment serves the five canonical tools
(`open_docx`, `inspect_docx`, `apply_docx_edits`, `verify_docx_edits`,
`save_docx`) the way GlassDocx defines them. It runs one set of named cases and
writes a JSON report you can send back.

Three runners share the case names and the report schema:

| Runner | Tests | Needs |
| --- | --- | --- |
| `glassdocx_agent::conformance::run_conformance` | your Rust `DocxToolHost`, in process | the `conformance` cargo feature |
| `glassdocx conformance` | the CLI's in-memory reference host | the `glassdocx` binary |
| `scripts/conformance-mcp.py` | any MCP server, over stdio | Python 3, standard library only |

The Python driver copies the Rust cases by hand. A cargo test
(`glassdocx-cli/tests/conformance_mcp.rs`) locks part of that copy:

- Against `glassdocx mcp`, the driver must report the Rust kit's case names,
  host-specific flags, pass states and versions.
- Against a server that reports every failed tool call as a success, each case
  that expects a refusal must fail at its first one, and its `detail` must name
  that call.
- Against servers that send malformed messages, the driver must still write a
  failed report.

The checks after a case's first refusal are not locked, so a change to one
runner's case must be copied to the other by hand. CI sets
`GLASSDOCX_REQUIRE_PYTHON=1`, so a missing interpreter fails there instead of
skipping.

The Rust kit builds its fixture with `DocxDocument::create`, and no case reads
a clock, the network or the filesystem, so a passing report is the same bytes
on every run. A failed case's `detail` can quote handle ids and tool results,
which change from run to run.

## Run it

Rust host:

```toml
[dev-dependencies]
glassdocx-agent = { version = "0.1.0", features = ["conformance"] }
```

```rust
use glassdocx_agent::{conformance::run_conformance, DocxToolServer};

let report = run_conformance(Default::default(), |fixtures| {
    // Build a fresh server whose host resolves every reference in
    // fixtures.sources to exactly those bytes.
    DocxToolServer::new(MyHost::with_sources(fixtures.sources.clone()), Default::default())
});
assert!(report.passed, "{report:#?}");
```

The kit calls the closure once per fresh server a case needs. Pass a map of
reference to bytes as the first argument to add your own documents.

CLI:

```sh
glassdocx conformance [--corpus DIRECTORY] [--report FILE]
```

It prints the report, writes it to `FILE` when given, and exits 1 when the
report fails. `--corpus` adds one case per `.docx` or `.docm` file directly
inside `DIRECTORY`. The kit's fixture takes the name `conformance-source.docx`,
so a corpus file with that name fails its case; rename it.

MCP deployment:

```sh
python3 scripts/conformance-mcp.py --server-cmd 'glassdocx mcp --root /tmp/empty-dir' --report report.json
```

The driver starts the command once per fresh server, splitting it with
`shlex`. The server must speak newline-delimited JSON-RPC on stdin and stdout
and return tool results and tool errors in `structuredContent`. The driver has
no fixture files: it creates the two-paragraph source with `open_docx` and
`save_docx`, then opens the reference `save_docx` returned. Your server must
therefore resolve its own saved outputs as sources. The driver does not take a
corpus. A message the driver cannot read, such as a result that is not an
object, fails the case it arrived in; the driver still writes the report.

## Cases

| Case | Host-specific | Checks |
| --- | --- | --- |
| `mcp_lifecycle` | no | A tool list before `initialize` is refused; `initialize` returns a protocol version; `notifications/initialized` gets no answer; `tools/list` names the five tools in order; the apply schema advertises the typed operations and never `patch_part`; a failed tool call returns `isError: true`. The Rust kit runs this through `McpSession`. |
| `canonical_workflow` | no | Open the source, page paragraphs with a `v1:1:` cursor, set the first paragraph's text, verify (semantic true, rendered pages false), save (`saved`, the edited revision), and reopen the source at its original revision. |
| `unknown_fields_refuse` | no | A request field the schema does not define is refused as `invalid_request`. |
| `creation_styles_and_image_sizes` | no | Every advertised paragraph style creates a document; an unknown style is refused with the valid name; an image without `width_twips` or `height_twips` is refused with the missing field named. |
| `stale_revision_refused` | no | After an edit, inspecting or saving the old revision is refused as `stale_revision`. |
| `continuation_tokens_bound` | no | A cursor continues its own query only: another query, another handle, a number, or a newer revision is refused. |
| `oversized_destination_and_host_only_operations_refused` | no | A destination over 4096 JSON bytes is refused as `resource_limit`; `patch_part` is refused as `invalid_request`. |
| `handles_do_not_alias_across_servers` | no | Two fresh servers open the same source at one revision under different handles, and neither accepts the other's handle. |
| `save_never_overwrites_an_existing_output` | yes | Saving again to the reference the first save returned is refused as `edit_refused`. |
| `corpus:<reference>` | no | Rust kit and CLI only: the file opens, every query pages to completion, verify passes, and an unedited save publishes the source revision. |

A host-specific case checks a publication policy the reference hosts follow
(the CLI's filesystem host and `MemoryHost`). A host with another policy, such
as one that versions instead of refusing, can fail it legitimately.

The kit sees only tool results. It cannot check what your host writes, which
traces it keeps, or whether it refuses a save after the source changed outside
the session. The GlassDocx tests check those for the reference hosts
(`glassdocx-agent/tests/conformance.rs`, `glassdocx-cli/src/main.rs`).

## Report

```json
{
  "contract_version": 29,
  "engine_version": "0.1.0",
  "passed": true,
  "cases": [
    { "name": "mcp_lifecycle", "host_specific": false, "passed": true, "detail": null }
  ]
}
```

- `contract_version`: the agent contract version. The Python driver reads it
  from the `open_docx` result.
- `engine_version`: the Rust kit's crate version. The Python driver reports the
  `serverInfo.version` from `initialize`.
- `passed`: true when every case that is not host-specific passed.
- `cases`: in run order. `detail` names the first check that failed and is null
  when the case passed.

## What a pass means

A passing report shows that one host, on one run, served the canonical tools
as the kit defines them. It does not check rendering, Microsoft Word
interoperability, accessibility or performance.

Running the kit is not adoption. A run by the GlassDocx maintainers, or against
the CLI, the examples or GlassWork, is internal conformance evidence. External
adoption means an unrelated project integrating GlassDocx into its own host
([support policy](support.md)); the kit lets such a project show that its host
conforms.
