# Release signing and verification

The [release workflow](../../.github/workflows/release.yml) builds a universal macOS app for Apple Silicon and Intel. It runs on protected `v*` tag pushes. Branch builds, pull requests and manual runs cannot sign through this workflow. The tag version must match the desktop version.

## What the workflow enforces

The release policy checks GitHub's protected-ref flag and both environments' tag restrictions. Repository rules restrict tag creation to the release owner and block tag updates and deletion. The owner must verify the commit before tagging because signing starts automatically.

The two signing jobs use the tag-only `signing` environment. The workflow checks for all required inputs before the build. Their names are part of the public workflow contract.

| Required input | Purpose |
|---|---|
| `TAURI_SIGNING_PRIVATE_KEY` | Sign updater archives |
| `TAURI_SIGNING_PRIVATE_KEY_PASSWORD` | Unlock the updater key |
| `APPLE_CERTIFICATE` | Sign macOS binaries |
| `APPLE_CERTIFICATE_PASSWORD` | Unlock the certificate export |
| `APPLE_SIGNING_IDENTITY` | Select the Developer ID identity |
| `APPLE_ID` | Identify the notarizing account |
| `APPLE_PASSWORD` | Authenticate notarization |
| `APPLE_TEAM_ID` | Select the Apple developer team |

Keep values out of source control, build logs and issues. Pull request CI and the publication job receive no signing credentials.

## What the macOS checks prove

Two read-only Mac preflights compile Apple Silicon and Intel in parallel with the other checks. They remove GlassWork itself and retain dependency archives for seven days. The signing job downloads the exact artifact IDs from this run and verifies both SHA-256 digests before extraction. If the archives have expired, rerun all jobs on the protected tag. Never substitute PR rehearsal artifacts.

The protected job rebuilds the app with the release configuration after all preflights, including safety evaluations, pass. It signs native resources and the app with Developer ID, submits the app for Apple notarization and staples the ticket to the app. It verifies the disk image signature and checks the app both before packaging verification and inside the mounted DMG.

To verify a downloaded release on macOS, set these paths to the downloaded DMG and the app on its mounted volume.

```bash
DMG="$HOME/Downloads/GlassWork.dmg"
APP="/Volumes/GlassWork/GlassWork.app"
codesign --verify --strict --verbose=2 "$DMG"
codesign --verify --deep --strict --verbose=2 "$APP"
spctl --assess --type execute --verbose=4 "$APP"
xcrun stapler validate "$APP"
```

Check for a successful assessment and `source=Notarized Developer ID`. The ticket is attached to the app. If verification fails, keep Gatekeeper enabled and report the release version and error.

## Updater signing (all platforms)

The updater verifies the signed archive against the public key in [tauri.conf.json](../../apps/desktop/src-tauri/tauri.conf.json). The workflow checks each signature against that same key. Both Mac architectures use the same universal archive.

## Publishing

The workflow uploads a draft marked `(UNVERIFIED)`. It checks the packaged app, verifies updater signatures and compares the uploaded binaries with the locally checked files. It records SHA-256 digests for the DMG, updater archive, detached signature and `latest.json`.

Only `publish-release` requests approval. The release owner reviews the exact draft after testing the installer on clean Apple Silicon and Intel Macs. After approval the job rechecks the environment, version, manifest, signatures, file list and digests before publishing. A changed asset blocks publication. Rebuilt assets require fresh testing.

**Betas are published as Latest.** This makes the version available to existing installations through the [updater manifest](https://github.com/GlassWork-Enterprises/glasswork/releases/latest/download/latest.json).

## Windows (deferred until a later release)

The current public release workflow ships macOS only. Windows CI candidates are unsigned and may trigger SmartScreen. See the [Windows certification checklist](windows-public-beta-checklist.md).
