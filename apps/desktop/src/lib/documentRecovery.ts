/** A local plain-text recovery copy, never an executable edit or a reconstructed document. */
export interface DocumentRecovery {
  path: string;
  text: string;
  reason: string;
  savedAt: number;
}
const key = (path: string) => `glasswork:document-recovery:${encodeURIComponent(path)}`;

const checkpointKey = (path: string, owner: string) => `${key(path)}:typing${owner === 'legacy' ? '' : `:${owner}`}`;
function slots(path: string, storage: Storage | undefined): string[] {
  const prefix = key(path);
  const found = new Set([prefix, `${prefix}:typing`]);
  for (let i = 0; storage && i < storage.length; i += 1) {
    const slot = storage.key(i);
    if (slot?.startsWith(`${prefix}:`)) found.add(slot);
  }
  return [...found];
}

function readRecord(path: string, slot: string, storage: Storage | undefined): DocumentRecovery | null {
  try {
    const value: unknown = JSON.parse(storage?.getItem(slot) ?? 'null');
    if (!value || typeof value !== 'object') return null;
    const record = value as Partial<DocumentRecovery>;
    return record.path === path && typeof record.text === 'string' && typeof record.reason === 'string'
      && typeof record.savedAt === 'number' ? record as DocumentRecovery : null;
  } catch { return null; }
}

/** A pending typing checkpoint never replaces a previously retained refusal copy. */
export function readDocumentRecovery(path: string, storage: Storage | undefined = globalThis.localStorage): DocumentRecovery | null {
  const records = slots(path, storage).map((slot) => readRecord(path, slot, storage))
    .filter((record): record is DocumentRecovery => record !== null)
    .sort((left, right) => left.savedAt - right.savedAt);
  const distinct = records.filter((record, index) => records.findIndex((candidate) => candidate.text === record.text) === index);
  if (!distinct.length) return null;
  if (distinct.length === 1) return distinct[0];
  return { ...distinct[distinct.length - 1], text: distinct.map((record, index) => `Recovery draft ${index + 1}:\n${record.text}`).join('\n\n') };
}

export function saveDocumentCheckpoint(path: string, text: string, storage: Storage | undefined = globalThis.localStorage, owner = 'legacy'): string {
  if (!storage) throw new Error('Local recovery storage is unavailable');
  const revision = crypto.randomUUID();
  storage.setItem(checkpointKey(path, owner), JSON.stringify({ path, text, revision, reason: 'Typing had not finished saving.', savedAt: Date.now() }));
  return revision;
}

/** Confirmed saves release only their typing checkpoint, never an older recovery copy. */
export function clearDocumentCheckpoint(path: string, storage: Storage | undefined = globalThis.localStorage, revision?: string, owner = 'legacy'): void {
  if (!storage) throw new Error('Local recovery storage is unavailable');
  if (revision !== undefined) {
    const current = JSON.parse(storage.getItem(checkpointKey(path, owner)) ?? 'null') as { revision?: string } | null;
    if (current?.revision !== revision) return;
  }
  storage.removeItem(checkpointKey(path, owner));
}

/** Propagates quota/storage failure so the UI cannot claim durable recovery. */
export function saveDocumentRecovery(path: string, text: string, reason: string, storage: Storage | undefined = globalThis.localStorage): DocumentRecovery {
  const record = { path, text, reason, savedAt: Date.now() };
  if (!storage) throw new Error('Local recovery storage is unavailable');
  // Refused drafts remain unresolved until an explicit discard. A later
  // editor must not overwrite a previous session's salvage text.
  const existing = slots(path, storage).map((slot) => readRecord(path, slot, storage))
    .find((copy) => copy?.text === text && copy.reason === reason);
  if (existing) return existing;
  storage.setItem(`${key(path)}:retained:${crypto.randomUUID()}`, JSON.stringify(record));
  return record;
}

/** Explicitly dismisses this document's old recovery copies, leaving active owners untouched. */
export function clearDocumentRecovery(path: string, storage: Storage | undefined = globalThis.localStorage, preserveOwners: readonly string[] = []): void {
  if (!storage) throw new Error('Local recovery storage is unavailable');
  const protectedSlots = new Set(preserveOwners.map((owner) => checkpointKey(path, owner)));
  for (const slot of slots(path, storage)) {
    if (!protectedSlots.has(slot)) storage.removeItem(slot);
  }
}
