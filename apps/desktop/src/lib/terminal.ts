import { Terminal } from '@xterm/xterm';
import { FitAddon } from '@xterm/addon-fit';
import { SearchAddon } from '@xterm/addon-search';
import { WebglAddon } from '@xterm/addon-webgl';
import { WebLinksAddon } from '@xterm/addon-web-links';
import { terminalTheme } from '@glasswork/design-system/tokens';

export interface TerminalOptions {
  fontSize?: number;
  fontFamily?: string;
  cursorBlink?: boolean;
  scrollback?: number;
}

const DEFAULT_OPTIONS: TerminalOptions = {
  fontSize: 14,
  fontFamily: 'JetBrains Mono, Menlo, Monaco, monospace',
  cursorBlink: true,
  scrollback: 10000,
};

export function createTerminal(options: TerminalOptions = {}): Terminal {
  const opts = { ...DEFAULT_OPTIONS, ...options };

  const terminal = new Terminal({
    fontSize: opts.fontSize,
    fontFamily: opts.fontFamily,
    cursorBlink: opts.cursorBlink,
    scrollback: opts.scrollback,
    theme: terminalTheme,
    allowProposedApi: true,
  });

  return terminal;
}

export function setupTerminalAddons(
  terminal: Terminal,
  container: HTMLElement,
  onResize?: (cols: number, rows: number) => void,
): {
  fit: FitAddon;
  search: SearchAddon;
  dispose: () => void;
} {
  const fitAddon = new FitAddon();
  terminal.loadAddon(fitAddon);

  const searchAddon = new SearchAddon({ highlightLimit: 2000 });
  terminal.loadAddon(searchAddon);

  // Try to load WebGL addon for better performance
  try {
    const webglAddon = new WebglAddon();
    webglAddon.onContextLoss(() => {
      webglAddon.dispose();
    });
    terminal.loadAddon(webglAddon);
  } catch (e) {
    console.warn('WebGL addon failed to load, using canvas renderer');
  }

  // Add web links addon
  terminal.loadAddon(new WebLinksAddon());

  // Open terminal in container
  terminal.open(container);

  // Initial fit
  fitAddon.fit();

  // Handle container resize — debounce to avoid SIGWINCH storm during drag-resize
  let resizeTimer: ReturnType<typeof setTimeout> | null = null;
  // A hidden container (minimized, or outside Code mode) has no size of its
  // own: fitting to it would squeeze a running shell to a few columns.
  const isHidden = () => container.clientWidth === 0;
  const resizeObserver = new ResizeObserver(() => {
    if (isHidden()) return;
    // Fit xterm immediately so the visual grid updates smoothly
    try {
      fitAddon.fit();
    } catch {
      // Ignore fit errors during rapid resizing
    }
    // Debounce the PTY resize (SIGWINCH) — only send final dimensions
    if (resizeTimer) clearTimeout(resizeTimer);
    resizeTimer = setTimeout(() => {
      if (isHidden()) return;
      try {
        if (onResize) {
          const dims = fitAddon.proposeDimensions();
          if (dims) {
            onResize(dims.cols, dims.rows);
          }
        }
      } catch {
        // ignore
      }
    }, 150);
  });
  resizeObserver.observe(container);

  return {
    fit: fitAddon,
    search: searchAddon,
    dispose: () => {
      if (resizeTimer) clearTimeout(resizeTimer);
      resizeObserver.disconnect();
      terminal.dispose();
    },
  };
}

export function getTerminalDimensions(fitAddon: FitAddon): { cols: number; rows: number } {
  const dims = fitAddon.proposeDimensions();
  return {
    cols: dims?.cols ?? 80,
    rows: dims?.rows ?? 24,
  };
}
