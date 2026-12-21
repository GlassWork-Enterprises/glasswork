import type { ConversationCitation } from '@/lib/ipc/research';
import { describe, expect, it } from 'vitest';
import { citationSourceUrl } from '@/lib/citations';

function citation(overrides: Partial<ConversationCitation>): ConversationCitation {
  return {
    id: 'citation-1',
    runId: 'run-1',
    assistantMessageId: 'message-1',
    sourceRefId: 'source-1',
    quote: 'Evidence',
    ...overrides,
  } as ConversationCitation;
}

describe('citationSourceUrl', () => {
  it('prefers canonical web metadata and accepts location fallbacks', () => {
    expect(citationSourceUrl(citation({
      location: 'https://fallback.example/article',
      metadata: { uri: 'https://source.example/report' },
    }))).toBe('https://source.example/report');
    expect(citationSourceUrl(citation({ locationLabel: 'https://example.com/path' })))
      .toBe('https://example.com/path');
  });

  it('rejects non-web and malformed source locations', () => {
    expect(citationSourceUrl(citation({ location: '/tmp/report.pdf' }))).toBeNull();
    expect(citationSourceUrl(citation({ location: 'not a URL' }))).toBeNull();
  });
});
