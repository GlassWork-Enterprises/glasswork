export interface WorkbookRecoveryResult {
  path: string;
  changedParts: string[];
  sourceSha256: string;
  disclosure: string;
  durabilityUncertain: boolean;
}

export interface RecoveryFeedback {
  kind: 'saved' | 'cancelled' | 'uncertain' | 'failed' | 'stale';
  notice: string;
  importPath: string | null;
}

/** One explicit user action. Never invokes import or retries. Only current,
 * confirmed publication yields an optional path for a SECOND user action. */
export async function requestWorkbookRecovery(
  path: string,
  recover: (request: { path: string; confirmRecovery: boolean }) => Promise<WorkbookRecoveryResult | null>,
  stillCurrent: () => boolean,
): Promise<RecoveryFeedback> {
  try {
    const result = await recover({ path, confirmRecovery: true });
    if (!stillCurrent()) return {
      kind: 'stale', importPath: null,
      notice: result ? 'Recovery copy saved. Check the chosen destination before importing or retrying. The original was not changed.' : 'Recovery cancelled. No recovery copy was saved.',
    };
    if (!result) return { kind: 'cancelled', importPath: null, notice: 'Recovery cancelled. No recovery copy was saved.' };
    if (result.durabilityUncertain) return {
      kind: 'uncertain', importPath: null,
      notice: 'The recovery copy was saved, but its persistence could not be confirmed. Check the chosen destination before importing or retrying. The original was not changed.',
    };
    return {
      kind: 'saved', importPath: result.path,
      notice: `A separate recovery copy was saved. Added missing relationship namespace declarations in ${result.changedParts.length} part(s). The original was not changed. Unchanged member contents were retained; ZIP compression and container metadata were rewritten. Choose Import recovered copy when you are ready.`,
    };
  } catch {
    return {
      kind: stillCurrent() ? 'failed' : 'stale', importPath: null,
      notice: 'Recovery did not report completion. Check the chosen destination before retrying; use a new name if a copy already exists. The workbook may be unsupported, signed, ambiguous, or changed. Try opening it in its original application and saving a new copy.',
    };
  }
}
