# Account Deletion and Data Rights: Implementation Status

This developer-facing document records what the repository implements today. It is not a claim that the current internal endpoint completes every deletion, access, or portability obligation.

## User-facing status

The shipping desktop app hides account sign-in: the launch is BYOK and local models only (`PRODUCT_AVAILABILITY.cloudAccountUi` in `apps/desktop/src/lib/productAvailability.ts`). The dormant Account panel supports sign-in and sign-out only. It has no **Delete Account** control, cloud-data export control, or account profile editor.

Until an end-to-end workflow is implemented and tested, access, correction, export, restriction, objection, and deletion requests must be handled through the privacy support process described in [PRIVACY.md](PRIVACY.md).

## Current internal endpoint

The account service exposes:

```text
DELETE /api/account
Authorization: Bearer <account token>
```

For a current GlassWork user, `deleteUserAccount` performs one database transaction:

1. Delete the user's GlassWork API tokens, unused desktop sign-in codes, product events and cloud jobs.
2. Delete the user's Grounded Research connector accounts (with their encrypted provider tokens) and connector authorization requests, where those tables exist.
3. Empty the stored payload of every WorkOS event about the user, keeping the event id that stops a replay.
4. Set `users.deleted_at`, clear the name and replace the email with `deleted-<user-id>`.
5. Commit, or roll back every change if any statement fails.

The route returns `204 No Content`. It also returns `204` when the authenticated identity no longer maps to a current user, so repeated calls are safe at the route boundary.

## What the endpoint does not currently do

The endpoint does not by itself:

- Delete the WorkOS AuthKit identity or organization membership. The tombstoned row keeps the WorkOS user id and any Stripe customer id, and a later sign-in or WorkOS event for that identity restores the row.
- Revoke the access a connector provider granted; only GlassWork's copy of its tokens is deleted.
- Notify GlassRouter or Stripe or request their applicable deletion/redaction workflows.
- Delete or anonymize authentication-security events (IP address, device id, email), download events, alpha-access submissions, or infrastructure logs.
- Delete local desktop conversations, project files, traces, audit logs, settings, or credential-vault entries on the user's devices.
- Export account, event, cloud-job, connector, or local desktop data.
- Implement `GET /api/account/export`; that route does not exist.

Because the production user row is tombstoned rather than hard-deleted, database foreign-key cascades are not a substitute for an explicit inventory of related rows.

## Manual request handling

Until the missing workflow is built, an authorized operator handling a verified request should:

1. Verify the requester using an approved identity-verification process.
2. Inventory data held by GlassWork and each applicable processor for that identity.
3. Use the internal account endpoint for the limited cleanup it implements.
4. Delete, anonymize, export, restrict, or coordinate remaining records as the verified request and applicable law require.
5. Record the systems checked, actions taken, lawful retention exceptions, operator, and timestamps without copying unnecessary personal data into the ticket.
6. Confirm completion to the requester within the deadline required by applicable law.

Do not describe the endpoint alone as a complete legal deletion.

## Requirements before self-service deletion ships

A launch-ready self-service workflow needs all of the following:

- A desktop or hosted UI with reauthentication and an explicit irreversible-action confirmation.
- A maintained data inventory covering every table, local store, credential store, log, backup, and processor.
- Idempotent orchestration across GlassWork, WorkOS, GlassRouter, Stripe, connectors, and hosting systems, with retry and failure visibility.
- Defined retention and legal-hold behavior for records that cannot be deleted immediately.
- A way to distinguish local-device cleanup from hosted-account cleanup.
- End-to-end tests that seed every user-linked data category, execute deletion, and verify the intended deletion, tombstone, or lawful-retention result in every system.
- User-visible completion status and an auditable operator path for partial failures.

## Access, portability, and rectification

There is no current `/api/account/export` route and no current Account settings profile editor. Requests must use the verified privacy support process until those capabilities are implemented. Any future export must document its included data categories and must not claim to export local-device content that the hosted service never received.

## Current automated coverage

The account route tests currently establish only that:

- An authenticated delete request delegates to the database cleanup method and returns `204`.
- A request whose identity no longer maps to a current user returns `204`.

These tests do not prove deletion from WorkOS, GlassRouter, Stripe, local devices, connector providers, security logs, infrastructure logs, or backups. Expand coverage alongside any expansion of the implementation.
