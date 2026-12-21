import {
  ink, accent, status, glass, surface, sheet,
  fontFamily, borderRadius,
} from '@glasswork/design-system/tokens';

/** @type {import('tailwindcss').Config} */
export default {
  darkMode: ['class'],
  content: [
    './index.html',
    './src/**/*.{js,ts,jsx,tsx}',
  ],
  theme: {
    extend: {
      colors: {
        // Midnight Glass — translucent layers over window vibrancy.
        // Alpha is part of each token; surfaces compose over surface.base
        // when vibrancy is unavailable.
        background: {
          DEFAULT: glass.window,
          secondary: glass.panel,
          tertiary: glass.card,
          hover: glass.hover,
        },
        foreground: {
          DEFAULT: ink.primary,
          secondary: ink.secondary,
          muted: ink.muted,
        },
        accent: {
          DEFAULT: accent.blue,
          hover: accent.blueHover,
          foreground: accent.foreground,
        },
        status,
        border: glass.border,
        ring: accent.blue,
        input: surface.input,
        card: {
          DEFAULT: glass.card,
          foreground: ink.primary,
        },
        popover: {
          DEFAULT: surface.popover,
          foreground: ink.primary,
        },
        primary: {
          DEFAULT: accent.blue,
          foreground: accent.foreground,
        },
        secondary: {
          DEFAULT: glass.panel,
          foreground: ink.primary,
        },
        muted: {
          DEFAULT: glass.panel,
          foreground: ink.muted,
        },
        destructive: {
          DEFAULT: status.red,
          foreground: accent.foreground,
        },

        // Opaque surfaces for specific contexts
        'solid-base': surface.base,
        'terminal-bg': surface.terminal,
        control: {
          DEFAULT: surface.control,
          hover: surface.controlHover,
          accent: surface.controlAccent,
          'accent-hover': surface.controlAccentHover,
        },
        'doc-surface': surface.document,
        'slide-surface': surface.slide,

        // Excel-paper sheet area (theme-independent; see tokens.ts).
        // Yields bg-sheet-paper, text-sheet-ink, text-sheet-ink-muted,
        // border-sheet-grid, hover:bg-sheet-hover, caret-sheet-ink,
        // text-sheet-input, text-sheet-cross-sheet.
        sheet: {
          paper: sheet.paper,
          ink: sheet.ink,
          'ink-muted': sheet.inkMuted,
          grid: sheet.grid,
          hover: sheet.hover,
          input: sheet.input,
          'cross-sheet': sheet.crossSheet,
        },
      },
      fontFamily,
      borderRadius,
      keyframes: {
        'accordion-down': {
          from: { height: '0' },
          to: { height: 'var(--radix-accordion-content-height)' },
        },
        'accordion-up': {
          from: { height: 'var(--radix-accordion-content-height)' },
          to: { height: '0' },
        },
        'status-spin': {
          '0%': { transform: 'rotate(0deg)' },
          '100%': { transform: 'rotate(360deg)' },
        },
      },
      animation: {
        'accordion-down': 'accordion-down 0.2s ease-out',
        'accordion-up': 'accordion-up 0.2s ease-out',
        'status-spin': 'status-spin 1.2s linear infinite',
      },
    },
  },
  plugins: [],
};
