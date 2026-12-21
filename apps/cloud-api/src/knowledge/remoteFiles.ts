import { execFile } from 'node:child_process';
import { mkdtemp, readdir, rm, writeFile } from 'node:fs/promises';
import { tmpdir } from 'node:os';
import { join } from 'node:path';
import { promisify } from 'node:util';
import mammoth from 'mammoth';
import type { ConnectorProvider } from './connectors.js';

const execFileAsync = promisify(execFile);

export interface RemoteFile {
  id: string;
  title: string;
  mimeType: string;
  size?: number | null;
  modifiedAt?: string | null;
  locator: string;
}

interface RemoteImportRequest {
  id: string;
  title?: string;
  mimeType?: string;
}

export interface RemoteImportResult {
  title: string;
  locator: string;
  mimeType: string;
  content: string;
  extractionStatus: 'imported';
  extractionMessage: string;
}

export async function listRemoteFiles(provider: ConnectorProvider, accessToken: string): Promise<RemoteFile[]> {
  if (provider === 'google_drive') {
    const body = await fetchJson<{
      files?: Array<{ id?: string; name?: string; mimeType?: string; size?: string; modifiedTime?: string; webViewLink?: string }>;
    }>(
      'https://www.googleapis.com/drive/v3/files?pageSize=30&q=trashed%3Dfalse&fields=files(id%2Cname%2CmimeType%2Csize%2CmodifiedTime%2CwebViewLink)',
      accessToken
    );
    return (body.files ?? []).filter(hasIdAndName).map((file) => ({
      id: file.id,
      title: file.name,
      mimeType: file.mimeType ?? 'application/octet-stream',
      size: file.size ? Number(file.size) : null,
      modifiedAt: file.modifiedTime ?? null,
      locator: file.webViewLink ?? `google-drive:${file.id}`,
    })).filter(isRemoteImportable);
  }

  if (provider === 'dropbox') {
    const body = await fetchJson<{
      entries?: Array<{ id?: string; name?: string; path_lower?: string; size?: number; server_modified?: string; ['.tag']?: string }>;
    }>('https://api.dropboxapi.com/2/files/list_folder', accessToken, 'POST', { path: '', recursive: false, limit: 30 });
    return (body.entries ?? [])
      .filter((entry) => entry['.tag'] === 'file' && entry.id && entry.name)
      .map((file) => ({
        id: file.id as string,
        title: file.name as string,
        mimeType: mimeTypeFromName(file.name ?? ''),
        size: file.size ?? null,
        modifiedAt: file.server_modified ?? null,
        locator: file.path_lower ?? `dropbox:${file.id}`,
      }))
      .filter(isRemoteImportable);
  }

  if (provider === 'box') {
    const body = await fetchJson<{
      entries?: Array<{ id?: string; type?: string; name?: string; size?: number; modified_at?: string }>;
    }>('https://api.box.com/2.0/folders/0/items?limit=30&fields=id,type,name,size,modified_at', accessToken);
    return (body.entries ?? [])
      .filter((entry) => entry.type === 'file' && entry.id && entry.name)
      .map((file) => ({
        id: file.id as string,
        title: file.name as string,
        mimeType: mimeTypeFromName(file.name ?? ''),
        size: file.size ?? null,
        modifiedAt: file.modified_at ?? null,
        locator: `box:${file.id}`,
      }))
      .filter(isRemoteImportable);
  }

  const body = await fetchJson<{
    value?: Array<{ id?: string; name?: string; file?: { mimeType?: string }; size?: number; lastModifiedDateTime?: string; webUrl?: string }>;
  }>('https://graph.microsoft.com/v1.0/me/drive/root/children?$top=30&select=id,name,file,size,lastModifiedDateTime,webUrl', accessToken);
  return (body.value ?? [])
    .filter((entry) => entry.id && entry.name && entry.file)
    .map((file) => ({
      id: file.id as string,
      title: file.name as string,
      mimeType: file.file?.mimeType ?? mimeTypeFromName(file.name ?? ''),
      size: file.size ?? null,
      modifiedAt: file.lastModifiedDateTime ?? null,
      locator: file.webUrl ?? `sharepoint:${file.id}`,
    }))
    .filter(isRemoteImportable);
}

export async function importRemoteFile(
  provider: ConnectorProvider,
  accessToken: string,
  request: RemoteImportRequest
): Promise<RemoteImportResult> {
  if (provider === 'google_drive') {
    const mimeType = request.mimeType ?? 'application/octet-stream';
    const isGoogleDoc = mimeType.startsWith('application/vnd.google-apps.');
    const url = isGoogleDoc
      ? `https://www.googleapis.com/drive/v3/files/${encodeURIComponent(request.id)}/export?mimeType=${encodeURIComponent(googleExportMimeType(mimeType))}`
      : `https://www.googleapis.com/drive/v3/files/${encodeURIComponent(request.id)}?alt=media`;
    const content = isGoogleDoc
      ? await fetchText(url, accessToken)
      : await fetchAndExtract(url, accessToken, mimeType, request.title ?? request.id);
    return {
      title: request.title ?? request.id,
      locator: `google-drive:${request.id}`,
      mimeType,
      content,
      extractionStatus: 'imported',
      extractionMessage: extractionMessageFor(mimeType),
    };
  }

  if (provider === 'dropbox') {
    const response = await fetch('https://content.dropboxapi.com/2/files/download', {
      method: 'POST',
      headers: {
        authorization: `Bearer ${accessToken}`,
        'dropbox-api-arg': JSON.stringify({ path: request.id }),
      },
    });
    const mimeType = request.mimeType ?? mimeTypeFromName(request.title ?? '');
    const content = await extractFromResponse(response, mimeType, request.title ?? request.id);
    return {
      title: request.title ?? request.id,
      locator: `dropbox:${request.id}`,
      mimeType,
      content,
      extractionStatus: 'imported',
      extractionMessage: extractionMessageFor(mimeType),
    };
  }

  if (provider === 'box') {
    const mimeType = request.mimeType ?? mimeTypeFromName(request.title ?? '');
    const content = await fetchAndExtract(
      `https://api.box.com/2.0/files/${encodeURIComponent(request.id)}/content`,
      accessToken,
      mimeType,
      request.title ?? request.id
    );
    return {
      title: request.title ?? request.id,
      locator: `box:${request.id}`,
      mimeType,
      content,
      extractionStatus: 'imported',
      extractionMessage: extractionMessageFor(mimeType),
    };
  }

  const mimeType = request.mimeType ?? mimeTypeFromName(request.title ?? '');
  const content = await fetchAndExtract(
    `https://graph.microsoft.com/v1.0/me/drive/items/${encodeURIComponent(request.id)}/content`,
    accessToken,
    mimeType,
    request.title ?? request.id
  );
  return {
    title: request.title ?? request.id,
    locator: `sharepoint:${request.id}`,
    mimeType,
    content,
    extractionStatus: 'imported',
    extractionMessage: extractionMessageFor(mimeType),
  };
}

function hasIdAndName(file: { id?: string; name?: string }): file is { id: string; name: string; mimeType?: string; size?: string; modifiedTime?: string; webViewLink?: string } {
  return Boolean(file.id && file.name);
}

async function fetchJson<T>(
  url: string,
  accessToken: string,
  method: 'GET' | 'POST' = 'GET',
  body?: unknown
): Promise<T> {
  const response = await fetch(url, {
    method,
    headers: {
      authorization: `Bearer ${accessToken}`,
      ...(body ? { 'content-type': 'application/json' } : {}),
    },
    body: body ? JSON.stringify(body) : undefined,
  });
  if (!response.ok) {
    const text = await response.text().catch(() => '');
    throw new Error(`Connector request failed: ${response.status} ${text.slice(0, 160)}`);
  }
  return (await response.json()) as T;
}

async function fetchText(url: string, accessToken: string): Promise<string> {
  const response = await fetch(url, { headers: { authorization: `Bearer ${accessToken}` } });
  return textFromResponse(response);
}

async function fetchAndExtract(url: string, accessToken: string, mimeType: string, title: string): Promise<string> {
  const response = await fetch(url, { headers: { authorization: `Bearer ${accessToken}` } });
  return extractFromResponse(response, mimeType, title);
}

async function extractFromResponse(response: Response, mimeType: string, title: string): Promise<string> {
  if (!response.ok) {
    const text = await response.text().catch(() => '');
    throw new Error(`Remote file request failed: ${response.status} ${text.slice(0, 160)}`);
  }

  const bytes = Buffer.from(await response.arrayBuffer());
  return extractRemoteDocument(bytes, mimeType, title);
}

async function textFromResponse(response: Response): Promise<string> {
  const text = await response.text().catch(() => '');
  if (!response.ok) {
    throw new Error(`Remote file request failed: ${response.status} ${text.slice(0, 160)}`);
  }
  const compact = text.trim();
  if (!compact) {
    throw new Error('Remote file downloaded, but no text was found.');
  }
  if (compact.includes('\u0000')) {
    throw new Error('Remote file appears to be binary. Import a text-like file or export it first.');
  }
  return compact;
}

async function extractRemoteDocument(bytes: Buffer, mimeType: string, title: string): Promise<string> {
  if (isDocx(mimeType, title)) {
    const result = await mammoth.extractRawText({ buffer: bytes });
    const text = result.value.trim();
    if (!text) {
      throw new Error('DOCX imported, but no text was found.');
    }
    return text;
  }

  if (isPdf(mimeType, title)) {
    return extractPdfText(bytes);
  }

  if (isTextLike(mimeType, title)) {
    const text = bytes.toString('utf8').trim();
    if (!text) {
      throw new Error('Remote file downloaded, but no text was found.');
    }
    if (text.includes('\u0000')) {
      throw new Error('Remote file appears to be binary. Import a PDF, DOCX, or text-like file.');
    }
    return text;
  }

  throw new Error('Unsupported connected-file type. Import a PDF, DOCX, Google Doc, or text-like file.');
}

async function extractPdfText(bytes: Buffer): Promise<string> {
  const root = await mkdtemp(join(tmpdir(), 'glasswork-cloud-pdf-'));
  const pdfPath = join(root, 'source.pdf');
  try {
    await writeFile(pdfPath, bytes);
    if (await commandExists('pdftotext')) {
      const { stdout } = await execFileAsync('pdftotext', ['-layout', pdfPath, '-'], { maxBuffer: 20 * 1024 * 1024 });
      const text = stdout.trim();
      if (text) return text;
    }

    if (!(await commandExists('pdftoppm')) || !(await commandExists('tesseract'))) {
      throw new Error('PDF contains no extractable text. OCR needs pdftoppm and tesseract in the cloud runtime.');
    }

    return extractPdfOcr(pdfPath, root);
  } finally {
    await rm(root, { recursive: true, force: true }).catch(() => {});
  }
}

async function extractPdfOcr(pdfPath: string, root: string): Promise<string> {
  const prefix = join(root, 'page');
  const rasterArgs = ['-png', '-f', '1'];
  const maxPages = ocrMaxPages();
  if (maxPages) rasterArgs.push('-l', String(maxPages));
  rasterArgs.push(pdfPath, prefix);

  await execFileAsync('pdftoppm', rasterArgs, { maxBuffer: 20 * 1024 * 1024 });
  const files = (await readdir(root))
    .filter((name) => name.endsWith('.png'))
    .sort(comparePageImageNames);
  const textParts: string[] = [];
  for (const file of files) {
    const { stdout } = await execFileAsync('tesseract', [join(root, file), 'stdout', '-l', ocrLanguage()], {
      maxBuffer: 20 * 1024 * 1024,
    });
    if (stdout.trim()) textParts.push(stdout.trim());
  }
  const text = textParts.join('\n\n').trim();
  if (!text) {
    throw new Error('OCR ran, but no text was found in the PDF pages.');
  }
  return text;
}

function ocrMaxPages(): number | null {
  const value = Number(process.env.KNOWLEDGE_OCR_MAX_PAGES ?? 0);
  return Number.isFinite(value) && value > 0 ? Math.floor(value) : null;
}

function ocrLanguage(): string {
  return process.env.KNOWLEDGE_OCR_LANG?.trim() || 'eng';
}

function comparePageImageNames(left: string, right: string): number {
  return pageNumberFromImageName(left) - pageNumberFromImageName(right);
}

function pageNumberFromImageName(name: string): number {
  const match = name.match(/(\d+)(?=\.png$)/);
  return match ? Number(match[1]) : Number.MAX_SAFE_INTEGER;
}

async function commandExists(command: string): Promise<boolean> {
  try {
    await execFileAsync(command, ['--version']);
    return true;
  } catch {
    return false;
  }
}

function isDocx(mimeType: string, title: string): boolean {
  return mimeType === 'application/vnd.openxmlformats-officedocument.wordprocessingml.document'
    || title.toLowerCase().endsWith('.docx');
}

function isPdf(mimeType: string, title: string): boolean {
  return mimeType === 'application/pdf' || title.toLowerCase().endsWith('.pdf');
}

function isTextLike(mimeType: string, title: string): boolean {
  return mimeType.startsWith('text/')
    || mimeType === 'application/json'
    || /\.(md|txt|csv|tsv|json|html|htm|xml|yaml|yml|log)$/i.test(title);
}

function extractionMessageFor(mimeType: string): string {
  if (mimeType === 'application/pdf') return 'Imported with PDF text extraction or OCR.';
  if (mimeType === 'application/vnd.openxmlformats-officedocument.wordprocessingml.document') return 'Imported with DOCX text extraction.';
  if (mimeType.startsWith('application/vnd.google-apps.')) return 'Imported with Google export.';
  return 'Imported as text.';
}

function googleExportMimeType(mimeType: string): string {
  if (mimeType === 'application/vnd.google-apps.spreadsheet') return 'text/csv';
  return 'text/plain';
}

function mimeTypeFromName(name: string): string {
  const lower = name.toLowerCase();
  if (lower.endsWith('.md')) return 'text/markdown';
  if (lower.endsWith('.txt')) return 'text/plain';
  if (lower.endsWith('.csv')) return 'text/csv';
  if (lower.endsWith('.html') || lower.endsWith('.htm')) return 'text/html';
  if (lower.endsWith('.json')) return 'application/json';
  if (lower.endsWith('.pdf')) return 'application/pdf';
  if (lower.endsWith('.docx')) return 'application/vnd.openxmlformats-officedocument.wordprocessingml.document';
  return 'application/octet-stream';
}

function isRemoteImportable(file: RemoteFile): boolean {
  return file.mimeType.startsWith('text/')
    || file.mimeType === 'application/json'
    || file.mimeType === 'application/pdf'
    || file.mimeType === 'application/vnd.openxmlformats-officedocument.wordprocessingml.document'
    || file.mimeType.startsWith('application/vnd.google-apps.');
}
