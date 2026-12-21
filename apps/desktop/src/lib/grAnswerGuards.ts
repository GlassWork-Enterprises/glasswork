export const GR_UNSUPPORTED_PATTERN =
  /not found in sources|sources don'?t cover this|sources do not cover this/i;

export const GR_PENDING_IMPORT_PATTERN =
  /(?:new\s+)?(?:sources?|links?)\s+(?:are\s+)?(?:being\s+)?(?:added|imported|queued|processed)|allow a moment|will then retrieve|then retrieve/i;

export function outputSuggestsUnsupported(output: string): boolean {
  return GR_UNSUPPORTED_PATTERN.test(output);
}

export function outputSuggestsPendingImport(output: string): boolean {
  return GR_PENDING_IMPORT_PATTERN.test(output);
}

export function chooseGroundedAnswer(finalOutput: string, fallbackAnswer: string): string {
  const output = finalOutput.trim();
  const fallback = fallbackAnswer.trim();
  if (!output) return fallback;
  if (outputSuggestsPendingImport(output) && fallback && !outputSuggestsPendingImport(fallback)) {
    return fallback;
  }
  return output;
}
