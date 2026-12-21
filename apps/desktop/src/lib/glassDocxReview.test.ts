import { describe, expect, it } from 'vitest';
import { parseReviewRefusal, trackedChangeAuthors } from '@/lib/glassDocxReview';
import type { DocxParagraph } from '@/lib/ipc/glassDocx';

// The exact string `DocxDocument::apply` returns for review.docx, pinned by
// src-tauri/src/glass_docx/conformance_tests.rs.
const COMMENT_REFERENCE_REFUSAL =
  'edit 1 of 1 (accept_changes): refused, 1 change(s) cannot be resolved: '
  + '[1] word/document.xml: w:del by Commenter (id 241, 2026-09-09T00:00:00Z) '
  + 'at w:document/w:body/w:p/w:del: dropping its content would remove comment '
  + 'reference 0; delete the comment in Word first';

describe('parseReviewRefusal', () => {
  it('names the count and the author, and drops the part and the XPath', () => {
    const refusal = parseReviewRefusal(COMMENT_REFERENCE_REFUSAL);
    expect(refusal).not.toBeNull();
    expect(refusal?.count).toBe(1);
    expect(refusal?.changes).toEqual([
      {
        author: 'Commenter',
        reason:
          'dropping its content would remove comment reference 0; delete the comment in Word first',
        raw:
          'word/document.xml: w:del by Commenter (id 241, 2026-09-09T00:00:00Z) '
          + 'at w:document/w:body/w:p/w:del: dropping its content would remove comment '
          + 'reference 0; delete the comment in Word first',
      },
    ]);
    // The raw message stays available for the disclosure.
    expect(refusal?.raw).toBe(COMMENT_REFERENCE_REFUSAL);
    for (const change of refusal?.changes ?? []) {
      expect(change.reason).not.toContain('word/document.xml');
      expect(change.reason).not.toContain('w:document/w:body');
    }
  });

  it('splits every refusal the core listed', () => {
    const refusal = parseReviewRefusal(
      'edit 1 of 1 (reject_changes): refused, 3 change(s) cannot be resolved: '
      + '[1] word/document.xml: w:del by Commenter (id 241) at w:document/w:body/w:p/w:del: '
      + 'dropping its content would remove comment reference 0; delete the comment in Word first '
      + '[2] word/document.xml: w:ins at w:document/w:body/w:p/w:ins: unbalanced complex field '
      + '[3] word/comments.xml: w:del by Editor (2026-09-08T00:00:00Z) at w:comments/w:comment/w:del: '
      + 'math revisions are not supported'
    );
    expect(refusal?.count).toBe(3);
    expect(refusal?.changes.map((change) => change.author)).toEqual([
      'Commenter',
      null,
      'Editor',
    ]);
    expect(refusal?.changes[1].reason).toBe('unbalanced complex field');
    expect(refusal?.changes[2].reason).toBe('math revisions are not supported');
  });

  it('keeps an entry it does not recognise in the core\'s own words', () => {
    const refusal = parseReviewRefusal(
      'edit 1 of 1 (accept_changes): refused, 1 change(s) cannot be resolved: '
      + '[1] word/document.xml: w:delText at w:document/w:body/w:p (byte 812) has no enclosing '
      + 'w:del or w:moveFrom; repair the document in Word'
    );
    expect(refusal?.changes[0].author).toBeNull();
    expect(refusal?.changes[0].reason).toBe(
      'w:delText at w:document/w:body/w:p (byte 812) has no enclosing w:del or w:moveFrom; '
      + 'repair the document in Word'
    );
  });

  it('is not a refusal when the core failed for another reason', () => {
    expect(parseReviewRefusal(
      'transaction refused: it was composed against revision mock-docx-hash (2309 bytes) but the '
      + 'document is revision other (2400 bytes). Inspect again and recompose.'
    )).toBeNull();
    expect(parseReviewRefusal('Could not read DOCX source: No such file or directory')).toBeNull();
  });
});

function paragraph(
  runAuthors: (string | null)[],
  markAuthor: string | null = null
): DocxParagraph {
  return {
    anchor: { kind: 'docx', part: 'word/document.xml' },
    ordinal: 0,
    partKind: 'main_document',
    text: '',
    runs: runAuthors.map((author, index) => ({
      index,
      text: '',
      bold: false,
      italic: false,
      underline: false,
      strike: false,
      change: author ? { kind: 'inserted' as const, author, date: null } : null,
    })),
    markChange: markAuthor ? { kind: 'deleted', author: markAuthor, date: null } : null,
    bookmarks: [],
    commentIds: [],
    explicitPageBreaks: 0,
    inTable: false,
  };
}

describe('trackedChangeAuthors', () => {
  it('counts run and paragraph-mark changes, most changes first', () => {
    expect(trackedChangeAuthors([
      paragraph(['Reviewer', null, 'Editor']),
      paragraph(['Reviewer'], 'Reviewer'),
      paragraph([], 'Commenter'),
    ])).toEqual([
      { author: 'Reviewer', count: 3 },
      { author: 'Commenter', count: 1 },
      { author: 'Editor', count: 1 },
    ]);
  });

  it('ignores anonymous and blank authors', () => {
    expect(trackedChangeAuthors([paragraph([null, '  '])])).toEqual([]);
  });
});
