#!/usr/bin/env bash
# Opens the GlassSlides native PowerPoint bundle in desktop PowerPoint for Mac
# and records what happened, as packages/glassdocx/scripts/macos-word.sh does
# for Word. See docs/native-powerpoint.md.
#
# PREPARED, NOT RUN: PowerPoint was not installed on the Mac this script was
# written on, so none of its AppleScript has run against PowerPoint. A term a
# PowerPoint build rejects becomes that file's `error`. Nothing here records
# a pass: a row holds what the script measured and what the operator typed.
#
# Usage:
#   ./macos-powerpoint.sh --bundle ./bundle [--results ./powerpoint-results-YYYYMMDD-HHMMSS] [--round-trip] [--pause-for-review]
#
# Preflight, before anything is written:
#   - every file source-manifest.json lists is in --bundle with its SHA-256,
#     and --bundle holds no .pptx or .pptm the manifest does not list
#   - /Applications/Microsoft PowerPoint.app exists and answers AppleScript
#   - the results directory does not exist yet
#
# PowerPoint's AppleScript has no read-only open, so the script protects the
# sources structurally: it never writes to a bundle path, closes every
# presentation without saving, and re-hashes each source after handling it,
# stopping if any byte changed. Everything it writes goes to the new results
# directory. results.json gets one row per file: PowerPoint's version and
# build (from its Info.plist), the macOS version, hashes, slide counts, the
# manifest's expected observation, the operator's observations of the source
# and of the saved copy (each null until typed) and any error.
#
# A repair prompt or macro dialog holds AppleScript's `open` until someone
# answers it. Each open waits OPEN_TIMEOUT_SECONDS; past that it fails and the
# row records the timeout as its error. --pause-for-review waits longer, so the
# operator can copy a dialog's text before answering it, and asks for an
# observation even when the open failed.
#
# --round-trip saves each .pptx as an Open XML presentation into the results
# directory and reopens the copy. A .pptm is saved by hand (File > Save As >
# PowerPoint Macro-Enabled Presentation): the macro-enabled AppleScript format
# constant is unconfirmed, and a .pptx save would drop the project it tests.
set -euo pipefail

BUNDLE=""
RESULTS=""
ROUND_TRIP=0
PAUSE_FOR_REVIEW=0
OPEN_TIMEOUT_SECONDS=120          # AppleScript's default; unattended runs
REVIEW_OPEN_TIMEOUT_SECONDS=600   # time for the operator to answer a dialog

needs_value() {
  if [[ $2 -lt 2 ]]; then echo "$1 needs a value" >&2; exit 2; fi
}
while [[ $# -gt 0 ]]; do
  case "$1" in
    --bundle) needs_value "$1" $#; BUNDLE="$2"; shift 2 ;;
    --results) needs_value "$1" $#; RESULTS="$2"; shift 2 ;;
    --round-trip) ROUND_TRIP=1; shift ;;
    --pause-for-review) PAUSE_FOR_REVIEW=1; shift ;;
    *) echo "Unknown argument: $1" >&2; exit 2 ;;
  esac
done

if [[ -z "$BUNDLE" ]]; then echo "--bundle is required" >&2; exit 2; fi
if [[ "$PAUSE_FOR_REVIEW" -eq 1 ]]; then OPEN_TIMEOUT_SECONDS="$REVIEW_OPEN_TIMEOUT_SECONDS"; fi
if [[ -z "$RESULTS" ]]; then RESULTS="./powerpoint-results-$(date +%Y%m%d-%H%M%S)"; fi
for tool in osascript python3 shasum; do
  command -v "$tool" >/dev/null || { echo "$tool not found; no results were written" >&2; exit 1; }
done

MANIFEST="$BUNDLE/source-manifest.json"
if [[ ! -f "$MANIFEST" ]]; then
  echo "No source-manifest.json in $BUNDLE; no results were written" >&2
  exit 1
fi

# Print the manifest's files, in its order, once each is present with its
# SHA-256 and nothing unlisted sits beside them; otherwise fail.
verify_bundle() {
  python3 - "$BUNDLE" <<'PYEOF'
import hashlib, json, pathlib, sys
bundle = pathlib.Path(sys.argv[1])
entries = json.loads((bundle / "source-manifest.json").read_text())
problems = []
for entry in entries:
    path = bundle / entry["file"]
    if not path.is_file():
        problems.append(f"{entry['file']} is missing")
    elif hashlib.sha256(path.read_bytes()).hexdigest() != entry["sha256"]:
        problems.append(f"{entry['file']} does not match its SHA-256")
listed = {entry["file"] for entry in entries}
for path in sorted(bundle.iterdir()):
    if path.suffix in (".pptx", ".pptm") and path.name not in listed:
        problems.append(f"{path.name} is not in source-manifest.json")
if not entries:
    problems.append("source-manifest.json lists no files")
if problems:
    sys.exit("The bundle does not match source-manifest.json; no results were written:\n  "
             + "\n  ".join(problems))
print("\n".join(entry["file"] for entry in entries))
PYEOF
}
LISTED="$(verify_bundle)"
files=()
while IFS= read -r name; do files+=( "$name" ); done <<< "$LISTED"

POWERPOINT_APP="/Applications/Microsoft PowerPoint.app"
if [[ ! -d "$POWERPOINT_APP" ]]; then
  echo "Microsoft PowerPoint is not installed: $POWERPOINT_APP not found. No results were written." >&2
  exit 1
fi
plist_value() {
  /usr/libexec/PlistBuddy -c "Print :$1" "$POWERPOINT_APP/Contents/Info.plist" 2>/dev/null || echo unknown
}
POWERPOINT_VERSION="$(plist_value CFBundleShortVersionString)"
POWERPOINT_BUILD="$(plist_value CFBundleVersion)"
if [[ -z "$(osascript -e 'tell application "Microsoft PowerPoint" to get version' 2>/dev/null || true)" ]]; then
  echo "PowerPoint did not answer AppleScript. Allow automation (System Settings > Privacy & Security >" >&2
  echo "Automation) and re-run. No results were written." >&2
  exit 1
fi
if [[ -e "$RESULTS" ]]; then
  echo "Choose a new results directory so earlier evidence cannot be overwritten: $RESULTS" >&2
  exit 1
fi
OS_VERSION="$(sw_vers -productVersion 2>/dev/null || echo unknown)"

mkdir -p "$RESULTS"
RESULTS_JSON="$RESULTS/results.json"
echo "[]" > "$RESULTS_JSON"
echo "PowerPoint $POWERPOINT_VERSION (build $POWERPOINT_BUILD) | macOS $OS_VERSION | ${#files[@]} files"
if [[ "$PAUSE_FOR_REVIEW" -eq 1 ]]; then
  echo "Set PowerPoint > Settings > Security & Privacy > Macro Security to 'Disable all macros with"
  echo "notification', so PowerPoint says what it does with each .pptm's macros; choose Disable Macros."
  echo "A repair prompt or macro dialog holds each open for up to ${OPEN_TIMEOUT_SECONDS}s: copy its exact"
  echo "text before you answer it."
  read -r -p "Confirm macro security is set, then press Enter to continue. " _
else
  echo "Unattended: set PowerPoint > Settings > Security & Privacy > Macro Security to 'Disable all macros"
  echo "without notification', or a .pptm's macro dialog blocks the run. To record what PowerPoint says"
  echo "about macros and repairs, re-run with --pause-for-review."
fi

sha256() { shasum -a 256 "$1" | awk '{print $1}'; }

expected_of() {
  python3 - "$MANIFEST" "$1" <<'PYEOF'
import json, sys
print(next(e["expected"] for e in json.load(open(sys.argv[1])) if e["file"] == sys.argv[2]))
PYEOF
}

# Open a file and echo its slide count. Anything but a number (an AppleScript
# error, a dialog left unanswered past the timeout, a localized value) fails
# `count_ok` below.
open_and_count() {
  osascript \
    -e 'on run argv' \
    -e 'tell application "Microsoft PowerPoint"' \
    -e 'with timeout of (item 3 of argv as integer) seconds' \
    -e 'open POSIX file (item 1 of argv)' \
    -e 'return (count of slides of presentation (item 2 of argv)) as string' \
    -e 'end timeout' \
    -e 'end tell' \
    -e 'end run' \
    -- "$1" "$(basename "$1")" "$OPEN_TIMEOUT_SECONDS" 2>&1
}

close_without_saving() {
  osascript -e 'on run argv' \
    -e 'tell application "Microsoft PowerPoint"' \
    -e 'try' \
    -e 'close presentation (item 1 of argv) saving no' \
    -e 'end try' \
    -e 'end tell' \
    -e 'end run' -- "$1" >/dev/null 2>&1 || true
}

# Save the open presentation named $1 as a .pptx at $2.
save_as_pptx() {
  osascript -e 'on run argv' \
    -e 'tell application "Microsoft PowerPoint"' \
    -e 'save presentation (item 1 of argv) in POSIX file (item 2 of argv) as save as Open XML presentation' \
    -e 'end tell' \
    -e 'end run' -- "$1" "$2" 2>&1
}

count_ok() { [[ "$1" =~ ^[0-9]+$ ]]; }

for name in "${files[@]}"; do
  file="$BUNDLE/$name"
  source_hash="$(sha256 "$file")"
  opened="false"; slides=""; output=""; output_hash=""; output_slides=""
  observations=""; round_trip_observations=""; err=""

  counted="$(open_and_count "$file" || true)"
  if count_ok "$counted"; then
    opened="true"; slides="$counted"
  else
    err="open failed: $counted"
  fi

  if [[ "$PAUSE_FOR_REVIEW" -eq 1 ]]; then
    echo "$name: expected: $(expected_of "$name")"
    if [[ -n "$err" ]]; then
      echo "$name: $err"
      echo "Answer any dialog still open in PowerPoint, then record what it said."
    fi
    # An empty answer records nothing: silence is not an observation.
    read -r -p "What did PowerPoint show (exact repair or macro message, text, layout)? " observations
  fi

  if [[ "$ROUND_TRIP" -eq 1 && -z "$err" ]]; then
    dest="$(cd "$RESULTS" && pwd)/$name"
    if [[ "$name" == *.pptx ]]; then
      if save_err="$(save_as_pptx "$name" "$dest")"; then
        close_without_saving "$name"
      else
        err="save as failed: $save_err"
      fi
    else
      echo "In PowerPoint: File > Save As > 'PowerPoint Macro-Enabled Presentation (.pptm)' into"
      echo "  $RESULTS/"
      echo "keeping the name $name, then return here."
      read -r -p "Press Enter when the copy is saved (or type SKIP): " manual
      if [[ "$manual" == "SKIP" ]]; then
        err="round_trip_skipped: the operator skipped the manual macro-enabled save"
      elif [[ ! -f "$dest" ]]; then
        err="manual save not found at $dest"
      fi
      close_without_saving "$name"
    fi
    if [[ -z "$err" ]]; then
      counted="$(open_and_count "$dest" || true)"
      if count_ok "$counted"; then
        output="$dest"; output_hash="$(sha256 "$dest")"; output_slides="$counted"
        if [[ "$PAUSE_FOR_REVIEW" -eq 1 ]]; then
          read -r -p "The saved copy of $name is open: what did PowerPoint change on save? " round_trip_observations
        fi
      else
        err="reopen failed: $counted"
      fi
      close_without_saving "$name"
    fi
  fi

  close_without_saving "$name"
  if [[ "$(sha256 "$file")" != "$source_hash" ]]; then
    echo "Source bytes changed: $name. Stopping; $RESULTS holds the rows written so far." >&2
    exit 1
  fi

  python3 - "$RESULTS_JSON" "$MANIFEST" "$name" "$source_hash" "$POWERPOINT_VERSION" \
    "$POWERPOINT_BUILD" "$OS_VERSION" "$opened" "$slides" "$output" "$output_hash" \
    "$output_slides" "$observations" "$round_trip_observations" "$err" <<'PYEOF'
import json, sys
(_, results_path, manifest_path, name, source_hash, version, build, os_version,
 opened, slides, output, output_hash, output_slides, observations,
 round_trip_observations, err) = sys.argv
expected = next(e["expected"] for e in json.load(open(manifest_path)) if e["file"] == name)
row = {
    "file": name,
    "source_sha256": source_hash,
    "expected": expected,
    "powerpoint_version": version,
    "powerpoint_build": build,
    "os": os_version,
    "opened": opened == "true",
    "slides": int(slides) if slides.isdigit() else None,
    "round_trip_output": output or None,
    "round_trip_sha256": output_hash or None,
    "round_trip_slides": int(output_slides) if output_slides.isdigit() else None,
    "operator_observations": observations or None,
    "round_trip_observations": round_trip_observations or None,
    "error": err or None,
}
with open(results_path) as f:
    rows = json.load(f)
rows.append(row)
with open(results_path, "w") as f:
    json.dump(rows, f, indent=2, ensure_ascii=False)
PYEOF
done

python3 - "$RESULTS_JSON" <<'PYEOF'
import json, sys
rows = json.load(open(sys.argv[1]))
observed = sum(1 for row in rows if row["operator_observations"])
errors = sum(1 for row in rows if row["error"])
print(f"Evidence written to {sys.argv[1]}: {len(rows)} files, {errors} with errors, "
      f"{observed} with operator observations.")
print("Nothing in it is a pass. Compare each observation with `expected`, then fill "
      "the checklist in README.md (docs/native-powerpoint.md).")
PYEOF
