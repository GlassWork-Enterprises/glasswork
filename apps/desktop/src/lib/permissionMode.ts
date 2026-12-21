import type { PermissionMode } from '@/lib/ipc/settings';

/** Resolve a run's typed permission mode from the Glass Box switch.
 *
 * The auto position maps to `auto`, not `bypass` (product decision,
 * 2026-08-12): bounded tool approvals can auto-allow, while raw shell/Python execution
 * always requires per-call consent. Hard
 * denials, the trust audit, and the workbook-scope prompt-injection
 * guard stay live. The ask position leaves the mode unset, so the
 * backend defaults to `default` (Ask-first): the gate asks before risky
 * actions, but not before an edit inside the project folder (see below).
 *
 * A requested mode is a ceiling this function may narrow, never widen.
 * `plan` and `accept_edits` are both narrower than `auto`, so neither is
 * allowed to resolve upward into it — including when the project's
 * permissionLevel is `full_access`, which is folded into `fullAccess` by
 * the caller. This is the composer-side guard for Code's cap; the backend
 * owns it (`AgentConfig::effective_permission_mode` narrows a Code run's
 * `auto` or `bypass` to `accept_edits` whoever launched it). */
export function permissionModeForRun(
  requested: PermissionMode | undefined,
  fullAccess: boolean
): PermissionMode | undefined {
  if (requested === 'plan') return 'plan';
  // Auto-apply off means the backend default (Ask-first), where an edit
  // inside the project folder does not ask; `CODE_DEFAULT_APPROVALS` in
  // profile_prompts.rs lists what does. Auto-apply on grants accept_edits
  // and nothing more.
  if (requested === 'accept_edits') return fullAccess ? 'accept_edits' : undefined;
  return fullAccess ? 'auto' : requested;
}
