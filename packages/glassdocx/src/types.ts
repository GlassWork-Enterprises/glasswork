/** Public host-neutral GlassDocx semantic contract. File policy and IPC stay in adapters. */
export interface DocxAnchor {
  kind: 'docx';
  /** Copy from inspection; guards character offsets across text-model changes. */
  textVersion?: number | null;
  /** Copy from inspection; names the revision the anchor was read from. A
   *  write refuses an anchor read from another revision. */
  revision?: string | null;
  part: string;
  paragraphId?: string | null;
  runStart?: number | null;
  runEnd?: number | null;
  bookmark?: string | null;
  text?: string | null;
}



export type DocxFormat = 'docx' | 'docm';

export type DocxPartKind =
  | 'main_document'
  | 'header'
  | 'footer'
  | 'footnotes'
  | 'endnotes'
  | 'comments'
  | 'other';


export interface DocxCapabilities {
  retainedPackage: boolean;
  semanticInspection: boolean;
  search: boolean;
  textSelection: boolean;
  links: boolean;
  stableCitations: boolean;
  comments: boolean;
  trackedChanges: boolean;
  edits: boolean;
  /** Accept/reject of tracked changes through typed transactions. */
  review: boolean;
  versionedSaving: boolean;
}


export interface DocxResourceLimits {
  maxSourceBytes: number;
  maxParts: number;
  maxPartBytes: number;
  maxExpandedBytes: number;
  maxParagraphs: number;
}


export type DocxChangeKind = 'inserted' | 'deleted' | 'moved_from' | 'moved_to';


/** One tracked revision mark: what happened, by whom, when. */
export interface DocxChange {
  kind: DocxChangeKind;
  author: string | null;
  date: string | null;
}


/** The formatting fields are the run's DIRECT formatting: a size its style
 *  gives, a theme font and a theme colour all read as `null`. */
export interface DocxRun {
  index: number;
  text: string;
  bold: boolean;
  italic: boolean;
  underline: boolean;
  strike: boolean;
  fontFamily?: string | null;
  /** Half-points: 24 is 12 pt. */
  fontSizeHalfPoints?: number | null;
  /** `RRGGBB` or `auto`. */
  color?: string | null;
  highlight?: DocxHighlight | null;
  verticalAlign?: DocxVerticalAlign | null;
  change: DocxChange | null;
  hyperlink?: string | null;
}


export interface DocxListLabel {
  level: number;
  text: string | null;
  suffix: string;
  format: string;
  warning: string | null;
}


export interface DocxParagraph {
  anchor: DocxAnchor;
  ordinal: number;
  partKind: DocxPartKind;
  text: string;
  styleId?: string | null;
  numberingId?: string | null;
  numberingLevel?: number | null;
  listLabel?: DocxListLabel | null;
  /** The paragraph's own alignment; absent means its style decides. */
  alignment?: DocxAlignment | null;
  /** The paragraph's own indents, spacing and pagination; absent when it
   *  sets none. */
  layout?: DocxParagraphLayout | null;
  runs: DocxRun[];
  /** A tracked change on the paragraph mark itself (an inserted or deleted
   *  paragraph), as opposed to one on its runs. */
  markChange: DocxChange | null;
  bookmarks: string[];
  commentIds: string[];
  explicitPageBreaks: number;
  inTable: boolean;
  tableOrdinal?: number | null;
  parentParagraphId?: string | null;
  /** Which copy of a text box Word saved twice this paragraph is. Ordinals
   *  count both copies; search reads only `choice`, and edits there reach
   *  both. */
  alternate?: DocxAlternate | null;
}


/** `choice` is the copy Word 2010+ shows; `fallback` is the legacy VML copy
 *  older readers show, which search skips and edits never address. */
export type DocxAlternateBranch = 'choice' | 'fallback';


export interface DocxAlternate {
  branch: DocxAlternateBranch;
  /** The same paragraph in the other copy; null when the copies cannot be
   *  paired, and then edits to either are refused. */
  twinOrdinal: number | null;
}


export interface DocxTable {
  ordinal: number;
  part: string;
  rowCount: number;
  cellCount: number;
  paragraphOrdinals: number[];
  rows: DocxTableRow[];
  /** Leading rows that repeat on each page; a flagged row after a plain row
   *  does not repeat and is not counted. */
  headerRows: number;
  /** The table grid's column widths in twips; 0 for a column without one. */
  columnWidthsTwips: number[];
}


export interface DocxTableRow {
  ordinal: number;
  cells: DocxTableCell[];
}


export interface DocxTableCell {
  ordinal: number;
  text: string;
  paragraphOrdinals: number[];
  columnSpan: number;
  /** Absent for a cell that is not merged vertically. */
  verticalMerge?: DocxVerticalMerge | null;
}

export type DocxVerticalMerge = 'restart' | 'continue';


export interface DocxImage {
  part: string;
  contentType: string;
  byteSize: number;
  contentHash: string;
}


/** Where one picture sits in the document (`DocxDocument::image_placements`). */
export interface DocxImagePlacement {
  placementIndex: number;
  /** Names the paragraph holding the picture, not the picture alone. */
  anchor: DocxAnchor;
  /** The paragraph shows this picture and nothing else: `replace_image` without `placementIndex` accepts only such a paragraph. */
  paragraphImageOnly: boolean;
  paragraphOrdinal: number;
  partKind: DocxPartKind;
  inTable: boolean;
  parentParagraphId: string | null;
  kind: DocxImagePlacementKind;
  relationshipId: string | null;
  media: DocxImage | null;
  externalTarget: string | null;
  /** The alt text as saved (`wp:docPr/@descr`). */
  altText: string | null;
  geometry: DocxImageGeometry;
  /** A floating picture's position; null for an inline one, and for one
   *  placed by `simplePos` or without both position elements. */
  position: DocxImagePosition | null;
  warnings: string[];
}

/** A floating picture's `wp:positionH` and `wp:positionV`, as saved. */
export interface DocxImagePosition {
  horizontal: DocxImageAxisPosition;
  vertical: DocxImageAxisPosition;
}

/** One axis: an offset or an alignment from the frame `relativeFrom` names. */
export interface DocxImageAxisPosition {
  /** `column`, `page`, `margin`, `paragraph`, ... as saved. */
  relativeFrom: string | null;
  /** Nearest whole twips; null when the axis is aligned or the offset unreadable. */
  offsetTwips: number | null;
  /** `left`, `center`, `right`, `top`, ... as saved. */
  align: string | null;
}

/** A floating picture's offsets from the frames it is positioned against. */
export interface DocxImageOffsetTwips {
  horizontalTwips: number;
  verticalTwips: number;
}

export type DocxImagePlacementKind = 'inline' | 'floating';

export type DocxImageGeometryStatus = 'valid' | 'missing' | 'invalid' | 'unsupported';

export interface DocxImageGeometry {
  /** The source attribute strings, including invalid values. */
  widthEmu: string | null;
  heightEmu: string | null;
  status: DocxImageGeometryStatus;
  /** Nearest whole twips; absent when conversion is unsafe. */
  editSizeTwips: DocxImageSizeTwips | null;
  roundedToWholeTwips: boolean;
  fitsInsertImageSizeLimits: boolean;
}

export interface DocxImageSizeTwips {
  widthTwips: number;
  heightTwips: number;
}


export type DocxLinkKind = 'external' | 'bookmark' | 'package';


export interface DocxLink {
  anchor: DocxAnchor;
  runIndex: number;
  target: string;
  kind: DocxLinkKind;
}


export interface DocxComment {
  id: string;
  author?: string | null;
  date?: string | null;
  text: string;
  parentId?: string | null;
  paragraphId?: string | null;
  durableId?: string | null;
  dateUtc?: string | null;
  done?: boolean;
  paragraphs?: DocxParagraph[];
}


export interface DocxStructure {
  partCount: number;
  expandedBytes: number;
  sectionCount: number;
  paragraphCount: number;
  runCount: number;
  tableCount: number;
  tableRowCount: number;
  tableCellCount: number;
  imageCount: number;
  linkCount: number;
  headerCount: number;
  footerCount: number;
  commentCount: number;
  trackedChangeCount: number;
  bookmarkCount: number;
  explicitPageBreakCount: number;
  hasMacros: boolean;
}


export interface DocxSearchHit {
  anchor: DocxAnchor;
  excerpt: string;
  paragraphOrdinal: number;
}


export interface DocxResolvedAnchor {
  anchor: DocxAnchor;
  paragraph: DocxParagraph;
  label: string;
}


/** Content identity of one package: the core's revision, without the host's
 *  file mtime. Equal bytes carry equal revisions. */
export interface DocxRevision {
  byteSize: number;
  contentHash: string;
}


/** The reader's editing vocabulary — the same typed operations the agent's
 *  `docx_edit` compiles to. `scope: null` means the whole document. */
export type DocxRevisionKind =
  | 'run_insertion' | 'run_deletion' | 'move_source' | 'move_destination'
  | 'paragraph_mark_insertion' | 'paragraph_mark_deletion'
  | 'paragraph_mark_move_source' | 'paragraph_mark_move_destination'
  | 'row_insertion' | 'row_deletion' | 'cell_insertion' | 'cell_merge' | 'cell_deletion'
  | 'run_property_change' | 'paragraph_property_change' | 'section_property_change'
  | 'table_property_change' | 'row_property_change' | 'cell_property_change'
  | 'table_grid_change' | 'numbering_change';


export interface DocxRevisionKey { start: number; id: string | null; kind: DocxRevisionKind }

export interface DocxChangeIdentity { revision: DocxRevision; part: string; members: DocxRevisionKey[] }

export interface DocxTrackedChange {
  identity: DocxChangeIdentity;
  author: string | null;
  authors: string[];
  date: string | null;
  paragraphOrdinal: number | null;
  paragraphOrdinals: number[];
  description: string;
}


export type DocxOperation =
  | { op: 'resolve_change'; identity: DocxChangeIdentity; action: 'accept' | 'reject' }
  | { op: 'replace_text_range'; anchor: DocxAnchor; start: number; end: number; expectedText: string; text: string }
  /** Replace every match in the main document body, or in the `scope`
   *  paragraph, as one verified step; the transaction's only edit. */
  | { op: 'replace_all_text'; find: string; replace: string; matchCase?: boolean; wholeWord?: boolean; scope?: DocxAnchor | null; maxReplacements?: number | null }
  | { op: 'add_comment_text_range'; anchor: DocxAnchor; start: number; end: number; expectedText: string; text: string }
  /** Type over, delete or paste across main-body paragraphs: the selection
   *  from `start` to `end` (in a later paragraph) becomes `text`, which holds
   *  no line break, and what is left joins into one paragraph with the first
   *  paragraph's properties and the last one's mark formatting, as Word
   *  leaves it after typing. `expectedText` is the selection, paragraphs
   *  joined with "\n". Tracked, Word's shape. Needs `baseRevision`. */
  | { op: 'replace_text_span'; start: DocxTextPoint; end: DocxTextPoint; expectedText: string; text: string }
  /** Type at a caret: `offset` is in Unicode scalars of the run text.
   *  Note references and pictures are no text, so one offset names both
   *  sides of them: `afterObjects` puts the text after that many of the
   *  ones at the caret (0: before them all). Absent, it follows the text to
   *  its left. */
  | { op: 'insert_text'; anchor: DocxAnchor; offset: number; text: string; afterObjects?: number }
  /** Paste formatted text at a caret (`offset` and `afterObjects` as
   *  `insert_text`'s): 1 to 200 runs, 20,000 characters in all, each in
   *  the face of the character to the left of the caret with its own
   *  `format` over it. Tracked, one insertion holds them all. */
  | { op: 'insert_formatted_text'; anchor: DocxAnchor; offset: number; runs: DocxTextRun[]; afterObjects?: number }
  /** Enter at a caret: the paragraph becomes two, runs keep their formatting. */
  | { op: 'split_paragraph'; anchor: DocxAnchor; offset: number }
  /** Backspace at the start: join onto the paragraph directly above. */
  | { op: 'join_paragraph'; anchor: DocxAnchor }
  /** Word's Layout > Breaks at a caret in main-body text (not in a table
   *  or text box). `page` and `column` place one `w:br` run, which reads as
   *  "\n"; tracked, it is an insertion. A `section_*` kind splits the
   *  paragraph there into a new section that keeps the page and header and
   *  footer references, and starts the next section as named. Never
   *  tracked, and its transaction's only section edit. Needs `baseRevision`. */
  | { op: 'insert_break'; anchor: DocxAnchor; offset: number; kind: DocxBreakKind }
  /** Bold/italic/underline/strike, font, size, colour, highlight or vertical
   *  alignment on exactly the selected characters. */
  | { op: 'format_text_range'; anchor: DocxAnchor; start: number; end: number; expectedText: string; format: DocxRunFormat }
  /** A paragraph's style, alignment, list membership, indents, spacing or
   *  pagination (keep with next, keep lines together, page break before). */
  | { op: 'format_paragraph'; anchor: DocxAnchor; format: DocxParagraphFormat }
  /** A PNG/JPEG as its own paragraph after `after` or before `before` (one,
   *  or neither for the end of the body): a paragraph of the body, a header
   *  or a footer, where it is at most 1440 twips tall. Hosts that hold a
   *  FILE insert it by path instead, so its bytes never travel as JSON. */
  | { op: 'insert_image'; after: DocxAnchor | null; before?: DocxAnchor | null; image: DocxImageSpec }
  /** Swap a picture's image. Without `placementIndex`: the picture of a
   *  paragraph that shows only it (the core refuses any other). With it:
   *  that placement, inside its own frame, in a body, header or footer. */
  | { op: 'replace_image'; anchor: DocxAnchor; image: DocxImageSpec; placementIndex?: number | null }
  /** Resize, describe or move one placement; `anchor` is its paragraph. */
  | { op: 'set_image_properties'; anchor: DocxAnchor; placementIndex: number; sizeTwips?: DocxImageSizeTwips | null; altText?: string | null; offsetTwips?: DocxImageOffsetTwips | null }
  /** Make exactly the selected characters a link (http, https or mailto),
   *  in the body, a header or a footer. */
  | { op: 'insert_hyperlink'; anchor: DocxAnchor; start: number; end: number; expectedText: string; url: string }
  /** A footnote or endnote whose reference mark sits at the caret. */
  | { op: 'insert_note'; kind: DocxNoteKind; anchor: DocxAnchor; offset: number; text: string }
  /** Word's Insert > Field (or Page Number) at a caret in the text of the
   *  body, a header or a footer: a complex field whose result is cached,
   *  never recomputed (`w:updateFields` is never set). The paragraph's run
   *  text gains the instruction and then the result. Tracked, one insertion
   *  holds the whole field. Needs `baseRevision`. */
  | { op: 'insert_field'; anchor: DocxAnchor; offset: number; field: DocxFieldSpec }
  /** One section's header or footer of one variant (`default` unless
   *  given; `first` turns on the section's different first page, `even`
   *  different odd and even pages for the whole document). `text` is one
   *  line; `lines` (up to 8, each its own paragraph, with `text` empty)
   *  several. The last line may end in a live page number and, with
   *  `pageCount`, " of " and the page count. `section` is a zero-based
   *  ordinal from `sections` and needs `baseRevision`; absent is the first
   *  section. A leading picture is kept. */
  | { op: 'set_header_footer'; kind: DocxHeaderFooterKind; text: string; pageNumber: boolean; alignment: DocxAlignment | null; variant?: DocxHeaderFooterVariant; section?: number | null; lines?: string[]; pageCount?: boolean }
  /** A logo as the first paragraph of one section's header or footer,
   *  replacing the one there and keeping the text. */
  | { op: 'set_header_footer_image'; kind: DocxHeaderFooterKind; variant?: DocxHeaderFooterVariant; section?: number | null; image: DocxImageSpec }
  /** Word's Different First Page (one section's `w:titlePg`) and Different
   *  Odd & Even Pages (the whole document's `w:evenAndOddHeaders`), each on
   *  or off; an absent one is left alone. No header or footer part is
   *  created, rewritten or removed. Never tracked. `section` is a zero-based
   *  ordinal from `sections` and needs `baseRevision`. */
  | { op: 'set_header_footer_options'; section?: number | null; differentFirstPage?: boolean | null; differentOddEven?: boolean | null }
  /** Page size, orientation and margins for every section, or only for
   *  `section` (a zero-based ordinal from `sections`; needs `baseRevision`). */
  | { op: 'set_page_setup'; setup: DocxPageSetup; section?: number | null }
  | { op: 'reply_comment'; parentId: string; text: string }
  | { op: 'set_comment_resolved'; commentId: string; resolved: boolean }
  | { op: 'set_paragraph_text'; anchor: DocxAnchor; text: string }
  | { op: 'insert_paragraph'; after: DocxAnchor | null; text: string; style?: string | null }
  | { op: 'delete_paragraph'; anchor: DocxAnchor }
  | { op: 'insert_table'; after: DocxAnchor | null; table: DocxTableSpec }
  /** `anchor` is a paragraph placed directly in a cell of a main-body table. */
  | { op: 'edit_table'; anchor: DocxAnchor; action: DocxTableAction }
  | { op: 'add_comment'; anchor: DocxAnchor; text: string }
  | { op: 'delete_comment'; commentId: string }
  | { op: 'accept_changes'; scope: DocxAnchor | null; byAuthor: string | null }
  | { op: 'reject_changes'; scope: DocxAnchor | null; byAuthor: string | null };


/** One run `insert_formatted_text` pastes: its text (tabs and line breaks
 *  allowed) and the formatting written over the caret's face; absent or
 *  `{}` takes the face as it is. */
export interface DocxTextRun {
  text: string;
  format?: DocxRunFormat;
}

/** A toggle: `true` sets, `false` switches off (overriding the style). A
 *  value is written as the run's direct formatting. Absent leaves either. */
export interface DocxRunFormat {
  bold?: boolean | null;
  italic?: boolean | null;
  underline?: boolean | null;
  strike?: boolean | null;
  /** 1 to 64 characters; sets the Latin, high-ANSI and complex-script font. */
  fontFamily?: string | null;
  /** Half-points, 2 to 3276: 24 is 12 pt. */
  fontSizeHalfPoints?: number | null;
  /** `RRGGBB` or `auto`. */
  color?: string | null;
  highlight?: DocxHighlight | null;
  verticalAlign?: DocxVerticalAlign | null;
}

/** Word's highlight colours, and `none` to switch one off. */
export type DocxHighlight =
  | 'black' | 'blue' | 'cyan' | 'green' | 'magenta' | 'red' | 'yellow' | 'white'
  | 'dark_blue' | 'dark_cyan' | 'dark_green' | 'dark_magenta' | 'dark_red' | 'dark_yellow'
  | 'dark_gray' | 'light_gray' | 'none';

export type DocxVerticalAlign = 'baseline' | 'superscript' | 'subscript';

export type DocxAlignment = 'left' | 'center' | 'right' | 'justify';

/** `none` takes the paragraph out of its list, including one its style gives it. */
export type DocxListKind = 'none' | 'bullet' | 'numbered';

export interface DocxParagraphFormat {
  style?: string | null;
  alignment?: DocxAlignment | null;
  list?: DocxListKind | null;
  /** 0 (top) to 8. The paragraph must be in a list, or `list` must name one,
   *  and that list must define the level; a new list started with a level
   *  defines all nine. */
  listLevel?: number | null;
  /** The indents to set; one it leaves out keeps its value. */
  indent?: DocxIndent | null;
  /** The spacing to set; a value it leaves out keeps its value. */
  spacing?: DocxSpacing | null;
  /** `false` writes an explicit off, overriding the style. */
  keepWithNext?: boolean | null;
  keepLines?: boolean | null;
  pageBreakBefore?: boolean | null;
}

/** Twips (1440 to the inch), each -31680 to 31680. A negative first line
 *  hangs. */
export interface DocxIndent {
  leftTwips?: number | null;
  rightTwips?: number | null;
  firstLineTwips?: number | null;
}

/** Twips (20 to the point): before and after 0 to 31680. */
export interface DocxSpacing {
  beforeTwips?: number | null;
  afterTwips?: number | null;
  line?: DocxLineSpacing | null;
}

/** `multiple` in hundredths of a line, 50 to 1000 (150 is 1.5 lines);
 *  `exact` and `at_least` in twips, 1 to 31680. */
export type DocxLineSpacing =
  | { kind: 'multiple'; linesX100: number }
  | { kind: 'exact'; twips: number }
  | { kind: 'at_least'; twips: number };

/** A paragraph's DIRECT layout: what its own properties write, not what its
 *  style, list level or the document defaults give it. */
export interface DocxParagraphLayout {
  indent?: DocxIndent | null;
  spacing?: DocxSpacing | null;
  keepWithNext?: boolean | null;
  keepLines?: boolean | null;
  pageBreakBefore?: boolean | null;
}

export interface DocxImageSpec {
  bytes: number[];
  format: 'png' | 'jpeg';
  widthTwips: number;
  heightTwips: number;
  altText: string;
}

export type DocxNoteKind = 'footnote' | 'endnote';
export type DocxHeaderFooterKind = 'header' | 'footer';
export type DocxOrientation = 'portrait' | 'landscape';

/** Twentieths of a point: 1440 to the inch. `set_page_setup` takes a size
 *  either way round and turns it to the orientation given, else the
 *  section's own. `sections` reads `w:pgSz` as declared, so a landscape
 *  page reads wider than tall, and `orientation` as `w:orient`, portrait
 *  when absent even on a wider-than-tall page (ECMA-376 17.6.13). */
export interface DocxPageSetup {
  orientation?: DocxOrientation | null;
  size?: DocxPageSize | null;
  margins?: DocxPageMargins | null;
}

export interface DocxPageSize {
  widthTwips: number;
  heightTwips: number;
}

export interface DocxPageMargins {
  topTwips: number;
  rightTwips: number;
  bottomTwips: number;
  leftTwips: number;
}

export type DocxHeaderFooterVariant = 'default' | 'first' | 'even';
export type DocxSectionStart = 'next_page' | 'continuous' | 'even_page' | 'odd_page' | 'next_column';
/** What `insert_break` places at the caret. */
export type DocxBreakKind = 'page' | 'column' | 'section_next_page' | 'section_continuous' | 'section_even_page' | 'section_odd_page';

/** The header or footer one page variant of a section draws. */
export interface DocxHeaderFooterRef {
  variant: DocxHeaderFooterVariant;
  /** Whether the section's pages use this variant: `first` needs a title
   *  page, `even` different odd and even pages. */
  shown: boolean;
  /** The section's own reference, else the nearest earlier section's; null
   *  when none declares the variant, which Word then draws blank. */
  part: string | null;
  /** The earlier section `part` is inherited from. */
  inheritedFrom: number | null;
  /** Only paragraphs of text with PAGE and NUMPAGES fields and at most one
   *  leading inline picture: `set_header_footer` and
   *  `set_header_footer_image` can set it without loss. */
  replaceable: boolean;
  text: string;
}

/** A section, addressed by ordinal at one revision: OOXML gives sections no id. */
export interface DocxSection {
  ordinal: number;
  firstParagraphOrdinal: number | null;
  lastParagraphOrdinal: number | null;
  start: DocxSectionStart;
  /** What the section declares; an absent field is not declared. */
  page: DocxPageSetup;
  titlePage: boolean;
  /** `default`, `first` and `even`, in that order. */
  headers: DocxHeaderFooterRef[];
  footers: DocxHeaderFooterRef[];
}

export interface DocxNote {
  kind: DocxNoteKind;
  id: string;
  /** The note's first paragraph. */
  anchor: DocxAnchor | null;
  paragraphOrdinals: number[];
  text: string;
  referenceParagraphOrdinal: number | null;
}

export interface DocxBookmark {
  name: string;
  id: string;
  part: string;
  paragraphOrdinal: number | null;
}

export type DocxFieldForm = 'simple' | 'complex';
export type DocxFieldKind =
  | 'page'
  | 'num_pages'
  | 'section_pages'
  | 'date'
  | 'time'
  | 'ref'
  | 'page_ref'
  | 'toc'
  | 'doc_property'
  | 'hyperlink'
  | 'seq'
  | 'other';

/** A built-in document property a `doc_property` field shows. */
export type DocxDocumentProperty = 'title' | 'subject' | 'author' | 'keywords' | 'comments' | 'category' | 'company' | 'manager';

/** What `insert_field` writes. `date`: `DATE \@ "format"` with a Word date
 *  picture, and `result` the date the host formatted with it (the core has
 *  no clock). `doc_property`: the core reads the value from the document's
 *  properties and refuses a missing or blank one. `ref`: `REF bookmark \h`;
 *  the core reads the text the bookmark marks (one paragraph of body plain
 *  text, away from the caret). `page_number`: `PAGE`, and with `pageCount`
 *  " of " and `NUMPAGES` (Page X of Y), each cached as "1". */
export type DocxFieldSpec =
  | { kind: 'date'; format: string; result: string }
  | { kind: 'doc_property'; name: DocxDocumentProperty }
  | { kind: 'ref'; bookmark: string }
  | { kind: 'page_number'; pageCount?: boolean };

export interface DocxField {
  part: string;
  /** The paragraph the field begins in. */
  paragraphOrdinal: number;
  form: DocxFieldForm;
  instruction: string;
  kind: DocxFieldKind;
  /** What the saving application stored; GlassDocx never recomputes it. */
  cachedResult: string | null;
  /** PAGE, NUMPAGES, SECTIONPAGES, PAGEREF, TOC, TOA, INDEX and STYLEREF
   *  change with pagination, as does any field whose code or result nests
   *  one. */
  layoutDependent: boolean;
}

export type DocxRowPosition = 'above' | 'below';

export type DocxColumnPosition = 'left' | 'right';

/** One table edit. Row insertion and deletion and table deletion are tracked
 *  as Word tracks them; header rows and widths are written directly. Column,
 *  merge and split edits refuse Track Changes. `merge_cells` merges `columns`
 *  cells of the anchored row, from the anchored cell rightwards, in `rows`
 *  rows from the anchored row down. */
export type DocxTableAction =
  | { kind: 'insert_rows'; position: DocxRowPosition; count: number }
  | { kind: 'delete_rows'; count: number }
  | { kind: 'delete_table' }
  | { kind: 'set_header_rows'; count: number }
  | { kind: 'set_column_widths'; widthsTwips: number[] }
  | { kind: 'insert_column'; position: DocxColumnPosition }
  | { kind: 'delete_column' }
  | { kind: 'merge_cells'; rows: number; columns: number }
  | { kind: 'split_cell' };

export interface DocxTableSpec {
  rows: string[][];
  headerRows: number;
  columnWidthsTwips: number[] | null;
}


export interface DocxTransaction {
  baseRevision: DocxRevision | null;
  trackChanges: boolean;
  /** The actor. `null` lets the host stamp the OS login name. */
  author: string | null;
  date?: string | null;
  edits: DocxOperation[];
}


export interface DocxOperationOutcome {
  op: string;
  part: string;
  /** The paragraph the step left behind in the saved document. */
  anchor: DocxAnchor | null;
  tracked: boolean;
  warnings: string[];
  verified: boolean;
  detail: string;
  changes?: Record<string, unknown> | null;
  /** A `replace_all_text` step's counts; absent on every other step. */
  replacements?: DocxReplacements | null;
}

export interface DocxReplacements {
  replaced: number;
  /** Matches left as they were: the first 20 are named in the step's
   *  warnings, the rest counted in one more. */
  skipped: number;
}


export interface DocxPreservationReport {
  partsPatched: string[];
  partsAdded: string[];
  partsRemoved: string[];
  partsCopied: number;
  /** Measured by re-reading the saved package, never assumed. */
  untouchedPartsByteIdentical: boolean;
  mismatchedParts: string[];
}


export interface DocxVerification {
  reopened: boolean;
  structure: DocxStructure;
  checksRun: number;
  checksFailed: string[];
  passed: boolean;
}


export interface DocxEditReceipt {
  baseRevision: DocxRevision;
  outputRevision: DocxRevision;
  baseRevisionGuarded: boolean;
  steps: DocxOperationOutcome[];
  preservation: DocxPreservationReport;
  verification: DocxVerification;
}

/** One end of a `replace_text_span`: a whole-paragraph anchor with its
 *  `paragraphId` and a caret in Unicode scalars of its run text. */
export interface DocxTextPoint {
  anchor: DocxAnchor;
  offset: number;
}

export interface DocxTextRange {
  start: number;
  end: number;
  expectedText: string;
}

export type DocxViewMode = 'continuous' | 'single_page';

/** Semantic snapshot plus its content revision; no path, transport or host policy. */
export interface DocxDescriptor {
  format: DocxFormat;
  title?: string | null;
  capabilities: DocxCapabilities;
  limits: DocxResourceLimits;
  structure: DocxStructure;
  paragraphs: DocxParagraph[];
  tables: DocxTable[];
  images: DocxImage[];
  links: DocxLink[];
  comments: DocxComment[];
  commentThreadWarning?: string | null;
  trackedChanges?: DocxTrackedChange[];
  reviewWarnings?: string[];
  /** The paragraph styles the document defines, for a styles gallery. */
  paragraphStyles?: DocxParagraphStyle[];
  /** The font table's names: declared, not installed or embedded. */
  fonts?: string[];
  /** What this document refuses, or where an edit reaches less or more than it names. */
  limitations?: DocxLimitation[];
  /** False when a check could not run: a code missing from the list is then unknown, not absent. */
  limitationsComplete?: boolean;
  revision: DocxRevision;
}

export type DocxLimitationCode =
  | 'digitally_signed'
  | 'rich_default_header'
  | 'rich_default_footer'
  | 'first_page_header_footer'
  | 'even_page_header_footer'
  | 'multiple_sections'
  | 'legacy_comment_compatibility';

/** One thing to know before editing; presence only, never a validity check. */
export interface DocxLimitation {
  code: DocxLimitationCode;
  /** What it means for an edit, in words a person or an agent can act on. */
  detail: string;
}

export interface DocxParagraphStyle {
  id: string;
  name: string;
  /** One of the styles Word shows in its own gallery. */
  quick: boolean;
}
