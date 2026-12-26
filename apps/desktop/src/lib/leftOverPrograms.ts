import { api } from '@/lib/tauri';
import { showError, showWithAction } from '@/lib/toast';

export const LEFT_OVER_TOAST_ID = 'left-over-programs';

let checked = false;

/**
 * Once per page load: when a session that crashed left programs running,
 * name them and offer to stop them. Nothing is stopped without that click.
 * Resolves true when the notice was shown.
 */
export async function showLeftOverProgramsNotice(): Promise<boolean> {
  if (checked) return false;
  checked = true;
  const programs = await api.programsLeftOver().catch(() => []);
  if (programs.length === 0) return false;
  const one = programs.length === 1;
  showWithAction(
    one ? `${programs[0].label} is still running` : `${programs.length} programs are still running`,
    `GlassWork closed last time without stopping ${
      one ? 'it' : programs.map(({ label }) => label).join(', ')
    }.`,
    one ? 'Stop it' : 'Stop them',
    () => {
      for (const { threadId, id, label } of programs) {
        api
          .programStop({ threadId, id })
          .catch((error) => showError(error, `Could not stop ${label}`, { force: true }));
      }
    },
    { label: 'Leave running', onClick: () => undefined },
    {
      force: true,
      id: LEFT_OVER_TOAST_ID,
      duration: Infinity,
      stacked: true,
      position: 'top-center',
    }
  );
  return true;
}

/** Reset the per-load state, for tests only. */
export function resetLeftOverProgramsForTests(): void {
  checked = false;
}
