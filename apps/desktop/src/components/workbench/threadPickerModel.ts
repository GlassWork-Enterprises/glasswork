import type { Project } from '@/lib/ipc/core';
import type { ConversationThread } from '@/lib/services/conversationService';

/**
 * Pure model for the Workbench conversation picker: which groups exist, in
 * what order, and what the closed trigger should say. Kept free of React so
 * the tree rules are unit-testable.
 *
 * A "scope" is one node of the Project › Chat tree. Every project is a
 * scope; so is UNFILED — threads with no project: orphans of a deleted
 * project, or a send whose Scratchpad could not be provisioned. The
 * Workroom files every new conversation under a project (a dated
 * Scratchpad when none is chosen), and the sidebar promises that orphans
 * "cannot be moved back into a project". The picker therefore never
 * creates or assigns a folder: it shows Unfiled as a node, and only when
 * something is in it.
 */
export const UNFILED_SCOPE = '__unfiled__';
export const UNFILED_LABEL = 'Unfiled';

/** A scope's listing: undefined until it loads, null when the listing
 *  failed. The menu says "Loading…", "Couldn’t load chats" and "No chats
 *  yet" for the three, and the trigger never calls a chat "unavailable"
 *  on the strength of a failed or unfinished listing. */
export type ScopeListing = ConversationThread[] | null | undefined;

export interface PickerScope {
  key: string;
  name: string;
  unfiled: boolean;
  threads: ScopeListing;
}

export interface PickerTree {
  /** The document's own scope: its project, or Unfiled for a project-less document. */
  own: PickerScope;
  /** Every other project in sidebar order, then Unfiled last when it holds anything. */
  others: PickerScope[];
}

export function scopeKeyFor(projectId: string | null | undefined): string {
  return projectId ?? UNFILED_SCOPE;
}

export function buildPickerTree(args: {
  documentProjectId: string | null | undefined;
  projects: Project[];
  threadsByScope: Record<string, ScopeListing>;
}): PickerTree {
  const ownKey = scopeKeyFor(args.documentProjectId);
  const ownProject = args.projects.find((project) => project.id === ownKey);
  const own: PickerScope = {
    key: ownKey,
    name: ownKey === UNFILED_SCOPE ? UNFILED_LABEL : (ownProject?.name ?? 'This project'),
    unfiled: ownKey === UNFILED_SCOPE,
    threads: args.threadsByScope[ownKey],
  };

  const others: PickerScope[] = args.projects
    .filter((project) => project.id !== ownKey)
    .map((project) => ({
      key: project.id,
      name: project.name,
      unfiled: false,
      threads: args.threadsByScope[project.id],
    }));

  const unfiled = args.threadsByScope[UNFILED_SCOPE];
  if (ownKey !== UNFILED_SCOPE && unfiled && unfiled.length > 0) {
    others.push({ key: UNFILED_SCOPE, name: UNFILED_LABEL, unfiled: true, threads: unfiled });
  }

  return { own, others };
}

export type TriggerState =
  | { kind: 'none' }
  | { kind: 'adopted'; title: string; foreignScope: string | null }
  /** A chat is adopted but its title is not known yet: a listing is still
   *  loading or failed. Not "unavailable" — that word means deleted. */
  | { kind: 'unresolved' }
  | { kind: 'unavailable' };

/**
 * What the closed trigger says. `foreignScope` names the group when the
 * adopted chat is not in the document's own scope, so the label reads
 * "Fund Research › Munger checklist" rather than a bare title. Only when
 * every scope has loaded without the chat does it become "unavailable".
 */
export function triggerState(
  adoptedThreadId: string | null | undefined,
  tree: PickerTree,
  /** Listings for EVERY scope that was requested — the tree drops a failed
   *  or empty Unfiled, and that must not make an orphan look deleted. */
  allScopeListings: ScopeListing[] = [tree.own.threads, ...tree.others.map((s) => s.threads)]
): TriggerState {
  if (!adoptedThreadId) return { kind: 'none' };
  for (const scope of [tree.own, ...tree.others]) {
    const thread = scope.threads?.find((entry) => entry.id === adoptedThreadId);
    if (thread) {
      return {
        kind: 'adopted',
        title: thread.title,
        foreignScope: scope.key === tree.own.key ? null : scope.name,
      };
    }
  }
  const everyScopeLoaded = allScopeListings.every((listing) => Array.isArray(listing));
  return everyScopeLoaded ? { kind: 'unavailable' } : { kind: 'unresolved' };
}
