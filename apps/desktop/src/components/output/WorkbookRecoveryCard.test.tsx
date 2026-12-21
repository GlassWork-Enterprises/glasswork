import { describe, expect, it, vi } from 'vitest';
import { renderToStaticMarkup } from 'react-dom/server';

vi.mock('@/lib/tauri', () => ({ tauriInvoke: vi.fn(), api: { artifactModeExport: vi.fn(), artifactExportReveal: vi.fn() } }));

import { WorkbookRecoveryCard } from './WorkbookRecoveryCard';

const tab = {
  id: 'workbook:1',
  surfaceId: 'workroom' as const,
  title: 'Mortgage Model',
  createdAt: 0,
  updatedAt: 0,
  kind: 'workbook' as const,
  modelId: 'sheet_model_abc',
  boundPath: '/Users/me/Demos/Mortgage Model.xlsx',
  appliedBatches: 9,
};

describe('WorkbookRecoveryCard', () => {
  it('keeps a prior confirmed copy distinct from a newer unconfirmed attempt', () => {
    const recoveryOutput = { id: 'owned', threadId: 'thread', kind: 'workbook', title: tab.title,
      status: 'ready', createdAt: '', updatedAt: '', content: { modelId: tab.modelId,
        exportedPath: '/chosen/confirmed.xlsx',
        exportAttempt: { id: 'newer', path: '/chosen/unconfirmed.xlsx', status: 'pending' } } };
    const markup = renderToStaticMarkup(<WorkbookRecoveryCard tab={{ ...tab, recoveryOutput }} />);
    expect(markup).toContain('Exported to /chosen/confirmed.xlsx');
    expect(markup).toContain('An export attempt is unconfirmed');
    expect(markup).not.toContain('Exported to /chosen/unconfirmed.xlsx');
  });

  it('retains an unconfirmed chosen path without treating it as a saved receipt', () => {
    const recoveryOutput = { id: 'owned', threadId: 'thread', kind: 'workbook', title: tab.title,
      status: 'unexported', createdAt: '', updatedAt: '', content: { modelId: tab.modelId,
        exportAttempt: { id: 'attempt', path: '/chosen/unconfirmed.xlsx', status: 'pending' } } };
    const markup = renderToStaticMarkup(<WorkbookRecoveryCard tab={{ ...tab, recoveryOutput }} />);
    expect(markup).toContain('/chosen/unconfirmed.xlsx');
    expect(markup).toContain('An export attempt is unconfirmed');
    expect(markup).toContain('Inspect chosen file');
    expect(markup).not.toContain('Exported to');
  });

  it('rehydrates a durable export receipt without claiming the stopped task completed', () => {
    const recoveryOutput = {
      id: 'owned', threadId: 'thread', kind: 'workbook', title: tab.title,
      status: 'ready', createdAt: '', updatedAt: '',
      content: { modelId: tab.modelId, exportedPath: '/chosen/recovered.xlsx' },
    };
    const markup = renderToStaticMarkup(<WorkbookRecoveryCard tab={{ ...tab, recoveryOutput }} />);
    expect(markup).toContain('/chosen/recovered.xlsx');
    expect(markup).toContain('Show in folder');
    expect(markup).toContain('task remains incomplete');
    expect(markup).not.toContain('stopped before exporting this working revision');
  });

  it('names the workbook, its edits, and the export action', () => {
    const markup = renderToStaticMarkup(<WorkbookRecoveryCard tab={tab} />);
    expect(markup).toContain('Mortgage Model');
    expect(markup).toContain('9 edit batches applied');
    expect(markup).toContain('/Users/me/Demos/Mortgage Model.xlsx');
    expect(markup).toContain('Export workbook');
    expect(markup).toContain('stopped before exporting this working revision');
  });

  it('keeps the edit count singular for one batch', () => {
    const markup = renderToStaticMarkup(
      <WorkbookRecoveryCard tab={{ ...tab, appliedBatches: 1 }} />
    );
    expect(markup).toContain('1 edit batch applied');
  });
});
