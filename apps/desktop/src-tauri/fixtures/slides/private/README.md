# `private/` — confidential corpus, never committed

This directory is gitignored (see the repo-root `.gitignore`). Unsanitizable
client decks go here: the round-trip golden tests
(`tests/pptx_roundtrip_goldens.rs`) scan it on the donor's machine and drive
each file through the same two passes as the committed corpus — unedited
open byte-identity, then one typed edit with untouched-part preservation.

CI never sees this directory. The committed corpus in `fixtures/slides/` runs
on every push; the private corpus is a manual pre-release gate alongside the
clean-machine hand-test matrix.

Do not sanitize donations by round-tripping them through another writer
(PowerPoint, python-pptx export, …): that destroys the long tail being
tested. Copy the original bytes verbatim.
