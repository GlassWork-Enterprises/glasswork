import type { DocumentConversionResult, PdfDocxMode } from './ipc/documentConversion';

/** Receipts describe work; they never contain commands to replay. Each attempt
 * has its own slot so late completions cannot replace another editor's receipt. */
export interface ConversionReceipt {
  id: string; sourcePath: string; target: 'pdf' | 'docx'; mode: PdfDocxMode;
  startedAt: number; result?: DocumentConversionResult;
}
const prefix = (path: string) => `glasswork:conversion:${encodeURIComponent(path)}:`;
const slot = (receipt: ConversionReceipt) => `${prefix(receipt.sourcePath)}${receipt.id}`;
export const conversionReceiptEvent = 'glasswork:conversion-receipts';
const active = new Set<string>();
const notify = () => { if (typeof window !== 'undefined') window.dispatchEvent(new Event(conversionReceiptEvent)); };
export const conversionIsActive = (id: string) => active.has(id);

export function conversionReceipts(path: string, storage: Storage = globalThis.localStorage): ConversionReceipt[] {
  if (!storage) throw new Error('Conversion recovery storage is unavailable.');
  const records: ConversionReceipt[] = [];
  for (let i = 0; i < storage.length; i++) {
    const key = storage.key(i);
    if (!key?.startsWith(prefix(path))) continue;
    const record = JSON.parse(storage.getItem(key) ?? 'null') as ConversionReceipt | null;
    if (!record || record.sourcePath !== path || typeof record.id !== 'string' || slot(record) !== key
      || !['pdf', 'docx'].includes(record.target) || !['editable_text', 'page_images'].includes(record.mode)
      || typeof record.startedAt !== 'number'
      || (record.result && (typeof record.result.path !== 'string' || typeof record.result.fidelity !== 'string' || !Array.isArray(record.result.warnings) || record.result.warnings.some((warning) => typeof warning !== 'string')))) {
      throw new Error('A conversion recovery receipt could not be read. Keep the source open and inspect its folder before converting again.');
    }
    records.push(record);
  }
  return records.sort((a, b) => a.startedAt - b.startedAt);
}

export function dismissConversion(receipt: ConversionReceipt, storage: Storage = globalThis.localStorage): void {
  if (active.has(receipt.id)) throw new Error('Wait for this conversion to finish.');
  storage.removeItem(slot(receipt));
  notify();
}

/** Store intent before effects. Unacknowledged effects remain explicitly unknown,
 * including worker/IPC failures after publication. A retry requires review/dismissal. */
export async function trackConversion(
  sourcePath: string, target: 'pdf' | 'docx', mode: PdfDocxMode,
  convert: () => Promise<DocumentConversionResult>, storage: Storage = globalThis.localStorage,
): Promise<DocumentConversionResult> {
  if (conversionReceipts(sourcePath, storage).some((r) => !r.result)) {
    throw new Error('Review the previous conversion notice and inspect the source folder before dismissing it and trying again.');
  }
  const receipt: ConversionReceipt = { id: crypto.randomUUID(), sourcePath, target, mode, startedAt: Date.now() };
  storage.setItem(slot(receipt), JSON.stringify(receipt));
  active.add(receipt.id); notify();
  try {
    const result = await convert();
    try { storage.setItem(slot(receipt), JSON.stringify({ ...receipt, result })); }
    catch {
      return { ...result, warnings: [...result.warnings, 'The file was saved, but its recovery receipt could not be stored. Note the saved path before closing.'] };
    }
    return result;
  } finally { active.delete(receipt.id); notify(); }
}
