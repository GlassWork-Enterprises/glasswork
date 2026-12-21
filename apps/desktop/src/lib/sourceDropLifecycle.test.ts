import { readFileSync } from 'node:fs';
import { resolve } from 'node:path';
import { createContext, runInContext } from 'node:vm';
import ts from 'typescript';
import { describe, expect, it, vi } from 'vitest';
import { requestWorkbookRecovery, type WorkbookRecoveryResult } from './workbookRecovery';

// Execute the component's actual callback. Only native classification, import
// and error boundaries are recording stand-ins; no shell/file/provider work.
const source = readFileSync(resolve(process.cwd(), 'src/components/gr/AddGrSourceDialog.tsx'), 'utf8');
const tree = ts.createSourceFile('dialog.tsx', source, ts.ScriptTarget.Latest, true, ts.ScriptKind.TSX);
const callbacks: string[] = [];
const scopeAssignments: string[] = [];
const recoveryCallbacks: string[] = [];
function visit(node: ts.Node) {
  if (ts.isCallExpression(node) && ts.isPropertyAccessExpression(node.expression)
      && node.expression.name.text === 'onDragDropEvent') callbacks.push(node.arguments[0].getText(tree));
  if (ts.isExpressionStatement(node) && ts.isBinaryExpression(node.expression)
      && node.expression.left.getText(tree) === 'dropScopeRef.current') scopeAssignments.push(node.getText(tree));
  if (ts.isVariableDeclaration(node) && node.name.getText(tree) === 'recoverCopy' && node.initializer) recoveryCallbacks.push(node.initializer.getText(tree));
  ts.forEachChild(node, visit);
}
visit(tree);
if (callbacks.length !== 1) throw new Error(`Expected one real OS-drop callback, found ${callbacks.length}`);
if (scopeAssignments.length !== 1 || recoveryCallbacks.length !== 1) throw new Error('Expected actual scope assignment and recovery callback');
const javascript = ts.transpileModule(`const callback = ${callbacks[0]};`, {
  compilerOptions: { target: ts.ScriptTarget.ES2020, module: ts.ModuleKind.None },
}).outputText;

type Selection = { path: string; isDirectory: boolean };
function deferred() {
  let resolve!: (value: Selection[]) => void;
  let reject!: (reason: Error) => void;
  const promise = new Promise<Selection[]>((yes, no) => { resolve = yes; reject = no; });
  return { promise, resolve, reject };
}
function harness() {
  const pending: ReturnType<typeof deferred>[] = [];
  const imports: { project: string; selections: Selection[] }[] = [];
  const errors: unknown[] = [];
  let target = 'A';
  const actionVersionRef = { current: 0 };
  const recoveryPendingRef = { current: false };
  const recoveredPaths: (string | null)[] = [];
  const notices: string[] = [];
  let finishRecovery!: (value: WorkbookRecoveryResult | null) => void;
  const nativeRecovery = new Promise<WorkbookRecoveryResult | null>(resolve => { finishRecovery = resolve; });
  const scope = {
    disposed: false, open: true, loading: false, recoveryBusy: false, dropVersionRef: { current: 0 }, projectId: 'A', actionVersionRef, recoveryPendingRef,
    recoverableSelection: { path: '/synthetic/source.xlsx', isDirectory: false },
    setRecoveryBusy: (_busy: boolean) => { /* React state update deliberately not committed. */ },
    setRecoveredPath: (path: string | null) => { recoveredPaths.push(path); },
    setRecoveryNotice: (notice: string) => { notices.push(notice); },
    showInfo: (_title: string, notice: string) => { notices.push(notice); },
    requestWorkbookRecovery,
    dropScopeRef: { current: { open: true, busy: false, projectId: 'A' } },
    api: { pathKinds: vi.fn(() => { const item = deferred(); pending.push(item); return item.promise; }), workbookRecoverCopy: vi.fn(() => nativeRecovery) },
    importSelectionsRef: { current: async (selections: Selection[]) => {
      // The real importer refuses recovery overlap and owns accepted imports.
      if (recoveryPendingRef.current) return;
      actionVersionRef.current += 1;
      imports.push({ project: target, selections });
    } },
    reportError: (error: unknown) => { errors.push(error); },
  };
  const context = createContext(scope);
  const invoke = runInContext(`${javascript}\ncallback;`, context) as
    (event: { payload: { type: string; paths: string[] } }) => void;
  const recoveryJs = ts.transpileModule(`const recover = ${recoveryCallbacks[0]};`, { compilerOptions: { target: ts.ScriptTarget.ES2020, module: ts.ModuleKind.None } }).outputText;
  const beginRecovery = runInContext(`${recoveryJs}\nrecover;`, context) as () => Promise<void>;
  return {
    scope, pending, imports, errors, beginRecovery, finishRecovery, recoveredPaths, notices,
    renderActualScope: () => { runInContext(scopeAssignments[0], context); },
    drop: (path = '/synthetic/first.xlsx') => invoke({ payload: { type: 'drop', paths: [path] } }),
    invoke,
    switchProject: () => { target = 'B'; scope.dropScopeRef.current.projectId = 'B'; },
  };
}
const selections = [{ path: '/synthetic/first.xlsx', isDirectory: false }];
const settle = () => new Promise<void>(done => setImmediate(done));

describe('actual source-dialog OS-drop callback lifecycle', () => {
  it('imports a current result once and preserves selected paths', async () => {
    const h = harness(); h.drop(); h.pending[0].resolve(selections); await settle();
    expect(h.imports).toEqual([{ project: 'A', selections }]); expect(h.errors).toEqual([]);
  });
  it('reports a current classification failure', async () => {
    const h = harness(); h.drop(); const error = new Error('synthetic failure'); h.pending[0].reject(error); await settle();
    expect(h.imports).toEqual([]); expect(h.errors).toEqual([error]);
  });
  it.each(['close', 'unmount', 'new action'] as const)('refuses a pending classification after %s', async reason => {
    const h = harness(); h.drop();
    if (reason !== 'new action') h.scope.disposed = true;
    if (reason === 'close') h.scope.dropScopeRef.current.open = false;
    h.scope.actionVersionRef.current += 1;
    h.pending[0].resolve(selections); await settle();
    expect(h.imports).toEqual([]); expect(h.errors).toEqual([]);
  });
  it.each([false, true])('refuses a project switch before/after effect cleanup (%s)', async cleanup => {
    const h = harness(); h.drop(); h.switchProject();
    if (cleanup) { h.scope.disposed = true; h.scope.actionVersionRef.current += 1; }
    h.pending[0].resolve(selections); await settle();
    expect(h.imports).toEqual([]); expect(h.errors).toEqual([]);
  });
  it('refuses a close render before effect cleanup', async () => {
    const h = harness(); h.drop(); h.scope.dropScopeRef.current.open = false;
    h.pending[0].resolve(selections); await settle(); expect(h.imports).toEqual([]);
  });
  it('does not report a stale classification failure', async () => {
    const h = harness(); h.drop(); h.switchProject(); h.pending[0].reject(new Error('synthetic late failure')); await settle();
    expect(h.imports).toEqual([]); expect(h.errors).toEqual([]);
  });
  it('does not classify events from an already stopped listener', () => {
    const h = harness(); h.scope.disposed = true; h.drop();
    expect(h.scope.api.pathKinds).not.toHaveBeenCalled(); expect(h.imports).toEqual([]);
  });
  it('only the latest overlapping drop may import', async () => {
    const h = harness(); h.drop('/synthetic/older.xlsx'); h.drop('/synthetic/newer.xlsx');
    const newer = [{ path: '/synthetic/newer.xlsx', isDirectory: false }];
    h.pending[1].resolve(newer); await settle(); h.pending[0].resolve(selections); await settle();
    expect(h.imports).toEqual([{ project: 'A', selections: newer }]);
  });

  it('ignores a drop while an import or recovery owns the dialog', () => {
    const h = harness(); h.scope.dropScopeRef.current.busy = true; h.drop();
    expect(h.scope.api.pathKinds).not.toHaveBeenCalled(); expect(h.scope.actionVersionRef.current).toBe(0);
  });
  it('does not hand off a classification while the dialog becomes busy', async () => {
    const h = harness(); h.drop(); h.scope.dropScopeRef.current.busy = true;
    h.pending[0].resolve(selections); await settle(); expect(h.imports).toEqual([]);
  });
  it('ignores non-drop and empty events without consuming an action', () => {
    const h = harness(); h.invoke({ payload: { type: 'enter', paths: ['/synthetic/first.xlsx'] } });
    h.invoke({ payload: { type: 'drop', paths: [] } });
    expect(h.scope.api.pathKinds).not.toHaveBeenCalled(); expect(h.scope.actionVersionRef.current).toBe(0);
  });
});

const recovered: WorkbookRecoveryResult = { path: '/synthetic/recovered.xlsx', changedParts: ['xl/workbook.xml'], sourceSha256: 'a'.repeat(64), disclosure: 'synthetic receipt', durabilityUncertain: false };

describe('drop admission composed with explicit recovery feedback', () => {
  it.each(['saved', 'cancelled', 'uncertain'] as const)('busy recovery ignores drops and retains %s feedback ownership', async outcome => {
    const h = harness(); h.scope.actionVersionRef.current = 7;
    let finish!: (value: WorkbookRecoveryResult | null) => void;
    const recovery = requestWorkbookRecovery('/synthetic/source.xlsx', () => new Promise(resolve => { finish = resolve; }), () => h.scope.actionVersionRef.current === 7);
    h.scope.recoveryBusy = true; h.renderActualScope();
    h.drop('/synthetic/dropped-during-save.xlsx');
    expect(h.scope.api.pathKinds).not.toHaveBeenCalled();
    expect(h.scope.actionVersionRef.current).toBe(7);
    h.scope.recoveryBusy = false; h.renderActualScope();
    finish(outcome === 'cancelled' ? null : { ...recovered, durabilityUncertain: outcome === 'uncertain' });
    const feedback = await recovery;
    expect(feedback.kind).toBe(outcome);
    expect(feedback.importPath).toBe(outcome === 'saved' ? recovered.path : null);
    expect(h.imports).toEqual([]);
  });
  it('an earlier pending classification cannot import after recovery starts', async () => {
    const h = harness(); h.drop();
    h.scope.actionVersionRef.current += 1;
    h.scope.recoveryBusy = true; h.renderActualScope();
    h.pending[0].resolve(selections); await settle();
    h.scope.recoveryBusy = false; h.renderActualScope();
    expect(h.imports).toEqual([]); expect(h.errors).toEqual([]);
  });
  it('a fresh drop works after recovery finishes', async () => {
    const h = harness(); h.scope.recoveryBusy = true; h.renderActualScope();
    h.drop(); expect(h.pending).toHaveLength(0);
    h.scope.recoveryBusy = false; h.renderActualScope();
    h.drop(); h.pending[0].resolve(selections); await settle();
    expect(h.imports).toEqual([{ project: 'A', selections }]);
  });
});

describe('actual recovery and drop callbacks before React commits state', () => {
  it('synchronous recovery claim blocks a drop even before busy state renders', async () => {
    const h = harness(); h.renderActualScope();
    const recovery = h.beginRecovery();
    expect(h.scope.recoveryPendingRef.current).toBe(true);
    expect(h.scope.dropScopeRef.current.busy).toBe(false);
    h.drop('/synthetic/pre-render.xlsx');
    h.finishRecovery(recovered); await recovery;
    for (const pending of h.pending) pending.resolve(selections);
    await settle();
    expect(h.scope.api.pathKinds).not.toHaveBeenCalled();
    expect(h.imports).toEqual([]);
    expect(h.recoveredPaths.at(-1)).toBe(recovered.path);
  });
  it('repeat clicks during the same pre-render window start one recovery', async () => {
    const h = harness(); h.renderActualScope();
    const first = h.beginRecovery(); await h.beginRecovery();
    expect(h.scope.api.workbookRecoverCopy).toHaveBeenCalledTimes(1);
    h.finishRecovery(recovered); await first;
  });
  it('project change before cleanup cannot expose the recovered path in the new context', async () => {
    const h = harness(); h.renderActualScope(); const pending = h.beginRecovery();
    h.switchProject(); h.finishRecovery(recovered); await pending;
    expect(h.recoveredPaths.filter(path => path !== null)).toEqual([]);
    expect(h.notices.some(notice => notice.includes('saved'))).toBe(true);
  });
  it('closed dialog before cleanup cannot expose a recovered import action', async () => {
    const h = harness(); h.renderActualScope(); const pending = h.beginRecovery();
    h.scope.dropScopeRef.current.open = false; h.finishRecovery(recovered); await pending;
    expect(h.recoveredPaths.filter(path => path !== null)).toEqual([]);
  });
});
