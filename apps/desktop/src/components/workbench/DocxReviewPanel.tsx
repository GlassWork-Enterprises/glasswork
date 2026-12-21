import { Check, ChevronRight, GitCompareArrows, MessageSquare, Reply, RotateCcw, Trash2, X } from 'lucide-react';
import { useMemo, useState } from 'react';
import { Button } from '@/components/ui/button';
import {
  Select,
  SelectContent,
  SelectItem,
  SelectTrigger,
  SelectValue,
} from '@/components/ui/select';
import { Tabs, TabsContent, TabsList, TabsTrigger } from '@/components/ui/tabs';
import { Textarea } from '@/components/ui/textarea';
import type { DocxAnchor } from '@/lib/artifactAnchors';
import {
  type DocxCommentThread,
  docxParagraphLabel,
  docxReviewPanelModel,
  filterDocxReviewParagraphs,
  paragraphReviewAnchor,
} from '@/lib/docxReviewPanelModel';
import type { DocxReviewAction } from '@/lib/glassDocxTransactions';
import type { DocxChangeIdentity, DocxChangeKind, GlassDocxOpenResponse } from '@/lib/ipc/glassDocx';
import { cn } from '@/lib/utils';

export interface DocxReviewPanelProps {
  descriptor: GlassDocxOpenResponse;
  mode: 'comments' | 'changes';
  onModeChange: (mode: 'comments' | 'changes') => void;
  onReveal: (anchor: DocxAnchor) => void;
  onReview: (action: DocxReviewAction, byAuthor: string | null, scope?: DocxAnchor | null) => void;
  reviewBlocker: string | null;
  onResolveChange?: (identity: DocxChangeIdentity, action: 'accept' | 'reject') => void;
  onDeleteComment?: (id: string) => void;
  onReply?: (parentId: string, text: string) => Promise<boolean>;
  onSetResolved?: (commentId: string, resolved: boolean) => void;
  commentBlocker?: string | null;
  onClose: () => void;
}

const CHANGE_LABELS: Record<DocxChangeKind, string> = {
  inserted: 'Inserted',
  deleted: 'Deleted',
  moved_from: 'Moved from',
  moved_to: 'Moved to',
};

export function DocxReviewPanel({
  descriptor,
  mode,
  onModeChange,
  onReveal,
  onReview,
  onResolveChange,
  reviewBlocker,
  onDeleteComment,
  onReply,
  onSetResolved,
  commentBlocker,
  onClose,
}: DocxReviewPanelProps) {
  const model = useMemo(
    () => docxReviewPanelModel(descriptor.paragraphs, descriptor.comments),
    [descriptor.paragraphs, descriptor.comments]
  );
  const [authorFilter, setAuthorFilter] = useState<string | null>(null);
  const exactChanges = descriptor.trackedChanges ?? [];
  const authors = [...new Set([...model.authors, ...exactChanges.flatMap((change) => change.authors)])].sort((a, b) => a.localeCompare(b));
  const author = authorFilter !== null && authors.includes(authorFilter) ? authorFilter : null;
  const shownChanges = exactChanges.filter((change) => author === null || change.authors.includes(author));
  const paragraphs = useMemo(
    () => filterDocxReviewParagraphs(model.paragraphs, author),
    [model.paragraphs, author]
  );
  const shownTextEntryCount = paragraphs.reduce((count, entry) => count + entry.entries.length, 0);
  const blocker = reviewBlocker ?? (!descriptor.capabilities.review
    ? 'Review is unavailable for this document.' : null);
  const threadWarning = descriptor.commentThreadWarning ?? model.commentThreadWarning;
  const deleteBlocker = commentBlocker ?? threadWarning ?? (!descriptor.capabilities.edits
    ? 'Comment editing is unavailable for this document.' : null);
  // Adding and deleting work in any format; the core refuses replies and
  // resolve/reopen outside Word 2013+ format, and says so before any edit.
  const threadBlocker = deleteBlocker
    ?? descriptor.limitations.find((entry) => entry.code === 'legacy_comment_compatibility')?.detail ?? null;

  return (
    <aside
      aria-label="Document review"
      data-testid="glass-docx-review-panel"
      className="flex min-h-0 w-80 shrink-0 flex-col border-l border-border bg-background-secondary/70"
      onKeyDown={(event) => {
        if (event.key === 'Escape') {
          event.stopPropagation();
          onClose();
        }
      }}
    >
      <Tabs
        value={mode}
        onValueChange={(value) => onModeChange(value as 'comments' | 'changes')}
        className="flex min-h-0 flex-1 flex-col"
      >
        <div className="flex h-10 shrink-0 items-center gap-1 border-b border-border px-2">
          <TabsList aria-label="Document review" className="h-8 min-w-0 flex-1 bg-transparent p-0">
            <TabsTrigger value="comments" className="min-w-0 flex-1 gap-1.5 px-2 py-1.5 text-xs">
              <MessageSquare aria-hidden className="h-3.5 w-3.5 shrink-0" />
              Comments <span className="text-muted-foreground">{descriptor.structure.commentCount}</span>
            </TabsTrigger>
            <TabsTrigger value="changes" className="min-w-0 flex-1 gap-1.5 px-2 py-1.5 text-xs">
              <GitCompareArrows aria-hidden className="h-3.5 w-3.5 shrink-0" />
              Changes <span className="text-muted-foreground">{descriptor.structure.trackedChangeCount}</span>
            </TabsTrigger>
          </TabsList>
          <button
            type="button"
            aria-label="Close document review"
            title="Close document review"
            onClick={onClose}
            className="inline-flex h-7 w-7 shrink-0 items-center justify-center rounded text-muted-foreground hover:bg-background-hover hover:text-foreground focus-visible:outline-none focus-visible:ring-1 focus-visible:ring-primary"
          >
            <X aria-hidden className="h-3.5 w-3.5" />
          </button>
        </div>

        <TabsContent value="comments" className="m-0 min-h-0 flex-1 overflow-y-auto">
          {threadWarning && (
            <p className="border-b border-border px-3 py-3 text-[11px] leading-relaxed text-status-yellow" role="status">
              Comment records are shown without thread controls: {threadWarning}
            </p>
          )}
          {model.comments.length === 0 ? (
            <p className="px-4 py-6 text-xs text-muted-foreground">No comments in this document.</p>
          ) : (
            <ul className="divide-y divide-border" aria-label={threadWarning ? 'Comment records' : 'Document comments'}>
              {(threadWarning ? model.comments.map((entry) => ({ entry, replies: [] })) : model.commentThreads).map((thread, index) => (
                <CommentThread
                  key={threadWarning ? `${thread.entry.comment.id}:${index}` : thread.entry.comment.id}
                  thread={thread}
                  depth={0}
                  resolved={Boolean(thread.entry.comment.done)}
                  blocker={deleteBlocker}
                  threadBlocker={threadBlocker}
                  onReveal={onReveal}
                  onDelete={onDeleteComment}
                  onReply={onReply}
                  onSetResolved={onSetResolved}
                />
              ))}
            </ul>
          )}
        </TabsContent>

        <TabsContent value="changes" className="m-0 min-h-0 flex-1 overflow-y-auto">
          <div className="space-y-2.5 border-b border-border px-3 py-3">
            <p className="text-xs text-foreground">
              {descriptor.structure.trackedChangeCount} tracked {descriptor.structure.trackedChangeCount === 1 ? 'revision' : 'revisions'} in the document
            </p>
            <p className="text-[11px] leading-relaxed text-muted-foreground">
              {exactChanges.length > 0
                ? `${shownChanges.length} changes shown. Paired moves are reviewed together.`
                : `${shownTextEntryCount}${author === null ? '' : ` of ${model.textEntryCount}`} text entries shown. Reload to inspect exact change identities.`}
            </p>
            {authors.length > 0 && (
              <Select
                value={author === null ? 'all' : `author:${author}`}
                onValueChange={(value) => setAuthorFilter(value === 'all' ? null : value.slice('author:'.length))}
              >
                <SelectTrigger aria-label="Filter changes by author" className="h-8 text-xs">
                  <SelectValue />
                </SelectTrigger>
                <SelectContent>
                  <SelectItem value="all" className="text-xs">All authors</SelectItem>
                  {authors.map((name) => (
                    <SelectItem key={name} value={`author:${name}`} className="text-xs">
                      {name || 'Unnamed author'}
                    </SelectItem>
                  ))}
                </SelectContent>
              </Select>
            )}
            {descriptor.structure.trackedChangeCount > 0 && (
              <>
                {author !== null && (
                  <p className="break-words text-[11px] text-muted-foreground">
                    Document actions apply to every revision by {author || 'the unnamed author'}, including revisions not listed here.
                  </p>
                )}
                <ReviewActions
                  scopeLabel={author === null ? 'all document changes' : `all document changes by ${author || 'the unnamed author'}`}
                  acceptLabel={author === null ? 'Accept all' : 'Accept by author'}
                  rejectLabel={author === null ? 'Reject all' : 'Reject by author'}
                  blocker={blocker}
                  onReview={(action) => onReview(action, author, null)}
                />
              </>
            )}
            {blocker && <p className="text-[11px] text-status-yellow" role="status">{blocker}</p>}
          </div>

          {(descriptor.reviewWarnings ?? []).map((warning) => (
            <p key={warning} className="border-b border-border px-3 py-2 text-[11px] text-status-yellow" role="status">{warning}</p>
          ))}
          {exactChanges.length > 0 ? (
            <ul className="divide-y divide-border" aria-label="Tracked changes">
              {shownChanges.map((change) => {
                const paragraphs = descriptor.paragraphs.filter((paragraph) => paragraph.anchor.part === change.identity.part);
                const paragraph = change.paragraphOrdinals.length ? paragraphs[change.paragraphOrdinals[0]] : undefined;
                const key = `${change.identity.part}:${change.identity.members.map((member) => member.start).join(',')}`;
                const label = change.description[0].toUpperCase() + change.description.slice(1);
                return (
                  <li key={key} className="space-y-2 px-3 py-3" data-testid="glass-docx-review-change">
                    <div className="text-xs font-medium text-foreground">{label}</div>
                    <ReviewAttribution author={change.authors.join(', ') || change.author} date={change.date} />
                    {paragraph ? (
                      <button type="button" onClick={() => onReveal(paragraph.anchor)}
                        className="max-w-full rounded text-left text-[11px] text-primary hover:underline focus-visible:outline-none focus-visible:ring-1 focus-visible:ring-primary"
                        aria-label={`Go to ${docxParagraphLabel(paragraph)}`}>
                        {docxParagraphLabel(paragraph)}{change.paragraphOrdinals.length > 1 ? ` · ${change.paragraphOrdinals.length} paragraphs` : ''}
                      </button>
                    ) : <p className="break-all text-[11px] text-muted-foreground">{change.identity.part}</p>}
                    {paragraph && <p className="line-clamp-3 whitespace-pre-wrap break-words text-xs text-foreground-secondary">{paragraph.text}</p>}
                    <ReviewActions scopeLabel={`change: ${label}`} acceptLabel="Accept change" rejectLabel="Reject change"
                      blocker={blocker ?? (onResolveChange ? null : 'Exact review is unavailable.')}
                      onReview={(action) => onResolveChange?.(change.identity, action === 'accept_changes' ? 'accept' : 'reject')} />
                  </li>
                );
              })}
              {shownChanges.length === 0 && <li className="px-4 py-6 text-xs text-muted-foreground">No changes by this author.</li>}
            </ul>
          ) : paragraphs.length === 0 ? (
            <p className="px-4 py-6 text-xs leading-relaxed text-muted-foreground">
              {descriptor.structure.trackedChangeCount === 0
                ? 'No tracked changes in this document.'
                : 'No text changes are available in this view. Open the document in Word to inspect other revision types.'}
            </p>
          ) : (
            <ul className="divide-y divide-border" aria-label="Paragraphs with tracked changes">
              {paragraphs.map(({ paragraph, entries }) => (
                <li
                  key={`${paragraph.anchor.part}:${paragraph.ordinal}`}
                  className="space-y-3 px-3 py-3"
                  data-testid="glass-docx-review-paragraph"
                >
                  <button
                    type="button"
                    onClick={() => onReveal(paragraph.anchor)}
                    aria-label={`Go to ${docxParagraphLabel(paragraph)}`}
                    className="inline-flex max-w-full items-center gap-1 rounded text-left text-xs font-medium text-primary hover:underline focus-visible:outline-none focus-visible:ring-1 focus-visible:ring-primary"
                  >
                    <span className="truncate">{docxParagraphLabel(paragraph)}</span>
                    <ChevronRight aria-hidden className="h-3 w-3 shrink-0" />
                  </button>
                  {entries.map(({ key, change, text, source }) => (
                    <div key={key} className="space-y-1">
                      <div className={cn(
                        'text-[11px] font-medium',
                        change.kind === 'deleted' || change.kind === 'moved_from'
                          ? 'text-status-red' : 'text-status-green'
                      )}>
                        {CHANGE_LABELS[change.kind]}{source === 'paragraph_mark' ? ' paragraph mark' : ' text'}
                      </div>
                      <ReviewAttribution author={change.author} date={change.date} />
                      <p className={cn(
                        'whitespace-pre-wrap break-words text-xs leading-relaxed text-foreground',
                        source === 'run' && (change.kind === 'deleted' || change.kind === 'moved_from') && 'line-through decoration-status-red/60'
                      )}>
                        {text || <span className="italic text-muted-foreground">{source === 'paragraph_mark' ? 'Empty paragraph' : 'No text content'}</span>}
                      </p>
                    </div>
                  ))}
                  <div className="space-y-1.5">
                    <p className="text-[11px] leading-relaxed text-muted-foreground">
                      Applies to all changes in this paragraph{author === null ? '.' : ` by ${author || 'the unnamed author'}.`}
                    </p>
                    <ReviewActions
                      scopeLabel={`changes in ${docxParagraphLabel(paragraph)}${author === null ? '' : ` by ${author || 'the unnamed author'}`}`}
                      acceptLabel="Accept paragraph"
                      rejectLabel="Reject paragraph"
                      blocker={blocker}
                      onReview={(action) => onReview(action, author, paragraphReviewAnchor(paragraph.anchor))}
                    />
                  </div>
                </li>
              ))}
            </ul>
          )}
        </TabsContent>
      </Tabs>
    </aside>
  );
}

interface CommentThreadProps {
  thread: DocxCommentThread;
  depth: number;
  resolved: boolean;
  blocker: string | null;
  /** Why replying and resolving refuse: `blocker`, or the core's limitation on this document. */
  threadBlocker: string | null;
  onReveal: DocxReviewPanelProps['onReveal'];
  onDelete?: DocxReviewPanelProps['onDeleteComment'];
  onReply?: DocxReviewPanelProps['onReply'];
  onSetResolved?: DocxReviewPanelProps['onSetResolved'];
}

function CommentThread({ thread, depth, resolved, blocker, threadBlocker, onReveal, onDelete, onReply, onSetResolved }: CommentThreadProps) {
  const { comment, paragraphs: anchors } = thread.entry;
  const [composing, setComposing] = useState(false);
  const [draft, setDraft] = useState('');
  const [pending, setPending] = useState(false);
  const [replyError, setReplyError] = useState<string | null>(null);
  const history = useMemo(() => docxReviewPanelModel(comment.paragraphs ?? [], []).paragraphs, [comment.paragraphs]);
  const deleteBlocker = blocker ?? (thread.replies.length > 0 ? `Delete replies first: ${thread.replies.map(({ entry }) => entry.comment.id).join(', ')}.` : null);
  const replyBlocker = threadBlocker ?? (resolved ? 'Reopen this conversation before replying.' : null);
  const submitReply = async () => {
    if (!onReply || replyBlocker || pending || !draft.trim()) return;
    setPending(true);
    setReplyError(null);
    try {
      if (await onReply(comment.id, draft)) { setDraft(''); setComposing(false); }
    } catch (error) {
      setReplyError(error instanceof Error ? error.message : 'The reply could not be saved.');
    } finally {
      setPending(false);
    }
  };
  return (
    <li className={cn('min-w-0 space-y-2 py-3', depth === 0 ? 'px-3' : 'border-t border-border pt-3')} data-testid="glass-docx-review-comment" data-comment-id={comment.id}>
      <div className="flex items-start justify-between gap-2">
        <ReviewAttribution author={comment.author} date={comment.dateUtc ?? comment.date} />
        {onDelete && (
          <button
            type="button"
            aria-label="Delete comment"
            data-testid="glass-docx-delete-comment"
            title={deleteBlocker ?? 'Delete comment in a new version'}
            disabled={Boolean(deleteBlocker) || pending}
            onClick={() => onDelete(comment.id)}
            className="inline-flex h-6 w-6 shrink-0 items-center justify-center rounded text-muted-foreground hover:bg-background-hover hover:text-status-red focus-visible:outline-none focus-visible:ring-1 focus-visible:ring-primary disabled:cursor-not-allowed disabled:opacity-35"
          >
            <Trash2 aria-hidden className="h-3.5 w-3.5" />
          </button>
        )}
      </div>
      {depth === 0 && resolved && <span className="inline-flex items-center gap-1 text-[11px] text-status-green"><Check aria-hidden className="h-3 w-3" />Resolved</span>}
      {depth > 0 && <p className="text-[10px] text-muted-foreground">Reply to comment {comment.parentId}</p>}
      <p className="whitespace-pre-wrap break-words text-xs leading-relaxed text-foreground">
        {comment.text || <span className="italic text-muted-foreground">Empty comment</span>}
      </p>
      {history.length > 0 && (
        <details className="text-[11px] text-muted-foreground">
          <summary className="cursor-pointer rounded focus-visible:outline-none focus-visible:ring-1 focus-visible:ring-primary">Comment revision history</summary>
          <ul className="mt-2 space-y-2" aria-label="Comment text revisions">
            {history.flatMap(({ paragraph, entries }) => entries.map(({ key, change, text, source }) => (
              <li key={`${paragraph.ordinal}:${key}`} className="space-y-1">
                <p className={change.kind === 'deleted' || change.kind === 'moved_from' ? 'text-status-red' : 'text-status-green'}>
                  {CHANGE_LABELS[change.kind]}{source === 'paragraph_mark' ? ' paragraph mark' : ' text'}
                </p>
                <ReviewAttribution author={change.author} date={change.date} />
                <p className={cn('whitespace-pre-wrap break-words text-foreground', source === 'run' && (change.kind === 'deleted' || change.kind === 'moved_from') && 'line-through decoration-status-red/60')}>
                  {text || 'No text content'}
                </p>
              </li>
            )))}
          </ul>
        </details>
      )}
      {anchors.length > 0 ? (
        <div className="flex flex-col items-start gap-1">
          {anchors.map((paragraph) => (
            <button key={`${paragraph.anchor.part}:${paragraph.ordinal}`} type="button" onClick={() => onReveal(paragraph.anchor)}
              className="inline-flex max-w-full items-center gap-1 rounded text-left text-[11px] text-primary hover:underline focus-visible:outline-none focus-visible:ring-1 focus-visible:ring-primary"
              aria-label={`Go to ${docxParagraphLabel(paragraph)}`} title={paragraph.text}>
              <ChevronRight aria-hidden className="h-3 w-3 shrink-0" /><span className="truncate">Go to {docxParagraphLabel(paragraph)}</span>
            </button>
          ))}
        </div>
      ) : depth === 0 && <p className="text-[11px] text-muted-foreground">No paragraph anchor is available for this comment.</p>}
      <div className="flex flex-wrap items-center gap-1">
        {onReply && <Button type="button" size="sm" variant="ghost" className="h-7 gap-1 px-2 text-[11px]" disabled={Boolean(replyBlocker) || pending} title={replyBlocker ?? 'Reply to this comment'} onClick={() => setComposing(!composing)}><Reply aria-hidden className="h-3 w-3" />Reply</Button>}
        {depth === 0 && onSetResolved && <Button type="button" size="sm" variant="ghost" className="h-7 gap-1 px-2 text-[11px]" disabled={Boolean(threadBlocker) || pending} title={threadBlocker ?? (resolved ? 'Reopen conversation' : 'Resolve conversation')} onClick={() => onSetResolved(comment.id, !resolved)}>{resolved ? <RotateCcw aria-hidden className="h-3 w-3" /> : <Check aria-hidden className="h-3 w-3" />}{resolved ? 'Reopen' : 'Resolve'}</Button>}
      </div>
      {composing && (
        <form className="space-y-2" onSubmit={(event) => { event.preventDefault(); void submitReply(); }}>
          <Textarea aria-label={`Reply to comment ${comment.id}`} value={draft} onChange={(event) => setDraft(event.target.value)} disabled={pending} className="min-h-20 resize-y text-xs" autoFocus />
          {replyError && <p role="alert" className="break-words text-[11px] text-status-red">{replyError}</p>}
          <div className="flex flex-wrap gap-1">
            <Button type="submit" size="sm" className="h-7 text-[11px]" disabled={Boolean(replyBlocker) || pending || !draft.trim()}>{pending ? 'Saving…' : 'Save reply'}</Button>
            <Button type="button" size="sm" variant="ghost" className="h-7 text-[11px]" disabled={pending} onClick={() => { setComposing(false); setReplyError(null); }}>Cancel</Button>
          </div>
          {replyBlocker && <p role="status" className="text-[11px] text-status-yellow">{replyBlocker}</p>}
        </form>
      )}
      {thread.replies.length > 0 && (
        <ul className={cn('min-w-0 space-y-1', depth < 2 && 'border-l border-border pl-3')} aria-label={`Replies to comment ${comment.id}`}>
          {thread.replies.map((reply) => <CommentThread key={reply.entry.comment.id} thread={reply} depth={depth + 1} resolved={resolved} blocker={blocker} threadBlocker={threadBlocker} onReveal={onReveal} onDelete={onDelete} onReply={onReply} onSetResolved={onSetResolved} />)}
        </ul>
      )}
    </li>
  );
}

function ReviewAttribution({ author, date }: { author?: string | null; date?: string | null }) {
  const timestamp = date ? new Date(date) : null;
  const validDate = timestamp !== null && Number.isFinite(timestamp.getTime());
  return (
    <div className="flex flex-wrap items-baseline gap-x-2 gap-y-0.5 text-[11px]">
      <span className="min-w-0 max-w-full break-words font-medium text-foreground-secondary">{author || 'Unknown author'}</span>
      {date && (validDate ? (
        <time dateTime={date} title={timestamp.toLocaleString()} className="text-muted-foreground">
          {timestamp.toLocaleDateString(undefined, { month: 'short', day: 'numeric', year: 'numeric' })}
        </time>
      ) : <span className="break-words text-muted-foreground">{date}</span>)}
    </div>
  );
}

function ReviewActions({
  scopeLabel,
  acceptLabel,
  rejectLabel,
  blocker,
  onReview,
}: {
  scopeLabel: string;
  acceptLabel: string;
  rejectLabel: string;
  blocker: string | null;
  onReview: (action: DocxReviewAction) => void;
}) {
  return (
    <div className="flex gap-1.5">
      <Button
        variant="outline"
        size="sm"
        className="h-7 min-w-0 flex-1 gap-1 px-1.5 text-[11px]"
        aria-label={`Accept ${scopeLabel}`}
        title={blocker ?? `Accept ${scopeLabel}`}
        disabled={Boolean(blocker)}
        onClick={() => onReview('accept_changes')}
      >
        <Check aria-hidden className="h-3 w-3 shrink-0" />{acceptLabel}
      </Button>
      <Button
        variant="outline"
        size="sm"
        className="h-7 min-w-0 flex-1 gap-1 px-1.5 text-[11px]"
        aria-label={`Reject ${scopeLabel}`}
        title={blocker ?? `Reject ${scopeLabel}`}
        disabled={Boolean(blocker)}
        onClick={() => onReview('reject_changes')}
      >
        <X aria-hidden className="h-3 w-3 shrink-0" />{rejectLabel}
      </Button>
    </div>
  );
}
