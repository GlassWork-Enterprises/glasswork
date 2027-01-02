/** The draft with unsent text put back in front of it: that text was typed
 *  first, and nothing typed since is lost. */
export function draftWithReturnedText(returned: string[], draft: string): string {
  return [...returned, draft].filter((text) => text.trim().length > 0).join('\n');
}
