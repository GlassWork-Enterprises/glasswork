import { describe, expect, it } from 'vitest';

import type { Project } from '@/lib/ipc/core';
import type { ConversationThread } from '@/lib/services/conversationService';
import { UNFILED_SCOPE, buildPickerTree, triggerState } from './threadPickerModel';

const project = (id: string, name: string): Project => ({
  id,
  name,
  workingDirectory: `/tmp/${id}`,
  additionalDirectories: [],
  pinned: false,
  sortOrder: 0,
  collapsed: false,
  permissionLevel: 'standard',
  projectType: 'workroom',
  createdAt: '2026-01-01T00:00:00Z',
  lastActivityAt: '2026-01-01T00:00:00Z',
});

const thread = (id: string, title: string, projectId: string | null): ConversationThread => ({
  id,
  projectId,
  title,
  mode: 'work',
  pinned: false,
  sortOrder: 0,
  createdAt: '2026-01-01T00:00:00Z',
  updatedAt: '2026-01-01T00:00:00Z',
});

const padel = project('p-padel', 'Padel Ops');
const fund = project('p-fund', 'Fund Research');

describe('buildPickerTree', () => {
  it("puts the document's own project inline and every other project after it, in store order", () => {
    const tree = buildPickerTree({
      documentProjectId: 'p-padel',
      projects: [fund, padel],
      threadsByScope: {
        'p-padel': [thread('t1', 'Q3 revenue', 'p-padel')],
        'p-fund': [thread('t2', 'Munger checklist', 'p-fund')],
      },
    });
    expect(tree.own).toMatchObject({ key: 'p-padel', name: 'Padel Ops', unfiled: false });
    expect(tree.others.map((scope) => scope.key)).toEqual(['p-fund']);
  });

  it('shows Unfiled as the last node only when an orphaned chat exists — it never creates a folder', () => {
    const without = buildPickerTree({
      documentProjectId: 'p-padel',
      projects: [padel, fund],
      threadsByScope: { 'p-padel': [], 'p-fund': [], [UNFILED_SCOPE]: [] },
    });
    expect(without.others.map((scope) => scope.key)).toEqual(['p-fund']);

    const withOrphan = buildPickerTree({
      documentProjectId: 'p-padel',
      projects: [padel, fund],
      threadsByScope: {
        'p-padel': [],
        'p-fund': [],
        [UNFILED_SCOPE]: [thread('t9', 'Orphaned analysis', null)],
      },
    });
    expect(withOrphan.others.map((scope) => scope.key)).toEqual(['p-fund', UNFILED_SCOPE]);
    expect(withOrphan.others[1]).toMatchObject({ name: 'Unfiled', unfiled: true });
  });

  it('makes Unfiled the inline scope for a project-less document, with every project as a submenu', () => {
    const tree = buildPickerTree({
      documentProjectId: null,
      projects: [padel, fund],
      threadsByScope: { [UNFILED_SCOPE]: [thread('t9', 'Orphaned analysis', null)] },
    });
    expect(tree.own).toMatchObject({ key: UNFILED_SCOPE, name: 'Unfiled', unfiled: true });
    expect(tree.others.map((scope) => scope.key)).toEqual(['p-padel', 'p-fund']);
  });

  it('keeps a scope that has not loaded yet distinguishable from an empty one', () => {
    const tree = buildPickerTree({
      documentProjectId: 'p-padel',
      projects: [padel, fund],
      threadsByScope: { 'p-padel': [] },
    });
    expect(tree.own.threads).toEqual([]);
    expect(tree.others[0].threads).toBeUndefined();
  });
});

describe('triggerState', () => {
  const tree = buildPickerTree({
    documentProjectId: 'p-padel',
    projects: [padel, fund],
    threadsByScope: {
      'p-padel': [thread('t1', 'Q3 revenue', 'p-padel')],
      'p-fund': [thread('t2', 'Munger checklist', 'p-fund')],
      [UNFILED_SCOPE]: [thread('t9', 'Orphaned analysis', null)],
    },
  });

  it('reads as a placeholder when nothing is adopted', () => {
    expect(triggerState(null, tree)).toEqual({ kind: 'none' });
  });

  it('names an own-project chat by title alone, and a foreign one with its project first', () => {
    expect(triggerState('t1', tree)).toEqual({ kind: 'adopted', title: 'Q3 revenue', foreignScope: null });
    expect(triggerState('t2', tree)).toEqual({
      kind: 'adopted',
      title: 'Munger checklist',
      foreignScope: 'Fund Research',
    });
    expect(triggerState('t9', tree)).toEqual({
      kind: 'adopted',
      title: 'Orphaned analysis',
      foreignScope: 'Unfiled',
    });
  });

  it('says unavailable for a deleted chat only once EVERY scope has loaded without it', () => {
    expect(triggerState('t-gone', tree)).toEqual({ kind: 'unavailable' });
    const unloaded = buildPickerTree({ documentProjectId: 'p-padel', projects: [padel], threadsByScope: {} });
    expect(triggerState('t-gone', unloaded)).toEqual({ kind: 'unresolved' });
  });

  it('never calls an adopted chat unavailable because one listing failed or is still loading', () => {
    // The adopted chat lives in Fund Research; that listing failed (null) while the
    // own scope loaded fine. "Deleted or archived" would be a lie here.
    const failed = buildPickerTree({
      documentProjectId: 'p-padel',
      projects: [padel, fund],
      threadsByScope: { 'p-padel': [thread('t1', 'Q3 revenue', 'p-padel')], 'p-fund': null, [UNFILED_SCOPE]: [] },
    });
    expect(triggerState('t2', failed)).toEqual({ kind: 'unresolved' });
    const pending = buildPickerTree({
      documentProjectId: 'p-padel',
      projects: [padel, fund],
      threadsByScope: { 'p-padel': [], [UNFILED_SCOPE]: [] },
    });
    expect(triggerState('t2', pending)).toEqual({ kind: 'unresolved' });
  });

  it('keeps an adopted orphan unresolved when the Unfiled listing failed, even though the tree hides Unfiled', () => {
    const tree = buildPickerTree({
      documentProjectId: 'p-padel',
      projects: [padel],
      threadsByScope: { 'p-padel': [], [UNFILED_SCOPE]: null },
    });
    expect(tree.others).toEqual([]);
    // The component passes every requested listing, not just the rendered ones.
    expect(triggerState('t9', tree, [[], null])).toEqual({ kind: 'unresolved' });
    // Only once Unfiled has genuinely loaded without it is "deleted" a fair claim.
    expect(triggerState('t9', tree, [[], []])).toEqual({ kind: 'unavailable' });
  });

  it('does not show Unfiled when its listing failed — a failure is not a folder with chats', () => {
    const tree = buildPickerTree({
      documentProjectId: 'p-padel',
      projects: [padel],
      threadsByScope: { 'p-padel': [], [UNFILED_SCOPE]: null },
    });
    expect(tree.others).toEqual([]);
  });
});
