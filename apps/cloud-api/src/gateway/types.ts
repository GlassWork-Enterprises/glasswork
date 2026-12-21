export interface ChatGatewayResult {
  status: number;
  body: unknown;
  headers?: Record<string, string>;
  usage?: {
    prompt_tokens?: number;
    completion_tokens?: number;
    total_tokens?: number;
  };
  model?: string;
}

export interface ChatGatewayStreamResult {
  status: number;
  body: ReadableStream<Uint8Array>;
  headers?: Record<string, string>;
  model?: string;
}

/**
 * Who a gateway call is billed to. Passed explicitly by the caller rather than
 * smuggled through the request body, so the compiler enforces that every model
 * call names its customer and no route can forget to strip client-supplied ids.
 */
export interface GatewayIdentity {
  /** Stable per-customer id (the GlassWork user id) whose wallet is charged. */
  customerId: string;
  /** Normalized task (chat, code, research, background, …); defaults to chat. */
  task?: string;
  /** Idempotency/audit id for this specific request. */
  requestId: string;
}

export interface ChatGateway {
  completeChat(payload: unknown, identity: GatewayIdentity): Promise<ChatGatewayResult>;
  streamChat?(payload: unknown, identity: GatewayIdentity): Promise<ChatGatewayStreamResult>;
  listModels?(): Promise<unknown>;
  listCatalog?(): Promise<unknown>;
}
