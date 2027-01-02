// Spreadsheet sessions sharing one seeded model. Handlers are serialized
// via toString() so use inline literals only.
export function mockDefaults() {
  return {
    list_projects: () => [
      {
        id: 'tp1',
        name: 'Tabs project',
        workingDirectory: '/tmp/tabs-project',
        additionalDirectories: [],
        pinned: false,
        sortOrder: 0,
        collapsed: false,
        permissionLevel: 'standard',
        projectType: 'workroom',
        createdAt: '2026-01-01T00:00:00Z',
        lastActivityAt: '2026-01-01T00:00:00Z',
      },
      {
        id: 'tp2',
        name: 'Deals project',
        workingDirectory: '/tmp/deals-project',
        additionalDirectories: [],
        pinned: false,
        sortOrder: 1,
        collapsed: false,
        permissionLevel: 'standard',
        projectType: 'workroom',
        createdAt: '2026-01-01T00:00:00Z',
        lastActivityAt: '2026-01-01T00:00:00Z',
      },
    ],
    workbench_list_sessions: (args: { request?: { projectId?: string; kind?: string } }) => {
      const base = (id: string, projectId: string, dir: string, title: string, updatedAt: string) => ({
        id,
        projectId,
        kind: 'spreadsheet',
        title,
        sourcePath: `${dir}/${title}`,
        importModel: {
          format: 'xlsx',
          summary: 'Seeded 60x12 model',
          textPreview: '',
          spreadsheet: {
            modelId: 'e2e-spreadsheet-model',
            snapshotId: null,
            duckdbPath: null,
            sheets: [{ name: 'Sheet1', rows: [], formulas: {} }],
          },
        },
        createdAt: '2026-01-01T00:00:00Z',
        updatedAt,
        currentVersionId: `${id}:v1`,
        versions: [
          {
            id: `${id}:v1`,
            label: 'v1 Current',
            createdAt: '2026-01-01T00:00:00Z',
            author: 'user',
            summary: 'Opened from project file.',
          },
        ],
        patches: [],
        comments: [],
        links: [],
        provenance: [],
        commands: [],
      });
      const all = [
        base('tabs-e2e-alpha', 'tp1', '/tmp/tabs-project', 'Alpha Model.xlsx', '2026-01-02T00:00:00Z'),
        base('tabs-e2e-beta', 'tp1', '/tmp/tabs-project', 'Beta Model.xlsx', '2026-01-01T12:00:00Z'),
        base('tabs-e2e-gamma', 'tp1', '/tmp/tabs-project', 'Gamma Consolidated Forecast Model.xlsx', '2026-01-01T09:00:00Z'),
        base('tabs-e2e-delta', 'tp1', '/tmp/tabs-project', 'Delta Quarterly Variance Workbook.xlsx', '2026-01-01T08:00:00Z'),
        base('tabs-e2e-epsilon', 'tp1', '/tmp/tabs-project', 'Epsilon Scenario Sensitivity Grid.xlsx', '2026-01-01T07:00:00Z'),
        base('tabs-e2e-omega', 'tp2', '/tmp/deals-project', 'Omega Deal Book.xlsx', '2026-01-01T06:00:00Z'),
        base('tabs-e2e-sigma', 'tp2', '/tmp/deals-project', 'Sigma LBO Model.xlsx', '2026-01-01T05:00:00Z'),
      ];
      // Filter like the real backend so per-project listings (Workbench
      // home, the sidebar) keep seeing only their own sessions.
      const request = (args && args.request) || {};
      return all.filter(
        (session) =>
          (!request.projectId || session.projectId === request.projectId) &&
          (!request.kind || session.kind === request.kind)
      );
    },
  };
}
