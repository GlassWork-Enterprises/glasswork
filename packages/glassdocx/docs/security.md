# Security boundary

The core accepts bytes and returns bytes. It has no filesystem, network, process,
Tauri, React, credential or agent-policy dependency. Limits bound compressed bytes,
part count, expanded bytes, individual parts and paragraph count. Traversal names
and decompression limits are checked against actual inflated bytes. Unknown package
parts are retained, not executed or fetched.

Encrypted documents are refused, never decrypted: a compound (OLE) file holding an
`EncryptedPackage` stream fails with `encrypted_package`, and any other compound file,
such as a legacy .doc, with `legacy_compound_file`. A digitally signed package opens,
and its signature parts are kept byte-for-byte on save, but an edit breaks the
signature: the descriptor lists `digitally_signed` before any edit, and the receipt's
first step warns. The core never checks, trusts or renews a signature.

Hosts must authorize source resolution and destination writes. The supplied CLI MCP
host is restricted to an explicitly configured canonical directory, rejects sources
or output parents outside it, validates DOCX/DOCM extensions, refuses overwrite,
and publishes through an exclusive staging file plus an atomic hard link. Filesystems
without hard-link support produce an explicit refusal. It rechecks the opened source
revision and preserves the DOCX/DOCM format at publication.

Renderer adapters must disable altChunk execution, prevent document links from
navigating their own application, and let the host authorize external links. A
rendering limitation is not permission to rewrite unsupported content.

This is a local alpha capability boundary, not an OS sandbox. Applications needing
strong isolation against a concurrently hostile filesystem should run the adapter
under an OS sandbox and supply their own capability-backed storage host.

## Reporting a vulnerability

Report suspected vulnerabilities privately, as GlassWork's
[security policy](https://github.com/GlassWork-Enterprises/glasswork/blob/main/SECURITY.md) describes: through GitHub private vulnerability
reporting or to security@glasswork.app. Do not place sensitive documents in test
fixtures or public issues.
