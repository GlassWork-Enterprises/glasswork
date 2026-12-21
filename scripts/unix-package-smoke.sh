#!/usr/bin/env bash
# Packaged-app smoke for macOS (.dmg/.app) and Linux (.deb/.AppImage) —
# the parity port of scripts/windows-package-smoke.ps1. Contract, in order:
# install, locate binary + PDFium sidecar, first launch with the live
# smoke-IPC round-trip (webview -> IPC -> engine -> ledger -> projection ->
# marker file), durable state (glasswork.db + glasswork.lock),
# single-instance handoff, forced-crash recovery, uninstall.
#
# The whole run happens under a fresh temporary home and credential store.
# macOS local runs also require a separately compiled bundle identifier and
# deep-link scheme, as the recorded QA build used:
#   corepack pnpm --dir apps/desktop exec tauri build --bundles app \
#     --config '{"identifier":"com.glasswork.smoke.local","plugins":{"deep-link":{"desktop":{"schemes":["glasswork-smoke-local"]}}}}'
# Changing Info.plist alone is insufficient: single-instance identity is
# embedded in the executable. A temporary home does not isolate
# LaunchServices either, so a bundle that keeps the production glasswork://
# scheme can receive the real app's sign-in and billing callbacks. The
# production identifier and scheme are CI-only.
#
# Linux local runs must run inside a private session bus, as CI does
# (dbus-run-session); otherwise the first launch hands off to a running
# GlassWork through its single-instance DBus name. A .deb run installs over,
# then removes, any installed package of the same name.
#
# Usage: unix-package-smoke.sh <bundle-path> [--allow-local] [--require-slides]
#   bundle-path: a .dmg or .app (macOS), a .deb or .AppImage (Linux).
#   --require-slides: also require the marker's second line, the GlassSlides
#     chain's echo (src/lib/smokeIpc.ts). Without it that line is reported,
#     not asserted: release CI does not pass it until CI has proven it.
# Linux callers must provide a display (CI: xvfb-run -a).

set -euo pipefail

BUNDLE="${1:?usage: unix-package-smoke.sh <bundle-path> [--allow-local] [--require-slides]}"
shift
ALLOW_LOCAL=""
REQUIRE_SLIDES=""
for option in "$@"; do
  case "$option" in
    --allow-local) ALLOW_LOCAL="$option" ;;
    --require-slides) REQUIRE_SLIDES=1 ;;
    *) echo "Unknown option: $option" >&2; exit 1 ;;
  esac
done

if [[ "${CI:-}" != "true" && "$ALLOW_LOCAL" != "--allow-local" ]]; then
  echo "This script installs and launches GlassWork. Run it in CI or pass --allow-local." >&2
  exit 1
fi
[[ -e "$BUNDLE" ]] || { echo "Bundle not found: $BUNDLE" >&2; exit 1; }
BUNDLE="$(cd "$(dirname "$BUNDLE")" && pwd)/$(basename "$BUNDLE")"

OS="$(uname -s)"
case "$OS" in
  Darwin) PLATFORM=darwin ;;
  Linux) PLATFORM=linux ;;
  *) echo "Unsupported platform: $OS" >&2; exit 1 ;;
esac

notice() { echo "::notice::$*"; }
fail() {
  echo "::error::$*" >&2
  # The app's own output is the diagnostic that matters on CI.
  if [[ -n "${SMOKE_HOME:-}" && -s "$SMOKE_HOME/app.log" ]]; then
    echo "---- app output (last 40 lines) ----" >&2
    tail -n 40 "$SMOKE_HOME/app.log" >&2
  fi
  exit 1
}

# ── Isolated home ────────────────────────────────────────────────────
SMOKE_HOME="$(mktemp -d "${TMPDIR:-/tmp}/glasswork-smoke.XXXXXX")"
export HOME="$SMOKE_HOME"
export XDG_DATA_HOME="$HOME/.local/share"
export XDG_CONFIG_HOME="$HOME/.config"
export XDG_CACHE_HOME="$HOME/.cache"
export TMPDIR="$SMOKE_HOME/tmp"
# Independent of GLASSWORK_SMOKE_IPC, which only enables the first launch's
# IPC chain. Keep credential isolation through handoff and crash recovery.
export GLASSWORK_SMOKE_STATE_DIR="$SMOKE_HOME/credentials"
mkdir -p "$XDG_DATA_HOME" "$XDG_CONFIG_HOME" "$XDG_CACHE_HOME" "$TMPDIR"

if [[ "$PLATFORM" == "darwin" ]]; then
  APP_DATA="$HOME/Library/Application Support/com.glasswork.app"
else
  APP_DATA="$XDG_DATA_HOME/com.glasswork.app"
fi

APP_PID=""
SECONDARY_PID=""
DMG_MOUNT=""
DEB_PACKAGE=""
INSTALLED_APP=""
APPIMAGE_DIR=""

cleanup() {
  local code=$?
  set +e
  for pid in "$SECONDARY_PID" "$APP_PID"; do
    if [[ -n "$pid" ]] && kill -0 "$pid" 2>/dev/null; then
      signal_app TERM "$pid"
      for _ in $(seq 1 20); do kill -0 "$pid" 2>/dev/null || break; sleep 0.5; done
      signal_app KILL "$pid"
    fi
  done
  if [[ -n "$DMG_MOUNT" ]]; then hdiutil detach "$DMG_MOUNT" -quiet; fi
  if [[ -n "$DEB_PACKAGE" ]]; then sudo dpkg -r "$DEB_PACKAGE" >/dev/null 2>&1; fi
  if [[ -n "$INSTALLED_APP" ]]; then rm -rf "$INSTALLED_APP"; fi
  if [[ -n "$APPIMAGE_DIR" ]]; then rm -rf "$APPIMAGE_DIR"; fi
  rm -rf "$SMOKE_HOME"
  exit $code
}
trap cleanup EXIT

# ── Install ──────────────────────────────────────────────────────────
BINARY=""
PAYLOAD_ROOT=""

install_darwin() {
  local source_app
  case "$BUNDLE" in
    *.dmg)
      DMG_MOUNT="$(mktemp -d "${TMPDIR:-/tmp}/glasswork-dmg.XXXXXX")"
      hdiutil attach "$BUNDLE" -mountpoint "$DMG_MOUNT" -nobrowse -readonly -quiet \
        || fail "hdiutil could not attach '$BUNDLE'"
      source_app="$(find "$DMG_MOUNT" -maxdepth 1 -name '*.app' | head -1)"
      [[ -n "$source_app" ]] || fail "The DMG mounted but contains no .app bundle."
      ;;
    *.app) source_app="$BUNDLE" ;;
    *) fail "Unsupported macOS bundle: $BUNDLE" ;;
  esac
  INSTALLED_APP="$SMOKE_HOME/Applications/$(basename "$source_app")"
  mkdir -p "$SMOKE_HOME/Applications"
  # The user-visible install step is a copy out of the DMG.
  cp -R "$source_app" "$INSTALLED_APP" || fail "Could not copy the app out of the DMG."
  if [[ -n "$DMG_MOUNT" ]]; then
    hdiutil detach "$DMG_MOUNT" -quiet; DMG_MOUNT=""
  fi
  # CFBundleExecutable is the authority on the binary name (the cargo
  # binary is lowercase `glasswork`; only APFS case-insensitivity would
  # forgive guessing the product name).
  local executable
  executable="$(/usr/libexec/PlistBuddy -c 'Print :CFBundleExecutable' "$INSTALLED_APP/Contents/Info.plist")" \
    || fail "The app bundle does not declare CFBundleExecutable."
  local identifier
  identifier="$(/usr/libexec/PlistBuddy -c 'Print :CFBundleIdentifier' "$INSTALLED_APP/Contents/Info.plist")" \
    || fail "The app bundle does not declare CFBundleIdentifier."
  [[ "$identifier" =~ ^[A-Za-z0-9][A-Za-z0-9.-]+$ ]] \
    || fail "The app bundle identifier is invalid: '$identifier'."
  if [[ "${CI:-}" != "true" && "$identifier" == "com.glasswork.app" ]]; then
    fail "Local macOS smoke requires a separately compiled identifier; build with the local recipe in this script's header. A temporary home cannot isolate the production single-instance socket."
  fi
  local url_types
  url_types="$(/usr/libexec/PlistBuddy -c 'Print :CFBundleURLTypes' "$INSTALLED_APP/Contents/Info.plist" 2>/dev/null || true)"
  if [[ "${CI:-}" != "true" ]] && grep -qiE '^[[:space:]]*glasswork[[:space:]]*$' <<< "$url_types"; then
    fail "Local macOS smoke requires a private deep-link scheme; this bundle claims the production glasswork:// scheme. Build with the local recipe in this script's header. A temporary home cannot isolate LaunchServices."
  fi
  APP_DATA="$HOME/Library/Application Support/$identifier"
  BINARY="$INSTALLED_APP/Contents/MacOS/$executable"
  PAYLOAD_ROOT="$INSTALLED_APP"
  [[ -x "$BINARY" ]] || fail "Installed app bundle is missing its main binary at '$BINARY'."
  # Parity with the Windows Authenticode status print: report code-signing
  # state without failing — CI builds are unsigned until the release path.
  notice "codesign status: $(codesign -dv "$INSTALLED_APP" 2>&1 | head -1 || echo unsigned)"
}

install_linux_deb() {
  DEB_PACKAGE="$(dpkg-deb -f "$BUNDLE" Package)"
  [[ -n "$DEB_PACKAGE" ]] || fail "Could not read the Package field from '$BUNDLE'."
  # apt resolves the package's DECLARED dependencies — this is the
  # dependency-correctness assertion the beta gate asks for; a missing
  # Depends entry fails here, not on a user's machine.
  sudo apt-get install -y "$BUNDLE" || fail "apt could not install the .deb with its declared dependencies."
  # The package ships the app AND the Workroom terminal helper
  # (glasswork-cli); dpkg -L order is not stable, so select the app
  # binary by its exact name — grabbing whichever listed first once
  # launched the CLI, which promptly (and correctly) exits.
  BINARY="$(dpkg -L "$DEB_PACKAGE" | grep -E '/s?bin/glasswork$' | head -1)"
  [[ -n "$BINARY" && -x "$BINARY" ]] || fail "The installed package does not expose the app binary bin/glasswork; bin entries: $(dpkg -L "$DEB_PACKAGE" | grep -E '/s?bin/' | tr '\n' ' ')"
  PAYLOAD_ROOT="$(dirname "$(dpkg -L "$DEB_PACKAGE" | grep -m1 'libpdfium\|/lib/' || echo /usr/lib)")"
}

install_linux_appimage() {
  APPIMAGE_DIR="$(mktemp -d "${TMPDIR:-/tmp}/glasswork-appimage.XXXXXX")"
  cp "$BUNDLE" "$APPIMAGE_DIR/GlassWork.AppImage"
  chmod +x "$APPIMAGE_DIR/GlassWork.AppImage"
  BINARY="$APPIMAGE_DIR/GlassWork.AppImage"
  PAYLOAD_ROOT="$APPIMAGE_DIR"
  # --appimage-extract-and-run avoids the FUSE requirement on CI runners.
  APPIMAGE_ARG="--appimage-extract-and-run"
}

APPIMAGE_ARG=""
if [[ "$PLATFORM" == "darwin" ]]; then
  install_darwin
else
  case "$BUNDLE" in
    *.deb) install_linux_deb ;;
    *.AppImage) install_linux_appimage ;;
    *) fail "Unsupported Linux bundle: $BUNDLE" ;;
  esac
fi
notice "Installed binary: $BINARY"

# PDFium sidecar must ship inside the payload (AppImage payloads are
# checked post-extraction by the app itself; skip the static check there).
if [[ "$BUNDLE" != *.AppImage ]]; then
  if [[ "$PLATFORM" == "darwin" ]]; then
    PDFIUM="$(find "$PAYLOAD_ROOT" -name 'libpdfium.dylib' | head -1)"
  else
    PDFIUM="$(dpkg -L "$DEB_PACKAGE" | grep 'libpdfium.so' | head -1)"
  fi
  [[ -n "${PDFIUM:-}" ]] || fail "The packaged application is missing its PDFium sidecar."
  notice "Packaged PDFium: $PDFIUM"
  # scripts/vendor-pdfium.sh puts the archive's license texts beside the
  # library; this proves the installer carried them.
  PDFIUM_DIR="$(dirname "$PDFIUM")"
  grep -rqsF 'The PDFium Authors' "$PDFIUM_DIR/LICENSE" "$PDFIUM_DIR/licenses" \
    || fail "The packaged PDFium ships without its license: no 'The PDFium Authors' in $PDFIUM_DIR/LICENSE or $PDFIUM_DIR/licenses/."
  notice "Packaged PDFium license texts: $(cd "$PDFIUM_DIR" && ls -d LICENSE licenses/* 2>/dev/null | tr '\n' ' ')"
  # Settings opens this bundled resource (tauri.conf.json bundle.resources).
  if [[ "$PLATFORM" == "darwin" ]]; then
    LICENSE_LIST="$(find "$PAYLOAD_ROOT" -name 'THIRD_PARTY_LICENSES.md' | head -1)"
  else
    LICENSE_LIST="$(dpkg -L "$DEB_PACKAGE" | grep '/THIRD_PARTY_LICENSES.md$' | head -1)"
  fi
  [[ -n "${LICENSE_LIST:-}" ]] || fail "The packaged application is missing THIRD_PARTY_LICENSES.md."
  notice "Packaged third-party license list: $LICENSE_LIST"
fi

# ── Launch helpers ───────────────────────────────────────────────────
launch_app() {
  # $1: label. Prints the PID on stdout; the app's output lands in
  # $SMOKE_HOME/app.log so failures are diagnosable from the CI log.
  # The AppImage runtime wrapper (--appimage-extract-and-run) runs the
  # real app as a CHILD, so AppImage launches get their own process
  # group (setsid) and are killed as a group — killing only the wrapper
  # orphans an app that still holds the single-instance DBus name, and
  # the "crash recovery" relaunch then hands off to the orphan.
  local label="$1"
  echo "==== launch: $label ====" >> "$SMOKE_HOME/app.log"
  if [[ -n "$APPIMAGE_ARG" ]]; then
    setsid "$BINARY" $APPIMAGE_ARG >> "$SMOKE_HOME/app.log" 2>&1 &
  else
    "$BINARY" >> "$SMOKE_HOME/app.log" 2>&1 &
  fi
  local pid=$!
  sleep 3
  kill -0 "$pid" 2>/dev/null || fail "GlassWork $label exited during startup."
  echo "$pid"
}

# Signal the app (or, for AppImage group leaders, the whole group).
signal_app() {
  local sig="$1" pid="$2"
  if [[ -n "$APPIMAGE_ARG" ]]; then
    kill "-$sig" -- "-$pid" 2>/dev/null
  else
    kill "-$sig" "$pid" 2>/dev/null
  fi
}

wait_for_state() {
  local deadline=$((SECONDS + 20))
  while [[ ! -f "$APP_DATA/glasswork.db" || ! -f "$APP_DATA/glasswork.lock" ]]; do
    (( SECONDS < deadline )) || break
    sleep 0.25
  done
  [[ -f "$APP_DATA/glasswork.db" ]] || fail "GlassWork did not initialize its durable database at '$APP_DATA/glasswork.db'."
  [[ -f "$APP_DATA/glasswork.lock" ]] || fail "GlassWork did not create its process lock at '$APP_DATA/glasswork.lock'."
  notice "Durable state initialized: $APP_DATA/glasswork.db"
}

wait_for_smoke_marker() {
  # Written by the frontend after two real command chains through the live
  # webview bridge (src/lib/smokeIpc.ts), a line each. Line 1: create
  # scratch spreadsheet -> set_cell through the ledger -> range fetch.
  # Line 2: create blank deck -> glass_slides_open -> glass_slides_apply
  # set_text -> glass_slides_open of the saved version.
  # Reaching it requires a mounted webview, so it doubles as the
  # window-creation assertion the Windows script gets from Win32 handles.
  local marker="$APP_DATA/smoke-ipc-marker.txt"
  local deadline=$((SECONDS + 30))
  while [[ ! -f "$marker" ]]; do
    (( SECONDS < deadline )) || break
    sleep 0.25
  done
  [[ -f "$marker" ]] || fail "GlassWork did not write the smoke-IPC marker at '$marker'; the webview -> IPC -> engine -> ledger -> projection round-trip did not complete."
  local content slides
  content="$(sed -n 1p "$marker" | tr -d '[:space:]')"
  slides="$(sed -n 2p "$marker")"
  [[ "$content" == SMOKE_IPC_OK_* ]] || fail "The smoke-IPC round-trip failed. Marker content: '$(cat "$marker")'"
  notice "Real-IPC round-trip echoed '$content' through the live bridge."
  if [[ "$slides" == SMOKE_SLIDES_OK_* ]]; then
    notice "GlassSlides round-trip echoed '$slides' through the live bridge."
  elif [[ -n "$REQUIRE_SLIDES" ]]; then
    fail "The GlassSlides smoke-IPC round-trip failed. Marker line 2: '$slides'"
  else
    notice "GlassSlides round-trip not required; marker line 2: '$slides'"
  fi
}

# ── First launch: live-IPC round-trip + durable state ────────────────
export GLASSWORK_SMOKE_IPC=1
APP_PID="$(launch_app 'first launch')"
wait_for_state
wait_for_smoke_marker
# The flag rides the FIRST launch only; the secondary and crash-recovery
# launches must not rerun the chain.
unset GLASSWORK_SMOKE_IPC

# ── Single-instance handoff ──────────────────────────────────────────
if [[ -n "$APPIMAGE_ARG" ]]; then
  setsid "$BINARY" $APPIMAGE_ARG >/dev/null 2>&1 &
else
  "$BINARY" >/dev/null 2>&1 &
fi
SECONDARY_PID=$!
handoff_deadline=$((SECONDS + 10))
while kill -0 "$SECONDARY_PID" 2>/dev/null; do
  (( SECONDS < handoff_deadline )) || fail "A second GlassWork process remained alive instead of handing off to the primary instance."
  sleep 0.25
done
SECONDARY_PID=""
kill -0 "$APP_PID" 2>/dev/null || fail "The primary GlassWork process exited during the single-instance handoff."
notice "Single-instance handoff passed."

# ── Forced-crash recovery ────────────────────────────────────────────
# The restart must reclaim the stale PID lock and reopen WAL-backed state.
signal_app KILL "$APP_PID"
for _ in $(seq 1 20); do kill -0 "$APP_PID" 2>/dev/null || break; sleep 0.25; done
APP_PID=""
APP_PID="$(launch_app 'crash recovery')"
wait_for_state
sleep 3
kill -0 "$APP_PID" 2>/dev/null || fail "GlassWork exited shortly after crash-recovery relaunch."
notice "Crash/restart recovery passed."

# ── Shutdown + uninstall (cleanup trap also covers failure paths) ────
signal_app TERM "$APP_PID" || true
for _ in $(seq 1 20); do kill -0 "$APP_PID" 2>/dev/null || break; sleep 0.5; done
signal_app KILL "$APP_PID" || true
APP_PID=""

if [[ -n "$DEB_PACKAGE" ]]; then
  sudo dpkg -r "$DEB_PACKAGE" || fail "dpkg could not remove the installed package."
  [[ ! -x "$BINARY" ]] || fail "The package was removed but the binary is still installed at '$BINARY'."
  DEB_PACKAGE=""
elif [[ -n "$INSTALLED_APP" ]]; then
  rm -rf "$INSTALLED_APP"
  [[ ! -e "$INSTALLED_APP" ]] || fail "Could not remove the installed app bundle."
  INSTALLED_APP=""
fi
notice "Uninstall passed."

echo "$PLATFORM packaged-app smoke passed: install, sidecar, durable state, real-IPC round-trip${REQUIRE_SLIDES:+ (spreadsheet and GlassSlides)}, single-instance handoff, crash recovery, and uninstall."
