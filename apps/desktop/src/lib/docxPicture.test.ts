import { describe, expect, it } from 'vitest';
import type { DocxImagePlacement } from '@glasswork/glassdocx/types';

import {
  changePictureBlocker, pictureAgain, pictureBlocker, pictureFormatRequest, pictureFormatTransaction, picturesIn, type PictureFormatFields,
} from '@/lib/docxPicture';

/** An inline picture alone in a body paragraph. */
const figure: DocxImagePlacement = {
  placementIndex: 0,
  anchor: { kind: 'docx', part: 'word/document.xml', paragraphId: 'gw-figure' },
  paragraphImageOnly: true,
  paragraphOrdinal: 4,
  partKind: 'main_document',
  inTable: false,
  parentParagraphId: null,
  kind: 'inline',
  relationshipId: 'rId9',
  media: null,
  externalTarget: null,
  altText: null,
  geometry: {} as DocxImagePlacement['geometry'],
  position: null,
  warnings: [],
};

describe('picturesIn', () => {
  it('finds every picture of a paragraph by name and by place', () => {
    const beside = { ...figure, placementIndex: 1 };
    const elsewhere = { ...figure, placementIndex: 2, paragraphOrdinal: 7 };
    const renamed = { ...figure, placementIndex: 3, anchor: { ...figure.anchor, paragraphId: 'gw-other' } };
    const header = { ...figure, placementIndex: 4, anchor: { ...figure.anchor, part: 'word/header1.xml' } };
    const placements = [figure, beside, elsewhere, renamed, header];
    expect(picturesIn(placements, { part: 'word/document.xml', paragraphId: 'gw-figure', ordinal: 4 })).toEqual([figure, beside]);
    expect(picturesIn(null, { part: 'word/document.xml', paragraphId: 'gw-figure', ordinal: 4 })).toEqual([]);
  });
});

describe('pictureBlocker', () => {
  it('lets a body, header or footer picture be edited, inline or floating, alone or beside text', () => {
    for (const picture of [
      figure,
      { ...figure, kind: 'floating' as const, paragraphImageOnly: false },
      { ...figure, partKind: 'header' as const },
      { ...figure, partKind: 'footer' as const },
    ]) {
      expect(pictureBlocker([picture], [picture], 'format')).toBeNull();
      expect(changePictureBlocker([picture], [picture])).toBeNull();
    }
  });

  it('names every reason the core would refuse, before the host is asked', () => {
    expect(pictureBlocker(null, [figure], 'format')).toBe('GlassDocx could not read where this document’s pictures are');
    expect(pictureBlocker([figure], [], 'format')).toBe('Click a picture to format it');
    expect(changePictureBlocker([figure], [])).toBe('Click a picture to change it');
    const second = { ...figure, placementIndex: 1 };
    expect(pictureBlocker([figure, second], [figure, second], 'format'))
      .toBe('This paragraph holds 2 pictures and the page cannot say which one you mean; edit them in Word');
    const elsewhere = 'Pictures in text boxes, notes and comments are not edited here';
    expect(pictureBlocker([figure], [{ ...figure, parentParagraphId: 'gw-textbox' }], 'format')).toBe(elsewhere);
    expect(pictureBlocker([figure], [{ ...figure, partKind: 'footnotes' }], 'format')).toBe(elsewhere);
    // Only a change needs the image embedded; a linked one still formats.
    const linked = { ...figure, externalTarget: 'file:///logo.png' };
    expect(pictureBlocker([linked], [linked], 'format')).toBeNull();
    expect(changePictureBlocker([linked], [linked])).toBe('This picture shows a linked image file; only an embedded picture can be changed');
  });
});

describe('pictureFormatTransaction', () => {
  it('addresses the picture by its paragraph and placement index, sending only what changed', () => {
    const picture = { ...figure, placementIndex: 3 };
    const revision = { byteSize: 10, contentHash: 'abc', modifiedMillis: 5 } as unknown as Parameters<typeof pictureFormatTransaction>[0]['revision'];
    expect(pictureFormatTransaction({ revision, picture, format: { altText: 'Logo' }, trackChanges: true })).toEqual({
      baseRevision: { byteSize: 10, contentHash: 'abc' },
      trackChanges: true,
      author: null,
      edits: [{ op: 'set_image_properties', anchor: figure.anchor, placementIndex: 3, sizeTwips: null, altText: 'Logo', offsetTwips: null }],
    });
  });
});

describe('pictureAgain', () => {
  it('names the one picture standing where the caret\'s stood, or refuses', () => {
    const moved = { ...figure, placementIndex: 5 };
    expect(pictureAgain([moved], figure)).toBe(moved);
    const refusal = 'The document changed around that picture while your typing was saved. Click the picture again and retry.';
    // Typing renamed the paragraph, or put a second picture beside it.
    expect(() => pictureAgain([{ ...figure, anchor: { ...figure.anchor, paragraphId: 'gw-typed' } }], figure)).toThrow(refusal);
    expect(() => pictureAgain(null, figure)).toThrow(refusal);
    expect(() => pictureAgain([moved, { ...moved, placementIndex: 6 }], figure)).toThrow(refusal);
  });
});

describe('pictureFormatRequest', () => {
  /** A floating picture 2" by 1", placed 370 twips below its paragraph:
   *  0.26" as the form shows it, 374 twips if read back from that. */
  const floating: DocxImagePlacement = {
    ...figure,
    kind: 'floating',
    geometry: { editSizeTwips: { widthTwips: 2880, heightTwips: 1447 } } as DocxImagePlacement['geometry'],
    position: {
      horizontal: { relativeFrom: 'column', offsetTwips: 2880, align: null },
      vertical: { relativeFrom: 'paragraph', offsetTwips: 370, align: null },
    },
  };
  const opened: PictureFormatFields = { width: '2', height: '1', horizontal: '2', vertical: '0.26', altText: '' };
  const request = (fields: Partial<PictureFormatFields>, driver: 'width' | 'height' | null = null, picture = floating) =>
    pictureFormatRequest({ picture, opened, fields: { ...opened, ...fields }, driver });

  it('sends nothing for a form left as it opened', () => {
    expect(request({})).toEqual({ sizeTwips: undefined, offsetTwips: undefined, altText: undefined });
  });

  it('keeps an untouched axis or side at its saved twips, not its rounded display', () => {
    expect(request({ horizontal: '1' }).offsetTwips).toEqual({ horizontalTwips: 1440, verticalTwips: 370 });
    expect(request({ vertical: '0.5' }).offsetTwips).toEqual({ horizontalTwips: 2880, verticalTwips: 720 });
    expect(request({ width: '3' }).sizeTwips).toEqual({ widthTwips: 4320, heightTwips: 1447 });
  });

  it('sets the other side at the saved shape while the aspect ratio is locked', () => {
    expect(request({ width: '4', height: '2' }, 'width').sizeTwips).toEqual({ widthTwips: 5760, heightTwips: 2894 });
    expect(request({ width: '4', height: '2' }, 'height').sizeTwips).toEqual({ widthTwips: 5732, heightTwips: 2880 });
  });

  it('refuses what cannot be sent, and an untouched axis with no offset to keep', () => {
    expect(request({ width: '0' }).sizeTwips).toBeNull();
    expect(request({ horizontal: '23' }).offsetTwips).toBeNull();
    const aligned = { ...floating, position: { ...floating.position!, vertical: { relativeFrom: 'page', offsetTwips: null, align: 'top' } } };
    expect(request({ horizontal: '1' }, null, aligned).offsetTwips).toBeNull();
    expect(request({ horizontal: '1', vertical: '0' }, null, aligned).offsetTwips).toEqual({ horizontalTwips: 1440, verticalTwips: 0 });
    // An inline picture has no offsets to send.
    expect(request({ horizontal: '1' }, null, { ...floating, kind: 'inline', position: null }).offsetTwips).toBeUndefined();
  });

  it('sends the alt text trimmed, and refuses a blank one', () => {
    expect(request({ altText: '  Logo ' }).altText).toBe('Logo');
    expect(request({ altText: '  ' }).altText).toBeNull();
  });
});
