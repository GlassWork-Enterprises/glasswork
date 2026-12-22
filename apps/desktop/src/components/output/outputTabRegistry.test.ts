import { describe, expect, it, vi } from 'vitest';

vi.mock('@/lib/tauri', () => ({ tauriInvoke: vi.fn(), api: {} }));

import { hasOutputTabRenderer } from './outputTabRegistry';

describe('output tab renderers', () => {
  // A tab persisted by an earlier build must not come back as a live frame
  // on the agent-written URL it stored.
  it.each(['browser', 'website', 'artifact_versions'])('has none for a persisted %s tab', (kind) => {
    expect(hasOutputTabRenderer(kind)).toBe(false);
  });

  it('keeps the kinds this build opens', () => {
    expect(['document', 'terminal', 'source', 'plan', 'workbook'].every(hasOutputTabRenderer)).toBe(true);
  });
});
