# Source-dialog browser regressions

Run with the existing Playwright harness:

```sh
pnpm --dir apps/desktop e2e e2e/source-dialog-browser.spec.ts
```

The normal Playwright web-server configuration enables `GLASSWORK_SOURCE_DIALOG_FIXTURES=1`. If using `GLASSWORK_E2E_BASE_URL`, start that dedicated Vite server with the fixture flag yourself. Without the flag the fixture virtual import cannot resolve. The plugin is serve-only and never rewrites normal component imports or production builds.

This fixture renders the actual source dialog, its helpers and UI primitives. Only the store/service, picker and native drop-event boundaries are synthetic; Trusted Sources is stubbed. Responses may be deferred, rejected or completed explicitly. Abort signals are recorded, not treated as proof of backend cancellation. The close callback records the controlled component's request; tests explicitly change props for close/reopen and unmount cases.

Cases M01–M06 cover URL validation, focus, keyboard behavior and queue failure. M07 covers repair/new-picker behavior. M08–M14 cover safe errors and exact drafts, including synthetic disclosure canaries. M15–M23 cover picker/order/busy-state races and current success. M24–M27 cover project changes, close/reopen, cancellation that does not promise rollback, and unmount. M28–M30 distinguish trusted missing-project preconditions from arbitrary backend strings.

The 30 cases replace the earlier mounted suite without a jsdom dependency. Browser fixtures never execute real file imports or provider calls. They do not establish native dialog behavior, IPC correctness, persistence, backend cancellation or rollback.
