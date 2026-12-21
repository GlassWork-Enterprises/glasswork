import { describe, expect, it, vi } from 'vitest';
import { importLocalSourceSelections, type LocalFileImportControl } from './grSourceImport';

describe('importLocalSourceSelections', () => {
  it('indexes folders into the GR book for research imports', async () => {
    const startLocalSourceJob = vi.fn(async () => undefined);
    const startFolderIndexJob = vi.fn(async () => undefined);
    const onAddProjectFolder = vi.fn(async () => undefined);

    await importLocalSourceSelections(
      [{ path: '/research', isDirectory: true }],
      {
        folderDestination: 'research',
        startLocalSourceJob,
        startFolderIndexJob,
        onAddProjectFolder,
      },
    );

    expect(startFolderIndexJob).toHaveBeenCalledWith('/research');
    expect(onAddProjectFolder).not.toHaveBeenCalled();
  });

  it('keeps ordinary Workroom folders as ambient project directories', async () => {
    const startFolderIndexJob = vi.fn(async () => undefined);
    const onAddProjectFolder = vi.fn(async () => undefined);

    await importLocalSourceSelections(
      [{ path: '/workspace/shared', isDirectory: true }],
      {
        folderDestination: 'project',
        startLocalSourceJob: vi.fn(async () => undefined),
        startFolderIndexJob,
        onAddProjectFolder,
      },
    );

    expect(onAddProjectFolder).toHaveBeenCalledWith('/workspace/shared');
    expect(startFolderIndexJob).not.toHaveBeenCalled();
  });

  it('queues Word files selected inside a folder as local research sources', async () => {
    const startLocalSourceJob = vi.fn(async () => undefined);

    await importLocalSourceSelections(
      [{ path: '/research/GlassWork overview.docx', isDirectory: false }],
      {
        folderDestination: 'research',
        startLocalSourceJob,
        startFolderIndexJob: vi.fn(async () => undefined),
      },
    );

    expect(startLocalSourceJob).toHaveBeenCalledWith('/research/GlassWork overview.docx');
  });
});

it('routing helper does not guarantee cancellation of already-aborted local job requests',async()=>{const c=new AbortController();c.abort();const job=vi.fn(async()=>undefined);await importLocalSourceSelections([{path:'/synthetic/source.txt',isDirectory:false}],{folderDestination:'research',startLocalSourceJob:job,startFolderIndexJob:vi.fn(),fileImportControl:{signal:c.signal,onProgress:vi.fn()}});expect(job).toHaveBeenCalledWith('/synthetic/source.txt');});
it('routing helper forwards signal to callback but cannot stop a callback ignoring it',async()=>{const c=new AbortController();c.abort();let syntheticAdded=0;const add=vi.fn(async(_paths: string[], _control?: LocalFileImportControl)=>{syntheticAdded++});await importLocalSourceSelections([{path:'/synthetic/source.xlsx',isDirectory:false}],{folderDestination:'research',startLocalSourceJob:vi.fn(),startFolderIndexJob:vi.fn(),onImportFiles:add,fileImportControl:{signal:c.signal,onProgress:vi.fn()}});expect(syntheticAdded).toBe(1);expect(add.mock.calls[0]?.[1]?.signal.aborted).toBe(true);});
