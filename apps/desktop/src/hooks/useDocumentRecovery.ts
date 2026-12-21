import { useCallback, useEffect, useRef, useState } from 'react';
import { clearDocumentCheckpoint, clearDocumentRecovery, readDocumentRecovery, saveDocumentCheckpoint, saveDocumentRecovery, type DocumentRecovery } from '@/lib/documentRecovery';

/** Local text salvage only. Callers own confirmed-save/discard decisions; nothing is replayed. */
export function useDocumentRecovery(path: string) {
  const activePath = useRef(path);
  activePath.current = path;
  const [copy, setCopy] = useState<DocumentRecovery | null>(() => readDocumentRecovery(path));
  const [durable, setDurable] = useState(true);
  useEffect(() => { setCopy(readDocumentRecovery(path)); setDurable(true); }, [path]);
  // Stable callbacks keep an in-flight editor session intact across version adoption.
  // Its explicit source path also keeps a late refusal out of a different document.
  const retain = useCallback((sourcePath: string, text: string, reason: string) => {
    try {
      const saved = saveDocumentRecovery(sourcePath, text, reason);
      if (activePath.current === sourcePath) { setCopy(readDocumentRecovery(sourcePath) ?? saved); setDurable(true); }
    } catch {
      if (activePath.current === sourcePath) {
        setCopy({ path: sourcePath, text, reason, savedAt: Date.now() });
        setDurable(false);
      }
    }
  }, []);
  const discard = useCallback((sourcePath = activePath.current, preserveOwners: readonly string[] = []) => {
    try {
      clearDocumentRecovery(sourcePath, undefined, preserveOwners);
      if (activePath.current === sourcePath) { setCopy(null); setDurable(true); }
    } catch {
      if (activePath.current === sourcePath) setDurable(false);
    }
  }, []);
  // Checkpoint every input synchronously, without announcing normal typing as recovery.
  const checkpoint = useCallback((sourcePath: string, text: string, owner: string) => {
    try { return saveDocumentCheckpoint(sourcePath, text, undefined, owner); }
    catch {
      if (activePath.current === sourcePath) {
        setCopy({ path: sourcePath, text, reason: 'Typing checkpoint could not be stored.', savedAt: Date.now() });
        setDurable(false);
      }
      return null;
    }
  }, []);
  const saved = useCallback((sourcePath: string, revision: string, owner: string) => {
    try { clearDocumentCheckpoint(sourcePath, undefined, revision, owner); }
    catch { if (activePath.current === sourcePath) setDurable(false); }
  }, []);
  return { copy, durable, retain, discard, checkpoint, saved };
}
