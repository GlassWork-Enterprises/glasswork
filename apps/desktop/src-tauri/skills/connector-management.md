# connector-management
> Discover configured integrations, verify the exact resource, and recover connection setup without duplicating installs or guessing permissions.

Use this workflow when a task needs an external account, repository, organization, file, calendar, or message. Every external connector operation goes through connector_call; a skill does not install a tool or grant account access.

## Discover before setup

Call connector_call with {"action":"list"} to inspect configured connectors and their live state. This is local metadata, not a provider request. Use {"action":"status","server":"<returned id>"} to refresh one. Reuse an existing configured connector before proposing another installation. Disabled, disconnected, and errored connectors are not missing installations.

A connected status proves only MCP handshake and tool discovery. It does not prove which provider account is signed in, which organization owns an installation, or which resources its permissions cover. Status deliberately reports resourceAccess:not_checked. Tool descriptions may reflect run start; local status is fresh.

For a connected server, call connector_call with its id and tool:"list_tools" to read actual tool names, parameter schemas and annotations. If the server publishes its own list_tools, that remote operation takes precedence. Do not guess REST endpoints, remote tool names, scopes or argument shapes.

## Verify the requested resource

Choose the smallest advertised read-only operation against the exact requested resource, and call it with probe:true. A probe requires both the server's read-only annotation and the local read-only name check. Do not use a write as a connectivity probe.

The receipt binds server, tool, argument digest, time and operationStatus. Read the actual response: a successful call can return no matching resource. A profile lookup establishes neither private-repository access nor organization installation. Never reuse one receipt as proof for another target.

If profile succeeds but a repository read fails, say that identity access works while access to that repository remains unresolved. A not-found response alone cannot distinguish missing permission, excluded resource, wrong account or a nonexistent target. Keep errorCause unclassified unless the provider supplies specific evidence. Personal-account installation and organization installation are different scopes; check the requested owner and resource selection.

## Recover without expanding authority

If connection is unavailable, direct the user to the app's existing connector controls to reconnect the existing entry. The user completes provider-hosted sign-in, MFA, consent, or organization approval. Never request pasted passwords, access tokens, session cookies, or another app's credentials in chat.

Use the least permissions and selected resources needed for the task. Do not request organization-wide or write access for a read-only task. After setup, repeat status, tool discovery and the exact resource probe before resuming. Do not claim a restart-safe checkpoint or automatic resumption unless observed.

A read probe is not authorization to write. Use Work mode and its existing approval policy for changes, preserving the user's actual intent and exact target. Show operation results and cite returned evidence. Keep diagnosis concise: configured state, connection state, tested resource, observed error and the next necessary setup action.

