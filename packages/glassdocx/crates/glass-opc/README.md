# glass-opc

Retained OPC (Open Packaging Conventions) containers with bounded reading and
surgical saving — the package layer underneath GlassDocx.

- Opens `.docx`/`.docm`/`.pptx`-shaped ZIP packages behind explicit limits
  (source bytes, part count, per-part and aggregate expansion budgets).
- Refuses traversal paths, duplicate parts, and lying compression headers.
- Refuses compound (OLE) files by kind before any zip read: encrypted Office
  documents (`encrypted_package`) and legacy binary formats
  (`legacy_compound_file`). Nothing is decrypted.
- Saving patches only the parts a caller changed and reports which untouched
  parts stayed byte-identical.
- Failures are typed (`OpcError`/`OpcErrorKind`); the human-readable message is
  unchanged and `?` into a `String` error still compiles.

Part of the [GlassDocx](../../README.md) workspace. Apache-2.0.
See `docs/api.md` and `docs/compatibility.md` in the workspace root.
