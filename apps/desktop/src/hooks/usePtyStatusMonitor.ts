import { useEffect, useRef } from 'react';
import { tauriListen } from '@/lib/tauri';
import { isWorkbenchAgentSession } from '@/lib/services/workbenchService';
import { isGeneralChatAgentSession } from '@/lib/services/generalChatService';
import { useSessionStore } from '@/stores/sessionStore';
import { useNavigationStore } from '@/stores/navigationStore';
import { showInfo, showError } from '@/lib/toast';

interface PtyStatusPayload {
  sessionId: string;
  status: 'running' | 'idle' | 'exited' | 'error';
}

// Only show "command finished" toast for tasks that ran at least this long
const MIN_DURATION_MS = 10_000;
// Wait this long after PTY goes idle before committing to "done" status.
// Prevents false "done" when an external tool (e.g. Claude Code) pauses between bursts.
const IDLE_DEBOUNCE_MS = 5_000;

function hasInlineAgentLifecycle(sessionId: string): boolean {
  return isWorkbenchAgentSession(sessionId) || isGeneralChatAgentSession(sessionId);
}

/**
 * Tracks session status by combining PTY events with agent events.
 * Agent state takes priority: while an agent is running, PTY idle events are suppressed.
 *
 * States:
 *  - running: PTY has output OR agent is thinking/executing
 *  - waiting: agent needs user approval
 *  - done:    agent completed, or long-running PTY command finished (after debounce)
 *  - error:   PTY error or agent error
 *  - idle:    nothing happening (default)
 */
export function usePtyStatusMonitor() {
  const updateSessionStatus = useSessionStore((s) => s.updateSessionStatus);
  const getSession = useSessionStore((s) => s.getSession);
  const runStartTimes = useRef<Record<string, number>>({});
  const idleTimers = useRef<Record<string, ReturnType<typeof setTimeout>>>({});
  const agentActive = useRef<Set<string>>(new Set());

  useEffect(() => {
    let cancelled = false;
    const cleanups: Promise<() => void>[] = [];

    function clearIdleTimer(sessionId: string) {
      if (idleTimers.current[sessionId] != null) {
        clearTimeout(idleTimers.current[sessionId]);
        delete idleTimers.current[sessionId];
      }
    }

    function commitDone(sessionId: string) {
      delete runStartTimes.current[sessionId];
      clearIdleTimer(sessionId);
      updateSessionStatus(sessionId, 'done');

      const nav = useNavigationStore.getState();
      const isVisible = Object.values(nav.activeSessionId).includes(sessionId);
      if (!isVisible) {
        const session = getSession(sessionId);
        const name = session?.name ?? 'Session';
        showInfo('Session ready', `Command finished in "${name}"`);
      }
    }

    // --- PTY status events ---
    cleanups.push(
      tauriListen<PtyStatusPayload>('pty:status', (payload) => {
        if (cancelled) return;

        // If agent is active, suppress PTY status changes (agent events control the status)
        if (agentActive.current.has(payload.sessionId)) {
          if (payload.status === 'running') {
            runStartTimes.current[payload.sessionId] ??= Date.now();
          }
          return;
        }

        if (payload.status === 'running') {
          clearIdleTimer(payload.sessionId);
          runStartTimes.current[payload.sessionId] ??= Date.now();
          updateSessionStatus(payload.sessionId, 'running');
          return;
        }

        if (payload.status === 'error') {
          clearIdleTimer(payload.sessionId);
          delete runStartTimes.current[payload.sessionId];
          updateSessionStatus(payload.sessionId, 'error');
          const session = getSession(payload.sessionId);
          showError(`Session error in "${session?.name ?? 'Session'}"`);
          return;
        }

        // idle or exited — debounce before committing to "done"
        const startTime = runStartTimes.current[payload.sessionId];

        if (startTime == null) {
          // Was never running, just set idle
          updateSessionStatus(payload.sessionId, 'idle');
          return;
        }

        const duration = Date.now() - startTime;
        if (duration < MIN_DURATION_MS) {
          // Short command — go straight to idle, no toast
          delete runStartTimes.current[payload.sessionId];
          updateSessionStatus(payload.sessionId, 'idle');
          return;
        }

        // Long-running command went idle — debounce before marking done.
        // If PTY goes running again within IDLE_DEBOUNCE_MS, the timer is cancelled.
        if (idleTimers.current[payload.sessionId] == null) {
          idleTimers.current[payload.sessionId] = setTimeout(() => {
            if (!cancelled) {
              commitDone(payload.sessionId);
            }
          }, IDLE_DEBOUNCE_MS);
        }
      })
    );

    // --- Agent events: override PTY status while agent is active ---
    //
    // Workbench and General Chat runs are not terminal sessions. Their own UI
    // renders completion, errors, and stops inline, so this monitor must not
    // create terminal status or global toast noise for either surface.

    cleanups.push(
      tauriListen<{ sessionId: string }>('agent:thinking', (payload) => {
        if (cancelled || hasInlineAgentLifecycle(payload.sessionId)) return;
        agentActive.current.add(payload.sessionId);
        clearIdleTimer(payload.sessionId);
        runStartTimes.current[payload.sessionId] ??= Date.now();
        updateSessionStatus(payload.sessionId, 'running');
      })
    );

    cleanups.push(
      tauriListen<{ sessionId: string }>('agent:tool_call', (payload) => {
        if (cancelled || hasInlineAgentLifecycle(payload.sessionId)) return;
        agentActive.current.add(payload.sessionId);
        clearIdleTimer(payload.sessionId);
        updateSessionStatus(payload.sessionId, 'running');
      })
    );

    cleanups.push(
      tauriListen<{ sessionId: string }>('agent:approval_needed', (payload) => {
        if (cancelled || hasInlineAgentLifecycle(payload.sessionId)) return;
        agentActive.current.add(payload.sessionId);
        clearIdleTimer(payload.sessionId);
        updateSessionStatus(payload.sessionId, 'waiting');
      })
    );

    cleanups.push(
      tauriListen<{ sessionId: string }>('agent:tool_result', (payload) => {
        if (cancelled || hasInlineAgentLifecycle(payload.sessionId)) return;
        updateSessionStatus(payload.sessionId, 'running');
      })
    );

    cleanups.push(
      tauriListen<{ sessionId: string }>('agent:done', (payload) => {
        if (cancelled || hasInlineAgentLifecycle(payload.sessionId)) return;
        agentActive.current.delete(payload.sessionId);
        const startTime = runStartTimes.current[payload.sessionId];
        delete runStartTimes.current[payload.sessionId];
        clearIdleTimer(payload.sessionId);
        updateSessionStatus(payload.sessionId, 'done');

        if (startTime != null && Date.now() - startTime >= MIN_DURATION_MS) {
          const nav = useNavigationStore.getState();
          const isVisible = Object.values(nav.activeSessionId).includes(payload.sessionId);
          if (!isVisible) {
            const session = getSession(payload.sessionId);
            showInfo('Task complete', `Finished in "${session?.name ?? 'Session'}"`);
          }
        }
      })
    );

    cleanups.push(
      tauriListen<{ sessionId: string; error: string }>('agent:error', (payload) => {
        if (cancelled || hasInlineAgentLifecycle(payload.sessionId)) return;
        agentActive.current.delete(payload.sessionId);
        delete runStartTimes.current[payload.sessionId];
        clearIdleTimer(payload.sessionId);
        updateSessionStatus(payload.sessionId, 'error');
        const session = getSession(payload.sessionId);
        showError(`Agent error in "${session?.name ?? 'Session'}"`);
      })
    );

    return () => {
      cancelled = true;
      // Clear all pending idle timers
      for (const id of Object.keys(idleTimers.current)) {
        clearTimeout(idleTimers.current[id]);
      }
      idleTimers.current = {};
      for (const p of cleanups) {
        p.then((fn) => fn());
      }
    };
  }, [updateSessionStatus, getSession]);
}
