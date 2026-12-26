import { useEffect, useRef, useCallback } from 'react';
import { Terminal } from '@xterm/xterm';
import { createTerminal, setupTerminalAddons, getTerminalDimensions, type HoldableFitAddon } from '@/lib/terminal';
import { api } from '@/lib/tauri';
import { connectTerminal } from '@/lib/terminalConnection';
import { showError } from '@/lib/toast';
import { useTerminalStore } from '@/stores/terminalStore';
import { useSettingsStore } from '@/stores/settingsStore';

export function useTerminal(
  sessionId: string,
  containerRef: React.RefObject<HTMLDivElement | null>,
  workingDirectory?: string | null
) {
  const terminalRef = useRef<Terminal | null>(null);
  const fitAddonRef = useRef<HoldableFitAddon | null>(null);
  const { registerTerminal, unregisterTerminal } = useTerminalStore();
  const fontSize = useSettingsStore((s) => s.settings?.terminal.fontSize);
  const fontFamily = useSettingsStore((s) => s.settings?.terminal.fontFamily);
  const cursorBlink = useSettingsStore((s) => s.settings?.terminal.cursorBlink);
  const scrollback = useSettingsStore((s) => s.settings?.terminal.scrollback);

  useEffect(() => {
    if (!containerRef.current || !sessionId || workingDirectory === undefined) return;

    let cancelled = false;

    // Later changes to these settings reach the live terminal in the effects
    // below. They must not build another one.
    const terminal = createTerminal(useSettingsStore.getState().settings?.terminal);

    terminalRef.current = terminal;

    let ptyReady = false;
    let pendingResize: { cols: number; rows: number } | null = null;
    let lastSyncedSize: { cols: number; rows: number } | null = null;
    const syncPtySize = (cols: number, rows: number) => {
      if (cancelled) return;
      if (!ptyReady) {
        pendingResize = { cols, rows };
        return;
      }
      if (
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

    // The first message rebuilds the screen for exactly this size, so the
    // terminal keeps it until that message is loaded.
    const { cols, rows } = terminal;
    lastSyncedSize = { cols, rows };
    fit.hold();
    let firstMessage: 'awaited' | 'loading' | 'loaded' = 'awaited';

    // Reattach must never write shell input: doing so can create duplicate
    // prompts during dev remounts or when a session was started before the UI
    // mounted.
    const connection = connectTerminal({
      sessionId,
      workingDirectory,
      cols,
      rows,
      scrollbackLines: terminal.options.scrollback ?? 0,
      write: (bytes, parsed) => {
        if (firstMessage !== 'awaited') return terminal.write(bytes, parsed);
        firstMessage = 'loading';
        terminal.write(bytes, () => {
          firstMessage = 'loaded';
          parsed();
          if (!cancelled) fit.release();
        });
      },
    });
    connection.ready.then(() => {
      if (cancelled) return;
      ptyReady = true;
      // Attaching gave the shell this terminal's size.
      if (pendingResize) syncPtySize(pendingResize.cols, pendingResize.rows);
    }).catch((error) => {
      if (cancelled) return;
      fit.release();
      showError(error, 'Could not open terminal');
    });

    // Send input to PTY
    const onData = terminal.onData((data) => {
      // Not typed: restoring a mode can make xterm.js report, say, its focus.
      if (firstMessage === 'loading') return;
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
      connection.detach();
      unregisterTerminal(sessionId);
    };
  }, [sessionId, containerRef, registerTerminal, unregisterTerminal, workingDirectory]);

  useEffect(() => {
    const terminal = terminalRef.current;
    if (!terminal) return;
    if (fontSize !== undefined) terminal.options.fontSize = fontSize;
    if (fontFamily !== undefined) terminal.options.fontFamily = fontFamily;
    fitAddonRef.current?.fit();
  }, [fontSize, fontFamily]);

  // On its own, because a program can change this one too.
  useEffect(() => {
    const terminal = terminalRef.current;
    if (terminal && cursorBlink !== undefined) terminal.options.cursorBlink = cursorBlink;
  }, [cursorBlink]);

  useEffect(() => {
    const terminal = terminalRef.current;
    if (terminal && scrollback !== undefined) terminal.options.scrollback = scrollback;
  }, [scrollback]);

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
