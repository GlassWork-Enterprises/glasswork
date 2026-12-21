import { describe, expect, it, vi } from 'vitest';
import { renderToStaticMarkup } from 'react-dom/server';

// FileChip pulls in lib/fileOpen; stub its IPC/toast/store edges so the
// chip renders in the node test environment (no interaction is exercised
// here — click routing is covered by fileOpen.test.ts and the e2e specs).
vi.mock('@/lib/tauri', () => ({ api: {} }));
vi.mock('@/lib/toast', () => ({ showError: vi.fn() }));
vi.mock('@/stores/projectStore', () => ({
  useProjectStore: { getState: () => ({ projects: [] }) },
}));

import { FileChip } from './FileChip';

describe('FileChip', () => {
  it('shows the file-type label, basename, and open/reveal affordances', () => {
    const markup = renderToStaticMarkup(
      <FileChip path="/tmp/handoff/outputs/portfolio-model.xlsx" />
    );
    expect(markup).toContain('XLSX');
    expect(markup).toContain('portfolio-model.xlsx');
    expect(markup).toContain('Open /tmp/handoff/outputs/portfolio-model.xlsx');
    expect(markup).toContain('Reveal /tmp/handoff/outputs/portfolio-model.xlsx in folder');
  });

  it.each([
    ['/tmp/report.docx', 'DOCX'],
    ['/tmp/deck.pptx', 'PPTX'],
    ['/tmp/summary.pdf', 'PDF'],
    ['/tmp/data.csv', 'CSV'],
    ['/tmp/Makefile', 'FILE'],
  ])('labels %s as %s', (path, label) => {
    const markup = renderToStaticMarkup(<FileChip path={path} />);
    expect(markup).toContain(`>${label}<`);
  });

  it('prefers an explicit label over the basename', () => {
    const markup = renderToStaticMarkup(
      <FileChip path="/tmp/outputs/model_v03.xlsx" label="Portfolio model" />
    );
    expect(markup).toContain('Portfolio model');
    // The full path stays discoverable through the affordance titles.
    expect(markup).toContain('Open /tmp/outputs/model_v03.xlsx');
  });

  it('uses the Workbench title when a saved artifact overrides the primary action', () => {
    const markup = renderToStaticMarkup(
      <FileChip
        path="/tmp/outputs/memo_v03.docx"
        onOpen={() => undefined}
        openLabel="Open here"
        openTitle="Open /tmp/outputs/memo_v03.docx in Workbench"
      />
    );
    expect(markup).toContain('aria-label="Open here"');
    expect(markup).toContain('Open /tmp/outputs/memo_v03.docx in Workbench');
  });

  it('falls back to the basename when the label is blank', () => {
    const markup = renderToStaticMarkup(<FileChip path="/tmp/outputs/model.xlsx" label="  " />);
    expect(markup).toContain('model.xlsx');
  });
});
