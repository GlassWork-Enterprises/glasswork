export type WorkTreeSurface = 'workroom' | string;

export type WorkTreeNodeKind =
  | 'user_prompt'
  | 'answer'
  | 'step'
  | 'evidence_step'
  | 'citation'
  | 'artifact_checkpoint'
  | 'branch_summary'
  | 'context_boundary'
  | string;

export interface WorkTreeAnnotation {
  id: string;
  nodeId: string;
  projectId?: string | null;
  sessionId?: string | null;
  surface: WorkTreeSurface;
  kind: 'comment' | 'instruction' | string;
  body: string;
  status: string;
  createdAt: number;
  updatedAt: number;
}

export interface WorkTreeNode {
  id: string;
  rootId: string;
  parentId?: string | null;
  projectId?: string | null;
  sessionId?: string | null;
  surface: WorkTreeSurface;
  kind: WorkTreeNodeKind;
  title: string;
  summary: string;
  body: string;
  label?: string | null;
  status: string;
  sequence: number;
  externalId?: string | null;
  metadata: Record<string, unknown> | null;
  createdAt: number;
  updatedAt: number;
  annotations: WorkTreeAnnotation[];
  children: WorkTreeNode[];
}

export interface WorkTreeView {
  surface: WorkTreeSurface;
  projectId?: string | null;
  sessionId?: string | null;
  activeNodeId?: string | null;
  nodes: WorkTreeNode[];
}

export interface WorkTreeScopeRequest {
  surface: WorkTreeSurface;
  projectId?: string | null;
  sessionId?: string | null;
}
