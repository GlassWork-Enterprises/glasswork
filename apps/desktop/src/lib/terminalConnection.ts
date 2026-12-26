import { Channel } from '@tauri-apps/api/core';
import { api } from '@/lib/tauri';
import type { PtyReconnectRequest, PtyReconnectResult } from '@/lib/ipc/pty';

export interface TerminalConnection {
  /** How the shell answered, or null when the view detached before asking. */
  ready: Promise<PtyReconnectResult | null>;
  detach: () => void;
}

interface TerminalConnectionOptions extends Omit<PtyReconnectRequest, 'viewId'> {
  /**
   * Shows `bytes`, then calls `parsed`. The first message rebuilds the screen
   * and history as the shell left them.
   */
  write: (bytes: Uint8Array, parsed: () => void) => void;
}

/**
 * Per session, the last attach or detach, settled. Tauri may run two commands
 * in either order, and a late attach from an unmounted view would take the
 * terminal from the view on screen.
 */
const lastChange = new Map<string, Promise<unknown>>();

function afterLastChange<T>(sessionId: string, change: () => Promise<T>): Promise<T> {
  const result = (lastChange.get(sessionId) ?? Promise.resolve()).then(change);
  const settled = result.catch(() => undefined).then(() => {
    if (lastChange.get(sessionId) === settled) lastChange.delete(sessionId);
  });
  lastChange.set(sessionId, settled);
  return result;
}

/** Shows a session's shell in one view until the view detaches. */
export function connectTerminal({ write, ...request }: TerminalConnectionOptions): TerminalConnection {
  const { sessionId } = request;
  const viewId = crypto.randomUUID();
  let detached = false;
  let asked = false;

  // The shell waits once it is too far ahead of these acknowledgements.
  const output = new Channel<ArrayBuffer>((message) => {
    if (detached) return;
    const bytes = new Uint8Array(message);
    write(bytes, () => {
      if (!detached) api.ptyAck(sessionId, viewId, bytes.length).catch(console.error);
    });
  });

  const ready = afterLastChange(sessionId, async () => {
    if (detached) return null;
    asked = true;
    return api.ptyReconnect({ ...request, viewId }, output);
  });

  return {
    ready,
    detach: () => {
      detached = true;
      afterLastChange(sessionId, async () => {
        if (asked) await api.ptyDetach(sessionId, viewId);
      }).catch(console.error);
    },
  };
}
