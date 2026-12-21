import assert from 'node:assert/strict';
import { test } from 'node:test';
import { readFile, readdir } from 'node:fs/promises';
import { dirname, resolve } from 'node:path';
import { fileURLToPath } from 'node:url';
import {
  buildTransaction,
  choiceValue,
  contentsEditable,
  editSummary,
  fieldControl,
  fieldShows,
  fillChanges,
  groupOptionValue,
  highlightFromRects,
  isComment,
  overlayTextAt,
  removeComment,
  stickyNoteAt,
  updateCommentContents,
  verificationFailures,
} from '@glasswork/glasspdf-editor';

const field = (overrides) => ({
  kind: 'text',
  page: 1,
  rect: [72, 600, 300, 620],
  value: null,
  fillable: true,
  maxLength: null,
  options: [],
  multiselect: false,
  indexInGroup: null,
  nearbyText: null,
  ...overrides,
});

// The e2e mock's form (support/tauri-mock.ts), as the reader receives it.
const form = [
  field({ name: 'Account Number' }),
  field({ name: 'Agree', kind: 'checkbox', value: 'false' }),
  field({ name: 'State', kind: 'combo_box', value: 'NY', options: ['NY', 'NJ'] }),
];

test('a transaction pins a copy of the exact revision and nothing a host adds to it', () => {
  const revision = { byteSize: 2048, contentHash: 'abc', modifiedMillis: 7 };
  const edit = highlightFromRects(1, [[72, 700, 200, 712]]);
  const transaction = buildTransaction(revision, [edit]);
  assert.deepEqual(transaction, { baseRevision: { byteSize: 2048, contentHash: 'abc' }, edits: [edit] });
  assert.notEqual(transaction.baseRevision, revision);
});

test('a sticky note is trimmed, rounded to 0.01pt and refused when blank', () => {
  assert.deepEqual(stickyNoteAt(2, [100.126, 200.004], '  Check this.  '), {
    op: 'annotate',
    annotations: [{ kind: 'sticky_note', page: 2, at: [100.13, 200], contents: 'Check this.' }],
  });
  assert.throws(() => stickyNoteAt(1, [0, 0], '   '), /Write the note/);
});

test('a highlight carries one rect per selected run and needs a selection', () => {
  const rects = [[72, 700, 200, 712], [72, 686, 150, 698]];
  assert.deepEqual(highlightFromRects(3, rects), { op: 'annotate', annotations: [{ kind: 'highlight', page: 3, rects }] });
  assert.throws(() => highlightFromRects(3, []), /Select text/);
});

test('overlay text is one trimmed line at a rounded baseline, with its size and alignment', () => {
  assert.deepEqual(overlayTextAt(2, [100.126, 200.004], '  Paid in full  ', { size: 12, align: 'center' }), {
    op: 'overlay',
    operations: [{ kind: 'text', page: 2, x: 100.13, y: 200, text: 'Paid in full', size: 12, align: 'center' }],
  });
  assert.throws(() => overlayTextAt(1, [0, 0], '  ', { size: 10, align: 'left' }), /Write the text/);
  assert.throws(() => overlayTextAt(1, [0, 0], 'one\ntwo', { size: 10, align: 'left' }), /one line/);
  for (const size of [0, -1, Number.NaN, Number.POSITIVE_INFINITY]) {
    assert.throws(() => overlayTextAt(1, [0, 0], 'x', { size, align: 'left' }), /size/);
  }
});

const annotation = (overrides) => ({
  id: 'glasspdf-1',
  kind: 'sticky_note',
  subtype: 'Text',
  page: 2,
  index: 3,
  rect: [500, 700, 520, 720],
  quads: [],
  contents: 'Check this figure',
  author: 'Reviewer',
  created: null,
  modified: null,
  printed: true,
  hidden: false,
  hasAppearance: true,
  ...overrides,
});

test('a comments list leaves out widgets, links and pop-ups; drawn text cannot be re-worded', () => {
  const kinds = ['sticky_note', 'free_text', 'highlight', 'underline', 'strikeout', 'squiggly', 'square', 'circle', 'link', 'stamp', 'ink', 'popup', 'widget', 'other'];
  assert.deepEqual(
    kinds.filter((kind) => isComment(annotation({ kind }))),
    ['sticky_note', 'free_text', 'highlight', 'underline', 'strikeout', 'squiggly', 'square', 'circle', 'stamp', 'ink', 'other'],
  );
  assert.deepEqual(
    kinds.filter((kind) => contentsEditable(annotation({ kind }))),
    ['sticky_note', 'highlight', 'underline', 'strikeout', 'squiggly', 'square', 'circle', 'ink', 'other'],
  );
});

test('a comment is deleted and re-worded by its listed position, never its /NM', () => {
  const note = annotation({});
  assert.deepEqual(removeComment(note), { op: 'remove_annotations', targets: [{ page: 2, index: 3 }] });
  assert.deepEqual(updateCommentContents(note, '  Checked; fine.  '), {
    op: 'update_annotations',
    updates: [{ target: { page: 2, index: 3 }, contents: 'Checked; fine.' }],
  });
  // Unchanged text is no edit; empty text clears the contents.
  assert.equal(updateCommentContents(note, ' Check this figure '), null);
  assert.equal(updateCommentContents(annotation({ contents: null }), '  '), null);
  assert.deepEqual(updateCommentContents(note, ''), {
    op: 'update_annotations',
    updates: [{ target: { page: 2, index: 3 }, contents: '' }],
  });
  assert.throws(() => removeComment(annotation({ kind: 'widget' })), /widget is not a comment/);
  assert.throws(() => updateCommentContents(annotation({ kind: 'stamp' }), 'x'), /drawn into the page/);
  assert.throws(() => updateCommentContents(annotation({ kind: 'free_text' }), 'x'), /drawn into the page/);
});

// A radio group of three widgets, none checked, and a single-select list
// box with nothing selected: choice-form.pdf's Plan and Size as the core
// reads them.
const plan = [0, 1, 2].map((index) =>
  field({ name: 'Plan', kind: 'radio_button', value: 'false', rect: [72 + 60 * index, 400, 88 + 60 * index, 416], indexInGroup: index }),
);
const size = field({ name: 'Size', kind: 'list_box', value: null, options: ['Small', 'Medium', 'Large'] });

// The rule the reader's e2e test "the form panel sends only the fields the
// user changed and never an unfillable one" proves at the IPC boundary.
test('a fill sends only the fields a person changed and never one the panel cannot set', () => {
  assert.equal(fillChanges(form, {}), null);
  assert.deepEqual(fillChanges(form, { 'Account Number': 'ACCT-0042' }), {
    op: 'fill_form',
    fields: { 'Account Number': 'ACCT-0042' },
  });
  assert.deepEqual(fillChanges(form, { Agree: true }), { op: 'fill_form', fields: { Agree: true } });
  assert.deepEqual(fillChanges([...form, ...plan], { State: { choice: 'NJ' }, Plan: { group_option: 1 } }), {
    op: 'fill_form',
    fields: { State: { choice: 'NJ' }, Plan: { group_option: 1 } },
  });
  // A name the form lacks, a non-fillable field and a multi-select box are dropped.
  const locked = field({ name: 'Signed', fillable: false });
  const multi = field({ name: 'Tags', kind: 'list_box', options: ['A', 'B'], multiselect: true });
  assert.equal(fillChanges([...form, locked, multi], { Missing: 'x', Signed: 'y', Tags: { choice: 'A' } }), null);
});

test('a value the file already holds is no change: typed back, unticked, picked back', () => {
  const checkedPlan = plan.map((widget) => ({ ...widget, value: widget.indexInGroup === 2 ? 'true' : 'false' }));
  const fields = [...form, ...checkedPlan, size];
  assert.equal(
    fillChanges(fields, { 'Account Number': '', Agree: false, State: { choice: 'NY' }, Plan: { group_option: 2 } }),
    null,
  );
  // A group with several widgets on (RadiosInUnison) is not "set" to any one of them.
  const unison = checkedPlan.map((widget) => ({ ...widget, value: widget.indexInGroup === 0 ? 'false' : 'true' }));
  assert.deepEqual(fillChanges(unison, { Plan: { group_option: 2 } }), { op: 'fill_form', fields: { Plan: { group_option: 2 } } });
  // A box with nothing selected changes on its first pick.
  assert.deepEqual(fillChanges([size], { Size: { choice: 'Large' } }), { op: 'fill_form', fields: { Size: { choice: 'Large' } } });
});

test('each widget gets the control fill_form can set it with, or none', () => {
  const lone = field({ name: 'Solo', kind: 'radio_button', value: 'true', indexInGroup: 0 });
  const twice = [field({ name: 'Repeated', page: 1 }), field({ name: 'Repeated', page: 2 })];
  const all = [
    ...form,
    ...plan,
    lone,
    size,
    field({ name: 'Tags', kind: 'list_box', options: ['A'], multiselect: true }),
    field({ name: 'Signed', fillable: false }),
    field({ name: 'Submit', kind: 'push_button' }),
    ...twice,
  ];
  assert.deepEqual(
    all.map((entry) => fieldControl(entry, all)),
    ['text', 'toggle', 'choice', 'group_option', 'group_option', 'group_option', 'turn_on', 'choice', null, null, null, null, null],
  );
});

// The core refuses `false` for any radio button ("cannot be turned off
// directly"), which would refuse every other field in the same fill.
test('a lone radio button is turned on, never sent off', () => {
  const on = field({ name: 'Solo', kind: 'radio_button', value: 'true', indexInGroup: 0 });
  const off = { ...on, value: 'false' };
  assert.deepEqual(fillChanges([...form, on], { Solo: false, Agree: true }), { op: 'fill_form', fields: { Agree: true } });
  assert.equal(fillChanges([on], { Solo: true }), null);
  assert.equal(fillChanges([off], { Solo: false }), null);
  assert.deepEqual(fillChanges([off], { Solo: true }), { op: 'fill_form', fields: { Solo: true } });
  assert.equal(fieldShows(on, { Solo: false }), true);
});

test('a control shows the edit when there is one, else what the file holds', () => {
  const lone = field({ name: 'Solo', kind: 'radio_button', value: 'true', indexInGroup: 0 });
  const shows = (edits) => [...form, ...plan, size, lone].map((entry) => fieldShows(entry, edits));
  assert.deepEqual(shows({}), ['', false, 'NY', false, false, false, null, true]);
  assert.deepEqual(
    shows({ 'Account Number': 'A-1', Agree: true, State: { choice: 'NJ' }, Plan: { group_option: 1 }, Size: { choice: 'Small' } }),
    ['A-1', true, 'NJ', false, true, false, 'Small', true],
  );
});

test('a choice names one of the listed options; a group option names its widget', () => {
  assert.deepEqual(choiceValue(size, 'Medium'), { choice: 'Medium' });
  assert.throws(() => choiceValue(size, 'Huge'), /Size has no option "Huge"/);
  assert.deepEqual(plan.map(groupOptionValue), [{ group_option: 0 }, { group_option: 1 }, { group_option: 2 }]);
  assert.throws(() => groupOptionValue(form[0]), /not a radio-group widget/);
});

const summary = (overrides) => ({
  overlayTextsMissing: [],
  overlayTextsNotVisible: [],
  overlayTextsUnverified: [],
  overlayCollisions: 0,
  fieldsNotVisible: [],
  fieldsUnverified: [],
  fieldsNotSet: [],
  annotationsNotVisible: [],
  annotationsUnverified: [],
  annotationsTextClipped: [],
  annotationsWithoutAppearance: [],
  annotationsNotRemoved: [],
  annotationsNotUpdated: [],
  pagesMismatched: [],
  watermarksMissing: [],
  stampsNotVisible: [],
  stampsUnverified: [],
  textOccluded: [],
  redactionLeaks: [],
  redactionUnverified: [],
  formWarnings: [],
  status: 'failed',
  passed: false,
  ...overrides,
});

const preservation = (overrides) => ({
  byteIdentical: false,
  byteIdentityReason: 'rewritten',
  untouchedPages: [2, 3],
  textChangedPages: [],
  linksChangedPages: [],
  annotationsChangedPages: [],
  imageCountChangedPages: [],
  geometryChangedPages: [],
  formValuesChanged: [],
  pageCountBefore: 3,
  pageCountAfter: 3,
  ...overrides,
});

test('a failed receipt reads as labelled buckets in a fixed order, empty ones dropped', () => {
  const receipt = {
    verification: summary({
      redactionUnverified: ['font check'],
      fieldsNotVisible: ['Account Number'],
      overlayCollisions: 2,
      formWarnings: ['XFA'],
    }),
    preservation: preservation({ geometryChangedPages: [3], textChangedPages: [2], formValuesChanged: ['Agree'] }),
  };
  assert.deepEqual(verificationFailures(receipt), {
    buckets: [
      { key: 'fieldsNotVisible', label: 'Form fields not visible', items: ['Account Number'] },
      { key: 'redactionUnverified', label: 'Redaction checks that could not run', items: ['font check'] },
      { key: 'untouchedPagesChanged', label: 'Pages the edit did not touch changed', items: ['Page 2: text', 'Page 3: size or rotation'] },
      { key: 'formValuesChanged', label: 'Form fields the edit did not fill changed', items: ['Agree'] },
    ],
    collisions: 2,
  });
  // A disclosure never fails an edit, so a receipt with only warnings has no bucket.
  assert.deepEqual(verificationFailures({ verification: summary({ formWarnings: ['XFA'] }), preservation: preservation({}) }).buckets, []);
});

test('an edit summary counts what each op did', () => {
  const revision = { byteSize: 1, contentHash: 'h' };
  assert.equal(
    editSummary(buildTransaction(revision, [
      stickyNoteAt(1, [1, 1], 'a'),
      { op: 'annotate', annotations: [{ kind: 'highlight', page: 1, rects: [[0, 0, 1, 1]] }, { kind: 'sticky_note', page: 1, at: [0, 0], contents: 'b' }] },
      { op: 'fill_form', fields: { A: 'x', B: true } },
      { op: 'rotate', degrees: 90, pages: [2] },
      { op: 'delete_pages', pages: [1] },
      { op: 'crop', rect: [0, 0, 10, 10] },
    ])),
    'Edited: 1 sticky note, 2 annotations, 2 form fields, rotated 1 page 90°, deleted 1 page, cropped every page',
  );
  assert.equal(editSummary(buildTransaction(revision, [])), 'Edited');
});

test('the editor and the public contracts it imports have no desktop or framework dependencies', async () => {
  const packageRoot = resolve(dirname(fileURLToPath(import.meta.url)), '..');
  let checked = 0;
  for (const directory of [resolve(packageRoot, 'src'), resolve(packageRoot, '../glasspdf/src')]) {
    for (const file of await readdir(directory)) {
      if (!file.endsWith('.ts')) continue;
      const source = await readFile(resolve(directory, file), 'utf8');
      for (const [, specifier] of source.matchAll(/(?:from|import)\s*\(?\s*['"]([^'"]+)['"]/g)) {
        assert.ok(
          specifier.startsWith('./') || specifier.startsWith('@glasswork/glasspdf/'),
          `${file} imports ${specifier}; the editor may import only its own modules and @glasswork/glasspdf`,
        );
      }
      checked += 1;
    }
  }
  assert.ok(checked >= 5, `checked only ${checked} source files`);
});
