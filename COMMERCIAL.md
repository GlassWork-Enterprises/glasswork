# Commercial Model

All first-party source code and documentation in this repository is licensed under the Apache License 2.0. That includes the desktop app, web app, design system, and account service. Vendored and bundled third-party components retain their own licenses as identified in `NOTICE` or alongside the component.

## Open-source product

Apache-2.0 permits personal, team, commercial, local, hosted, modified, and redistributed use subject to the license terms. Users can:

- Run the desktop app locally.
- Bring their own model-provider keys or use local models.
- Self-host repository services.
- Modify and redistribute first-party code under Apache-2.0.

The Apache license applies to source, not to third-party model weights or services. Model artifacts and connected services keep their own licenses and terms.

## Managed GlassWork services

The first public release sells nothing: it runs on your own model-provider keys or local models, with no GlassWork account. This section describes how a managed service could work later.

GlassWork Enterprises Inc. can charge for operating a managed service even though its first-party source is Apache-2.0. Managed responsibilities include:

- Account authentication and organization administration.
- Model routing, policy enforcement, metering, and usage billing.
- Hosted connector execution and storage.
- Billing, reliability, operations, and support.

Customers pay for the operated service, infrastructure, usage, reliability, and support—not for permission to inspect or use the repository's first-party source.

## Pricing direction

The managed offering can combine a seat subscription, usage charges, and enterprise support. Current prices and terms must be stated in the applicable checkout and product UI rather than treated as guarantees in this strategy document.

## Brand and trademark

The Apache License 2.0 does not grant trademark rights. GlassWork Enterprises Inc. owns the GlassWork name and logos; [TRADEMARKS.md](TRADEMARKS.md) says how forks may use them. Forks should not imply endorsement or affiliation.

## Repository layout

The hosted account service lives in `apps/cloud-api`, first-party Apache-2.0 source in this repository; deployment credentials, customer data, and third-party service agreements are not source code and are not granted by the repository license.
