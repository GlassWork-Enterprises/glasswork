import { beforeEach, describe, expect, it } from 'vitest';
import type { Session } from '@/lib/ipc/core';
import type { WorkbenchSession } from '@/lib/workbench';
import { generalChatAgentSessionId } from '@/lib/services/generalChatService';
import { workbenchAgentSessionId } from '@/lib/services/workbenchService';
import { useGeneralChatStore } from '@/stores/generalChatStore';
import { useNavigationStore } from '@/stores/navigationStore';
import { useSessionStore } from '@/stores/sessionStore';
import { useSurfaceSessionStore } from '@/stores/surfaceSessionStore';
import { openWaitingThread } from './waitingThread';

describe('openWaitingThread', () => {
  beforeEach(() => {
    useNavigationStore.setState(useNavigationStore.getInitialState(), true);
    useGeneralChatStore.setState(useGeneralChatStore.getInitialState(), true);
    useSessionStore.setState({
      sessions: [
        { id: 'thread', projectId: 'project' } as Session,
        { id: 'loose', projectId: null } as Session,
      ],
    });
    useSurfaceSessionStore.setState({
      workbenchSessions: {
        own: { id: 'own', kind: 'spreadsheet', threadId: null } as WorkbenchSession,
        adopted: { id: 'adopted', kind: 'word', threadId: 'thread' } as WorkbenchSession,
      },
    });
    useNavigationStore.getState().setActiveTab('workbench');
  });

  it('opens a Workroom thread in its project', () => {
    openWaitingThread('thread');
    const { activeTab, activeProjectId, activeSessionId } = useNavigationStore.getState();
    expect(activeTab).toBe('workroom');
    expect(activeProjectId.workroom).toBe('project');
    expect(activeSessionId.workroom).toBe('thread');

    openWaitingThread('loose');
    expect(useNavigationStore.getState().activeProjectId.workroom).toBeNull();
    expect(useNavigationStore.getState().activeSessionId.workroom).toBe('loose');
  });

  it('opens the file whose Workbench chat waits, on a thread of its own or an adopted one', () => {
    useNavigationStore.getState().setActiveTab('workroom');
    openWaitingThread(workbenchAgentSessionId('own'));
    expect(useNavigationStore.getState().activeTab).toBe('workbench');
    expect(useSurfaceSessionStore.getState().activeWorkbenchMode).toBe('spreadsheet');

    openWaitingThread(workbenchAgentSessionId('thread'));
    expect(useSurfaceSessionStore.getState().activeWorkbenchMode).toBe('word');
    expect(Object.values(useSurfaceSessionStore.getState().activeWorkbenchSessionIds)).toContain(
      'adopted'
    );
  });

  it('opens Chat over whatever is on screen', () => {
    openWaitingThread(generalChatAgentSessionId('chat'));
    expect(useGeneralChatStore.getState()).toMatchObject({ open: true, activeThreadId: 'chat' });
    expect(useNavigationStore.getState().activeTab).toBe('workbench');
  });

  it('changes nothing for a session it does not know', () => {
    const before = useNavigationStore.getState();
    openWaitingThread('gone');
    openWaitingThread(workbenchAgentSessionId('gone'));
    expect(useNavigationStore.getState()).toBe(before);
  });
});
