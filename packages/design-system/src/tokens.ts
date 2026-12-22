/**
 * GlassWork design tokens — single source of truth.
 *
 * Every color, font, and radius in the app traces back here.
 * Consumed by tailwind.config.js (via jiti) and app code (Vite).
 *
 * CSS variables in globals.css must stay in sync manually since
 * CSS cannot import JS modules.
 */

// ── Text (Ink) ────────────────────────────────────────
export const ink = {
  primary: '#d9e3f7',
  secondary: '#a3b3d4',
  muted: '#7183a5',
};

// ── Accent ────────────────────────────────────────────
export const accent = {
  blue: '#6ca5f7',
  blueHover: '#5b91e8',
  cyan: '#7ad2f5',
  magenta: '#bc8cff',
  // Dark ink: white on these fills is about 2.5:1, below WCAG AA (4.5:1).
  foreground: '#0d1428',
};

// ── Status ────────────────────────────────────────────
export const status = {
  green: '#7ee787',
  yellow: '#e8c266',
  red: '#ff7b72',
  gray: '#6b7d9f',
};

// ── Glass layers (translucent, compose over surface.base) ──
export const glass = {
  window: 'rgba(18, 28, 52, 0.22)',
  panel: 'rgba(10, 16, 32, 0.18)',
  card: 'rgba(5, 9, 20, 0.45)',
  hover: 'rgba(122, 162, 235, 0.1)',
  border: 'rgba(148, 178, 235, 0.16)',
  edge: 'rgba(255, 255, 255, 0.07)',
};

// ── Opaque / near-opaque surfaces ─────────────────────
export const surface = {
  base: '#0d1428',
  terminal: '#070d1c',
  control: 'rgba(5, 9, 20, 0.96)',
  controlHover: 'rgba(13, 20, 40, 0.98)',
  controlAccent: 'rgba(17, 32, 60, 0.96)',
  controlAccentHover: 'rgba(24, 46, 84, 0.98)',
  // Popups isolate controls from page text; window glass stays at the root.
  popover: '#080d1a',
  input: 'rgba(5, 9, 20, 0.4)',
  document: '#f7f8fb',
  slide: '#f8fafc',
};

// ── Sheet (Excel paper) ───────────────────────────────
// The spreadsheet DATA area is always white regardless of app theme, like
// Excel embedded in a dark IDE. Deliberately theme-independent: headers,
// gutters, sheet tabs, and toolbars stay on the app theme. ink/input/
// crossSheet equal the AutoColor hexes (desktop src/lib/autoColor.ts) so
// display-layer banker classes and persisted ledger styles render
// identically.
export const sheet = {
  paper: '#ffffff',
  ink: '#000000',
  inkMuted: '#595959',
  grid: '#d8dce3',
  hover: 'rgba(0, 0, 0, 0.04)',
  input: '#0000FF',
  crossSheet: '#008000',
};

// ── Typography ────────────────────────────────────────
export const fontFamily = {
  sans: ['Inter', 'system-ui', 'sans-serif'],
  mono: ['JetBrains Mono', 'Menlo', 'monospace'],
};

// ── Border radius ─────────────────────────────────────
export const borderRadius = {
  sm: '0.375rem',
  md: '0.5rem',
  lg: '0.75rem',
  xl: '1rem',
};

// ── Terminal ANSI palette ─────────────────────────────
export const terminalTheme = {
  background: '#070d1c',
  foreground: '#d9e3f7',
  cursor: '#6ca5f7',
  cursorAccent: '#070d1c',
  selectionBackground: '#6ca5f766',
  black: '#101a33',
  red: '#ff7b72',
  green: '#7ee787',
  yellow: '#e8c266',
  blue: '#6ca5f7',
  magenta: '#bc8cff',
  cyan: '#7ad2f5',
  white: '#d9e3f7',
  brightBlack: '#6b7d9f',
  brightRed: '#ffa198',
  brightGreen: '#aff5b4',
  brightYellow: '#f2d493',
  brightBlue: '#8fc0ff',
  brightMagenta: '#d2b3ff',
  brightCyan: '#a8e6fb',
  brightWhite: '#f0f6fc',
};

// ── Terminal search decorations ───────────────────────
export const terminalSearch = {
  matchBackground: '#713f12',
  matchBorder: '#f59e0b',
  matchOverviewRuler: '#f59e0b',
  activeMatchBackground: '#1d4ed8',
  activeMatchBorder: '#93c5fd',
  activeMatchColorOverviewRuler: '#60a5fa',
};

// ── Web palette (opaque, for non-vibrancy contexts) ───
export const web = {
  background: {
    DEFAULT: '#0a0a0f',
    secondary: '#12121a',
    tertiary: '#1a1a24',
    hover: '#22222e',
  },
  foreground: {
    DEFAULT: '#e2e8f0',
    secondary: '#94a3b8',
    muted: '#64748b',
  },
  accent: {
    DEFAULT: '#3b82f6',
    hover: '#2563eb',
    foreground: '#ffffff',
  },
  status: {
    green: '#22c55e',
    yellow: '#eab308',
    red: '#ef4444',
    gray: '#6b7280',
  },
  border: '#1e293b',
  ring: '#3b82f6',
};
