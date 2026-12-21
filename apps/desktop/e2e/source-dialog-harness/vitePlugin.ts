import type { Plugin } from 'vite';
/** Only the explicit browser fixture import receives synthetic service boundaries. */
export function sourceDialogFixture(componentPath: string): Plugin {
  return {
    name: 'source-dialog-browser-fixture', apply: 'serve', enforce: 'pre',
    resolveId(id) {
      if (id === 'virtual:source-dialog-fixture') return `${componentPath}?source-dialog-fixture`;
    },
    transform(code, id) {
      const [filename, query = ''] = id.split('?');
      if (!filename.endsWith('/src/components/gr/AddGrSourceDialog.tsx') || !new URLSearchParams(query).has('source-dialog-fixture')) return;
      for (const specifier of ['@/stores/grStore', '@/lib/tauri', '@/lib/platform', '@tauri-apps/plugin-dialog', '@tauri-apps/api/webview']) {
        code = code.split(`'${specifier}'`).join("'/e2e/source-dialog-harness/services.ts'");
      }
      code = code.replace("'./TrustedSourcesPopover'", "'/e2e/source-dialog-harness/TrustedSourcesStub.tsx'");
      return { code, map: null };
    },
  };
}
