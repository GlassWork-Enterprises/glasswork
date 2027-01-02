import type { ConversationCitation } from '@/lib/ipc/research';
import { useCallback, useEffect, useMemo, useRef, useState } from 'react';
import { EffortPicker } from '@/components/agent/EffortPicker';
import { ModelPicker } from '@/components/agent/ModelPicker';
import { AgentApprovalPrompt } from '@/components/agent/AgentApprovalPrompt';
import { VoiceInputButton, useVoiceComposer } from '@/features/voice';
import {
  isVersionSibling,
  isWorkbenchImageFormat,
  type WorkbenchSession,
} from '@/lib/workbench';
import { cn } from '@/lib/utils';
import { fileBasename, openFile } from '@/lib/fileOpen';
import { guideToUsableModel } from '@/lib/modelReadiness';
import { showError } from '@/lib/toast';
import { subscribeToConversationLedgerEvents } from '@/lib/services/conversationService';
import { isRunInFlightError } from '@/lib/services/threadRuntime';
import { adoptSavedVersion, openArtifactInWorkbench } from '@/lib/services/artifactHandoffService';
import {
  adoptWorkbenchThread,
  appendWorkbenchCommand,
  loadWorkbenchChatTranscript,
  startWorkbenchAgentRun,
  workbenchRuntimeIdFor,
  workbenchThreadIdFor,
} from '@/lib/services/workbenchService';
import {
  initialWorkroomRunLog,
} from '@/lib/services/workroomRunService';
import { useAgentStore } from '@/stores/agentStore';
import { DEFAULT_PROVIDER, useSettingsStore } from '@/stores/settingsStore';
import {
  useSurfaceSessionStore,
  type ResolvedAnchor,
} from '@/stores/surfaceSessionStore';
import {
  AttachmentTray,
  ConversationComposer,
  ConversationTranscript,
  StreamingAnswerPreview,
  ThreadComposerControls,
  TurnView,
  WorkToolsMenu,
  useConversationComposerFocus,
  useImageAttachmentInput,
  useThreadComposer,
  type ComposerSubmitOptions,
} from '@/components/conversation';
import type { Attachment } from '@/lib/workroom/attachments';
import { WorkbenchThreadPicker } from './WorkbenchThreadPicker';
import { gridLensAnchorsForAnswer } from './workbenchAnswerSurface';

function workmateChatThreadKey(threadId: string): string {
  return `workmate:${threadId}`;
}

/**
 * Workbench's chat owns one narrow interface: artifact identity plus open
 * callbacks. Run startup, durable transcript hydration, stop semantics,
 * and transcript hydration stay here. The application-level run service
 * owns completion and exports even while this dock is unmounted.
 */
export function WorkmateChatDock({
  fill,
  session,
  focusRequest,
  onOpenAnchor,
  onOpenCitation,
  anchorLiveValue,
}: {
  fill?: boolean;
  session: WorkbenchSession;
  focusRequest: number;
  onOpenAnchor: (anchor: ResolvedAnchor) => void;
  onOpenCitation: (citation: ConversationCitation) => void;
  anchorLiveValue: (anchor: ResolvedAnchor) => string | null;
}) {
  const composerDraftKey = `workmate:${session.id}`;
  const command = useSurfaceSessionStore(
    (state) => state.composerDrafts[composerDraftKey] ?? ''
  );
  const setComposerDraft = useSurfaceSessionStore((state) => state.setComposerDraft);
  const setCommand = useCallback((text: string) => {
    setComposerDraft(composerDraftKey, text);
  }, [composerDraftKey, setComposerDraft]);
  const commandTextareaRef = useRef<HTMLTextAreaElement>(null);
  const voiceComposer = useVoiceComposer({
    ownerKey: `workmate:${session.id}`,
    value: command,
    onChange: setCommand,
    textareaRef: commandTextareaRef,
  });
  // The chat is keyed by the ledger thread it holds, not by the artifact:
  // adopting a Workroom conversation re-keys the transcript to that thread
  // and gives this dock's runs a runtime id derived from it.
  const threadId = workbenchThreadIdFor(session);
  const threadKey = workmateChatThreadKey(threadId);
  const agentSessionId = workbenchRuntimeIdFor(session);
  const turns = useSurfaceSessionStore((state) => state.turns);
  const appendTurn = useSurfaceSessionStore((state) => state.appendTurn);
  const updateTurn = useSurfaceSessionStore((state) => state.updateTurn);
  const setGridLensAnchors = useSurfaceSessionStore((state) => state.setGridLensAnchors);
  const clearGridLens = useSurfaceSessionStore((state) => state.clearGridLens);
  const hydrateThreadTurns = useSurfaceSessionStore((state) => state.hydrateThreadTurns);
  const upsertSession = useSurfaceSessionStore((state) => state.upsertWorkbenchSession);
  const stopAgent = useAgentStore((state) => state.stopAgent);
  const settings = useSettingsStore((state) => state.settings);
  const setDefaultProvider = useSettingsStore((state) => state.setDefaultProvider);
  const setAskBeforeActing = useSettingsStore((state) => state.setAskBeforeActing);
  const fullAccess = useSurfaceSessionStore((state) => state.fullAccess);
  const setFullAccess = useSurfaceSessionStore((state) => state.setFullAccess);
  const hydratedSessionsRef = useRef(new Set<string>());
  useConversationComposerFocus({
    textareaRef: commandTextareaRef,
    requestKey: focusRequest,
    enabled: focusRequest > 0,
  });

  const chatTurns = useMemo(
    () => turns.filter((turn) => turn.threadKey === threadKey),
    [threadKey, turns]
  );
  const openWorkbook = useMemo(
    () => ({
      modelId: session.importModel?.spreadsheet?.modelId,
      sourcePath: session.sourcePath,
    }),
    [session.importModel?.spreadsheet?.modelId, session.sourcePath]
  );
  useEffect(() => {
    const anchoredTurn = [...chatTurns]
      .reverse()
      .find((turn) => turn.anchors?.length);
    if (anchoredTurn?.anchors) {
      setGridLensAnchors(
        session.id,
        gridLensAnchorsForAnswer(anchoredTurn.content, anchoredTurn.anchors, openWorkbook),
      );
    }
  }, [chatTurns, openWorkbook, session.id, setGridLensAnchors]);
  useEffect(
    () => () => clearGridLens(session.id),
    [clearGridLens, session.id],
  );
  // Busy means busy from ANY surface. A Workroom run on an adopted thread
  // has no status turn here, but this composer must steer, stop and approve
  // THAT loop rather than start a second run on the same thread.
  // Per-artifact tray: a screenshot pasted here belongs to this document's
  // next message, not to whatever the Workroom composer is holding.
  const [attachments, setAttachments] = useState<Attachment[]>([]);
  const attachmentInput = useImageAttachmentInput(
    useCallback((attachment: Attachment) => setAttachments((current) => [...current, attachment]), [])
  );
  const composer = useThreadComposer({
    threadId,
    threadKey,
    turns: chatTurns,
    draft: command,
    setDraft: setCommand,
    setAttachments,
    ownRuntimeIds: [agentSessionId],
    start: async (body, _options, context) => {
      // Before an edit prunes its turns or a run turn shows: the text stays.
      if (await guideToUsableModel(settings?.defaultProvider, settings)) return;
      await startDockRun(body, context.edit.consume());
    },
    stop: async (liveRuntimeIds) => {
      await stopAgent(liveRuntimeIds[0] ?? agentSessionId);
    },
    projectDrained: ({ prompt }) => appendTurn({ role: 'user', content: prompt, threadKey }),
  });
  const { liveRuntimeId, running } = composer;
  const ownRunLive = liveRuntimeId === agentSessionId;
  const messageEdit = composer.edit;

  useEffect(() => {
    if (hydratedSessionsRef.current.has(threadKey)) return;
    const hasRunningTurn = useSurfaceSessionStore
      .getState()
      .turns.some((turn) => turn.threadKey === threadKey && turn.status === 'running');
    if (hasRunningTurn) return;
    hydratedSessionsRef.current.add(threadKey);
    void loadWorkbenchChatTranscript(threadId, threadKey)
      .then(({ turns: historyTurns, unresolvedArtifactRuns }) => {
        if (historyTurns.length > 0) {
          hydrateThreadTurns(threadKey, historyTurns, { keepArtifactsForRuns: unresolvedArtifactRuns });
        }
      })
      .catch(() => {
        hydratedSessionsRef.current.delete(threadKey);
      });
  }, [hydrateThreadTurns, threadId, threadKey]);

  // Follow the ledger while another surface drives this thread. The dock's
  // OWN runs are projected by the application service (status, answer, anchors)
  // and are skipped here: re-projecting mid-run would drop the running turn
  // — hydrateThreadTurns keeps one only 60 s without a lane — and the
  // finished run's local turns already carry the ledger ids.
  const ownRunLiveRef = useRef(ownRunLive);
  ownRunLiveRef.current = ownRunLive;
  const lastOwnRunIdRef = useRef<string | null>(null);
  useEffect(() => {
    let disposed = false;
    let timer: number | null = null;
    let cleanup: (() => void) | undefined;
    void subscribeToConversationLedgerEvents((payload) => {
      if (disposed || payload.threadId !== threadId) return;
      if (ownRunLiveRef.current) return;
      if (payload.runId && payload.runId === lastOwnRunIdRef.current) return;
      if (timer != null) window.clearTimeout(timer);
      timer = window.setTimeout(() => {
        void loadWorkbenchChatTranscript(threadId, threadKey)
          .then(({ turns, unresolvedArtifactRuns }) => {
            if (!disposed && turns.length > 0) {
              hydrateThreadTurns(threadKey, turns, { keepArtifactsForRuns: unresolvedArtifactRuns });
            }
          })
          .catch(() => {});
      }, 120);
    }).then((unlisten) => {
      if (disposed) unlisten();
      else cleanup = unlisten;
    });
    return () => {
      disposed = true;
      if (timer != null) window.clearTimeout(timer);
      cleanup?.();
    };
  }, [hydrateThreadTurns, threadId, threadKey]);

  // Point this document's chat at a Workroom thread (or back at its own).
  // The picker lists what can be adopted; this only records the choice.
  const adoptThread = async (next: string | null) => {
    if ((session.threadId ?? null) === next) return;
    if (running) {
      showError(
        new Error('Stop the current run before switching conversations.'),
        'Conversation is busy'
      );
      return;
    }
    try {
      const saved = await adoptWorkbenchThread(session, next);
      upsertSession(saved);
    } catch (error) {
      showError(
        error instanceof Error ? error : new Error(String(error)),
        'Could not switch conversation'
      );
    }
  };

  const submitCommand = (options?: ComposerSubmitOptions) => composer.submit(options);

  // A saved-file chip's Workbench action. A version the agent saved beside
  // this document (`_vNN`) opens here: the session moves to it and keeps
  // the current file in Versions. Any other file opens in its own session,
  // as the Workroom's openFileInWorkbench does. Spreadsheet sessions are
  // excluded: the run promotes their exports itself.
  const opensHere = useCallback(
    (path: string) => session.kind !== 'spreadsheet' && isVersionSibling(session.sourcePath, path),
    [session.kind, session.sourcePath]
  );
  const openSavedFile = useCallback(async (path: string, modelId?: string | null) => {
    try {
      if (opensHere(path)) await adoptSavedVersion(session, path);
      else await openArtifactInWorkbench({ path, projectId: session.projectId ?? null, modelId: modelId ?? null });
    } catch (error) {
      showError(error instanceof Error ? error : new Error(String(error)), `Could not open ${path} in Workbench`);
    }
  }, [opensHere, session]);
  const savedFileChipText = useCallback((path: string) => opensHere(path)
    ? { label: 'Open here', title: `Open ${fileBasename(path)} here. Your current file stays in Versions.` }
    : undefined, [opensHere]);

  // Start a run on the dock's own runtime. The composer hook has already
  // tried the queue; `editOfMessageId` is set when the user is re-sending
  // an edited message, whose replaced turns have just been pruned.
  async function startDockRun(body: string, editOfMessageId: string | null) {
    const runProvider = settings?.defaultProvider;
    const sending = attachments;
    setCommand('');
    setAttachments([]);
    const userTurnId = appendTurn({ role: 'user', content: body, threadKey });
    const startedAt = Date.now();
    const statusTurnId = appendTurn({
      role: 'system',
      content: 'Starting Workbench...',
      status: 'running',
      runLog: initialWorkroomRunLog('workmate', startedAt, runProvider),
      threadKey,
    });
    try {
      const started = await startWorkbenchAgentRun({
        session,
        command: body,
        editOfMessageId,
        attachments: sending,
        presentation: { statusTurnId, startedAt },
      });
      lastOwnRunIdRef.current = started.ledgerRunId;
      // Adopt the ledger id: attachment chips and later hydration dedupe
      // key the turn by its persisted message id, as the Workroom does.
      updateTurn(userTurnId, { id: started.userMessageId });
      updateTurn(statusTurnId, { runId: started.ledgerRunId });
    } catch (error) {
      const busy = isRunInFlightError(error);
      updateTurn(statusTurnId, {
        content: busy
          ? 'This conversation is already running elsewhere.'
          : 'Workbench run could not start.',
        status: 'failed',
      });
      setCommand(body);
      setAttachments(sending);
      showError(
        error instanceof Error ? error : new Error(String(error)),
        busy ? 'Conversation is busy' : 'Could not start Workbench'
      );
      return;
    }

    try {
      const saved = await appendWorkbenchCommand({
        sessionId: session.id,
        body,
        anchor: session.patches[0]?.anchor ?? null,
      });
      if (saved) upsertSession(saved);
    } catch (error) {
      console.warn('could not record Workbench command version', error);
    }
  }

  return (
    <div
      className={cn(
        'flex shrink-0 flex-col bg-transparent p-3',
        fill ? 'h-full justify-end' : running ? 'max-h-[40vh]' : 'max-h-[28vh]'
      )}
      data-testid="workmate-chat-dock"
    >
      <AgentApprovalPrompt
        sessionId={liveRuntimeId ?? agentSessionId}
        className="mx-auto mb-2 max-w-4xl"
        testId="workmate-approval-prompt"
      />
      {chatTurns.length > 0 && (
        <ConversationTranscript
          sessionKey={`workmate:${threadId}`}
          items={chatTurns.map((turn) => ({
            id: turn.id,
            scrollAnchor: turn.role === 'user',
            content: (
              <TurnView
                turn={turn}
                anchorLiveValue={anchorLiveValue}
                onEdit={
                  turn.id === messageEdit.editableTurnId
                    ? () => void messageEdit.begin(turn)
                    : undefined
                }
                editProminent={messageEdit.editProminent}
                onOpenAnchor={(anchor) => {
                  if (turn.anchors) {
                    setGridLensAnchors(
                      session.id,
                      gridLensAnchorsForAnswer(turn.content, turn.anchors, openWorkbook),
                    );
                  }
                  onOpenAnchor(anchor);
                }}
                onOpenCitation={onOpenCitation}
                onOpenFile={(path) => void openFile(path, { projectId: session.projectId ?? null })}
                onOpenInWorkbench={openSavedFile}
                workbenchHandoffText={savedFileChipText}
              />
            ),
          }))}
          trailingContent={running ? <StreamingAnswerPreview sessionId={liveRuntimeId} /> : null}
          className="mx-auto mb-1 w-full max-w-4xl"
          viewportClassName="pb-1"
          density="compact"
          testId="workmate-chat-transcript"
        />
      )}
      {/* Collapsing lives on the host's floating orb, which holds the
          bottom-right corner in both states — a second, smaller copy of the
          same control beside the composer moved the target on every toggle. */}
      {/* max-w-4xl matches the transcript above: the row used to run 3rem
          wider because the collapse button ate that much before the field. */}
      <ThreadComposerControls
        composer={composer}
        running={running}
        draft={command}
        className="mx-auto mb-2 w-full max-w-4xl shrink-0"
        testIdPrefix="workmate"
      />
      <AttachmentTray
        attachments={attachments}
        onRemove={(id) => setAttachments((current) => current.filter((entry) => entry.id !== id))}
        className="mx-auto mb-2 w-full max-w-4xl shrink-0"
      />
      <ConversationComposer
          textareaRef={commandTextareaRef}
          focusMemoryKey={composerDraftKey}
          deactivateFocusOnPointerDownSelector="[data-testid='workbench-artifact-region']"
          value={command}
          onValueChange={setCommand}
          onSubmit={submitCommand}
          onStop={composer.stop}
          onPaste={attachmentInput.onPaste}
          onDrop={attachmentInput.onDrop}
          running={running}
          runningSubmitBehavior="submit-or-stop"
          placeholder={isWorkbenchImageFormat(session.importModel?.format)
            ? 'Ask GlassWork about this image.'
            : "GlassWork can work natively in this document as your AI workmate. Tell your workmate what you'd like to do."}
          rows={1}
          textareaClassName="min-h-[44px]"
          className="mx-auto w-full max-w-4xl shrink-0"
          testId="workmate-composer"
          toolbar={(
            <>
              {/* Same order as the Workroom: conversation (its "mode"),
                  model, then the "+" tools menu. */}
              <WorkbenchThreadPicker
                session={session}
                running={running}
                onAdopt={(next) => void adoptThread(next)}
              />
              <ModelPicker
                providerType={settings?.defaultProvider?.providerType ?? DEFAULT_PROVIDER.providerType}
                model={settings?.defaultProvider?.model ?? DEFAULT_PROVIDER.model}
                baseUrl={settings?.defaultProvider?.baseUrl}
                className="h-9 max-w-[240px] bg-control px-2.5 py-0 text-xs hover:bg-control-hover"
                onChange={(provider, model) => {
                  const previous = settings?.defaultProvider;
                  void setDefaultProvider(provider, model, provider === previous?.providerType ? previous.baseUrl : undefined);
                }}
              />
              <EffortPicker
                providerType={settings?.defaultProvider?.providerType ?? DEFAULT_PROVIDER.providerType}
                model={settings?.defaultProvider?.model ?? DEFAULT_PROVIDER.model}
                className="h-9 rounded-md bg-control px-2.5 hover:bg-control-hover"
              />
              {/* No "Open terminal" here: the terminal drawer is mounted
                  only under the Workroom chat column. */}
              <WorkToolsMenu
                fullAccess={fullAccess}
                onFullAccessChange={(value) => {
                  setFullAccess(value);
                  void setAskBeforeActing(!value).catch(() => {});
                }}
                projectId={session.projectId}
                onAttachFiles={() => void attachmentInput.pickFiles()}
                triggerTestId="workmate-tools-menu"
                autoApplyTestId="workmate-trust-toggle"
              />
            </>
          )}
          actions={(
            <VoiceInputButton
              controller={voiceComposer}
              className="rounded-full bg-control/90"
            />
          )}
          sendLabel={running ? 'Steer Workbench run' : 'Send to Workbench'}
          stopLabel="Stop Workbench run"
      />
    </div>
  );
}
