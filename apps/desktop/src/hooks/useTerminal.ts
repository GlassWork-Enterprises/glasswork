import { useEffect, useRef, useCallback } from 'react';
import { Terminal } from '@xterm/xterm';
import { FitAddon } from '@xterm/addon-fit';
import { createTerminal, setupTerminalAddons, getTerminalDimensions } from '@/lib/terminal';
import { api, tauriListen } from '@/lib/tauri';
import { showError } from '@/lib/toast';
import { useTerminalStore } from '@/stores/terminalStore';
import { useSettingsStore } from '@/stores/settingsStore';

export function useTerminal(
  sessionId: string,
  containerRef: React.RefObject<HTMLDivElement | null>,
  workingDirectory?: string | null
) {
  const terminalRef = useRef<Terminal | null>(null);
  const fitAddonRef = useRef<FitAddon | null>(null);
  const { registerTerminal, unregisterTerminal } = useTerminalStore();
  const { settings } = useSettingsStore();

  useEffect(() => {
    if (!containerRef.current || !sessionId || workingDirectory === undefined) return;

    // Cancelled flag to prevent StrictMode double-mount listener leaks
    let cancelled = false;

    // Create terminal
    const terminal = createTerminal({
      fontSize: settings?.terminal.fontSize,
      fontFamily: settings?.terminal.fontFamily,
      cursorBlink: settings?.terminal.cursorBlink,
      scrollback: settings?.terminal.scrollback,
    });

    terminalRef.current = terminal;

    let ptyReady = false;
    let pendingResize: { cols: number; rows: number } | null = null;
    let lastSyncedSize: { cols: number; rows: number } | null = null;
    const syncPtySize = (cols: number, rows: number, force = false) => {
      if (cancelled) return;
      if (!ptyReady) {
        pendingResize = { cols, rows };
        return;
      }
      if (
        !force &&
        lastSyncedSize &&
        lastSyncedSize.cols === cols &&
        lastSyncedSize.rows === rows
      ) {
        return;
      }
      lastSyncedSize = { cols, rows };
      api.ptyResize(sessionId, cols, rows).catch(() => {});
    };

    // Setup addons — pass resize callback so real container resizes sync to PTY.
    const { fit, search, dispose } = setupTerminalAddons(terminal, containerRef.current, syncPtySize);
    fitAddonRef.current = fit;

    // Register in store
    registerTerminal(sessionId, terminal, fit, search, dispose);

    // Get real terminal dimensions before creating PTY
    const { cols, rows } = getTerminalDimensions(fit);
    lastSyncedSize = { cols, rows };

    // Listen for PTY output FIRST, then reconnect — ensures no output is lost
    let unlistenOutput: (() => void) | null = null;
    let attachTimer: ReturnType<typeof setTimeout> | null = null;
    tauriListen<{ sessionId: string; data: string }>('pty:output', (payload) => {
      if (!cancelled && payload.sessionId === sessionId && terminalRef.current) {
        terminalRef.current.write(payload.data);
      }
    }).then((unlisten) => {
      if (cancelled) {
        unlisten();
        return;
      }
      unlistenOutput = unlisten;

      // Ensure PTY exists with correct dimensions from the start. Reattach
      // must never write shell input: doing so can create duplicate prompts
      // during dev remounts or when a session was started before the UI mounted.
      attachTimer = setTimeout(() => {
        if (cancelled) return;
        api.ptyReconnect(sessionId, workingDirectory ?? undefined, cols, rows).then((result) => {
          if (cancelled) return;
          ptyReady = true;
          if (result === 'existing') {
            // Existing PTY may have stale dimensions. Do not send input just to
            // repaint the prompt; the PTY is user-owned once it exists.
            syncPtySize(cols, rows, true);
          } else if (
            pendingResize &&
            (pendingResize.cols !== cols || pendingResize.rows !== rows)
          ) {
            syncPtySize(pendingResize.cols, pendingResize.rows);
          }
          // New PTYs already have correct dimensions — no resize needed
        }).catch((error) => {
          showError(error, 'Could not open terminal');
        });
      }, 0);
    });

    // Send input to PTY
    const onData = terminal.onData((data) => {
      api.ptyWrite(sessionId, data).catch(console.error);
    });

    // Handle resize
    const onResize = terminal.onResize(({ cols, rows }) => {
      syncPtySize(cols, rows);
    });

    return () => {
      cancelled = true;
      onData.dispose();
      onResize.dispose();
      if (attachTimer) clearTimeout(attachTimer);
      if (unlistenOutput) unlistenOutput();
      unregisterTerminal(sessionId);
    };
  }, [sessionId, containerRef, registerTerminal, unregisterTerminal, settings, workingDirectory]);

  const focus = useCallback(() => {
    terminalRef.current?.focus();
  }, []);

  const fit = useCallback(() => {
    if (fitAddonRef.current) {
      fitAddonRef.current.fit();
      const { cols, rows } = getTerminalDimensions(fitAddonRef.current);
      api.ptyResize(sessionId, cols, rows).catch(console.error);
    }
  }, [sessionId]);

  const write = useCallback((data: string) => {
    terminalRef.current?.write(data);
  }, []);

  const clear = useCallback(() => {
    terminalRef.current?.clear();
  }, []);

  return { terminal: terminalRef.current, focus, fit, write, clear };
}
