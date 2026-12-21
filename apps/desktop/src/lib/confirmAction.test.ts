import { afterEach, describe, expect, it, vi } from 'vitest';
import { confirm } from '@tauri-apps/plugin-dialog';
import { showError } from '@/lib/toast';
import { confirmAction } from './confirmAction';

vi.mock('@tauri-apps/plugin-dialog', () => ({ confirm: vi.fn() }));
vi.mock('@/lib/toast', () => ({ showError: vi.fn() }));

afterEach(() => {
  vi.mocked(confirm).mockReset();
  vi.mocked(showError).mockClear();
});

describe('confirmAction', () => {
  it("answers with the native dialog's button, never window.confirm", async () => {
    // The shell's window.confirm: an async function, so always truthy.
    const shellConfirm = vi.fn(async () => false);
    vi.stubGlobal('confirm', shellConfirm);
    try {
      vi.mocked(confirm).mockResolvedValueOnce(false);
      expect(await confirmAction('Remove the key?', 'Remove')).toBe(false);
      vi.mocked(confirm).mockResolvedValueOnce(true);
      expect(await confirmAction('Remove the key?', 'Remove')).toBe(true);
    } finally {
      vi.unstubAllGlobals();
    }
    expect(confirm).toHaveBeenCalledWith('Remove the key?', {
      kind: 'warning',
      okLabel: 'Remove',
      cancelLabel: 'Cancel',
    });
    expect(shellConfirm).not.toHaveBeenCalled();
  });

  it('counts a dialog that cannot open as Cancel, and says so', async () => {
    vi.mocked(confirm).mockRejectedValueOnce(new Error('dialog.message not allowed'));
    expect(await confirmAction('Delete the thread?', 'Delete')).toBe(false);
    expect(showError).toHaveBeenCalledWith(expect.any(Error), 'Could not ask for confirmation', { force: true });
  });
});
