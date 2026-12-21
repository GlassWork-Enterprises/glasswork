import { describe, expect, it } from 'vitest';
import type { WorkbenchSession } from '@/lib/workbench';
import {
  SCRATCH_GROUP_ID,
  TAB_GROUPING_THRESHOLD,
  computeWorkbenchTabGroups,
} from './workbenchTabGroups';

const session = (id: string, projectId: string | null): WorkbenchSession =>
  ({ id, projectId, kind: 'spreadsheet', title: id }) as unknown as WorkbenchSession;

const record = (entries: WorkbenchSession[]): Record<string, WorkbenchSession> =>
  Object.fromEntries(entries.map((entry) => [entry.id, entry]));

describe('computeWorkbenchTabGroups', () => {
  it('stays disengaged below the crowding threshold', () => {
    const ids = ['a', 'b', 'c', 'd', 'e'];
    const sessions = record(
      ids.map((id, index) => session(id, index % 2 === 0 ? 'p1' : 'p2'))
    );
    expect(ids.length).toBeLessThan(TAB_GROUPING_THRESHOLD);
    expect(computeWorkbenchTabGroups(ids, sessions)).toBeNull();
  });

  it('stays disengaged when every tab shares one project', () => {
    const ids = ['a', 'b', 'c', 'd', 'e', 'f'];
    expect(
      computeWorkbenchTabGroups(ids, record(ids.map((id) => session(id, 'p1'))))
    ).toBeNull();
  });

  it('groups by project in first-appearance order, preserving tab order', () => {
    const ids = ['a', 'b', 'c', 'd', 'e', 'f'];
    const sessions = record([
      session('a', 'p1'),
      session('b', 'p2'),
      session('c', 'p1'),
      session('d', null),
      session('e', 'p2'),
      session('f', 'p1'),
    ]);
    expect(computeWorkbenchTabGroups(ids, sessions)).toEqual([
      { id: 'p1', projectId: 'p1', tabIds: ['a', 'c', 'f'] },
      { id: 'p2', projectId: 'p2', tabIds: ['b', 'e'] },
      { id: SCRATCH_GROUP_ID, projectId: null, tabIds: ['d'] },
    ]);
  });

  it('ignores tabs whose sessions have not loaded yet', () => {
    const ids = ['a', 'b', 'c', 'd', 'e', 'ghost'];
    const sessions = record([
      session('a', 'p1'),
      session('b', 'p2'),
      session('c', 'p1'),
      session('d', 'p2'),
      session('e', 'p1'),
    ]);
    // Five loaded tabs — under the threshold even though six ids exist.
    expect(computeWorkbenchTabGroups(ids, sessions)).toBeNull();
  });
});
