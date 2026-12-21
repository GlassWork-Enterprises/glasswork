import { useRef } from 'react';
import { useDocumentRecovery } from './useDocumentRecovery';

/** An exact owned checkpoint, so late saves cannot clear a newer draft. */
export interface DraftCheckpoint { path: string; key: string; revision: string; owner: string }

/** Independent plain-text fragments of one editor. Writes are synchronous;
 * confirmed saves/discards release only their exact fragment. Nothing replays. */
export function useDocumentDrafts(path: string) {
  const recovery = useDocumentRecovery(path);
  const owner = useRef(crypto.randomUUID());
  const fragments = useRef(new Map<string, { path: string; key: string; checkpoint: DraftCheckpoint | null }>());
  const id = (sourcePath: string, key: string) => JSON.stringify([sourcePath, key]);
  const ownerFor = (key: string) => `${owner.current}:${key}`;
  const write = (key: string, text: string) => {
    const fragmentOwner = ownerFor(key);
    const revision = recovery.checkpoint(path, text, fragmentOwner);
    const checkpoint = revision ? { path, key, revision, owner: fragmentOwner } : null;
    fragments.current.set(id(path, key), { path, key, checkpoint });
    return checkpoint;
  };
  const capture = (key: string) => fragments.current.get(id(path, key))?.checkpoint ?? null;
  const confirmed = (checkpoint: DraftCheckpoint | null) => {
    if (!checkpoint) return;
    recovery.saved(checkpoint.path, checkpoint.revision, checkpoint.owner);
    const slot = id(checkpoint.path, checkpoint.key);
    if (fragments.current.get(slot)?.checkpoint?.revision === checkpoint.revision) fragments.current.delete(slot);
  };
  const forget = (key: string) => confirmed(capture(key));
  const dismissRecovered = () => {
    // Selective removal never deletes/recreates active drafts. Their bytes
    // stay durable even if further writes would fail (quota or permissions).
    const activeOwners = [...fragments.current.values()]
      .filter((fragment) => fragment.path === path)
      .map((fragment) => ownerFor(fragment.key));
    recovery.discard(path, activeOwners);
  };
  // Removing an old notice cannot make a failed latest write durable.
  const durable = recovery.durable && [...fragments.current.values()]
    .every((fragment) => fragment.path !== path || fragment.checkpoint !== null);
  return { copy: recovery.copy, durable, write, capture, confirmed, forget, dismissRecovered };
}
