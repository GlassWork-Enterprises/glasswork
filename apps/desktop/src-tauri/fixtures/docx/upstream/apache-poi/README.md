# Apache POI native macro fixture

Unmodified `SimpleMacro.docm` from Apache POI, Apache-2.0.

- Upstream: https://github.com/apache/poi/blob/8c39881fdc4452d8628ac7e7537542830e2faa08/test-data/document/SimpleMacro.docm
- SHA-256: `fd591958fcf5322f72c0a740e9606309c949254bda4c3d9bd966481ddf220563`
- License and upstream notice are retained beside this file.

The package contains a 12,800-byte OLE compound `word/vbaProject.bin`,
its relationship part, and `word/vbaData.xml`. Static inspection with
olevba 0.60.2 on 2026-09-18 found an empty ThisDocument class and one
explicit `TestMacro` procedure assigning a fixed string to the first
paragraph. The fixture is inspected and preserved without executing VBA.

Automated tests prove actual macro bytes and wiring survive a body edit.
On 2026-09-18 Word for Mac 16.113 opened this fixture and GlassDocx's
body-edited copy with macros disabled, saved the edited copy as DOCM and
reopened it without repair; each of the VBA project's ten logical streams
stayed byte-identical. No macro was run, and Windows Word is untested. A
preserved macro payload is not proof that Word executed it.
