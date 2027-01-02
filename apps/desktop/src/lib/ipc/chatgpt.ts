// The ChatGPT plan sign-in (commands/chatgpt.rs). No shape here holds a token.

export interface ChatGptModel {
  /** What a request names. */
  slug: string;
  displayName: string;
}

export interface ChatGptStatus {
  state: 'signed_out' | 'signing_in' | 'signed_in';
  email: string | null;
  /** Whether the person lets GlassWork use their plan. */
  planEnabled: boolean;
  /** Signed out because OpenAI ended the last sign-in. */
  ended: boolean;
  /** Still signed in, but OpenAI took back the plan use it had allowed. With
   *  `planEnabled` and this both false, the person never allowed it. */
  planStopped: boolean;
  /** The last good model list. */
  models: ChatGptModel[];
}

export interface ChatGptSignedOut {
  /** Whether OpenAI confirmed that the sign-in is revoked there. */
  confirmed: boolean;
}

export interface ChatGptModelList {
  models: ChatGptModel[];
  /** Why the list could not be renewed; `models` is then the last good one. */
  error: string | null;
}
