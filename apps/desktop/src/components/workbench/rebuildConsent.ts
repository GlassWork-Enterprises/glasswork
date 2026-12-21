import type {
  ArtifactModeExportRequest,
  ArtifactModeExportResponse,
  RebuildConsent,
} from '@/lib/ipc/artifacts';

export function newExportId(): string {
  return typeof crypto.randomUUID === 'function'
    ? crypto.randomUUID()
    : `workbench-export-${Date.now()}-${Math.random().toString(16).slice(2)}`;
}

/** What the user is agreeing to, in the words the confirm dialog shows. */
export function rebuildConsentSummary(consent: RebuildConsent): string {
  const lost = consent.lostFeatures.join(', ');
  if (consent.overwritesOriginal) {
    return lost
      ? `This export will replace the original file, and the new file will not include: ${lost}. A backup of the original is saved first.`
      : 'This export will replace the original file with a rebuilt copy that may not keep all of its original formatting. A backup of the original is saved first.';
  }
  return `This copy will not include: ${lost}. Your original file is unchanged.`;
}

/**
 * Run an export; when the host answers that a rebuild would lose parts of
 * the workbook, ask the user and re-send the SAME export (same exportId, so
 * the host reuses the destination the user already picked) only on a yes.
 */
export async function exportWithRebuildConsent(
  request: ArtifactModeExportRequest,
  run: (request: ArtifactModeExportRequest) => Promise<ArtifactModeExportResponse | null>,
  confirm: (consent: RebuildConsent) => Promise<boolean>
): Promise<ArtifactModeExportResponse | null> {
  const identified = { ...request, exportId: request.exportId ?? newExportId() };
  const first = await run(identified);
  if (!first?.rebuildConsent) return first;
  if (!(await confirm(first.rebuildConsent))) return null;
  const confirmed = await run({ ...identified, confirmRebuild: true });
  if (confirmed?.rebuildConsent) throw new Error(confirmed.message);
  return confirmed;
}
