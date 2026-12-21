import { defineConfig } from 'vitest/config';
import path from 'path';

export default defineConfig({
  test: {
    globals: true,
    environment: 'node',
    include: ['src/**/*.{test,spec}.{js,ts,tsx}'],
    exclude: ['node_modules', 'dist', 'release'],
    coverage: {
      reporter: ['text', 'json', 'html'],
      exclude: ['node_modules', 'dist'],
    },
    testTimeout: 10000,
    mockReset: true,
  },
  resolve: {
    alias: {
      '@': path.resolve(__dirname, './src'),
      // Test the package's source, not its last build: the `import`
      // condition resolves to dist/, which is stale until rebuilt.
      '@glasswork/glasspdf/wire': path.resolve(__dirname, '../../packages/glasspdf/src/wire.ts'),
      '@glasswork/glasspdf/types': path.resolve(__dirname, '../../packages/glasspdf/src/types.ts'),
      '@glasswork/glasspdf-editor': path.resolve(__dirname, '../../packages/glasspdf-editor/src/index.ts'),
      '@glasswork/glasspdf-viewer': path.resolve(__dirname, '../../packages/glasspdf-viewer/src/index.ts'),
      '@glasswork/paged-surface': path.resolve(__dirname, '../../packages/paged-surface/src/index.ts'),
    },
  },
});
