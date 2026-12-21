import type { Project } from '@/lib/ipc/core';
import type { AppSettings } from '@/lib/ipc/settings';
import { describe, expect, it } from 'vitest';
import { resolveTerminalWorkingDirectory } from './terminalDirectory';

function settings(defaultDirectoryMode: AppSettings['terminal']['defaultDirectoryMode']) {
  return {
    terminal: {
      fontFamily: 'JetBrains Mono',
      fontSize: 14,
      cursorBlink: true,
      scrollback: 10000,
      defaultDirectoryMode,
    },
  } satisfies Pick<AppSettings, 'terminal'>;
}

function project(workingDirectory: string) {
  return { workingDirectory } satisfies Pick<Project, 'workingDirectory'>;
}

describe('resolveTerminalWorkingDirectory', () => {
  it('uses the project folder in project mode', () => {
    expect(resolveTerminalWorkingDirectory(settings('project'), project('/tmp/alpha'))).toBe('/tmp/alpha');
  });

  it('falls back to home when project mode has no project folder', () => {
    expect(resolveTerminalWorkingDirectory(settings('project'), null)).toBeNull();
    expect(resolveTerminalWorkingDirectory(settings('project'), project('   '))).toBeNull();
  });

  it('uses home in home mode even when a project folder exists', () => {
    expect(resolveTerminalWorkingDirectory(settings('home'), project('/tmp/alpha'))).toBeNull();
  });
});
