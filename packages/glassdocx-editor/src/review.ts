import type { DocxAnchor } from '@glasswork/glassdocx/types';
import type {
  DocxChange,
  DocxComment,
  DocxParagraph,
} from '@glasswork/glassdocx/types';

export interface DocxCommentEntry {
  comment: DocxComment;
  paragraphs: DocxParagraph[];
}

export interface DocxCommentThread {
  entry: DocxCommentEntry;
  replies: DocxCommentThread[];
}

/** A read-model entry is not a revision ID. One OOXML revision may span
 * several runs, and structural revisions may have no text entry at all. */
export interface DocxTextChangeEntry {
  key: string;
  change: DocxChange;
  text: string;
  source: 'run' | 'paragraph_mark';
}

export interface DocxParagraphChanges {
  paragraph: DocxParagraph;
  entries: DocxTextChangeEntry[];
}

export interface DocxReviewPanelModel {
  comments: DocxCommentEntry[];
  commentThreads: DocxCommentThread[];
  commentThreadWarning: string | null;
  paragraphs: DocxParagraphChanges[];
  textEntryCount: number;
  /** Exact author values for the core's case- and whitespace-sensitive filter. */
  authors: string[];
}

export function docxReviewPanelModel(
  paragraphs: DocxParagraph[],
  comments: DocxComment[]
): DocxReviewPanelModel {
  const commentParagraphs = new Map<string, DocxParagraph[]>();
  const changedParagraphs: DocxParagraphChanges[] = [];
  const authors = new Set<string>();
  let textEntryCount = 0;

  for (const paragraph of paragraphs) {
    for (const commentId of new Set(paragraph.commentIds)) {
      const anchors = commentParagraphs.get(commentId) ?? [];
      anchors.push(paragraph);
      commentParagraphs.set(commentId, anchors);
    }
    const entries: DocxTextChangeEntry[] = [];
    if (paragraph.markChange) {
      entries.push({
        key: 'paragraph-mark',
        change: paragraph.markChange,
        text: paragraph.text,
        source: 'paragraph_mark',
      });
    }
    for (const run of paragraph.runs) {
      if (run.change) {
        entries.push({ key: `run-${run.index}`, change: run.change, text: run.text, source: 'run' });
      }
    }
    if (entries.length) {
      changedParagraphs.push({ paragraph, entries });
      textEntryCount += entries.length;
      for (const { change } of entries) {
        if (change.author !== null) authors.add(change.author);
      }
    }
  }

  const commentEntries = comments.map((comment) => ({
    comment,
    paragraphs: commentParagraphs.get(comment.id) ?? [],
  }));
  const byId = new Map(commentEntries.map((entry) => [entry.comment.id, { entry, replies: [] } as DocxCommentThread]));
  let commentThreadWarning: string | null = byId.size !== comments.length ? 'Duplicate comment identities prevent safe thread navigation.' : null;
  for (const comment of comments) {
    const visited = new Set<string>();
    let current: DocxComment | undefined = comment;
    while (current) {
      if (visited.has(current.id)) { commentThreadWarning = 'Comment reply links contain a cycle.'; break; }
      visited.add(current.id);
      if (!current.parentId) break;
      const parent: DocxComment | undefined = byId.get(current.parentId)?.entry.comment;
      if (!parent) { commentThreadWarning = 'A comment reply points to a missing parent.'; break; }
      current = parent;
    }
  }
  const commentThreads: DocxCommentThread[] = [];
  if (!commentThreadWarning) {
    for (const thread of byId.values()) {
      if (thread.entry.comment.parentId) byId.get(thread.entry.comment.parentId)!.replies.push(thread);
      else commentThreads.push(thread);
    }
  }
  return {
    comments: commentEntries,
    commentThreads,
    commentThreadWarning,
    paragraphs: changedParagraphs,
    textEntryCount,
    authors: [...authors].sort((left, right) => left.localeCompare(right)),
  };
}

export function filterDocxReviewParagraphs(
  paragraphs: DocxParagraphChanges[],
  author: string | null
): DocxParagraphChanges[] {
  if (author === null) return paragraphs;
  return paragraphs
    .map((entry) => ({
      ...entry,
      entries: entry.entries.filter(({ change }) => change.author === author),
    }))
    .filter(({ entries }) => entries.length > 0);
}

/** Explicit paragraph-wide review strips any run window from its anchor. */
export function paragraphReviewAnchor(anchor: DocxAnchor): DocxAnchor {
  return { ...anchor, runStart: null, runEnd: null };
}

export function docxParagraphLabel(paragraph: DocxParagraph): string {
  const location = {
    main_document: '',
    header: 'Header · ',
    footer: 'Footer · ',
    footnotes: 'Footnote · ',
    endnotes: 'Endnote · ',
    comments: 'Comment · ',
    other: 'Other part · ',
  }[paragraph.partKind];
  return `${location}Paragraph ${paragraph.ordinal + 1}`;
}
