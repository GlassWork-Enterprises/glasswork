/**
 * Sessions whose agent completion is owned by a specific flow (e.g. a
 * Grounded Research run driven by grRunService). The generic
 * workroom done/error handlers skip these so the owning flow is the only
 * writer of the final assistant message.
 */
const externallyHandledSessions = new Set<string>();

export function suppressAgentCompletionHandling(sessionId: string): () => void {
  externallyHandledSessions.add(sessionId);
  return () => externallyHandledSessions.delete(sessionId);
}

export function isAgentCompletionHandledExternally(sessionId: string): boolean {
  return externallyHandledSessions.has(sessionId);
}
