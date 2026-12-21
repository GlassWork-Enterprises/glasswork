import { create } from 'zustand';
// Type-only: a value import here would pull xterm.js into the initial
// bundle, because eager workroom modules import this store.
import type { Terminal } from '@xterm/xterm';
import type { FitAddon } from '@xterm/addon-fit';
import type { SearchAddon } from '@xterm/addon-search';
import { api } from '@/lib/tauri';

interface TerminalInstance {
  terminal: Terminal;
  fitAddon: FitAddon;
  searchAddon: SearchAddon;
  dispose: () => void;
}

export interface TerminalSearchRequest {
  id: number;
  query: string;
}

interface TerminalState {
  terminals: Map<string, TerminalInstance>;
  searchRequests: Map<string, TerminalSearchRequest>;

  registerTerminal: (
    sessionId: string,
    terminal: Terminal,
    fitAddon: FitAddon,
    searchAddon: SearchAddon,
    dispose: () => void
  ) => void;
  unregisterTerminal: (sessionId: string) => void;
  getTerminal: (sessionId: string) => TerminalInstance | undefined;
  requestSearch: (sessionId: string, query?: string) => void;
  fitTerminal: (sessionId: string) => void;
  fitAllTerminals: () => void;
}

function fitAndSync(sessionId: string, instance: TerminalInstance) {
  try {
    instance.fitAddon.fit();
    const dims = instance.fitAddon.proposeDimensions();
    if (dims) {
      api.ptyResize(sessionId, dims.cols, dims.rows).catch(() => {});
    }
  } catch {
    // Ignore fit errors during rapid resizing
  }
}

export const useTerminalStore = create<TerminalState>((set, get) => ({
  terminals: new Map(),
  searchRequests: new Map(),

  registerTerminal: (sessionId, terminal, fitAddon, searchAddon, dispose) => {
    set((state) => {
      const newMap = new Map(state.terminals);
      newMap.set(sessionId, { terminal, fitAddon, searchAddon, dispose });
      return { terminals: newMap };
    });
  },

  unregisterTerminal: (sessionId) => {
    const instance = get().terminals.get(sessionId);
    if (instance) {
      instance.dispose();
    }
    set((state) => {
      const newMap = new Map(state.terminals);
      const nextSearchRequests = new Map(state.searchRequests);
      newMap.delete(sessionId);
      nextSearchRequests.delete(sessionId);
      return { terminals: newMap, searchRequests: nextSearchRequests };
    });
  },

  getTerminal: (sessionId) => {
    return get().terminals.get(sessionId);
  },

  requestSearch: (sessionId, query = '') => {
    set((state) => {
      const next = new Map(state.searchRequests);
      next.set(sessionId, {
        id: Date.now(),
        query,
      });
      return { searchRequests: next };
    });
  },

  fitTerminal: (sessionId) => {
    const instance = get().terminals.get(sessionId);
    if (instance) {
      fitAndSync(sessionId, instance);
    }
  },

  fitAllTerminals: () => {
    get().terminals.forEach((instance, sessionId) => {
      fitAndSync(sessionId, instance);
    });
  },
}));
