import type { DocxAnchor } from '@/lib/artifactAnchors';
import type {
  DocxApplyResult,
  DocxChange,
  DocxEditReceipt,
  DocxFieldSpec,
  DocxFileRevision,
  DocxFileStatus,
  DocxHeaderFooterKind,
  DocxHeaderFooterRef,
  DocxHeaderFooterVariant,
  DocxImage,
  DocxImageAxisPosition,
  DocxImagePlacement,
  DocxOperation,
  DocxParagraph,
  DocxResolvedAnchor,
  DocxRevision,
  DocxIndent,
  DocxLineSpacing,
  DocxParagraphFormat,
  DocxPageSetup,
  DocxParagraphLayout,
  DocxRun,
  DocxRunFormat,
  DocxSpacing,
  DocxHistoryResult,
  DocxReaderHistory,
  DocxSaveMode,
  DocxSearchHit,
  DocxSection,
  DocxStructure,
  DocxTransaction,
  GlassDocxApplyResponse,
  GlassDocxHistoryResponse,
  GlassDocxOpenResponse,
  WireDocxAnchor,
  WireDocxChange,
  WireDocxEditReceipt,
  WireDocxFieldSpec,
  WireDocxFileRevision,
  WireDocxHeaderFooterRef,
  WireDocxImageAxisPosition,
  WireDocxImagePlacement,
  WireDocxOpenResponse,
  WireDocxOperation,
  WireDocxPageSetup,
  WireDocxResolvedAnchor,
  WireDocxRevision,
  WireDocxIndent,
  WireDocxLineSpacing,
  WireDocxParagraphFormat,
  WireDocxParagraphLayout,
  WireDocxRun,
  WireDocxRunFormat,
  WireDocxSpacing,
  WireDocxSearchHit,
  WireDocxSection,
  WireDocxTransaction,
} from '@/lib/ipc/glassDocx';
import { api } from '@/lib/tauri';

export interface GlassDocxService {
  open(path: string): Promise<GlassDocxOpenResponse>;
  readSource(descriptor: GlassDocxOpenResponse): Promise<Uint8Array>;
  search(args: { path: string; query: string; maxResults?: number }): Promise<DocxSearchHit[]>;
  resolveAnchor(path: string, anchor: DocxAnchor): Promise<DocxResolvedAnchor>;
  fileStatus(descriptor: GlassDocxOpenResponse): Promise<DocxFileStatus>;
  openExternal(path: string, app: 'preferred' | 'default'): Promise<void>;
  /** Apply one transaction to the opened revision. The host writes a
   *  verified result to a `_vNN` sibling and never touches the source; with
   *  `working_version` it forks once, then saves later edits into that fork. */
  apply(descriptor: GlassDocxOpenResponse, transaction: DocxTransaction, save?: DocxSaveMode): Promise<DocxApplyResult>;
  /** Insert an image FILE after a body paragraph (or at the end). The host
   *  reads and sizes it; its bytes never cross IPC or enter the ledger. */
  /** `before`, in place of `after`, puts the picture above that paragraph. */
  insertImage(descriptor: GlassDocxOpenResponse, image: { imagePath: string; altText: string; after: DocxAnchor | null; before?: DocxAnchor | null; trackChanges?: boolean }, save?: DocxSaveMode): Promise<DocxApplyResult>;
  /** Change placement `placementIndex` in `anchor`'s paragraph — named as
   *  `descriptor` names them — for an image FILE. The host sizes the new
   *  picture from the old one as the file on disk holds it now. */
  replaceImage(descriptor: GlassDocxOpenResponse, image: { anchor: DocxAnchor; placementIndex: number; imagePath: string; altText: string; trackChanges?: boolean }, save?: DocxSaveMode): Promise<DocxApplyResult>;
  /** Put a logo FILE at the top of one header or footer slot (`section`
   *  as `descriptor.sections` numbers it; `null` is the first). The host
   *  reads it and scales it to a header's height; the slot's text stays. */
  setHeaderFooterImage(descriptor: GlassDocxOpenResponse, image: { kind: DocxHeaderFooterKind; variant: DocxHeaderFooterVariant; section: number | null; imagePath: string; altText: string; trackChanges?: boolean }, save?: DocxSaveMode): Promise<DocxApplyResult>;
  /** Write the working version's bytes before its latest save back — or,
   *  with `before` (a save's id, `history.save`), before THAT save. Only a
   *  working version this app forked, and only while it is still
   *  `descriptor`. */
  undo(descriptor: GlassDocxOpenResponse, before?: number | null): Promise<DocxHistoryResult>;
  /** Write back the save the last undo took back. */
  redo(descriptor: GlassDocxOpenResponse): Promise<DocxHistoryResult>;
}

function fromWireAnchor(anchor: WireDocxAnchor): DocxAnchor {
  return {
    kind: 'docx',
    ...(anchor.text_version != null ? { textVersion: anchor.text_version } : {}),
    ...(anchor.revision != null ? { revision: anchor.revision } : {}),
    part: anchor.part,
    paragraphId: anchor.paragraph_id,
    runStart: anchor.run_start,
    runEnd: anchor.run_end,
    bookmark: anchor.bookmark,
    text: anchor.text,
  };
}

/** Undefined keys are omitted so the wire object is the fixture's shape,
 *  byte for byte, not a shape that happens to compare equal to it. */
export function toWireAnchor(anchor: DocxAnchor): WireDocxAnchor {
  const wire: WireDocxAnchor = { kind: 'docx', part: anchor.part };
  if (anchor.textVersion != null) wire.text_version = anchor.textVersion;
  if (anchor.revision != null) wire.revision = anchor.revision;
  if (anchor.paragraphId != null) wire.paragraph_id = anchor.paragraphId;
  if (anchor.runStart != null) wire.run_start = anchor.runStart;
  if (anchor.runEnd != null) wire.run_end = anchor.runEnd;
  if (anchor.bookmark != null) wire.bookmark = anchor.bookmark;
  if (anchor.text != null) wire.text = anchor.text;
  return wire;
}

function fromWireChange(change: WireDocxChange | null | undefined): DocxChange | null {
  return change
    ? { kind: change.kind, author: change.author, date: change.date }
    : null;
}

function fromWireRun(run: WireDocxRun): DocxRun {
  return {
    index: run.index,
    text: run.text,
    bold: run.bold,
    italic: run.italic,
    underline: run.underline,
    strike: run.strike,
    fontFamily: run.font_family ?? null,
    fontSizeHalfPoints: run.font_size_half_points ?? null,
    color: run.color ?? null,
    highlight: run.highlight ?? null,
    verticalAlign: run.vertical_align ?? null,
    change: fromWireChange(run.change),
    hyperlink: run.hyperlink,
  };
}

/** Each run format field by name in both spellings; unset ones are dropped
 *  so the wire object says nothing about a property it leaves alone. */
function toWireRunFormat(format: DocxRunFormat): WireDocxRunFormat {
  return setFields({
    bold: format.bold ?? undefined,
    italic: format.italic ?? undefined,
    underline: format.underline ?? undefined,
    strike: format.strike ?? undefined,
    font_family: format.fontFamily ?? undefined,
    font_size_half_points: format.fontSizeHalfPoints ?? undefined,
    color: format.color ?? undefined,
    highlight: format.highlight ?? undefined,
    vertical_align: format.verticalAlign ?? undefined,
  });
}

function fromWireRunFormat(format: WireDocxRunFormat): DocxRunFormat {
  return setFields({
    bold: format.bold, italic: format.italic, underline: format.underline, strike: format.strike,
    fontFamily: format.font_family, fontSizeHalfPoints: format.font_size_half_points,
    color: format.color, highlight: format.highlight, verticalAlign: format.vertical_align,
  });
}

/** A format names only what it changes: unset keys are dropped. */
function setFields<T extends object>(format: T): T {
  return Object.fromEntries(Object.entries(format).filter(([, value]) => value != null)) as T;
}

/** Layout values field by field in both spellings; the core omits unset
 *  ones, and so does the wire a host sends. */
function toWireIndent(indent: DocxIndent): WireDocxIndent {
  return setFields({ left_twips: indent.leftTwips ?? undefined, right_twips: indent.rightTwips ?? undefined, first_line_twips: indent.firstLineTwips ?? undefined });
}

function fromWireIndent(indent: WireDocxIndent): DocxIndent {
  return setFields({ leftTwips: indent.left_twips, rightTwips: indent.right_twips, firstLineTwips: indent.first_line_twips });
}

function toWireLineSpacing(line: DocxLineSpacing): WireDocxLineSpacing {
  return line.kind === 'multiple' ? { kind: 'multiple', lines_x100: line.linesX100 } : line;
}

function fromWireLineSpacing(line: WireDocxLineSpacing): DocxLineSpacing {
  return line.kind === 'multiple' ? { kind: 'multiple', linesX100: line.lines_x100 } : line;
}

function toWireSpacing(spacing: DocxSpacing): WireDocxSpacing {
  return setFields({
    before_twips: spacing.beforeTwips ?? undefined,
    after_twips: spacing.afterTwips ?? undefined,
    line: spacing.line ? toWireLineSpacing(spacing.line) : undefined,
  });
}

function fromWireSpacing(spacing: WireDocxSpacing): DocxSpacing {
  return setFields({
    beforeTwips: spacing.before_twips,
    afterTwips: spacing.after_twips,
    line: spacing.line ? fromWireLineSpacing(spacing.line) : undefined,
  });
}

function toWireParagraphFormat(format: DocxParagraphFormat): WireDocxParagraphFormat {
  return setFields({
    style: format.style ?? undefined,
    alignment: format.alignment ?? undefined,
    list: format.list ?? undefined,
    list_level: format.listLevel ?? undefined,
    indent: format.indent ? toWireIndent(format.indent) : undefined,
    spacing: format.spacing ? toWireSpacing(format.spacing) : undefined,
    keep_with_next: format.keepWithNext ?? undefined,
    keep_lines: format.keepLines ?? undefined,
    page_break_before: format.pageBreakBefore ?? undefined,
  });
}

function fromWireParagraphFormat(format: WireDocxParagraphFormat): DocxParagraphFormat {
  return setFields({
    style: format.style, alignment: format.alignment, list: format.list, listLevel: format.list_level,
    indent: format.indent ? fromWireIndent(format.indent) : undefined,
    spacing: format.spacing ? fromWireSpacing(format.spacing) : undefined,
    keepWithNext: format.keep_with_next, keepLines: format.keep_lines, pageBreakBefore: format.page_break_before,
  });
}

function fromWireLayout(layout: WireDocxParagraphLayout): DocxParagraphLayout {
  return {
    indent: layout.indent ? fromWireIndent(layout.indent) : null,
    spacing: layout.spacing ? fromWireSpacing(layout.spacing) : null,
    keepWithNext: layout.keep_with_next ?? null,
    keepLines: layout.keep_lines ?? null,
    pageBreakBefore: layout.page_break_before ?? null,
  };
}

function toWireCoreRevision(revision: DocxRevision): WireDocxRevision {
  // A DocxFileRevision fits here too; its modifiedMillis is host state the
  // core never sees, so it is dropped rather than passed through.
  return { byte_size: revision.byteSize, content_hash: revision.contentHash };
}

function fromWireCoreRevision(revision: WireDocxRevision): DocxRevision {
  return { byteSize: revision.byte_size, contentHash: revision.content_hash };
}

function toWireOperation(operation: DocxOperation): WireDocxOperation {
  switch (operation.op) {
    case 'resolve_change':
      return { ...operation, identity: { ...operation.identity, revision: toWireCoreRevision(operation.identity.revision) } };
    case 'replace_text_range':
    case 'add_comment_text_range':
      return { op: operation.op, anchor: toWireAnchor(operation.anchor), start: operation.start, end: operation.end, expected_text: operation.expectedText, text: operation.text };
    case 'replace_all_text':
      return {
        op: operation.op, find: operation.find, replace: operation.replace,
        match_case: operation.matchCase ?? false, whole_word: operation.wholeWord ?? false,
        scope: operation.scope ? toWireAnchor(operation.scope) : null,
        max_replacements: operation.maxReplacements ?? null,
      };
    case 'replace_text_span':
      return {
        op: operation.op,
        start: { anchor: toWireAnchor(operation.start.anchor), offset: operation.start.offset },
        end: { anchor: toWireAnchor(operation.end.anchor), offset: operation.end.offset },
        expected_text: operation.expectedText,
        text: operation.text,
      };
    case 'insert_text':
      return {
        op: operation.op, anchor: toWireAnchor(operation.anchor), offset: operation.offset, text: operation.text,
        ...(operation.afterObjects == null ? {} : { after_objects: operation.afterObjects }),
      };
    case 'insert_formatted_text':
      return {
        op: operation.op, anchor: toWireAnchor(operation.anchor), offset: operation.offset,
        runs: operation.runs.map((run) => ({ text: run.text, format: toWireRunFormat(run.format ?? {}) })),
        ...(operation.afterObjects == null ? {} : { after_objects: operation.afterObjects }),
      };
    case 'split_paragraph':
      return { op: operation.op, anchor: toWireAnchor(operation.anchor), offset: operation.offset };
    case 'join_paragraph':
      return { op: operation.op, anchor: toWireAnchor(operation.anchor) };
    case 'insert_break':
      return { op: operation.op, anchor: toWireAnchor(operation.anchor), offset: operation.offset, kind: operation.kind };
    case 'format_text_range':
      return { op: operation.op, anchor: toWireAnchor(operation.anchor), start: operation.start, end: operation.end, expected_text: operation.expectedText, format: toWireRunFormat(operation.format) };
    case 'format_paragraph':
      return { op: operation.op, anchor: toWireAnchor(operation.anchor), format: toWireParagraphFormat(operation.format) };
    case 'insert_image':
      return {
        op: operation.op, after: operation.after ? toWireAnchor(operation.after) : null,
        // Only when set, so an after-only row stays the wire row it always was.
        ...(operation.before ? { before: toWireAnchor(operation.before) } : {}),
        image: { bytes: operation.image.bytes, format: operation.image.format, width_twips: operation.image.widthTwips, height_twips: operation.image.heightTwips, alt_text: operation.image.altText },
      };
    case 'replace_image':
      return {
        op: operation.op, anchor: toWireAnchor(operation.anchor),
        image: { bytes: operation.image.bytes, format: operation.image.format, width_twips: operation.image.widthTwips, height_twips: operation.image.heightTwips, alt_text: operation.image.altText },
        ...(operation.placementIndex == null ? {} : { placement_index: operation.placementIndex }),
      };
    case 'set_image_properties': {
      const { sizeTwips: size, offsetTwips: offset } = operation;
      return {
        op: operation.op, anchor: toWireAnchor(operation.anchor), placement_index: operation.placementIndex,
        size_twips: size ? { width_twips: size.widthTwips, height_twips: size.heightTwips } : null,
        alt_text: operation.altText ?? null,
        offset_twips: offset ? { horizontal_twips: offset.horizontalTwips, vertical_twips: offset.verticalTwips } : null,
      };
    }
    case 'insert_hyperlink':
      return { op: operation.op, anchor: toWireAnchor(operation.anchor), start: operation.start, end: operation.end, expected_text: operation.expectedText, url: operation.url };
    case 'insert_note':
      return { op: operation.op, kind: operation.kind, anchor: toWireAnchor(operation.anchor), offset: operation.offset, text: operation.text };
    case 'insert_field':
      return { op: operation.op, anchor: toWireAnchor(operation.anchor), offset: operation.offset, field: toWireFieldSpec(operation.field) };
    case 'set_header_footer':
      // Only the fields a caller set, so a one-line default stays the wire row it always was.
      return {
        op: operation.op, kind: operation.kind, text: operation.text, page_number: operation.pageNumber, alignment: operation.alignment,
        ...(operation.variant === undefined ? {} : { variant: operation.variant }),
        ...(operation.section == null ? {} : { section: operation.section }),
        ...(operation.lines?.length ? { lines: operation.lines } : {}),
        ...(operation.pageCount ? { page_count: true } : {}),
      };
    case 'set_header_footer_image':
      return {
        op: operation.op, kind: operation.kind,
        ...(operation.variant === undefined ? {} : { variant: operation.variant }),
        ...(operation.section == null ? {} : { section: operation.section }),
        image: { bytes: operation.image.bytes, format: operation.image.format, width_twips: operation.image.widthTwips, height_twips: operation.image.heightTwips, alt_text: operation.image.altText },
      };
    case 'set_header_footer_options':
      // Only the options a caller set: an absent one is left alone.
      return {
        op: operation.op,
        ...(operation.section == null ? {} : { section: operation.section }),
        ...(operation.differentFirstPage == null ? {} : { different_first_page: operation.differentFirstPage }),
        ...(operation.differentOddEven == null ? {} : { different_odd_even: operation.differentOddEven }),
      };
    case 'set_page_setup': {
      const { orientation, size, margins } = operation.setup;
      const setup: WireDocxPageSetup = {};
      if (orientation) setup.orientation = orientation;
      if (size) setup.size = { width_twips: size.widthTwips, height_twips: size.heightTwips };
      if (margins) setup.margins = { top_twips: margins.topTwips, right_twips: margins.rightTwips, bottom_twips: margins.bottomTwips, left_twips: margins.leftTwips };
      // Only when set, so a whole-document row stays the wire row it always was.
      return { op: operation.op, setup, ...(operation.section == null ? {} : { section: operation.section }) };
    }
    case 'reply_comment':
      return { op: operation.op, parent_id: operation.parentId, text: operation.text };
    case 'set_comment_resolved':
      return { op: operation.op, comment_id: operation.commentId, resolved: operation.resolved };
    case 'set_paragraph_text':
      return { op: 'set_paragraph_text', anchor: toWireAnchor(operation.anchor), text: operation.text };
    case 'insert_paragraph':
      return {
        op: 'insert_paragraph', after: operation.after ? toWireAnchor(operation.after) : null,
        text: operation.text, style: operation.style ?? null,
      };
    case 'delete_paragraph':
      return { op: 'delete_paragraph', anchor: toWireAnchor(operation.anchor) };
    case 'insert_table':
      return {
        op: 'insert_table', after: operation.after ? toWireAnchor(operation.after) : null,
        table: { rows: operation.table.rows, header_rows: operation.table.headerRows, column_widths_twips: operation.table.columnWidthsTwips },
      };
    case 'edit_table': {
      const { action } = operation;
      return {
        op: 'edit_table', anchor: toWireAnchor(operation.anchor),
        action: action.kind === 'set_column_widths' ? { kind: action.kind, widths_twips: action.widthsTwips } : action,
      };
    }
    case 'add_comment':
      return { op: 'add_comment', anchor: toWireAnchor(operation.anchor), text: operation.text };
    case 'delete_comment':
      return { op: 'delete_comment', comment_id: operation.commentId };
    case 'accept_changes':
    case 'reject_changes':
      return {
        op: operation.op,
        scope: operation.scope ? toWireAnchor(operation.scope) : null,
        by_author: operation.byAuthor,
      };
  }
}

function fromWireOperation(operation: WireDocxOperation): DocxOperation {
  switch (operation.op) {
    case 'resolve_change':
      return { ...operation, identity: { ...operation.identity, revision: fromWireCoreRevision(operation.identity.revision) } };
    case 'replace_text_range':
    case 'add_comment_text_range':
      return { op: operation.op, anchor: fromWireAnchor(operation.anchor), start: operation.start, end: operation.end, expectedText: operation.expected_text, text: operation.text };
    case 'replace_all_text':
      return {
        op: operation.op, find: operation.find, replace: operation.replace,
        matchCase: operation.match_case, wholeWord: operation.whole_word,
        scope: operation.scope ? fromWireAnchor(operation.scope) : null,
        maxReplacements: operation.max_replacements,
      };
    case 'replace_text_span':
      return {
        op: operation.op,
        start: { anchor: fromWireAnchor(operation.start.anchor), offset: operation.start.offset },
        end: { anchor: fromWireAnchor(operation.end.anchor), offset: operation.end.offset },
        expectedText: operation.expected_text,
        text: operation.text,
      };
    case 'insert_text':
      return {
        op: operation.op, anchor: fromWireAnchor(operation.anchor), offset: operation.offset, text: operation.text,
        ...(operation.after_objects == null ? {} : { afterObjects: operation.after_objects }),
      };
    case 'insert_formatted_text':
      return {
        op: operation.op, anchor: fromWireAnchor(operation.anchor), offset: operation.offset,
        runs: operation.runs.map((run) => ({ text: run.text, format: fromWireRunFormat(run.format) })),
        ...(operation.after_objects == null ? {} : { afterObjects: operation.after_objects }),
      };
    case 'split_paragraph':
      return { op: operation.op, anchor: fromWireAnchor(operation.anchor), offset: operation.offset };
    case 'join_paragraph':
      return { op: operation.op, anchor: fromWireAnchor(operation.anchor) };
    case 'insert_break':
      return { op: operation.op, anchor: fromWireAnchor(operation.anchor), offset: operation.offset, kind: operation.kind };
    case 'format_text_range':
      return { op: operation.op, anchor: fromWireAnchor(operation.anchor), start: operation.start, end: operation.end, expectedText: operation.expected_text, format: fromWireRunFormat(operation.format) };
    case 'format_paragraph':
      return { op: operation.op, anchor: fromWireAnchor(operation.anchor), format: fromWireParagraphFormat(operation.format) };
    case 'insert_image':
      return {
        op: operation.op, after: operation.after ? fromWireAnchor(operation.after) : null,
        ...(operation.before ? { before: fromWireAnchor(operation.before) } : {}),
        image: { bytes: operation.image.bytes, format: operation.image.format, widthTwips: operation.image.width_twips, heightTwips: operation.image.height_twips, altText: operation.image.alt_text },
      };
    case 'replace_image':
      return {
        op: operation.op, anchor: fromWireAnchor(operation.anchor),
        image: { bytes: operation.image.bytes, format: operation.image.format, widthTwips: operation.image.width_twips, heightTwips: operation.image.height_twips, altText: operation.image.alt_text },
        ...(operation.placement_index == null ? {} : { placementIndex: operation.placement_index }),
      };
    case 'set_image_properties': {
      const { size_twips: size, offset_twips: offset } = operation;
      return {
        op: operation.op, anchor: fromWireAnchor(operation.anchor), placementIndex: operation.placement_index,
        sizeTwips: size ? { widthTwips: size.width_twips, heightTwips: size.height_twips } : null,
        altText: operation.alt_text ?? null,
        offsetTwips: offset ? { horizontalTwips: offset.horizontal_twips, verticalTwips: offset.vertical_twips } : null,
      };
    }
    case 'insert_hyperlink':
      return { op: operation.op, anchor: fromWireAnchor(operation.anchor), start: operation.start, end: operation.end, expectedText: operation.expected_text, url: operation.url };
    case 'insert_note':
      return { op: operation.op, kind: operation.kind, anchor: fromWireAnchor(operation.anchor), offset: operation.offset, text: operation.text };
    case 'insert_field':
      return { op: operation.op, anchor: fromWireAnchor(operation.anchor), offset: operation.offset, field: fromWireFieldSpec(operation.field) };
    case 'set_header_footer':
      return {
        op: operation.op, kind: operation.kind, text: operation.text, pageNumber: operation.page_number, alignment: operation.alignment ?? null,
        ...(operation.variant === undefined ? {} : { variant: operation.variant }),
        ...(operation.section == null ? {} : { section: operation.section }),
        ...(operation.lines?.length ? { lines: operation.lines } : {}),
        ...(operation.page_count ? { pageCount: true } : {}),
      };
    case 'set_header_footer_image':
      return {
        op: operation.op, kind: operation.kind,
        ...(operation.variant === undefined ? {} : { variant: operation.variant }),
        ...(operation.section == null ? {} : { section: operation.section }),
        image: { bytes: operation.image.bytes, format: operation.image.format, widthTwips: operation.image.width_twips, heightTwips: operation.image.height_twips, altText: operation.image.alt_text },
      };
    case 'set_header_footer_options':
      return {
        op: operation.op,
        ...(operation.section == null ? {} : { section: operation.section }),
        ...(operation.different_first_page == null ? {} : { differentFirstPage: operation.different_first_page }),
        ...(operation.different_odd_even == null ? {} : { differentOddEven: operation.different_odd_even }),
      };
    case 'set_page_setup': {
      const { orientation, size, margins } = operation.setup;
      return {
        op: operation.op,
        setup: {
          orientation: orientation ?? null,
          size: size ? { widthTwips: size.width_twips, heightTwips: size.height_twips } : null,
          margins: margins ? { topTwips: margins.top_twips, rightTwips: margins.right_twips, bottomTwips: margins.bottom_twips, leftTwips: margins.left_twips } : null,
        },
        ...(operation.section == null ? {} : { section: operation.section }),
      };
    }
    case 'reply_comment':
      return { op: operation.op, parentId: operation.parent_id, text: operation.text };
    case 'set_comment_resolved':
      return { op: operation.op, commentId: operation.comment_id, resolved: operation.resolved };
    case 'set_paragraph_text':
      return { op: 'set_paragraph_text', anchor: fromWireAnchor(operation.anchor), text: operation.text };
    case 'insert_paragraph':
      return {
        op: 'insert_paragraph', after: operation.after ? fromWireAnchor(operation.after) : null,
        text: operation.text, style: operation.style ?? null,
      };
    case 'delete_paragraph':
      return { op: 'delete_paragraph', anchor: fromWireAnchor(operation.anchor) };
    case 'insert_table':
      return {
        op: 'insert_table', after: operation.after ? fromWireAnchor(operation.after) : null,
        table: { rows: operation.table.rows, headerRows: operation.table.header_rows, columnWidthsTwips: operation.table.column_widths_twips },
      };
    case 'edit_table': {
      const { action } = operation;
      return {
        op: 'edit_table', anchor: fromWireAnchor(operation.anchor),
        action: action.kind === 'set_column_widths' ? { kind: action.kind, widthsTwips: action.widths_twips } : action,
      };
    }
    case 'add_comment':
      return { op: 'add_comment', anchor: fromWireAnchor(operation.anchor), text: operation.text };
    case 'delete_comment':
      return { op: 'delete_comment', commentId: operation.comment_id };
    case 'accept_changes':
    case 'reject_changes':
      return {
        op: operation.op,
        scope: operation.scope ? fromWireAnchor(operation.scope) : null,
        byAuthor: operation.by_author,
      };
  }
}

/** A page number's `pageCount` is the wire's `page_count`; every other
 *  field spec travels as it is. */
function toWireFieldSpec(field: DocxFieldSpec): WireDocxFieldSpec {
  return field.kind === 'page_number' ? { kind: field.kind, ...(field.pageCount ? { page_count: true } : {}) } : field;
}

function fromWireFieldSpec(field: WireDocxFieldSpec): DocxFieldSpec {
  return field.kind === 'page_number' ? { kind: field.kind, ...(field.page_count ? { pageCount: true } : {}) } : field;
}

export function toWireTransaction(transaction: DocxTransaction): WireDocxTransaction {
  const wire: WireDocxTransaction = {
    base_revision: transaction.baseRevision ? toWireCoreRevision(transaction.baseRevision) : null,
    track_changes: transaction.trackChanges,
    author: transaction.author,
    edits: transaction.edits.map(toWireOperation),
  };
  if (transaction.date != null) wire.date = transaction.date;
  return wire;
}

function fromWireTransaction(transaction: WireDocxTransaction): DocxTransaction {
  return {
    baseRevision: transaction.base_revision
      ? fromWireCoreRevision(transaction.base_revision)
      : null,
    trackChanges: transaction.track_changes,
    author: transaction.author,
    date: transaction.date ?? null,
    edits: transaction.edits.map(fromWireOperation),
  };
}

function fromWireReceipt(receipt: WireDocxEditReceipt): DocxEditReceipt {
  return {
    baseRevision: fromWireCoreRevision(receipt.base_revision),
    outputRevision: fromWireCoreRevision(receipt.output_revision),
    baseRevisionGuarded: receipt.base_revision_guarded,
    steps: receipt.steps.map((step) => ({
      op: step.op,
      part: step.part,
      anchor: step.anchor ? fromWireAnchor(step.anchor) : null,
      tracked: step.tracked,
      warnings: step.warnings,
      verified: step.verified,
      detail: step.detail,
      changes: step.changes ?? null,
      replacements: step.replacements ?? null,
    })),
    preservation: {
      partsPatched: receipt.preservation.parts_patched,
      partsAdded: receipt.preservation.parts_added,
      partsRemoved: receipt.preservation.parts_removed,
      partsCopied: receipt.preservation.parts_copied,
      untouchedPartsByteIdentical: receipt.preservation.untouched_parts_byte_identical,
      mismatchedParts: receipt.preservation.mismatched_parts,
    },
    verification: {
      reopened: receipt.verification.reopened,
      structure: fromWireStructure(receipt.verification.structure),
      checksRun: receipt.verification.checks_run,
      checksFailed: receipt.verification.checks_failed,
      passed: receipt.verification.passed,
    },
  };
}

function fromWireRevision(revision: WireDocxFileRevision): DocxFileRevision {
  return {
    byteSize: revision.byte_size,
    modifiedMillis: revision.modified_millis,
    contentHash: revision.content_hash,
  };
}

function toWireRevision(revision: DocxFileRevision): WireDocxFileRevision {
  return {
    byte_size: revision.byteSize,
    modified_millis: revision.modifiedMillis,
    content_hash: revision.contentHash,
  };
}

function fromWireParagraph(
  paragraph: WireDocxOpenResponse['paragraphs'][number]
): DocxParagraph {
  return {
    anchor: fromWireAnchor(paragraph.anchor),
    ordinal: paragraph.ordinal,
    partKind: paragraph.part_kind,
    text: paragraph.text,
    styleId: paragraph.style_id,
    numberingId: paragraph.numbering_id,
    numberingLevel: paragraph.numbering_level,
    listLabel: paragraph.list_label,
    alignment: paragraph.alignment ?? null,
    layout: fromWireLayout(paragraph.layout ?? {}),
    runs: paragraph.runs.map(fromWireRun),
    markChange: fromWireChange(paragraph.mark_change),
    bookmarks: paragraph.bookmarks,
    commentIds: paragraph.comment_ids,
    explicitPageBreaks: paragraph.explicit_page_breaks,
    inTable: paragraph.in_table,
    tableOrdinal: paragraph.table_ordinal,
    parentParagraphId: paragraph.parent_paragraph_id ?? null,
    alternate: paragraph.alternate
      ? { branch: paragraph.alternate.branch, twinOrdinal: paragraph.alternate.twin_ordinal }
      : null,
  };
}

function bool(source: Record<string, boolean>, key: string): boolean {
  return source[key] === true;
}

function number(source: Record<string, number | boolean>, key: string): number {
  const value = source[key];
  return typeof value === 'number' ? value : 0;
}

function fromWireStructure(structure: Record<string, number | boolean>): DocxStructure {
  return {
    partCount: number(structure, 'part_count'),
    expandedBytes: number(structure, 'expanded_bytes'),
    sectionCount: number(structure, 'section_count'),
    paragraphCount: number(structure, 'paragraph_count'),
    runCount: number(structure, 'run_count'),
    tableCount: number(structure, 'table_count'),
    tableRowCount: number(structure, 'table_row_count'),
    tableCellCount: number(structure, 'table_cell_count'),
    imageCount: number(structure, 'image_count'),
    linkCount: number(structure, 'link_count'),
    headerCount: number(structure, 'header_count'),
    footerCount: number(structure, 'footer_count'),
    commentCount: number(structure, 'comment_count'),
    trackedChangeCount: number(structure, 'tracked_change_count'),
    bookmarkCount: number(structure, 'bookmark_count'),
    explicitPageBreakCount: number(structure, 'explicit_page_break_count'),
    hasMacros: structure.has_macros === true,
  };
}

function normalizeOpen(value: WireDocxOpenResponse): GlassDocxOpenResponse {
  return {
    path: value.path,
    title: value.title,
    format: value.format,
    capabilities: {
      retainedPackage: bool(value.capabilities, 'retained_package'),
      semanticInspection: bool(value.capabilities, 'semantic_inspection'),
      search: bool(value.capabilities, 'search'),
      textSelection: bool(value.capabilities, 'text_selection'),
      links: bool(value.capabilities, 'links'),
      stableCitations: bool(value.capabilities, 'stable_citations'),
      comments: bool(value.capabilities, 'comments'),
      trackedChanges: bool(value.capabilities, 'tracked_changes'),
      edits: bool(value.capabilities, 'edits'),
      review: bool(value.capabilities, 'review'),
      versionedSaving: bool(value.capabilities, 'versioned_saving'),
    },
    limits: {
      maxSourceBytes: number(value.limits, 'max_source_bytes'),
      maxParts: number(value.limits, 'max_parts'),
      maxPartBytes: number(value.limits, 'max_part_bytes'),
      maxExpandedBytes: number(value.limits, 'max_expanded_bytes'),
      maxParagraphs: number(value.limits, 'max_paragraphs'),
    },
    structure: fromWireStructure(value.structure),
    paragraphs: value.paragraphs.map(fromWireParagraph),
    tables: value.tables.map((table) => ({
      ordinal: table.ordinal,
      part: table.part,
      rowCount: table.row_count,
      cellCount: table.cell_count,
      paragraphOrdinals: table.paragraph_ordinals,
      rows: table.rows.map((row) => ({
        ordinal: row.ordinal,
        cells: row.cells.map((cell) => ({
          ordinal: cell.ordinal,
          text: cell.text,
          paragraphOrdinals: cell.paragraph_ordinals,
          columnSpan: cell.column_span,
          verticalMerge: cell.vertical_merge ?? null,
        })),
      })),
      headerRows: table.header_rows,
      columnWidthsTwips: table.column_widths_twips,
    })),
    images: value.images.map(fromWireImage),
    links: value.links.map((link) => ({
      anchor: fromWireAnchor(link.anchor),
      runIndex: link.run_index,
      target: link.target,
      kind: link.kind,
    })),
    comments: value.comments.map((comment) => ({
      id: comment.id, author: comment.author, date: comment.date, text: comment.text,
      parentId: comment.parent_id ?? null, paragraphId: comment.paragraph_id ?? null,
      durableId: comment.durable_id ?? null, dateUtc: comment.date_utc ?? null,
      done: comment.done ?? false, paragraphs: (comment.paragraphs ?? []).map(fromWireParagraph),
    })),
    commentThreadWarning: value.comment_thread_warning ?? null,
    trackedChanges: (value.tracked_changes ?? []).map((change) => ({
      identity: { ...change.identity, revision: fromWireCoreRevision(change.identity.revision) },
      author: change.author, authors: change.authors, date: change.date,
      paragraphOrdinal: change.paragraph_ordinal, paragraphOrdinals: change.paragraph_ordinals,
      description: change.description,
    })),
    reviewWarnings: value.review_warnings ?? [],
    paragraphStyles: value.paragraph_styles ?? [],
    fonts: value.fonts ?? [],
    limitations: value.limitations.map((limitation) => ({ code: limitation.code, detail: limitation.detail })),
    limitationsComplete: value.limitations_complete,
    imagePlacements: value.image_placements?.map(fromWireImagePlacement) ?? null,
    sections: value.sections?.map(fromWireSection) ?? null,
    history: fromWireHistory(value.history),
    revision: fromWireRevision(value.revision),
    readerCompatibility: {
      renderer: value.reader_compatibility.renderer,
      pagination: value.reader_compatibility.pagination,
      fidelityWarnings: value.reader_compatibility.fidelity_warnings,
    },
    preferredExternalApp: value.preferred_external_app,
  };
}

function fromWireHeaderFooterRef(slot: WireDocxHeaderFooterRef): DocxHeaderFooterRef {
  return {
    variant: slot.variant, shown: slot.shown, part: slot.part, inheritedFrom: slot.inherited_from,
    replaceable: slot.replaceable, text: slot.text,
  };
}

function fromWireSection(section: WireDocxSection): DocxSection {
  const { orientation, size, margins } = section.page;
  const page: DocxPageSetup = {};
  if (orientation) page.orientation = orientation;
  if (size) page.size = { widthTwips: size.width_twips, heightTwips: size.height_twips };
  if (margins) page.margins = { topTwips: margins.top_twips, rightTwips: margins.right_twips, bottomTwips: margins.bottom_twips, leftTwips: margins.left_twips };
  return {
    ordinal: section.ordinal,
    firstParagraphOrdinal: section.first_paragraph_ordinal,
    lastParagraphOrdinal: section.last_paragraph_ordinal,
    start: section.start,
    page,
    titlePage: section.title_page,
    headers: section.headers.map(fromWireHeaderFooterRef),
    footers: section.footers.map(fromWireHeaderFooterRef),
  };
}

function fromWireImagePlacement(placement: WireDocxImagePlacement): DocxImagePlacement {
  const geometry = placement.geometry;
  return {
    placementIndex: placement.placement_index,
    anchor: fromWireAnchor(placement.anchor),
    paragraphImageOnly: placement.paragraph_image_only,
    paragraphOrdinal: placement.paragraph_ordinal,
    partKind: placement.part_kind,
    inTable: placement.in_table,
    parentParagraphId: placement.parent_paragraph_id,
    kind: placement.kind,
    relationshipId: placement.relationship_id,
    media: placement.media ? fromWireImage(placement.media) : null,
    externalTarget: placement.external_target,
    altText: placement.alt_text,
    geometry: {
      widthEmu: geometry.width_emu,
      heightEmu: geometry.height_emu,
      status: geometry.status,
      editSizeTwips: geometry.edit_size_twips
        ? { widthTwips: geometry.edit_size_twips.width_twips, heightTwips: geometry.edit_size_twips.height_twips }
        : null,
      roundedToWholeTwips: geometry.rounded_to_whole_twips,
      fitsInsertImageSizeLimits: geometry.fits_insert_image_size_limits,
    },
    position: placement.position
      ? { horizontal: fromWireAxisPosition(placement.position.horizontal), vertical: fromWireAxisPosition(placement.position.vertical) }
      : null,
    warnings: placement.warnings,
  };
}

function fromWireAxisPosition(axis: WireDocxImageAxisPosition): DocxImageAxisPosition {
  return { relativeFrom: axis.relative_from, offsetTwips: axis.offset_twips, align: axis.align };
}

function fromWireImage(image: WireDocxOpenResponse['images'][number]): DocxImage {
  return {
    part: image.part,
    contentType: image.content_type,
    byteSize: image.byte_size,
    contentHash: image.content_hash,
  };
}

function decodeBase64(value: string): Uint8Array {
  const binary = window.atob(value);
  const bytes = new Uint8Array(binary.length);
  for (let offset = 0; offset < binary.length; offset += 65_536) {
    const end = Math.min(offset + 65_536, binary.length);
    for (let index = offset; index < end; index += 1) {
      bytes[index] = binary.charCodeAt(index);
    }
  }
  return bytes;
}

export const glassDocxService: GlassDocxService = {
  async open(path) {
    return normalizeOpen(await api.glassDocxOpen({ path }));
  },

  async readSource(descriptor) {
    const response = await api.glassDocxReadSource({
      path: descriptor.path,
      expected_revision: toWireRevision(descriptor.revision),
    });
    if (response.revision.content_hash !== descriptor.revision.contentHash) {
      throw new Error('The DOCX changed outside GlassWork before rendering. Reload it.');
    }
    return decodeBase64(response.source_base64);
  },

  async search({ path, query, maxResults = 200 }) {
    const values: WireDocxSearchHit[] = await api.glassDocxSearch({
      path,
      query,
      max_results: maxResults,
    });
    return values.map((value) => ({
      anchor: fromWireAnchor(value.anchor),
      excerpt: value.excerpt,
      paragraphOrdinal: value.paragraph_ordinal,
    }));
  },

  async resolveAnchor(path, anchor) {
    const value: WireDocxResolvedAnchor = await api.glassDocxResolveAnchor({
      path,
      anchor: toWireAnchor(anchor),
    });
    return {
      anchor: fromWireAnchor(value.anchor),
      paragraph: fromWireParagraph(value.paragraph),
      label: value.label,
    };
  },

  async fileStatus(descriptor) {
    const value = await api.glassDocxFileStatus({
      path: descriptor.path,
      expected_revision: toWireRevision(descriptor.revision),
    });
    return {
      status: value.status,
      currentRevision: value.current_revision
        ? fromWireRevision(value.current_revision)
        : null,
    };
  },

  async openExternal(path, app) {
    await api.glassDocxOpenExternal({ path, app });
  },

  async apply(descriptor, transaction, save = 'new_version') {
    return appliedResult(await api.glassDocxApply({
      path: descriptor.path,
      transaction: toWireTransaction(transaction),
      save,
    }));
  },

  async insertImage(descriptor, image, save = 'new_version') {
    return appliedResult(await api.glassDocxInsertImage({
      path: descriptor.path,
      base_revision: toWireCoreRevision(descriptor.revision),
      after: image.after ? toWireAnchor(image.after) : null,
      before: image.before ? toWireAnchor(image.before) : null,
      image_path: image.imagePath,
      alt_text: image.altText,
      track_changes: image.trackChanges ?? false,
      save,
    }));
  },

  async replaceImage(descriptor, image, save = 'new_version') {
    return appliedResult(await api.glassDocxReplaceImage({
      path: descriptor.path,
      base_revision: toWireCoreRevision(descriptor.revision),
      anchor: toWireAnchor(image.anchor),
      placement_index: image.placementIndex,
      image_path: image.imagePath,
      alt_text: image.altText,
      track_changes: image.trackChanges ?? false,
      save,
    }));
  },

  async undo(descriptor, before = null) {
    return historyResult(await api.glassDocxUndo({
      path: descriptor.path,
      expected_revision: toWireRevision(descriptor.revision),
      before,
    }));
  },

  async redo(descriptor) {
    return historyResult(await api.glassDocxRedo({
      path: descriptor.path,
      expected_revision: toWireRevision(descriptor.revision),
    }));
  },

  async setHeaderFooterImage(descriptor, image, save = 'new_version') {
    return appliedResult(await api.glassDocxSetHeaderFooterImage({
      path: descriptor.path,
      base_revision: toWireCoreRevision(descriptor.revision),
      kind: image.kind,
      variant: image.variant,
      section: image.section,
      image_path: image.imagePath,
      alt_text: image.altText,
      track_changes: image.trackChanges ?? false,
      save,
    }));
  },
};

/** An older host sends no history: nothing to undo there. */
function fromWireHistory(history: WireDocxOpenResponse['history'] | undefined): DocxReaderHistory {
  return {
    canUndo: history?.can_undo === true,
    canRedo: history?.can_redo === true,
    save: typeof history?.save === 'number' ? history.save : null,
  };
}

/** Undo and redo write an earlier save's bytes back: the file on disk must
 *  hash to the revision the host says it restored. */
function historyResult(response: GlassDocxHistoryResponse): DocxHistoryResult {
  if (response.revision.content_hash !== response.to_revision.content_hash) {
    throw new Error(`GlassDocx restored ${response.output_path} but its hash does not match the revision it names.`);
  }
  return {
    outputPath: response.output_path,
    revision: fromWireRevision(response.revision),
    history: fromWireHistory(response.history),
    wire: { from_revision: response.from_revision, to_revision: response.to_revision },
  };
}

/** One mapping for every command that applies a transaction. */
function appliedResult(response: GlassDocxApplyResponse): DocxApplyResult {
  const receipt = fromWireReceipt(response.receipt);
  // The file on disk must be the bytes the core verified; a host that
  // reports a path whose hash differs from the receipt is not trusted.
  if (
    response.output_path
    && response.revision?.content_hash !== receipt.outputRevision.contentHash
  ) {
    throw new Error(
      `GlassDocx wrote ${response.output_path} but its hash does not match the verified output revision.`
    );
  }
  return {
    outputPath: response.output_path,
    savedInPlace: response.saved_in_place === true,
    revision: response.revision ? fromWireRevision(response.revision) : null,
    transaction: fromWireTransaction(response.transaction),
    receipt,
    wire: { transaction: response.transaction, receipt: response.receipt },
  };
}
