import { describe, expect, it, vi } from 'vitest';
import type {
  ArtifactModeExportRequest,
  ArtifactModeExportResponse,
  RebuildConsent,
} from '@/lib/ipc/artifacts';
import { exportWithRebuildConsent, rebuildConsentSummary } from './rebuildConsent';

const consent = (overrides: Partial<RebuildConsent> = {}): RebuildConsent => ({
  lostFeatures: ['3 charts', '1 pivot table', 'macros (VBA)'],
  droppedParts: ['xl/charts/chart1.xml', 'xl/pivotTables/pivotTable1.xml', 'xl/vbaProject.bin'],
  overwritesOriginal: false,
  reason: 'the in-place patch failed (cell sparklines)',
  ...overrides,
});

const request: ArtifactModeExportRequest = {
  kind: 'spreadsheet',
  title: 'Model',
  format: 'xlsx',
  modelId: 'sheet_model_a',
};

const needsConsent: ArtifactModeExportResponse = {
  status: 'needs_consent',
  path: '/tmp/Model.xlsx',
  format: 'xlsx',
  message: 'Needs confirmation',
  rebuildConsent: consent(),
};

const exported: ArtifactModeExportResponse = {
  status: 'exported',
  path: '/tmp/Model.xlsx',
  format: 'xlsx',
  message: 'Rebuilt workbook',
};

describe('rebuildConsentSummary', () => {
  it('names what a new copy loses and that the original is unchanged', () => {
    expect(rebuildConsentSummary(consent())).toBe(
      'This copy will not include: 3 charts, 1 pivot table, macros (VBA). Your original file is unchanged.'
    );
  });

  it('says an overwrite replaces the original and that a backup comes first', () => {
    const summary = rebuildConsentSummary(consent({ overwritesOriginal: true }));
    expect(summary).toContain('replace the original file');
    expect(summary).toContain('will not include: 3 charts, 1 pivot table, macros (VBA)');
    expect(summary).toContain('A backup of the original is saved first.');
    expect(
      rebuildConsentSummary(consent({ overwritesOriginal: true, lostFeatures: [], droppedParts: [] }))
    ).toContain('replace the original file with a rebuilt copy');
  });
});

describe('exportWithRebuildConsent', () => {
  it('passes a plain export straight through without asking', async () => {
    const run = vi.fn().mockResolvedValue(exported);
    const confirm = vi.fn();
    await expect(exportWithRebuildConsent(request, run, confirm)).resolves.toBe(exported);
    expect(confirm).not.toHaveBeenCalled();
    expect(run).toHaveBeenCalledTimes(1);
  });

  it('writes nothing more when the user cancels', async () => {
    const run = vi.fn().mockResolvedValue(needsConsent);
    const confirm = vi.fn().mockResolvedValue(false);
    await expect(exportWithRebuildConsent(request, run, confirm)).resolves.toBeNull();
    expect(confirm).toHaveBeenCalledWith(needsConsent.rebuildConsent);
    expect(run).toHaveBeenCalledTimes(1);
    expect(run.mock.calls[0][0].confirmRebuild).toBeUndefined();
  });

  it('re-sends the same export with confirmRebuild on "Export anyway"', async () => {
    const run = vi.fn().mockResolvedValueOnce(needsConsent).mockResolvedValueOnce(exported);
    const confirm = vi.fn().mockResolvedValue(true);
    await expect(exportWithRebuildConsent(request, run, confirm)).resolves.toBe(exported);
    const [first, second] = run.mock.calls.map(([sent]) => sent as ArtifactModeExportRequest);
    expect(first.exportId).toEqual(expect.any(String));
    expect(second).toEqual({ ...first, confirmRebuild: true });
  });

  it('fails loudly if the confirmed export still asks', async () => {
    const run = vi.fn().mockResolvedValue(needsConsent);
    await expect(
      exportWithRebuildConsent(request, run, vi.fn().mockResolvedValue(true))
    ).rejects.toThrow('Needs confirmation');
  });
});
