import type { AgentConfig } from '@/lib/ipc/agent';
import type { PermissionMode } from '@/lib/ipc/settings';
import type { WorkroomRunMode } from '@/stores/surfaceSessionStore';

/** The backend run profile a Workroom mode launches under. */
export type WorkroomRunProfile = NonNullable<AgentConfig['profile']>;

export interface WorkroomRunModeLaunch {
  /** Selects the backend tool manifest and system prompt for the run. */
  profile: WorkroomRunProfile;
  /**
   * The posture the mode ASKS for. It is a request, not the answer: the
   * Glass Box switch and the project's permission level still resolve it
   * through `permissionModeForRun`, which can only narrow it.
   */
  requestedPermissionMode?: PermissionMode;
}

/** Every Workroom mode, in picker order. */
export const WORKROOM_RUN_MODES = [
  'work',
  'plan',
  'code',
  'grounded_research',
] as const satisfies readonly WorkroomRunMode[];

/**
 * The single mode → backend mapping.
 *
 * This used to be an inline ternary for the permission mode plus a
 * hardcoded `profile: 'workroom'` a hundred lines further down, so the two
 * halves of a mode's launch identity could — and did — drift apart. Keying
 * the table by `WorkroomRunMode` makes the compiler reject a new mode that
 * forgets one. Grounded Research launches through its own service and never
 * reads this row; it is listed so the record stays exhaustive.
 */
export const WORKROOM_RUN_MODE_LAUNCH: Record<WorkroomRunMode, WorkroomRunModeLaunch> = {
  work: { profile: 'workroom' },
  plan: { profile: 'workroom', requestedPermissionMode: 'plan' },
  // Code asks for accept_edits, never auto: file edits inside the project
  // apply without a prompt while the destructive commands the backend gate
  // marks still stop and ask.
  code: { profile: 'code', requestedPermissionMode: 'accept_edits' },
  grounded_research: { profile: 'grounded_research' },
};

export function launchForRunMode(mode: WorkroomRunMode): WorkroomRunModeLaunch {
  return WORKROOM_RUN_MODE_LAUNCH[mode] ?? WORKROOM_RUN_MODE_LAUNCH.work;
}

/**
 * Narrows a persisted thread mode back to a picker mode. The ledger stores
 * the mode as a free string and also holds values the Workroom picker has
 * no row for (`workmate`, `chat`), so restoring the picker has to validate
 * rather than cast.
 */
export function asWorkroomRunMode(value: unknown): WorkroomRunMode | null {
  return (WORKROOM_RUN_MODES as readonly string[]).includes(value as string)
    ? (value as WorkroomRunMode)
    : null;
}
