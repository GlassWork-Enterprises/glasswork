import type { ArtifactVersionRecord } from '@/lib/ipc/artifacts';
import type { ProjectFileDiscovery } from '@/lib/ipc/core';
import type { GrSource } from '@/lib/ipc/research';
import { describe, expect, it } from 'vitest';
import type { WorkbenchSession } from '@/lib/workbench';
import {
  reconcileWorkroomSources,
  workroomSpreadsheetSourceBinding,
} from './workroomModelSources';

function spreadsheetSession(overrides: Partial<WorkbenchSession> = {}): WorkbenchSession {
  return {
    id: 'session-1',
    projectId: 'project-1',
    kind: 'spreadsheet',
    title: 'Workbook',
    sourcePath: '/tmp/project/Workbook.xlsx',
    importModel: {
      format: 'xlsx',
      summary: '',
      textPreview: '',
      spreadsheet: {
        modelId: 'model-1',
        sheets: [{ name: 'Revenue', rows: [] }, { name: 'Costs', rows: [] }],
      },
    },
    createdAt: '2026-01-01T00:00:00Z',
    updatedAt: '2026-01-01T00:00:00Z',
    currentVersionId: 'v1',
    versions: [],
    patches: [],
    comments: [],
    links: [],
    provenance: [],
    commands: [],
    ...overrides,
  };
}

function indexedSource(locator: string): GrSource {
  return {
    id: 'source-1',
    projectId: 'project-1',
    sourceType: 'sheet',
    title: 'Workbook.xlsx',
    locator,
    content: '',
    summary: '',
    status: 'indexed',
    createdAt: '2026-01-01T00:00:00Z',
    updatedAt: '2026-01-01T00:00:00Z',
  };
}

function discovery(path = '/tmp/project/Workbook.xlsx'): ProjectFileDiscovery {
  return {
    path,
    title: path.split('/').pop()!,
    format: 'xlsx',
    sourceType: 'sheet',
    byteSize: 2048,
    modifiedAt: '2026-01-01T00:00:00Z',
  };
}

function artifactVersion(path: string, modelId: string): ArtifactVersionRecord {
  return {
    id: `artifact-${modelId}`,
    surface: 'workroom',
    artifactType: 'xlsx',
    versionType: 'draft',
    title: path.split('/').pop()!,
    path,
    metadataJson: JSON.stringify({
      source: 'simple_loop_file_watch',
      changeType: 'created',
      spreadsheetModelId: modelId,
    }),
    createdAt: 1,
  };
}

describe('reconcileWorkroomSources', () => {
  it('exposes a modeled Workbench workbook as a live Workroom source', () => {
    const result = reconcileWorkroomSources([spreadsheetSession()], []);

    expect(result.spreadsheetModels).toEqual([
      expect.objectContaining({
        title: 'Workbook.xlsx',
        sourcePath: '/tmp/project/Workbook.xlsx',
        modelId: 'model-1',
      }),
    ]);
    // The import-time sheet list goes stale once a run adds a sheet (L11).
    expect(result.spreadsheetModels[0]).not.toHaveProperty('sheetCount');
  });

  it('keeps the newest live session and hides a static source for the same workbook', () => {
    const older = spreadsheetSession({ id: 'older', updatedAt: '2026-01-01T00:00:00Z' });
    const newer = spreadsheetSession({ id: 'newer', updatedAt: '2026-01-02T00:00:00Z' });

    const result = reconcileWorkroomSources(
      [older, newer],
      [indexedSource('/tmp/project/Workbook.xlsx')]
    );

    expect(result.spreadsheetModels).toHaveLength(1);
    expect(result.spreadsheetModels[0]?.session.id).toBe('newer');
    expect(result.indexedSources).toEqual([]);
  });

  it('keeps only the newest live version from one workbook family', () => {
    const original = spreadsheetSession({
      id: 'original',
      sourcePath: '/tmp/project/Workbook.xlsx',
      updatedAt: '2026-01-01T00:00:00Z',
    });
    const current = spreadsheetSession({
      id: 'current',
      sourcePath: '/tmp/project/Workbook_v02.xlsx',
      updatedAt: '2026-01-03T00:00:00Z',
      importModel: {
        ...spreadsheetSession().importModel!,
        spreadsheet: { modelId: 'model-v02', sheets: [{ name: 'Sheet1', rows: [] }] },
      },
    });

    const result = reconcileWorkroomSources([original, current], []);

    expect(result.spreadsheetModels.map((entry) => entry.modelId)).toEqual(['model-v02']);
  });

  it('ignores sessions without a usable live spreadsheet model', () => {
    const noModel = spreadsheetSession({
      id: 'no-model',
      importModel: null,
    });
    const unsourced = spreadsheetSession({
      id: 'unsourced',
      sourcePath: null,
    });

    const result = reconcileWorkroomSources([noModel, unsourced], []);

    expect(result.spreadsheetModels).toEqual([]);
  });

  it('keeps folder discovery metadata-only and yields to a live model', () => {
    const available = reconcileWorkroomSources(
      [],
      [indexedSource('/tmp/project/Workbook.xlsx')],
      [discovery()]
    );
    expect(available.discoveredSpreadsheets).toEqual([discovery()]);
    expect(available.indexedSources).toEqual([]);

    const live = reconcileWorkroomSources([spreadsheetSession()], [], [discovery()]);
    expect(live.spreadsheetModels).toHaveLength(1);
    expect(live.discoveredSpreadsheets).toEqual([]);
  });

  it('shows unindexed non-spreadsheet files and yields to an indexed source', () => {
    const agreement: ProjectFileDiscovery = {
      path: '/tmp/project/Agreement.pdf',
      title: 'Agreement.pdf',
      format: 'pdf',
      sourceType: 'pdf',
      byteSize: 4096,
      modifiedAt: '2026-01-01T00:00:00Z',
    };

    const available = reconcileWorkroomSources([], [], [agreement]);
    expect(available.availableFiles).toEqual([agreement]);

    const indexedAgreement = {
      ...indexedSource(agreement.path),
      sourceType: 'pdf',
      title: agreement.title,
    };
    const indexed = reconcileWorkroomSources([], [indexedAgreement], [agreement]);
    expect(indexed.availableFiles).toEqual([]);
    expect(indexed.indexedSources).toEqual([indexedAgreement]);
  });

  it('shows only the newest discovered file from one version family', () => {
    const result = reconcileWorkroomSources([], [], [
      discovery('/tmp/project/Workbook.xlsx'),
      discovery('/tmp/project/Workbook_v02.xlsx'),
      discovery('/tmp/project/Workbook_v03.xlsx'),
    ]);

    expect(result.discoveredSpreadsheets.map((item) => item.title)).toEqual(['Workbook_v03.xlsx']);
  });

  it('builds an authoritative live-model binding for agent runs', () => {
    const reconciled = reconcileWorkroomSources([spreadsheetSession()], []);
    const binding = workroomSpreadsheetSourceBinding(reconciled.spreadsheetModels);

    expect(binding.modelIds).toEqual(['model-1']);
    expect(binding.promptContext).toContain('"sourcePath":"/tmp/project/Workbook.xlsx"');
    expect(binding.promptContext).toContain('"modelId":"model-1"');
    expect(binding.promptContext).toContain('inspect with a query request');
    expect(binding.promptContext).toContain('last saved file on disk');
    // No import-time sheet names: the agent reads the live ones with inspect.
    expect(binding.promptContext).not.toContain('"sheets"');
    expect(binding.promptContext).not.toContain('Revenue');
  });

  it('makes conversation-linked artifacts available without injecting unrelated live models', () => {
    const unrelated = spreadsheetSession({
      id: 'unrelated',
      title: 'Price expectations',
      sourcePath: '/tmp/project/Price Implied Expectations.xlsx',
      importModel: {
        ...spreadsheetSession().importModel!,
        spreadsheet: {
          modelId: 'model-unrelated',
          sheets: [{ name: 'Expectations', rows: [] }],
        },
      },
    });
    const binding = workroomSpreadsheetSourceBinding(
      reconcileWorkroomSources([unrelated], []).spreadsheetModels,
      {
        prompt: 'Can you make this something I can open in Workbench?',
        conversationArtifacts: [
          artifactVersion('/tmp/project/Banana_Business_Plan.xlsx', 'model-banana'),
        ],
      }
    );

    expect(binding.modelIds).toEqual(['model-banana']);
    expect(binding.promptContext).toContain('Banana_Business_Plan.xlsx');
    expect(binding.promptContext).not.toContain('Price Implied Expectations.xlsx');
  });

  it('resolves a conversation workbook to its current live Workbench version', () => {
    const current = spreadsheetSession({
      id: 'banana-live',
      title: 'Banana business plan',
      sourcePath: '/tmp/project/Banana_Business_Plan_v02.xlsx',
      updatedAt: '2026-07-20T12:00:00Z',
      importModel: {
        ...spreadsheetSession().importModel!,
        spreadsheet: {
          modelId: 'model-banana-live',
          sheets: [{ name: 'Week 1', rows: [] }],
        },
      },
    });
    const binding = workroomSpreadsheetSourceBinding(
      reconcileWorkroomSources([current], []).spreadsheetModels,
      {
        prompt: 'Refer to the banana business plan sheet you made',
        conversationArtifacts: [
          artifactVersion('/tmp/project/Banana_Business_Plan.xlsx', 'model-banana-original'),
        ],
      }
    );

    expect(binding.modelIds).toEqual(['model-banana-live']);
    expect(binding.promptContext).toContain('Banana_Business_Plan_v02.xlsx');
    expect(binding.promptContext).not.toContain('model-banana-original');
  });

  it('gives an explicitly named workbook priority over implicit conversation context', () => {
    const live = spreadsheetSession();
    const binding = workroomSpreadsheetSourceBinding(
      reconcileWorkroomSources([live], []).spreadsheetModels,
      {
        prompt: 'Inspect Workbook.xlsx formulas',
        conversationArtifacts: [artifactVersion('/tmp/project/Older.xlsx', 'model-older')],
      }
    );

    expect(binding.modelIds).toEqual(['model-1']);
  });

  it('gives attached files and explicitly named files equal priority', () => {
    const attached = spreadsheetSession({
      id: 'attached',
      sourcePath: '/tmp/project/Attached.xlsx',
      importModel: {
        ...spreadsheetSession().importModel!,
        spreadsheet: { modelId: 'model-attached', sheets: [] },
      },
    });
    const named = spreadsheetSession({
      id: 'named',
      sourcePath: '/tmp/project/Named.xlsx',
      importModel: {
        ...spreadsheetSession().importModel!,
        spreadsheet: { modelId: 'model-named', sheets: [] },
      },
    });
    const binding = workroomSpreadsheetSourceBinding(
      reconcileWorkroomSources([attached, named], []).spreadsheetModels,
      {
        prompt: 'Compare Named.xlsx with the attached workbook',
        attachedPaths: ['/tmp/project/Attached.xlsx'],
      }
    );

    expect(binding.modelIds).toEqual(['model-attached', 'model-named']);
  });

  it('does not mistake a generic sheet name for an explicit file reference', () => {
    const binding = workroomSpreadsheetSourceBinding(
      reconcileWorkroomSources([spreadsheetSession()], []).spreadsheetModels,
      {
        prompt: 'Refactor how the Revenue component loads data',
        conversationArtifacts: [],
      }
    );

    expect(binding).toEqual({ modelIds: [], promptContext: null });
  });

  it('leaves semantic relevance among conversation artifacts to the model', () => {
    const binding = workroomSpreadsheetSourceBinding([], {
      prompt: 'Please continue with that analysis',
      conversationArtifacts: [
        artifactVersion('/tmp/project/Banana.xlsx', 'model-banana'),
        artifactVersion('/tmp/project/Forecast.xlsx', 'model-forecast'),
      ],
    });

    expect(binding.modelIds).toEqual(['model-banana', 'model-forecast']);
    expect(binding.promptContext).toContain('entry order does not imply priority');
  });

  it('injects no unrelated model for an ordinary project request', () => {
    const models = reconcileWorkroomSources(
      [
        spreadsheetSession(),
        spreadsheetSession({
          id: 'session-2',
          sourcePath: '/tmp/project/Other.xlsx',
          importModel: {
            ...spreadsheetSession().importModel!,
            spreadsheet: { modelId: 'model-2', sheets: [{ name: 'Data', rows: [] }] },
          },
        }),
      ],
      []
    ).spreadsheetModels;
    const binding = workroomSpreadsheetSourceBinding(models, {
      prompt: 'Refactor the settings component',
      conversationArtifacts: [],
    });

    expect(binding).toEqual({ modelIds: [], promptContext: null });
  });
});
