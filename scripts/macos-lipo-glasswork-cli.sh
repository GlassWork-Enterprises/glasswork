#!/usr/bin/env bash
# Tauri's universal-apple-darwin build lipo-merges only the main binary;
# extra cargo binaries like glasswork-cli never reach the universal target
# dir, so bundling fails on the missing file. Run as beforeBundleCommand
# (cwd: apps/desktop) to merge them after the per-arch builds finish.
set -euo pipefail
cd "$(dirname "${BASH_SOURCE[0]}")/../apps/desktop/src-tauri"

UNIVERSAL_DIR=target/universal-apple-darwin/release
# Single-arch builds (dev, CI packaged smoke) bundle straight from the
# per-arch target dir and need no merge.
[[ -d "$UNIVERSAL_DIR" ]] || exit 0

ARCHES=(aarch64-apple-darwin x86_64-apple-darwin)
INPUTS=()
for arch in "${ARCHES[@]}"; do
  bin="target/$arch/release/glasswork-cli"
  if [[ ! -f "$bin" ]]; then
    # Match the feature set `tauri build` uses so the shared target dir
    # does not rebuild the whole graph over a feature mismatch.
    cargo build --release --target "$arch" --bin glasswork-cli --features tauri/custom-protocol
  fi
  INPUTS+=("$bin")
done
lipo -create -output "$UNIVERSAL_DIR/glasswork-cli" "${INPUTS[@]}"
echo "Merged universal glasswork-cli"
