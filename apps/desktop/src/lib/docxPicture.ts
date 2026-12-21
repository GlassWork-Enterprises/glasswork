import type {
  DocxImageOffsetTwips,
  DocxImagePlacement,
  DocxImageSizeTwips,
  DocxPartKind,
  DocxRevision,
  DocxTransaction,
} from '@glasswork/glassdocx/types';

/** The parts whose pictures the core resizes, describes, moves and swaps
 *  (`image_edit::target`); it refuses text boxes, notes and comments. */
const EDITABLE_PARTS: readonly DocxPartKind[] = ['main_document', 'header', 'footer'];

/** The pictures `placements` puts in one paragraph: the same paragraph by
 *  name AND by place. A save re-stamps the pages, and a generated name
 *  alone (an empty paragraph's, say) can come to mean another paragraph. */
export function picturesIn(
  placements: readonly DocxImagePlacement[] | null,
  paragraph: { part: string; paragraphId?: string | null; ordinal: number },
): DocxImagePlacement[] {
  return (placements ?? []).filter((placement) => placement.paragraphOrdinal === paragraph.ordinal
    && placement.anchor.part === paragraph.part && placement.anchor.paragraphId === paragraph.paragraphId);
}

/** The one picture of `placements` that stands where `picture` stood:
 *  in the same paragraph, alone. A command saves the caret's typing
 *  first, which can move the document on, so it names the picture as the
 *  saved document does, or refuses rather than guess. */
export function pictureAgain(
  placements: readonly DocxImagePlacement[] | null,
  picture: DocxImagePlacement,
): DocxImagePlacement {
  const current = picturesIn(placements, { part: picture.anchor.part, paragraphId: picture.anchor.paragraphId, ordinal: picture.paragraphOrdinal });
  if (current.length !== 1) throw new Error('The document changed around that picture while your typing was saved. Click the picture again and retry.');
  return current[0];
}

/**
 * Why no picture command can act on `pictures` — those in the paragraph the
 * caret is on — or null when the core would take one. `placements` is null
 * when the core could not read where the document's pictures are. A caret
 * names a paragraph, not one of its pictures, so a paragraph holding
 * several is refused rather than guessed at. The core stays the one
 * refusal; this says why before the host is asked.
 */
export function pictureBlocker(
  placements: readonly DocxImagePlacement[] | null,
  pictures: readonly DocxImagePlacement[],
  verb: 'change' | 'format',
): string | null {
  if (placements === null) return 'GlassDocx could not read where this document’s pictures are';
  if (!pictures.length) return `Click a picture to ${verb} it`;
  if (pictures.length > 1) return `This paragraph holds ${pictures.length} pictures and the page cannot say which one you mean; edit them in Word`;
  const [picture] = pictures;
  if (!EDITABLE_PARTS.includes(picture.partKind) || picture.parentParagraphId) return 'Pictures in text boxes, notes and comments are not edited here';
  return null;
}

/** `pictureBlocker` for Change picture, which also needs the picture's
 *  image to be embedded: Word reloads a linked one from its file. */
export function changePictureBlocker(
  placements: readonly DocxImagePlacement[] | null,
  pictures: readonly DocxImagePlacement[],
): string | null {
  return pictureBlocker(placements, pictures, 'change')
    ?? (pictures[0].externalTarget ? 'This picture shows a linked image file; only an embedded picture can be changed' : null);
}

/** What Format picture changes; a property left out is kept. */
export interface DocxPictureFormat {
  sizeTwips?: DocxImageSizeTwips;
  altText?: string;
  offsetTwips?: DocxImageOffsetTwips;
}

/** The core's `set_image_properties` for `picture` as `revision` places it:
 *  its placement index is only good for that revision. Track Changes does
 *  not record these; the core writes them and warns. */
export function pictureFormatTransaction({ revision, picture, format, trackChanges }: {
  revision: DocxRevision;
  picture: DocxImagePlacement;
  format: DocxPictureFormat;
  trackChanges: boolean;
}): DocxTransaction {
  return {
    baseRevision: { byteSize: revision.byteSize, contentHash: revision.contentHash },
    trackChanges,
    author: null,
    edits: [{
      op: 'set_image_properties',
      anchor: picture.anchor,
      placementIndex: picture.placementIndex,
      sizeTwips: format.sizeTwips ?? null,
      altText: format.altText ?? null,
      offsetTwips: format.offsetTwips ?? null,
    }],
  };
}

/** Word's largest picture side and offset, 22 inches (`MAX_IMAGE_EDIT_TWIPS`). */
const MAX_PICTURE_INCHES = 22;
const TWIPS_PER_INCH = 1440;

/** `text` as inches from `min` up to Word's 22, or null when it is not one. */
export function pictureInches(text: string, min: number): number | null {
  const value = Number(text);
  return text.trim() !== '' && Number.isFinite(value) && value >= min && value <= MAX_PICTURE_INCHES ? value : null;
}

/** Format picture's fields as the user sees and types them: sides and
 *  offsets in inches, shown to 0.01 inch, and the alt text. */
export interface PictureFormatFields {
  width: string;
  height: string;
  horizontal: string;
  vertical: string;
  altText: string;
}

/** What Format picture asks the core to change: undefined for a part the
 *  user left as it opened, null for one they typed that cannot be sent. */
export interface PictureFormatRequest {
  sizeTwips: DocxImageSizeTwips | null | undefined;
  offsetTwips: DocxImageOffsetTwips | null | undefined;
  altText: string | null | undefined;
}

/**
 * Format picture's fields as the core's `set_image_properties` takes them.
 * A size and an offset each name both of their values, so a field the user
 * did not touch sends the picture's saved twips, never its display rounded
 * to 0.01 inch: Apply moves nothing the user did not. An untouched axis
 * with no offset to keep (aligned, or a percentage) must be filled in.
 * `driver` is the side typed last while the aspect ratio is locked; it sets
 * the other side at the saved shape. Null when unlocked.
 */
export function pictureFormatRequest({ picture, opened, fields, driver }: {
  picture: DocxImagePlacement;
  opened: PictureFormatFields;
  fields: PictureFormatFields;
  driver: 'width' | 'height' | null;
}): PictureFormatRequest {
  const changed = (key: keyof PictureFormatFields) => fields[key] !== opened[key];
  const typed = (key: 'width' | 'height' | 'horizontal' | 'vertical', min: number) => {
    const value = pictureInches(fields[key], min);
    return value === null ? null : Math.round(value * TWIPS_PER_INCH);
  };
  const size = picture.geometry.editSizeTwips;
  const side = (key: 'width' | 'height') => {
    const twips = changed(key) ? typed(key, 0) : size?.[key === 'width' ? 'widthTwips' : 'heightTwips'] ?? null;
    return twips !== null && twips >= 1 ? twips : null;
  };
  const sizeTwips = (() => {
    if (!changed('width') && !changed('height')) return undefined;
    const [width, height] = [side('width'), side('height')];
    if (size && driver) {
      const ratio = size.heightTwips / size.widthTwips;
      if (driver === 'width') return width === null ? null : { widthTwips: width, heightTwips: Math.max(1, Math.round(width * ratio)) };
      return height === null ? null : { widthTwips: Math.max(1, Math.round(height / ratio)), heightTwips: height };
    }
    return width === null || height === null ? null : { widthTwips: width, heightTwips: height };
  })();
  const position = picture.kind === 'floating' ? picture.position : null;
  const offsetTwips = (() => {
    if (!position || (!changed('horizontal') && !changed('vertical'))) return undefined;
    const horizontal = changed('horizontal') ? typed('horizontal', -MAX_PICTURE_INCHES) : position.horizontal.offsetTwips;
    const vertical = changed('vertical') ? typed('vertical', -MAX_PICTURE_INCHES) : position.vertical.offsetTwips;
    return horizontal === null || vertical === null ? null : { horizontalTwips: horizontal, verticalTwips: vertical };
  })();
  const altText = changed('altText') ? fields.altText.trim() || null : undefined;
  return { sizeTwips, offsetTwips, altText };
}
