import { Terminal } from '@xterm/xterm';
import { FitAddon } from '@xterm/addon-fit';
import { SearchAddon } from '@xterm/addon-search';
import { Unicode11Addon } from '@xterm/addon-unicode11';
import { WebglAddon } from '@xterm/addon-webgl';
import { WebLinksAddon } from '@xterm/addon-web-links';
import { terminalTheme } from '@glasswork/design-system/tokens';
import { isMac } from '@/lib/keyboard';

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

/**
 * What Alt+Left/Right sends. xterm.js 5 mapped them to word movement; version 6
 * sends CSI 1;3 D/C, which stock zsh and bash leave unbound. Keep the old bytes.
 */
export function altArrowSequence(
  event: Pick<KeyboardEvent, 'type' | 'key' | 'altKey' | 'ctrlKey' | 'shiftKey' | 'metaKey'>,
  mac: boolean = isMac,
): string | null {
  if (event.type !== 'keydown' || !event.altKey) return null;
  if (event.ctrlKey || event.shiftKey || event.metaKey) return null;
  if (event.key === 'ArrowLeft') return mac ? '\x1bb' : '\x1b[1;5D';
  if (event.key === 'ArrowRight') return mac ? '\x1bf' : '\x1b[1;5C';
  return null;
}

export function createTerminal(options: TerminalOptions = {}): Terminal {
  const opts = { ...DEFAULT_OPTIONS, ...options };

  const terminal = new Terminal({
    fontSize: opts.fontSize,
    fontFamily: opts.fontFamily,
    cursorBlink: opts.cursorBlink,
    scrollback: opts.scrollback,
    theme: terminalTheme,
    allowProposedApi: true,
    screenReaderMode: true,
  });

  // Unicode 11 widths before any output: emoji take two columns, as CLI programs count them.
  terminal.loadAddon(new Unicode11Addon());
  terminal.unicode.activeVersion = '11';

  terminal.attachCustomKeyEventHandler((event) => {
    const sequence = altArrowSequence(event);
    if (sequence === null) return true;
    event.preventDefault();
    terminal.input(sequence);
    return false;
  });

  return terminal;
}

/** Fits the terminal to its container, except while held at its size. */
export class HoldableFitAddon extends FitAddon {
  private held = false;

  hold(): void {
    this.held = true;
  }

  release(): void {
    this.held = false;
    this.fit();
  }

  override fit(): void {
    if (!this.held) super.fit();
  }
}

export function setupTerminalAddons(
  terminal: Terminal,
  container: HTMLElement,
  onResize?: (cols: number, rows: number) => void,
): {
  fit: HoldableFitAddon;
  search: SearchAddon;
  dispose: () => void;
} {
  const fitAddon = new HoldableFitAddon();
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
    console.warn('WebGL addon failed to load, using DOM renderer');
  }

  // Add web links addon
  terminal.loadAddon(new WebLinksAddon());

  // Open terminal in container
  terminal.open(container);

  // Initial fit
  fitAddon.fit();

  // Handle container resize — debounce to avoid SIGWINCH storm during drag-resize
  let resizeTimer: ReturnType<typeof setTimeout> | null = null;
  const resizeObserver = new ResizeObserver(() => {
    // Fit xterm immediately so the visual grid updates smoothly
    try {
      fitAddon.fit();
    } catch {
      // Ignore fit errors during rapid resizing
    }
    // Debounce the PTY resize (SIGWINCH) — only send final dimensions
    if (resizeTimer) clearTimeout(resizeTimer);
    resizeTimer = setTimeout(() => {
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
