import { isMac } from '@/lib/keyboard';
import { tauriInvoke } from '@/lib/tauri';

interface ClipboardRead {
  owned: boolean;
  text: string | null;
}

/** Native plain-text clipboard access for explicit Mac spreadsheet gestures. */
export const macSpreadsheetClipboard = {
  available: () => isMac && typeof window !== 'undefined' && '__TAURI_INTERNALS__' in window,
  generation: () => tauriInvoke<string>('spreadsheet_clipboard_generation'),
  write: (text: string, expectedGeneration: string) =>
    tauriInvoke<string | null>('spreadsheet_clipboard_write', { text, expectedGeneration }),
  read: (ownedGeneration: string | null) =>
    tauriInvoke<ClipboardRead>('spreadsheet_clipboard_read', { ownedGeneration }),
};
