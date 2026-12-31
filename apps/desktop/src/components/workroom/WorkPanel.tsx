import type { DerivedGoal, RouteDecision, WorkPlan } from '@/lib/ipc/planning';
import type { ConversationCitation } from '@/lib/ipc/research';
import { memo, useCallback, useEffect, useMemo, useRef, useState } from 'react';
import {
  hasLiveWorkroomLane,
  useSurfaceSessionStore,
  workroomComposerDraftKey,
  workroomTurnKey,
  type WorkroomTurn,
  type ResolvedAnchor,
} from '@/stores/surfaceSessionStore';
import { useWorkroomRuntimeStore } from '@/stores/workroomRuntimeStore';
import { liveRuntimeIdForThread } from '@/lib/services/threadRuntime';
import { useNavigationStore } from '@/stores/navigationStore';
import { useSessionStore } from '@/stores/sessionStore';
import { WorkroomInput } from './WorkroomInput';
import { RunningPrograms } from './RunningPrograms';
import { PromptGallery } from './PromptGallery';
import { api } from '@/lib/tauri';
import { artifactToOutputKind } from '@/components/output/outputTabRegistry';
import {
  outputProjectKey,
  outputTabId,
  useOutputTabsStore,
  type OutputTabInput,
} from '@/stores/outputTabsStore';
import { showError } from '@/lib/toast';
import { buildPlanExecutionPrompt } from '@/lib/visualPlan';
import { useAgentStore } from '@/stores/agentStore';
import { useGrStore } from '@/stores/grStore';
import {
  listOutputs,
  loadOlderTranscriptTurns,
  loadTranscriptForSession,
  loadTranscriptWindow,
  watchThreadProjection,
  type ConversationOutput,
} from '@/lib/services/conversationService';
import { restoreWorkroomThreadMode } from '@/lib/services/workroomSubmitService';
import {
  openAnchorInWorkbench,
  openCitationInWorkbench,
  citationWorkbenchTarget,
} from '@/lib/services/artifactHandoffService';
import { fileBasename, openFile, resolveProjectFilePath } from '@/lib/fileOpen';
import { normalizeExtendedPath, workbenchModeForPath } from '@/lib/workbench';
import { ArtifactChat } from '@/components/chat/ArtifactChat';
import { WorkroomThreadPicker } from './WorkroomThreadPicker';
import { MessageSquare } from 'lucide-react';
import { docxDraftTab, docxDraftNeedsRecovery } from '@/lib/workroom/docxDraftOutput';
import { isDeliverableDocumentOutputPath, isFullTextDocument } from '@/lib/workroom/outputClassification';
import { outputSuggestsPendingImport } from '@/lib/grAnswerGuards';
import { citationOutputTabForCitation } from '@/lib/citationPresentation';
import {
  ConversationTranscript,
  StreamingAnswerPreview,
  TurnView,
  useMessageEdit,
} from '@/components/conversation';

const STALE_RUNNING_TURN_MS = 5_000;
const WorkroomTurnView = memo(TurnView);

function isRecord(value: unknown): value is Record<string, unknown> {
  return Boolean(value) && typeof value === 'object' && !Array.isArray(value);
}

function stringField(value: Record<string, unknown>, key: string): string | null {
  const field = value[key];
  return typeof field === 'string' && field.trim() ? field : null;
}

function stableOutputKey(outputId: string, prefix: string): string {
  const expected = `${prefix}:`;
  return outputId.startsWith(expected) ? outputId.slice(expected.length) : outputId;
}

function conversationOutputToTab(
  output: ConversationOutput,
  projectId: string | null,
): OutputTabInput | null {
  const content = isRecord(output.content) ? output.content : {};
  const base = {
    surfaceId: 'workroom' as const,
    projectId,
    title: output.title,
  };

  if (output.kind === 'grounded_answer') return null;
  if ((output.kind === 'docx_draft' || output.kind === 'pptx_draft')) return docxDraftTab(output, projectId);

  if (output.kind === 'workbook') {
    const modelId = stringField(content, 'modelId');
    if (!modelId) return null;
    const appliedBatches = content.appliedBatches;
    return {
      ...base,
      id: outputTabId('workbook', stableOutputKey(output.id, 'workbook')),
      kind: 'workbook',
      recoveryOutput: output,
      title: output.title || 'Workbook',
      modelId,
      boundPath: stringField(content, 'boundPath') ?? output.path ?? null,
      appliedBatches: typeof appliedBatches === 'number' ? appliedBatches : 0,
    };
  }

  // Plans belong to their transcript, never the project's shared output tabs.
  if (output.kind === 'plan' && content.outputTabKind === 'visual_plan') return null;

  if (
    output.kind === 'plan' &&
    isRecord(content.plan) &&
    isRecord(content.goal) &&
    isRecord(content.decision)
  ) {
    const planKey = stableOutputKey(output.id, 'plan');
    return {
      ...base,
      id: outputTabId('plan', planKey),
      kind: 'plan',
      title: output.title || 'Plan',
      plan: content.plan as unknown as WorkPlan,
      goal: content.goal as unknown as DerivedGoal,
      decision: content.decision as unknown as RouteDecision,
      prologue: stringField(content, 'prologue') ?? '',
      reviewerNotes: stringField(content, 'reviewerNotes'),
    };
  }

  if (output.kind === 'document') {
    const rawContent = output.content as unknown;
    const body =
      typeof rawContent === 'string'
        ? rawContent
        : stringField(content, 'content') ??
          stringField(content, 'body') ??
          stringField(content, 'markdown') ??
          '';
    if (!body.trim()) return null;
    const metadata = isRecord(content.metadata) ? content.metadata : {};
    const path = stringField(metadata, 'path') ?? stringField(content, 'path') ?? output.path;
    // Ledger restoration and live refresh share this boundary. Historical
    // source/config outputs stay in run evidence and diffs instead of
    // returning as document tabs; pathless authored documents remain valid.
    if (!isDeliverableDocumentOutputPath(path)) return null;
    const title = output.title || (path ? fileBasename(path) : 'Document');
    return {
      ...base,
      id: outputTabId('document', stableOutputKey(output.id, 'document')),
      kind: 'document',
      title,
      artifact: {
        kind: 'document',
        title,
        target: path ?? undefined,
        body,
      },
    };
  }

  return null;
}

export function WorkPanel({ floating = false }: { floating?: boolean }) {
  const [minimized, setMinimized] = useState(false);
  useEffect(() => { if (!floating) setMinimized(false); }, [floating]);
  const turns = useSurfaceSessionStore((s) => s.turns);
  const hydrateThreadTurns = useSurfaceSessionStore((s) => s.hydrateThreadTurns);
  const prependThreadTurns = useSurfaceSessionStore((s) => s.prependThreadTurns);
  const setThreadHistory = useSurfaceSessionStore((s) => s.setThreadHistory);
  const runMode = useSurfaceSessionStore((s) => s.runMode);
  const setRunMode = useSurfaceSessionStore((s) => s.setRunMode);
  const prefillPrompt = useSurfaceSessionStore((s) => s.prefillPrompt);
  const setComposerDraft = useSurfaceSessionStore((s) => s.setComposerDraft);
  const setAttachments = useSurfaceSessionStore((s) => s.setAttachments);
  const activeProjectId = useNavigationStore((s) => s.activeProjectId.workroom);
  const activeSessionId = useNavigationStore((s) => s.activeSessionId.workroom);
  const threadHistory = useSurfaceSessionStore((s) => s.threadHistory);
  const previewSessionId = useAgentStore((s) =>
    liveRuntimeIdForThread(activeSessionId, s.sessions) ?? activeSessionId
  );
  const grSnapshot = useGrStore((state) =>
    activeProjectId ? state.snapshots[activeProjectId] : undefined
  );
  const activeSession = useSessionStore((s) =>
    activeSessionId ? s.sessions.find((session) => session.id === activeSessionId) : undefined
  );
  const openOutputTab = useOutputTabsStore((state) => state.openTab);
  const [draftRecovery, setDraftRecovery] = useState<{ threadId: string; outputs: ConversationOutput[] } | null>(null);
  const handledTurnOutputs = useRef<Set<string>>(new Set());
  const hydratedHistoryKeys = useRef<Set<string>>(new Set());
  const seenThreadOutputIds = useRef<Map<string, Set<string>>>(new Map());

  const openFileInOutput = useCallback(async (path: string, modelId?: string | null) => {
    if (workbenchModeForPath(path) && !path.startsWith('~/')) {
      const file = resolveProjectFilePath(normalizeExtendedPath(path), activeProjectId);
      openOutputTab(outputProjectKey('workroom', activeProjectId), {
        id: outputTabId('file', file),
        surfaceId: 'workroom',
        projectId: activeProjectId,
        kind: 'file',
        path: file,
        title: fileBasename(file),
        modelId: modelId ?? null,
        threadId: activeSessionId,
      });
      return;
    }
    await openFile(path, {
      projectId: activeProjectId,
      openTextPreview: async (textPath) => {
        // Persist the file reference only. A full document can exceed localStorage.
        if (isFullTextDocument(textPath)) {
          openOutputTab(outputProjectKey('workroom', activeProjectId), {
            id: outputTabId('document', `file:${resolveProjectFilePath(textPath, activeProjectId)}`),
            surfaceId: 'workroom',
            projectId: activeProjectId,
            sessionId: activeSessionId,
            kind: 'text_file',
            path: textPath,
            title: fileBasename(textPath),
          });
          return;
        }
        try {
          const file = await api.workroomReadTextFile(textPath, activeProjectId ?? null, activeSessionId ?? null);
          const title = fileBasename(file.path);
          openOutputTab(outputProjectKey('workroom', activeProjectId), {
            id: outputTabId('document', `file:${file.path}`),
            surfaceId: 'workroom',
            projectId: activeProjectId ?? null,
            kind: 'document',
            title,
            artifact: {
              kind: 'document',
              title,
              target: file.path,
              body: file.truncated ? `${file.content}\n\n_Preview truncated._` : file.content,
            },
          }, { openPanel: true });
        } catch (error) {
          showError(error instanceof Error ? error : new Error(String(error)), `Could not open ${textPath}`, {
            force: true,
          });
        }
      },
    });
  }, [activeProjectId, activeSessionId, openOutputTab]);

  const openResolvedAnchor = useCallback(async (anchor: ResolvedAnchor) => {
    // Never a silent no-op (Windows round 3 finding #10b): an anchor the
    // handoff cannot open — missing source path, workbook gone — must say
    // so instead of eating the click.
    try {
      const opened = await openAnchorInWorkbench({
        anchor,
        projectId: activeProjectId ?? null,
      });
      if (!opened) {
        showError(
          new Error(
            `The anchor ${anchor.reference} has no openable source workbook ` +
              `(the file may have moved since the run).`
          ),
          'Could not open cell reference',
          { force: true }
        );
      }
    } catch (error) {
      showError(
        error instanceof Error ? error : new Error(String(error)),
        `Could not open ${anchor.reference} in Workbench`,
        { force: true }
      );
    }
  }, [activeProjectId]);

  const openCitationInOutput = useCallback(async (
    citation: ConversationCitation,
    claim?: string | null
  ) => {
    try {
      const workbenchTarget = citationWorkbenchTarget(citation);
      const opensInWorkbench = workbenchTarget?.mode === 'spreadsheet'
        || (workbenchTarget?.mode === 'word' && Boolean(workbenchTarget.artifactAnchor));
      if (opensInWorkbench && await openCitationInWorkbench({
        citation,
        projectId: activeProjectId ?? null,
      })) {
        return;
      }
      const projectKey = outputProjectKey('workroom', activeProjectId);
      const tab = await citationOutputTabForCitation({
        citation,
        projectId: activeProjectId,
        snapshot: grSnapshot,
        claim,
      });
      openOutputTab(projectKey, tab, { openPanel: true });
    } catch (error) {
      showError(error instanceof Error ? error : new Error(String(error)), 'Could not open cited source');
    }
  }, [activeProjectId, grSnapshot, openOutputTab]);

  const approvePlanTurn = useCallback((turn: WorkroomTurn) => {
    // Recheck at click time: a stale callback must never submit into another task.
    const state = useSurfaceSessionStore.getState();
    const sessionId = useNavigationStore.getState().activeSessionId.workroom;
    const projectId = useNavigationStore.getState().activeProjectId.workroom;
    const threadKey = workroomTurnKey(projectId, sessionId);
    if (turn.threadKey !== threadKey || turn.result?.kind !== 'visual_plan') return;
    if (useWorkroomRuntimeStore.getState().pendingEdits[threadKey]) return;
    const latest = state.turns.filter((entry) =>
      entry.threadKey === threadKey && (entry.role === 'agent' || entry.role === 'user')
    ).at(-1);
    if (latest?.id !== turn.id) return;
    if (useWorkroomRuntimeStore.getState().activeLanes.some((lane) =>
      lane.threadKey === threadKey || lane.sessionId === sessionId
    )) return;
    setRunMode(threadKey, state.threadExecutionModes[threadKey] ?? 'work');
    prefillPrompt(buildPlanExecutionPrompt({ mdx: turn.result.mdx }), {
      autoSend: true, displayLabel: 'Implement approved plan',
    });
  }, [prefillPrompt, setRunMode]);

  useEffect(() => {
    for (const turn of turns) {
      const result = turn.result;
      if (!result || handledTurnOutputs.current.has(turn.id)) continue;

      if (result.kind === 'artifact') {
        const outputKind = artifactToOutputKind(result.artifact);
        handledTurnOutputs.current.add(turn.id);
        openOutputTab(outputProjectKey('workroom', result.projectId ?? activeProjectId), {
          id: outputTabId(outputKind, turn.id),
          surfaceId: 'workroom',
          projectId: result.projectId ?? activeProjectId ?? null,
          kind: outputKind,
          title: result.artifact.title,
          artifact: result.artifact,
        });
      }

      // artifact_versions results render as FileChip rows in the
      // transcript (WorkroomResultCard) — no output tab. The old per-turn
      // tab id minted a new 'Artifact checkpoints' tab every run.
      if (result.kind === 'artifact_versions') {
        handledTurnOutputs.current.add(turn.id);
      }

      if (result.kind === 'visual_plan') handledTurnOutputs.current.add(turn.id);

      if (result.kind === 'gr') {
        handledTurnOutputs.current.add(turn.id);
      }
    }
  }, [activeProjectId, openOutputTab, turns]);

  const activeSessionBelongsToProject =
    activeSession?.surface === 'workroom' &&
    activeSession.sessionType === 'chat' &&
    (activeSession.projectId ?? null) === (activeProjectId ?? null);
  const activeThreadKey =
    activeSessionBelongsToProject && activeSession
      ? workroomTurnKey(activeProjectId, activeSession.id)
      : 'scratch';
  const activeTurns = useMemo(
    () => turns.filter((turn) => turn.threadKey === activeThreadKey),
    [turns, activeThreadKey]
  );
  const continueInWork = useCallback(() => {
    setRunMode(activeThreadKey, 'work');
    prefillPrompt('Build the artifact from the grounded research above: ');
  }, [activeThreadKey, prefillPrompt, setRunMode]);
  const activeHistory = threadHistory[activeThreadKey];
  const liveLaneForActiveThread = useWorkroomRuntimeStore((state) =>
    hasLiveWorkroomLane(activeThreadKey, state.activeLanes)
  );

  // The transcript owns the Edit control; the composer (WorkroomInput)
  // mounts the same hook to show and cancel the edit it receives.
  const messageEdit = useMessageEdit({
    threadKey: activeThreadKey,
    turns: activeTurns,
    running: liveLaneForActiveThread,
    setComposerText: (text) =>
      setComposerDraft(workroomComposerDraftKey(activeThreadKey), text),
    setAttachments,
  });
  const hasStaleRunningTurn = activeTurns.some((turn) =>
    turn.status === 'running' && Date.now() - turn.createdAt > STALE_RUNNING_TURN_MS
  ) && !liveLaneForActiveThread;
  const empty = activeTurns.length === 0;
  const visibleTurns = useMemo(() => withoutDuplicateGroundedAnswers(activeTurns), [activeTurns]);
  const latestConversationTurn = visibleTurns.filter((turn) => turn.role === 'agent' || turn.role === 'user').at(-1);

  // The streamed answer preview lives until the authoritative agent turn
  // lands in the transcript; then the preview clears so the two never show
  // together.
  const lastVisibleTurn = visibleTurns[visibleTurns.length - 1];
  useEffect(() => {
    if (!activeSessionId || lastVisibleTurn?.role !== 'agent') return;
    useAgentStore.setState((state) => {
      const session = state.sessions[activeSessionId];
      if (!session || !session.streamingAnswer) return state;
      return {
        sessions: {
          ...state.sessions,
          [activeSessionId]: {
            ...session,
            streamingAnswer: '',
            streamingAnswerIteration: null,
          },
        },
      };
    });
  }, [activeSessionId, lastVisibleTurn]);

  useEffect(() => {
    const session = activeSessionBelongsToProject && activeSession?.sessionType === 'chat' ? activeSession : undefined;
    void restoreWorkroomThreadMode(session, activeProjectId).catch((error) => {
      console.warn('Failed to restore task mode', error);
    });
  }, [activeSession, activeSessionBelongsToProject, activeProjectId]);

  useEffect(() => {
    if (!activeSession || activeSession.sessionType !== 'chat' || !activeSessionBelongsToProject) return;
    const hydrationKey = `${activeSession.id}:${activeThreadKey}`;
    const hydratedKeys = hydratedHistoryKeys.current;
    if (hydratedKeys.has(hydrationKey) && !hasStaleRunningTurn) return;
    hydratedKeys.add(hydrationKey);
    let disposed = false;
    let completed = false;
    const modeAtStart = useSurfaceSessionStore.getState().threadRunModes[activeThreadKey] ?? 'work';
    void loadTranscriptForSession(activeSession, modeAtStart)
      .then(async ({ turns, window, unresolvedArtifactRuns }) => {
        if (disposed) return;
        for (const turn of turns) {
          if (turn.result) {
            handledTurnOutputs.current.add(turn.id);
          }
        }
        hydrateThreadTurns(activeThreadKey, turns, { keepArtifactsForRuns: unresolvedArtifactRuns });
        setThreadHistory(activeThreadKey, { ...window, loadingOlder: false });
        const projectId = activeSession.projectId ?? activeProjectId ?? null;
        const projectKey = outputProjectKey('workroom', projectId);
        const outputs = await listOutputs(activeSession.id);
        if (disposed) return;
        setDraftRecovery({ threadId: activeSession.id, outputs: outputs.filter(docxDraftNeedsRecovery) });
        seenThreadOutputIds.current.set(
          activeSession.id,
          new Set(outputs.map((output) => output.id))
        );
        for (const output of [...outputs].reverse()) {
          const tab = conversationOutputToTab(output, projectId);
          if (tab) {
            openOutputTab(projectKey, tab, { openPanel: false });
          }
        }
        completed = true;
      })
      .catch(() => {
        hydratedKeys.delete(hydrationKey);
      });
    return () => {
      disposed = true;
      if (!completed) hydratedKeys.delete(hydrationKey);
    };
  }, [
    activeProjectId,
    activeSession,
    activeSessionBelongsToProject,
    activeThreadKey,
    hasStaleRunningTurn,
    hydrateThreadTurns,
    openOutputTab,
    setRunMode,
    setThreadHistory,
  ]);

  const projectionSessionId = activeSessionBelongsToProject ? activeSession?.id : undefined;
  useEffect(() => {
    if (!projectionSessionId) return;
    let disposed = false;
    let cleanup: (() => void) | null = null;
    const hydrationKey = `${projectionSessionId}:${activeThreadKey}`;

    const refreshTranscript = () => {
      // Lane exit triggers a catch-up. Without a lane, an optimistic turn
      // can expire during the read, so only the store checks its age.
      if (liveLaneForActiveThread && useSurfaceSessionStore.getState().turns.some(
        (turn) => turn.threadKey === activeThreadKey && turn.status === 'running'
      )) return;
      void loadTranscriptWindow({ threadId: projectionSessionId, threadKey: activeThreadKey })
        .then(({ turns, window: transcriptWindow, unresolvedArtifactRuns }) => {
          if (disposed) return;
          // Replace only the refetched window; turns from older pages the
          // user scrolled in sit below windowStart and must survive.
          hydrateThreadTurns(activeThreadKey, turns, {
            preserveBefore: transcriptWindow.windowStart,
            keepArtifactsForRuns: unresolvedArtifactRuns,
          });
          hydratedHistoryKeys.current.add(hydrationKey);
          // The paging cursor tracks the oldest LOADED message, which stays
          // put as new messages slide the refetch window forward — only
          // seed it when no page has been loaded yet.
          const history = useSurfaceSessionStore.getState().threadHistory[activeThreadKey];
          if (!history || history.oldestMessageId == null) {
            setThreadHistory(activeThreadKey, { ...transcriptWindow, loadingOlder: false });
          }
        })
        .catch(() => {});
    };
    const refreshProjection = () => {
      if (disposed) return;
      refreshTranscript();
      void listOutputs(projectionSessionId)
        .then((outputs) => {
          if (disposed) return;
          setDraftRecovery({ threadId: projectionSessionId, outputs: outputs.filter(docxDraftNeedsRecovery) });
          const seen = seenThreadOutputIds.current.get(projectionSessionId) ?? new Set<string>();
          seenThreadOutputIds.current.set(
            projectionSessionId,
            new Set(outputs.map((output) => output.id))
          );
          const projectId = activeProjectId ?? null;
          const projectKey = outputProjectKey('workroom', projectId);
          // Refresh receipts on existing workbook cards without reopening a
          // dismissed panel or changing the user's active output tab.
          for (const output of outputs.filter((item) => item.kind === 'workbook')) {
            const tab = conversationOutputToTab(output, projectId);
            if (tab?.id && (useOutputTabsStore.getState().tabsByProject[projectKey] ?? []).some((item) => item.id === tab.id)) {
              useOutputTabsStore.getState().updateTab(projectKey, tab.id, tab);
            }
          }
          // Keep fresh files and salvaged workbooks available in Outputs,
          // but passive ledger updates must not reopen a dismissed panel.
          const freshDocuments = outputs.filter(
            (output) =>
              (output.kind === 'docx_draft' || output.kind === 'pptx_draft') || ((output.kind === 'document' || output.kind === 'workbook') && !seen.has(output.id))
          );
          for (const output of [...freshDocuments].reverse()) {
            const tab = conversationOutputToTab(output, projectId);
            if (tab) {
              openOutputTab(projectKey, tab, { openPanel: false });
            }
          }
        })
        .catch(() => {});
    };

    void watchThreadProjection(projectionSessionId, refreshProjection).then((unlisten) => {
      if (disposed) {
        unlisten();
        return;
      }
      cleanup = unlisten;
    });

    return () => {
      disposed = true;
      cleanup?.();
    };
  }, [
    activeProjectId,
    projectionSessionId,
    activeThreadKey,
    liveLaneForActiveThread,
    hydrateThreadTurns,
    openOutputTab,
    setThreadHistory,
  ]);

  const loadOlderHistory = useCallback(async () => {
    if (!activeSession) return;
    const history = useSurfaceSessionStore.getState().threadHistory[activeThreadKey];
    if (!history?.hasMore || history.loadingOlder || !history.oldestMessageId) return;
    setThreadHistory(activeThreadKey, { loadingOlder: true });
    try {
      const { turns: olderTurns, window } = await loadOlderTranscriptTurns({
        threadId: activeSession.id,
        threadKey: activeThreadKey,
        beforeMessageId: history.oldestMessageId,
      });
      const added = prependThreadTurns(activeThreadKey, olderTurns);
      setThreadHistory(activeThreadKey, {
        oldestMessageId: window.oldestMessageId ?? history.oldestMessageId,
        windowStart: window.windowStart ?? history.windowStart,
        // A page that adds nothing means the backend cannot make progress
        // (or a mock echoed the same page) — stop asking.
        hasMore: window.hasMore && added > 0,
        loadingOlder: false,
      });
    } catch {
      setThreadHistory(activeThreadKey, { loadingOlder: false });
    }
  }, [activeSession, activeThreadKey, prependThreadTurns, setThreadHistory]);

  const transcript = (
    <ConversationTranscript
      sessionKey={`workroom:${activeThreadKey}`}
      items={visibleTurns.map((turn) => ({
        id: turn.id,
        scrollAnchor: turn.role === 'user',
        content: (
          <WorkroomTurnView
            turn={turn}
            onOpenCitation={openCitationInOutput}
            onOpenFile={openFileInOutput}
            onOpenAnchor={openResolvedAnchor}
            onEdit={
              turn.id === messageEdit.editableTurnId
                ? () => void messageEdit.begin(turn)
                : undefined
            }
            editProminent={turn.id === messageEdit.editableTurnId && messageEdit.editProminent}
            onContinueInWork={continueInWork}
            onApprovePlan={
              runMode === 'plan' && !liveLaneForActiveThread && !messageEdit.edit && turn.id === latestConversationTurn?.id
                ? () => approvePlanTurn(turn)
                : undefined
            }
            onEditPlan={
              runMode === 'plan' && !liveLaneForActiveThread && !messageEdit.edit && turn.id === latestConversationTurn?.id
                && messageEdit.editableTurnId
                ? () => {
                  const state = useSurfaceSessionStore.getState();
                  const navigation = useNavigationStore.getState();
                  if (workroomTurnKey(navigation.activeProjectId.workroom, navigation.activeSessionId.workroom) !== turn.threadKey) return;
                  if (useWorkroomRuntimeStore.getState().activeLanes.some((lane) => lane.threadKey === turn.threadKey)) return;
                  const latest = state.turns.filter((entry) => entry.threadKey === turn.threadKey && (entry.role === 'agent' || entry.role === 'user')).at(-1);
                  if (latest?.id !== turn.id) return;
                  const request = activeTurns.find((entry) => entry.id === messageEdit.editableTurnId);
                  if (!request) return;
                  void messageEdit.begin(request).then(() => {
                    // Prefill focuses the composer; it never submits the revision.
                    const current = useNavigationStore.getState();
                    if (workroomTurnKey(current.activeProjectId.workroom, current.activeSessionId.workroom) === turn.threadKey) prefillPrompt(request.content);
                  });
                }
                : undefined
            }
          />
        ),
      }))}
      emptyContent={empty && !floating ? (
        <div className="flex flex-1 justify-center">
          <PromptGallery />
        </div>
      ) : null}
      leadingContent={activeHistory?.loadingOlder ? (
        <div
          className="py-1 text-center text-xs text-muted-foreground"
          data-testid="transcript-loading-older"
        >
          Loading earlier messages…
        </div>
      ) : null}
      trailingContent={
        <StreamingAnswerPreview
          sessionId={previewSessionId}
        />
      }
      hasEarlier={Boolean(activeHistory?.hasMore)}
      loadingEarlier={Boolean(activeHistory?.loadingOlder)}
      onLoadEarlier={loadOlderHistory}
      contentClassName={floating ? 'py-2' : 'mx-auto w-full max-w-6xl px-4 min-[1152px]:px-12 py-6'}
      testId="workroom-transcript"
    />
  );
  const composer = (
    <div className="relative z-10 shrink-0">
      {draftRecovery?.threadId === activeSessionId && draftRecovery.outputs.length > 0 && (
        <div className="mx-auto max-w-6xl px-4 py-2 text-xs text-muted-foreground" role="status">
          A document recovery copy is retained. The task may be unfinished.{' '}
          <button className="text-foreground underline underline-offset-2" onClick={() => {
            const output = draftRecovery.outputs[0];
            const projectId = activeSession?.projectId ?? activeProjectId ?? null;
            const tab = conversationOutputToTab(output, projectId);
            if (tab) openOutputTab(outputProjectKey('workroom', projectId), tab, { openPanel: true });
            else showError(new Error('The recovery record could not be read. Retained files have not been changed.'), 'Could not open recovery draft', { force: true });
          }}>Review recovery draft</button>
        </div>
      )}
      <RunningPrograms threadId={activeSessionId} />
      <WorkroomInput compact={floating} />
    </div>
  );
  if (floating) {
    return (
      <>
        <div className={minimized ? 'hidden' : 'contents'}>
          <ArtifactChat testId="workroom-chat" heading={<WorkroomThreadPicker />}
            history={transcript} onMinimize={() => setMinimized(true)}>
            {composer}
          </ArtifactChat>
        </div>
        {minimized && (
          <button type="button" aria-label="Restore conversation" title="Restore conversation"
            className="pointer-events-auto absolute bottom-4 right-4 rounded-full border border-border bg-[var(--gw-solid-base)] p-3 shadow-xl"
            onClick={() => setMinimized(false)}>
            <MessageSquare className="h-5 w-5" />
          </button>
        )}
      </>
    );
  }
  return (
    <div className="relative flex h-full min-w-0 flex-col">
      {transcript}
      {composer}
    </div>
  );
}

function withoutDuplicateGroundedAnswers(turns: WorkroomTurn[]): WorkroomTurn[] {
  const hasGrResult = turns.some((turn) => {
    if (turn.role !== 'agent') return false;
    return turn.result?.kind === 'gr' || Boolean(turn.grAnalysis);
  });

  return turns.filter((turn, index) => {
    if (turn.role !== 'agent' || turn.result || turn.grAnalysis) {
      return true;
    }

    if (outputSuggestsPendingImport(turn.content) && hasGrResult) {
      return false;
    }

    if (!/\[kc[^\]\s]+\]/i.test(turn.content)) {
      return true;
    }

    const content = normalizeGroundedAnswerForMatch(turn.content);
    return !turns.some((candidate, candidateIndex) => {
      if (candidateIndex <= index || candidate.role !== 'agent') return false;
      const analysis =
        candidate.result?.kind === 'gr'
          ? candidate.result.analysis
          : candidate.grAnalysis;
      return analysis
        ? normalizeGroundedAnswerForMatch(analysis.answer) === content
        : false;
    });
  });
}

function normalizeGroundedAnswerForMatch(value: string): string {
  return value.replace(/\s+/g, ' ').trim();
}
