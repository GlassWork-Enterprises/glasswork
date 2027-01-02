import { useEffect, useState } from 'react';
import { ArtifactDisplay } from '@/components/artifacts/ArtifactDisplay';
import type { OutputTab } from '@/stores/outputTabsStore';
import { api } from '@/lib/tauri';
import type { WorkroomTextFile } from '@/lib/ipc/core';

export function TextFilePreview({ tab }: { tab: Extract<OutputTab, { kind: 'text_file' }> }) {
  const [file, setFile] = useState<WorkroomTextFile>();
  const [error, setError] = useState<string>();
  useEffect(() => {
    let current = true;
    api.workroomReadTextFile(tab.path, tab.projectId ?? null, tab.sessionId).then(
      (result) => { if (current) setFile(result); },
      (cause) => { if (current) setError(String(cause)); },
    );
    return () => { current = false; };
  }, [tab.path, tab.projectId, tab.sessionId]);
  if (error) return <p role="alert">Could not open {tab.title}. {error}</p>;
  if (!file) return <p role="status">Loading document…</p>;
  return <ArtifactDisplay className="border-0 bg-transparent" content={{
    kind: 'document', title: tab.title, target: file.path, body: file.content,
  }} />;
}
