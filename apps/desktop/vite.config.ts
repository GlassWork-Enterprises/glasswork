import { defineConfig } from 'vite';
import react from '@vitejs/plugin-react';
import path from 'path';
import { sourceDialogFixture } from './e2e/source-dialog-harness/vitePlugin';

// https://vitejs.dev/config/
export default defineConfig({
  plugins: [
    ...(process.env.GLASSWORK_SOURCE_DIALOG_FIXTURES === '1'
      ? [sourceDialogFixture(path.resolve(__dirname, 'src/components/gr/AddGrSourceDialog.tsx'))]
      : []),
    react(),
  ],
  resolve: {
    alias: {
      '@': path.resolve(__dirname, './src'),
    },
  },
  // Vite options tailored for Tauri development
  clearScreen: false,
  server: {
    port: 1420,
    strictPort: true,
    watch: {
      ignored: ['**/src-tauri/**'],
    },
  },
  // to make use of `TAURI_DEBUG` and other env variables
  envPrefix: ['VITE_', 'TAURI_'],
  build: {
    // Tauri supports es2021
    target: process.env.TAURI_PLATFORM === 'windows' ? 'chrome105' : 'safari13',
    // don't minify for debug builds
    minify: !process.env.TAURI_DEBUG ? 'esbuild' : false,
    // produce sourcemaps for debug builds
    sourcemap: !!process.env.TAURI_DEBUG,
    chunkSizeWarningLimit: 900,
    rollupOptions: {
      output: {
        manualChunks(id) {
          if (id.includes('/node_modules/react/') || id.includes('/node_modules/react-dom/') || id.includes('/node_modules/scheduler/')) return 'vendor-react';
          if (id.includes('/node_modules/@xterm/')) return 'vendor-terminal';
          if (id.includes('/node_modules/lucide-react/')) return 'vendor-icons';
          if (id.includes('/node_modules/@tauri-apps/')) return 'vendor-tauri';
          if (id.includes('/node_modules/zustand/') || id.includes('/node_modules/@tanstack/')) return 'vendor-state';
          if (id.includes('/node_modules/@radix-ui/')) return 'vendor-radix';
          if (id.includes('/node_modules/@dnd-kit/')) return 'vendor-dnd';
          // The chart stack loads ONLY via dynamic import() from the
          // Workmate spreadsheet chart card (SpreadsheetChartCard.tsx); a
          // dedicated chunk keeps vega + its d3 tree out of the eager
          // 'vendor' catch-all so the initial bundle is unaffected. tslib
          // stays in 'vendor' — eager radix shares it; semver's only
          // runtime consumer is vega-embed.
          const vegaOnly = [
            '/node_modules/vega',
            '/node_modules/d3-',
            '/node_modules/delaunator',
            '/node_modules/robust-predicates',
            '/node_modules/internmap',
            '/node_modules/topojson-client',
            '/node_modules/json-stringify-pretty-compact',
            '/node_modules/fast-json-patch',
            '/node_modules/semver',
          ];
          if (vegaOnly.some((prefix) => id.includes(prefix))) return 'vendor-vega';
          if (id.includes('/node_modules/')) return 'vendor';

          // Per-surface code is split via React.lazy at the panel
          // boundary in MainLayout; Rollup auto-chunks each lazy
          // import into its own bundle. We deliberately do NOT route
          // surface code by manual path-prefix here — a handful of
          // shared components are imported cross-surface (ModelPicker,
          // ProjectHeader, ThreadRow, ApprovalQueuePanel, ArtifactCard)
          // and forcing them into one surface creates circular chunk
          // dependencies.
        },
      },
    },
  },
});
