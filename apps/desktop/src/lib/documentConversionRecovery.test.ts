import { describe, expect, it, vi } from 'vitest';
import { conversionIsActive, conversionReceipts, dismissConversion, trackConversion } from './documentConversionRecovery';
function memory() {
  const values = new Map<string, string>();
  return { get length() { return values.size; }, key: (i: number) => [...values.keys()][i] ?? null,
    getItem: (k: string) => values.get(k) ?? null, setItem: (k: string, v: string) => { values.set(k, v); }, removeItem: (k: string) => { values.delete(k); } } as Storage;
}
const saved = { path: '/synthetic/source_v02.docx', source_path: '/synthetic/source.pdf', page_count: 2, warnings: [], fidelity: 'page_images' };
describe('conversion recovery receipts', () => {
  it('persists before effects and leaves worker failure unconfirmed without replay', async () => {
    const storage = memory(); let calls = 0;
    await expect(trackConversion(saved.source_path, 'docx', 'page_images', async () => {
      calls++; const [r] = conversionReceipts(saved.source_path, storage);
      expect(r.result).toBeUndefined(); expect(conversionIsActive(r.id)).toBe(true);
      throw new Error('response lost after possible publication');
    }, storage)).rejects.toThrow('response lost');
    const [pending] = conversionReceipts(saved.source_path, storage);
    expect(conversionIsActive(pending.id)).toBe(false);
    await expect(trackConversion(saved.source_path, 'docx', 'page_images', async () => { calls++; return saved; }, storage)).rejects.toThrow('Review the previous');
    expect(calls).toBe(1); dismissConversion(pending, storage);
    expect(await trackConversion(saved.source_path, 'docx', 'page_images', async () => { calls++; return saved; }, storage)).toEqual(saved);
    expect(calls).toBe(2);
  });
  it('reconstructs completed receipts and isolates sources and attempts', async () => {
    const storage = memory();
    await trackConversion(saved.source_path, 'docx', 'page_images', async () => saved, storage);
    await trackConversion('/synthetic/other.pdf', 'docx', 'editable_text', async () => ({ ...saved, path: '/synthetic/other.docx' }), storage);
    await trackConversion(saved.source_path, 'docx', 'editable_text', async () => ({ ...saved, path: '/synthetic/source_v03.docx' }), storage);
    const records = conversionReceipts(saved.source_path, storage); expect(records).toHaveLength(2);
    dismissConversion(records[0], storage);
    expect(conversionReceipts(saved.source_path, storage)[0].result?.path).toBe('/synthetic/source_v03.docx');
    expect(conversionReceipts('/synthetic/other.pdf', storage)).toHaveLength(1);
  });
  it('refuses before dispatch when intent cannot be stored', async () => {
    const storage = memory();storage.setItem = () => { throw new Error('quota'); }; const dispatch = vi.fn(async () => saved);
    await expect(trackConversion(saved.source_path, 'docx', 'page_images', dispatch, storage)).rejects.toThrow('quota');
    expect(dispatch).not.toHaveBeenCalled();
  });
  it('keeps saved outcome truthful when receipt settlement fails', async () => {
    const storage = memory(); const put = storage.setItem; let count = 0;
    storage.setItem = (k, v) => { if (++count > 1) throw new Error('quota'); put(k, v); };
    const result = await trackConversion(saved.source_path, 'docx', 'page_images', async () => saved, storage);
    expect(result.path).toBe(saved.path);expect(result.warnings[0]).toContain('file was saved');
    expect(conversionReceipts(saved.source_path, storage)[0].result).toBeUndefined();
  });
  it('refuses dismissal in flight and preserves unrelated completed receipts', async () => {
    const storage = memory();let resolve!: (value: typeof saved) => void;
    const run = trackConversion(saved.source_path, 'docx', 'page_images', () => new Promise<typeof saved>((done) => { resolve = done; }), storage);
    const [receipt] = conversionReceipts(saved.source_path, storage);
    expect(() => dismissConversion(receipt, storage)).toThrow('Wait');
    await trackConversion('/other.pdf', 'docx', 'page_images', async () => saved, storage);
    resolve(saved);await run;
    expect(conversionReceipts(saved.source_path, storage)[0].result).toEqual(saved);
    expect(conversionReceipts('/other.pdf', storage)[0].result).toEqual(saved);
  });
});
