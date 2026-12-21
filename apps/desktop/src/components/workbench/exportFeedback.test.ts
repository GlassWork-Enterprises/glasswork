import { readFileSync } from 'node:fs';
import { beforeEach, describe, expect, it, vi } from 'vitest';
import type { ArtifactModeExportResponse } from '@/lib/ipc/artifacts';
import { showArtifactExportFeedback } from './exportFeedback';

const mocks = vi.hoisted(() => ({
  error: vi.fn(), success: vi.fn(), warning: vi.fn(), action: vi.fn(),
  open: vi.fn(), reveal: vi.fn(),
}));
vi.mock('@/lib/toast', () => ({ showError: mocks.error, showSuccess: mocks.success, showWarning: mocks.warning, showWithAction: mocks.action }));
vi.mock('@/lib/tauri', () => ({ api: { artifactExportOpen: mocks.open, artifactExportReveal: mocks.reveal } }));
const plain = 'Lossless in-place export: patched the original workbook package. 1 worksheet was rewritten from the model with formatting kept. Macros, media, and other unmodeled parts are preserved byte-for-byte.';
const limitation = 'Calculation limitation: the imported workbook contained 1 what-if data-table formula(s). GlassWork does not recalculate data tables, so their results are the imported cached values and may be stale after input edits.';
function receipt(message = plain): ArtifactModeExportResponse {
  return { status: 'exported', path: '/tmp/synthetic.xlsx', format: 'xlsx', message };
}
beforeEach(() => { vi.clearAllMocks(); mocks.open.mockResolvedValue(undefined); mocks.reveal.mockResolvedValue(undefined); });
describe('successful export feedback', () => {
  it('retains the actual backend stale-cache warning with both file actions', () => {
    const path = process.env.GLASSWORK_TEST_EXPORT_RECEIPT;
    // Normal unit runs use the same receipt shape; the offline integration
    // runner supplies the JSON captured from the real Rust export worker.
    const actual = path ? JSON.parse(readFileSync(path, 'utf8')) as ArtifactModeExportResponse : receipt(`${plain} ${limitation}`);
    expect(actual.status).toBe('exported'); expect(actual.message).toContain(limitation);
    showArtifactExportFeedback(actual);
    expect(mocks.action.mock.calls[0][1]).toContain('may be stale after input edits');
    expect(mocks.action.mock.calls[0][2]).toBe('Open file');
    expect(mocks.action.mock.calls[0][4].label).toBe('Reveal in Finder');
  });
  it('keeps plain retained-package success quiet', () => {
    showArtifactExportFeedback(receipt());
    expect(mocks.action).toHaveBeenCalledWith('Exported', undefined, 'Open file', expect.any(Function), { label: 'Reveal in Finder', onClick: expect.any(Function) });
  });
  it.each(['All 2 worksheets are byte-identical.', '2 worksheets were rewritten from the model with formatting kept.', '1 of 2 worksheets rewritten from the model with formatting kept; the other 1 is byte-identical.'])('keeps plain worksheet summaries quiet: %s', (summary) => {
    showArtifactExportFeedback(receipt(plain.replace('1 worksheet was rewritten from the model with formatting kept.', summary)));
    expect(mocks.action.mock.calls[0][1]).toBeUndefined();
  });
  it('keeps plain newly-created success quiet', () => {
    showArtifactExportFeedback(receipt('Spreadsheet exported with formulas, formatting, comments, and provenance metadata.'));
    expect(mocks.action.mock.calls[0][1]).toBeUndefined();
  });
  it('preserves other meaningful retained-export notes', () => {
    const message = 'In-place export with kept anchors: some retained items were left as written. Check them in Excel.';
    showArtifactExportFeedback(receipt(message));
    expect(mocks.action.mock.calls[0][1]).toBe(message);
  });
  it('does not hide unknown additional notes on a lossless package receipt', () => {
    showArtifactExportFeedback(receipt(`${plain} Additional export note: inspect the workbook.`));
    expect(mocks.action.mock.calls[0][1]).toContain('Additional export note');
  });
  it('opens and reveals exactly the successful exported path', async () => {
    showArtifactExportFeedback(receipt(`${plain} ${limitation}`));
    mocks.action.mock.calls[0][3](); mocks.action.mock.calls[0][4].onClick();
    await Promise.resolve();
    expect(mocks.open).toHaveBeenCalledWith('/tmp/synthetic.xlsx'); expect(mocks.reveal).toHaveBeenCalledWith('/tmp/synthetic.xlsx');
  });
  it('retains existing rebuild disclosure behavior', () => {
    showArtifactExportFeedback(receipt('Rebuilt workbook: original media are not preserved.'));
    expect(mocks.warning).toHaveBeenCalledWith('Exported with reduced fidelity', expect.stringContaining('original media are not preserved'));
    expect(mocks.action).not.toHaveBeenCalled();
  });
  it('is silent for cancellation and preserves pathless feedback', () => {
    showArtifactExportFeedback({ ...receipt(), status: 'cancelled' }); expect(mocks.action).not.toHaveBeenCalled();
    showArtifactExportFeedback({ ...receipt('Saved without a path'), path: null }); expect(mocks.success).toHaveBeenCalledWith('Saved without a path');
  });
  it('retains open/reveal failure handling', async () => {
    const error = new Error('synthetic failure'); mocks.open.mockRejectedValue(error); mocks.reveal.mockRejectedValue(error);
    showArtifactExportFeedback(receipt()); mocks.action.mock.calls[0][3](); mocks.action.mock.calls[0][4].onClick(); await Promise.resolve();
    await vi.waitFor(() => { expect(mocks.error).toHaveBeenCalledWith(error, 'Could not open file'); expect(mocks.error).toHaveBeenCalledWith(error, 'Could not reveal file'); });
  });
});
