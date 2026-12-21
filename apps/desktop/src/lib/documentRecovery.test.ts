import { describe, expect, it } from 'vitest';
import { clearDocumentCheckpoint, clearDocumentRecovery, readDocumentRecovery, saveDocumentCheckpoint, saveDocumentRecovery } from './documentRecovery';
function memory() {
  const values = new Map<string, string>();
  return { get length() { return values.size; }, key: (index: number) => [...values.keys()][index] ?? null, removeItem: (key: string) => { values.delete(key); }, getItem: (key: string) => values.get(key) ?? null, setItem: (key: string, value: string) => { values.set(key, value); } } as Storage;
}
describe('local document recovery', () => {
  it('retains a copy across reader instances without applying it to a document', () => {
    const storage = memory();
    const record = saveDocumentRecovery('/synthetic/memo.docx', 'Unsaved Friday', 'stale revision', storage);
    expect(readDocumentRecovery('/synthetic/memo.docx', storage)).toEqual(record);
    expect(readDocumentRecovery('/synthetic/other.docx', storage)).toBeNull();
  });
  it('does not claim a durable copy when storage fails', () => {
    const storage = { setItem: () => { throw new Error('quota'); } } as unknown as Storage;
    expect(() => saveDocumentRecovery('memo', 'draft', 'failed', storage)).toThrow('quota');
  });
  it('ignores malformed persisted data', () => {
    const storage = { getItem: () => '{broken' } as unknown as Storage;
    expect(readDocumentRecovery('memo', storage)).toBeNull();
  });
});

it('clears only the explicitly discarded document copy', () => {
  const storage = memory();
  saveDocumentRecovery('one', 'one draft', 'pending', storage);
  saveDocumentRecovery('two', 'two draft', 'pending', storage);
  clearDocumentRecovery('one', storage);
  expect(readDocumentRecovery('one', storage)).toBeNull();
  expect(readDocumentRecovery('two', storage)?.text).toBe('two draft');
});


it('keeps unfinished typing separate from an older retained copy and clears only confirmed typing', () => {
  const storage = memory();
  saveDocumentRecovery('memo', 'Earlier Friday draft', 'refused', storage);
  saveDocumentCheckpoint('memo', 'New Wednesday typing', storage);
  expect(readDocumentRecovery('memo', storage)?.text).toContain('Earlier Friday draft');
  expect(readDocumentRecovery('memo', storage)?.text).toContain('New Wednesday typing');
  clearDocumentCheckpoint('memo', storage);
  expect(readDocumentRecovery('memo', storage)?.text).toBe('Earlier Friday draft');
  saveDocumentCheckpoint('memo', 'Latest typing', storage);
  clearDocumentRecovery('memo', storage);
  expect(readDocumentRecovery('memo', storage)).toBeNull();
});


it('a stale save completion cannot clear a newer checkpoint for the same path', () => {
  const storage = memory();
  const older = saveDocumentCheckpoint('memo', 'old editor', storage);
  const newer = saveDocumentCheckpoint('memo', 'new editor', storage);
  clearDocumentCheckpoint('memo', storage, older);
  expect(readDocumentRecovery('memo', storage)?.text).toBe('new editor');
  clearDocumentCheckpoint('memo', storage, newer);
  expect(readDocumentRecovery('memo', storage)).toBeNull();
});


it('keeps independent editor drafts and earlier refusals until explicit discard', () => {
  const storage = memory();
  saveDocumentRecovery('memo', 'First refused draft', 'refused', storage);
  saveDocumentRecovery('memo', 'Second refused draft', 'refused later', storage);
  const old = saveDocumentCheckpoint('memo', 'Old editor pending', storage, 'old-editor');
  saveDocumentCheckpoint('memo', 'New editor pending', storage, 'new-editor');
  clearDocumentCheckpoint('memo', storage, old, 'old-editor');
  const text = readDocumentRecovery('memo', storage)?.text;
  expect(text).toContain('First refused draft');
  expect(text).toContain('Second refused draft');
  expect(text).toContain('New editor pending');
  expect(text).not.toContain('Old editor pending');
  clearDocumentRecovery('memo', storage);
  expect(readDocumentRecovery('memo', storage)).toBeNull();
});


it('keeps recovery prose readable without putting raw refusal metadata in copied draft text', () => {
  const storage = memory();
  saveDocumentRecovery('memo', 'Friday prose', 'transaction refused: hash abcdef012345 bytes12345', storage);
  saveDocumentCheckpoint('memo', 'Thursday prose', storage, 'new-editor');
  const copy = readDocumentRecovery('memo', storage);
  expect(copy?.text).toContain('Recovery draft 1:');
  expect(copy?.text).toContain('Friday prose');
  expect(copy?.text).toContain('Thursday prose');
  expect(copy?.text).not.toContain('transaction refused');
  expect(copy?.text).not.toContain('abcdef012345');
});


it('dismisses old copies without rewriting protected live checkpoints when new writes fail', () => {
  const storage = memory();
  saveDocumentRecovery('deck', 'Earlier refused draft', 'refused', storage);
  saveDocumentCheckpoint('deck', 'Earlier editor draft', storage, 'earlier-editor');
  saveDocumentCheckpoint('deck', 'Current typing', storage, 'current-editor');
  saveDocumentCheckpoint('other-deck', 'Other document', storage, 'other-editor');
  const liveKey = Array.from({ length: storage.length }, (_, index) => storage.key(index)!)
    .find((key) => key.endsWith(':typing:current-editor'))!;
  const exactLiveBytes = storage.getItem(liveKey);
  storage.setItem = () => { throw new Error('quota'); };
  clearDocumentRecovery('deck', storage, ['current-editor']);
  expect(storage.getItem(liveKey)).toBe(exactLiveBytes);
  expect(readDocumentRecovery('deck', storage)?.text).toBe('Current typing');
  expect(readDocumentRecovery('other-deck', storage)?.text).toBe('Other document');
});
