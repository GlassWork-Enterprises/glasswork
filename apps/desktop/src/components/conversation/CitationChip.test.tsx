import type { ConversationCitation } from '@/lib/ipc/research';
/** Contract tests for shared conversation citation chips. */
import { describe, expect, it, vi } from 'vitest';
import { renderToStaticMarkup } from 'react-dom/server';

// CitationChip pulls in shell/toast IPC edges; stub them so the chip
// renders in the node test environment (click routing is covered by the
// workroom-citation-chips e2e spec).
vi.mock('@/lib/shell', () => ({ openInBrowser: vi.fn() }));
vi.mock('@/lib/toast', () => ({ showError: vi.fn() }));
import { CitationChip, CitationHoverContent } from './CitationChip';

const citation = {
  id: 'kc_source_1',
  sourceTitle: 'Jannik Sinner - Wikipedia',
  metadata: { url: 'https://en.wikipedia.org/wiki/Jannik_Sinner' },
} as unknown as ConversationCitation;

describe('CitationChip', () => {
  it('renders a clickable chip for a marker backed by a citation record', () => {
    const markup = renderToStaticMarkup(
      <CitationChip label="1" citation={citation} />
    );
    expect(markup).toContain('>1</button>');
    expect(markup).toContain('aria-disabled="false"');
  });

  it('never renders a metadata-unavailable placeholder', () => {
    // The chip requires a citation record by contract; markers without one
    // are omitted from the answer (see tokenizeCitedAnswer), so the old
    // "Citation source metadata is not available" fallback is gone.
    const markup = renderToStaticMarkup(
      <CitationChip label="2" citation={citation} />
    );
    expect(markup).not.toContain('Citation source metadata is not available');
  });

  it('keeps spreadsheet hover content to the workbook title and anchor', () => {
    const spreadsheetCitation = {
      id: 'sheet_source_1',
      sourceTitle: 'Transaction log raw copy.xlsx',
      anchorLabel: 'CAC!C5',
      excerpt: 'Row 9 | CAC!C5 | sheet_name: CAC | cell_ref: C5 | display_value: 2016 Q2',
      metadata: {
        sourceType: 'spreadsheet',
        uri: 'https://example.com/workbook.xlsx',
      },
    } as unknown as ConversationCitation;

    const markup = renderToStaticMarkup(<CitationHoverContent citation={spreadsheetCitation} />);
    expect(markup).toContain('Transaction log raw copy.xlsx');
    expect(markup).toContain('CAC!C5');
    expect(markup).not.toContain('sheet_name');
    expect(markup).not.toContain('example.com');
  });
});
