import { describe, expect, it, vi } from 'vitest';
import { requestWorkbookRecovery, type WorkbookRecoveryResult } from './workbookRecovery';

const saved: WorkbookRecoveryResult = { path: '/synthetic/recovered.xlsx', changedParts: ['xl/workbook.xml'], sourceSha256: 'a'.repeat(64), disclosure: 'native details', durabilityUncertain: false };

describe('explicit workbook recovery feedback', () => {
  it('requests consent once and leaves import as a separate action', async () => {
    const recover = vi.fn().mockResolvedValue(saved);
    const result = await requestWorkbookRecovery('/synthetic/source.xlsx', recover, () => true);
    expect(recover).toHaveBeenCalledTimes(1);
    expect(recover).toHaveBeenCalledWith({ path: '/synthetic/source.xlsx', confirmRecovery: true });
    expect(result.kind).toBe('saved'); expect(result.importPath).toBe(saved.path);
    expect(result.notice).toContain('Choose Import recovered copy');
    expect(result.notice).toContain('original was not changed');
  });
  it('a cancelled picker does not offer import or retry automatically', async () => {
    const recover = vi.fn().mockResolvedValue(null);
    const result = await requestWorkbookRecovery('source.xlsx', recover, () => true);
    expect(result.kind).toBe('cancelled'); expect(result.importPath).toBeNull(); expect(recover).toHaveBeenCalledTimes(1);
  });
  it('a completed but uncertain publication does not become a generic retry failure', async () => {
    const result = await requestWorkbookRecovery('source.xlsx', async () => ({ ...saved, durabilityUncertain: true }), () => true);
    expect(result.kind).toBe('uncertain'); expect(result.importPath).toBeNull(); expect(result.notice).toContain('was saved'); expect(result.notice).toContain('before importing or retrying');
  });
  it('late completion cannot target the newly opened project or dialog', async () => {
    let current = true;
    let resolve!: (value: WorkbookRecoveryResult) => void;
    const pending = requestWorkbookRecovery('source.xlsx', () => new Promise(r => { resolve = r; }), () => current);
    current = false; resolve(saved);
    const result = await pending; expect(result.kind).toBe('stale'); expect(result.importPath).toBeNull();
  });
  it('raw backend errors and paths are never reflected in feedback', async () => {
    const recover = vi.fn().mockRejectedValue(new Error('/private/user/token?key=synthetic-secret'));
    const result = await requestWorkbookRecovery('source.xlsx', recover, () => true);
    expect(result.kind).toBe('failed'); expect(result.importPath).toBeNull(); expect(result.notice).not.toMatch(/private|synthetic-secret|token\?/); expect(recover).toHaveBeenCalledTimes(1);
  });
  it('late failure has no import path and no raw diagnostic', async () => {
    const result = await requestWorkbookRecovery('source.xlsx', async () => { throw new Error('synthetic-secret'); }, () => false);
    expect(result.kind).toBe('stale'); expect(result.importPath).toBeNull(); expect(result.notice).not.toContain('synthetic-secret');
  });
});
