import {
  GLASSROUTER_TENANT,
  glassRouterServiceKey,
  glassRouterV1BaseUrl,
} from './glassrouterTenant.js';
import type {
  AdminMetric,
  GlassRouterAnalyticsCustomer,
  GlassRouterAnalyticsSummary,
  GlassRouterCreditEvent,
  GlassRouterDailyUsage,
  GlassRouterModelRequest,
} from './db/client.js';

const PAGE_LIMIT = 500;
const MAX_PAGES = 50;
const MAX_RETRIES = 3;

export async function fetchGlassRouterAdminAnalytics(windowDays = 90): Promise<GlassRouterAnalyticsSummary> {
  const days = Math.max(1, Math.min(365, Math.round(windowDays)));
  const range = analyticsWindow(days);
  const window = {
    from: range.from,
    to: range.to,
    updatedSince: range.updatedSince,
  };
  if (!hasGlassRouterServiceKey()) {
    return emptyGlassRouterAnalyticsSummary('not_configured', window);
  }

  try {
    const [customersRaw, dailyUsageRaw, creditEventsRaw, modelRequestsRaw] = await Promise.all([
      glassRouterGet('/tenant/analytics/customers', {
        updated_since: window.updatedSince,
      }),
      glassRouterGet('/tenant/analytics/daily-usage', {
        from: window.from,
        to: window.to,
      }),
      glassRouterPaged('/tenant/analytics/credit-events', {
        from: window.updatedSince,
        to: range.toIso,
      }, 'creditEvents'),
      glassRouterPaged('/tenant/analytics/model-requests', {
        from: window.updatedSince,
        to: range.toIso,
      }, 'modelRequests'),
    ]);

    const customers = rowsFrom(customersRaw, 'customers').map(normalizeCustomer);
    const dailyUsage = rowsFrom(dailyUsageRaw, 'dailyUsage').map(normalizeDailyUsage);
    const creditEvents = creditEventsRaw.map(normalizeCreditEvent);
    const modelRequests = modelRequestsRaw.map(normalizeModelRequest);

    return {
      status: 'connected',
      syncedAt: new Date().toISOString(),
      window,
      metrics: buildMetrics(customers, dailyUsage, creditEvents),
      customers,
      dailyUsage,
      creditEvents,
      modelRequests,
      taskBreakdown: countsToMetrics(mergeCountMaps(dailyUsage.map((row) => row.taskCounts))),
      modelBreakdown: countsToMetrics(mergeCountMaps(dailyUsage.map((row) => row.resolvedModelCounts))),
      providerBreakdown: countsToMetrics(mergeCountMaps(dailyUsage.map((row) => row.providerCounts))),
      routeBreakdown: countsToMetrics(mergeCountMaps(dailyUsage.map((row) => row.routePolicyCounts))),
    };
  } catch (error) {
    return {
      ...emptyGlassRouterAnalyticsSummary('error', window),
      error: error instanceof Error ? error.message : String(error),
    };
  }
}

export function emptyGlassRouterAnalyticsSummary(
  status: GlassRouterAnalyticsSummary['status'],
  window: GlassRouterAnalyticsSummary['window']
): GlassRouterAnalyticsSummary {
  return {
    status,
    window,
    metrics: {
      proCustomers: 0,
      activeSubscriptions: 0,
      lowBalanceCustomers: 0,
      insufficientCreditCustomers: 0,
      requestCount: 0,
      successfulRequestCount: 0,
      failedRequestCount: 0,
      insufficientCreditCount: 0,
      creditDebitedCents: 0,
      providerCostCents: 0,
      platformFeeCents: 0,
      purchasedCents: 0,
      grantedCents: 0,
      usedCents: 0,
      refundedCents: 0,
      expiredCents: 0,
    },
    customers: [],
    dailyUsage: [],
    creditEvents: [],
    modelRequests: [],
    taskBreakdown: [],
    modelBreakdown: [],
    providerBreakdown: [],
    routeBreakdown: [],
  };
}

function hasGlassRouterServiceKey(): boolean {
  return Boolean(process.env.GLASSROUTER_TENANT_SERVICE_KEY);
}

function analyticsWindow(days: number): GlassRouterAnalyticsSummary['window'] & { toIso: string } {
  const to = new Date();
  const from = new Date(to);
  from.setUTCDate(from.getUTCDate() - days + 1);
  return {
    from: from.toISOString().slice(0, 10),
    to: to.toISOString().slice(0, 10),
    toIso: to.toISOString(),
    updatedSince: from.toISOString(),
  };
}

async function glassRouterGet(path: string, params: Record<string, string>): Promise<unknown> {
  const url = glassRouterUrl(path, params);
  const response = await fetchWithRetry(url);
  const text = await response.text();
  const parsed = parseJson(text);
  if (!response.ok) {
    throw new Error(errorMessage(parsed, `GlassRouter analytics request failed: ${response.status}`));
  }
  return parsed;
}

async function glassRouterPaged(
  path: string,
  params: Record<string, string>,
  preferredKey: string
): Promise<unknown[]> {
  const rows: unknown[] = [];
  let cursor: string | undefined;
  for (let page = 0; page < MAX_PAGES; page += 1) {
    const body = await glassRouterGet(path, {
      ...params,
      limit: String(PAGE_LIMIT),
      ...(cursor ? { cursor } : {}),
    });
    rows.push(...rowsFrom(body, preferredKey));
    const pageInfo = asRecord(body);
    const hasMore = pageInfo?.hasMore === true || pageInfo?.has_more === true;
    const nextCursor = textField(pageInfo?.nextCursor) ?? textField(pageInfo?.next_cursor);
    if (!hasMore || !nextCursor) return rows;
    cursor = nextCursor;
  }
  throw new Error(`GlassRouter analytics pagination exceeded ${MAX_PAGES} pages for ${path}.`);
}

function glassRouterUrl(path: string, params: Record<string, string>): URL {
  const url = new URL(`${glassRouterV1BaseUrl()}${path}`);
  url.searchParams.set('tenant_id', GLASSROUTER_TENANT);
  for (const [key, value] of Object.entries(params)) {
    url.searchParams.set(key, value);
  }
  return url;
}

async function fetchWithRetry(url: URL): Promise<Response> {
  for (let attempt = 0; attempt <= MAX_RETRIES; attempt += 1) {
    const response = await fetch(url, {
      headers: {
        Authorization: `Bearer ${glassRouterServiceKey()}`,
        Accept: 'application/json',
      },
    });
    if (!shouldRetry(response) || attempt === MAX_RETRIES) return response;
    await sleep(retryDelayMs(response, attempt));
  }
  throw new Error('GlassRouter analytics retry loop ended unexpectedly.');
}

function shouldRetry(response: Response): boolean {
  return response.status === 429 || (response.status >= 500 && response.status <= 599);
}

function retryDelayMs(response: Response, attempt: number): number {
  const retryAfter = response.headers.get('retry-after');
  if (retryAfter) {
    const seconds = Number(retryAfter);
    if (Number.isFinite(seconds) && seconds >= 0) return Math.min(seconds * 1000, 15_000);
  }
  const rateLimitReset = Number(response.headers.get('x-ratelimit-reset'));
  if (Number.isFinite(rateLimitReset) && rateLimitReset > 0) {
    const resetMs = rateLimitReset * 1000 - Date.now();
    if (resetMs > 0) return Math.min(resetMs, 15_000);
  }
  return Math.min(500 * 2 ** attempt + Math.floor(Math.random() * 250), 5_000);
}

function sleep(ms: number): Promise<void> {
  return new Promise((resolve) => setTimeout(resolve, ms));
}

function rowsFrom(body: unknown, preferredKey: string): unknown[] {
  if (Array.isArray(body)) return body;
  const value = asRecord(body);
  if (!value) return [];
  const preferred = value[preferredKey];
  if (Array.isArray(preferred)) return preferred;
  if (Array.isArray(value.items)) return value.items;
  if (Array.isArray(value.data)) return value.data;
  return [];
}

function normalizeCustomer(input: unknown): GlassRouterAnalyticsCustomer {
  const row = asRecord(input) ?? {};
  return {
    customerId: textField(row.customerId) ?? textField(row.customer_id) ?? 'unknown',
    subscriptionStatus: textField(row.subscriptionStatus) ?? textField(row.subscription_status),
    proActivatedAt: textField(row.proActivatedAt) ?? textField(row.pro_activated_at),
    proCancelledAt: textField(row.proCancelledAt) ?? textField(row.pro_cancelled_at),
    planId: textField(row.planId) ?? textField(row.plan_id),
    planName: textField(row.planName) ?? textField(row.plan_name),
    subscriptionPriceCents: numberField(row.subscriptionPriceCents ?? row.subscription_price_cents),
    platformFeeBps: numberField(row.platformFeeBps ?? row.platform_fee_bps),
    currentBalanceCents: numberField(row.currentBalanceCents ?? row.current_balance_cents),
    currentBalanceMicroUsd: numberField(row.currentBalanceMicroUsd ?? row.current_balance_micro_usd),
    currency: textField(row.currency),
    creditStatus: textField(row.creditStatus) ?? textField(row.credit_status),
    lowBalance: boolField(row.lowBalance ?? row.low_balance),
    insufficientCredits: boolField(row.insufficientCredits ?? row.insufficient_credits),
    totalPurchasedCents: numberField(row.totalPurchasedCents ?? row.total_purchased_cents),
    totalGrantedCents: numberField(row.totalGrantedCents ?? row.total_granted_cents),
    totalUsedCents: numberField(row.totalUsedCents ?? row.total_used_cents),
    totalExpiredCents: numberField(row.totalExpiredCents ?? row.total_expired_cents),
    totalRefundedCents: numberField(row.totalRefundedCents ?? row.total_refunded_cents),
    firstPurchaseAt: textField(row.firstPurchaseAt) ?? textField(row.first_purchase_at),
    lastPurchaseAt: textField(row.lastPurchaseAt) ?? textField(row.last_purchase_at),
    firstModelRequestAt: textField(row.firstModelRequestAt) ?? textField(row.first_model_request_at),
    lastModelRequestAt: textField(row.lastModelRequestAt) ?? textField(row.last_model_request_at),
    updatedAt: textField(row.updatedAt) ?? textField(row.updated_at),
  };
}

function normalizeDailyUsage(input: unknown): GlassRouterDailyUsage {
  const row = asRecord(input) ?? {};
  return {
    date: textField(row.date) ?? '',
    customerId: textField(row.customerId) ?? textField(row.customer_id) ?? 'unknown',
    subscriptionStatus: textField(row.subscriptionStatus) ?? textField(row.subscription_status),
    planId: textField(row.planId) ?? textField(row.plan_id),
    requestCount: numberField(row.requestCount ?? row.request_count) ?? 0,
    successfulRequestCount: numberField(row.successfulRequestCount ?? row.successful_request_count) ?? 0,
    failedRequestCount: numberField(row.failedRequestCount ?? row.failed_request_count) ?? 0,
    insufficientCreditCount: numberField(row.insufficientCreditCount ?? row.insufficient_credit_count) ?? 0,
    taskCounts: countMap(row.taskCounts ?? row.task_counts),
    inputTokens: numberField(row.inputTokens ?? row.input_tokens) ?? 0,
    outputTokens: numberField(row.outputTokens ?? row.output_tokens) ?? 0,
    totalTokens: numberField(row.totalTokens ?? row.total_tokens) ?? 0,
    creditDebitedCents: numberField(row.creditDebitedCents ?? row.credit_debited_cents),
    creditDebitedMicroUsd: numberField(row.creditDebitedMicroUsd ?? row.credit_debited_micro_usd),
    providerCostCents: numberField(row.providerCostCents ?? row.provider_cost_cents),
    providerCostMicroUsd: numberField(row.providerCostMicroUsd ?? row.provider_cost_micro_usd),
    platformFeeCents: numberField(row.platformFeeCents ?? row.platform_fee_cents),
    platformFeeMicroUsd: numberField(row.platformFeeMicroUsd ?? row.platform_fee_micro_usd),
    resolvedModelCounts: countMap(row.resolvedModelCounts ?? row.resolved_model_counts),
    providerCounts: countMap(row.providerCounts ?? row.provider_counts),
    routePolicyCounts: countMap(row.routePolicyCounts ?? row.route_policy_counts),
  };
}

function normalizeCreditEvent(input: unknown): GlassRouterCreditEvent {
  const row = asRecord(input) ?? {};
  return {
    id: textField(row.id) ?? '',
    customerId: textField(row.customerId) ?? textField(row.customer_id) ?? 'unknown',
    eventType: textField(row.eventType) ?? textField(row.event_type) ?? 'unknown',
    amountCents: numberField(row.amountCents ?? row.amount_cents),
    amountMicroUsd: numberField(row.amountMicroUsd ?? row.amount_micro_usd),
    currency: textField(row.currency),
    balanceAfterCents: numberField(row.balanceAfterCents ?? row.balance_after_cents),
    relatedCheckoutSessionId:
      textField(row.relatedCheckoutSessionId) ?? textField(row.related_checkout_session_id),
    relatedModelRequestId:
      textField(row.relatedModelRequestId) ?? textField(row.related_model_request_id),
    createdAt: textField(row.createdAt) ?? textField(row.created_at),
  };
}

function normalizeModelRequest(input: unknown): GlassRouterModelRequest {
  const row = asRecord(input) ?? {};
  return {
    id: textField(row.id) ?? '',
    customerId: textField(row.customerId) ?? textField(row.customer_id) ?? 'unknown',
    clientRequestId: textField(row.clientRequestId) ?? textField(row.client_request_id),
    glassRouterRequestId: textField(row.glassRouterRequestId) ?? textField(row.glass_router_request_id),
    task: textField(row.task),
    status: textField(row.status),
    errorType: textField(row.errorType) ?? textField(row.error_type),
    resolvedModel: textField(row.resolvedModel) ?? textField(row.resolved_model),
    provider: textField(row.provider),
    routePolicy: textField(row.routePolicy) ?? textField(row.route_policy),
    inputTokens: numberField(row.inputTokens ?? row.input_tokens) ?? 0,
    outputTokens: numberField(row.outputTokens ?? row.output_tokens) ?? 0,
    totalTokens: numberField(row.totalTokens ?? row.total_tokens) ?? 0,
    creditDebitedCents: numberField(row.creditDebitedCents ?? row.credit_debited_cents),
    creditDebitedMicroUsd: numberField(row.creditDebitedMicroUsd ?? row.credit_debited_micro_usd),
    providerCostCents: numberField(row.providerCostCents ?? row.provider_cost_cents),
    providerCostMicroUsd: numberField(row.providerCostMicroUsd ?? row.provider_cost_micro_usd),
    createdAt: textField(row.createdAt) ?? textField(row.created_at),
  };
}

function buildMetrics(
  customers: GlassRouterAnalyticsCustomer[],
  dailyUsage: GlassRouterDailyUsage[],
  creditEvents: GlassRouterCreditEvent[]
): GlassRouterAnalyticsSummary['metrics'] {
  return {
    proCustomers: customers.length,
    activeSubscriptions: customers.filter((customer) => customer.subscriptionStatus === 'active').length,
    lowBalanceCustomers: customers.filter((customer) => customer.lowBalance === true).length,
    insufficientCreditCustomers: customers.filter((customer) => customer.insufficientCredits === true).length,
    requestCount: sum(dailyUsage, (row) => row.requestCount),
    successfulRequestCount: sum(dailyUsage, (row) => row.successfulRequestCount),
    failedRequestCount: sum(dailyUsage, (row) => row.failedRequestCount),
    insufficientCreditCount: sum(dailyUsage, (row) => row.insufficientCreditCount),
    creditDebitedCents: sumOptional(dailyUsage, (row) => row.creditDebitedCents),
    providerCostCents: sumOptional(dailyUsage, (row) => row.providerCostCents),
    platformFeeCents: sumOptional(dailyUsage, (row) => row.platformFeeCents),
    purchasedCents: sumOptional(customers, (row) => row.totalPurchasedCents) || sumCreditEvents(creditEvents, 'purchase'),
    grantedCents: sumOptional(customers, (row) => row.totalGrantedCents) || sumCreditEvents(creditEvents, 'grant'),
    usedCents: sumOptional(customers, (row) => row.totalUsedCents) || Math.abs(sumCreditEvents(creditEvents, 'debit')),
    refundedCents: sumOptional(customers, (row) => row.totalRefundedCents) || Math.abs(sumCreditEvents(creditEvents, 'refund')),
    expiredCents: sumOptional(customers, (row) => row.totalExpiredCents) || Math.abs(sumCreditEvents(creditEvents, 'expiry')),
  };
}

function sum<T>(rows: T[], pick: (row: T) => number): number {
  return rows.reduce((total, row) => total + pick(row), 0);
}

function sumOptional<T>(rows: T[], pick: (row: T) => number | null | undefined): number {
  return rows.reduce((total, row) => total + (pick(row) ?? 0), 0);
}

function sumCreditEvents(rows: GlassRouterCreditEvent[], eventType: string): number {
  return rows
    .filter((row) => row.eventType === eventType)
    .reduce((total, row) => total + (row.amountCents ?? 0), 0);
}

function mergeCountMaps(maps: Array<Record<string, number>>): Record<string, number> {
  const merged: Record<string, number> = {};
  for (const map of maps) {
    for (const [key, value] of Object.entries(map)) {
      merged[key] = (merged[key] ?? 0) + value;
    }
  }
  return merged;
}

function countsToMetrics(counts: Record<string, number>): AdminMetric[] {
  return Object.entries(counts)
    .map(([label, value]) => ({ label, value }))
    .sort((a, b) => b.value - a.value)
    .slice(0, 20);
}

function countMap(value: unknown): Record<string, number> {
  const record = asRecord(value);
  if (!record) return {};
  const output: Record<string, number> = {};
  for (const [key, raw] of Object.entries(record)) {
    const count = numberField(raw);
    if (count !== undefined) output[key] = count;
  }
  return output;
}

function parseJson(text: string): unknown {
  if (!text) return null;
  try {
    return JSON.parse(text);
  } catch {
    return { raw: text };
  }
}

function errorMessage(value: unknown, fallback: string): string {
  const record = asRecord(value);
  const nested = asRecord(record?.error);
  return textField(nested?.message) ?? textField(record?.message) ?? textField(record?.raw) ?? fallback;
}

function asRecord(value: unknown): Record<string, unknown> | null {
  return value && typeof value === 'object' && !Array.isArray(value) ? value as Record<string, unknown> : null;
}

function textField(value: unknown): string | undefined {
  return typeof value === 'string' && value.length > 0 ? value : undefined;
}

function numberField(value: unknown): number | undefined {
  return typeof value === 'number' && Number.isFinite(value) ? value : undefined;
}

function boolField(value: unknown): boolean | undefined {
  return typeof value === 'boolean' ? value : undefined;
}
