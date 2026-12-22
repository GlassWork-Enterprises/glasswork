'use client';

import type { ReactNode } from 'react';
import { useEffect, useMemo, useState } from 'react';

interface AdminMetric {
  label: string;
  value: number;
}

interface AdminEventMetric {
  name: string;
  events: number;
  users: number;
}

interface AdminCohortMetric {
  cohort: string;
  segment: string;
  users: number;
  retainedWeek1: number;
  retainedWeek4: number;
  week1Rate: number;
  week4Rate: number;
}

interface GlassRouterMetrics {
  proCustomers: number;
  activeSubscriptions: number;
  lowBalanceCustomers: number;
  insufficientCreditCustomers: number;
  requestCount: number;
  successfulRequestCount: number;
  failedRequestCount: number;
  insufficientCreditCount: number;
  creditDebitedCents: number;
  providerCostCents: number;
  platformFeeCents: number;
  purchasedCents: number;
  grantedCents: number;
  usedCents: number;
  refundedCents: number;
  expiredCents: number;
}

interface GlassRouterCustomer {
  customerId: string;
  subscriptionStatus?: string | null;
  creditStatus?: string | null;
  planName?: string | null;
  currentBalanceCents?: number | null;
  lowBalance?: boolean | null;
  insufficientCredits?: boolean | null;
  totalPurchasedCents?: number | null;
  totalGrantedCents?: number | null;
  totalUsedCents?: number | null;
  totalRefundedCents?: number | null;
  totalExpiredCents?: number | null;
  updatedAt?: string | null;
}

interface GlassRouterDailyUsage {
  date: string;
  customerId: string;
  requestCount: number;
  successfulRequestCount: number;
  failedRequestCount: number;
  insufficientCreditCount: number;
  creditDebitedCents?: number | null;
  providerCostCents?: number | null;
  platformFeeCents?: number | null;
  totalTokens: number;
}

interface GlassRouterCreditEvent {
  id: string;
  customerId: string;
  eventType: string;
  amountCents?: number | null;
  balanceAfterCents?: number | null;
  relatedModelRequestId?: string | null;
  createdAt?: string | null;
}

interface GlassRouterModelRequest {
  id: string;
  customerId: string;
  clientRequestId?: string | null;
  glassRouterRequestId?: string | null;
  task?: string | null;
  status?: string | null;
  errorType?: string | null;
  resolvedModel?: string | null;
  provider?: string | null;
  routePolicy?: string | null;
  totalTokens: number;
  creditDebitedCents?: number | null;
  providerCostCents?: number | null;
  createdAt?: string | null;
}

interface GlassRouterSummary {
  status: 'connected' | 'not_configured' | 'error' | string;
  error?: string;
  syncedAt?: string;
  window: {
    from: string;
    to: string;
    updatedSince: string;
  };
  metrics: GlassRouterMetrics;
  customers: GlassRouterCustomer[];
  dailyUsage: GlassRouterDailyUsage[];
  creditEvents: GlassRouterCreditEvent[];
  modelRequests: GlassRouterModelRequest[];
  taskBreakdown: AdminMetric[];
  modelBreakdown: AdminMetric[];
  providerBreakdown: AdminMetric[];
  routeBreakdown: AdminMetric[];
}

interface AdminAnalyticsSummary {
  generatedAt: string;
  windowDays: number;
  totals: {
    users: number;
    activeUsers7d: number;
    activeUsers30d: number;
    activeUsersWindow: number;
    downloads: number;
    downloadsWindow: number;
    alphaRequests: number;
  };
  segments: AdminMetric[];
  surfaces: AdminEventMetric[];
  taskCategories: AdminEventMetric[];
  events: AdminEventMetric[];
  downloadsByPlatform: AdminMetric[];
  retentionCohorts: AdminCohortMetric[];
  glassRouter: GlassRouterSummary;
}

const TOKEN_KEY = 'glasswork:admin-token';

export function AdminDashboard() {
  const [token, setToken] = useState('');
  const [windowDays, setWindowDays] = useState(90);
  const [summary, setSummary] = useState<AdminAnalyticsSummary | null>(null);
  const [error, setError] = useState<string | null>(null);
  const [loading, setLoading] = useState(false);

  useEffect(() => {
    setToken(localStorage.getItem(TOKEN_KEY) || '');
  }, []);

  const maxSegmentValue = useMemo(
    () => Math.max(1, ...((summary?.segments ?? []).map((item) => item.value))),
    [summary?.segments]
  );

  async function load() {
    if (!token.trim()) {
      setError('Enter the admin token.');
      return;
    }
    setLoading(true);
    setError(null);
    localStorage.setItem(TOKEN_KEY, token.trim());
    try {
      const response = await fetch(`/api/admin/analytics?windowDays=${windowDays}`, {
        headers: { authorization: `Bearer ${token.trim()}` },
        cache: 'no-store',
      });
      const body = await response.json().catch(() => null);
      const message = body?.error?.message || body?.error || 'Could not load admin analytics.';
      if (!response.ok) throw new Error(String(message));
      setSummary(body as AdminAnalyticsSummary);
    } catch (e) {
      setError(e instanceof Error ? e.message : String(e));
    } finally {
      setLoading(false);
    }
  }

  return (
    <main className="min-h-screen bg-background text-foreground">
      <div className="mx-auto max-w-7xl px-5 py-6 sm:px-6">
        <header className="flex flex-col gap-4 border-b border-border pb-5 lg:flex-row lg:items-end lg:justify-between">
          <div>
            <p className="text-xs font-medium uppercase tracking-[0.18em] text-accent">GlassWork Admin</p>
            <h1 className="mt-2 text-3xl font-semibold">Customer analytics</h1>
            <p className="mt-2 max-w-3xl text-sm leading-6 text-foreground-secondary">
              GlassWork account-service signals plus GlassWork Pro wallet, usage, and metering data.
            </p>
          </div>
          <div className="flex flex-col gap-2 sm:flex-row">
            <input
              type="password"
              value={token}
              onChange={(event) => setToken(event.target.value)}
              placeholder="Admin token"
              className="h-10 rounded-md border border-border bg-background-secondary px-3 text-sm outline-none focus:border-accent"
            />
            <select
              value={windowDays}
              onChange={(event) => setWindowDays(Number(event.target.value))}
              className="h-10 rounded-md border border-border bg-background-secondary px-3 text-sm outline-none focus:border-accent"
            >
              <option value={30}>30 days</option>
              <option value={90}>90 days</option>
              <option value={180}>180 days</option>
              <option value={365}>365 days</option>
            </select>
            <button
              type="button"
              onClick={load}
              disabled={loading}
              className="h-10 rounded-md bg-accent px-4 text-sm font-semibold text-accent-foreground disabled:opacity-60"
            >
              {loading ? 'Loading' : 'Refresh'}
            </button>
          </div>
        </header>

        {error && (
          <div className="mt-4 rounded-md border border-red-500/30 bg-red-950/30 px-4 py-3 text-sm text-red-200">
            {error}
          </div>
        )}

        {summary ? (
          <div className="space-y-5 py-5">
            <section className="grid gap-3 md:grid-cols-4">
              <Stat label="Users" value={summary.totals.users} />
              <Stat label="Active 30d" value={summary.totals.activeUsers30d} />
              <Stat label={`Active ${summary.windowDays}d`} value={summary.totals.activeUsersWindow} />
              <Stat label="Downloads" value={summary.totals.downloads} />
            </section>

            <section className="grid gap-5 lg:grid-cols-[0.9fr_1.1fr]">
              <Panel title="Segments">
                <div className="space-y-3">
                  {summary.segments.map((segment) => (
                    <Bar key={segment.label} label={labelize(segment.label)} value={segment.value} max={maxSegmentValue} />
                  ))}
                </div>
              </Panel>
              <Panel title="Retention Cohorts">
                <CohortTable cohorts={summary.retentionCohorts} />
              </Panel>
            </section>

            <section className="grid gap-5 lg:grid-cols-3">
              <MetricTable title="Surfaces" rows={summary.surfaces} />
              <MetricTable title="Task Categories" rows={summary.taskCategories} />
              <MetricTable title="Events" rows={summary.events} />
            </section>

            <section className="grid gap-5 lg:grid-cols-[0.8fr_1.2fr]">
              <Panel title="Downloads By Platform">
                <SimpleTable rows={summary.downloadsByPlatform} />
              </Panel>
              <Panel title="GlassRouter Status">
                <GlassRouterStatus glassRouter={summary.glassRouter} />
              </Panel>
            </section>

            <GlassRouterSection glassRouter={summary.glassRouter} />

            <p className="text-xs text-foreground-muted">
              Last generated {new Date(summary.generatedAt).toLocaleString()}.
            </p>
          </div>
        ) : (
          <div className="py-20 text-sm text-foreground-secondary">
            Enter the admin token and refresh to load the dashboard.
          </div>
        )}
      </div>
    </main>
  );
}

function GlassRouterStatus({ glassRouter }: { glassRouter: GlassRouterSummary }) {
  if (glassRouter.status === 'connected') {
    return (
      <div className="space-y-2 text-sm text-foreground-secondary">
        <p>Connected. Showing tenant feed data from {glassRouter.window.from} through {glassRouter.window.to}.</p>
        {glassRouter.syncedAt && (
          <p className="text-xs text-foreground-muted">Synced {new Date(glassRouter.syncedAt).toLocaleString()}.</p>
        )}
      </div>
    );
  }
  if (glassRouter.status === 'error') {
    return (
      <div className="rounded-md border border-red-500/30 bg-red-950/30 px-3 py-2 text-sm text-red-200">
        {glassRouter.error || 'GlassRouter analytics could not be loaded.'}
      </div>
    );
  }
  return (
    <p className="text-sm leading-6 text-foreground-secondary">
      GlassRouter tenant analytics are not configured on the account-service yet.
    </p>
  );
}

function GlassRouterSection({ glassRouter }: { glassRouter: GlassRouterSummary }) {
  if (glassRouter.status !== 'connected') return null;
  return (
    <section className="space-y-5">
      <div className="grid gap-3 md:grid-cols-4">
        <Stat label="Pro Customers" value={glassRouter.metrics.proCustomers} />
        <Stat label="Active Pro" value={glassRouter.metrics.activeSubscriptions} />
        <Stat label="Pro Requests" value={glassRouter.metrics.requestCount} />
        <MoneyStat label="Credits Used" cents={glassRouter.metrics.creditDebitedCents} />
      </div>

      <section className="grid gap-5 lg:grid-cols-4">
        <MetricSimple title="Tasks" rows={glassRouter.taskBreakdown} />
        <MetricSimple title="Models" rows={glassRouter.modelBreakdown} />
        <MetricSimple title="Providers" rows={glassRouter.providerBreakdown} />
        <MetricSimple title="Routes" rows={glassRouter.routeBreakdown} />
      </section>

      <Panel title="Pro Customer Wallets">
        <CustomerTable rows={glassRouter.customers} />
      </Panel>

      <Panel title="Daily Pro Usage">
        <DailyUsageTable rows={glassRouter.dailyUsage} />
      </Panel>

      <section className="grid gap-5 lg:grid-cols-2">
        <Panel title="Credit Ledger">
          <CreditEventTable rows={glassRouter.creditEvents} />
        </Panel>
        <Panel title="Model Metering">
          <ModelRequestTable rows={glassRouter.modelRequests} />
        </Panel>
      </section>
    </section>
  );
}

function Stat({ label, value }: { label: string; value: number }) {
  return (
    <div className="rounded-lg border border-border bg-background-secondary p-4">
      <div className="text-xs uppercase tracking-[0.14em] text-foreground-muted">{label}</div>
      <div className="mt-2 text-3xl font-semibold tabular-nums">{formatNumber(value)}</div>
    </div>
  );
}

function MoneyStat({ label, cents }: { label: string; cents: number }) {
  return (
    <div className="rounded-lg border border-border bg-background-secondary p-4">
      <div className="text-xs uppercase tracking-[0.14em] text-foreground-muted">{label}</div>
      <div className="mt-2 text-3xl font-semibold tabular-nums">{formatCents(cents)}</div>
    </div>
  );
}

function Panel({ title, children }: { title: string; children: ReactNode }) {
  return (
    <section className="rounded-lg border border-border bg-background-secondary p-4">
      <h2 className="text-sm font-semibold">{title}</h2>
      <div className="mt-4">{children}</div>
    </section>
  );
}

function MetricSimple({ title, rows }: { title: string; rows: AdminMetric[] }) {
  return (
    <Panel title={title}>
      <SimpleTable rows={rows} />
    </Panel>
  );
}

function MetricTable({ title, rows }: { title: string; rows: AdminEventMetric[] }) {
  return (
    <Panel title={title}>
      <table className="w-full text-left text-sm">
        <thead className="text-xs uppercase tracking-[0.12em] text-foreground-muted">
          <tr>
            <th className="pb-2 font-medium">Name</th>
            <th className="pb-2 text-right font-medium">Events</th>
            <th className="pb-2 text-right font-medium">Users</th>
          </tr>
        </thead>
        <tbody className="divide-y divide-border">
          {rows.map((row) => (
            <tr key={row.name}>
              <td className="py-2 text-foreground-secondary">{labelize(row.name)}</td>
              <td className="py-2 text-right tabular-nums">{formatNumber(row.events)}</td>
              <td className="py-2 text-right tabular-nums">{formatNumber(row.users)}</td>
            </tr>
          ))}
        </tbody>
      </table>
    </Panel>
  );
}

function CustomerTable({ rows }: { rows: GlassRouterCustomer[] }) {
  if (rows.length === 0) return <EmptyRows />;
  return (
    <div className="overflow-x-auto">
      <table className="w-full min-w-[900px] text-left text-sm">
        <thead className="text-xs uppercase tracking-[0.12em] text-foreground-muted">
          <tr>
            <th className="pb-2 font-medium">Customer</th>
            <th className="pb-2 font-medium">Status</th>
            <th className="pb-2 font-medium">Credits</th>
            <th className="pb-2 text-right font-medium">Balance</th>
            <th className="pb-2 text-right font-medium">Purchased</th>
            <th className="pb-2 text-right font-medium">Used</th>
            <th className="pb-2 text-right font-medium">Refunded</th>
            <th className="pb-2 font-medium">Updated</th>
          </tr>
        </thead>
        <tbody className="divide-y divide-border">
          {rows.slice(0, 25).map((row) => (
            <tr key={row.customerId}>
              <td className="py-2 font-mono text-xs">{shortId(row.customerId)}</td>
              <td className="py-2 text-foreground-secondary">{labelize(row.subscriptionStatus || 'unknown')}</td>
              <td className="py-2 text-foreground-secondary">
                {row.insufficientCredits ? 'Insufficient' : row.lowBalance ? 'Low' : labelize(row.creditStatus || 'ok')}
              </td>
              <td className="py-2 text-right tabular-nums">{formatCents(row.currentBalanceCents)}</td>
              <td className="py-2 text-right tabular-nums">{formatCents(row.totalPurchasedCents)}</td>
              <td className="py-2 text-right tabular-nums">{formatCents(row.totalUsedCents)}</td>
              <td className="py-2 text-right tabular-nums">{formatCents(row.totalRefundedCents)}</td>
              <td className="py-2 text-xs text-foreground-muted">{formatDate(row.updatedAt)}</td>
            </tr>
          ))}
        </tbody>
      </table>
    </div>
  );
}

function DailyUsageTable({ rows }: { rows: GlassRouterDailyUsage[] }) {
  if (rows.length === 0) return <EmptyRows />;
  return (
    <div className="overflow-x-auto">
      <table className="w-full min-w-[840px] text-left text-sm">
        <thead className="text-xs uppercase tracking-[0.12em] text-foreground-muted">
          <tr>
            <th className="pb-2 font-medium">Date</th>
            <th className="pb-2 font-medium">Customer</th>
            <th className="pb-2 text-right font-medium">Requests</th>
            <th className="pb-2 text-right font-medium">Failed</th>
            <th className="pb-2 text-right font-medium">No Credits</th>
            <th className="pb-2 text-right font-medium">Tokens</th>
            <th className="pb-2 text-right font-medium">Debited</th>
            <th className="pb-2 text-right font-medium">Provider Cost</th>
            <th className="pb-2 text-right font-medium">Fee</th>
          </tr>
        </thead>
        <tbody className="divide-y divide-border">
          {rows.slice(0, 30).map((row) => (
            <tr key={`${row.date}-${row.customerId}`}>
              <td className="py-2">{row.date}</td>
              <td className="py-2 font-mono text-xs">{shortId(row.customerId)}</td>
              <td className="py-2 text-right tabular-nums">{formatNumber(row.requestCount)}</td>
              <td className="py-2 text-right tabular-nums">{formatNumber(row.failedRequestCount)}</td>
              <td className="py-2 text-right tabular-nums">{formatNumber(row.insufficientCreditCount)}</td>
              <td className="py-2 text-right tabular-nums">{formatNumber(row.totalTokens)}</td>
              <td className="py-2 text-right tabular-nums">{formatCents(row.creditDebitedCents)}</td>
              <td className="py-2 text-right tabular-nums">{formatCents(row.providerCostCents)}</td>
              <td className="py-2 text-right tabular-nums">{formatCents(row.platformFeeCents)}</td>
            </tr>
          ))}
        </tbody>
      </table>
    </div>
  );
}

function CreditEventTable({ rows }: { rows: GlassRouterCreditEvent[] }) {
  if (rows.length === 0) return <EmptyRows />;
  return (
    <table className="w-full text-left text-sm">
      <thead className="text-xs uppercase tracking-[0.12em] text-foreground-muted">
        <tr>
          <th className="pb-2 font-medium">Type</th>
          <th className="pb-2 font-medium">Customer</th>
          <th className="pb-2 text-right font-medium">Amount</th>
          <th className="pb-2 text-right font-medium">Balance</th>
          <th className="pb-2 font-medium">Date</th>
        </tr>
      </thead>
      <tbody className="divide-y divide-border">
        {rows.slice(0, 20).map((row) => (
          <tr key={row.id}>
            <td className="py-2 text-foreground-secondary">{labelize(row.eventType)}</td>
            <td className="py-2 font-mono text-xs">{shortId(row.customerId)}</td>
            <td className="py-2 text-right tabular-nums">{formatCents(row.amountCents)}</td>
            <td className="py-2 text-right tabular-nums">{formatCents(row.balanceAfterCents)}</td>
            <td className="py-2 text-xs text-foreground-muted">{formatDate(row.createdAt)}</td>
          </tr>
        ))}
      </tbody>
    </table>
  );
}

function ModelRequestTable({ rows }: { rows: GlassRouterModelRequest[] }) {
  if (rows.length === 0) return <EmptyRows />;
  return (
    <div className="overflow-x-auto">
      <table className="w-full min-w-[780px] text-left text-sm">
        <thead className="text-xs uppercase tracking-[0.12em] text-foreground-muted">
          <tr>
            <th className="pb-2 font-medium">Request</th>
            <th className="pb-2 font-medium">Task</th>
            <th className="pb-2 font-medium">Model</th>
            <th className="pb-2 font-medium">Provider</th>
            <th className="pb-2 font-medium">Route</th>
            <th className="pb-2 text-right font-medium">Tokens</th>
            <th className="pb-2 text-right font-medium">Debited</th>
            <th className="pb-2 font-medium">Date</th>
          </tr>
        </thead>
        <tbody className="divide-y divide-border">
          {rows.slice(0, 20).map((row) => (
            <tr key={row.id}>
              <td className="py-2 font-mono text-xs">{shortId(row.clientRequestId || row.id)}</td>
              <td className="py-2 text-foreground-secondary">{labelize(row.task || 'unknown')}</td>
              <td className="py-2 text-foreground-secondary">{row.resolvedModel || '-'}</td>
              <td className="py-2 text-foreground-secondary">{row.provider || '-'}</td>
              <td className="py-2 text-foreground-secondary">{row.routePolicy || '-'}</td>
              <td className="py-2 text-right tabular-nums">{formatNumber(row.totalTokens)}</td>
              <td className="py-2 text-right tabular-nums">{formatCents(row.creditDebitedCents)}</td>
              <td className="py-2 text-xs text-foreground-muted">{formatDate(row.createdAt)}</td>
            </tr>
          ))}
        </tbody>
      </table>
    </div>
  );
}

function CohortTable({ cohorts }: { cohorts: AdminCohortMetric[] }) {
  return (
    <table className="w-full text-left text-sm">
      <thead className="text-xs uppercase tracking-[0.12em] text-foreground-muted">
        <tr>
          <th className="pb-2 font-medium">Cohort</th>
          <th className="pb-2 font-medium">Segment</th>
          <th className="pb-2 text-right font-medium">Users</th>
          <th className="pb-2 text-right font-medium">W1</th>
          <th className="pb-2 text-right font-medium">W4</th>
        </tr>
      </thead>
      <tbody className="divide-y divide-border">
        {cohorts.map((row) => (
          <tr key={`${row.cohort}-${row.segment}`}>
            <td className="py-2">{row.cohort}</td>
            <td className="py-2 text-foreground-secondary">{labelize(row.segment)}</td>
            <td className="py-2 text-right tabular-nums">{formatNumber(row.users)}</td>
            <td className="py-2 text-right tabular-nums">{formatPercent(row.week1Rate)}</td>
            <td className="py-2 text-right tabular-nums">{formatPercent(row.week4Rate)}</td>
          </tr>
        ))}
      </tbody>
    </table>
  );
}

function SimpleTable({ rows }: { rows: AdminMetric[] }) {
  if (rows.length === 0) return <EmptyRows />;
  return (
    <table className="w-full text-left text-sm">
      <tbody className="divide-y divide-border">
        {rows.map((row) => (
          <tr key={row.label}>
            <td className="py-2 text-foreground-secondary">{labelize(row.label)}</td>
            <td className="py-2 text-right tabular-nums">{formatNumber(row.value)}</td>
          </tr>
        ))}
      </tbody>
    </table>
  );
}

function EmptyRows() {
  return <p className="text-sm text-foreground-muted">No rows for this window.</p>;
}

function Bar({ label, value, max }: { label: string; value: number; max: number }) {
  return (
    <div>
      <div className="mb-1 flex items-center justify-between text-sm">
        <span className="text-foreground-secondary">{label}</span>
        <span className="tabular-nums">{formatNumber(value)}</span>
      </div>
      <div className="h-2 overflow-hidden rounded-full bg-background">
        <div className="h-full rounded-full bg-accent" style={{ width: `${Math.max(4, (value / max) * 100)}%` }} />
      </div>
    </div>
  );
}

function labelize(value: string): string {
  return value.replace(/_/g, ' ').replace(/\b\w/g, (char) => char.toUpperCase());
}

function formatNumber(value: number): string {
  return new Intl.NumberFormat('en-US').format(value);
}

function formatCents(value?: number | null): string {
  return new Intl.NumberFormat('en-US', {
    style: 'currency',
    currency: 'USD',
  }).format((value ?? 0) / 100);
}

function formatPercent(value: number): string {
  return `${Math.round(value * 100)}%`;
}

function formatDate(value?: string | null): string {
  return value ? new Date(value).toLocaleDateString() : '-';
}

function shortId(value: string): string {
  return value.length > 12 ? `${value.slice(0, 8)}...${value.slice(-4)}` : value;
}
