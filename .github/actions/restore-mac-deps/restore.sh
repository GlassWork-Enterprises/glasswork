#!/usr/bin/env bash
set -euo pipefail
cd "$1"
[[ "$ARM_SHA" =~ ^[0-9a-f]{64}$ && "$INTEL_SHA" =~ ^[0-9a-f]{64}$ ]]
printf '%s  %s\n' "$ARM_SHA" aarch64-apple-darwin.tar.gz "$INTEL_SHA" x86_64-apple-darwin.tar.gz |
  shasum -a 256 -c -
mkdir -p "$2"
for target in aarch64-apple-darwin x86_64-apple-darwin; do
  tar -xzf "$target.tar.gz" -C "$2"
  test -d "$2/$target/release/deps"
  test ! -e "$2/$target/release/glasswork"
done
