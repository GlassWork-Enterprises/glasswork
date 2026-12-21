#!/usr/bin/env bash
# Native Word is the independent oracle. Run on macOS with desktop Word installed.
# Mirrors scripts/windows-word.ps1 semantics via Word for Mac AppleScript.
# The script protects sources structurally rather than through Word's `read
# only` open parameter: it never writes to a source path, closes every
# document with `saving no`, and re-hashes each source after handling it,
# aborting the run if any byte changed. Word writes only into a
# new staging folder (below); every file Word saved is copied into a new
# timestamped results directory, where per-file evidence (Word version,
# hashes, counts, operator observations, the staging folder) accumulates in
# results.json.
#
# Word for Mac is sandboxed. Opening or saving a file outside its container
# raises a grant-access prompt, and the 2026-09-26 AppleScript run stalled
# behind one. So the script copies each fixture into a new folder inside
# Word's container (--stage-root, default below), has Word open and save only
# there, and copies each saved file out to the results directory, including
# a save Word could not reopen.
# UNVERIFIED: no run has yet shown that staging avoids the prompt. The first
# run also needs the operator's one-time Automation consent (Terminal
# controlling Microsoft Word); the script never grants it.
#
# Usage:
#   ./macos-word.sh --fixtures ./fixtures [--results ./word-results-YYYYMMDD-HHMMSS]
#     [--stage-root DIR] [--round-trip] [--pause-for-review]
#     [--macro-security-confirmed]
#
# Preconditions (checked before anything runs):
#   - /Applications/Microsoft Word.app exists
#   - In Word: Settings > Security & Privacy > Macro security is "Disable all
#     macros without notification". The script never enables macros, and it
#     cannot read the setting. Word's default ("with notification") raises a
#     macro alert when a .docm opens, which would stall an unattended run at
#     the first .docm. So with a .docm among the fixtures the script refuses
#     to start unless an operator confirms the setting: interactively with
#     --pause-for-review, or up front with --macro-security-confirmed.
#   - Word answers an Apple event (`get build`) within 30 seconds. A timeout
#     may mean a dialog is waiting (a macOS consent prompt, a Word dialog, or
#     another session's pending prompt), the known-broken configuration class
#     since Word v16.70, or a hold no one has explained (2026-09-29); the
#     pre-flight fails fast instead of producing empty evidence
#   - No document already open in Word has a fixture's name. The script
#     addresses documents by name, so it would close such a document without
#     saving it, or save it into staging.
#
# With --pause-for-review the operator answers, for each open and reopen,
# whether Word reported unreadable content or offered a repair; the answers
# are recorded as repair_prompt and round_trip_repair_prompt. Without it
# both are null: a script cannot see a repair dialog.
#
# Round-trip notes:
#   - .docx files are saved back with `save as ... file format format document`,
#     .docm files with `file format format documentME`, the macro-enabled
#     format in Word's own dictionary (Word.sdef, code 0x0231000d). Saving a
#     .docm as `format document` would strip the VBA project under test.
set -euo pipefail

FIXTURES=""
RESULTS=""
STAGE_ROOT="$HOME/Library/Containers/com.microsoft.Word/Data/Documents"
ROUND_TRIP=0
PAUSE_FOR_REVIEW=0
MACRO_SECURITY_CONFIRMED=0

while [[ $# -gt 0 ]]; do
  case "$1" in
    --fixtures) FIXTURES="$2"; shift 2 ;;
    --results) RESULTS="$2"; shift 2 ;;
    --stage-root) STAGE_ROOT="$2"; shift 2 ;;
    --round-trip) ROUND_TRIP=1; shift ;;
    --pause-for-review) PAUSE_FOR_REVIEW=1; shift ;;
    --macro-security-confirmed) MACRO_SECURITY_CONFIRMED=1; shift ;;
    *) echo "Unknown argument: $1" >&2; exit 2 ;;
  esac
done

if [[ -z "$FIXTURES" ]]; then echo "--fixtures is required" >&2; exit 2; fi
shopt -s nullglob
macro_fixtures=( "$FIXTURES"/*.docm )
if [[ ${#macro_fixtures[@]} -gt 0 && "$PAUSE_FOR_REVIEW" -eq 0 && "$MACRO_SECURITY_CONFIRMED" -eq 0 ]]; then
  echo "The fixtures include .docm files. Set Word > Settings > Security & Privacy > Macro security" >&2
  echo "to 'Disable all macros without notification' (the default notifies, and its alert stalls an" >&2
  echo "unattended run), then re-run with --macro-security-confirmed, or use --pause-for-review." >&2
  exit 2
fi
if [[ -z "$RESULTS" ]]; then RESULTS="./word-results-$(date +%Y%m%d-%H%M%S)"; fi
if [[ -e "$RESULTS" ]]; then echo "Choose a new results directory so earlier evidence cannot be overwritten: $RESULTS" >&2; exit 1; fi
if [[ ! -d "$STAGE_ROOT" ]]; then
  echo "Word's container folder $STAGE_ROOT does not exist. Open Word once, or pass --stage-root." >&2
  exit 1
fi
STAGE="$STAGE_ROOT/GlassDocx-$(date +%Y%m%d-%H%M%S)"
if [[ -e "$STAGE" ]]; then echo "Staging folder already exists: $STAGE" >&2; exit 1; fi

WORD_APP="/Applications/Microsoft Word.app"
if [[ ! -d "$WORD_APP" ]]; then echo "Microsoft Word not found at $WORD_APP" >&2; exit 1; fi
command -v osascript >/dev/null || { echo "osascript not found" >&2; exit 1; }
command -v shasum >/dev/null || { echo "shasum not found" >&2; exit 1; }
command -v python3 >/dev/null || { echo "python3 not found (needed for results.json)" >&2; exit 1; }

# Pre-flight: Word must answer an Apple event. AppleScript reads `version`
# from Word's bundle without asking Word (on 2026-09-29 it answered in 0.0 s
# while every event to Word timed out), so only `build`, a property Word
# itself serves, proves Word is listening.
WORD_VERSION="$(osascript -e 'tell application "Microsoft Word" to get version' 2>/dev/null || true)"
if ! WORD_BUILD="$(osascript -e 'with timeout of 30 seconds' \
    -e 'tell application "Microsoft Word" to get build' -e 'end timeout' 2>&1)"; then
  echo "Word did not answer an Apple event within 30 seconds: $WORD_BUILD" >&2
  echo "A timeout (-1712) may mean a dialog is waiting: macOS asking whether this app may control" >&2
  echo "Microsoft Word, a Word dialog, or another app's pending prompt; answer it and re-run. It has" >&2
  echo "also happened with no dialog explained (2026-09-29), and AppleScript control of Word for Mac" >&2
  echo "has been a broken configuration class since v16.70. A refusal (-1743) is undone in" >&2
  echo "System Settings > Privacy & Security > Automation. No evidence was produced." >&2
  exit 1
fi
# The script addresses documents by name: refuse to start beside an open
# document that shares a fixture's name.
if ! OPEN_DOCS="$(osascript -e 'with timeout of 30 seconds' -e 'set out to ""' \
    -e 'tell application "Microsoft Word"' -e 'repeat with d in documents' \
    -e 'set out to out & (name of d) & linefeed' -e 'end repeat' -e 'end tell' \
    -e 'end timeout' -e 'return out' 2>&1)"; then
  echo "Word did not list its open documents: $OPEN_DOCS" >&2
  exit 1
fi
for fixture in "$FIXTURES"/*.docx "$FIXTURES"/*.docm; do
  if grep -qxF -- "$(basename "$fixture")" <<< "$OPEN_DOCS"; then
    echo "Word already has a document named $(basename "$fixture") open. Save and close it, then re-run." >&2
    exit 1
  fi
done
OS_VERSION="$(sw_vers -productVersion 2>/dev/null || echo unknown)"

mkdir -p "$RESULTS" "$STAGE/sources" "$STAGE/saved"
RESULTS_JSON="$RESULTS/results.json"
echo "[]" > "$RESULTS_JSON"

echo "Word version: $WORD_VERSION ($WORD_BUILD) | macOS: $OS_VERSION"
echo "Word opens and saves only inside $STAGE"
echo "Macro security must be 'Disable all macros without notification' (Word > Settings > Security & Privacy)."
if [[ "$PAUSE_FOR_REVIEW" -eq 1 ]]; then
  read -r -p "Confirm macro security is set, then press Enter to continue. " _
fi

sha256() { shasum -a 256 "$1" | awk '{print $1}'; }

# Ask the operator whether Word reported unreadable content or offered a
# repair while opening $1; echo true or false. Only y or n is an answer.
ask_repair() {
  local answer
  while read -r -p "Did Word report unreadable content or offer to repair $1? (y/n) " answer; do
    case "$answer" in
      y|Y) echo true; return 0 ;;
      n|N) echo false; return 0 ;;
    esac
  done
  echo "No answer to the repair question for $1; stopping." >&2
  return 1
}

# Open a document and echo two lines: the POSIX path of the document Word
# opened, then "paragraphs,tables,comments,revisions". Word 16.113's `open`
# returns no reference (a variable set from it is undefined), so the document
# is addressed by its name ($2) and its path is echoed for the caller to
# compare with the file it asked for. Before 2026-09-30 the counts read the
# reference `open` returned, each inside a `try`, so every row from every
# earlier run recorded null for all four counts and no reopen was proven.
# Word's comment class is `Word comment`: `count of comments` answers 0 for
# a document holding two (2026-09-30).
# Anything else — an osascript error, a Word dialog, a localized value —
# fails `inspect_ok` below, which validates the shape rather than grepping
# the text for the word "error".
word_inspect() {
  local file="$1" name="$2"
  osascript \
    -e 'on run argv' \
    -e 'tell application "Microsoft Word"' \
    -e 'open POSIX file (item 1 of argv)' \
    -e 'set docRef to document (item 2 of argv)' \
    -e 'set openedPath to full name of docRef' \
    -e 'set counts to ((count of paragraphs of docRef) as string) & "," & (count of tables of docRef) & "," & (count of Word comments of docRef) & "," & (count of revisions of docRef)' \
    -e 'end tell' \
    -e 'return (POSIX path of openedPath) & linefeed & counts' \
    -e 'end run' \
    -- "$file" "$name" 2>&1
}

word_close() {
  local name="$1"
  osascript -e 'on run argv' \
    -e 'tell application "Microsoft Word"' \
    -e 'try' \
    -e 'close document (item 1 of argv) saving no' \
    -e 'end try' \
    -e 'end tell' \
    -e 'end run' -- "$name" >/dev/null 2>&1 || true
}

# Save the named open document to $2, a path in the staging `saved` folder,
# in the format $3: `format document` (.docx) or `format documentME` (.docm,
# code 0x0231000d in Word's own dictionary, Word.sdef). The caller copies the
# save into the results directory.
word_save() {
  local name="$1" dest="$2" format="$3"
  osascript -e 'on run argv' \
    -e 'tell application "Microsoft Word"' \
    -e 'set docRef to document (item 1 of argv)' \
    -e "save as docRef file name (item 2 of argv) file format $format" \
    -e 'end tell' \
    -e 'end run' -- "$name" "$dest" 2>&1
}

# A well-formed reading of $2: Word opened that exact path, then four counts,
# each a number. Word returning a dialog, an osascript error, a localized
# count or another document all fail this.
inspect_ok() {
  local reading="$1" file="$2"
  [[ "$(head -n 1 <<< "$reading")" == "$file" ]] &&
    [[ "$(sed -n 2p <<< "$reading")" =~ ^[0-9]+,[0-9]+,[0-9]+,[0-9]+$ ]] &&
    [[ "$(wc -l <<< "$reading" | tr -d ' ')" == 2 ]]
}

files=( "$FIXTURES"/*.docx "$FIXTURES"/*.docm )
if [[ ${#files[@]} -eq 0 ]]; then echo "No .docx/.docm files in $FIXTURES" >&2; exit 1; fi
# Read the sorted list without word-splitting or re-globbing the names.
sorted=()
while IFS= read -r entry; do sorted+=( "$entry" ); done \
  < <(printf '%s\n' "${files[@]}" | LC_ALL=C sort)
files=( "${sorted[@]}" )

for file in "${files[@]}"; do
  name="$(basename "$file")"
  ext="${name##*.}"
  source_hash="$(sha256 "$file")"
  staged="$STAGE/sources/$name"
  saved="$STAGE/saved/$name"
  cp "$file" "$staged"
  if [[ "$(sha256 "$staged")" != "$source_hash" ]]; then
    echo "Staged copy differs from its source: $name" >&2; exit 1
  fi
  row_opened="false"; row_rt_opened="false"; output=""; output_hash=""
  paragraphs="null"; tables="null"; comments="null"; revisions="null"
  rt_paragraphs="null"; rt_tables="null"; rt_comments="null"; rt_revisions="null"
  repair="null"; rt_repair="null"
  observations="PENDING: record repair prompts, layout, comment threads and review behavior here."
  err=""

  reading="$(word_inspect "$staged" "$name" || true)"
  if inspect_ok "$reading" "$staged"; then
    row_opened="true"
    IFS=',' read -r paragraphs tables comments revisions <<< "$(sed -n 2p <<< "$reading")"
  else
    err="$reading"
  fi

  if [[ "$PAUSE_FOR_REVIEW" -eq 1 && -z "$err" ]]; then
    echo "Inspect $name in Word now."
    repair="$(ask_repair "$name")"
    read -r -p "Record repair prompts, layout, comments and revisions; press Enter to continue: " note
    # An empty answer leaves the PENDING marker: silence is not an observation.
    observations="${note:-$observations}"
  fi

  if [[ "$ROUND_TRIP" -eq 1 && -z "$err" ]]; then
    dest="$RESULTS/$name"
    # A .docm must be saved macro-enabled: `format document` would strip the
    # VBA project under test.
    format="format document"
    if [[ "$ext" == "docm" ]]; then format="format documentME"; fi
    if save_err="$(word_save "$name" "$saved" "$format")"; then
      word_close "$name"
      reading="$(word_inspect "$saved" "$name" || true)"
      if inspect_ok "$reading" "$saved"; then
        row_rt_opened="true"
        IFS=',' read -r rt_paragraphs rt_tables rt_comments rt_revisions <<< "$(sed -n 2p <<< "$reading")"
      else
        err="reopen failed: $reading"
      fi
      word_close "$name"
    else
      err="save as failed: $save_err"
    fi
    # Word saved inside its container; the evidence is the byte-identical
    # copy in the results directory. Copy whatever Word saved, even when the
    # reopen failed: that file is the failure's evidence, and the staging
    # folder is deleted once the results are returned.
    if [[ -f "$saved" ]]; then
      cp "$saved" "$dest"
      output="$dest"; output_hash="$(sha256 "$dest")"
      if [[ "$output_hash" != "$(sha256 "$saved")" ]]; then
        echo "Results copy differs from Word's saved file: $name" >&2; exit 1
      fi
    fi
    if [[ "$PAUSE_FOR_REVIEW" -eq 1 && -z "$err" ]]; then
      rt_repair="$(ask_repair "the saved copy of $name")"
      read -r -p "Inspect the reopened copy of $name. Record differences or 'unchanged'; press Enter: " note2
      observations="$observations; Reopened: ${note2:-not recorded}"
    fi
  fi

  word_close "$name"
  if [[ "$(sha256 "$file")" != "$source_hash" || "$(sha256 "$staged")" != "$source_hash" ]]; then
    echo "Source bytes changed unexpectedly: $name" >&2; exit 1
  fi

  # Build the row with python for safe quoting.
  python3 - "$RESULTS_JSON" "$name" "$source_hash" "$WORD_VERSION" "$WORD_BUILD" "$OS_VERSION" \
    "$row_opened" "$row_rt_opened" "$output" "$output_hash" \
    "$paragraphs" "$tables" "$comments" "$revisions" \
    "$rt_paragraphs" "$rt_tables" "$rt_comments" "$rt_revisions" \
    "$observations" "$err" "$STAGE" "$repair" "$rt_repair" <<'PYEOF'
import json, sys
(_, results_path, name, source_hash, word_version, word_build, os_version,
 row_opened, row_rt_opened, output, output_hash,
 paragraphs, tables, comments, revisions,
 rt_paragraphs, rt_tables, rt_comments, rt_revisions,
 observations, err, staging_folder, repair, rt_repair) = sys.argv
def num(v):
    # inspect_ok already rejected anything else; stay defensive rather than
    # aborting the run (and losing the row) on a surprise.
    return int(v) if v.isdigit() else None
row = {
    "file": name,
    "source_sha256": source_hash,
    "word_version": word_version,
    "word_build": word_build,
    "os": os_version,
    "opened": row_opened == "true",
    "round_trip_opened": row_rt_opened == "true",
    "output": output or None,
    "output_sha256": output_hash or None,
    "paragraphs": num(paragraphs),
    "tables": num(tables),
    "comments": num(comments),
    "revisions": num(revisions),
    "round_trip_paragraphs": num(rt_paragraphs),
    "round_trip_tables": num(rt_tables),
    "round_trip_comments": num(rt_comments),
    "round_trip_revisions": num(rt_revisions),
    # The operator's answer (--pause-for-review), else null: a script cannot
    # see a repair dialog.
    "repair_prompt": {"true": True, "false": False}.get(repair),
    "round_trip_repair_prompt": {"true": True, "false": False}.get(rt_repair),
    "operator_observations": observations,
    "error": err or None,
    "staging_folder": staging_folder,
}
with open(results_path) as f:
    rows = json.load(f)
rows.append(row)
with open(results_path, "w") as f:
    json.dump(rows, f, indent=2)
PYEOF
done

# Quit Word only if nothing is left open. A document still open is the
# operator's, or one of the script's that failed to close; quitting with
# `saving no` would discard the operator's unsaved changes.
osascript -e 'tell application "Microsoft Word"' \
  -e 'if (count of documents) is 0 then quit saving no' -e 'end tell' >/dev/null 2>&1 || true
echo "Evidence written to $RESULTS. Fill in operator_observations before treating native interoperability as passed."
echo "Staged copies remain in $STAGE; remove that folder once the results are returned."
