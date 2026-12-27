import assert from 'node:assert/strict';
import { spawnSync } from 'node:child_process';
import { mkdtempSync, rmSync, writeFileSync } from 'node:fs';
import { tmpdir } from 'node:os';
import { join } from 'node:path';
import { fileURLToPath } from 'node:url';
import { test } from 'node:test';

const script = fileURLToPath(new URL('./release-environment-guard.sh', import.meta.url));
const metadata = {
  deployment_branch_policy: { protected_branches: false, custom_branch_policies: true },
  protection_rules: [{
    type: 'required_reviewers',
    reviewers: [{ type: 'User', reviewer: { login: 'release-owner' } }],
  }],
};
const signingPolicies = {
  total_count: 2,
  branch_policies: [{ name: 'main', type: 'branch' }, { name: 'v*', type: 'tag' }],
};
const releasePolicies = {
  total_count: 1,
  branch_policies: [{ name: 'v*', type: 'tag' }],
};

function guard({
  environment = 'signing', event = 'workflow_dispatch', ref = 'refs/heads/main',
  env = metadata, policies = environment === 'signing' ? signingPolicies : releasePolicies,
  envStatus = 0, policyStatus = 0,
} = {}) {
  const bin = mkdtempSync(join(tmpdir(), 'release-policy-'));
  try {
    // No actual gh token, secret, network or repository is involved.
    writeFileSync(join(bin, 'gh'), `#!/bin/bash
set -eu
test "$1" = api
case "$2" in
  "repos/example/project/environments/$MOCK_ENVIRONMENT")
    printf '%s' "$MOCK_METADATA"
    exit "$MOCK_ENV_STATUS"
    ;;
  "repos/example/project/environments/$MOCK_ENVIRONMENT/deployment-branch-policies?per_page=100")
    printf '%s' "$MOCK_POLICIES"
    exit "$MOCK_POLICY_STATUS"
    ;;
  *) exit 90 ;;
esac
`, { mode: 0o700 });
    const result = spawnSync('bash', [script, environment], {
      env: {
        PATH: `${bin}:${process.env.PATH}`,
        GITHUB_EVENT_NAME: event,
        GITHUB_REF: ref,
        GITHUB_REPOSITORY: 'example/project',
        MOCK_ENVIRONMENT: environment,
        MOCK_METADATA: typeof env === 'string' ? env : JSON.stringify(env),
        MOCK_POLICIES: typeof policies === 'string' ? policies : JSON.stringify(policies),
        MOCK_ENV_STATUS: String(envStatus),
        MOCK_POLICY_STATUS: String(policyStatus),
      },
      encoding: 'utf8',
    });
    assert.ifError(result.error);
    return { status: result.status, output: result.stdout + result.stderr };
  } finally {
    rmSync(bin, { recursive: true, force: true });
  }
}

test('manual main signing, tagged signing and tagged publication pass', () => {
  for (const args of [
    {},
    { event: 'push', ref: 'refs/tags/v0.0.2-beta.1' },
    { environment: 'release', event: 'push', ref: 'refs/tags/v0.0.2-beta.1' },
  ]) {
    const result = guard(args);
    assert.equal(result.status, 0, result.output);
  }
});

const rejected = [
  ['manual publication', { environment: 'release' }],
  ['manual feature branch', { ref: 'refs/heads/feature' }],
  ['manual tag', { ref: 'refs/tags/v0.0.2-beta.1' }],
  ['main push', { event: 'push' }],
  ['wrong tag', { event: 'push', ref: 'refs/tags/not-a-release' }],
  ['PR event', { event: 'pull_request' }],
  ['unconfigured environment', { envStatus: 1 }],
  ['malformed environment', { env: '{not-json' }],
  ['no reviewer', { env: { ...metadata, protection_rules: [] } }],
  ['reviewer team', {
    env: { ...metadata, protection_rules: [{ type: 'required_reviewers', reviewers: [{ type: 'Team' }] }] },
  }],
  ['extra reviewer', {
    env: { ...metadata, protection_rules: [{ type: 'required_reviewers', reviewers: [
      { type: 'User', reviewer: { login: 'owner' } },
      { type: 'User', reviewer: { login: 'other' } },
    ] }] },
  }],
  ['all deployment refs', { env: { ...metadata, deployment_branch_policy: null } }],
  ['protected branches only', {
    env: { ...metadata, deployment_branch_policy: { protected_branches: true, custom_branch_policies: false } },
  }],
  ['unreadable deployment policies', { policyStatus: 1 }],
  ['malformed deployment policies', { policies: 'not-json' }],
  ['missing tag policy', {
    policies: { total_count: 1, branch_policies: [{ name: 'main', type: 'branch' }] },
  }],
  ['missing ref type', {
    policies: { ...signingPolicies, branch_policies: [{ name: 'main' }, { name: 'v*' }] },
  }],
  ['tag/branch types swapped', {
    policies: { ...signingPolicies, branch_policies: [{ name: 'main', type: 'tag' }, { name: 'v*', type: 'branch' }] },
  }],
  ['extra broad policy', {
    policies: { total_count: 3, branch_policies: [...signingPolicies.branch_policies, { name: '*', type: 'branch' }] },
  }],
  ['truncated policy list', { policies: { ...signingPolicies, total_count: 3 } }],
  ['publication allows main branch', {
    environment: 'release', event: 'push', ref: 'refs/tags/v0.0.2-beta.1', policies: signingPolicies,
  }],
];
for (const [name, args] of rejected) {
  test(`fails closed: ${name}`, () => {
    const result = guard(args);
    assert.equal(result.status, 1, result.output);
    assert.match(result.output, /::error::/);
  });
}
