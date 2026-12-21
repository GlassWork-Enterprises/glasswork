import type { Project } from '@/lib/ipc/core';
import { create } from 'zustand';
import { api } from '@/lib/tauri';
import { useNavigationStore } from '@/stores/navigationStore';

interface ProjectState {
  projects: Project[];
  loading: boolean;
  error: string | null;

  fetchProjects: () => Promise<void>;
  createProject: (name: string, workingDirectory: string, projectType?: string) => Promise<Project>;
  /** Register a project the backend provisioned outside createProject
   *  (e.g. the Scratchpad) so the sidebar shows it without a refetch. */
  adoptProject: (project: Project) => void;
  updateProject: (project: Project) => Promise<void>;
  deleteProject: (projectId: string) => Promise<void>;
  toggleCollapsed: (projectId: string) => Promise<void>;
  reorderProjects: (orders: [string, number][]) => Promise<void>;
  setPermissionLevel: (projectId: string, level: string) => Promise<void>;
  getGrProjects: () => Project[];
}

function reconcileWorkroomSelection(projects: Project[]) {
  const navigation = useNavigationStore.getState();
  const activeProjectId = navigation.activeProjectId.workroom;
  if (!activeProjectId) {
    if (navigation.activeSessionId.workroom) {
      navigation.setActiveSession('workroom', null);
    }
    return;
  }
  if (projects.some((project) => project.id === activeProjectId)) return;
  navigation.setActiveProject('workroom', null);
  navigation.setActiveSession('workroom', null);
}

export const useProjectStore = create<ProjectState>((set, get) => ({
  projects: [],
  loading: false,
  error: null,

  fetchProjects: async () => {
    set({ loading: true, error: null });
    try {
      const projects = await api.listProjects();
      set({ projects, loading: false });
      reconcileWorkroomSelection(projects);
    } catch (e) {
      set({ error: String(e), loading: false });
    }
  },

  createProject: async (name, workingDirectory, projectType) => {
    const project = await api.createProject(name, workingDirectory, projectType);
    // The backend returns the EXISTING project when the folder is already
    // claimed (one project per directory), so replace rather than prepend —
    // a blind prepend would render the same project twice.
    set((state) => ({
      projects: [project, ...state.projects.filter((existing) => existing.id !== project.id)],
    }));
    return project;
  },

  adoptProject: (project) =>
    set((state) =>
      state.projects.some((existing) => existing.id === project.id)
        ? state
        : { projects: [project, ...state.projects] }
    ),

  updateProject: async (project) => {
    const updated = await api.updateProject(project);
    set((state) => ({
      projects: state.projects.map((p) => (p.id === updated.id ? updated : p)),
    }));
  },

  deleteProject: async (projectId) => {
    await api.deleteProject(projectId);
    let nextProjects: Project[] = [];
    set((state) => ({
      projects: (nextProjects = state.projects.filter((p) => p.id !== projectId)),
    }));
    reconcileWorkroomSelection(nextProjects);
  },

  toggleCollapsed: async (projectId) => {
    const project = get().projects.find((p) => p.id === projectId);
    if (!project) return;
    await get().updateProject({ ...project, collapsed: !project.collapsed });
  },

  reorderProjects: async (orders) => {
    const previous = get().projects;
    const applyOrder = (projects: Project[]) =>
      projects
        .map((p) => {
          const match = orders.find(([id]) => id === p.id);
          return match ? { ...p, sortOrder: match[1] } : p;
        })
        .sort((a, b) => {
          if (a.pinned !== b.pinned) return a.pinned ? -1 : 1;
          return a.sortOrder - b.sortOrder;
        });
    set({ projects: applyOrder(previous) });
    try {
      await api.reorderProjects(orders);
    } catch (e) {
      set({ projects: previous, error: String(e) });
      throw e;
    }
  },

  setPermissionLevel: async (projectId, level) => {
    const project = get().projects.find((p) => p.id === projectId);
    if (!project) return;
    await get().updateProject({ ...project, permissionLevel: level });
  },
  getGrProjects: () => get().projects.filter((p) => p.projectType === 'gr'),
}));
