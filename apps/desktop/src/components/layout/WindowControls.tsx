import { useEffect, useState } from 'react';
import { Copy, Minus, Square, X } from 'lucide-react';
import { isWindowsShell } from '@/lib/platform';

// Windows runs with decorations:false (tauri.windows.conf.json), so the
// top bar supplies its own caption buttons. macOS keeps titleBarStyle
// Overlay (native traffic lights) and Linux keeps native decorations —
// this component renders nothing outside the Windows shell.
//
// Known caveat (accepted): the Win11 snap-layout flyout does not appear
// over custom HTML buttons.
export function WindowControls() {
  const [maximized, setMaximized] = useState(false);

  useEffect(() => {
    if (!isWindowsShell) return;
    let cancelled = false;
    let unlisten: (() => void) | undefined;
    void import('@tauri-apps/api/window').then(async ({ getCurrentWindow }) => {
      const win = getCurrentWindow();
      const refresh = async () => {
        const value = await win.isMaximized().catch(() => false);
        if (!cancelled) setMaximized(value);
      };
      await refresh();
      const stop = await win.onResized(() => void refresh()).catch(() => undefined);
      if (cancelled) stop?.();
      else unlisten = stop;
    });
    return () => {
      cancelled = true;
      unlisten?.();
    };
  }, []);

  if (!isWindowsShell) return null;

  const invoke = (action: 'minimize' | 'toggleMaximize' | 'close') => {
    void import('@tauri-apps/api/window')
      .then(({ getCurrentWindow }) => getCurrentWindow()[action]())
      .catch(() => undefined);
  };

  const buttonClass =
    'flex h-12 w-12 items-center justify-center text-foreground-secondary transition-colors hover:bg-background-hover hover:text-foreground';

  return (
    <div className="flex h-12 flex-none items-center" data-testid="window-controls">
      <button
        type="button"
        data-no-window-drag="true"
        className={buttonClass}
        onClick={() => invoke('minimize')}
        aria-label="Minimize window"
        title="Minimize"
      >
        <Minus className="h-4 w-4" />
      </button>
      <button
        type="button"
        data-no-window-drag="true"
        className={buttonClass}
        onClick={() => invoke('toggleMaximize')}
        aria-label={maximized ? 'Restore window' : 'Maximize window'}
        title={maximized ? 'Restore' : 'Maximize'}
      >
        {maximized ? <Copy className="h-3.5 w-3.5" /> : <Square className="h-3.5 w-3.5" />}
      </button>
      <button
        type="button"
        data-no-window-drag="true"
        className="flex h-12 w-12 items-center justify-center text-foreground-secondary transition-colors hover:bg-[#e81123] hover:text-white"
        onClick={() => invoke('close')}
        aria-label="Close window"
        title="Close"
      >
        <X className="h-4 w-4" />
      </button>
    </div>
  );
}
