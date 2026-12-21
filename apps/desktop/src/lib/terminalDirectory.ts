import type { Project } from '@/lib/ipc/core';
import type { AppSettings } from '@/lib/ipc/settings';
export function resolveTerminalWorkingDirectory(
  settings: Pick<AppSettings, 'terminal'> | null | undefined,
  project: Pick<Project, 'workingDirectory'> | null | undefined
): string | null {
  const mode = settings?.terminal.defaultDirectoryMode ?? 'project';
  if (mode === 'home') return null;

  const workingDirectory = project?.workingDirectory?.trim();
  return workingDirectory ? workingDirectory : null;
}
