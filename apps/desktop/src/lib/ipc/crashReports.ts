/** Local crash reports (`src-tauri/src/crash_report.rs`). Reports stay on the
 *  device; the user attaches one to a GitHub issue themselves. */

export type CrashReportKind = 'panic' | 'uncleanExit' | 'frontend';

export interface CrashReportSummary {
  /** File name inside the reports folder, e.g. `20261017T143005.123Z-panic.txt`. */
  name: string;
  kind: CrashReportKind;
  modifiedAtMs: number;
  bytes: number;
}

export interface CrashReportListing {
  /** Newest first. */
  reports: CrashReportSummary[];
  /** The report explaining why the previous session quit unexpectedly;
   *  null after a clean exit. */
  lastSessionReport: string | null;
  /** The reports folder, home shown as `~`. */
  directory: string;
}

export interface CrashReportRequest {
  name: string;
}

export interface CrashReportRevealRequest {
  /** The report to select; null opens the folder. */
  name: string | null;
}

/** Mirrors `crash_report::FrontendErrorSource`. */
export type FrontendErrorSource = 'render' | 'error' | 'unhandledRejection';

/** Mirrors `crash_report::FrontendCrashReport`. */
export interface FrontendCrashReportRequest {
  source: FrontendErrorSource;
  message: string;
  stack: string | null;
  componentStack: string | null;
}
