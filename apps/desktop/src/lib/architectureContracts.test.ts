import { describe, expect, it } from 'vitest';
import { readFileSync, readdirSync } from 'node:fs';
import { join, relative, resolve, sep } from 'node:path';

const desktopRoot = resolve(process.cwd());
const repoRoot = resolve(desktopRoot, '../..');

function source(path: string): string {
  return readFileSync(resolve(repoRoot, path), 'utf8');
}

function rustFiles(root: string): string[] {
  return readdirSync(root, { withFileTypes: true }).flatMap((entry) => {
    const path = join(root, entry.name);
    return entry.isDirectory() ? rustFiles(path) : entry.name.endsWith('.rs') ? [path] : [];
  });
}

describe('architecture contracts', () => {
  it('keeps spreadsheet components behind the workbook interface', () => {
    for (const path of [
      'apps/desktop/src/components/workbench/spreadsheet/SpreadsheetGrid.tsx',
      'apps/desktop/src/components/workbench/spreadsheet/useSpreadsheetModelGrid.ts',
    ]) {
      const text = source(path);
      expect(text).not.toMatch(/from ['"]@\/lib\/tauri['"]/);
      expect(text).not.toMatch(/\bapi\.spreadsheet/);
      expect(text).toContain('spreadsheetWorkbook');
    }
  });

  it('keeps IronCalc implementation types inside the calculation adapter', () => {
    const rustRoot = resolve(repoRoot, 'apps/desktop/src-tauri/src');
    const leaks = rustFiles(rustRoot)
      .filter((path) => relative(rustRoot, path).split(sep)[0] !== 'calc')
      .filter((path) => /\bironcalc::/.test(readFileSync(path, 'utf8')))
      .map((path) => relative(rustRoot, path));
    expect(leaks).toEqual([]);
  });

  it('keeps typed tool effects and runtime coordination out of coordinators', () => {
    const loop = source('apps/desktop/src-tauri/src/agent/simple_loop.rs');
    // Split at the test MODULE, not the first #[cfg(test)] (a test-only import
    // sits near the top); a marker that moved must fail, not shrink the scan.
    // Windows checkouts carry CRLF, so the marker tolerates either ending.
    const [productionLoop, testModule] = loop.split(/\r?\n#\[cfg\(test\)\]\r?\nmod tests \{/);
    expect(testModule, 'simple_loop.rs test module marker').toBeDefined();
    expect(productionLoop).not.toMatch(/ToolEffect::/);
    expect(productionLoop).not.toMatch(/run_(edited|exported)_spreadsheet_models/);

    const surfaceStore = source('apps/desktop/src/stores/surfaceSessionStore.ts');
    expect(surfaceStore).not.toMatch(/^\s+(activeLanes|queuedMessages|submittingScopes):/m);

    const workPanel = source('apps/desktop/src/components/workroom/WorkPanel.tsx');
    expect(workPanel).not.toContain('tauriListen');
  });

  it('does not resurrect split terminal-run mutation commands', () => {
    const frontend = source('apps/desktop/src/lib/services/conversationService.ts');
    expect(frontend).not.toMatch(
      /conversation_(append_assistant_message|finish_run|cancel_run)/
    );
    expect(frontend).toContain('conversation_finalize_run');
  });
});
