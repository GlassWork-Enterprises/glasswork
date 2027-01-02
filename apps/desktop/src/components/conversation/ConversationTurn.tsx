import type { ConversationCitation } from '@/lib/ipc/research';
import {
  AlertTriangle,
  CheckCircle2,
  Cloud,
  FileText,
  Image as ImageIcon,
  Link2,
  Loader2,
  Paperclip,
  Pencil,
  Video,
} from 'lucide-react';
import {
  MarkdownText,
  type WorkbenchHandoffText,
} from '@/components/common/markdownText';
import { RunActivityDisclosure } from '@/components/runs/RunActivityDisclosure';
import { AttachmentImageThumb } from './AttachmentImage';
import { SpeakResponseButton } from '@/features/voice';
import { tokenizeCitedAnswer } from '@/lib/citations';
import { messageAttachments, type MessageAttachmentDisplay } from '@/lib/workroom/attachments';
import { stripVerifiedAnswerTags } from '@/lib/runPresentation';
import { cn } from '@/lib/utils';
import { useAgentStore } from '@/stores/agentStore';
import type { ResolvedAnchor, WorkroomTurn } from '@/stores/surfaceSessionStore';
import { CitationSourcesRow } from './CitationChip';
import { ConversationResult } from './ConversationResultCard';
import { renderInlineMessageText } from './anchoredMessageText';
import {
  spreadsheetCitationReferencesForBlock,
  SpreadsheetCitationFootnote,
} from './SpreadsheetCitationFootnote';


const ATTACHMENT_CHIP_ICONS: Partial<Record<MessageAttachmentDisplay['kind'], typeof Paperclip>> = {
  image: ImageIcon,
  file: FileText,
  text: FileText,
  url: Link2,
  youtube: Video,
  cloud_file: Cloud,
};

function UserTurnAttachmentChips({ turnId }: { turnId: string }) {
  const attachments = messageAttachments(turnId).filter(
    (attachment) => attachment.kind !== 'directory' && attachment.kind !== 'directory_secondary'
  );
  if (attachments.length === 0) return null;
  return (
    <div className="mt-1.5 flex flex-wrap gap-1.5">
      {attachments.map((attachment, index) => {
        // A store-backed image is shown as the image. Anything else — a
        // file by path, an image sent before the store existed — keeps the
        // icon-and-label chip, which is all the ledger knows about it.
        if (attachment.kind === 'image' && attachment.attachmentId) {
          return (
            <AttachmentImageThumb
              key={`${attachment.attachmentId}:${index}`}
              source={{
                kind: 'store',
                attachmentId: attachment.attachmentId,
                mime: attachment.mime ?? 'image/png',
              }}
              label={attachment.label}
              testId="turn-attachment-image"
            />
          );
        }
        const Icon = ATTACHMENT_CHIP_ICONS[attachment.kind] ?? Paperclip;
        return (
          <span
            key={`${attachment.label}:${index}`}
            data-testid="turn-attachment-chip"
            title={attachment.mime}
            className="inline-flex max-w-full items-center gap-1 rounded-md border border-border bg-background/60 px-1.5 py-0.5 text-xs text-muted-foreground"
          >
            <Icon className="h-3 w-3 shrink-0" />
            <span className="max-w-[200px] truncate">{attachment.label}</span>
          </span>
        );
      })}
    </div>
  );
}

export interface StreamingAnswerPreviewProps {
  sessionId: string | null;
}

/** Live streamed answer presentation shared by every conversation surface. */
export function StreamingAnswerPreview({ sessionId }: StreamingAnswerPreviewProps) {
  const streamingAnswer = useAgentStore((state) =>
    sessionId ? (state.sessions[sessionId]?.streamingAnswer ?? '') : ''
  );
  const visibleAnswer = stripVerifiedAnswerTags(streamingAnswer).replace(/<\/?proposed_plan>/g, '');
  if (!visibleAnswer.trim()) return null;
  return (
    <div className="self-start w-full max-w-4xl px-1 py-1 text-sm text-foreground">
      <MarkdownText
        content={visibleAnswer}
        renderInline={(text) => renderInlineMessageText(text)}
      />
      <span
        className="mt-1 inline-block h-3.5 w-1.5 animate-pulse rounded-sm bg-primary/70"
        aria-hidden
      />
    </div>
  );
}

export interface TurnViewProps {
  turn: WorkroomTurn;
  onOpenCitation?: (citation: ConversationCitation, claim?: string | null) => void;
  onOpenFile?: (path: string, modelId?: string | null) => void;
  onOpenInWorkbench?: (path: string, modelId?: string | null) => void | Promise<void>;
  /** Saved-file chips only: the surface's label and title for a chip's
   *  Workbench action (default "Workbench"). */
  workbenchHandoffText?: WorkbenchHandoffText;
  onOpenAnchor?: (anchor: ResolvedAnchor) => void;
  anchorLiveValue?: (anchor: ResolvedAnchor) => string | null;
  /** Grounded Research answers only: the one-click Work-mode handoff.
   * GR ships no artifact tools by design, so its prompt tells the user
   * to build artifacts in Work mode — this renders that redirect as an
   * action instead of prose the user has to follow by hand. */
  onContinueInWork?: () => void;
  /** Plan turns only: implement the latest plan in the conversation's
   * preceding execution mode. */
  onApprovePlan?: () => void;
  onEditPlan?: () => void;
  /** User turns only: pull this message back into the composer to reword
   * and re-send. Surfaces pass it for the turn they allow editing (the
   * last one sent) and omit it everywhere else. */
  onEdit?: () => void;
  /** With `onEdit`: show the control without hover, because the turn's run
   * did not finish and editing is how the user retries it. */
  editProminent?: boolean;
}

/**
 * Complete presentation of one durable conversation turn. Callers provide
 * navigation callbacks; citations, workbook anchors, attachments, results,
 * run activity, speech, and Markdown stay encapsulated here.
 */
export function TurnView({
  turn,
  onOpenCitation,
  onOpenFile,
  onOpenInWorkbench,
  workbenchHandoffText,
  onOpenAnchor,
  anchorLiveValue,
  onContinueInWork,
  onApprovePlan,
  onEditPlan,
  onEdit,
  editProminent = false,
}: TurnViewProps) {
  const continueInWorkAction =
    onContinueInWork && turn.status !== 'running' ? (
      <button
        type="button"
        data-testid="gr-continue-in-work"
        onClick={onContinueInWork}
        className="mt-1 inline-flex items-center gap-1 self-start rounded-md border border-border bg-control px-2 py-1 text-xs text-muted-foreground transition-colors hover:bg-control-hover hover:text-foreground"
      >
        Build this in Work mode
      </button>
    ) : null;
  const approvePlanAction =
    onApprovePlan && turn.status !== 'running' ? (
      <button
        type="button"
        data-testid="plan-approve-execute"
        onClick={onApprovePlan}
        className="mt-2 inline-flex h-8 items-center gap-1 self-start rounded-md bg-primary px-3 text-xs font-medium text-primary-foreground transition-colors hover:bg-primary/90"
      >
        Implement
      </button>
    ) : null;
  if (turn.role === 'user') {
    return (
      <div
        className="group/user-turn relative self-end max-w-[min(100%,52rem)] rounded-lg bg-background-tertiary/80 px-4 py-2 text-sm text-foreground"
        data-testid="conversation-user-turn"
      >
        {onEdit && (
          <button
            type="button"
            onClick={onEdit}
            data-testid="edit-user-turn"
            title="Edit and re-send this message"
            aria-label="Edit and re-send this message"
            className={cn(
              'absolute -left-2 top-1 inline-flex h-7 w-7 -translate-x-full items-center justify-center rounded-md border border-border bg-background-tertiary text-muted-foreground transition hover:border-accent hover:text-accent',
              editProminent
                ? 'opacity-100'
                : 'opacity-0 focus-visible:opacity-100 group-hover/user-turn:opacity-100'
            )}
          >
            <Pencil className="h-3.5 w-3.5" />
          </button>
        )}
        <MarkdownText content={turn.displayLabel ?? turn.content} className="space-y-1 leading-normal" />
        <UserTurnAttachmentChips turnId={turn.id} />
      </div>
    );
  }
  if (turn.role === 'agent') {
    if (turn.result) {
      const speechText = turn.result.kind === 'gr' ? turn.result.analysis.answer : null;
      if (!speechText) {
        const card = (
          <ConversationResult
            turn={turn}
            onOpenCitation={onOpenCitation}
            onOpenFile={onOpenFile}
            onOpenInWorkbench={onOpenInWorkbench}
            workbenchHandoffText={workbenchHandoffText}
            onOpenAnchor={onOpenAnchor}
            anchorLiveValue={anchorLiveValue}
          />
        );
        if (turn.result.kind === 'visual_plan' && approvePlanAction) {
          return (
            <div className="flex w-full max-w-4xl flex-col self-start">
              {card}
              <div className="flex items-center gap-2">
                {approvePlanAction}
                {onEditPlan && (
                  <button type="button" onClick={onEditPlan} data-testid="plan-edit"
                    className="mt-2 inline-flex h-8 items-center gap-1.5 rounded-md border border-border bg-control px-3 text-xs font-medium text-foreground-secondary transition-colors hover:bg-control-hover hover:text-foreground">
                    <Pencil className="h-3.5 w-3.5" aria-hidden />
                    Edit plan
                  </button>
                )}
              </div>
            </div>
          );
        }
        return card;
      }
      return (
        <div className="group/agent-turn relative flex flex-col self-start w-full max-w-4xl pr-9">
          <ConversationResult turn={turn} onOpenCitation={onOpenCitation} />
          {continueInWorkAction}
          <SpeakResponseButton
            responseId={turn.id}
            text={speechText}
            className="absolute right-0 top-0 opacity-60 transition-opacity group-hover/agent-turn:opacity-100 focus-visible:opacity-100"
          />
        </div>
      );
    }
    if (turn.grAnalysis) {
      return (
        <div className="group/agent-turn relative flex flex-col self-start w-full max-w-4xl pr-9">
          <ConversationResult
            turn={{
              ...turn,
              result: {
                kind: 'gr',
                projectId: null,
                analysis: turn.grAnalysis,
              },
            }}
            onOpenCitation={onOpenCitation}
          />
          {continueInWorkAction}
          <SpeakResponseButton
            responseId={turn.id}
            text={turn.grAnalysis.answer}
            className="absolute right-0 top-0 opacity-60 transition-opacity group-hover/agent-turn:opacity-100 focus-visible:opacity-100"
          />
        </div>
      );
    }
    if (turn.content.trim().length === 0) return null;
    const citedTokens = tokenizeCitedAnswer(
      turn.content,
      (turn.citations ?? []).map((citation) => citation.id),
    );
    const showSourcesRow = Boolean(turn.citations?.length) &&
      !citedTokens.some((token) => token.kind === 'citation');
    return (
      <div className="group/agent-turn relative self-start w-full max-w-4xl px-1 py-1 pr-9 text-sm text-foreground">
        <MarkdownText
          content={turn.content}
          renderInline={(text, context) =>
            renderInlineMessageText(
              text,
              turn.citations,
              onOpenCitation,
              onOpenFile,
              context,
              turn.anchors,
              onOpenAnchor,
              anchorLiveValue,
              turn.anchorsPending === true,
            )
          }
          renderAfterBlock={(block) => (
            <SpreadsheetCitationFootnote
              references={spreadsheetCitationReferencesForBlock(block, turn.citations ?? [])}
              onOpenCitation={onOpenCitation}
            />
          )}
        />
        {showSourcesRow && (
          <CitationSourcesRow citations={turn.citations ?? []} onOpenCitation={onOpenCitation} />
        )}
        <SpeakResponseButton
          responseId={turn.id}
          text={turn.content}
          className="absolute right-0 top-0 opacity-60 transition-opacity group-hover/agent-turn:opacity-100 focus-visible:opacity-100"
        />
      </div>
    );
  }

  if (turn.status === 'running' || turn.status === 'done' || turn.status === 'failed') {
    if (turn.runLog) {
      return <RunActivityDisclosure turn={turn} />;
    }
    const hasContent = turn.content.trim().length > 0;
    if (!hasContent) return null;
    const Icon =
      turn.status === 'running'
        ? Loader2
        : turn.status === 'failed'
          ? AlertTriangle
          : CheckCircle2;
    return (
      <div
        className="self-start inline-flex max-w-3xl items-center gap-2 rounded-md border border-border bg-background-secondary px-3 py-2 text-xs text-foreground-secondary"
        title={turn.content}
        aria-label={turn.content}
      >
        <Icon className={cn(
          'h-3.5 w-3.5 shrink-0',
          turn.status === 'running' && 'animate-spin text-primary',
          turn.status === 'done' && 'text-status-green',
          turn.status === 'failed' && 'text-destructive'
        )} />
        <span className="min-w-0 truncate">{turn.content}</span>
      </div>
    );
  }

  if (turn.content.trim().length === 0) return null;
  return <div className="self-center text-xs text-muted-foreground">{turn.content}</div>;
}
