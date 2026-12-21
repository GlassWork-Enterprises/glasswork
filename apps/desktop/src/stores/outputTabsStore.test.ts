import { beforeEach, describe, expect, it } from 'vitest';
import { outputProjectKey, useOutputTabsStore, type OutputTabInput } from './outputTabsStore';

const projectKey = outputProjectKey('workroom', 'project-1');

const browserTab: OutputTabInput = {
  surfaceId: 'workroom',
  projectId: 'project-1',
  kind: 'browser',
  title: 'Preview',
  url: 'https://glasswork.app',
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
    useOutputTabsStore.getState().openTab(projectKey, browserTab);

    expect(useOutputTabsStore.getState().panelOpenByProject[projectKey]).toBe(true);
  });

  it('can hydrate tabs without opening the output panel', () => {
    useOutputTabsStore.getState().openTab(projectKey, browserTab, { openPanel: false });

    expect(useOutputTabsStore.getState().tabsByProject[projectKey]).toHaveLength(1);
    expect(useOutputTabsStore.getState().panelOpenByProject[projectKey]).toBe(false);
  });

  it('keeps fresh passive output available without reopening a dismissed panel', () => {
    const store = useOutputTabsStore.getState();
    store.openTab(projectKey, browserTab);
    store.setPanelOpen(projectKey, false);
    store.openTab(projectKey, { ...browserTab, id: 'new-output' }, { openPanel: false });
    expect(useOutputTabsStore.getState().panelOpenByProject[projectKey]).toBe(false);
    expect(useOutputTabsStore.getState().tabsByProject[projectKey]).toHaveLength(2);
    store.openTab(projectKey, { ...browserTab, id: 'new-output' }, { openPanel: true });
    expect(useOutputTabsStore.getState().panelOpenByProject[projectKey]).toBe(true);
  });
});
