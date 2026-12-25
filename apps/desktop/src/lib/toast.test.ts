import { readFileSync } from 'node:fs';
import { beforeEach, describe, expect, it, vi } from 'vitest';
import { useNavigationStore } from '@/stores/navigationStore';

const toastMock = vi.hoisted(() =>
  Object.assign(vi.fn(), {
    success: vi.fn(),
    error: vi.fn(),
    warning: vi.fn(),
    info: vi.fn(),
    loading: vi.fn(),
    dismiss: vi.fn(),
  })
);

vi.mock('sonner', () => ({ toast: toastMock }));

import { categorizeError, describeErrorSafely, showError, showInfo, showSuccess } from './toast';

describe('Workroom toast policy', () => {
  beforeEach(() => {
    vi.clearAllMocks();
    useNavigationStore.setState({ activeTab: 'workroom' });
  });

  it('keeps Workroom notifications in the inline ledger', () => {
    showError(new Error('Agent failed'), 'Agent error');
    showSuccess('Task complete');

    expect(toastMock.error).not.toHaveBeenCalled();
    expect(toastMock.success).not.toHaveBeenCalled();
  });

  it('force shows a user-action failure while Workroom is active', () => {
    // Open-in-Workbench chip clicks have no ledger entry: without the bypass
    // the failure is completely silent (a dead chip).
    showError(new Error('Workbench handoff failed'), 'Could not open model.xlsx in Workbench', {
      force: true,
    });

    expect(toastMock.error).toHaveBeenCalledWith(
      'Could not open model.xlsx in Workbench',
      expect.objectContaining({ description: 'Workbench handoff failed' })
    );
  });

  it('retains toast behavior on other surfaces', () => {
    useNavigationStore.setState({ activeTab: 'workbench' });

    showError(new Error('Export failed'), 'Workbench error');

    expect(toastMock.error).toHaveBeenCalledWith(
      'Workbench error',
      expect.objectContaining({ description: 'Export failed' })
    );
  });

  it('passes a stable id through showInfo so chord repeats replace, not stack', () => {
    useNavigationStore.setState({ activeTab: 'workbench' });

    showInfo('Nothing to undo', undefined, { id: 'spreadsheet-history-empty' });
    showInfo('Nothing to redo', undefined, { id: 'spreadsheet-history-empty' });

    expect(toastMock.info).toHaveBeenNthCalledWith(
      1,
      'Nothing to undo',
      expect.objectContaining({ id: 'spreadsheet-history-empty' })
    );
    expect(toastMock.info).toHaveBeenNthCalledWith(
      2,
      'Nothing to redo',
      expect.objectContaining({ id: 'spreadsheet-history-empty' })
    );
  });
});

describe('categorizeError', () => {
  // The tauri shell plugin rejects out-of-scope open() calls with this
  // message. It contains 'validation', which used to surface as the
  // user-input 'Invalid input' copy — the app blocked the action; the
  // user's data was fine.
  const scopeDenial =
    'Scoped command argument at position 0 was found, but failed regex validation ' +
    String.raw`^((mailto:\w+)|(tel:\w+)|(https?://\w+)).+`;

  it('routes tauri plugin scope denials to blocked, not validation', () => {
    expect(categorizeError(new Error(scopeDenial))).toBe('blocked');
    expect(categorizeError(new Error('program not allowed on the configured shell scope: open'))).toBe(
      'blocked'
    );
  });

  it('shows the blocked copy instead of the Invalid input copy', () => {
    useNavigationStore.setState({ activeTab: 'workbench' });

    showError(new Error(scopeDenial), 'Could not open file');

    expect(toastMock.error).toHaveBeenCalledWith(
      'Could not open file',
      expect.objectContaining({ description: 'The app blocked this action.' })
    );
  });

  it('keeps genuine validation errors in the validation bucket', () => {
    expect(categorizeError(new Error('Invalid input: rows must be positive'))).toBe('validation');
  });

  it('does not mistake author or authoritative projection errors for authentication failures', () => {
    expect(categorizeError(new Error('The authoritative spreadsheet projection failed'))).toBe(
      'unknown'
    );
    expect(categorizeError(new Error('Could not restore the comment author'))).toBe('unknown');
    expect(categorizeError(new Error('Auth failed for provider'))).toBe('auth');
  });

  // artifact_export_open rejects a stale chip's path with this message.
  // It contains 'file', which used to fall into the generic 'A file
  // operation failed.' copy — the honest story is that the file is gone.
  it('routes backend missing-file errors to not_found, not the generic file bucket', () => {
    expect(
      categorizeError(
        new Error('Exported file no longer exists: /Users/x/Documents/GlassWork/report_v05.docx')
      )
    ).toBe('not_found');
    expect(categorizeError(new Error('Document file does not exist: /tmp/gone.xlsx'))).toBe(
      'not_found'
    );
  });

  it('routes path-shaped does-not-exist errors to not_found', () => {
    expect(
      categorizeError(new Error('Working directory does not exist: /Users/x/projects/gone'))
    ).toBe('not_found');
    // A path fragment alone marks the message file-shaped even without a
    // file/path/directory keyword before the marker.
    expect(categorizeError(new Error('watch target does not exist: /tmp/foo'))).toBe('not_found');
  });

  // Ledger and provider errors reuse the 'does not exist' phrasing for
  // entities ("thread <id> does not exist", "model does not exist"). Those
  // are not missing files: the moved-or-deleted copy would hide the real
  // message.
  it('keeps entity does-not-exist errors out of the not_found bucket', () => {
    expect(categorizeError(new Error('run 42 does not exist'))).toBe('unknown');
    expect(categorizeError(new Error('thread f3a1c2 does not exist'))).toBe('unknown');
    expect(categorizeError(new Error('model gpt-x does not exist'))).toBe('unknown');
  });

  it('shows the real message for an entity does-not-exist error', () => {
    useNavigationStore.setState({ activeTab: 'workbench' });

    showError(new Error('model gpt-x does not exist'), 'Run failed');

    expect(toastMock.error).toHaveBeenCalledWith(
      'Run failed',
      expect.objectContaining({ description: 'model gpt-x does not exist' })
    );
  });

  it('shows the moved-or-deleted copy when opening a missing exported file', () => {
    useNavigationStore.setState({ activeTab: 'workbench' });

    showError(
      new Error('Exported file no longer exists: /tmp/report_v05.docx'),
      'Could not open report_v05.docx'
    );

    expect(toastMock.error).toHaveBeenCalledWith(
      'Could not open report_v05.docx',
      expect.objectContaining({
        description: 'The file or folder was not found. It may have been moved or deleted.',
      })
    );
  });
  it('distinguishes an unavailable PDF reader from a missing PDF in the import dialog and toast', () => {
    const code = 'GW-IMPORT-PDF-BACKEND-UNAVAILABLE';
    const host = readFileSync(new URL('../../src-tauri/src/artifact_import.rs', import.meta.url), 'utf8');
    expect(host).toContain(`"${code}"`);
    const guidance = describeErrorSafely(code, 'Could not add this source.');
    expect(guidance).toContain('GlassWork could not start its PDF reader.');
    const missing = `Document file does not exist: /tmp/${code}.pdf`;
    expect(describeErrorSafely(missing, 'Failed')).toContain('moved or deleted');
    useNavigationStore.setState({ activeTab: 'workbench' });
    showError(new Error(code), 'Import failed');
    expect(toastMock.error).toHaveBeenCalledWith('Import failed', expect.objectContaining({ description: guidance }));
  });
  it('renders controlled What-If preservation guidance without generic file classification', () => {
    const message = 'Export blocked to protect a what-if data table. Undo the conflicting edit, then export again. To keep that edit, use Excel and import the workbook again. Nothing was written. Reference: GW-EXPORT-WHATIF.';
    expect(categorizeError(new Error(message))).toBe('unknown');
    useNavigationStore.setState({ activeTab: 'workbench' });
    showError(new Error(message), 'Document export failed');
    expect(toastMock.error).toHaveBeenCalledWith('Document export failed', expect.objectContaining({ description: message }));
    expect(message).not.toMatch(/not found|permission denied|token=|\/Users\//);
  });

});


describe('workbook epoch refusal guidance', () => {
  it('keeps stable actionable copy without echoing arbitrary error suffixes', () => {
    useNavigationStore.setState({ activeTab: 'workbench' });
    for (const suffix of ['file not found', '/Users/Synthetic/private.xlsx?token=secret', 'permission denied']) {
      const error = new Error(`GW-DATE-SYSTEM-1904: ${suffix}`);
      const copy = describeErrorSafely(error, 'Could not open workbook');
      expect(copy).toContain('1904 date system');
      expect(copy).toContain('do not just toggle');
      expect(copy).not.toContain(suffix);
      showError(error, 'Export stopped');
      expect(toastMock.error).toHaveBeenLastCalledWith('Export stopped', expect.objectContaining({ description: copy }));
    }
  });
  it('explains unavailable provenance without claiming epoch support', () => {
    expect(describeErrorSafely('GW-DATE-SYSTEM-UNVERIFIED: internal path', 'Failed')).toContain('could not be verified');
  });
});


it('locks backend refusal codes to the safe frontend guidance', () => {
  const backend = readFileSync(new URL('../../src-tauri/src/spreadsheet/date_system.rs', import.meta.url), 'utf8');
  for (const code of ['GW-DATE-SYSTEM-1904:', 'GW-DATE-SYSTEM-UNVERIFIED:']) {
    expect(backend).toContain(code);
    expect(describeErrorSafely(new Error(`${code} private file not found`), 'fallback')).not.toBe('fallback');
    expect(describeErrorSafely(new Error(`${code} private file not found`), 'fallback')).not.toContain('private file');
  }
});
