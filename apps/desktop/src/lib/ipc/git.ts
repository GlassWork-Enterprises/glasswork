/** What the backend did with a run copy (`git::RunCopyCleanup`). It keeps
 * any copy that holds work, so only `removed` deleted everything. */
export type RunCopyCleanup = 'removed' | 'kept_changes' | 'kept_branch' | 'kept_running';

export interface GitWorktreeRunCopy {
  baseCwd: string;
  baseBranch: string;
  baseHead: string;
  path: string;
  branch: string;
}

/** What a run left in its copy (`commands/run_copy.rs`). */
export interface RunCopyReview {
  runId: string;
  changedFiles: FileChange[];
  message: string;
  runCopyPath: string;
  baseHead: string;
  branch: string;
}

export interface FileChange {
  originalPath?: string;
  path: string;
  additions: number;
  deletions: number;
  status: string;
}

export interface FileChangeEvent {
  sessionId: string;
  filePath: string;
  changeType: string;
  additions: number;
  deletions: number;
}
