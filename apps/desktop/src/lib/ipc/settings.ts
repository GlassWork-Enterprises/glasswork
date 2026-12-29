import type { AgentSettings } from './agent';

// Settings types
export type PermissionMode = 'default' | 'auto' | 'accept_edits' | 'plan' | 'dont_ask' | 'bypass';

export type BashRuleDecision = 'allowed' | 'denied' | 'needs_approval' | 'fall_through';

export interface BashRule {
  pattern: string;
  decision: BashRuleDecision;
  description?: string;
}

export type AccountMode = 'local' | 'cloud';

export type TerminalDefaultDirectoryMode = 'project' | 'home';

export interface AppSettings {
  theme: 'dark' | 'light' | 'system';
  defaultProvider?: {
    providerType: string;
    model: string;
    baseUrl?: string;
  };
  terminal: {
    fontFamily: string;
    fontSize: number;
    cursorBlink: boolean;
    scrollback: number;
    defaultDirectoryMode: TerminalDefaultDirectoryMode;
  };
  editor: {
    tabSize: number;
    insertSpaces: boolean;
    wordWrap: boolean;
  };
  comms: {
    autoStartDaemon: boolean;
    daemonPort: number;
  };
  updates: {
    autoCheck: boolean;
    downloadInBackground: boolean;
    notifyOnAvailable: boolean;
  };
  agent: AgentSettings;
  groundedResearch?: {
    defaultProvider?: {
      providerType: string;
      model: string;
      baseUrl?: string;
    };
    autoImportPromptUrls: boolean;
  };
  chat?: {
    defaultProvider?: {
      providerType: string;
      model: string;
      baseUrl?: string;
    };
  };
  gr?: {
    /** Cloud semantic embeddings for ingested sources. Default off, which keeps indexing on-device. */
    cloudEmbeddings: boolean;
    /** Explicit retrieval embedder selection. Older settings may omit this. */
    embeddingModel?: string | null;
  };
  /** Account sign-in state. Stored values stay `local`/`cloud` for compatibility. */
  accountMode?: AccountMode;
  /** Override for the GlassWork account-service API base URL. Defaults to production. */
  cloudApiBase?: string;
  /** Extension enablement overrides. Manifest defaults apply when a key is absent. */
  extensions?: ExtensionToggles;
  /** Closing the window hides it while work goes on (macOS 14.6+). Absent means on. */
  keepWorkingWhenClosed?: boolean;
}

export type ExtensionToggles = Record<string, boolean | undefined> & {
  /** Hidden Workroom surface flag kept for older settings payloads. */
  surfaceLocalCoding?: boolean;
  /** Core Workroom surface. */
  surfaceWorkroom?: boolean;
  /** Top-level Workbench interactive artifacts surface. */
  surfaceWorkbench?: boolean;
  /** Legacy GoalSeek enablement flag retained for older settings payloads. */
  goalSeek?: boolean;
  /** Optional Grounded Research semantic search package. */
  groundedResearchBooster?: boolean;
  /** Grounded Research Web Clipper: browser capture extension. */
  groundedResearchWebClipper?: boolean;
  /** Review: optional plan and run review hooks. */
  review?: boolean;
  /** Context Mode: ledger-backed compaction and context boundaries. */
  contextMode?: boolean;
  /** Memory Context: local persistent context prompt hook. */
  memoryContext?: boolean;
  /** Dark Mode: optional foundational dark-first visual system and surface chrome. */
  darkMode?: boolean;
  /** Legacy alias for Dark Mode, saved before the glasswork-design rename. */
  glassworkDesign?: boolean;
  /** Midnight Glass Design: current default macOS-inspired translucent theme. */
  midnightGlassDesign?: boolean;
  /** Connected provider catalog for device-stored keys. */
  byokProviders?: boolean;
  /** Messaging daemon infrastructure toggle; no standalone Comms UI surface. */
  comms?: boolean;
  /** Office Artifact Guardrails: always-on artifact versioning and verification rules. */
  officeArtifactGuardrails?: boolean;
  /** Office Documents: bundled Word-style document work skill. */
  officeDocuments?: boolean;
  /** Office Spreadsheets: bundled Excel/table work skill. */
  officeSpreadsheets?: boolean;
  /** Office Presentations: bundled PowerPoint-style deck work skill. */
  officePresentations?: boolean;
  /** PDF Workbench: bundled PDF extraction, conversion, and QA skill. */
  pdfWorkbench?: boolean;
  /** GlassTDWork: test-driven coding and spreadsheet work policy. */
  glassTDWork?: boolean;
  /** Spreadsheet Mode: default Workroom center-pane spreadsheet workspace. */
  glassworkSpreadsheetMode?: boolean;
  /** Word Mode: default Workroom center-pane Word/PDF workspace. */
  glassworkWordMode?: boolean;
  /** Slides Mode: default Workroom center-pane presentation workspace. */
  glassworkSlidesMode?: boolean;
  /** GlassWork Sheets Engine: advanced first-party spreadsheet sidecar target. */
  glassworkSheetsEngine?: boolean;
  /** GlassWork DOCX Engine: advanced first-party Word document sidecar target. */
  glassworkDocxEngine?: boolean;
  /** GlassWork Slides Engine: advanced first-party presentation sidecar target. */
  glassworkSlidesEngine?: boolean;
  /** GlassWork PDF Engine: advanced first-party PDF sidecar target. */
  glassworkPdfEngine?: boolean;
  /** GlassWork Google Workspace Engine: native Docs/Sheets/Slides connector-backed target. */
  glassworkGoogleWorkspaceEngine?: boolean;
};
