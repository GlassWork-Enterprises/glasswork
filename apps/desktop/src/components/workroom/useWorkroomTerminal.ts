import { useSurfaceSessionStore } from '@/stores/surfaceSessionStore';
import { useNavigationStore } from '@/stores/navigationStore';
import { useProjectStore } from '@/stores/projectStore';
import { useSessionStore } from '@/stores/sessionStore';
import { useSettingsStore, DEFAULT_PROVIDER } from '@/stores/settingsStore';
import { resolveTerminalWorkingDirectory } from '@/lib/terminalDirectory';

/**
 * Opens (or focuses) the Workroom project terminal.
 *
 * The terminal lives in a drawer under the chat column. Extracted from
 * WorkroomInput so any launcher opens the same terminal session instead of
 * growing its own copy of this logic.
 */
export function useWorkroomTerminal() {
  const { setTerminalOpen, setTerminalSessionId, terminalSessionId } = useSurfaceSessionStore();
  const { activeProjectId } = useNavigationStore();
  const { projects } = useProjectStore();
  const { createSession } = useSessionStore();
  const { settings } = useSettingsStore();

  const openWorkroomTerminal = async () => {
    const project = projects.find((p) => p.id === activeProjectId.workroom);

    if (terminalSessionId) {
      setTerminalOpen(true);
      return;
    }
    const provider = settings?.defaultProvider;
    const terminalWorkingDirectory = resolveTerminalWorkingDirectory(settings, project);
    const terminalSession = await createSession(
      project?.name ? `${project.name} terminal` : 'Workroom terminal',
      'terminal',
      terminalWorkingDirectory,
      {
        type: provider?.providerType ?? DEFAULT_PROVIDER.providerType,
        model: provider?.model ?? DEFAULT_PROVIDER.model,
        apiKeyId: provider?.providerType ?? DEFAULT_PROVIDER.providerType,
      },
      'workroom',
      project?.id ?? null,
    );
    setTerminalSessionId(terminalSession.id);
    setTerminalOpen(true);
  };

  return { openWorkroomTerminal };
}
