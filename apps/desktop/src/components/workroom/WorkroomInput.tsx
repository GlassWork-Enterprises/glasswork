import type { Project, Session } from '@/lib/ipc/core';
import { useCallback, useEffect, useRef, useState, type ComponentType } from 'react';
import { CalendarClock,
  AlertTriangle,
  Check,
  ChevronDown,
} from 'lucide-react';
import {
  AttachmentTray,
  ConversationComposer,
  PopoverSwitchItem,
  ThreadComposerControls,
  WorkToolsMenu,
  useConversationComposerFocus,
  useImageAttachmentInput,
  useThreadComposer,
  type ComposerSubmitOptions,
} from '@/components/conversation';
import {
  DropdownMenu,
  DropdownMenuContent,
  DropdownMenuItem,
  DropdownMenuTrigger,
} from '@/components/ui/dropdown-menu';
import {
  Tooltip,
  TooltipContent,
  TooltipProvider,
  TooltipTrigger,
} from '@/components/ui/tooltip';
import {
  useSurfaceSessionStore,
  workroomComposerDraftKey,
  workroomTurnKey,
} from '@/stores/surfaceSessionStore';
import type { WorkroomRunMode } from '@/stores/surfaceSessionStore';
import { useWorkroomRuntimeStore } from '@/stores/workroomRuntimeStore';
import { RoutinesDialog } from '@/components/workroom/RoutinesDialog';
import { useNavigationStore } from '@/stores/navigationStore';
import { useProjectStore } from '@/stores/projectStore';
import { useSettingsStore } from '@/stores/settingsStore';
import { researchFollowsAppModel, useSessionStore, workroomThreadProvider } from '@/stores/sessionStore';
import { useAgentStore } from '@/stores/agentStore';
import { useGrStore } from '@/stores/grStore';
import { managedProviderRuns } from '@/lib/modelReadiness';
import { api, MANAGED_PROVIDER_IDS } from '@/lib/tauri';
import { modelLacksVision, pathAttachment } from '@/lib/workroom/attachments';
import { showError } from '@/lib/toast';
import { ensureDefaultResearchWorkspace } from '@/lib/researchWorkspace';
import { ensureWorkroomToolsLoaded, type WorkroomRunProvider } from '@/lib/services/workroomRunService';
import { launchForRunMode } from '@/lib/workroom/runModes';
import {
  persistWorkroomThreadMode,
  submitWorkroomTask,
} from '@/lib/services/workroomSubmitService';
import { cn } from '@/lib/utils';
import { AgentRunWarnings } from '@/components/dev/AgentRunWarnings';
import { EffortPicker } from '@/components/agent/EffortPicker';
import { ModelPicker } from '@/components/agent/ModelPicker';
import { ContextUsageBar } from '@/components/agent/ContextUsageBar';
import { PRODUCT_AVAILABILITY } from '@/lib/productAvailability';
import { VoiceInputButton, useVoiceComposer } from '@/features/voice';
import { AgentApprovalPrompt } from '@/components/agent/AgentApprovalPrompt';
import { useWorkroomTerminal } from './useWorkroomTerminal';
import { DEFAULT_GR_EMBEDDING_MODEL } from '@/lib/grEmbedders';

const WORKROOM_CONTROL_IDS = ['mode', 'more'] as const;
type WorkroomControlId = (typeof WORKROOM_CONTROL_IDS)[number];

export function WorkroomInput({ compact = false }: { compact?: boolean }) {
  const [controlNavActive, setControlNavActive] = useState(false);
  const [controlNavIndex, setControlNavIndex] = useState(0);
  const [routinesOpen, setRoutinesOpen] = useState(false);
  const [researchWorkspaceCreating, setResearchWorkspaceCreating] = useState(false);
  const [modelCannotViewImages, setModelCannotViewImages] = useState(false);
  const textareaRef = useRef<HTMLTextAreaElement>(null);
  // Click-scoped metadata: never infer a handoff from prompt wording.
  const handoffRef = useRef<{ text: string; threadKey: string; label: string } | null>(null);
  const controlRefs = useRef<Record<WorkroomControlId, HTMLButtonElement | null>>({
    mode: null,
    more: null,
  });
  const [runCopyAvailability, setRunCopyAvailability] = useState<{
    available: boolean;
    reason: string;
  }>({ available: false, reason: 'Select a git-backed project folder first.' });

  const {
    attachments,
    fullAccess,
    runOnCopy,
    runMode,
    pendingPrompt,
    setFullAccess,
    setRunOnCopy,
    addAttachment,
    removeAttachment,
    setAttachments,
    consumePendingPrompt,
    setRunMode,
    composerDrafts,
    setComposerDraft,
  } = useSurfaceSessionStore();
  const { submittingScopes, setSubmitting, activeLanes } = useWorkroomRuntimeStore();

  const { activeProjectId, activeSessionId, setActiveSession, setActiveProject } = useNavigationStore();
  const { projects, createProject } = useProjectStore();
  const {
    settings,
    setAskBeforeActing,
    setDefaultProvider,
    setGroundedResearchDefaultProvider,
    setGroundedResearchEmbeddingModel,
    updateSettings,
  } = useSettingsStore();
  const { getSession, updateSessionProvider } = useSessionStore();
  const stopAgent = useAgentStore((state) => state.stopAgent);
  const fetchGrSnapshot = useGrStore((s) => s.fetchSnapshot);
  const { openWorkroomTerminal } = useWorkroomTerminal();

  const project = projects.find((p) => p.id === activeProjectId.workroom);
  const groundedResearchActive = runMode === 'grounded_research';
  const autoImportPromptUrls = settings?.groundedResearch?.autoImportPromptUrls ?? true;

  const selectedGrEmbedder = settings?.gr?.embeddingModel ?? DEFAULT_GR_EMBEDDING_MODEL;
  // Workroom runs are tracked as lanes; the active chat thread owns the
  // visible conversation while the lane records in-flight execution.

  const activeChatSession = useCallback((targetProject: Project | null = project ?? null): Session | undefined => {
    const sessionId = activeSessionId.workroom;
    if (!sessionId) return undefined;
    const session = getSession(sessionId);
    if (
      session?.surface === 'workroom' &&
      session.sessionType === 'chat' &&
      (session.projectId ?? null) === (targetProject?.id ?? null)
    ) {
      return session;
    }
    return undefined;
  }, [activeSessionId.workroom, getSession, project]);
  const activeComposerSession = activeChatSession();
  const selectedModelProvider = workroomThreadProvider(activeComposerSession, settings, runMode);
  const saveAnswerModel = async (choice?: WorkroomRunProvider) => {
    const target = choice ?? workroomThreadProvider(undefined, settings, 'work');
    try {
      if (activeComposerSession) {
        await updateSessionProvider(activeComposerSession.id, {
          type: target.providerType, model: target.model, baseUrl: target.baseUrl, apiKeyId: target.providerType,
        }, choice === undefined);
      } else if (groundedResearchActive) {
        await setGroundedResearchDefaultProvider(choice);
      } else {
        await setDefaultProvider(target.providerType, target.model, target.baseUrl);
      }
    } catch (error) {
      showError(error, 'Could not save model preference', { force: true });
    }
  };
  // One derivation for both halves of the surface: WorkPanel hands an edit
  // to this draft by the same key, so they must not drift apart.
  const activeThreadKey = workroomTurnKey(project?.id, activeComposerSession?.id);
  const activeDraftScope = activeThreadKey;
  const composerDraftKey = workroomComposerDraftKey(activeThreadKey);
  const text = composerDrafts[composerDraftKey] ?? '';
  const submitting = submittingScopes[activeThreadKey] ?? false;
  const threadLanes = activeLanes.filter((lane) => {
    const laneThreadKey = lane.threadKey ?? (
      lane.sessionId ? workroomTurnKey(project?.id, lane.sessionId) : undefined
    );
    return laneThreadKey === activeThreadKey;
  });
  const setComposerText = useCallback((nextText: string) => {
    setComposerDraft(composerDraftKey, nextText);
  }, [composerDraftKey, setComposerDraft]);

  const laneRuntimeIds = threadLanes.map((lane) => lane.sessionId);
  // Own lanes first (a run-on-copy lane's session is not the thread id);
  // otherwise a run another surface started on this thread — a Workbench
  // dock that adopted it — is the live one: steered, queued, stopped and
  // approved from here, projected by the surface that started it.
  const composer = useThreadComposer({
    threadId: activeComposerSession?.id ?? null,
    threadKey: activeThreadKey,
    draft: text,
    setDraft: setComposerText,
    setAttachments,
    ownRuntimeIds: laneRuntimeIds,
    start: async (task) => {
      const handoff = handoffRef.current;
      const displayLabel = handoff?.text === task && handoff.threadKey === activeThreadKey
        ? handoff.label : undefined;
      handoffRef.current = null;
      // Provisioning and provider checks precede the live run. Lock the
      // initiating composer synchronously so repeated sends cannot create
      // duplicate sessions while those checks are still pending.
      if (useWorkroomRuntimeStore.getState().submittingScopes[activeThreadKey]) return;
      const submittingKeys = new Set([activeThreadKey]);
      setSubmitting(activeThreadKey, true);
      try {
        await submitWorkroomTask({
          source: 'interactive',
          task,
          displayLabel,
          project: project ?? null,
          createResearchWorkspace,
          setComposerText,
          setSubmitting: (value) => {
            for (const key of submittingKeys) setSubmitting(key, value);
          },
          onScopeAdopted: (key) => {
            submittingKeys.add(key);
            setSubmitting(key, true);
          },
        });
      } finally {
        for (const key of submittingKeys) setSubmitting(key, false);
      }
    },
    stop: async (liveRuntimeIds) => {
      // Every lane on the thread, running or not, plus a foreign live run.
      for (const runtimeId of new Set([...laneRuntimeIds, ...liveRuntimeIds])) {
        try {
          await stopAgent(runtimeId);
        } catch (error) {
          showError(
            error instanceof Error ? error : new Error(String(error)),
            'Could not stop run'
          );
        }
      }
    },
    // Own lanes are projected by useWorkroomAgentLifecycle; a foreign run
    // has no lane there, so its drained messages land here.
    projectDrained: ({ prompt, foreign }) => {
      if (!foreign) return;
      useSurfaceSessionStore
        .getState()
        .appendTurn({ role: 'user', content: prompt, threadKey: activeThreadKey });
    },
  });
  const foreignRuntimeId = composer.foreignRuntimeId;
  const runActive = threadLanes.length > 0 || Boolean(foreignRuntimeId);
  const approvalSessionId = useAgentStore((state) =>
    threadLanes.find((lane) => state.sessions[lane.sessionId]?.pendingApproval)?.sessionId ??
    (foreignRuntimeId && state.sessions[foreignRuntimeId]?.pendingApproval
      ? foreignRuntimeId
      : undefined)
  );

  const voiceComposer = useVoiceComposer({
    ownerKey: `workroom:${activeDraftScope}`,
    value: text,
    onChange: setComposerText,
    textareaRef,
  });

  const shouldFocusComposer = useCallback(() => {
    const activeElement = document.activeElement as HTMLElement | null;
    const focusIsIdle = !activeElement || activeElement === document.body;
    const focusIsInSidebar = Boolean(activeElement?.closest('[data-testid="sources-sidebar"]'));
    return focusIsIdle || focusIsInSidebar;
  }, []);
  useConversationComposerFocus({
    textareaRef,
    requestKey: activeDraftScope,
    shouldFocus: shouldFocusComposer,
  });

  const attachmentInput = useImageAttachmentInput(addAttachment);
  const { pasteFromClipboard } = attachmentInput;

  // Cmd+V with no text field focused (the composer not clicked yet, focus
  // on the sidebar or the page) still attaches a pasted image here. A text
  // field or an open modal keeps its own paste.
  useEffect(() => {
    const onDocumentPaste = (event: ClipboardEvent) => {
      const target = event.target instanceof HTMLElement ? event.target : null;
      if (target?.isContentEditable || target?.closest('textarea,input,select')) return;
      if (document.querySelector('[role="dialog"][aria-modal="true"]')) return;
      if (!pasteFromClipboard(event.clipboardData)) return;
      event.preventDefault();
      textareaRef.current?.focus();
    };
    document.addEventListener('paste', onDocumentPaste);
    return () => document.removeEventListener('paste', onDocumentPaste);
  }, [pasteFromClipboard]);

  const addPathAttachment = useCallback((path: string) => {
    addAttachment(pathAttachment(path));
  }, [addAttachment]);

  // Native drag-drop (Tauri shell) delivers real filesystem paths anywhere in
  // the window. In the browser/e2e harness getCurrentWebview() throws and the
  // HTML5 onDrop above handles drops with file bytes instead.
  useEffect(() => {
    let unlisten: (() => void) | null = null;
    let cancelled = false;
    void (async () => {
      try {
        const { getCurrentWebview } = await import('@tauri-apps/api/webview');
        const stop = await getCurrentWebview().onDragDropEvent((event) => {
          if (event.payload.type !== 'drop') return;
          for (const path of event.payload.paths) addPathAttachment(path);
        });
        if (cancelled) stop();
        else unlisten = stop;
      } catch {
        // No webview drag-drop outside the Tauri shell.
      }
    })();
    return () => {
      cancelled = true;
      unlisten?.();
    };
  }, [addPathAttachment]);

  const createResearchWorkspace = useCallback(async (): Promise<Project | null> => {
    if (project?.id) return project;
    if (researchWorkspaceCreating) return null;
    setResearchWorkspaceCreating(true);
    try {
      const workspace = await ensureDefaultResearchWorkspace(projects, createProject);
      setActiveProject('workroom', workspace.id);
      setActiveSession('workroom', null);
      setRunMode(workroomTurnKey(workspace.id, null), 'grounded_research');
      void fetchGrSnapshot(workspace.id);
      return workspace;
    } catch (error) {
      showError(
        error instanceof Error ? error : new Error(String(error)),
        'Could not create research workspace'
      );
      return null;
    } finally {
      setResearchWorkspaceCreating(false);
    }
  }, [
    createProject,
    fetchGrSnapshot,
    project,
    projects,
    researchWorkspaceCreating,
    setActiveProject,
    setActiveSession,
    setRunMode,
  ]);

  useEffect(() => {
    if (!groundedResearchActive || !project?.id) return;
    void fetchGrSnapshot(project.id);
  }, [fetchGrSnapshot, groundedResearchActive, project?.id]);

  useEffect(() => {
    if (!groundedResearchActive || project?.id || researchWorkspaceCreating) return;
    void createResearchWorkspace();
  }, [createResearchWorkspace, groundedResearchActive, project?.id, researchWorkspaceCreating]);

  const setAutoImportPromptUrls = async (enabled: boolean) => {
    if (!settings) return;
    try {
      await updateSettings({
        ...settings,
        groundedResearch: {
          ...(settings.groundedResearch ?? {}),
          autoImportPromptUrls: enabled,
        },
      });
    } catch (error) {
      showError(
        error instanceof Error ? error : new Error(String(error)),
        'Could not save Grounded Research setting'
      );
    }
  };

  const focusControlAt = (index: number) => {
    const nextIndex = (index + WORKROOM_CONTROL_IDS.length) % WORKROOM_CONTROL_IDS.length;
    setControlNavActive(true);
    setControlNavIndex(nextIndex);
    requestAnimationFrame(() => {
      controlRefs.current[WORKROOM_CONTROL_IDS[nextIndex]]?.focus();
    });
  };

  const returnFocusToComposer = () => {
    setControlNavActive(false);
    requestAnimationFrame(() => textareaRef.current?.focus());
  };

  const handleControlFocus = (id: WorkroomControlId) => {
    const index = WORKROOM_CONTROL_IDS.indexOf(id);
    if (index >= 0) {
      setControlNavActive(true);
      setControlNavIndex(index);
    }
  };

  const handleControlPanelKeyDown = (event: React.KeyboardEvent<HTMLDivElement>) => {
    const target = event.target as HTMLElement | null;
    if (!target?.closest('[data-workroom-control-nav="true"]')) {
      return;
    }

    if (event.shiftKey && event.key === 'Tab') {
      event.preventDefault();
      returnFocusToComposer();
      return;
    }

    if (event.key === 'ArrowDown' || event.key === 'ArrowRight') {
      event.preventDefault();
      focusControlAt(controlNavIndex + 1);
      return;
    }

    if (event.key === 'ArrowUp' || event.key === 'ArrowLeft') {
      event.preventDefault();
      focusControlAt(controlNavIndex - 1);
      return;
    }

    if (event.key === 'Escape') {
      event.preventDefault();
      returnFocusToComposer();
    }
  };

  // Fetch the tool manifest for the mode's backend profile from the Rust
  // registry. Cached per profile in module scope, so switching back to a
  // mode already used is a no-op; Code and Work have different manifests.
  const runProfile = launchForRunMode(runMode).profile;
  useEffect(() => {
    ensureWorkroomToolsLoaded(runProfile).catch(() => {});
  }, [runProfile]);

  // Thread mode is ledger state, and every path that changes it has to
  // reach the ledger — the picker, plan approval returning to the last
  // execution mode, Grounded Research engaging a workspace. Persisting
  // only from the picker's own handler left the other paths silent.
  //
  // The guard is not an optimization: on thread activation this effect
  // sees the NEW session with the PREVIOUS thread's mode still selected,
  // and writing there would stamp the wrong mode onto a thread before
  // WorkPanel's hydration restores its real one. So a session's first
  // pass only records what is selected; writes start once the mode
  // changes underneath a thread that is already in front of the user.
  const persistedThreadMode = useRef<{ sessionId: string; mode: WorkroomRunMode } | null>(null);
  useEffect(() => {
    const session = activeChatSession();
    if (!session) {
      persistedThreadMode.current = null;
      return;
    }
    const previous = persistedThreadMode.current;
    persistedThreadMode.current = { sessionId: session.id, mode: runMode };
    if (!previous || previous.sessionId !== session.id) return;
    if (previous.mode === runMode) return;
    void persistWorkroomThreadMode({ session, mode: runMode }).catch((error) => {
      console.warn('failed to persist Workroom mode change', error);
    });
  }, [activeChatSession, runMode]);

  useEffect(() => {
    let cancelled = false;
    const cwd = project?.workingDirectory?.trim();
    if (!cwd) {
      setRunCopyAvailability({
        available: false,
        reason: 'Select a git-backed project folder before running on a copy.',
      });
      setRunOnCopy(false);
      return;
    }
    api
      .gitIsRepo(cwd)
      .then((isRepo) => {
        if (cancelled) return;
        setRunCopyAvailability({
          available: isRepo,
          reason: isRepo
            ? 'Run on a fresh git worktree branch.'
            : 'Run on a copy requires a git repository.',
        });
        if (!isRepo) setRunOnCopy(false);
      })
      .catch(() => {
        if (cancelled) return;
        setRunCopyAvailability({
          available: false,
          reason: 'Could not verify git repository status.',
        });
        setRunOnCopy(false);
      });
    return () => {
      cancelled = true;
    };
  }, [project?.workingDirectory, setRunOnCopy]);

  const handleSubmit = async (
    overrideText?: string,
    options?: ComposerSubmitOptions,
    displayLabel?: string,
  ) => {
    if (submitting) return;
    handoffRef.current = displayLabel && overrideText
      ? { text: overrideText.trim(), threadKey: activeThreadKey, label: displayLabel }
      : null;
    try {
      await composer.submit(options, overrideText);
    } finally {
      handoffRef.current = null;
    }
  };

  // When the panel pushes a prompt (via prefillPrompt), consume it: fill the
  // textarea and focus so the user reviews and hits Enter. autoSend prompts
  // (plan review's Request changes / Approve & Execute) go straight through
  // the same submit handler as the send button — unless a run is already
  // active on this thread, in which case the text waits for the user.
  useEffect(() => {
    if (!pendingPrompt) return;
    const { text: promptText, autoSend, displayLabel } = pendingPrompt;
    setComposerText(promptText);
    consumePendingPrompt();
    if (autoSend && !submitting && !runActive) {
      void handleSubmit(promptText, undefined, displayLabel);
      return;
    }
    requestAnimationFrame(() => textareaRef.current?.focus());
    // handleSubmit is re-created each render; the pendingPrompt guard makes
    // the extra runs no-ops.
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [pendingPrompt, consumePendingPrompt, setComposerText, submitting, runActive]);

  // Persistence lives in the run-mode effect, not here, so every path that
  // changes the mode reaches the ledger — not just this one.
  const handleRunModeChange = (nextMode: WorkroomRunMode) => {
    setRunMode(activeThreadKey, nextMode);
  };

  // Warn at attach time when the selected model is known to reject
  // images (explicit supports_vision=false in the backend catalog,
  // resolved via llm_known_supports_vision); unknown models stay quiet.
  const visionProvider = selectedModelProvider;
  useEffect(() => {
    let cancelled = false;
    void modelLacksVision(visionProvider.providerType, visionProvider.model).then((lacks) => {
      if (!cancelled) setModelCannotViewImages(lacks);
    });
    return () => {
      cancelled = true;
    };
  }, [visionProvider.providerType, visionProvider.model]);
  // A managed default this build cannot run shows as "Choose model": no
  // model is chosen yet, so there is none to warn about.
  const noModelChosen =
    MANAGED_PROVIDER_IDS.has(visionProvider.providerType) && !managedProviderRuns(settings);
  const showNonVisionImageWarning =
    attachments.some((attachment) => attachment.kind === 'image') && modelCannotViewImages && !noModelChosen;
  const textAttachmentContext = attachments
    .filter((attachment) => attachment.kind === 'text')
    .map((attachment) => attachment.locator)
    .join('\n');
  const warningBasePrompt = textAttachmentContext
    ? `${text}\n\n${textAttachmentContext}`
    : text;
  return (
    <>
      <div>
        {/* Input */}
        <div className={compact ? 'px-3 pb-3' : 'mx-auto w-full max-w-6xl px-4 min-[1152px]:px-12 py-3'}>
          <ThreadComposerControls
            composer={composer}
            running={runActive}
            draft={text}
            numberedLists
            className="mb-2"
            testIdPrefix="workroom"
          />
          <AgentApprovalPrompt
            sessionId={approvalSessionId}
            className="mb-2"
            testId="workroom-approval-prompt"
          />
          <AgentRunWarnings
            promptText={warningBasePrompt}
            budgetCap={settings?.agent?.maxBudgetUsd}
            contextLabel="before running with attachments"
          />
          <AttachmentTray
            attachments={attachments}
            onRemove={removeAttachment}
            className="mb-2"
          />
          {showNonVisionImageWarning && (
            <div className="mb-2 inline-flex items-center gap-1.5 rounded border border-amber-500/30 bg-amber-950/20 px-2 py-1 text-[11px] text-amber-200">
              <AlertTriangle className="h-3 w-3 shrink-0" />
              This model can’t view images — the agent will read a saved copy via OCR instead.
            </div>
          )}
          <ConversationComposer
            voice={voiceComposer}
            numberedLists
            textareaRef={textareaRef}
            focusMemoryKey={composerDraftKey}
            value={text}
            onValueChange={setComposerText}
            onSubmit={(options) => handleSubmit(undefined, options)}
            onStop={composer.stop}
            running={runActive}
            runningSubmitBehavior="submit-or-stop"
            submitting={submitting}
            onPaste={attachmentInput.onPaste}
            onDrop={attachmentInput.onDrop}
            onTextareaKeyDown={(event) => {
              if (event.shiftKey && event.key === 'Tab') {
                event.preventDefault();
                focusControlAt(0);
              }
            }}
            placeholder="Ask anything, or describe a task to delegate..."
            sendLabel={runActive ? 'Steer run' : 'Send'}
            stopLabel="Stop"
            rows={runMode === 'plan' ? 2 : 4}
            textareaClassName={compact || runMode === 'plan' ? "min-h-[64px]" : "min-h-[64px] min-[1152px]:min-h-[140px]"}
            primaryActionClassName="bg-accent text-background shadow-sm hover:bg-accent/90 hover:text-background disabled:bg-control disabled:text-muted-foreground"
            actions={(
              <VoiceInputButton
                controller={voiceComposer}
                disabled={submitting}
                className="rounded-full bg-control/90"
              />
            )}
            toolbar={(
              <div
                className="contents"
                onFocus={(event) => {
                  if (!(event.target as HTMLElement | null)?.closest('[data-workroom-control-nav="true"]')) {
                    setControlNavActive(false);
                  }
                }}
                onKeyDown={handleControlPanelKeyDown}
                onBlur={(event) => {
                  if (!event.currentTarget.contains(event.relatedTarget as Node | null)) {
                    setControlNavActive(false);
                  }
                }}
              >
                <WorkroomRunModeSelect
                  value={runMode}
                  onChange={handleRunModeChange}
                  activeControl={controlNavActive ? WORKROOM_CONTROL_IDS[controlNavIndex] : null}
                  onControlFocus={handleControlFocus}
                  controlRefs={controlRefs}
                />
                <ModelPicker
                  providerType={selectedModelProvider.providerType}
                  model={selectedModelProvider.model}
                  baseUrl={selectedModelProvider.baseUrl}
                  className="h-9 max-w-[240px] bg-control px-2.5 py-0 text-xs hover:bg-control-hover"
                  onChange={(providerType, model) => void saveAnswerModel({
                    providerType, model,
                    baseUrl: providerType === selectedModelProvider.providerType ? selectedModelProvider.baseUrl : undefined,
                  })}
                  appModelChoice={groundedResearchActive ? {
                    selected: researchFollowsAppModel(activeComposerSession, settings),
                    scope: activeComposerSession ? 'task' : 'research',
                    onSelect: () => void saveAnswerModel(),
                  } : undefined}
                  groundedResearchEmbedder={groundedResearchActive
                    ? {
                        value: selectedGrEmbedder,
                        onChange: (value) => {
                          void setGroundedResearchEmbeddingModel(value).catch((error) =>
                            showError(
                              error instanceof Error ? error : new Error(String(error)),
                              'Could not save retrieval embedder',
                              { force: true }
                            )
                          );
                        },
                      }
                    : undefined}
                />
                <EffortPicker
                  providerType={selectedModelProvider.providerType}
                  model={selectedModelProvider.model}
                  className="h-9 rounded-md bg-control px-2.5 hover:bg-control-hover"
                />
                <WorkToolsMenu
                  readOnly={runMode === 'plan'}
                  fullAccess={fullAccess}
                  onFullAccessChange={(value) => {
                    setFullAccess(value);
                    void setAskBeforeActing(!value).catch(() => {});
                  }}
                  projectId={project?.id}
                  onAttachFiles={() => void attachmentInput.pickFiles()}
                  onOpenTerminal={() => {
                    void openWorkroomTerminal().catch((error) => {
                      showError(
                        error instanceof Error ? error : new Error(String(error)),
                        'Could not open terminal'
                      );
                    });
                  }}
                  triggerRef={(node) => {
                    controlRefs.current.more = node;
                  }}
                  triggerProps={{ 'data-workroom-control-nav': 'true' }}
                  triggerClassName={cn(
                    controlNavActive &&
                      WORKROOM_CONTROL_IDS[controlNavIndex] === 'more' &&
                      'border-accent text-accent ring-2 ring-accent/35'
                  )}
                  onTriggerFocus={() => handleControlFocus('more')}
                  autoApplyDescription={
                    runMode === 'code'
                      ? 'GlassWork asks before every shell command, and reads and edits outside the project folder; it does not ask before edits inside the project folder, or before checking or stopping a program this thread started.'
                      : undefined
                  }
                  extraPermissions={
                    <>
                      <PopoverSwitchItem
                        label="Run on a copy"
                        checked={runOnCopy && runCopyAvailability.available}
                        disabled={!runCopyAvailability.available}
                        onCheckedChange={(value) => setRunOnCopy(Boolean(value))}
                        description={runCopyAvailability.reason}
                      />
                      {groundedResearchActive && (
                        <div className="px-2 py-2">
                          <PopoverSwitchItem
                            label="Auto-import prompt links"
                            checked={autoImportPromptUrls}
                            onCheckedChange={(value) => void setAutoImportPromptUrls(Boolean(value))}
                            description="Recognized URLs in the prompt become research sources before the answer runs."
                          />
                        </div>
                      )}
                    </>
                  }
                />
                {/* Routines remain implemented but hidden until scheduled fires survive app startup reliably. */}
                {PRODUCT_AVAILABILITY.routinesUi && (
                  <>
                    <button
                      type="button"
                      className="inline-flex h-9 w-9 items-center justify-center rounded-md border border-border bg-control text-xs hover:bg-control-hover focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-accent/50"
                      title="Routines: run a prompt on a schedule"
                      aria-label="Open routines"
                      onClick={() => setRoutinesOpen(true)}
                    >
                      <CalendarClock className="h-3.5 w-3.5" />
                    </button>
                    <RoutinesDialog
                      open={routinesOpen}
                      onOpenChange={setRoutinesOpen}
                      prefillPrompt={routinesOpen ? text : undefined}
                    />
                  </>
                )}
                <div className="ml-auto flex min-h-9 min-w-0 items-center gap-1">
                  <ContextUsageBar
                    sessionId={activeComposerSession?.id}
                    providerType={selectedModelProvider.providerType}
                    model={selectedModelProvider.model}
                    baseUrl={selectedModelProvider.baseUrl}
                    className="h-9 w-9 border border-border bg-control hover:bg-control-hover"
                  />
                </div>
              </div>
            )}
            testId="workroom-composer"
          />
        </div>
      </div>
    </>
  );
}

const WORKROOM_RUN_MODE_OPTIONS: { value: WorkroomRunMode; label: string; icon?: ComponentType<{ className?: string }> }[] = [
  { value: 'work', label: 'Work mode' },
  { value: 'plan', label: 'Plan mode' },
  { value: 'code', label: 'Code mode' },
  { value: 'grounded_research', label: 'Grounded Research' },
];

/**
 * Single OpenCode-style mode control: the button shows the current mode,
 * click opens the menu with a check on the active entry, and the tooltip
 * names the gesture ("Cycle Agent Mode" — ⇧Tab from the composer focuses
 * it, Enter/Space opens, arrows pick).
 */
function WorkroomRunModeSelect({
  value,
  onChange,
  activeControl,
  onControlFocus,
  controlRefs,
}: {
  value: WorkroomRunMode;
  onChange: (value: WorkroomRunMode) => void;
  activeControl: WorkroomControlId | null;
  onControlFocus: (id: WorkroomControlId) => void;
  controlRefs: React.MutableRefObject<Record<WorkroomControlId, HTMLButtonElement | null>>;
}) {
  const options = WORKROOM_RUN_MODE_OPTIONS;
  const current =
    options.find((option) => option.value === value) ??
    WORKROOM_RUN_MODE_OPTIONS.find((option) => option.value === 'work') ??
    WORKROOM_RUN_MODE_OPTIONS[0];
  return (
    <DropdownMenu>
      <TooltipProvider delayDuration={200}>
        <Tooltip>
          <TooltipTrigger asChild>
            <DropdownMenuTrigger asChild>
              <button
                ref={(node) => {
                  controlRefs.current.mode = node;
                }}
                type="button"
                data-workroom-control-nav="true"
                aria-label={`Agent mode: ${current.label}`}
                onFocus={() => onControlFocus('mode')}
                className={cn(
                  'inline-flex h-9 min-w-[184px] items-center justify-between gap-2 rounded-md border border-border bg-control px-2.5 text-sm font-medium hover:bg-control-hover focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-accent/50',
                  value !== 'work' ? 'text-accent' : 'text-foreground',
                  activeControl === 'mode' && 'border-accent ring-2 ring-accent/35'
                )}
              >
                <span className="truncate">{current.label}</span>
                <ChevronDown className="h-3.5 w-3.5 shrink-0 text-muted-foreground" />
              </button>
            </DropdownMenuTrigger>
          </TooltipTrigger>
          <TooltipContent side="top" className="px-2 py-1 text-xs">
            Cycle Agent Mode
          </TooltipContent>
        </Tooltip>
      </TooltipProvider>
      <DropdownMenuContent align="start" className="w-60">
        {options.map((option) => {
          const Icon = option.icon;
          return (
            <DropdownMenuItem
              key={option.value}
              onClick={() => onChange(option.value)}
              className="flex items-center justify-between text-sm"
            >
              <span className="flex items-center gap-2">
                {Icon && <Icon className="h-3.5 w-3.5 text-muted-foreground" />}
                {option.label}
              </span>
              {option.value === value && <Check className="h-3.5 w-3.5 text-accent" />}
            </DropdownMenuItem>
          );
        })}
      </DropdownMenuContent>
    </DropdownMenu>
  );
}
