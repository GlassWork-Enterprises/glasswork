/** A program the Code agent left running (`managed_programs::ProgramView`). */
export interface ProgramView {
  id: string;
  threadId: string;
  label: string;
  running: boolean;
  /** Why it stopped, in plain words. Null while it runs. */
  reason: string | null;
  /** An address on this computer its output named: what Open opens. */
  address: string | null;
  /** A session that crashed left it running. */
  leftOver: boolean;
}

export interface ProgramRequest {
  threadId: string;
  id: string;
}

/** `app_runtime::PROGRAMS_CHANGED_EVENT`, naming the thread to read again. */
export const PROGRAMS_CHANGED_EVENT = 'programs:changed';

export interface ProgramsChangedEvent {
  threadId: string;
}
