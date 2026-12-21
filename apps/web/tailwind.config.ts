import type { Config } from 'tailwindcss';
import {
  accent,
  fontFamily,
  borderRadius,
  glass,
  ink,
  status,
  surface,
} from '@glasswork/design-system/tokens';

const config: Config = {
  content: ['./app/**/*.{ts,tsx}', './components/**/*.{ts,tsx}'],
  theme: {
    extend: {
      colors: {
        background: {
          DEFAULT: surface.base,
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
      },
      fontFamily,
      borderRadius,
      maxWidth: {
        page: '72rem',
      },
    },
  },
  plugins: [],
};

export default config;
