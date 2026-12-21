import { api } from '@/lib/tauri';

/** One changed file's diff, measured as its list was. A run copy's list is
 *  measured against the copy's base commit; a diff against HEAD would be
 *  empty for everything the run committed. */
export function changedFileDiff(cwd: string, path: string, baseHead?: string | null) {
  return baseHead != null
    ? api.gitWorktreeRunCopyFileDiff(cwd, path, baseHead)
    : api.gitFileDiff(cwd, path);
}
