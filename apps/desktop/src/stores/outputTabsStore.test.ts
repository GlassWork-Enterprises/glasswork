import { beforeEach, describe, expect, it } from 'vitest';
import { outputProjectKey, useOutputTabsStore, type OutputTabInput } from './outputTabsStore';

const projectKey = outputProjectKey('workroom', 'project-1');

const previewTab: OutputTabInput = {
  surfaceId: 'workroom',
  projectId: 'project-1',
  kind: 'terminal',
  title: 'Preview',
  sessionId: 'terminal-1',
};

describe('outputTabsStore', () => {
  beforeEach(() => {
    useOutputTabsStore.setState({
      tabsByProject: {},
      activeTabByProject: {},
      panelOpenByProject: {},
    });
  });

  it('opens the output panel for newly created tabs by default', () => {
    useOutputTabsStore.getState().openTab(projectKey, previewTab);

    expect(useOutputTabsStore.getState().panelOpenByProject[projectKey]).toBe(true);
  });

  it('keeps the displayed preview selected when hydrating another conversation', () => {
    const store = useOutputTabsStore.getState();
    const active = store.openTab(projectKey, previewTab);
    store.openTab(projectKey, { ...previewTab, id: 'another-output' }, { openPanel: false });
    expect(useOutputTabsStore.getState().activeTabByProject[projectKey]).toBe(active.id);
  });

  it('can hydrate tabs without opening the output panel', () => {
    useOutputTabsStore.getState().openTab(projectKey, previewTab, { openPanel: false });

    expect(useOutputTabsStore.getState().tabsByProject[projectKey]).toHaveLength(1);
    expect(useOutputTabsStore.getState().panelOpenByProject[projectKey]).toBe(false);
  });

  it('keeps fresh passive output available without reopening a dismissed panel', () => {
    const store = useOutputTabsStore.getState();
    store.openTab(projectKey, previewTab);
    store.setPanelOpen(projectKey, false);
    store.openTab(projectKey, { ...previewTab, id: 'new-output' }, { openPanel: false });
    expect(useOutputTabsStore.getState().panelOpenByProject[projectKey]).toBe(false);
    expect(useOutputTabsStore.getState().tabsByProject[projectKey]).toHaveLength(2);
    store.openTab(projectKey, { ...previewTab, id: 'new-output' }, { openPanel: true });
    expect(useOutputTabsStore.getState().panelOpenByProject[projectKey]).toBe(true);
  });
});
