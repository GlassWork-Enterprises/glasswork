interface OpenAIEmbeddingResponse {
  model?: string;
  data?: Array<{
    index?: number;
    embedding?: number[];
  }>;
  error?: {
    message?: string;
  };
}

interface OpenAIResponsePayload {
  output_text?: string;
  error?: {
    message?: string;
  };
  [key: string]: unknown;
}

export interface KnowledgeReadiness {
  ok: boolean;
  authenticated: boolean;
  openAiKeyConfigured: boolean;
  embeddingStatus: 'ready' | 'failed' | 'not_configured' | 'untested';
  model: string | null;
  message: string;
}

function openAiApiKey(): string | null {
  return process.env.KNOWLEDGE_OPENAI_API_KEY ?? process.env.OPENAI_API_KEY ?? null;
}

async function openAiJson<T>(path: string, body: unknown): Promise<T> {
  const apiKey = openAiApiKey();
  if (!apiKey) {
    throw Object.assign(new Error('GlassWork account service is missing KNOWLEDGE_OPENAI_API_KEY or OPENAI_API_KEY.'), {
      status: 503,
    });
  }

  const response = await fetch(`https://api.openai.com/v1${path}`, {
    method: 'POST',
    headers: {
      authorization: `Bearer ${apiKey}`,
      'content-type': 'application/json',
    },
    body: JSON.stringify(body),
  });
  const text = await response.text().catch(() => '');
  let parsed: unknown = null;
  try {
    parsed = text ? JSON.parse(text) : null;
  } catch {
    parsed = null;
  }

  if (!response.ok) {
    const message =
      parsed && typeof parsed === 'object' && 'error' in parsed
        ? (parsed as OpenAIResponsePayload).error?.message
        : undefined;
    throw Object.assign(
      new Error(message ?? `OpenAI request failed with HTTP ${response.status}.`),
      { status: response.status }
    );
  }

  return parsed as T;
}

export async function createEmbeddings(model: string, input: string[]) {
  const response = await openAiJson<OpenAIEmbeddingResponse>('/embeddings', {
    model,
    input,
  });
  const data = response.data ?? [];
  const indexed = data
    .map((item) => ({
      index: typeof item.index === 'number' ? item.index : -1,
      embedding: Array.isArray(item.embedding)
        ? item.embedding.filter((value): value is number => typeof value === 'number')
        : [],
    }))
    .filter((item) => item.index >= 0 && item.embedding.length > 0)
    .sort((a, b) => a.index - b.index);

  if (indexed.length !== input.length) {
    throw Object.assign(new Error('OpenAI embedding response count did not match the request.'), {
      status: 502,
    });
  }

  return {
    model: response.model ?? model,
    embeddings: indexed.map((item) => item.embedding),
  };
}

export async function checkKnowledgeReadiness(checkOpenAI: boolean): Promise<KnowledgeReadiness> {
  if (!openAiApiKey()) {
    return {
      ok: false,
      authenticated: true,
      openAiKeyConfigured: false,
      embeddingStatus: 'not_configured',
      model: null,
      message: 'GlassWork account service is reachable, but KNOWLEDGE_OPENAI_API_KEY or OPENAI_API_KEY is not configured.',
    };
  }

  if (!checkOpenAI) {
    return {
      ok: true,
      authenticated: true,
      openAiKeyConfigured: true,
      embeddingStatus: 'untested',
      model: null,
      message: 'GlassWork account service is reachable and the server-side OpenAI key is configured.',
    };
  }

  try {
    const embedding = await createEmbeddings('text-embedding-3-small', ['Grounded Research readiness check']);
    return {
      ok: true,
      authenticated: true,
      openAiKeyConfigured: true,
      embeddingStatus: 'ready',
      model: embedding.model,
      message: 'GlassWork account service is ready for managed Grounded Research embeddings.',
    };
  } catch (error) {
    return {
      ok: false,
      authenticated: true,
      openAiKeyConfigured: true,
      embeddingStatus: 'failed',
      model: null,
      message: errorMessage(error),
    };
  }
}

export function errorMessage(error: unknown): string {
  return error instanceof Error ? error.message : String(error);
}

export function cloudErrorStatus(error: unknown): 400 | 401 | 403 | 404 | 422 | 429 | 500 | 502 | 503 {
  if (!error || typeof error !== 'object' || !('status' in error)) return 500;
  const status = Number((error as { status?: unknown }).status);
  if ([400, 401, 403, 404, 422, 429, 500, 502, 503].includes(status)) {
    return status as 400 | 401 | 403 | 404 | 422 | 429 | 500 | 502 | 503;
  }
  return 500;
}
