#!/bin/sh
# Runs the sealed-workspace test from inside a signed macOS app bundle that
# carries GlassWork's Entitlements.plist and the hardened runtime, because a
# seal can behave differently there.
#
#   ./macos-bundle-check.sh            ad-hoc signature: uses no certificate
#   ./macos-bundle-check.sh "<name>"   signs with that certificate from your
#                                      keychain; only pass one on purpose
set -eu

identity="${1:--}"
here="$(cd "$(dirname "$0")" && pwd)"
entitlements="$here/../../apps/desktop/src-tauri/Entitlements.plist"
work="$(mktemp -d)"
trap 'rm -rf "$work"' EXIT
app="$work/SealedWorkspaceTest.app"

(cd "$here" && cargo build --release --locked)
# Ask cargo where it built: a shared target folder is common.
built="$(cd "$here" && cargo metadata --format-version 1 --no-deps --locked |
  sed -E 's/.*"target_directory":"([^"]*)".*/\1/')/release"

mkdir -p "$app/Contents/MacOS"
cp "$built/seal-runner" "$built/seal-probe" "$app/Contents/MacOS/"
cat > "$app/Contents/Info.plist" <<'PLIST'
<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0">
<dict>
  <key>CFBundleIdentifier</key><string>app.glasswork.sealed-workspace-test</string>
  <key>CFBundleName</key><string>SealedWorkspaceTest</string>
  <key>CFBundleExecutable</key><string>seal-runner</string>
  <key>CFBundlePackageType</key><string>APPL</string>
  <key>CFBundleVersion</key><string>0</string>
</dict>
</plist>
PLIST

for item in "$app/Contents/MacOS/seal-probe" "$app/Contents/MacOS/seal-runner" "$app"; do
  codesign --force --options runtime --entitlements "$entitlements" --sign "$identity" "$item"
done
codesign --verify --strict --verbose=2 "$app"
echo "Signed as:"
codesign --display --verbose=2 "$app" 2>&1 | grep -E "Signature|Authority|flags|TeamIdentifier" || true
echo "Entitlements in the signature:"
codesign --display --entitlements - "$app" 2>/dev/null || true
echo

"$app/Contents/MacOS/seal-runner" ${RUNNER_TEMP:+--fixture-parent "$RUNNER_TEMP"}
