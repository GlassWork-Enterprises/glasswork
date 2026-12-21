#!/usr/bin/env bash
# Rehearse a GlassDocx release: the five crates and the three npm packages.
# Nothing here publishes; every publish command below carries --dry-run.
#
#   bash scripts/release-dry-run.sh [--offline] [--publish-gates]
#
#   --offline        Package and build the crates without asking crates.io.
#                    `cargo publish --dry-run` needs the registry index, so it
#                    does not run and the summary says so.
#   --publish-gates  Launch gates fail instead of warning. The release
#                    workflow passes this when it is asked to publish.
#
# GLASSDOCX_KEEP_TARBALLS=<empty dir> keeps the npm tarballs the packed-package
# gate checked; the release workflow publishes those files. Without it they go
# to a temporary directory.
set -euo pipefail

offline=false
gate_args=()
for arg in "$@"; do
  case "$arg" in
    --offline) offline=true ;;
    --publish-gates) gate_args=(--publish) ;;
    *) echo "usage: $0 [--offline] [--publish-gates]" >&2; exit 2 ;;
  esac
done

sdk=$(cd "$(dirname "$0")/.." && pwd)
repo=$(cd "$sdk/../.." && pwd)
cd "$sdk"
warnings=()
step() { printf '\n== %s\n' "$1"; }

step "Release gates: versions, changelog section, launch gates"
gates=$(python3 scripts/release-gates.py "${gate_args[@]+"${gate_args[@]}"}")
echo "$gates"
while IFS= read -r line; do
  case "$line" in "WARNING: "*) warnings+=("${line#WARNING: }") ;; esac
done <<<"$gates"

step "Crate file lists"
# Cargo leaves out gitignored files and refuses to package an untracked one,
# such as a private document dropped beside the fixtures. The lists record
# exactly what each .crate holds.
for manifest in crates/*/Cargo.toml; do
  echo "-- ${manifest%/Cargo.toml}"
  cargo package --locked --manifest-path "$manifest" --list
done

step "Crates: package, build and dry-run publish in dependency order"
if $offline; then
  cargo package --workspace --locked --offline
  registry="not run (--offline): crates.io was not asked whether these versions already exist"
else
  cargo publish --workspace --locked --dry-run
  registry="ran"
fi
cargo metadata --locked --offline --no-deps --format-version 1 | python3 -c '
import json, sys
from pathlib import Path
metadata = json.load(sys.stdin)
for package in metadata["packages"]:
    archive = Path(metadata["target_directory"], "package", "{name}-{version}.crate".format(**package))
    size = archive.stat().st_size
    print(f"{archive.name}: {size} bytes")
    if size > 10_000_000:
        sys.exit(f"FAIL: {archive.name} is over 10 MB, which crates.io refuses.")
'

step "npm packages: build, pack with pnpm and install as an outside consumer"
keep="${GLASSDOCX_KEEP_TARBALLS:-$(mktemp -d)}"
mkdir -p "$keep"
GLASSDOCX_KEEP_TARBALLS=$(cd "$keep" && pwd)
export GLASSDOCX_KEEP_TARBALLS
pnpm --dir "$repo/packages/glassdocx-viewer" test:package
tarballs=("$GLASSDOCX_KEEP_TARBALLS"/*.tgz)
if [ "${#tarballs[@]}" -ne 3 ] || [ ! -f "${tarballs[0]}" ]; then
  echo "FAIL: expected the 3 checked tarballs in $GLASSDOCX_KEEP_TARBALLS, found ${tarballs[*]}" >&2
  exit 1
fi

step "npm packages: npm publish --dry-run of each checked tarball"
# The same command the release workflow runs, on the same files. An absolute
# path matters: npm reads a relative `dir/name.tgz` as a GitHub repository.
for tarball in "${tarballs[@]}"; do
  npm publish --dry-run --access public "$tarball"
done

step "Summary"
echo "Crates: packaged and built from their .crate files; registry dry run $registry."
echo "npm: packed by pnpm, installed and compiled by an outside consumer, publish dry-run from $GLASSDOCX_KEEP_TARBALLS."
for warning in "${warnings[@]+"${warnings[@]}"}"; do echo "WARNING: $warning"; done
echo "Nothing was published."
