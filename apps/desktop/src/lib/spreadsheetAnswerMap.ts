export interface AnswerMapAnchorLocation {
  cellRef?: string | null;
  sheetName?: string | null;
}

function sameSheet(left: string, right: string): boolean {
  return left.localeCompare(right, undefined, { sensitivity: 'base' }) === 0;
}

export function answerMapAnchorBelongsToSheet(
  anchor: AnswerMapAnchorLocation,
  sheetName: string
): anchor is AnswerMapAnchorLocation & { cellRef: string } {
  return Boolean(
    anchor.cellRef &&
    (!anchor.sheetName || sameSheet(anchor.sheetName, sheetName))
  );
}

/**
 * The sheet Answer Map should display after a toolbar click. Prefer the
 * current sheet when it owns any anchors; otherwise choose the first
 * referenced sheet that still exists in the live workbook.
 */
export function answerMapTargetSheet(
  anchors: AnswerMapAnchorLocation[],
  currentSheetName: string,
  availableSheetNames: string[]
): string | null {
  const currentSheet =
    availableSheetNames.find((sheetName) => sameSheet(sheetName, currentSheetName))
    ?? currentSheetName;
  if (anchors.some((anchor) => answerMapAnchorBelongsToSheet(anchor, currentSheet))) {
    return currentSheet;
  }

  for (const anchor of anchors) {
    if (!anchor.cellRef || !anchor.sheetName) continue;
    const available = availableSheetNames.find(
      (sheetName) => sameSheet(sheetName, anchor.sheetName!)
    );
    if (available) return available;
  }
  return null;
}
