import { beforeEach, describe, expect, it } from 'vitest';
import { dockedTabIds, useWorkbenchTabsStore } from './workbenchTabsStore';

describe('workbenchTabsStore', () => {
  beforeEach(() => {
    useWorkbenchTabsStore.getState().reset();
  });

  it('opens tabs in order and reopening never duplicates or reorders', () => {
    const { openTab } = useWorkbenchTabsStore.getState();
    openTab('a');
    openTab('b');
    openTab('c');
    openTab('a');
    expect(useWorkbenchTabsStore.getState().tabIds).toEqual(['a', 'b', 'c']);
  });

  it('closeTab hands back the right neighbor, then the left, then null', () => {
    const { openTab, closeTab } = useWorkbenchTabsStore.getState();
    openTab('a');
    openTab('b');
    openTab('c');

    expect(closeTab('b')).toBe('c');
    expect(useWorkbenchTabsStore.getState().tabIds).toEqual(['a', 'c']);
    expect(closeTab('c')).toBe('a');
    expect(closeTab('a')).toBeNull();
    expect(useWorkbenchTabsStore.getState().tabIds).toEqual([]);
    // Closing something never opened is a no-op, not a crash.
    expect(closeTab('ghost')).toBeNull();
  });

  it('moveTab reorders with clamping and ignores unknown ids', () => {
    const { openTab, moveTab } = useWorkbenchTabsStore.getState();
    openTab('a');
    openTab('b');
    openTab('c');

    moveTab('c', 0);
    expect(useWorkbenchTabsStore.getState().tabIds).toEqual(['c', 'a', 'b']);
    moveTab('c', 99);
    expect(useWorkbenchTabsStore.getState().tabIds).toEqual(['a', 'b', 'c']);
    moveTab('ghost', 0);
    expect(useWorkbenchTabsStore.getState().tabIds).toEqual(['a', 'b', 'c']);
  });

  it('reserves detached positions and skips them when reordering or closing visible tabs', () => {
    const { openTab, setDetached, moveTab, closeTab } = useWorkbenchTabsStore.getState();
    for (const id of ['a', 'b', 'c', 'd']) openTab(id);
    setDetached('b', 'b');
    setDetached('d', 'd');
    moveTab('c', 0);
    expect(dockedTabIds()).toEqual(['c', 'a']);
    expect(useWorkbenchTabsStore.getState().tabIds).toEqual(['c', 'b', 'a', 'd']);
    expect(closeTab('c')).toBe('a');
    expect(closeTab('b')).toBeNull();
    setDetached('d', null);
    setDetached('b', null);
    expect(dockedTabIds()).toEqual(['b', 'a', 'd']);
  });

  it('inserts a reordered group at one visible slot without shifting another window’s reservation', () => {
    const { openTab, setDetached, returnTabs } = useWorkbenchTabsStore.getState();
    for (const id of ['a', 'b', 'c', 'd', 'e']) openTab(id);
    setDetached('a', 'group');
    setDetached('c', 'other');
    setDetached('e', 'group');
    const observed: string[][] = [];
    const stop = useWorkbenchTabsStore.subscribe(() => observed.push(dockedTabIds()));
    returnTabs(['e', 'a'], 1);
    stop();
    expect(observed).toEqual([['b', 'e', 'a', 'd']]);
    expect(useWorkbenchTabsStore.getState().detached).toEqual(new Map([['c', 'other']]));
    returnTabs(['c']);
    expect(dockedTabIds()).toEqual(['b', 'e', 'c', 'a', 'd']);
  });

  it('returns a whole window into an empty strip and ignores stale duplicate releases', () => {
    const { openTab, setDetached, returnTabs } = useWorkbenchTabsStore.getState();
    for (const id of ['a', 'b', 'c']) {
      openTab(id);
      setDetached(id, 'group');
    }
    returnTabs(['b', 'b', 'a'], 0);
    expect(dockedTabIds()).toEqual([]);
    returnTabs(['b', 'c', 'a'], 0);
    returnTabs(['a', 'b', 'c'], 0);
    expect(dockedTabIds()).toEqual(['b', 'c', 'a']);
  });

  it('keeps ownership separate from the first tab and preserves each reserved position', () => {
    const { openTab, setDetached, closeDetachedTab } = useWorkbenchTabsStore.getState();
    for (const id of ['a', 'b', 'c', 'd']) openTab(id);
    setDetached('b', 'b');
    setDetached('d', 'b');
    setDetached('b', null);
    expect(dockedTabIds()).toEqual(['a', 'b', 'c']);
    expect(useWorkbenchTabsStore.getState().detached.get('d')).toBe('b');
    setDetached('b', 'other');
    setDetached('d', 'other');
    closeDetachedTab('b');
    expect(useWorkbenchTabsStore.getState().detached.get('d')).toBe('other');
    setDetached('d', null);
    expect(dockedTabIds()).toEqual(['a', 'c', 'd']);
  });

  it('closing one window removes its reserved tab without docking it or disturbing another window', () => {
    const { openTab, setDetached, closeDetachedTab } = useWorkbenchTabsStore.getState();
    for (const id of ['a', 'b', 'c']) openTab(id);
    setDetached('a', 'a');
    setDetached('c', 'c');
    const visible: string[][] = [];
    const stop = useWorkbenchTabsStore.subscribe(() => visible.push(dockedTabIds()));
    closeDetachedTab('a');
    stop();
    expect(visible).toEqual([['b']]);
    expect(useWorkbenchTabsStore.getState().tabIds).toEqual(['b', 'c']);
    expect(useWorkbenchTabsStore.getState().detached).toEqual(new Map([['c', 'c']]));
    openTab('a');
    closeDetachedTab('a');
    expect(dockedTabIds()).toEqual(['b', 'a']);
  });

  it('pruneTabs drops only sessions the backend no longer lists', () => {
    const { openTab, pruneTabs } = useWorkbenchTabsStore.getState();
    openTab('a');
    openTab('deleted-elsewhere');
    openTab('b');
    pruneTabs(['a', 'b', 'unrelated']);
    expect(useWorkbenchTabsStore.getState().tabIds).toEqual(['a', 'b']);
  });
});
