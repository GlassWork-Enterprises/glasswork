import type { LocalFileImportControl } from '@/lib/grSourceImport';
export type Operation = 'url' | 'text' | 'local' | 'folder' | 'picker' | 'newPicker' | 'importFiles';
export type Plan = { kind: 'resolve'; value?: unknown } | { kind: 'reject'; message: string } | { kind: 'defer'; id: string; addOnResolve?: boolean };
type DropEvent = { payload: { type: string; paths: string[] } };
const plans = new Map<Operation, Plan[]>();
const calls = new Map<string, unknown[][]>();
const pending = new Map<string, { resolve: (value: unknown) => void; reject: (error: Error) => void }>();
const controls: LocalFileImportControl[] = [];
let dropHandler: ((event: DropEvent) => void) | null = null;
let added = 0;
export function record(name: string, args: unknown[]) {
  const list = calls.get(name) ?? []; list.push(args); calls.set(name, list);
}
function defaults(name: Operation): unknown {
  if (name === 'picker') return [{ path: '/synthetic-only/invalid.xlsx', isDirectory: false }];
  if (name === 'newPicker') return [];
  if (name === 'url') return 'synthetic-job';
  return undefined;
}
async function invoke(name: Operation, args: unknown[]): Promise<unknown> {
  record(name, args);
  const plan = plans.get(name)?.shift();
  if (!plan) return defaults(name);
  if (plan.kind === 'reject') throw new Error(plan.message);
  if (plan.kind === 'resolve') return plan.value;
  const result = await new Promise((resolve, reject) => {
    if (pending.has(plan.id)) throw new Error('Duplicate fixture deferred ID');
    pending.set(plan.id, { resolve, reject });
  });
  if (plan.addOnResolve) added++;
  return result;
}
export const fixtures = {
  plan(name: Operation, plan: Plan) { plans.set(name, [...(plans.get(name) ?? []), plan]); },
  settle(id: string, result: 'resolve' | 'reject', value?: unknown) {
    const deferred = pending.get(id);
    if (!deferred) throw new Error(`No pending fixture operation: ${id}`);
    pending.delete(id);
    if (result === 'reject') deferred.reject(new Error(String(value)));
    else deferred.resolve(value);
  },
  snapshot() {
    return {
      calls: Object.fromEntries([...calls].map(([name, args]) => [name, args.map(call => name === 'importFiles' ? [call[0]] : call)])),
      pending: [...pending.keys()], controls: controls.map(control => ({ aborted: control.signal?.aborted ?? false })),
      dropRegistered: Boolean(dropHandler), added,
    };
  },
  drop(paths: string[]) {
    if (!dropHandler) throw new Error('Fixture drop listener is not ready');
    dropHandler({ payload: { type: 'drop', paths } });
  },
  progress(index: number, message: string) { controls[index]?.onProgress?.({ stage: 'late', message }); },
};
const jobs = {
  startUrlSourceJob: (...args: unknown[]) => invoke('url', args),
  startTextSourceJob: (...args: unknown[]) => invoke('text', args),
  startLocalSourceJob: (...args: unknown[]) => invoke('local', args),
  startFolderIndexJob: (...args: unknown[]) => invoke('folder', args),
};
export const useGrStore = () => jobs;
export async function importFiles(paths: string[], control?: LocalFileImportControl) {
  if (control) controls.push(control);
  await invoke('importFiles', [paths, control]);
}
export const api = {
  nativeOpenFileOrFolderDialog: () => invoke('picker', []),
  pathKinds: async (paths: string[]) => {
    record('pathKinds', [paths]);
    return paths.map(path => ({ path, isDirectory: false }));
  },
};
export const isMacShell = true;
export const open = () => invoke('newPicker', []);
export function getCurrentWebview() {
  return { onDragDropEvent: async (handler: (event: DropEvent) => void) => {
    dropHandler = handler;
    return () => { if (dropHandler === handler) dropHandler = null; };
  } };
}
