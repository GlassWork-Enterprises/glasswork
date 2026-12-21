import type { GrSourcePolicy } from '@/lib/ipc/research';
import { useEffect, useMemo, useState } from 'react';
import { Trash2 } from 'lucide-react';
import { Button } from '@/components/ui/button';
import { Input } from '@/components/ui/input';
import { Switch } from '@/components/ui/switch';
import { useGrStore } from '@/stores/grStore';
import { useSurfaceSessionStore } from '@/stores/surfaceSessionStore';import { api, type TrustedSource } from '@/lib/tauri';
import { showError } from '@/lib/toast';

export interface TrustedSourcesPopoverProps {
  /** Edit this project's trusted domains. Omit to edit the global
   *  defaults (seed for project policies + the no-project fallback). */
  projectId?: string;
}

export function TrustedSourcesPopover({ projectId }: TrustedSourcesPopoverProps) {
  return projectId ? (
    <ProjectTrustedDomains projectId={projectId} />
  ) : (
    <DefaultTrustedDomains />
  );
}

function ProjectTrustedDomains({ projectId }: { projectId: string }) {
  const saveSourcePolicy = useGrStore((state) => state.saveSourcePolicy);
  const projectSources = useGrStore((state) => state.snapshots[projectId]?.sources);
  const runMode = useSurfaceSessionStore((state) => state.runMode);
  const groundedResearchActive = runMode === 'grounded_research';
  const [policy, setPolicy] = useState<GrSourcePolicy | null>(null);
  const [newDomain, setNewDomain] = useState('');
  const [saving, setSaving] = useState(false);

  useEffect(() => {
    // Grounded Research defaults to trusted-only until the user saves a
    // policy; patch the synthesized policy so the toggle displays ON and
    // any save persists approved_domains.
    Promise.all([
      api.grGetSourcePolicy(projectId),
      api.grSourcePolicyIsSaved(projectId),
    ])
      .then(([loaded, saved]) => {
        setPolicy(
          groundedResearchActive && !saved
            ? { ...loaded, webAccess: 'approved_domains' }
            : loaded
        );
      })
      .catch((e) => {
        showError(e instanceof Error ? e : new Error(String(e)), 'Failed to load project trusted domains');
      });
  }, [groundedResearchActive, projectId]);

  const sourceDomains = useMemo(() => {
    const domains: string[] = [];
    for (const source of projectSources ?? []) {
      if (source.sourceType !== 'web' && !source.locator.startsWith('http')) continue;
      try {
        const hostname = new URL(source.locator).hostname.replace(/^www\./, '');
        if (hostname && !domains.includes(hostname)) domains.push(hostname);
      } catch {
        // Locator is not a parseable URL; skip it.
      }
    }
    return domains;
  }, [projectSources]);

  const save = async (patch: Partial<GrSourcePolicy>) => {
    if (!policy) return;
    setSaving(true);
    try {
      setPolicy(await saveSourcePolicy({ ...policy, ...patch }));
    } catch (e) {
      showError(e instanceof Error ? e : new Error(String(e)), 'Failed to save project trusted domains');
    } finally {
      setSaving(false);
    }
  };

  const onAdd = async () => {
    const domain = newDomain.trim();
    if (!domain || !policy) return;
    await save({ allowedDomains: Array.from(new Set([...policy.allowedDomains, domain])) });
    setNewDomain('');
  };

  const onRemove = (domain: string) => {
    if (!policy) return;
    void save({ allowedDomains: policy.allowedDomains.filter((entry) => entry !== domain) });
  };

  const trustedOnly = policy?.webAccess === 'approved_domains';

  return (
    <div className="space-y-3">
      <div className="flex items-center justify-between">
        <div>
          <div className="text-xs font-medium text-foreground">Trusted domains only</div>
          <div className="text-[11px] text-foreground-secondary">
            Restrict this project's web access to its trusted domains.
          </div>
        </div>
        <Switch
          aria-label="Trusted domains only"
          checked={trustedOnly}
          disabled={!policy || saving}
          onCheckedChange={(next) =>
            void save({ webAccess: next ? 'approved_domains' : 'any_domain' })
          }
        />
      </div>

      {trustedOnly && policy && (
        <>
          <AddDomainRow
            value={newDomain}
            onChange={setNewDomain}
            onAdd={() => void onAdd()}
            disabled={saving}
          />

          {policy.allowedDomains.length > 0 && (
            <DomainList
              title="This project"
              sources={policy.allowedDomains.map((domain) => ({ id: domain, domain }))}
              onRemove={onRemove}
            />
          )}

          {sourceDomains.length > 0 && (
            <>
              <DomainList
                title="From your sources"
                sources={sourceDomains.map((domain) => ({ id: domain, domain }))}
              />
              <div className="text-[11px] text-foreground-secondary">
                Domains from sources you added are always trusted.
              </div>
            </>
          )}

          <div className="flex items-center justify-between border-t border-border pt-2">
            <div>
              <div className="text-xs font-medium text-foreground">Include default trusted sources</div>
              <div className="text-[11px] text-foreground-secondary">
                Also allow the shared default trusted domains.
              </div>
            </div>
            <Switch
              aria-label="Include default trusted sources"
              checked={policy.includeDefaultTrusted}
              disabled={saving}
              onCheckedChange={(next) => void save({ includeDefaultTrusted: next })}
            />
          </div>

          {policy.includeDefaultTrusted && <GlobalTrustedDomainsEditor />}
        </>
      )}
    </div>
  );
}

function DefaultTrustedDomains() {
  const [trustedOnly, setTrustedOnly] = useState(false);

  useEffect(() => {
    api.trustedSourcesGetMode().then(setTrustedOnly).catch(() => {});
  }, []);

  const onToggle = async (next: boolean) => {
    try {
      await api.trustedSourcesSetMode(next);
      setTrustedOnly(next);
    } catch (e) {
      showError(e instanceof Error ? e : new Error(String(e)), 'Failed to update trusted-only mode');
    }
  };

  return (
    <div className="space-y-3">
      <div className="flex items-center justify-between">
        <div>
          <div className="text-xs font-medium text-foreground">Trusted-only mode</div>
          <div className="text-[11px] text-foreground-secondary">
            Restrict web search and HTTP to trusted hosts when no project is active.
          </div>
        </div>
        <Switch aria-label="Trusted-only mode" checked={trustedOnly} onCheckedChange={(next) => void onToggle(next)} />
      </div>

      <GlobalTrustedDomainsEditor split />
    </div>
  );
}

/** Shared editor for the global trusted-domain list (defaults + user
 *  additions). `split` renders user rows and defaults separately. */
function GlobalTrustedDomainsEditor({ split = false }: { split?: boolean }) {
  const [sources, setSources] = useState<TrustedSource[]>([]);
  const [newDomain, setNewDomain] = useState('');
  const [loading, setLoading] = useState(false);

  const refresh = async () => {
    try {
      const list = await api.trustedSourcesList();
      setSources(list);
    } catch (e) {
      showError(e instanceof Error ? e : new Error(String(e)), 'Failed to load trusted domains');
    }
  };

  useEffect(() => {
    void refresh();
  }, []);

  const onAdd = async () => {
    if (!newDomain.trim()) return;
    setLoading(true);
    try {
      await api.trustedSourcesAdd(newDomain.trim());
      setNewDomain('');
      await refresh();
    } catch (e) {
      showError(e instanceof Error ? e : new Error(String(e)), 'Failed to add domain');
    } finally {
      setLoading(false);
    }
  };

  const onRemove = async (id: string) => {
    try {
      await api.trustedSourcesRemove(id);
      await refresh();
    } catch (e) {
      showError(e instanceof Error ? e : new Error(String(e)), 'Failed to remove domain');
    }
  };

  const userSources = sources.filter((s) => s.source === 'user');
  const defaultSources = sources.filter((s) => s.source === 'default');

  return (
    <>
      <AddDomainRow
        value={newDomain}
        onChange={setNewDomain}
        onAdd={() => void onAdd()}
        disabled={loading}
      />

      {split ? (
        <>
          {userSources.length > 0 && (
            <DomainList
              title="Your domains"
              sources={userSources}
              onRemove={(id) => void onRemove(id)}
            />
          )}
          <DomainList
            title={`Defaults (${defaultSources.length})`}
            sources={defaultSources}
            onRemove={(id) => void onRemove(id)}
          />
        </>
      ) : (
        <DomainList
          title={`Defaults (all projects) (${sources.length})`}
          sources={sources}
          onRemove={(id) => void onRemove(id)}
        />
      )}
    </>
  );
}

function AddDomainRow({
  value,
  onChange,
  onAdd,
  disabled,
}: {
  value: string;
  onChange: (value: string) => void;
  onAdd: () => void;
  disabled: boolean;
}) {
  return (
    <div className="border-t border-border pt-2">
      <div className="mb-1 text-[11px] font-semibold uppercase tracking-wide text-foreground-secondary">
        Add a domain
      </div>
      <div className="flex gap-1">
        <Input
          value={value}
          onChange={(e) => onChange(e.target.value)}
          placeholder="example.gov"
          className="h-7 text-xs"
          onKeyDown={(e) => {
            if (e.key === 'Enter') {
              e.preventDefault();
              onAdd();
            }
          }}
        />
        <Button size="sm" className="h-7 text-xs" onClick={onAdd} disabled={disabled || !value.trim()}>
          Add
        </Button>
      </div>
    </div>
  );
}

function DomainList({
  title,
  sources,
  onRemove,
}: {
  title: string;
  sources: Array<Pick<TrustedSource, 'id' | 'domain'>>;
  onRemove?: (id: string) => void;
}) {
  return (
    <div className="border-t border-border pt-2">
      <div className="mb-1 text-[11px] font-semibold uppercase tracking-wide text-foreground-secondary">
        {title}
      </div>
      <ul className="max-h-40 overflow-y-auto">
        {sources.map((s) => (
          <li key={s.id} className="flex items-center justify-between gap-2 px-1 py-0.5 text-xs">
            <span className="truncate">{s.domain}</span>
            {onRemove && (
              <button
                onClick={() => onRemove(s.id)}
                className="rounded p-0.5 text-muted-foreground hover:text-foreground"
                title="Remove"
              >
                <Trash2 className="h-3 w-3" />
              </button>
            )}
          </li>
        ))}
      </ul>
    </div>
  );
}
