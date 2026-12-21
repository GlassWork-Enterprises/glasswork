import type { LlmProvider, Project, Session } from '@/lib/ipc/core';
import { getSurfaceLabel, type SurfaceId } from '@/lib/surfaces';
import { useNavigationStore } from '@/stores/navigationStore';
import { useProjectStore } from '@/stores/projectStore';
import { useSessionStore } from '@/stores/sessionStore';
import { useSettingsStore } from '@/stores/settingsStore';

export interface EnsureSurfaceSessionOptions {
  surface: SurfaceId;
  projectId: string;
  name?: string;
  sessionType?: 'terminal' | 'chat' | 'document';
  provider?: LlmProvider;
  workingDirectory?: string | null;
}

export interface SurfaceSessionResolution {
  project: Project;
  session: Session;
}

export function getProjectOrThrow(projectId: string, surface: SurfaceId): Project {
  const project = useProjectStore.getState().projects.find((entry) => entry.id === projectId);
  if (!project) {
    throw new Error(`Select a ${getSurfaceLabel(surface)} project before starting a run.`);
  }
  return project;
}

export function getSurfaceSessions(surface: SurfaceId, projectId?: string | null): Session[] {
  return useSessionStore
    .getState()
    .sessions.filter(
      (session) =>
        session.surface === surface &&
        (projectId === undefined || session.projectId === projectId)
    );
}

function defaultSurfaceSessionName(project: Project, surface: SurfaceId): string {
  if (project.projectType === 'gr') {
    return `${project.name} research`;
  }
  switch (surface) {
    case 'workbench':
      return `${project.name} Workbench`;
    case 'workroom':
    default:
      return `${project.name} session`;
  }
}

function defaultProviderOrThrow(surface: SurfaceId): LlmProvider {
  const provider = useSettingsStore.getState().settings?.defaultProvider;
  if (!provider?.providerType || !provider.model) {
    throw new Error(`Configure a default model in Settings before running ${getSurfaceLabel(surface)}.`);
  }
  return {
    type: provider.providerType,
    model: provider.model,
    apiKeyId: provider.providerType,
    baseUrl: provider.baseUrl,
  };
}

export async function ensureSurfaceSession(
  options: EnsureSurfaceSessionOptions
): Promise<SurfaceSessionResolution> {
  const { surface, projectId } = options;
  const project = getProjectOrThrow(projectId, surface);
  const navigationStore = useNavigationStore.getState();
  const sessionStore = useSessionStore.getState();

  const activeSessionId = navigationStore.activeSessionId[surface];
  const activeSession = activeSessionId
    ? sessionStore.sessions.find((session) => session.id === activeSessionId)
    : undefined;
  if (
    activeSession &&
    activeSession.surface === surface &&
    activeSession.projectId === projectId
  ) {
    navigationStore.setActiveProject(surface, projectId);
    return { project, session: activeSession };
  }

  const existing = [...getSurfaceSessions(surface, projectId)].sort((a, b) =>
    b.lastActivityAt.localeCompare(a.lastActivityAt)
  )[0];
  if (existing) {
    navigationStore.setActiveProject(surface, projectId);
    navigationStore.setActiveSession(surface, existing.id);
    return { project, session: existing };
  }

  const created = await sessionStore.createSession(
    options.name?.trim() || defaultSurfaceSessionName(project, surface),
    options.sessionType ?? 'chat',
    options.workingDirectory ?? project.workingDirectory ?? null,
    options.provider ?? defaultProviderOrThrow(surface),
    surface,
    projectId
  );
  navigationStore.setActiveProject(surface, projectId);
  navigationStore.setActiveSession(surface, created.id);
  return { project, session: created };
}
