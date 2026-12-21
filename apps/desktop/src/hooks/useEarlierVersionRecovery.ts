import { useEffect, useRef, useState } from 'react';

/** An earlier version of the same document whose file the host CHECKED and
 *  found on disk, offered when the version a reader was asked to open is not
 *  there. Readers know nothing of sessions: the host resolves the candidate,
 *  labels it, and owns the switch. */
export interface EarlierVersion {
  /** The session's own label for it, e.g. "v1". */
  label: string;
  path: string;
  open: () => void | Promise<void>;
}

/** Asked only when a reader's file is missing. Resolves to the version to
 *  offer, or null when no other version is on disk either. Required by every
 *  reader that takes it: without it a reader could not tell "nothing
 *  survived" from "nobody looked", and it must never report the second as
 *  the first. */
export type FindEarlierVersion = (missingPath: string) => Promise<EarlierVersion | null>;

/** What a reader knows about a way out of a missing file: nothing to do (the
 *  file is not missing), the host is looking, one version it confirmed is on
 *  disk, none survived, or the check itself failed. The last two are
 *  different answers and are never shown as the same one. */
export type EarlierVersionRecovery =
  | { status: 'idle' }
  | { status: 'searching' }
  | { status: 'offer'; version: EarlierVersion }
  | { status: 'none' }
  | { status: 'failed' };

/** One recovery check, reported through `show`. Nothing is offered until the
 *  host answers, because a session's version list names paths, not files
 *  known to exist. Returns the cancel: an answer that lands after it (the
 *  reader moved to another path, or unmounted) is dropped, not shown. */
export function checkEarlierVersion(
  missingPath: string | null,
  find: FindEarlierVersion,
  show: (recovery: EarlierVersionRecovery) => void,
): () => void {
  if (!missingPath) {
    show({ status: 'idle' });
    return () => undefined;
  }
  let cancelled = false;
  show({ status: 'searching' });
  void find(missingPath)
    .then((version) => {
      if (!cancelled) show(version ? { status: 'offer', version } : { status: 'none' });
    })
    .catch(() => {
      if (!cancelled) show({ status: 'failed' });
    });
  return () => {
    cancelled = true;
  };
}

/** The recovery a reader shows for `missingPath` — the file it was asked to
 *  open and found gone, or null while that is not the case. Shared by the
 *  DOCX, PDF and Slides readers; each decides from its own host's open
 *  refusal whether its file is missing. */
export function useEarlierVersionRecovery(
  missingPath: string | null,
  find: FindEarlierVersion,
): EarlierVersionRecovery {
  const [recovery, setRecovery] = useState<EarlierVersionRecovery>({ status: 'idle' });
  // Held in a ref so a host that rebuilds the callback on every render does
  // not re-probe the filesystem on every render.
  const findRef = useRef(find);
  findRef.current = find;
  useEffect(() => checkEarlierVersion(missingPath, findRef.current, setRecovery), [missingPath]);
  return recovery;
}
