"""glasswork_sheet -- the entire Python API for the Workmate code panel (v0).

Read:
  cells                       dict of "A1" -> value for the active sheet's
                              occupied cells (numbers, strings, booleans)
  get(ref)                    value at ref, or None when the cell is empty

Write (collected while the script runs, applied as ONE undoable batch
after the script exits successfully):
  set(ref, value)             queue one cell write; strings starting with
                              "=" are applied as formulas; None clears
  set_range(start_ref, rows)  queue a 2D list of row lists starting at
                              start_ref (top-left), e.g.
                              set_range("B2", [[1, 2], [3, 4]])

This module is the whole API in v0: no pip installs, no file or network
helpers. Edits print as a JSON sentinel line at exit; the host applies
them through the spreadsheet op ledger as actor "script".
"""

import atexit
import json
import os
import re
import sys

# Must match SCRIPT_SENTINEL_PREFIX and CONTEXT_FILENAME in
# src-tauri/src/spreadsheet/script.rs.
_SENTINEL = "__GLASSWORK_SHEET_EDITS__:"
_CONTEXT_FILENAME = "glasswork_sheet_context.json"

_here = os.path.dirname(os.path.abspath(__file__))
with open(os.path.join(_here, _CONTEXT_FILENAME), encoding="utf-8") as _f:
    _context = json.load(_f)

model_id = _context["modelId"]
sheet_name = _context["sheetName"]
cells = _context["cells"]

_REF = re.compile(r"^\$?([A-Za-z]{1,3})\$?([1-9][0-9]{0,6})$")
_edits = []


def _parse_ref(ref):
    match = _REF.match(str(ref).strip())
    if not match:
        raise ValueError("invalid A1 cell reference: %r" % (ref,))
    col = 0
    for ch in match.group(1).upper():
        col = col * 26 + (ord(ch) - ord("A") + 1)
    return int(match.group(2)), col


def _ref_of(row, col):
    label = ""
    while col > 0:
        col, rem = divmod(col - 1, 26)
        label = chr(ord("A") + rem) + label
    return "%s%d" % (label, row)


def get(ref):
    """Value of the cell at `ref` in the dumped sheet, or None."""
    row, col = _parse_ref(ref)
    return cells.get(_ref_of(row, col))


def set(ref, value):
    """Queue one cell write. "=..." strings become formulas; None clears."""
    row, col = _parse_ref(ref)
    if value is not None and not isinstance(value, (str, int, float, bool)):
        raise TypeError(
            "unsupported cell value type: %s (use str, int, float, bool, or None)"
            % type(value).__name__
        )
    _edits.append({"ref": _ref_of(row, col), "value": value})


def set_range(start_ref, rows):
    """Queue a 2D list of row lists with `start_ref` as the top-left cell."""
    row, col = _parse_ref(start_ref)
    for i, line in enumerate(rows):
        for j, value in enumerate(line):
            set(_ref_of(row + i, col + j), value)


def _emit_edits():
    payload = {"modelId": model_id, "sheetName": sheet_name, "edits": _edits}
    try:
        # allow_nan=False: bare NaN/Infinity is invalid JSON and would fail
        # the host's parse as an opaque command error instead of this message.
        serialized = json.dumps(payload, allow_nan=False)
    except ValueError:
        sys.stderr.write(
            "glasswork_sheet: a queued edit holds a non-finite number "
            "(NaN/inf); use None or a finite value. No edits were applied.\n"
        )
        return
    sys.stdout.write("\n" + _SENTINEL + serialized + "\n")
    sys.stdout.flush()


# Registered at import (the driver imports this module before the user
# script runs), so the sentinel prints on every normal interpreter exit.
# The host only applies edits when the script exited successfully.
atexit.register(_emit_edits)
