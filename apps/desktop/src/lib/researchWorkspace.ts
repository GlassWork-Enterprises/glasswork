import type { Project } from '@/lib/ipc/core';
import { api } from '@/lib/tauri';

const DEFAULT_RESEARCH_WORKSPACE_NAME = 'GlassWork Research';

let pendingDefaultWorkspace: Promise<Project> | null = null;

type CreateProject = (
  name: string,
  workingDirectory: string,
  projectType?: string
) => Promise<Project>;

export async function ensureDefaultResearchWorkspace(
  projects: Project[],
  createProject: CreateProject
): Promise<Project> {
  const existing = projects.find(
    (project) =>
      project.projectType === 'gr' &&
      project.name === DEFAULT_RESEARCH_WORKSPACE_NAME
  );
  if (existing) return existing;

  if (pendingDefaultWorkspace) return pendingDefaultWorkspace;

  pendingDefaultWorkspace = createDefaultResearchWorkspace(projects, createProject)
    .finally(() => {
      pendingDefaultWorkspace = null;
    });
  return pendingDefaultWorkspace;
}

async function createDefaultResearchWorkspace(
  projects: Project[],
  createProject: CreateProject
): Promise<Project> {
  const names = new Set(projects.map((project) => project.name));
  let name = DEFAULT_RESEARCH_WORKSPACE_NAME;
  let suffix = 2;
  while (names.has(name)) {
    name = `${DEFAULT_RESEARCH_WORKSPACE_NAME} ${suffix}`;
    suffix += 1;
  }

  const root = await api.defaultProjectRoot();
  const workingDirectory = joinPath(root, safeFolderName(name));
  return createProject(name, workingDirectory, 'gr');
}

function joinPath(root: string, child: string): string {
  const trimmed = root.trim();
  if (!trimmed) return child;
  if (trimmed.endsWith('/') || trimmed.endsWith('\\')) return `${trimmed}${child}`;
  return `${trimmed}/${child}`;
}

function safeFolderName(value: string): string {
  const cleaned = value
    .replace(/[<>:"/\\|?*]+/g, ' ')
    .split('')
    .filter((char) => char.charCodeAt(0) >= 32)
    .join('')
    .replace(/\s+/g, ' ')
    .trim();
  return cleaned || DEFAULT_RESEARCH_WORKSPACE_NAME;
}
