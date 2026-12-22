import type { AgentConfig } from '@/lib/ipc/agent';
import type { Project, Session } from '@/lib/ipc/core';
import type { ContextLedgerEvent, ConversationCitation, GrAnalysis } from '@/lib/ipc/research';
import type { WorkTreeView } from '@/lib/ipc/worktree';
import { beforeEach, describe, expect, it, vi } from 'vitest';
import type {
  AwaitGrCompletion,
} from './grRunService';
import {
  buildGrPrompt,
  outputSuggestsPendingImport,
} from './grRunService';
import { tokenizeCitedAnswer } from '@/lib/citations';

const queueAgentRun = vi.fn();

vi.mock('@/stores/agentStore', () => ({
  useAgentStore: {
    getState: () => ({
      queueAgentRun,
    }),
  },
}));

vi.mock('@/lib/tauri', () => {
  const api = {
    createSession: vi.fn(),
    grAnalyze: vi.fn(),
    grSyncProjectDocuments: vi.fn().mockResolvedValue({
      discovered: 0,
      indexed: 0,
      unchanged: 0,
      failed: 0,
      errors: [],
    }),
    projectMemoryRecentTasks: vi.fn(),
    contextLedgerRecentForProject: vi.fn(),
    contextLedgerRecentForSession: vi.fn(),
    workTreeLoad: vi.fn(),
  };

  return {
    api,
    tauriListen: vi.fn(async () => () => {}),
  };
});

function awaitCompletion(
  finalOutput: string,
  assertions?: (sessionId: string) => void,
  citations: ConversationCitation[] = []
): AwaitGrCompletion {
  return async (sessionId, startAgentRun) => {
    await startAgentRun();
    assertions?.(sessionId);
    return { content: finalOutput, citations };
  };
}

const { api } = await import('@/lib/tauri');
const { useNavigationStore } = await import('@/stores/navigationStore');
const { useProjectStore } = await import('@/stores/projectStore');
const { useSessionStore } = await import('@/stores/sessionStore');
const { useSettingsStore } = await import('@/stores/settingsStore');
const { runGrAnalysis } = await import('./grRunService');

const project: Project = {
  id: 'project-1',
  name: 'Alpha',
  workingDirectory: '/tmp/alpha',
  additionalDirectories: [],
  gitRemoteUrl: null,
  pinned: false,
  sortOrder: 0,
  collapsed: false,
  permissionLevel: 'default',
  projectType: 'gr',
  createdAt: '2026-01-01T00:00:00.000Z',
  lastActivityAt: '2026-01-01T00:00:00.000Z',
};

const baseSession: Session = {
  id: 'gr-session',
  name: 'Alpha research',
  sessionType: 'chat',
  surface: 'workroom',
  workingDirectory: '/tmp/alpha',
  provider: {
    type: 'anthropic',
    model: 'claude-sonnet-4-5-20250929',
    apiKeyId: 'anthropic',
  },
  status: 'idle',
  starred: false,
  projectId: project.id,
  sortOrder: 0,
  pinned: false,
  createdAt: '2026-01-01T00:00:00.000Z',
  lastActivityAt: '2026-01-01T00:00:00.000Z',
};

function buildAnalysis(overrides: Partial<GrAnalysis> = {}): GrAnalysis {
  return {
    query: 'What changed?',
    mode: 'ask',
    answer: 'Fallback answer',
    citations: [],
    claims: [],
    contradictions: [],
    unsupported: false,
    ...overrides,
  };
}

function buildCitation(id: string): ConversationCitation {
  return {
    id,
    sourceId: 'source-1',
    sourceTitle: 'Policy memo',
    location: 'Page 2',
    excerpt: 'Local deployment is allowed.',
    supportStrength: 'strong',
    anchorKind: 'page',
    anchorLabel: 'Page 2',
    pageNumber: 2,
  };
}

function buildWorkTreeView(): WorkTreeView {
  return {
    surface: 'workroom',
    projectId: project.id,
    sessionId: baseSession.id,
    activeNodeId: 'node-1',
    nodes: [
      {
        id: 'node-1',
        rootId: 'node-1',
        parentId: null,
        projectId: project.id,
        sessionId: baseSession.id,
        surface: 'workroom',
        kind: 'memo',
        title: 'Open questions',
        summary: 'Track unresolved policy gaps.',
        body: '',
        label: null,
        status: 'open',
        sequence: 1,
        externalId: null,
        metadata: {},
        createdAt: 1,
        updatedAt: 1,
        annotations: [],
        children: [],
      },
    ],
  };
}

function buildEmptyWorkTreeView(): WorkTreeView {
  return {
    surface: 'workroom',
    projectId: project.id,
    sessionId: baseSession.id,
    activeNodeId: null,
    nodes: [],
  };
}

function buildLedgerEvent(id: string, summary: string): ContextLedgerEvent {
  return {
    id,
    sessionId: baseSession.id,
    projectId: project.id,
    surface: 'workroom',
    eventType: 'run_completed',
    summary,
    payload: {},
    createdAt: 1,
  };
}

describe('grRunService', () => {
  beforeEach(() => {
    vi.clearAllMocks();

    useProjectStore.setState({ projects: [project], loading: false, error: null });
    useSessionStore.setState({ sessions: [], loading: false, error: null });
    useNavigationStore.setState({
      initialized: true,
      activeTab: 'workroom',
      activeSessionId: { workroom: null, workbench: null },
      activeProjectId: { workroom: null, workbench: null },
      sidebarCollapsed: false,
      showSettings: false,
      settingsTab: null,
      unreadSessions: new Set(),
    });
    useSettingsStore.setState((state) => ({
      ...state,
      settings: {
        ...(state.settings ?? {}),
        defaultProvider: {
          providerType: 'anthropic',
          model: 'claude-sonnet-4-5-20250929',
        },
        agent: {
          ...(state.settings?.agent ?? {}),
        },
      } as never,
    }));

    vi.mocked(api.projectMemoryRecentTasks).mockResolvedValue([]);
    vi.mocked(api.grSyncProjectDocuments).mockResolvedValue({
      discovered: 0,
      indexed: 0,
      unchanged: 0,
      failed: 0,
      errors: [],
    });
    vi.mocked(api.contextLedgerRecentForProject).mockResolvedValue([]);
    vi.mocked(api.contextLedgerRecentForSession).mockResolvedValue([]);
    vi.mocked(api.workTreeLoad).mockResolvedValue(buildEmptyWorkTreeView());
  });

  it('marks unsupported GR runs when the sources do not cover the question', async () => {
    vi.mocked(api.createSession).mockResolvedValue(baseSession);
    vi.mocked(api.projectMemoryRecentTasks).mockResolvedValue([
      {
        surface: 'workroom',
        request: 'Summarize the pricing terms',
        summary: 'Need only source-grounded details.',
        at: 1_700_000_000,
      },
    ]);
    vi.mocked(api.contextLedgerRecentForProject).mockResolvedValue([
      buildLedgerEvent('evt-1', 'Completed a prior grounded summary.'),
    ]);
    vi.mocked(api.workTreeLoad).mockResolvedValue(buildWorkTreeView());
    vi.mocked(api.grAnalyze).mockResolvedValue(
      buildAnalysis({ query: 'What is the ARR?', mode: 'ask' })
    );
    queueAgentRun.mockImplementation(async (_sessionId: string, prompt: string, config: unknown) => {
      expect(prompt).toContain('Background project context:');
      expect(prompt).toContain('[Recent project tasks]');
      expect(prompt).toContain('[Context ledger]');
      expect(prompt).toContain('[Work tree]');
      expect(config).toMatchObject({ profile: 'grounded_research', projectId: project.id });
    });

    const analysis = await runGrAnalysis({
      projectId: project.id,
      query: 'What is the ARR?',
      mode: 'ask',
    }, {
      awaitCompletion: awaitCompletion('The sources do not cover this question.'),
    });

    expect(analysis.unsupported).toBe(true);
    expect(analysis.answer).toBe('The sources do not cover this question.');
    expect(api.createSession).toHaveBeenCalledWith(
      'Alpha research',
      'chat',
      '/tmp/alpha',
      {
        type: 'anthropic',
        model: 'claude-sonnet-4-5-20250929',
        apiKeyId: 'anthropic',
        baseUrl: undefined,
      },
      'workroom',
      project.id
    );
    expect(useNavigationStore.getState().activeSessionId.workroom).toBe(baseSession.id);
  });

  it('preserves grounded citations as clickable answer tokens', async () => {
    const citation = buildCitation('kc-source-1');
    useSessionStore.setState({ sessions: [baseSession], loading: false, error: null });
    queueAgentRun.mockResolvedValue(undefined);

    const analysis = await runGrAnalysis({
      projectId: project.id,
      query: 'Can teams run this locally?',
      mode: 'analyze',
    }, {
      awaitCompletion: awaitCompletion(
        'Teams can run this locally when they manage it themselves. [1]',
        (sessionId) => expect(sessionId).toBe(baseSession.id),
        [citation]
      ),
    });
    const citationTokens = tokenizeCitedAnswer(
      analysis.answer,
      analysis.citations.map((item) => item.id)
    );

    expect(analysis.unsupported).toBe(false);
    expect(citationTokens).toEqual(
      expect.arrayContaining([
        expect.objectContaining({
          kind: 'citation',
          citationId: 'kc-source-1',
          clickable: true,
          label: '1',
        }),
      ])
    );
    expect(api.createSession).not.toHaveBeenCalled();
    // The analysis is built from the run itself — no one-shot re-retrieval.
    expect(api.grAnalyze).not.toHaveBeenCalled();
  });

  it('uses the Grounded Research answer model when one is configured', async () => {
    const grSession: Session = {
      ...baseSession,
      provider: {
        type: 'google',
        model: 'gemini-2.5-flash',
        apiKeyId: 'google',
      },
    };
    vi.mocked(api.createSession).mockResolvedValue(grSession);
    useSettingsStore.setState((state) => ({
      ...state,
      settings: {
        ...(state.settings ?? {}),
        defaultProvider: {
          providerType: 'anthropic',
          model: 'claude-sonnet-4-5-20250929',
        },
        groundedResearch: {
          autoImportPromptUrls: true,
          defaultProvider: {
            providerType: 'google',
            model: 'gemini-2.5-flash',
          },
        },
      } as never,
    }));
    queueAgentRun.mockImplementation(async (_sessionId: string, _prompt: string, config: unknown) => {
      expect(config).toMatchObject({
        providerType: 'google',
        model: 'gemini-2.5-flash',
        profile: 'grounded_research',
      });
      // The backend reads the run's key; the webview never sends one.
      expect(config).not.toHaveProperty('apiKey');
    });

    await runGrAnalysis({
      projectId: project.id,
      query: 'Which model answers this?',
      mode: 'ask',
    }, {
      awaitCompletion: awaitCompletion('Grounded answer.'),
    });

    expect(api.createSession).toHaveBeenCalledWith(
      'Alpha research',
      'chat',
      '/tmp/alpha',
      {
        type: 'google',
        model: 'gemini-2.5-flash',
        apiKeyId: 'google',
        baseUrl: undefined,
      },
      'workroom',
      project.id
    );
  });

  it('dispatches the submitted thread and provider when the active selection has since changed', async () => {
    const otherSession = { ...baseSession, id: 'another-task' };
    useSessionStore.setState({ sessions: [baseSession, otherSession] });
    useNavigationStore.getState().setActiveSession('workroom', otherSession.id);
    const provider = { providerType: 'ollama', model: 'gemma4:e2b', baseUrl: 'http://localhost:11434' };
    queueAgentRun.mockResolvedValue(undefined);
    await runGrAnalysis({
      projectId: project.id, query: 'Summarize the sources.', mode: 'ask',
      submittedRun: { project, session: baseSession, provider },
    }, { awaitCompletion: awaitCompletion('A grounded answer.') });
    expect(queueAgentRun).toHaveBeenCalledWith(
      baseSession.id, expect.any(String), expect.objectContaining(provider)
    );
    expect(useNavigationStore.getState().activeSessionId.workroom).toBe(otherSession.id);
  });

  it('maps a full-access project to auto mode, like Workroom and Workbench', async () => {
    // GR rides the same permissionModeForRun helper: the auto position is
    // the typed 'auto' mode (scope guard live), never legacy bypass.
    useProjectStore.setState({
      projects: [{ ...project, permissionLevel: 'full_access' }],
      loading: false,
      error: null,
    });
    vi.mocked(api.createSession).mockResolvedValue(baseSession);
    let seenMode: unknown = 'unset';
    queueAgentRun.mockImplementation(async (_sessionId: string, _prompt: string, config: unknown) => {
      seenMode = (config as { permissionMode?: string }).permissionMode;
    });

    await runGrAnalysis({
      projectId: project.id,
      query: 'Audit the sources.',
      mode: 'ask',
    }, {
      awaitCompletion: awaitCompletion('Grounded answer.'),
    });

    expect(seenMode).toBe('auto');
  });

  it('uses indexed analysis when the agent only reports source import progress', async () => {
    const citation = buildCitation('kc-source-2');
    // A local run in a project whose app default is Anthropic.
    const localSession: Session = {
      ...baseSession,
      providerPinned: true,
      provider: { type: 'ollama', model: 'gemma4:e4b', apiKeyId: 'ollama' },
    };
    useSessionStore.setState({ sessions: [localSession], loading: false, error: null });
    vi.mocked(api.grAnalyze).mockResolvedValue(
      buildAnalysis({
        query: 'What else should I know?',
        mode: 'ask',
        answer: 'Indexed answer from current sources. [1]',
        citations: [citation],
      })
    );
    const snapshot = { ...buildEmptyWorkTreeView(), activeNodeId: 'origin-branch' };
    vi.mocked(api.workTreeLoad).mockResolvedValueOnce(snapshot);
    let runConfig: AgentConfig | undefined;
    queueAgentRun.mockImplementation(async (_sessionId: string, _prompt: string, config: AgentConfig) => {
      runConfig = config;
      snapshot.activeNodeId = 'different-branch';
    });

    const analysis = await runGrAnalysis({
      projectId: project.id,
      query: 'What else should I know?',
      mode: 'ask',
    }, {
      awaitCompletion: awaitCompletion(
        'The new sources are being added to the GR book. Please allow a moment for them to process, and I will then retrieve the information you requested.'
      ),
    });

    expect(outputSuggestsPendingImport('The new sources are being added to the GR book. Please allow a moment.')).toBe(true);
    expect(analysis.answer).toBe('Indexed answer from current sources. [1]');
    expect(analysis.citations).toHaveLength(1);
    // The rescue answers on the run's own provider (POL-03), not the app default.
    expect(runConfig).toMatchObject({ providerType: 'ollama', model: 'gemma4:e4b' });
    expect(api.grAnalyze).toHaveBeenCalledWith({
      originNodeId: 'origin-branch',
      sessionId: localSession.id,
      projectId: project.id,
      query: 'What else should I know?',
      mode: 'ask',
      provider: { providerType: 'ollama', model: 'gemma4:e4b', baseUrl: undefined },
    });
  });

  it('surfaces a refused rescue instead of completing with a pending-status answer', async () => {
    useSessionStore.setState({ sessions: [baseSession], loading: false, error: null });
    vi.mocked(api.grAnalyze).mockRejectedValue(new Error('Spending allowance exhausted'));
    await expect(runGrAnalysis({ projectId: project.id, query: 'Synthetic query', mode: 'ask' }, {
      awaitCompletion: awaitCompletion('The sources are being added to the GR book. Please allow a moment.'),
    })).rejects.toThrow('Spending allowance exhausted');
  });

  it('renders numbered citations as clickable answer tokens', () => {
    const tokens = tokenizeCitedAnswer(
      'Second source first [2]. Then first source [1].',
      ['kc_actual_source_1', 'kc_actual_source_2']
    ).filter((token) => token.kind === 'citation');

    expect(tokens).toEqual([
      expect.objectContaining({
        citationId: 'kc_actual_source_2',
        clickable: true,
        label: '2',
      }),
      expect.objectContaining({
        citationId: 'kc_actual_source_1',
        clickable: true,
        label: '1',
      }),
    ]);
  });

  it('renders generated citation ids as numbered chips when the ordinal is unambiguous', () => {
    const tokens = tokenizeCitedAnswer(
      'Use the source. [kc_ks_generated-different-prefix_4]',
      ['kc_ks_canonical-source_3', 'kc_ks_canonical-source_4']
    );

    expect(tokens).toEqual(
      expect.arrayContaining([
        expect.objectContaining({
          kind: 'citation',
          citationId: 'kc_ks_canonical-source_4',
          clickable: true,
          label: '1',
        }),
      ])
    );
  });

  it('renders multiple generated citation ids from one bracket as separate chips', () => {
    const tokens = tokenizeCitedAnswer(
      'Northside Club offers camps [kc_ks_2e4d3e06-7083-48ec-a339-a5812a4a0a8b_2, kc_ks_2e4d3e06-7083-48ec-a339-a5812a4a0a8b_4].',
      [
        'kc_ks_source_1',
        'kc_ks_source_2',
        'kc_ks_source_3',
        'kc_ks_source_4',
      ]
    ).filter((token) => token.kind === 'citation');

    expect(tokens).toEqual([
      expect.objectContaining({
        citationId: 'kc_ks_source_2',
        clickable: true,
        label: '1',
      }),
      expect.objectContaining({
        citationId: 'kc_ks_source_4',
        clickable: true,
        label: '2',
      }),
    ]);
  });

  it('numbers citation chips by answer order instead of citation array order', () => {
    const tokens = tokenizeCitedAnswer(
      'Third source first. [kc_actual_source_3]\nThen first source. [kc_actual_source_1]',
      ['kc_actual_source_1', 'kc_actual_source_2', 'kc_actual_source_3']
    ).filter((token) => token.kind === 'citation');

    expect(tokens).toEqual([
      expect.objectContaining({
        citationId: 'kc_actual_source_3',
        clickable: true,
        label: '1',
      }),
      expect.objectContaining({
        citationId: 'kc_actual_source_1',
        clickable: true,
        label: '2',
      }),
    ]);
  });

  it('falls back to answer order for citation-like ids that do not match returned citation ids', () => {
    const tokens = tokenizeCitedAnswer(
      'First claim. [kc_provider_generated_20]\nSecond claim. [kc_provider_generated_21]',
      ['kc_actual_source_1', 'kc_actual_source_2']
    ).filter((token) => token.kind === 'citation');

    expect(tokens).toEqual([
      expect.objectContaining({
        citationId: 'kc_actual_source_1',
        clickable: true,
        label: '1',
      }),
      expect.objectContaining({
        citationId: 'kc_actual_source_2',
        clickable: true,
        label: '2',
      }),
    ]);
  });

  it('hides raw citation ids when the answer has more citation-like ids than returned citations', () => {
    const tokens = tokenizeCitedAnswer(
      'Known claim. [kc_provider_generated_20]\nExtra claim. [kc_provider_generated_99]',
      ['kc_actual_source_1']
    );

    // The resolvable id chips; the surplus id has no citation record, so it
    // renders neither a chip nor its raw text.
    expect(tokens.filter((token) => token.kind === 'citation')).toEqual([
      expect.objectContaining({
        citationId: 'kc_actual_source_1',
        clickable: true,
        label: '1',
      }),
    ]);
    expect(tokens.map((token) => token.value).join('')).not.toContain('kc_provider_generated_99');
  });

  it('hides raw citation ids even when source metadata is unavailable', () => {
    const tokens = tokenizeCitedAnswer(
      'Plain grounded-looking answer. [kc_ks_2e4d3e06-7083-48ec-a339-a5812a4a0a8b_1]',
      []
    );

    // No citation records at all: no chips, and the raw id stays hidden.
    expect(tokens.filter((token) => token.kind === 'citation')).toEqual([]);
    expect(tokens.map((token) => token.value).join('')).not.toContain('kc_ks_2e4d3e06');
  });
});

describe('buildGrPrompt', () => {
  it('keeps Deep Research grounded to retrieved GR book evidence', () => {
    const prompt = buildGrPrompt('Compare the official CPI evidence', 'deep_research');

    expect(prompt).toContain('Deep Research');
    expect(prompt).toContain('search');
    expect(prompt).toContain('Cite every substantive claim');
    expect(prompt).toContain('missing evidence');
  });
});
