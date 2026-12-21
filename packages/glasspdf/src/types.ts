/**
 * GlassPDF's public TypeScript types: camelCase, for application code. The
 * core speaks snake_case on the wire; `./wire` holds those shapes and the
 * explicit mappers between the two.
 *
 * Edit ops (`PdfOperation` and what it carries) are the one exception: they
 * are the core's edit vocabulary, the same one an agent writes, so they
 * keep its field names (`stroke_width`, `page_target`) on both sides.
 *
 * `tests/types.test.mjs` locks every type here to the core struct or enum
 * it names, and names every core wire type left untyped, with the reason.
 */

/** Content-addressed identity of one set of PDF bytes. */
export interface PdfRevision {
  byteSize: number;
  contentHash: string;
}

/** Computed per document by the core: a scan has no text to select or
 *  search, a signed file cannot be rewritten, and `/P` narrows the writes. */
export interface PdfCapabilities {
  rendersPages: boolean;
  textSelection: boolean;
  search: boolean;
  links: boolean;
  stableCitations: boolean;
  /** `/P` permits notes and highlights. */
  annotations: boolean;
  /** The reader's edit mode can write: `/P` permits annotating or filling
   *  forms. Every write still checks its own permission. */
  edits: boolean;
}

/** The document's `/P` permissions as the core read them. Every write whose
 *  permission is denied is refused. */
export interface PdfAccessPermissions {
  encrypted: boolean;
  modifyContents: boolean;
  annotate: boolean;
  fillForms: boolean;
  assemble: boolean;
  extract: boolean;
  print: boolean;
}

/** Every ceiling the core enforces. Clamps serve a larger request at the
 *  limit; refusals fail with `limit_exceeded` and write nothing. */
export interface PdfLimits {
  /** Clamp: renders are no narrower than this. */
  minRenderWidthPx: number;
  /** Clamp: renders are no wider than this (device pixels). */
  maxRenderWidthPx: number;
  /** Refusal: most pixels (width x height) one page render may allocate. */
  maxRenderPixels: number;
  /** Clamp: most hits one search returns. */
  maxSearchResults: number;
  /** Refusal: most edits in one transaction. */
  maxTransactionEdits: number;
  /** Refusal: most characters in one drawn text (an overlay text, a
   *  `free_text` annotation's contents). */
  maxDrawnTextChars: number;
  /** Refusal: most blank pages one `insert_blank_pages` edit inserts. */
  maxInsertedPages: number;
  /** Refusal: most areas one `redact` edit lists. */
  maxRedactAreas: number;
  /** Refusal: most bytes one `stamp_image` asset may have (8 MiB). */
  maxImageBytes: number;
  /** Refusal: most pixels one stamped image may decode to, or one
   *  extracted image may encode, read from its header before decoding. */
  maxImagePixels: number;
}

export interface PdfPageDescriptor {
  pageNumber: number;
  label: string;
  widthPoints: number;
  heightPoints: number;
  intrinsicRotationDegrees: number;
}

export interface PdfTextSpan {
  text: string;
  /** PDF points in bottom-left coordinates: [x0, y0, x1, y1]. */
  bbox: [number, number, number, number];
}

export type PdfLinkTarget =
  | { kind: 'internal_page'; pageNumber: number }
  | { kind: 'external_url'; uri: string };

export interface PdfLink {
  bbox: [number, number, number, number];
  target: PdfLinkTarget;
}

export type PdfAnnotationKind =
  | 'sticky_note'
  | 'free_text'
  | 'highlight'
  | 'underline'
  | 'strikeout'
  | 'squiggly'
  | 'square'
  | 'circle'
  | 'link'
  | 'stamp'
  | 'ink'
  | 'popup'
  | 'widget'
  | 'other';

/** One annotation as the file holds it. `id` is the PDF `/NM` name — null
 *  when the file set none, in which case `page` + `index` address it. */
export interface PdfAnnotationInfo {
  id: string | null;
  kind: PdfAnnotationKind;
  /** The PDF `/Subtype` name, e.g. `Text`, `Highlight`, `Stamp`. */
  subtype: string;
  page: number;
  /** Position in the page's `/Annots`; shifts when annotations are removed. */
  index: number;
  /** PDF points in bottom-left coordinates: [x0, y0, x1, y1]. */
  rect: [number, number, number, number];
  quads: Array<[number, number, number, number, number, number, number, number]>;
  contents: string | null;
  author: string | null;
  created: string | null;
  modified: string | null;
  printed: boolean;
  hidden: boolean;
  /** False means a strict viewer draws nothing for it; the reader's raster
   *  already shows whatever appearance pdfium finds or generates. */
  hasAppearance: boolean;
}

/** A page's selectable text, links and annotations, in PDF points.
 *  Independent of the raster resolution on screen, so it is fetched once
 *  per page, not per zoom. */
export interface PdfPageContent {
  pageNumber: number;
  textSpans: PdfTextSpan[];
  links: PdfLink[];
  /** Every `/Annots` entry, widgets and links included. */
  annotations: PdfAnnotationInfo[];
}

export interface PdfSearchHit {
  pageNumber: number;
  excerpt: string;
  bboxes: Array<[number, number, number, number]>;
}

export interface PdfAnchor {
  kind: 'pdf';
  pageNumber: number;
  bbox?: [number, number, number, number] | null;
  text?: string | null;
}

export interface PdfResolvedAnchor {
  pageNumber: number;
  bboxes: Array<[number, number, number, number]>;
  label: string;
}

/** A form widget's type, as the core names it. */
export type PdfFormFieldKind =
  | 'text'
  | 'checkbox'
  | 'radio_button'
  | 'combo_box'
  | 'list_box'
  | 'push_button'
  | 'signature'
  | 'unknown';

/** One form widget. */
export interface PdfFormFieldInfo {
  name: string;
  kind: PdfFormFieldKind;
  /** 1-based. */
  page: number;
  /** [left, bottom, right, top] in PDF points, bottom-left origin. */
  rect: [number, number, number, number];
  value: string | null;
  fillable: boolean;
  /** A text field's /MaxLen from its widget; null when none is stated. A
   *  longer value is refused. */
  maxLength: number | null;
  /** A combo or list box's option labels, in order: what a `choice` names.
   *  Empty for other kinds. Such a box's `value` is its selected option's
   *  label; null when none is selected. */
  options: string[];
  /** A box that allows several selected options; fill_form refuses it. */
  multiselect: boolean;
  /** A radio widget's 0-based position in its group: what a
   *  `group_option` names. Null for other kinds. */
  indexInGroup: number | null;
  /** Printed page text next to the widget, found by position, not a declared
   *  label; null when none qualifies. */
  nearbyText: string | null;
}

// ---------------------------------------------------------------------------
// Edits: the core's op vocabulary, identical on the wire
// ---------------------------------------------------------------------------
//
// Pages are 1-based. Rects are [left, bottom, right, top] in PDF points,
// bottom-left origin: the frame `PdfTextSpan.bbox` and
// `PdfAnnotationInfo.rect` use. An optional field takes the core's default
// when omitted. The core refuses any field it does not know.

/** Horizontal anchoring of overlaid text relative to its `x`. */
export type OverlayAlign = 'left' | 'center' | 'right';

/** Text drawn at a point; `y` is its baseline. */
export interface OverlayText {
  page: number;
  x: number;
  y: number;
  text: string;
  /** Defaults to 10pt. */
  size?: number;
  align?: OverlayAlign;
}

/** A stroked, optionally filled rectangle. Visual only: what it covers
 *  stays in the file. This is NOT redaction. */
export interface OverlayRect {
  page: number;
  rect: [number, number, number, number];
  /** Defaults to 0.75pt. */
  stroke_width?: number;
  fill?: boolean;
  /** RGB for the stroke and the fill; defaults to black. */
  color?: [number, number, number];
}

export type OverlayOp = ({ kind: 'text' } & OverlayText) | ({ kind: 'rect' } & OverlayRect);

/** A comment icon (20x20pt) with its bottom-left corner at `at`. */
export interface StickyNoteOp {
  page: number;
  at: [number, number];
  contents: string;
  author?: string;
  color?: [number, number, number];
}

/** Text drawn inside a box, stored as a stamp. */
export interface FreeTextOp {
  page: number;
  rect: [number, number, number, number];
  contents: string;
  size?: number;
  author?: string;
  color?: [number, number, number];
}

/** A highlight, underline or strikeout. Target `text` (found on the page;
 *  `occurrence` picks one, 1-based) or `rects` (one quad per text run), one
 *  of the two, never both. */
export interface TextMarkupOp {
  page: number;
  text?: string;
  occurrence?: number;
  rects?: Array<[number, number, number, number]>;
  color?: [number, number, number];
  opacity?: number;
  contents?: string;
  author?: string;
}

/** A stroked, optionally filled box annotation. Only a `stroke_width` of 1
 *  is accepted. */
export interface SquareOp {
  page: number;
  rect: [number, number, number, number];
  color?: [number, number, number];
  fill?: boolean;
  stroke_width?: number;
  opacity?: number;
  contents?: string;
  author?: string;
}

/** A clickable area opening `url`. A `page_target` is refused: PDFium can
 *  set no destination. */
export interface LinkOp {
  page: number;
  rect: [number, number, number, number];
  url?: string;
  page_target?: number;
}

export type AnnotationOp =
  | ({ kind: 'sticky_note' } & StickyNoteOp)
  | ({ kind: 'free_text' } & FreeTextOp)
  | ({ kind: 'highlight' } & TextMarkupOp)
  | ({ kind: 'underline' } & TextMarkupOp)
  | ({ kind: 'strikeout' } & TextMarkupOp)
  | ({ kind: 'square' } & SquareOp)
  | ({ kind: 'link' } & LinkOp);

/** Text for a text field; a boolean for a checkbox or a lone radio button;
 *  one of a single-select combo or list box's option labels; the
 *  `indexInGroup` of one widget of a radio group. */
export type FieldValue = boolean | string | { choice: string } | { group_option: number };

/** An existing annotation: its `/NM` id as listed, or its page and 0-based
 *  position in that page's `/Annots`. A position shifts when annotations
 *  are removed or pages move, so a transaction takes one only with its base
 *  revision and never after an edit that removes annotations or moves
 *  pages. */
export type AnnotationRef = { id: string } | { page: number; index: number };

/** New contents or author for one existing annotation; what is absent is
 *  kept. Colour cannot change: remove the annotation and annotate again.
 *  A contents change of a stamp or `/FreeText` is refused. */
export interface AnnotationUpdate {
  target: AnnotationRef;
  /** An empty string clears it. */
  contents?: string;
  author?: string;
}

/** Where a watermark sits: over the page's content, or under it (an opaque
 *  image or fill hides a background watermark). */
export type WatermarkLayer = 'foreground' | 'background';

/** Text centred on each page it targets (every page when `pages` is absent),
 *  turned `rotation_degrees` counter-clockwise as displayed; a real,
 *  selectable text object. Defaults: 48 pt, grey [128, 128, 128], opacity
 *  0.2, 45 degrees, foreground. */
export interface WatermarkOp {
  text: string;
  pages?: number[];
  size?: number;
  color?: [number, number, number];
  opacity?: number;
  rotation_degrees?: number;
  layer?: WatermarkLayer;
}

/** A PNG or JPEG fitted inside `rect` ([left, bottom, right, top] in
 *  points), upright as displayed. `asset` is a reference the host resolves;
 *  the op never carries image bytes. A picture of a signature is not a
 *  digital signature. */
export interface StampImageOp {
  page: number;
  rect: [number, number, number, number];
  asset: string;
  /** Default true: fit at the image's aspect ratio, centred. */
  preserve_aspect?: boolean;
}

/** What happens to an object that crosses a redaction area's edge:
 *  refused, naming it (default), or removed whole, what it draws outside
 *  the area included (reported as collateral). */
export type StraddlePolicy = 'refuse' | 'remove_whole_object';

/** One rectangle to redact: [left, bottom, right, top] in points. */
export interface RedactArea {
  page: number;
  rect: [number, number, number, number];
}

/** Redaction: removes every object wholly inside an area and every
 *  annotation meeting one, fills each area, and rebuilds the file from its
 *  pages (the document's outline, /Info, XMP, JavaScript and attachments are
 *  dropped). Refuses a PDF with form fields (flatten first) or with a page
 *  entry the rebuild would copy unchanged (/PieceInfo, /Thumb, /AA, a page's
 *  own /Metadata...), and must be a transaction's last edit. `text_policy` governs text objects crossing an
 *  edge, `graphics_policy` images, vector paths and shadings; a form XObject
 *  crossing an edge is always refused. Defaults: black fill, refuse. */
export interface RedactOp {
  areas: RedactArea[];
  fill?: [number, number, number];
  text_policy?: StraddlePolicy;
  graphics_policy?: StraddlePolicy;
}

/** Page numbers are 1-based. `pages` absent (rotate, crop, flatten,
 *  watermark) is every page. Flatten bakes fields and annotations into page content: values
 *  stop being editable and links stop working.
 *  `order[k]` is the page that becomes page k + 1 (every page once);
 *  `after: 0` inserts before page 1. A crop `rect` is [left, bottom, right,
 *  top] in points inside the MediaBox and hides, never removes. */
export type PdfOperation =
  | { op: 'overlay'; operations: OverlayOp[] }
  | { op: 'fill_form'; fields: Record<string, FieldValue> }
  | { op: 'rotate'; degrees: number; pages?: number[] }
  | { op: 'annotate'; annotations: AnnotationOp[] }
  | { op: 'remove_annotations'; targets: AnnotationRef[] }
  | { op: 'update_annotations'; updates: AnnotationUpdate[] }
  | { op: 'delete_pages'; pages: number[] }
  | { op: 'reorder_pages'; order: number[] }
  | { op: 'insert_blank_pages'; after: number; count: number; width_points?: number; height_points?: number }
  | { op: 'crop'; pages?: number[]; rect: [number, number, number, number] }
  | { op: 'flatten'; pages?: number[] }
  | ({ op: 'watermark' } & WatermarkOp)
  | ({ op: 'stamp_image' } & StampImageOp)
  | ({ op: 'redact' } & RedactOp);

export interface PdfTransaction {
  /** REQUIRED by the reader's host: the revision this edit set is based on;
   *  a file that no longer matches it is refused. */
  baseRevision: PdfRevision;
  actor?: string;
  edits: PdfOperation[];
}

// ---------------------------------------------------------------------------
// Receipts: what each edit produced and what the checks found
// ---------------------------------------------------------------------------

/** Existing page text an overlay landed on. */
export interface OverlayCollision {
  text: string;
  bbox: [number, number, number, number];
}

/** Where one overlaid string landed, measured after placement. */
export interface OverlayPlacement {
  page: number;
  text: string;
  bounds: [number, number, number, number];
  collisions: OverlayCollision[];
  /** Whether the text's own ink shows in the saved page; null when nothing
   *  could be compared (off the page, or past the render budget). */
  visibleInRender: boolean | null;
}

export interface OverlayReport {
  sourceRevision: PdfRevision;
  outputRevision: PdfRevision;
  pageCount: number;
  operations: number;
  textsExtracted: number;
  /** Overlaid strings the saved page did not yield on extraction. */
  textsMissing: string[];
  placements: OverlayPlacement[];
  collisionCount: number;
  font: string;
  contentRemovalPerformed: boolean;
  visualVerification: string;
}

/** Whether the AcroForm also carries an XFA form. */
export type PdfXfa = 'none' | 'hybrid' | 'full';

/** The form's XFA, usage-rights and AppendOnly facts; null is "the scan
 *  could not decide". */
export interface PdfFormTraits {
  xfa: PdfXfa;
  usageRightsSignature: boolean | null;
  sigFlagsAppendOnly: boolean | null;
}

export interface FilledField {
  name: string;
  kind: PdfFormFieldKind;
  page: number;
  /** The value read back from the saved file; for a radio group, the
   *  checked widgets' group indices, comma-separated. */
  readBack: string | null;
  /** For a `group_option` fill, the option asked for: the entry stands for
   *  the whole group. */
  groupOption: number | null;
  /** `readBack` is what was asked for. */
  setAsRequested: boolean;
  /** Whether the saved page's render agrees with the request inside the
   *  widget (ink added for a written value, removed for a cleared one,
   *  changed for a changed one); null when the rectangle was unusable. */
  visibleInRender: boolean | null;
  /** Printed page text next to the widget, found by position, not a declared
   *  label; null when none qualifies. */
  nearbyText: string | null;
}

export interface FillReport {
  sourceRevision: PdfRevision;
  outputRevision: PdfRevision;
  filled: FilledField[];
  form: PdfFormTraits;
  /** What the rewrite did to the form's traits. Disclosures, not refusals. */
  warnings: string[];
  note: string;
}

/** A saved output page a page op left other than it must. */
export interface PageMismatch {
  outputPage: number;
  /** The source page it should show; null for an inserted blank page. */
  sourcePage: number | null;
  /** Displayed [width, height] in points, `/Rotate` applied. */
  expectedSizePoints: [number, number];
  foundSizePoints: [number, number];
  expectedRotationDegrees: number;
  foundRotationDegrees: number;
  /** Its text layer holds the characters the source page draws, in any order (none for a blank page). */
  textAsExpected: boolean;
}

export interface RotateReport {
  sourceRevision: PdfRevision;
  outputRevision: PdfRevision;
  degrees: number;
  /** The pages turned; null is every page. */
  pages: number[] | null;
  pageCount: number;
  /** Output pages read back and compared with their source. */
  pagesChecked: number;
  mismatches: PageMismatch[];
}

/** What deleting, reordering or inserting pages did. */
export interface PageOpsReport {
  sourceRevision: PdfRevision;
  outputRevision: PdfRevision;
  pageCountBefore: number;
  pageCountAfter: number;
  /** `pageMap[i]`: the output page of source page i + 1; null if deleted. */
  pageMap: Array<number | null>;
  pagesChecked: number;
  mismatches: PageMismatch[];
  note: string;
}

/** What cropping pages did. Crop hides; it removes nothing. */
export interface CropReport {
  sourceRevision: PdfRevision;
  outputRevision: PdfRevision;
  rect: [number, number, number, number];
  pages: number[] | null;
  pageCount: number;
  pagesChecked: number;
  mismatches: PageMismatch[];
  /** Characters outside the rect: hidden, still in the file. */
  textOutsideCropRetained: number;
  /** Always false. */
  contentRemovalPerformed: boolean;
  note: string;
}

/** One flattened page, read back and rendered against the source. */
export interface FlattenedPage {
  page: number;
  /** Annotations, widgets included, the saved page still lists. */
  annotationsLeft: number;
  /** Source pixels that got lighter: ink that vanished. Null when the
   *  renders differ in size. */
  pixelsLost: number | null;
  /** Pixels that got darker: a disclosure, not a failure. */
  pixelsGained: number | null;
  /** No annotation left and fewer than 6 pixels lost. */
  asExpected: boolean;
}

/** What flattening pages did. Not redaction: flattened text stays. */
export interface FlattenReport {
  sourceRevision: PdfRevision;
  outputRevision: PdfRevision;
  pages: number[] | null;
  /** Fields whose values are page content now. */
  fieldsFlattened: string[];
  /** Every other annotation that left the flattened pages; links among
   *  them stop working. */
  annotationsFlattened: PdfAnnotationInfo[];
  pagesChecked: FlattenedPage[];
  /** What the output's form still carries (an /XFA packet). */
  warnings: string[];
  note: string;
}

/** One page's watermark, measured on the saved page. */
export interface WatermarkPlacement {
  page: number;
  bounds: [number, number, number, number];
  /** The saved page's text layer yields the watermark text. */
  textExtracted: boolean;
  /** Its pixels changed against the source render; null past the render
   *  budget. False under an opaque image. */
  visibleInRender: boolean | null;
  /** Existing text whose dark ink the watermark lightens. */
  occludedText: string[];
}

export interface WatermarkReport {
  sourceRevision: PdfRevision;
  outputRevision: PdfRevision;
  pageCount: number;
  text: string;
  layer: WatermarkLayer;
  placements: WatermarkPlacement[];
  font: string;
  /** Always true: a real text object. */
  textSelectable: boolean;
  /** Always false. */
  contentRemovalPerformed: boolean;
}

export interface StampImageReport {
  sourceRevision: PdfRevision;
  outputRevision: PdfRevision;
  pageCount: number;
  page: number;
  asset: string;
  /** SHA-256 (hex) of the bytes the host resolved. */
  assetSha256: string;
  assetBytes: number;
  /** `png` or `jpeg`. */
  format: string;
  widthPx: number;
  heightPx: number;
  placedBounds: [number, number, number, number];
  /** Its pixels changed against the source render; null past the render
   *  budget. */
  visibleInRender: boolean | null;
  /** Text under the image: covered, still in the file. */
  coveredText: string[];
  /** Always false: GlassPDF cannot sign. */
  digitalSignature: boolean;
  note: string;
  /** Always false. */
  contentRemovalPerformed: boolean;
}

/** What kind of thing a redaction removed. */
export type RedactedKind = 'text' | 'image' | 'vector' | 'shading' | 'form' | 'annotation';

/** One removed object or annotation, as the source drew it. */
export interface RedactedObject {
  page: number;
  kind: RedactedKind;
  /** A text object's glyph boxes united; an annotation's rect; any other
   *  object's bounds. */
  bounds: [number, number, number, number];
  /** The text it drew, or an annotation's contents. */
  text: string | null;
  /** It reached past every area and was removed whole. */
  beyondAreas: boolean;
}

/** One of a redaction's three checks: `failed` when it found anything,
 *  else `incomplete` when part of it could not run, else `passed`. */
export interface RedactionCheck {
  status: PdfVerificationStatus;
  findings: string[];
  notRun: string[];
}

export interface RedactionCoverage {
  pagesRendered: number;
  streamsSearched: number;
  streamsNotDecodable: number;
  /** Removed texts the raw-byte search could decide. */
  textsSearched: number;
  imagesChecked: number;
  /** Removed images whose identical stream the output still draws elsewhere. */
  imagesShownElsewhere: number;
  /** Embedded fonts that still draw kept text and drew characters only
   *  removed text drew: their programs and ToUnicode maps may keep those
   *  glyphs. Each leaves `rawBytes` incomplete, naming the characters. */
  fontsKeepingRemovedGlyphs: string[];
}

/** `passed` only when extraction, raw bytes and render all passed. Text a
 *  font stores as glyph codes (CID or custom encoding) leaves `rawBytes`
 *  incomplete: never redacted-and-verified. */
export interface RedactionVerification {
  extraction: RedactionCheck;
  rawBytes: RedactionCheck;
  render: RedactionCheck;
  coverage: RedactionCoverage;
  status: PdfVerificationStatus;
  passed: boolean;
}

export interface RedactReport {
  sourceRevision: PdfRevision;
  outputRevision: PdfRevision;
  pageCount: number;
  areas: RedactArea[];
  removed: RedactedObject[];
  /** Text removed outside the areas with an object removed whole. */
  collateralText: string[];
  /** What the sanitizing rebuild dropped, measured. */
  documentLevelDropped: string[];
  verification: RedactionVerification;
  note: string;
}

/** Whether a viewer can see an annotation, measured on the saved bytes.
 *  `unverified` is a check that could not run, never a pass. */
export type AnnotationVisibility =
  | { status: 'visible' }
  | { status: 'not_visible' }
  | { status: 'not_applicable'; reason: string }
  | { status: 'unverified'; reason: string };

export interface AnnotationOutcome {
  id: string;
  kind: PdfAnnotationKind;
  /** The `/Subtype` read back from the saved file. */
  subtype: string;
  page: number;
  index: number;
  rect: [number, number, number, number];
  quads: Array<[number, number, number, number, number, number, number, number]>;
  contentsReadBack: string | null;
  authorReadBack: string | null;
  hasAppearance: boolean;
  visibleInRender: AnnotationVisibility;
  /** `free_text` only: whether the placed glyphs sit inside `rect`. */
  textFits: boolean | null;
  /** `link` only: the target read back from the saved page. */
  linkReadBack: PdfLinkTarget | null;
}

export interface AnnotateReport {
  sourceRevision: PdfRevision;
  outputRevision: PdfRevision;
  annotations: AnnotationOutcome[];
  annotationsBefore: number;
  annotationsAfter: number;
  note: string;
}

/** One removed annotation, measured on the saved bytes. */
export interface AnnotationRemoval {
  target: AnnotationRef;
  /** What was removed, as the source's bytes listed it. */
  removed: PdfAnnotationInfo;
  /** Its `/Popup`, removed with it. */
  popup: PdfAnnotationInfo | null;
  /** The saved listing no longer carries it. */
  removedFromListing: boolean;
  /** Whether its rect's pixels changed; null for a link or an unusable
   *  crop. False is not a failure: it may have drawn nothing. */
  visibleChangeInRender: boolean | null;
}

export interface RemoveAnnotationsReport {
  sourceRevision: PdfRevision;
  outputRevision: PdfRevision;
  removed: AnnotationRemoval[];
  annotationsBefore: number;
  annotationsAfter: number;
  note: string;
}

/** One updated annotation, read back from the saved bytes. */
export interface AnnotationUpdateOutcome {
  target: AnnotationRef;
  /** The annotation before the update. */
  before: PdfAnnotationInfo;
  contentsReadBack: string | null;
  authorReadBack: string | null;
  hasAppearance: boolean;
  /** Every field the update gave reads back as given. */
  updatedAsRequested: boolean;
}

export interface UpdateAnnotationsReport {
  sourceRevision: PdfRevision;
  outputRevision: PdfRevision;
  updated: AnnotationUpdateOutcome[];
  note: string;
}

/** What one edit produced, tagged by the op that produced it. */
export type PdfOperationOutcome =
  | ({ op: 'overlay' } & OverlayReport)
  | ({ op: 'fill_form' } & FillReport)
  | ({ op: 'rotate' } & RotateReport)
  | ({ op: 'annotate' } & AnnotateReport)
  | ({ op: 'remove_annotations' } & RemoveAnnotationsReport)
  | ({ op: 'update_annotations' } & UpdateAnnotationsReport)
  | ({ op: 'delete_pages' } & PageOpsReport)
  | ({ op: 'reorder_pages' } & PageOpsReport)
  | ({ op: 'insert_blank_pages' } & PageOpsReport)
  | ({ op: 'crop' } & CropReport)
  | ({ op: 'flatten' } & FlattenReport)
  | ({ op: 'watermark' } & WatermarkReport)
  | ({ op: 'stamp_image' } & StampImageReport)
  | ({ op: 'redact' } & RedactReport);

/** A verification's verdict. `incomplete`: nothing failed, but a check
 *  could not run; never a pass. */
export type PdfVerificationStatus = 'passed' | 'incomplete' | 'failed';

export interface PdfVerificationSummary {
  overlayTextsMissing: string[];
  /** Overlay texts whose pixels did not change against the source render. */
  overlayTextsNotVisible: string[];
  /** Overlay texts whose pixels could not be compared (off the page). */
  overlayTextsUnverified: string[];
  overlayCollisions: number;
  fieldsNotVisible: string[];
  fieldsUnverified: string[];
  /** Filled fields whose saved value is not the one asked for. */
  fieldsNotSet: string[];
  annotationsNotVisible: string[];
  annotationsUnverified: string[];
  annotationsTextClipped: string[];
  /** Created annotations without an `/AP`, and updated ones that lost it. */
  annotationsWithoutAppearance: string[];
  /** Removed annotations the saved listing still carries. */
  annotationsNotRemoved: string[];
  /** Updated annotations that do not read back as given. */
  annotationsNotUpdated: string[];
  /** Pages a page op or a flatten left other than it must: `page N (edit K)`. */
  pagesMismatched: string[];
  /** Watermarks the saved text layer does not yield: `page N`. */
  watermarksMissing: string[];
  /** `watermark on page N` or `image <asset> on page N` whose pixels did
   *  not change. */
  stampsNotVisible: string[];
  /** The same, where the check could not run. */
  stampsUnverified: string[];
  /** Existing text a watermark hides: `page N: <text>`. */
  textOccluded: string[];
  /** What a redaction's checks found left behind, prefixed with the check. */
  redactionLeaks: string[];
  /** What a redaction's checks could not check: incomplete, never passed. */
  redactionUnverified: string[];
  /** Fill and flatten warnings (XFA, usage rights, AppendOnly) about a written output.
   *  Disclosures, not checks: they never affect `passed`. */
  formWarnings: string[];
  /** `failed` also when `preservation` found a change. */
  status: PdfVerificationStatus;
  /** Exactly `status === 'passed'`. */
  passed: boolean;
}

/** What the output kept of the pages no edit touched and the fields no
 *  fill named. The save rewrites the whole file, so it is never
 *  byte-identical; every `*Changed*` list is empty for a correct edit. */
export interface PdfPreservationReport {
  byteIdentical: boolean;
  byteIdentityReason: string;
  untouchedPages: number[];
  textChangedPages: number[];
  linksChangedPages: number[];
  annotationsChangedPages: number[];
  imageCountChangedPages: number[];
  /** Untouched pages whose size or rotation changed. */
  geometryChangedPages: number[];
  formValuesChanged: string[];
  pageCountBefore: number;
  pageCountAfter: number;
}

export interface PdfEditReceipt {
  baseRevision: PdfRevision;
  outputRevision: PdfRevision;
  baseRevisionGuarded: boolean;
  /** One outcome per edit, in the order applied. */
  steps: PdfOperationOutcome[];
  preservation: PdfPreservationReport;
  verification: PdfVerificationSummary;
}
