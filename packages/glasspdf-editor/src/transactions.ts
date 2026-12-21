import type {
  AnnotationRef,
  FieldValue,
  OverlayAlign,
  PdfAnnotationInfo,
  PdfAnnotationKind,
  PdfFormFieldInfo,
  PdfOperation,
  PdfRevision,
  PdfTransaction,
} from '@glasswork/glasspdf/types';

/** What a form panel lets a person change, by field name, in `fill_form`'s
 *  value shapes: text, a boolean for a checkbox, `true` for a lone radio
 *  button (it can only be turned on), `{choice}` for a combo or list box,
 *  `{group_option}` for a radio group. */
export type PdfFormEdits = Record<string, FieldValue>;

/** The edits pinned to the exact revision they were composed against. Only
 *  the byte size and content hash are copied: a host revision's extra keys
 *  (a modified time) never reach the core, which refuses unknown fields. */
export function buildTransaction(baseRevision: PdfRevision, edits: PdfOperation[]): PdfTransaction {
  return {
    baseRevision: { byteSize: baseRevision.byteSize, contentHash: baseRevision.contentHash },
    edits,
  };
}

/** A sticky note with its icon's bottom-left corner at `at` (PDF points),
 *  rounded to 0.01pt so a click's float noise does not reach the file. */
export function stickyNoteAt(page: number, at: [number, number], contents: string): PdfOperation {
  const text = contents.trim();
  if (!text) throw new Error('Write the note before adding it.');
  return {
    op: 'annotate',
    annotations: [{ kind: 'sticky_note', page, at: [roundPoints(at[0]), roundPoints(at[1])], contents: text }],
  };
}

/** A highlight over selected text: one rect per text run, on one page,
 *  each [left, bottom, right, top] in PDF points. */
export function highlightFromRects(page: number, rects: Array<[number, number, number, number]>): PdfOperation {
  if (rects.length === 0) throw new Error('Select text on the page before highlighting.');
  return { op: 'annotate', annotations: [{ kind: 'highlight', page, rects }] };
}

/** How overlaid text is drawn: its size in points and how it sits on the
 *  point placed (`left` starts there, `right` ends there). */
export interface OverlayTextStyle {
  size: number;
  align: OverlayAlign;
}

/** One line of text drawn into the page content with its baseline at `at`
 *  (PDF points), rounded to 0.01pt. Unlike a note it is part of the page,
 *  not a comment. One line: the core draws no line breaks and refuses a
 *  character its face cannot draw. */
export function overlayTextAt(
  page: number,
  at: [number, number],
  text: string,
  style: OverlayTextStyle,
): PdfOperation {
  const line = text.trim();
  if (!line) throw new Error('Write the text before adding it.');
  if (/[\r\n]/.test(line)) throw new Error('Overlay text is one line.');
  if (!Number.isFinite(style.size) || style.size <= 0) throw new Error('The text size must be above 0pt.');
  return {
    op: 'overlay',
    operations: [
      { kind: 'text', page, x: roundPoints(at[0]), y: roundPoints(at[1]), text: line, size: style.size, align: style.align },
    ],
  };
}

/** Annotations a comments list leaves out: a form widget (the form panel
 *  owns it, and the core refuses to remove one), a link (navigation, not a
 *  comment) and a pop-up (it is removed and edited with its parent). */
const NOT_COMMENTS: ReadonlySet<PdfAnnotationKind> = new Set<PdfAnnotationKind>(['widget', 'link', 'popup']);

/** Whether a comments list shows this annotation: notes, markup, shapes,
 *  stamps, ink and anything else a person added to the page. */
export function isComment(annotation: PdfAnnotationInfo): boolean {
  return !NOT_COMMENTS.has(annotation.kind);
}

/** Whether `update_annotations` can change this comment's text. The core
 *  refuses a `free_text` and every stamp (GlassPDF's own free text is
 *  listed as a stamp): their text is drawn into the appearance, so new
 *  contents would not show. Delete and add a new one instead. */
export function contentsEditable(annotation: PdfAnnotationInfo): boolean {
  return isComment(annotation) && annotation.kind !== 'free_text' && annotation.kind !== 'stamp';
}

/** Where an edit addresses a listed annotation: its page and `/Annots`
 *  position, never its `/NM`. The transaction pins the revision the list
 *  was read from, so the position cannot have moved, while an `/NM` that
 *  another writer repeated is refused as ambiguous. */
function listedTarget(annotation: PdfAnnotationInfo): AnnotationRef {
  return { page: annotation.page, index: annotation.index };
}

/** Deletes one listed comment (with its pop-up, which the core removes). */
export function removeComment(annotation: PdfAnnotationInfo): PdfOperation {
  if (!isComment(annotation)) throw new Error(`A ${kindLabel(annotation)} is not a comment.`);
  return { op: 'remove_annotations', targets: [listedTarget(annotation)] };
}

/** New text for one listed comment, or null when the trimmed text is what
 *  it already says. An empty text clears it, as the core does. */
export function updateCommentContents(annotation: PdfAnnotationInfo, contents: string): PdfOperation | null {
  if (!contentsEditable(annotation)) {
    throw new Error(`A ${kindLabel(annotation)}'s text is drawn into the page; delete it and add a new one.`);
  }
  const text = contents.trim();
  if (text === (annotation.contents ?? '').trim()) return null;
  return { op: 'update_annotations', updates: [{ target: listedTarget(annotation), contents: text }] };
}

const kindLabel = (annotation: PdfAnnotationInfo): string => annotation.kind.replace(/_/g, ' ');

/** How a form panel sets a field: typed text; a checkbox, ticked or
 *  unticked; a lone radio button, which can only be turned on (the core
 *  refuses to turn any radio button off directly); one option of a
 *  single-select combo or list box; one widget of a radio group, which
 *  turns the group's others off. */
export type PdfFieldControl = 'text' | 'toggle' | 'turn_on' | 'choice' | 'group_option';

/** The control a form panel offers for this widget, or null when
 *  `fill_form` cannot set it: a field the core reports unfillable (a push
 *  button, a signature, a multi-select box) or a name that several widgets
 *  share without being one radio group (the core sets one widget per name
 *  and refuses it). Every widget of a radio group gets `group_option`. */
export function fieldControl(field: PdfFormFieldInfo, fields: PdfFormFieldInfo[]): PdfFieldControl | null {
  if (!field.fillable || field.multiselect) return null;
  const widgets = fields.filter((other) => other.name === field.name);
  if (widgets.length > 1) {
    return widgets.every((widget) => widget.kind === 'radio_button') ? 'group_option' : null;
  }
  switch (field.kind) {
    case 'text':
      return 'text';
    case 'checkbox':
      return 'toggle';
    case 'radio_button':
      return 'turn_on';
    case 'combo_box':
    case 'list_box':
      return 'choice';
    default:
      return null;
  }
}

/** What this widget's control shows: the person's edit when the field has
 *  one, else what the file holds. A string for a text field; for a combo
 *  or list box the selected option's label, null when none is; a boolean
 *  for a checkbox or radio button, which for a radio-group widget is
 *  whether the group's edit picks this one. The core reports a toggle's
 *  state as the string 'true' or 'false'. */
export function fieldShows(field: PdfFormFieldInfo, edits: PdfFormEdits): string | boolean | null {
  const edit = edits[field.name];
  switch (field.kind) {
    case 'checkbox':
      return typeof edit === 'boolean' ? edit : field.value === 'true';
    case 'radio_button':
      if (isGroupOption(edit)) return edit.group_option === field.indexInGroup;
      // Turned on, never off: `fillChanges` never sends `false` for one.
      return edit === true || field.value === 'true';
    case 'combo_box':
    case 'list_box':
      return isChoice(edit) ? edit.choice : field.value;
    default:
      return typeof edit === 'string' ? edit : field.value ?? '';
  }
}

/** Selects `label`, one of a single-select combo or list box's options. */
export function choiceValue(field: PdfFormFieldInfo, label: string): FieldValue {
  if (!field.options.includes(label)) throw new Error(`${field.name} has no option ${JSON.stringify(label)}.`);
  return { choice: label };
}

/** Checks this radio-group widget; the core turns the group's others off. */
export function groupOptionValue(field: PdfFormFieldInfo): FieldValue {
  if (field.kind !== 'radio_button' || field.indexInGroup === null) {
    throw new Error(`${field.name} is not a radio-group widget.`);
  }
  return { group_option: field.indexInGroup };
}

/** The `fill_form` edit for what a person changed, or null when nothing a
 *  panel can fill changed. It holds ONLY fields whose value differs from
 *  the file's: the core verifies every field it is sent by measuring ink
 *  in its widget, so an untouched blank, or an option picked and then
 *  picked back, adds none, fails verification and refuses the whole
 *  write. A field `fieldControl` rejects is dropped, never sent, and so is
 *  `false` for a lone radio button: the core refuses it ("cannot be turned
 *  off directly") and with it every other field in the fill. */
export function fillChanges(fields: PdfFormFieldInfo[], edits: PdfFormEdits): PdfOperation | null {
  const changed = Object.entries(edits).filter(([name, value]) => {
    const widgets = fields.filter((field) => field.name === name);
    if (widgets.length === 0) return false;
    const control = fieldControl(widgets[0], fields);
    if (control === null || (control === 'turn_on' && value !== true)) return false;
    return !holds(widgets, value);
  });
  return changed.length > 0 ? { op: 'fill_form', fields: Object.fromEntries(changed) } : null;
}

/** Whether one field's widgets already hold `value`: for a radio group,
 *  exactly the widget it names reads checked, which is what the core
 *  reports as set. */
function holds(widgets: PdfFormFieldInfo[], value: FieldValue): boolean {
  const [field] = widgets;
  if (isGroupOption(value)) {
    const checked = widgets.filter((widget) => widget.value === 'true');
    return checked.length === 1 && checked[0].indexInGroup === value.group_option;
  }
  if (isChoice(value)) return field.value === value.choice;
  if (typeof value === 'boolean') return (field.value === 'true') === value;
  return (field.value ?? '') === value;
}

const isChoice = (value: FieldValue | undefined): value is { choice: string } =>
  typeof value === 'object' && 'choice' in value;

const isGroupOption = (value: FieldValue | undefined): value is { group_option: number } =>
  typeof value === 'object' && 'group_option' in value;

const roundPoints = (value: number): number => Math.round(value * 100) / 100;
