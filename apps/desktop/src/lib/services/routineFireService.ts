/**
 * Runs due routines through the normal Workroom submit path.
 *
 * The backend scheduler emits `routines:due`; this listener submits a
 * routine request to the same deep Workroom submission service as the
 * composer. The service owns store wiring and launches the routine's own
 * mode — Work or Code — in a fresh thread of the routine's project.
 * Execution therefore stays fully visible — thread, run log, approvals,
 * outputs — honoring the Glass Box promise. Run outcomes are reported back
 * so the Routines inbox shows started/completed/failed/skipped honestly.
 *
 * Nothing here auto-approves: a Code routine that hits an approval gate
 * (deleting a file, discarding uncommitted work with git) waits out the
 * agent's approval timeout and continues with that call denied. The
 * Routines dialog says so where the user picks the mode.
 */
import { api, tauriListen } from '@/lib/tauri';
import type { UnlistenFn } from '@tauri-apps/api/event';
import type { RoutineDuePayload } from '@/lib/tauri';
import { unusableProviderMessage } from '@/lib/modelReadiness';
import { showError, showSuccess } from '@/lib/toast';
import { useNavigationStore } from '@/stores/navigationStore';
import { useProjectStore } from '@/stores/projectStore';
import { useSettingsStore } from '@/stores/settingsStore';
import { submitWorkroomTask } from '@/lib/services/workroomSubmitService';

/** How long to wait for a run's terminal event before leaving it "started". */
const ROUTINE_OUTCOME_TIMEOUT_MS = 60 * 60 * 1000;

async function reportRun(
  runId: string,
  status: 'started' | 'completed' | 'failed' | 'skipped',
  detail?: string,
  sessionId?: string
): Promise<void> {
  try {
    await api.routineRunUpdate({ runId, status, detail: detail ?? null, sessionId: sessionId ?? null });
  } catch {
    // History bookkeeping must never break the run itself.
  }
}

async function fireRoutine(payload: RoutineDuePayload): Promise<void> {
  const projects = useProjectStore.getState().projects;
  const project = payload.projectId
    ? (projects.find((p) => p.id === payload.projectId) ?? null)
    : null;
  if (payload.projectId && !project) {
    await reportRun(payload.runId, 'skipped', 'Project no longer exists');
    return;
  }

  // The pre-run check every surface runs, on the model a routine uses (the
  // default: routines run Work or Code). A routine fires in the background,
  // so it records the failure instead of opening Settings over the user's
  // work, and starts nothing.
  const settings = useSettingsStore.getState().settings;
  const unusable = await unusableProviderMessage(settings?.defaultProvider, settings);
  if (unusable) {
    await reportRun(payload.runId, 'failed', unusable);
    showError(new Error(unusable), `Routine "${payload.name}" could not run`);
    return;
  }

  // Make the run visible where it happens: activate the routine's
  // project; a fresh thread is created below.
  const navigation = useNavigationStore.getState();
  if (project) navigation.setActiveProject('workroom', project.id);

  let sessionId: string | undefined;

  showSuccess(
    payload.catchUp ? 'Routine catch-up run' : 'Routine started',
    `"${payload.name}" is running${project ? ` in ${project.name}` : ''}.`
  );

  // The outcome must come from the run's TERMINAL event, not from the
  // submit call.
  //
  // `agent_start` spawns the loop and returns immediately ("Spawn so this
  // command returns immediately", commands/agent.rs), and that resolution
  // propagates all the way up through submitWorkroomTask. The previous code
  // reported 'completed' the instant the run was queued, under a comment
  // asserting the opposite, so the Routines history could never record a
  // failure.
  let settle: (() => void) | null = null;
  const finished = new Promise<void>((resolve) => {
    settle = resolve;
  });
  const unlistens: UnlistenFn[] = [];
  let reported = false;

  const report = async (
    status: 'completed' | 'failed',
    detail?: string
  ): Promise<void> => {
    if (reported) return;
    reported = true;
    await reportRun(payload.runId, status, detail, sessionId);
    if (status === 'failed') {
      showError(new Error(detail ?? 'Run failed'), `Routine "${payload.name}" failed`);
    }
    settle?.();
  };

  try {
    unlistens.push(
      await tauriListen<{ sessionId: string }>('agent:done', (event) => {
        if (event.sessionId === sessionId) void report('completed');
      })
    );
    unlistens.push(
      await tauriListen<{ sessionId: string; error?: string }>('agent:error', (event) => {
        if (event.sessionId === sessionId) void report('failed', event.error ?? 'Run failed');
      })
    );

    await submitWorkroomTask({
      source: 'routine',
      task: payload.prompt,
      project,
      threadTitle: payload.name,
      mode: payload.mode,
      onSessionReady: async (session) => {
        sessionId = session.id;
        await reportRun(payload.runId, 'started', undefined, session.id);
      },
    });

    // Launch succeeded; the terminal event decides the outcome. Bound the
    // wait so a run that never reports does not leak a listener forever.
    await Promise.race([
      finished,
      new Promise<void>((resolve) => setTimeout(resolve, ROUTINE_OUTCOME_TIMEOUT_MS)),
    ]);
    if (!reported) {
      await reportRun(payload.runId, 'started', 'Still running', sessionId);
    }
  } catch (error) {
    const message = error instanceof Error ? error.message : String(error);
    await report('failed', message);
  } finally {
    for (const unlisten of unlistens) unlisten();
  }
}

/**
 * Register the `routines:due` listener. Called once at app startup
 * (mirrors initAgentListeners); returns a cleanup function.
 */
export function initRoutineListener(): () => void {
  let unlisten: (() => void) | null = null;
  let disposed = false;
  void tauriListen<RoutineDuePayload>('routines:due', (payload) => {
    void fireRoutine(payload);
  }).then((stop) => {
    if (disposed) stop();
    else unlisten = stop;
  });
  return () => {
    disposed = true;
    unlisten?.();
  };
}
