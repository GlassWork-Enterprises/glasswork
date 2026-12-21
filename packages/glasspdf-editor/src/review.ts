import type {
  PdfEditReceipt,
  PdfPreservationReport,
  PdfTransaction,
  PdfVerificationSummary,
} from '@glasswork/glasspdf/types';

/** Why an edit was not saved: every non-empty check list in a fixed order
 *  (a stable key, a label in a person's words, what it named), and the
 *  overlay collision count. */
export interface PdfVerificationFailures {
  buckets: Array<{ key: string; label: string; items: string[] }>;
  collisions: number;
}

/** Every list of the verification summary that names a failed or unrun
 *  check. `formWarnings` is left out: it discloses, it never fails. */
type CheckList = Exclude<
  { [K in keyof PdfVerificationSummary]: PdfVerificationSummary[K] extends string[] ? K : never }[keyof PdfVerificationSummary],
  'formWarnings'
>;

/** A label for every check list, in display order. Typed as a total record:
 *  a list the core adds fails to compile here until it has a label. */
const CHECK_LABELS: Record<CheckList, string> = {
  overlayTextsMissing: 'Overlay texts missing',
  overlayTextsNotVisible: 'Overlay texts not visible',
  overlayTextsUnverified: 'Overlay texts unverified',
  fieldsNotVisible: 'Form fields not visible',
  fieldsUnverified: 'Form fields unverified',
  fieldsNotSet: 'Form fields that did not read back as set',
  annotationsNotVisible: 'Annotations not visible',
  annotationsUnverified: 'Annotations unverified',
  annotationsTextClipped: 'Annotation text clipped',
  annotationsWithoutAppearance: 'Annotations without appearance',
  annotationsNotRemoved: 'Annotations still listed after removal',
  annotationsNotUpdated: 'Annotation updates that did not read back',
  pagesMismatched: 'Pages a page edit left wrong',
  watermarksMissing: 'Watermarks not in the text',
  stampsNotVisible: 'Watermarks and images not visible',
  stampsUnverified: 'Watermarks and images unverified',
  textOccluded: 'Text a watermark hides',
  redactionLeaks: 'What a redaction left behind',
  redactionUnverified: 'Redaction checks that could not run',
};

/** Every per-page list of the preservation report, and what changed on it. */
const CHANGED_PAGE_LISTS: Record<
  Extract<keyof PdfPreservationReport, `${string}ChangedPages`>,
  string
> = {
  textChangedPages: 'text',
  linksChangedPages: 'links',
  annotationsChangedPages: 'annotations',
  imageCountChangedPages: 'images',
  geometryChangedPages: 'size or rotation',
};

/** What a receipt that did not pass found, for the person who asked for the
 *  edit. Empty lists are dropped; the order is fixed. */
export function verificationFailures({ verification, preservation }: PdfEditReceipt): PdfVerificationFailures {
  const checks = (Object.keys(CHECK_LABELS) as CheckList[]).map((key) => ({
    key,
    label: CHECK_LABELS[key],
    items: verification[key],
  }));
  const changedPages = (Object.keys(CHANGED_PAGE_LISTS) as Array<keyof typeof CHANGED_PAGE_LISTS>).flatMap(
    (key) => preservation[key].map((page) => `Page ${page}: ${CHANGED_PAGE_LISTS[key]}`),
  );
  const buckets = [
    ...checks,
    { key: 'untouchedPagesChanged', label: 'Pages the edit did not touch changed', items: changedPages },
    { key: 'formValuesChanged', label: 'Form fields the edit did not fill changed', items: preservation.formValuesChanged },
  ].filter((bucket) => bucket.items.length > 0);
  return { buckets, collisions: verification.overlayCollisions };
}

function plural(count: number, noun: string): string {
  return `${count} ${noun}${count === 1 ? '' : 's'}`;
}

/** One line describing what a transaction did, for a version list. Counts
 *  rather than names, so a long fill stays one line. */
export function editSummary(transaction: PdfTransaction): string {
  const parts = transaction.edits.map((edit) => {
    switch (edit.op) {
      case 'annotate': {
        const kinds = new Set(edit.annotations.map((annotation) => annotation.kind));
        const noun = kinds.size === 1 ? [...kinds][0].replace(/_/g, ' ') : 'annotation';
        return plural(edit.annotations.length, noun);
      }
      case 'fill_form':
        return plural(Object.keys(edit.fields).length, 'form field');
      case 'rotate':
        return edit.pages ? `rotated ${plural(edit.pages.length, 'page')} ${edit.degrees}°` : `rotated ${edit.degrees}°`;
      case 'overlay':
        return plural(edit.operations.length, 'overlay operation');
      case 'remove_annotations':
        return `removed ${plural(edit.targets.length, 'annotation')}`;
      case 'update_annotations':
        return `updated ${plural(edit.updates.length, 'annotation')}`;
      case 'delete_pages':
        return `deleted ${plural(edit.pages.length, 'page')}`;
      case 'reorder_pages':
        return 'reordered pages';
      case 'insert_blank_pages':
        return `inserted ${plural(edit.count, 'blank page')}`;
      case 'crop':
        return edit.pages ? `cropped ${plural(edit.pages.length, 'page')}` : 'cropped every page';
      case 'flatten':
        return edit.pages ? `flattened ${plural(edit.pages.length, 'page')}` : 'flattened every page';
      case 'watermark':
        return edit.pages ? `watermarked ${plural(edit.pages.length, 'page')}` : 'watermarked every page';
      case 'stamp_image':
        return `stamped an image on page ${edit.page}`;
      case 'redact':
        return `redacted ${plural(edit.areas.length, 'area')}`;
      default: {
        // Unreachable while every op has a case: a new op fails to compile here.
        const unhandled: never = edit;
        return (unhandled as { op: string }).op;
      }
    }
  });
  return parts.length > 0 ? `Edited: ${parts.join(', ')}` : 'Edited';
}
