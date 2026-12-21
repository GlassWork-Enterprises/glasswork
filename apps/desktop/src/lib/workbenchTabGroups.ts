import type { WorkbenchSession } from '@/lib/workbench';

/**
 * Automatic project grouping for the title-bar tab strip. Groups are
 * DERIVED, never stored: the project folder is the group, `workbenchTabsStore.tabIds` stays
 * the single source of membership and order, and grouping only engages once
 * the strip is crowded — below the threshold it renders flat, exactly as
 * before.
 */

export const TAB_GROUPING_THRESHOLD = 6;

/** Group id for sessions without a project. */
export const SCRATCH_GROUP_ID = 'scratch';

export interface WorkbenchTabGroup {
  /** The projectId, or SCRATCH_GROUP_ID for project-less sessions. */
  id: string;
  projectId: string | null;
  /** Members in tabIds order — within a group, display order == store order. */
  tabIds: string[];
}

/**
 * Returns groups in first-appearance order, or null while grouping stays
 * disengaged: fewer than TAB_GROUPING_THRESHOLD loaded tabs, or fewer than
 * two distinct groups (a single-project strip gains nothing from a chip).
 * Ids without a loaded session record are ignored — the strip cannot render
 * those yet either.
 */
export function computeWorkbenchTabGroups(
  tabIds: string[],
  sessions: Record<string, WorkbenchSession | undefined>
): WorkbenchTabGroup[] | null {
  const groups: WorkbenchTabGroup[] = [];
  const byId = new Map<string, WorkbenchTabGroup>();
  let loaded = 0;
  for (const tabId of tabIds) {
    const session = sessions[tabId];
    if (!session) continue;
    loaded += 1;
    const id = session.projectId ?? SCRATCH_GROUP_ID;
    let group = byId.get(id);
    if (!group) {
      group = { id, projectId: session.projectId ?? null, tabIds: [] };
      byId.set(id, group);
      groups.push(group);
    }
    group.tabIds.push(tabId);
  }
  if (loaded < TAB_GROUPING_THRESHOLD || groups.length < 2) return null;
  return groups;
}
