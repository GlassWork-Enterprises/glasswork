import { tauriListen } from '@/lib/tauri';
import {
  CHAT_RUNTIME_PREFIX,
  WORKBENCH_RUNTIME_PREFIX,
} from '@/lib/services/threadRuntime';
import { workbenchRuntimeIdFor } from '@/lib/services/workbenchService';
import { focusDetachedTab } from '@/lib/services/workbenchWindow';
import { useGeneralChatStore } from '@/stores/generalChatStore';
import { useNavigationStore } from '@/stores/navigationStore';
import { useSessionStore } from '@/stores/sessionStore';
import { useSurfaceSessionStore } from '@/stores/surfaceSessionStore';

/** `keep_working::WAITING_SESSION_EVENT`: the window is back from being
 *  closed, and this session waits for approval. */
export const WAITING_SESSION_EVENT = 'keep-working:waiting-session';

/** Show the thread whose card waits. A session no surface knows changes
 *  nothing. */
export function openWaitingThread(sessionId: string): void {
  const navigation = useNavigationStore.getState();
  if (sessionId.startsWith(CHAT_RUNTIME_PREFIX)) {
    useGeneralChatStore.getState().selectThread(sessionId.slice(CHAT_RUNTIME_PREFIX.length));
    return;
  }
  if (sessionId.startsWith(WORKBENCH_RUNTIME_PREFIX)) {
    const surface = useSurfaceSessionStore.getState();
    const session = Object.values(surface.workbenchSessions).find(
      (candidate) => workbenchRuntimeIdFor(candidate) === sessionId
    );
    if (!session || focusDetachedTab(session.id)) return;
    surface.setActiveWorkbenchMode(session.kind);
    surface.setActiveWorkbenchSession(
      navigation.activeProjectId.workroom,
      session.kind,
      session.id
    );
    navigation.setActiveTab('workbench');
    return;
  }
  const session = useSessionStore.getState().getSession(sessionId);
  if (!session) return;
  navigation.setActiveProject('workroom', session.projectId ?? null);
  navigation.setActiveSession('workroom', sessionId);
  navigation.setActiveTab('workroom');
}

/** Lives as long as the app; returns a cleanup function. */
export function initWaitingThreadListener(): () => void {
  const listening = tauriListen<{ sessionId: string }>(WAITING_SESSION_EVENT, ({ sessionId }) =>
    openWaitingThread(sessionId)
  );
  return () => void listening.then((unlisten) => unlisten());
}
