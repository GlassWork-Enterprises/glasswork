import type { ArtifactVersionRecord } from '@/lib/ipc/artifacts';
import type { ConversationCitation, GrAnalysis } from '@/lib/ipc/research';
import { useMemo, useState, type ReactNode } from 'react';
import {
  AlertTriangle,
  Check,
  FileDiff,
  FileText,
  Loader2,
  Pin,
} from 'lucide-react';
import {
  MarkdownText,
  renderInlineMarkdown,
  type MarkdownRenderContext,
  type WorkbenchHandoffText,
} from '@/components/common/markdownText';
import { Tooltip, TooltipContent, TooltipProvider, TooltipTrigger } from '@/components/ui/tooltip';
import { renderInlineMessageText } from './anchoredMessageText';
import { VisualPlanPreview } from '@/components/output/VisualPlanPreview';
import { ArtifactDisplay } from '@/components/artifacts/ArtifactDisplay';
import { FileChip } from '@/components/common/FileChip';
import { AttachmentImageThumb } from './AttachmentImage';
import { OutputFilePreview } from './OutputFilePreview';
import { CitationChip, CitationSourcesRow } from './CitationChip';
import {
  isSpreadsheetCitation,
  isSpreadsheetFootnoteBlock,
  spreadsheetCitationReferences,
  spreadsheetCitationReferencesForBlock,
  SpreadsheetCitationFootnote,
} from './SpreadsheetCitationFootnote';
import {
  citationAnchorLabel,
  citationNumbersFromTokens,
  tokenizeCitedAnswer,
  visibleCitationAnchorLabel,
} from '@/lib/citations';
import { changedFileDiff } from '@/lib/changedFileDiff';
import {
  artifactWorkbenchHandoff,
  buildVersionedArtifactCheckpoint,
} from '@/lib/artifactCheckpoints';
import { fileExtension, openFile, resolveProjectFilePath } from '@/lib/fileOpen';
import { outputSuggestsPendingImport } from '@/lib/grAnswerGuards';
import { outputPreviewKind } from '@/lib/outputPreview';
import { cn } from '@/lib/utils';
import { useGrStore } from '@/stores/grStore';
import { useNavigationStore } from '@/stores/navigationStore';
import { outputProjectKey, outputTabId, useOutputTabsStore } from '@/stores/outputTabsStore';
import { showError, showSuccess } from '@/lib/toast';
import type { ResolvedAnchor, WorkroomTurn, WorkroomTurnResult } from '@/stores/surfaceSessionStore';

interface ConversationResultProps {
  turn: WorkroomTurn;
  onOpenCitation?: (citation: ConversationCitation, claim?: string | null) => void;
  /** Surface's file opener for TEXT checkpoint files (in-app preview);
   * binary/office chips open via the OS route regardless. */
  onOpenFile?: (path: string) => void | Promise<void>;
  onOpenInWorkbench?: (path: string, modelId?: string | null) => void | Promise<void>;
  workbenchHandoffText?: WorkbenchHandoffText;
  onOpenAnchor?: (anchor: ResolvedAnchor) => void;
  anchorLiveValue?: (anchor: ResolvedAnchor) => string | null;
}

function diffPreviewLines(diff: string, maxLines = 18): string[] {
  const lines = diff.split('\n').filter((line, index, all) => line.length > 0 || index < all.length - 1);
  const hunkIndex = lines.findIndex((line) => line.startsWith('@@'));
  const start = hunkIndex >= 2 ? hunkIndex - 2 : Math.max(hunkIndex, 0);
  return lines.slice(start, start + maxLines);
}

function diffLineTone(line: string): string {
  if (line.startsWith('+++') || line.startsWith('---') || line.startsWith('diff --git') || line.startsWith('index ')) {
    return 'text-muted-foreground';
  }
  if (line.startsWith('@@')) {
    return 'text-cyan-300';
  }
  if (line.startsWith('+')) {
    return 'bg-green-500/10 text-green-300';
  }
  if (line.startsWith('-')) {
    return 'bg-red-500/10 text-red-300';
  }
  return 'text-foreground-secondary';
}

function noteTitleForAnalysis(analysis: GrAnalysis): string {
  const query = analysis.query.trim().replace(/\s+/g, ' ');
  const title = query || 'Grounded answer';
  return title.length > 84 ? `${title.slice(0, 81).trim()}...` : title;
}

interface NoteSourceGroup {
  key: string;
  title: string;
  order: number;
  numbers: number[];
  anchors: string[];
  excerpt?: string;
}

function noteCitationOrder(
  citation: ConversationCitation,
  citationNumbers: Map<string, number>
): number {
  return citationNumbers.get(citation.id) ?? Number.MAX_SAFE_INTEGER;
}

function groupCitationsForNote(
  citations: ConversationCitation[],
  citationNumbers: Map<string, number>
): NoteSourceGroup[] {
  const groups = new Map<string, NoteSourceGroup>();
  citations.forEach((citation) => {
    const key = citation.sourceId || citation.sourceTitle || citation.sourceRefId || citation.id;
    const number = citationNumbers.get(citation.id);
    const anchor = visibleCitationAnchorLabel(citation);
    const existing = groups.get(key);
    const group = existing ?? {
      key,
      title: citation.sourceTitle ?? 'Source',
      order: noteCitationOrder(citation, citationNumbers),
      numbers: [],
      anchors: [],
    };

    if (number && !group.numbers.includes(number)) {
      group.numbers.push(number);
    }
    if (anchor && !group.anchors.includes(anchor)) {
      group.anchors.push(anchor);
    }
    if (!group.excerpt && citation.excerpt) {
      group.excerpt = citation.excerpt;
    }
    group.order = Math.min(group.order, noteCitationOrder(citation, citationNumbers));
    groups.set(key, group);
  });

  return [...groups.values()].sort((a, b) => a.order - b.order);
}

function noteBodyForAnalysis(
  analysis: GrAnalysis,
  citationTokens: ReturnType<typeof tokenizeCitedAnswer>,
  citationNumbers: Map<string, number>
): string {
  const answer = citationTokens
    .map((token) => {
      if (token.kind !== 'citation') return token.value;
      return token.label ? `[${token.label}]` : '';
    })
    .join('')
    .trim();
  const sourceGroups = groupCitationsForNote(analysis.citations, citationNumbers);
  if (sourceGroups.length === 0) return answer;

  const sources = sourceGroups
    .map((group, index) => {
      const anchors = group.anchors.length > 0 ? `, ${group.anchors.join(', ')}` : '';
      const numbers =
        group.numbers.length > 0
          ? ` [${[...group.numbers].sort((a, b) => a - b).join(', ')}]`
          : '';
      const heading = `${index + 1}. ${group.title}${anchors}${numbers}`;
      return group.excerpt ? `${heading}\n${group.excerpt}` : heading;
    })
    .join('\n\n');

  return `${answer}\n\n## Sources\n\n${sources}`;
}

function stableHash(value: string): string {
  let hash = 5381;
  for (let index = 0; index < value.length; index += 1) {
    hash = ((hash << 5) + hash) ^ value.charCodeAt(index);
  }
  return (hash >>> 0).toString(36);
}

function groundedNotePageId(projectId: string, threadKey: string): string {
  return `kp_grounded_${stableHash(`${projectId}:${threadKey}`)}`;
}

function appendNoteBody(existingBody: string | undefined, nextBody: string): string {
  const existing = existingBody?.trim();
  const next = nextBody.trim();
  if (!existing) return next;
  if (!next || existing.includes(next)) return existing;
  return `${existing}\n\n---\n\n${next}`;
}

type ResultOfKind<Kind extends WorkroomTurnResult['kind']> = Extract<
  WorkroomTurnResult,
  { kind: Kind }
>;

function ChangesResultPart({ result }: { result: ResultOfKind<'changes'> }) {
  const [previewCache, setPreviewCache] = useState(() => new Map<string, string | null>());
  const [previewLoadingPath, setPreviewLoadingPath] = useState<string | null>(null);
  const changedCount = result.changedFiles.length;

  const ensurePreviewLoaded = async (path: string) => {
    if (!result.cwd || previewCache.has(path) || previewLoadingPath === path) return;
    setPreviewLoadingPath(path);
    try {
      const diff = await changedFileDiff(result.cwd, path, result.baseHead);
      setPreviewCache((current) => new Map(current).set(path, diff));
    } catch {
      setPreviewCache((current) => new Map(current).set(path, null));
    } finally {
      setPreviewLoadingPath((current) => (current === path ? null : current));
    }
  };

  return (
    <section className="self-start w-full max-w-4xl rounded-lg border border-border bg-card p-4">
      <div className="flex items-start justify-between gap-3">
        <div>
          <div className="flex items-center gap-2 text-sm font-medium">
            <FileDiff className="h-4 w-4 text-primary" />
            Local changes ready to review
          </div>
          <div className="mt-1 text-xs text-muted-foreground">
            {changedCount} file{changedCount === 1 ? '' : 's'} changed in this run.
          </div>
        </div>
      </div>
      {changedCount > 0 && (
        <TooltipProvider delayDuration={150}>
          <div className="mt-3 space-y-2">
            {result.changedFiles.slice(0, 5).map((file) => (
              <Tooltip
                key={file.path}
                onOpenChange={(open) => {
                  if (open) void ensurePreviewLoaded(file.path);
                }}
              >
                <TooltipTrigger asChild>
                  <div className="flex w-full items-center justify-between gap-3 rounded-md border border-border bg-background-secondary px-3 py-2 text-left text-xs transition-colors hover:bg-background-hover">
                    <div className="min-w-0">
                      <div className="truncate font-medium">{file.path}</div>
                      <div className="mt-1 text-muted-foreground">
                        {file.originalPath ? `${file.status} from ${file.originalPath}` : file.status}
                      </div>
                    </div>
                    <div className="shrink-0 text-right">
                      <div className="text-muted-foreground">+{file.additions} / -{file.deletions}</div>
                      <div className="mt-1 text-[10px] text-muted-foreground">Hover to preview</div>
                    </div>
                  </div>
                </TooltipTrigger>
                <TooltipContent side="bottom" align="start" className="w-[min(80vw,42rem)] border-border bg-background-secondary p-0">
                  <div className="border-b border-border px-3 py-2">
                    <div className="truncate text-xs font-medium text-foreground">{file.path}</div>
                    <div className="mt-1 text-[11px] text-muted-foreground">
                      {file.status} · +{file.additions} / -{file.deletions}
                    </div>
                  </div>
                  <div className="max-h-80 overflow-auto p-3">
                    {previewLoadingPath === file.path && !previewCache.has(file.path) ? (
                      <div className="text-xs text-muted-foreground">Loading diff preview…</div>
                    ) : previewCache.get(file.path) ? (
                      <pre className="space-y-0.5 whitespace-pre-wrap break-words text-[11px] leading-5">
                        {diffPreviewLines(previewCache.get(file.path)!).map((line, index) => (
                          <div
                            key={`${file.path}:${index}:${line}`}
                            className={cn('rounded-sm px-1.5 py-0.5 font-mono', diffLineTone(line))}
                          >
                            {line || ' '}
                          </div>
                        ))}
                      </pre>
                    ) : (
                      <div className="text-xs text-muted-foreground">
                        Diff preview unavailable.
                      </div>
                    )}
                  </div>
                </TooltipContent>
              </Tooltip>
            ))}
            {changedCount > 5 && (
              <div className="text-xs text-muted-foreground">
                {changedCount - 5} more file{changedCount - 5 === 1 ? '' : 's'} in the review panel.
              </div>
            )}
          </div>
        </TooltipProvider>
      )}
    </section>
  );
}

function ArtifactResultPart({
  result,
  onOpenCitation,
}: {
  result: ResultOfKind<'artifact'>;
  onOpenCitation?: (citation: ConversationCitation, claim?: string | null) => void;
}) {
  const spreadsheetReferences =
    result.artifact.kind === 'spreadsheet' || result.artifact.kind === 'chart'
      ? spreadsheetCitationReferences(result.citations ?? [])
      : [];
  const spreadsheetReferenceIds = new Set(
    spreadsheetReferences.map(({ citation }) => citation.id),
  );
  const remainingCitations = (result.citations ?? []).filter(
    (citation) => !spreadsheetReferenceIds.has(citation.id),
  );
  return (
    <section className="self-start w-full max-w-4xl rounded-lg border border-border bg-card p-4">
      <div className="mb-3 flex items-center gap-2 text-sm font-medium">
        <FileText className="h-4 w-4 text-primary" />
        Generated document
      </div>
      <ArtifactDisplay content={result.artifact} className="border-0 bg-transparent" />
      <SpreadsheetCitationFootnote
        references={spreadsheetReferences}
        onOpenCitation={onOpenCitation}
      />
      {remainingCitations.length > 0 && (
        <div className="mt-3 flex flex-wrap gap-2">
          {remainingCitations.slice(0, 6).map((citation, index) => (
            <button
              key={citation.id}
              type="button"
              className="inline-flex max-w-full items-center gap-1 rounded-sm border border-border bg-background px-2 py-1 text-[11px] hover:bg-background-hover"
              onClick={() => onOpenCitation?.(citation)}
              title={`${citation.sourceTitle ?? 'Source'} · ${citationAnchorLabel(citation)}`}
            >
              <span className="font-medium text-primary">[{index + 1}]</span>
              <span className="truncate">{citation.sourceTitle ?? 'Source'}</span>
            </button>
          ))}
        </div>
      )}
    </section>
  );
}

interface ArtifactVersionActions {
  onOpenFile?: (path: string) => void | Promise<void>;
  onOpenInWorkbench?: (path: string, modelId?: string | null) => void | Promise<void>;
  workbenchHandoffText?: WorkbenchHandoffText;
}

function ArtifactVersionsResultPart({
  result,
  ...actions
}: ArtifactVersionActions & { result: ResultOfKind<'artifact_versions'> }) {
  const activeProjectId = useNavigationStore((state) => state.activeProjectId.workroom);
  const projectId = result.projectId ?? activeProjectId;
  const previewed = result.versions.filter((version) => outputPreviewKind(version.path));
  const files = result.versions.filter((version) => !outputPreviewKind(version.path));
  // The chip's own rule: Workbench for a run-recorded output it can open,
  // otherwise the OS (or the surface's text preview).
  const openVersion = (version: ArtifactVersionRecord) => {
    const handoff = artifactWorkbenchHandoff(version);
    return handoff && actions.onOpenInWorkbench
      ? actions.onOpenInWorkbench(version.path, handoff.modelId)
      : openFile(version.path, { projectId, openTextPreview: actions.onOpenFile });
  };
  return (
    <div
      className="self-start flex w-full max-w-4xl flex-col items-start gap-1.5"
      data-testid="artifact-checkpoint-chips"
    >
      {/* Images, PDFs, Word documents and workbooks show as pictures, side
          by side, so a run's outputs can be judged and compared without
          leaving the thread. */}
      {previewed.length > 0 && (
        <div className="flex max-w-full flex-wrap items-start gap-3">
          {previewed.map((version) => {
            const kind = outputPreviewKind(version.path);
            const path = resolveProjectFilePath(version.path, projectId);
            const inWorkbench = Boolean(artifactWorkbenchHandoff(version) && actions.onOpenInWorkbench);
            return (
              <div key={version.id} className="flex w-60 flex-col gap-1">
                {kind === 'image' ? (
                  <AttachmentImageThumb
                    source={{
                      kind: 'file',
                      path,
                      mime: fileExtension(version.path) === 'png' ? 'image/png' : 'image/jpeg',
                    }}
                    label={version.title}
                    size="lg"
                    className="w-full"
                    testId="artifact-output-image"
                  />
                ) : kind ? (
                  <OutputFilePreview
                    kind={kind}
                    path={path}
                    label={version.title}
                    previewText={version.previewText}
                    onOpen={() => openVersion(version)}
                    openTitle={inWorkbench ? `Open ${version.title} in Workbench` : `Open ${version.title}`}
                  />
                ) : null}
                <ArtifactVersionChipRow version={version} projectId={projectId} {...actions} />
              </div>
            );
          })}
        </div>
      )}
      {files.map((version) => (
        <ArtifactVersionChipRow key={version.id} version={version} projectId={projectId} {...actions} />
      ))}
    </div>
  );
}

function ArtifactVersionChipRow({
  version,
  projectId,
  onOpenFile,
  onOpenInWorkbench,
  workbenchHandoffText,
}: ArtifactVersionActions & { version: ArtifactVersionRecord; projectId: string | null }) {
  const item = buildVersionedArtifactCheckpoint(version);
  const handoff = artifactWorkbenchHandoff(version);
  const handoffText = workbenchHandoffText?.(item.path);
  return (
    <div className="flex max-w-full flex-wrap items-center gap-1.5">
      <FileChip
        path={item.path}
        label={item.title}
        projectId={projectId}
        onOpen={handoff && onOpenInWorkbench
          ? (path) => onOpenInWorkbench(path, handoff.modelId)
          : undefined}
        openLabel={handoff && onOpenInWorkbench ? handoffText?.label : undefined}
        openTitle={handoff && onOpenInWorkbench
          ? handoffText?.title ?? `Open ${item.path} in Workbench`
          : undefined}
        onOpenTextPreview={onOpenFile}
      />
      {item.versionNumber != null && (
        <span className="text-[10px] text-muted-foreground">
          v{String(item.versionNumber).padStart(2, '0')}
        </span>
      )}
    </div>
  );
}

function VisualPlanResultPart({ turn, onOpenCitation, onOpenFile, onOpenAnchor, anchorLiveValue }: ConversationResultProps) {
  if (turn.result?.kind !== 'visual_plan') return null;
  const result = turn.result;
  const citations = turn.citations ?? [];
  return (
    <section className="self-start w-full max-w-[76ch] px-1 py-1" data-testid="conversation-plan">
      {/^\s*</.test(result.mdx) ? (
        <VisualPlanPreview tab={{ ...result, id: 'saved-plan', surfaceId: 'workroom', createdAt: 0, updatedAt: 0 }} />
      ) : <MarkdownText content={result.mdx} className="space-y-3 text-sm leading-6 text-foreground-secondary [&_li+li]:mt-3 [&_li_ul]:mt-2 [&_li_ol]:mt-2"
        renderInline={(text, context) => renderInlineMessageText(text, citations, onOpenCitation, onOpenFile, context, turn.anchors, onOpenAnchor, anchorLiveValue, turn.anchorsPending === true)} />}
      {citations.length > 0 && <CitationSourcesRow citations={citations} onOpenCitation={onOpenCitation} />}
    </section>
  );
}

function GroundedAnswerResultPart({
  result,
  turn,
  onOpenCitation,
}: {
  result: ResultOfKind<'gr'>;
  turn: WorkroomTurn;
  onOpenCitation?: (citation: ConversationCitation, claim?: string | null) => void;
}) {
  const savePage = useGrStore((state) => state.savePage);
  const snapshots = useGrStore((state) => state.snapshots);
  const activeProjectId = useNavigationStore((state) => state.activeProjectId.workroom);
  const openOutputTab = useOutputTabsStore((state) => state.openTab);
  const [savingNote, setSavingNote] = useState(false);
  const [savedNoteId, setSavedNoteId] = useState<string | null>(null);
  const { analysis } = result;

  const citationTokens = useMemo(
    () => tokenizeCitedAnswer(
      analysis.answer,
      analysis.citations.map((citation) => citation.id),
    ),
    [analysis],
  );
  const citationNumbers = useMemo(
    () => citationNumbersFromTokens(
      citationTokens,
      analysis.citations.map((citation) => citation.id),
    ),
    [analysis.citations, citationTokens],
  );

  const saveAnswerToNote = async () => {
    const projectId = result.projectId ?? activeProjectId;
    if (!projectId || savingNote) return;
    setSavingNote(true);
    try {
      if (outputSuggestsPendingImport(analysis.answer)) {
        throw new Error('Grounded Research has not produced a source-grounded answer yet.');
      }
      const pageId = groundedNotePageId(projectId, turn.threadKey);
      const existingPage = snapshots[projectId]?.pages.find((page) => page.id === pageId);
      const title = existingPage?.title ?? noteTitleForAnalysis(analysis);
      const nextBody = noteBodyForAnalysis(analysis, citationTokens, citationNumbers);
      const body = appendNoteBody(existingPage?.body, nextBody);
      const page = await savePage(projectId, pageId, title, body);
      openOutputTab(outputProjectKey('workroom', projectId), {
        id: outputTabId('notebook', page.id),
        surfaceId: 'workroom',
        projectId,
        kind: 'notebook',
        title: page.title,
        artifact: {
          kind: 'document',
          title: page.title,
          body: page.body,
        },
      });
      setSavedNoteId(page.id);
      showSuccess('Saved to note');
    } catch (error) {
      showError(error instanceof Error ? error : new Error(String(error)), 'Could not save note');
    } finally {
      setSavingNote(false);
    }
  };

  const renderInline = (text: string, context?: MarkdownRenderContext): ReactNode => {
    const tokens = tokenizeCitedAnswer(text, analysis.citations.map((citation) => citation.id));
    return tokens.map((token, index) => {
      if (token.kind !== 'citation') {
        return <span key={`${token.value}-${index}`}>{renderInlineMarkdown(token.value)}</span>;
      }
      const citation = analysis.citations.find((entry) => entry.id === token.citationId);
      if (!citation) return null;
      if (
        context &&
        isSpreadsheetFootnoteBlock(context.block) &&
        isSpreadsheetCitation(citation)
      ) return null;
      const persistedCitation = turn.citations?.find((entry) =>
        entry.id === citation.id || entry.metadata?.originalCitationId === citation.id
      ) ?? citation;
      const label = /^\d+$/.test(token.label ?? '')
        ? String(citationNumbers.get(citation.id) ?? token.label)
        : token.label ?? token.value;
      return (
        <CitationChip
          key={`${token.value}-${index}`}
          label={label}
          citation={citation}
          onOpen={() => onOpenCitation?.(persistedCitation)}
        />
      );
    });
  };

  const pendingGroundedAnswer = outputSuggestsPendingImport(analysis.answer);
  return (
    <section className="self-start w-full max-w-4xl px-1 py-1">
      {analysis.modelSubstitutedFor && (
        // Saved by builds that let another provider answer when the
        // configured one was unusable (before 2026-10-25). It stays visible:
        // an answer the reader believes came from their frontier model may
        // have come from a small local one.
        <div
          className="mb-3 flex items-start gap-2 rounded border border-status-yellow/40 bg-status-yellow/10 px-3 py-2 text-xs text-status-yellow"
          data-testid="gr-model-substitution-notice"
        >
          <AlertTriangle className="mt-0.5 h-3.5 w-3.5 shrink-0" />
          <span>
            Answered by <strong>{analysis.answeredBy}</strong> because{' '}
            <strong>{analysis.modelSubstitutedFor}</strong> was unavailable.
          </span>
        </div>
      )}
      {analysis.answerCheckFailed && (
        <div
          className="mb-3 flex items-start gap-2 rounded border border-status-yellow/40 bg-status-yellow/10 px-3 py-2 text-xs text-status-yellow"
          data-testid="gr-answer-check-notice"
        >
          <AlertTriangle className="mt-0.5 h-3.5 w-3.5 shrink-0" />
          <span>
            The answer check did not finish, so this shows passages from your sources instead of a
            written answer.
          </span>
        </div>
      )}
      <MarkdownText
        content={analysis.answer}
        className="text-sm leading-7 text-foreground-secondary"
        renderInline={renderInline}
        renderAfterBlock={(block) => (
          <SpreadsheetCitationFootnote
            references={spreadsheetCitationReferencesForBlock(block, analysis.citations)}
            onOpenCitation={onOpenCitation ? (citation) => {
              const persistedCitation = turn.citations?.find((entry) =>
                entry.id === citation.id || entry.metadata?.originalCitationId === citation.id
              ) ?? citation;
              onOpenCitation(persistedCitation);
            } : undefined}
          />
        )}
      />
      <div className="mt-4 flex items-center gap-2 text-xs text-muted-foreground">
        <button
          type="button"
          className="inline-flex h-8 items-center gap-2 rounded-full border border-border bg-background px-3 text-xs font-medium hover:bg-background-hover disabled:cursor-not-allowed disabled:opacity-70"
          onClick={() => void saveAnswerToNote()}
          disabled={savingNote || Boolean(savedNoteId) || pendingGroundedAnswer}
          title={pendingGroundedAnswer ? 'Wait for a source-grounded answer before saving.' : undefined}
        >
          {savingNote ? (
            <Loader2 className="h-3.5 w-3.5 animate-spin" />
          ) : savedNoteId ? (
            <Check className="h-3.5 w-3.5" />
          ) : (
            <Pin className="h-3.5 w-3.5" />
          )}
          {savedNoteId ? 'Saved to note' : 'Save to note'}
        </button>
      </div>
    </section>
  );
}

export function ConversationResult({
  turn,
  onOpenCitation,
  onOpenFile,
  onOpenInWorkbench,
  workbenchHandoffText,
  onOpenAnchor,
  anchorLiveValue,
}: ConversationResultProps) {
  const result = turn.result;

  if (!result) return null;

  if (result.kind === 'changes') {
    return <ChangesResultPart result={result} />;
  }

  if (result.kind === 'artifact') {
    return <ArtifactResultPart result={result} onOpenCitation={onOpenCitation} />;
  }

  if (result.kind === 'artifact_versions') {
    return (
      <ArtifactVersionsResultPart
        result={result}
        onOpenFile={onOpenFile}
        onOpenInWorkbench={onOpenInWorkbench}
        workbenchHandoffText={workbenchHandoffText}
      />
    );
  }

  if (result.kind === 'visual_plan') {
    return (
      <VisualPlanResultPart
        onOpenFile={onOpenFile}
        turn={turn}
        onOpenAnchor={onOpenAnchor}
        anchorLiveValue={anchorLiveValue}
        onOpenCitation={onOpenCitation}
      />
    );
  }

  if (result.kind !== 'gr') {
    return (
      <section className="self-start w-full max-w-4xl rounded-md border border-amber-500/40 bg-background-secondary p-3 text-xs text-amber-100">
        Unsupported conversation result: {String((result as { kind?: unknown }).kind ?? 'unknown')}
      </section>
    );
  }

  return (
    <GroundedAnswerResultPart
      result={result}
      turn={turn}
      onOpenCitation={onOpenCitation}
    />
  );
}
