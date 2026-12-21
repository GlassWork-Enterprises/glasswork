/**
 * Builds the headless chart bundle that Rust's `chart_render` module loads
 * into the pinned Chromium page.
 *
 * The bundle is a BUILD ARTIFACT of this frontend, not a hand-maintained
 * copy. That distinction is the whole point: if a developer could edit
 * `spreadsheetChartVega.ts` and leave the headless bundle untouched, the
 * agent's chart and the user's chart would already be two implementations.
 * `chart-render.manifest.json` records a hash of every local module rollup
 * actually pulled in, and the Rust test
 * `chart_render::bundle::tests::the_committed_bundle_is_not_stale` recomputes
 * it and fails the build when they disagree.
 *
 * Output format is `es`, not `iife`: vega's module graph contains a
 * top-level await, which rollup cannot express in an IIFE. The Rust side
 * injects it as `<script type="module">` and waits for the global.
 */
import { createHash } from 'node:crypto';
import { readFileSync } from 'node:fs';
import path from 'node:path';
import { defineConfig, type Plugin } from 'vite';

const ROOT = __dirname;
const OUT_DIR = path.resolve(ROOT, 'src-tauri/assets/chart-render');
const BUNDLE_NAME = 'chart-render.js';
const MANIFEST_NAME = 'chart-render.manifest.json';

/**
 * Third-party packages whose versions change what the bundle draws. Hashing
 * local files alone would miss a vega bump, which is precisely the kind of
 * change that moves every golden.
 */
const TRACKED_PACKAGES = ['vega', 'vega-lite', 'vega-embed', 'vega-interpreter'];

function sha256(bytes: Buffer | string): string {
  return createHash('sha256').update(bytes).digest('hex');
}

/**
 * Record the exact inputs the bundle was built from.
 *
 * The module list comes from rollup's own graph rather than a hand-written
 * array, so an import added to `spreadsheetChartVega.ts` tomorrow is
 * tracked without anyone remembering to add it here.
 */
function manifestPlugin(): Plugin {
  return {
    name: 'glasswork-chart-render-manifest',
    generateBundle() {
      const files: Record<string, string> = {};
      for (const id of this.getModuleIds()) {
        if (id.includes('node_modules') || !path.isAbsolute(id)) continue;
        const relative = path.relative(ROOT, id).split(path.sep).join('/');
        if (relative.startsWith('..')) continue;
        files[relative] = sha256(readFileSync(id));
      }
      const packageJson = JSON.parse(
        readFileSync(path.resolve(ROOT, 'package.json'), 'utf8')
      ) as { dependencies: Record<string, string> };
      const packages: Record<string, string> = {};
      for (const name of TRACKED_PACKAGES) packages[name] = packageJson.dependencies[name];
      this.emitFile({
        type: 'asset',
        fileName: MANIFEST_NAME,
        source: `${JSON.stringify(
          { files: Object.fromEntries(Object.entries(files).sort()), packages },
          null,
          2
        )}\n`,
      });
    },
    closeBundle() {
      // A bundle that silently loses the global would fail at render time
      // inside a headless browser, which is the worst place to find out.
      const built = readFileSync(path.join(OUT_DIR, BUNDLE_NAME), 'utf8');
      if (!built.includes('glassworkChartRender')) {
        throw new Error(
          `${BUNDLE_NAME} does not reference window.glassworkChartRender; the entry point is wrong.`
        );
      }
    },
  };
}

export default defineConfig({
  resolve: { alias: { '@': path.resolve(ROOT, './src') } },
  build: {
    outDir: OUT_DIR,
    emptyOutDir: true,
    // The page is the pinned Chromium and nothing else, so there is no
    // reason to down-level past what it supports.
    target: 'chrome120',
    minify: 'esbuild',
    cssCodeSplit: false,
    lib: {
      entry: path.resolve(ROOT, 'src/headless/chartRenderEntry.ts'),
      formats: ['es'],
      fileName: () => BUNDLE_NAME,
    },
    rollupOptions: {
      output: { inlineDynamicImports: true },
    },
  },
  plugins: [manifestPlugin()],
});
