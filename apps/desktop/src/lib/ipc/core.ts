import type { SurfaceId } from '../surfaces';

// Session types
export interface LlmProvider {
  type: string;
  model: string;
  apiKeyId?: string;
  baseUrl?: string;
}

export interface Session {
  id: string;
  name: string;
  sessionType: 'terminal' | 'chat' | 'document';
  surface: SurfaceId;
  workingDirectory?: string;
  provider: LlmProvider;
  /** True after an explicit model pick or a submitted run. Absent or false:
   *  `provider` merely records the default at creation and an unrun task
   *  follows the current default. */
  providerPinned?: boolean;
  status: 'running' | 'waiting' | 'idle' | 'done' | 'error';
  starred: boolean;
  projectId?: string | null;
  sortOrder: number;
  pinned: boolean;
  createdAt: string;
  lastActivityAt: string;
}

// Project types
export interface Project {
  id: string;
  name: string;
  workingDirectory: string;
  /** Extra folders readable alongside the working directory. */
  additionalDirectories: string[];
  gitRemoteUrl?: string | null;
  pinned: boolean;
  sortOrder: number;
  collapsed: boolean;
  permissionLevel: string;
  projectType: string;
  createdAt: string;
  lastActivityAt: string;
}

/** A supported document found by the project-folder scanner. Discovery is
 * metadata only; no Workbench model or research index exists until needed. */
export interface ProjectFileDiscovery {
  path: string;
  title: string;
  format: string;
  sourceType: string;
  byteSize?: number | null;
  modifiedAt?: string | null;
}

export interface LocalPathSelection {
  path: string;
  isDirectory: boolean;
}

export interface WorkroomTextFile {
  path: string;
  content: string;
  truncated: boolean;
}
