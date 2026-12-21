import { createElement } from 'react';
import { renderToStaticMarkup } from 'react-dom/server';
import { describe, expect, it } from 'vitest';
import { EvidencePruningNote } from './ContextUsageBar';

describe('context pruning explanation', () => {
  it('shows the configured evidence budget independently of full-window compaction', () => {
    const html = renderToStaticMarkup(createElement(EvidencePruningNote, { budget: 12_000 }));
    expect(html).toContain('before full-window compaction');
    expect(html).toContain('~12k-token evidence budget');
    expect(html).toContain('retrieval stubs');
    expect(html).toContain('run activity');
  });
  it('does not invent a budget for old persisted metrics', () => {
    const html = renderToStaticMarkup(createElement(EvidencePruningNote));
    expect(html).toContain('separate evidence budget');
    expect(html).not.toContain('64k');
  });
});
