# Security Policy

## Supported versions

Security fixes go into the latest release on
[GitHub Releases](https://github.com/GlassWork-Enterprises/glasswork/releases).
During the beta, updates are manual: install the newest version before you
report. The only released build is the macOS beta; there are no Windows or
Linux releases yet. The GlassDocx, GlassPDF and GlassSlides packages under
`packages/` follow the same rule: fixes land on the current `main`.

## Report a vulnerability privately

Do not open a public issue for a suspected vulnerability. Report it through
either route:

- GitHub private vulnerability reporting:
  [open a draft advisory](https://github.com/GlassWork-Enterprises/glasswork/security/advisories/new).
- Email security@glasswork.app.

Include:

- the GlassWork version and your operating system;
- what an attacker gains, and what they need first: a document the user
  opens, a web page the agent reads, a connector, or access to the computer;
- steps or a small proof of concept that reproduce it;
- whether anyone else knows about it.

Do not send personal data, real credentials or someone else's documents.
Build the smallest file that shows the problem instead. A crash report can
quote your files, so read it before you attach it.

## What to expect

A small team runs GlassWork. We aim to acknowledge a report within five
business days, then tell you whether we can reproduce it and what we plan to
do. Unless you ask us not to, the advisory credits you.
Give us a reasonable time to ship a fix before you disclose. We do not run
a bug bounty.

## Scope

GlassWork protects you with approvals, traces and audit logs, not a sandbox.
The agent runs as you, with your files and your network.
[Safety](docs/safety.md) says what GlassWork checks and where the checks
stop. Report anything that breaks a promise that page makes:

- a protected location read or written in any mode;
- a call that [asks first](docs/safety.md#asks-first) running without a
  prompt, or a Code-mode approval skipped;
- the web policy's private-address guard bypassed by the agent's web tools;
- a tool call or approval missing from the run's timeline or audit log;
- a provider key saved in GlassWork written to a log or crash report, or
  sent anywhere but its provider;
- a crafted spreadsheet, document, PDF, deck or web page that runs code or
  reaches files the user did not grant;
- an update or release that lets someone else's build install as GlassWork.

Safety's [Known limits](docs/safety.md#known-limits) are documented
behavior, not vulnerabilities: shell and Python reads and network traffic,
command text that hides what it does, and Auto mode running without
prompts. Model providers and MCP connectors you configure are outside
GlassWork's control. The account service in `apps/cloud-api` is dormant: the
current release does not call it.
