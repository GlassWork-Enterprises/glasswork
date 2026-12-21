/* eslint-disable react-refresh/only-export-components */
import type { ReactNode, RefObject } from 'react';
import { Check, FileSearch, History, Upload, X } from 'lucide-react';
import type { StableArtifactAnchor } from '@/lib/artifactAnchors';
import type { WorkbenchSession } from '@/lib/workbench';
import { isWorkbenchImageFormat } from '@/lib/workbench';
import type { FindEarlierVersion } from '@/hooks/useEarlierVersionRecovery';
import {
  DocxReaderWorkspace,
  type DocxAppliedDocument,
  type DocxRestoredDocument,
  type DocxViewState,
} from './DocxReaderWorkspace';
import {
  PdfReaderWorkspace,
  type PdfAppliedDocument,
  type PdfHistoryStepRecord,
  type PdfOriginalDocument,
} from './PdfReaderWorkspace';
import { ImagePreviewWorkspace } from './ImagePreviewWorkspace';
import { WorkbenchMiniPanel, WorkbenchReviewAction } from './WorkbenchWorkspaceControls';

/** Document workspace router, not just the Word editor: despite the name it
 * routes a session to the image preview, the PDF reader, or the docx reader
 * based on the imported format. Kept under the historical `WordWorkspace`
 * name to avoid churning its call sites. */
export function WordWorkspace({
  session,
  onOpenSource,
  onDocumentSaved,
  onDocumentRestored,
  onPdfSaved,
  onPdfHistoryStepped,
  pdfOriginal,
  onFindEarlierVersion,
  documentRef,
  citationAnchor,
  documentActions,
  documentViewState,
}: {
  session: WorkbenchSession;
  onOpenSource: () => void;
  onDocumentSaved: (saved: DocxAppliedDocument) => Promise<void>;
  /** An undo or redo the docx reader wrote into its working version. */
  onDocumentRestored?: (restored: DocxRestoredDocument) => Promise<void>;
  /** The PDF reader's equivalent: a verified human edit the host adopts
   *  as the session's document. */
  onPdfSaved?: (saved: PdfAppliedDocument) => Promise<void>;
  /** An undo or redo the PDF reader made, for the host to record. */
  onPdfHistoryStepped?: (step: PdfHistoryStepRecord) => Promise<void>;
  /** The session's original file, which the PDF reader offers to reopen. */
  pdfOriginal?: PdfOriginalDocument | null;
  /** The session owns the version list, so the PDF and docx readers ask the
   *  host which earlier version is still on disk when their own file is gone. */
  onFindEarlierVersion: FindEarlierVersion;
  documentRef: RefObject<HTMLDivElement | null>;
  citationAnchor?: StableArtifactAnchor | null;
  documentActions?: ReactNode;
  documentViewState?: DocxViewState;
}) {
  if (isWorkbenchImageFormat(session.importModel?.format) && session.sourcePath) {
    return <ImagePreviewWorkspace path={session.sourcePath} projectId={session.projectId} documentRef={documentRef} />;
  }
  if (session.importModel?.format === 'pdf' && session.sourcePath) {
    return (
      <PdfReaderWorkspace
        // Search, selection and drafts belong to one document, never to the
        // next tab's.
        key={session.id}
        path={session.sourcePath}
        projectId={session.projectId}
        documentRef={documentRef}
        citationAnchor={citationAnchor?.kind === 'pdf' ? citationAnchor : null}
        onDocumentSaved={onPdfSaved}
        onFindEarlierVersion={onFindEarlierVersion}
        onHistoryStepped={onPdfHistoryStepped}
        original={pdfOriginal}
      />
    );
  }
  if (/^(docx|docm)$/.test(session.importModel?.format ?? '') && session.sourcePath) {
    return (
      <DocxReaderWorkspace
        key={session.id}
        viewState={documentViewState}
        documentActions={documentActions}
        path={session.sourcePath}
        projectId={session.projectId}
        documentRef={documentRef}
        citationAnchor={citationAnchor?.kind === 'docx' ? citationAnchor : null}
        onDocumentSaved={onDocumentSaved}
        onDocumentRestored={onDocumentRestored}
        onFindEarlierVersion={onFindEarlierVersion}
      />
    );
  }
  const importedParagraphs = session.importModel?.document?.paragraphs.slice(0, 3) ?? [];
  return (
    <div className="mx-auto flex max-w-5xl gap-4 p-5">
      <div
        ref={documentRef}
        className="min-h-[720px] flex-1 rounded-sm border border-border bg-background-secondary p-10 text-foreground shadow-xl"
        data-testid="workbench-word-document"
        role="document"
        aria-label="Workbench document"
      >
        {session.importModel && (
          <div className="mb-6 rounded border border-status-yellow/35 bg-status-yellow/10 p-3 text-sm text-foreground-secondary">
            Extracted {session.importModel.format.toUpperCase()} text preview only — this is not a rendered document page. Use “Open source” for the original layout while the paginated reader is completed.
          </div>
        )}
        <div className="mb-8 text-sm uppercase tracking-wide text-muted-foreground">
          {session.importModel ? `${session.importModel.format} text preview` : 'Board memo draft'}
        </div>
        <h1 className="mb-6 text-3xl font-semibold tracking-normal">
          {session.importModel ? session.title : 'Apple revenue review'}
        </h1>
        {importedParagraphs.length ? (
          importedParagraphs.map((paragraph) => (
            <p key={paragraph} className="mb-4 leading-7">{paragraph}</p>
          ))
        ) : (
          <>
            <p className="mb-4 leading-7">
              Product revenue <span className="bg-status-green/20 text-green-800 underline decoration-green-700">grew 5.8% year over year</span>
              <span className="mx-1 rounded bg-red-100 px-1 text-red-700 line-through">grew modestly</span>
              with iPhone and Services accounting for the majority of the change.
            </p>
            <p className="mb-4 leading-7">
              The agent has Track Changes enabled. Each inserted or deleted range can be accepted or rejected before export.
            </p>
          </>
        )}
        {!session.importModel && (
          <div className="mt-8 rounded border border-amber-300 bg-amber-50 p-3 text-sm text-amber-900">
            Comment: Preserve exact source language for quoted financial figures.
          </div>
        )}
      </div>
      <div className="w-72 shrink-0 space-y-3">
        {!session.importModel && (
          <>
            <WorkbenchReviewAction label="Accept change" icon={Check} />
            <WorkbenchReviewAction label="Reject change" icon={X} />
          </>
        )}
        <WorkbenchReviewAction label="Open source" icon={FileSearch} onClick={onOpenSource} />
        {session.importModel && (
          <WorkbenchMiniPanel icon={Upload} title="Imported model">
            {session.importModel.summary}
          </WorkbenchMiniPanel>
        )}
        <WorkbenchMiniPanel icon={History} title="Versions">
          {session.versions.map((version) => (
            <div key={version.id} className="mt-1 text-xs text-muted-foreground">
              {version.label}: {version.summary}
            </div>
          ))}
        </WorkbenchMiniPanel>
      </div>
    </div>
  );
}

export function wordExportBody(session: WorkbenchSession): string {
  const paragraphs = session.importModel?.document?.paragraphs;
  if (paragraphs?.length) return paragraphs.join('\n');
  return [
    'Product revenue grew 5.8% year over year with iPhone and Services accounting for the majority of the change.',
    'The agent has Track Changes enabled. Each inserted or deleted range can be accepted or rejected before export.',
  ].join('\n');
}
