# Release signing setup

What each release secret is, how to get it, and what the release workflow
(`.github/workflows/release.yml`) does with it. The eight signing secrets
belong only in the **`signing` environment** on
`GlassWork-Enterprises/glasswork`, never in repository or organization
secrets. GitHub isolates environment secrets from jobs that do not reference
the environment, and releases them only after its protection rules pass.

## What the workflow enforces

- **Every tag build (`v*`) must be signed and notarized for macOS.** The
  non-secret `release-policy` job checks the environment configuration
  before scheduling the protected `release-secrets` job. That job fails
  before any build or upload when a required secret is missing.
- **Signing and publication have separate approvals.** Both
  `release-secrets` and `tauri-release` use the protected `signing`
  environment. Recheck protection before any secret-bearing step, including
  on reruns. The owner may need to approve both signing jobs. Unsigned test
  builds still need approval because they use the updater signing key.
  `publish-release` uses a distinct `release` environment and never gets
  the signing credentials. Ordinary PR CI has neither environment.
- **A signed build fails when signing, notarization or stapling fails.** After
  the build, the workflow verifies the `.app` and the copy of it inside the
  `.dmg` (see [What the macOS checks prove](#what-the-macos-checks-prove)).
- **The updater key and its password are mandatory for every build**,
  signed or not, and every updater signature must verify with the public
  key the app ships (see [Updater signing](#updater-signing-all-platforms)).
- **The first public preview is Mac-only.** The release job creates a
  universal DMG for Apple Silicon and Intel. Windows and Linux stay in
  development and CI, but their installer and updater assets do not ship.
- **An unsigned internal build needs a manual run.** Run the workflow by hand
  with `unsigned_test_build` checked. It skips Apple signing and notarization,
  gets its own tag (`v<version>-unsigned.<run number>`), and creates a draft
  named `(UNSIGNED TEST BUILD)`. Never publish that draft: Gatekeeper blocks
  it on every other Mac.
- **A build never reuses another commit's release.** tauri-action uploads
  into any release that already has the tag, published or not, and keeps
  that release's name and body
  ([`create-release.ts`](https://github.com/tauri-apps/tauri-action/blob/v0/src/create-release.ts)).
  So `.github/scripts/release-draft-guard.sh` fails when the tag's release
  is already published, or is a draft made from a different commit. A
  re-run of the same commit reuses its own draft. `release-secrets`,
  `tauri-release` (before it uploads) and `publish-release` run
  it, because "Re-run failed jobs" does not re-run a job that passed.
- **Same-tag runs are serialized, not all retained.** The workflow sets
  `cancel-in-progress: false` so a later run does not cancel the running
  one during an upload. GitHub's default permits only one pending run per
  concurrency group; a later dispatch can replace that pending run
  ([GitHub: Control workflow concurrency](https://docs.github.com/en/actions/how-tos/write-workflows/choose-when-workflows-run/control-workflow-concurrency)).
  Avoid duplicate dispatches; inspect the intended run ID, attempt, tag,
  commit and approval stage before retrying. Each unsigned test build has
  its own tag, separate from a signed build.
- **Only the jobs that make a release can write.** The workflow token is
  read-only, except in `release-secrets` (GitHub shows drafts only to push
  access), `tauri-release` and `publish-release`, and their checkouts keep
  the token out of `.git/config`. Besides the `release-secrets` presence
  check, the Apple secrets reach only the two steps that sign. The step
  that signs the native resources deletes its keychain, and the Developer
  ID key in it, when it ends; the bundler deletes its own keychain when it
  is done
  ([`keychain.rs`](https://github.com/tauri-apps/tauri/blob/tauri-cli-v2.10.0/crates/tauri-macos-sign/src/keychain.rs)).
- **Every build passes the safety gate first, unsigned test builds
  included.** Release preflight runs `evals/safety/run.py --release`, which
  fails on every known gap listed in `evals/safety/xfail.toml`. No release
  can build while that file lists one.

### Publishing

Never publish a release by hand. tauri-action uploads the Mac
files and merges `latest.json` into the draft before the packaged
checks run, so a draft can hold files that failed a check. Every draft is
named `GlassWork v<version> (UNVERIFIED)` (or `(UNSIGNED TEST BUILD)`).

The `publish-release` job is the only publisher, and it runs only for a
release-tag push by the authenticated owner from their own Terminal
(`git push origin refs/tags/v<version>`). Do not push the tag using
GitHub Actions' built-in `GITHUB_TOKEN`: that token's push events do not
start a downstream release workflow
([GitHub: When GITHUB_TOKEN triggers workflow runs](https://docs.github.com/en/actions/concepts/security/github_token#when-github_token-triggers-workflow-runs)).
It starts after
`tauri-release` has built, uploaded and passed all of its checks:
signing, notarization, updater signatures and the packaged smoke. The Mac
job fingerprints the unique local DMG, updater archive and signature before
checking them, then proves those files stayed unchanged. It downloads the
four canonical draft assets, checks the manifest and update signatures, and
compares the uploaded binaries and detached signature against the local
ones. The resulting SHA-256 map of exact asset names and bytes appears in
the job output and notice. A failed Mac build blocks publication. Then
`publish-release`:

1. waits in the `release` environment for your approval and rechecks
   its protection before publishing;
2. checks that the draft contains only the four recorded asset names:
   one DMG, the Mac archive, its signature and `latest.json`. Downloads
   all four, checks that the manifest names this version and contains the
   two Mac updater keys (`darwin-aarch64`, `darwin-x86_64`), plus only their
   optional `-app` aliases, all pointing to the same archive;
3. verifies each manifest signature with the public key the app ships,
   then checks all downloaded asset SHA-256 values against the exact Mac
   job output. A same-name replacement, even a different archive validly
   signed by the same updater key, cannot pass this check;
4. renames the draft `GlassWork v<version>` and publishes it as the
   repository's **latest** release, betas included. Installed apps ask
   `releases/latest/download/latest.json`, and GitHub never counts a
   pre-release as latest. So approving this job starts installing the
   version on every copy that checks for updates, v0.0.1-beta.2 included.

Both manifest and exact-byte checks matter because tauri-action never
replaces a macOS entry the draft's `latest.json` already holds, while it
does replace the archive that entry names
([`upload-version-json.ts`](https://github.com/tauri-apps/tauri-action/blob/v0/src/upload-version-json.ts)).
A second macOS build into the same draft (a re-run, or a tag push after a
manual run of the same commit) would otherwise ship the first build's
signature for the second build's archive, and every Mac would refuse the
update. The macOS leg also drops the draft's `darwin-*` entries before it
builds, so a rebuild writes fresh ones.

### Configure environment protection before adding signing secrets

In the public repository, go to **Settings > Environments** and create
two environments:

| Environment | Required reviewer | Selected branches and tags | Secrets |
|---|---|---|---|
| `signing` | One named owner-controlled user account | Branch `main`; Tag `v*` | All eight signing secrets below |
| `release` | One named owner-controlled user account | Tag `v*` only | None |

Choose the ref type (Branch or Tag) explicitly; a branch named `v*`
is not the tag policy. Under Required reviewers, add only the human
owner account, not a team or an agent's account. Uncheck **Allow
administrators to bypass configured protection rules** on both
environments. If the same human starts the workflow and approves, leave
**Prevent self-review** off; if a separate actor starts it, turn it on
and use the human-only reviewer account. GitHub offers required reviewers
on Free, Pro and Team for public repositories
([GitHub: Deployments and environments](https://docs.github.com/en/actions/reference/workflows-and-actions/deployments-and-environments)).

Before installing secrets, restrict `main` to reviewed pull requests with
required CI, and restrict creation, updates and deletion of release tags
(`v*`) to the owner. Keep agent credentials separate from the owner and
do not grant them administration or signing-environment review rights.
A repository or organization secret with any signing-secret name would
defeat the environment boundary; do not keep such fallback secrets.
The guard verifies one named user reviewer and the exact typed ref policies
using read-only metadata. It cannot verify who controls a GitHub account
or the admin-bypass checkbox from the environment REST response; the owner
must verify those settings and that no broader copy of a secret exists.

Manual workflow runs are permitted only from `main`; tag runs only from
`v*` tags. No protected signing or publishing job is scheduled without
a passing release-policy check, and each protected job checks again before
using signing credentials or publishing. No missing environment is
silently created and trusted.

For approval requests, the named reviewer can optionally enable **Requests
to approve a deployment** in GitHub Mobile on iPhone (Profile > Settings >
Notifications; [GitHub: Notifications](https://docs.github.com/en/subscriptions-and-notifications/get-started/configuring-notifications#managing-your-notification-settings-with-github-for-ios)).
In the browser, including on iPhone if the app lacks the review control,
sign in as that reviewer and open the repository's **Actions > exact Build
and Release run > Review deployments**
([GitHub: Reviewing deployments](https://docs.github.com/en/actions/how-tos/deploy/configure-and-manage-deployments/review-deployments)).
Confirm the run ID and attempt, tag/commit and expected job before selecting
only the intended environment. Approve `signing` only for the reviewed
candidate (preflight or build); approve `release` only after the exact
tag-built DMG digest and both native test receipts below have been verified.
Never bypass protection or approve all waiting jobs.

**To release,** complete step 10, then have the authenticated owner push
only the reviewed release tag from their own Terminal. Confirm that the
Build and Release run started on that tag and exact reviewed commit.
While `publish-release` waits for your approval, download the exact
universal DMG from the tag-built draft and compare its SHA-256
(`shasum -a 256 "<downloaded DMG>"`) with the Mac job's **Checked draft
asset SHA-256 map** notice. If a tester has only read access, the owner
downloads the verified DMG and hands off that exact file plus its expected
digest through an authorized private download; do not grant write access
or share release credentials to let someone see a draft. The tester
downloads the DMG in a normal browser so macOS applies quarantine, verifies
the digest again, and performs step 11 on the clean test Mac. Reserve both
Apple Silicon and Intel test slots for this exact tag-built installer.
Check the site and the draft offer only the Mac download.
Do not approve if either Mac test is missing or fails. Don't replace
or add assets: the publication job requires the four recorded assets,
not a separate checksum file. Keep release-write permissions constrained;
GitHub does not make download-and-publish a single atomic operation against
another actor concurrently changing a draft.

Update the draft **body only**, with the matching version's text from
`docs/release/release-notes.md` at the exact tag commit (not an older draft
or uncommitted working copy). Keep the draft and prerelease settings and
the UNVERIFIED title (`publish-release` changes all three); save the draft,
do not press Publish. Read back the
notes and confirm they describe the tested build. Then approve
`publish-release` in Actions. GitHub fails a job not approved within 30 days
([GitHub: Controlling deployments](https://docs.github.com/en/actions/how-tos/deploy/configure-and-manage-deployments/control-deployments)).
An optional manual signed run is diagnostic only, and its draft stays a
draft. A tag push of the same commit reuses that draft but rebuilds the Mac
installer and replaces its files, so do not treat the manual run as release
acceptance. If a rebuild runs, use its new asset digest map and test its
exact installer again.

## Secrets

Set these in **Settings > Environments > signing > Environment secrets**.

| Secret | What it is |
|---|---|
| `TAURI_SIGNING_PRIVATE_KEY` | Existing updater private key (minisign) |
| `TAURI_SIGNING_PRIVATE_KEY_PASSWORD` | Its password |
| `APPLE_CERTIFICATE` | Base64 of the Developer ID Application `.p12` (certificate and private key) |
| `APPLE_CERTIFICATE_PASSWORD` | The password you set when exporting that `.p12` |
| `APPLE_SIGNING_IDENTITY` | The certificate's name, for example `Developer ID Application: GlassWork Enterprises Inc. (ABCDE12345)` |
| `APPLE_ID` | Email of the Apple Account that notarizes (a member of the team) |
| `APPLE_PASSWORD` | An app-specific password for that Apple Account, not its sign-in password |
| `APPLE_TEAM_ID` | The team's 10-character Team ID |

The Tauri bundler reads these names
([Tauri: macOS code signing](https://v2.tauri.app/distribute/sign/macos/)).
It notarizes only when `APPLE_ID`, `APPLE_PASSWORD` and `APPLE_TEAM_ID` are
all set; without them it warns and skips notarization, which is why the
`release-secrets` job requires them.

## macOS owner checklist

You need this before the first public release. Start with step 1: the
D-U-N-S Number alone can take up to 7 business days before Apple's own
enrollment review begins.

1. **Get a D-U-N-S Number for GlassWork Enterprises Inc.** Apple uses it to
   verify the company's identity, legal entity status and address. Check
   whether the company already has one with
   [Apple's D-U-N-S lookup](https://developer.apple.com/enroll/duns-lookup/);
   if not, request one there, free. Dun & Bradstreet takes up to 5 business
   days, and Apple needs up to 2 more business days to receive it
   ([Apple: D-U-N-S Number](https://developer.apple.com/support/D-U-N-S/)).
   Have the company's registration documents ready; D&B may ask for them.
2. **Enroll GlassWork Enterprises Inc. in the Apple Developer Program as an
   organization** (99 USD per membership year). You become the Account Holder,
   so you need legal authority to bind the company. You also need an Apple
   Account with two-factor authentication under your legal name, a work email
   on the company's domain, and a public website on that domain. Apple does
   not accept DBAs or trade names
   ([Apple: Enrollment](https://developer.apple.com/programs/enroll/)).
3. **Create a certificate signing request** on your Mac: Keychain Access >
   Certificate Assistant > Request a Certificate From a Certificate Authority.
   Enter your email and a name such as `GlassWork Developer ID`, leave the CA
   email empty, and choose "Saved to disk"
   ([Apple: Create a certificate signing request](https://developer.apple.com/help/account/certificates/create-a-certificate-signing-request/)).
4. **Create the Developer ID Application certificate.** Only the Account
   Holder can. In Certificates, Identifiers & Profiles, open Certificates,
   click +, choose Developer ID > Developer ID Application, upload the request
   from step 3, and download the `.cer`. Double-click it to install it in your
   login keychain
   ([Apple: Create Developer ID certificates](https://developer.apple.com/help/account/certificates/create-developer-id-certificates/)).
   Notarization needs a Developer ID certificate, not a Mac Distribution,
   Apple Development or other certificate
   ([Apple: Notarizing macOS software](https://developer.apple.com/documentation/security/notarizing-macos-software-before-distribution)).
5. **Export it as a `.p12`.** In Keychain Access, open the login keychain's
   My Certificates tab, expand the certificate, right-click its private key,
   choose Export, and set a strong password. Store its encrypted `.p12`
   and password in the password manager as the backup. The command in step 9
   encodes the file directly to GitHub without creating an additional base64
   file ([Tauri: macOS code signing](https://v2.tauri.app/distribute/sign/macos/)).
6. **Read the signing identity.** Run `security find-identity -v -p codesigning`
   and copy the `Developer ID Application: ...` name as printed,
   including the Team ID in parentheses. The name comes from Apple's record of
   the company and may not match "GlassWork Enterprises Inc." character for
   character. The bundler refuses an identity that the certificate does not
   contain
   ([tauri-bundler `sign.rs`](https://github.com/tauri-apps/tauri/blob/tauri-cli-v2.10.0/crates/tauri-bundler/src/bundle/macos/sign.rs)).
7. **Find the Team ID**: the 10 characters in parentheses in step 6, also
   shown on your Apple Developer account's membership page
   ([Tauri: macOS code signing](https://v2.tauri.app/distribute/sign/macos/)).
8. **Create an app-specific password** for the Apple Account that will
   notarize: at [account.apple.com](https://account.apple.com), Sign-In and
   Security > App-Specific Passwords. Changing or resetting that account's
   password revokes every app-specific password; generate a new one and update
   `APPLE_PASSWORD` when that happens
   ([Apple: App-specific passwords](https://support.apple.com/en-us/102654)).
9. **Store the eight secrets in the protected signing environment.** First
   complete and independently verify the environment and repository
   protection above. The owner runs these commands from their own Terminal;
   values are read from standard input or a prompt, not put on the command
   line or shared with an agent:

   ```bash
   REPO=GlassWork-Enterprises/glasswork
   openssl base64 -A -in GlassWork-DeveloperID.p12 | gh secret set APPLE_CERTIFICATE -R "$REPO" --env signing
   gh secret set APPLE_CERTIFICATE_PASSWORD -R "$REPO" --env signing
   gh secret set APPLE_SIGNING_IDENTITY -R "$REPO" --env signing
   gh secret set APPLE_ID -R "$REPO" --env signing
   gh secret set APPLE_PASSWORD -R "$REPO" --env signing
   gh secret set APPLE_TEAM_ID -R "$REPO" --env signing
   gh secret set TAURI_SIGNING_PRIVATE_KEY -R "$REPO" --env signing < "$HOME/.tauri/glasswork-updater.key"
   gh secret set TAURI_SIGNING_PRIVATE_KEY_PASSWORD -R "$REPO" --env signing
   gh secret list -R "$REPO" --env signing
   ```

   Use your existing updater key (see Updater signing below), not a new
   keypair. Enter passwords only at the local CLI's prompts. The list
   shows names, not secret values; confirm the eight names are present in
   the environment. Do not store them as repository or organization secrets.
10. **Clear the way for the intended release tag.**
    - Select the exact reviewed, green main commit and intended version.
      `package.json`, `apps/desktop/package.json`,
      `apps/desktop/src-tauri/tauri.conf.json`,
      `apps/desktop/src-tauri/Cargo.toml` and the `glasswork` entry in
      `apps/desktop/src-tauri/Cargo.lock` must all match that version
      (`node scripts/check-desktop-version.mjs --expected <version>` checks
      them). A beta carries its whole version: for example,
      `v0.0.2-beta.1` requires `0.0.2-beta.1` in all five files.
      The manually built v0.0.1-beta.2 app says 0.0.1, which orders above
      every 0.0.1 beta.
    - Check only the intended tag and release for a collision. For example:

      ```bash
      REPO=GlassWork-Enterprises/glasswork
      TAG=v0.0.2-beta.1  # replace with the intended tag
      git ls-remote --tags https://github.com/"$REPO".git "refs/tags/$TAG" "refs/tags/$TAG^{}"
      gh release view "$TAG" -R "$REPO" --json tagName,isDraft,targetCommitish,assets
      ```

      No matching remote ref and a confirmed "release not found" mean
      the version is unused. Stop on any access or network error, not just
      on a collision. An existing published release or draft from a
      different commit blocks that version; agree a version bump instead
      of deleting, moving or overwriting anything. An existing unpublished
      draft from the same commit can be reused only by the release
      workflow. If the exact intended tag already exists for the reviewed
      commit and its build failed, inspect and re-run that exact tag-built
      workflow as appropriate; never move the tag or push it again to
      manufacture a new trigger. Leave all unrelated tags and drafts alone.
    - Make sure `evals/safety/xfail.toml` lists no gaps, or preflight fails.
      Confirm both protected environments and ref policies remain configured
      (see [Publishing](#publishing)). Until then the release workflow
      refuses to proceed.
    - If diagnosing signing or packaging before tagging, an **optional**
      manual Build and Release run from `main` with the intended version
      and `unsigned_test_build` unchecked can leave a signed diagnostic
      draft. No such rehearsal is required for acceptance because the
      actual tag push rebuilds the binaries. Its result never substitutes
      for the tag-built DMG.
11. **Accept the exact tag-built installer, not a rehearsal.** After
    the authenticated owner's tag push, wait for the signed and notarized
    build, all packaging checks and the verified asset digest notice.
    While publication is still awaiting approval:
    - Download the exact DMG from that draft, or provide it privately to
      an authorized read-only tester with the matching digest as described
      in [Publishing](#publishing). Use a clean Apple Silicon Mac and a
      clean Intel Mac, recording architecture and macOS version for each.
      Download in a normal browser such as Safari so the file is
      quarantined, verify its SHA-256 against the tag-built notice, then
      install and open it. A redirected, repackaged or changed file is not
      the checked installer. Apple recommends clean-machine testing because
      a Mac that has seen the app caches its notarization
      ([Apple Developer Forums: Testing a notarised product](https://developer.apple.com/forums/thread/130560)).
      macOS may ask once whether to open an internet download; the
      notarized build must not show an unidentified-developer or malware
      warning. Do not disable Gatekeeper or strip quarantine to make it
      launch
      ([Apple: Safely open apps on your Mac](https://support.apple.com/en-us/102445)).
    - Try the supported core file workflows and the embedded terminal on
      the signed app. Run a harmless local terminal command, switch away
      and back and confirm output/history is intact; start a harmless
      managed running program, confirm its running state/output, then
      stop it and verify that it ends.
    - Try real microphone and voice input with a short synthetic phrase.
      Confirm the macOS microphone permission and actual capture and
      transcription, not just an entitlement or visible button. Notarization
      requires the hardened runtime, which denies the microphone unless the
      app carries the `com.apple.security.device.audio-input` entitlement
      ([Apple: Hardened Runtime](https://developer.apple.com/documentation/security/hardened-runtime)).
      `apps/desktop/src-tauri/Entitlements.plist` declares it and the
      contract lock checks the declaration. The workflow does verify the
      signed app, notarization and packaged smoke, but no automated CI
      check exercises actual microphone capture or voice behavior.
    - Record the tag, full commit SHA, DMG name and SHA-256, both Mac
      architectures/OS versions, and the pass/fail results. If either
      platform slot or required check is missing or fails, leave publication
      waiting; never count a development build, prior installer or manual
      rehearsal as acceptance.

## What the macOS checks prove

1. `release-secrets` proves every secret is set.
2. The workflow signs the native resources Tauri does not sign (PDFium, the
   llama.cpp libraries and `llama-server`) with the hardened runtime and a
   secure timestamp, because notarization rejects any unsigned Mach-O in the
   bundle.
3. Tauri signs the app with the hardened runtime and
   `apps/desktop/src-tauri/Entitlements.plist` (`bundle.macOS.entitlements`),
   submits it with `notarytool`, staples the ticket to the `.app`, and signs
   the `.dmg`
   ([`app.rs`](https://github.com/tauri-apps/tauri/blob/tauri-cli-v2.10.0/crates/tauri-bundler/src/bundle/macos/app.rs),
   [`dmg/mod.rs`](https://github.com/tauri-apps/tauri/blob/tauri-cli-v2.10.0/crates/tauri-bundler/src/bundle/macos/dmg/mod.rs)).
   A submission Apple does not accept fails the build
   ([`tauri-macos-sign`](https://github.com/tauri-apps/tauri/blob/tauri-cli-v2.10.0/crates/tauri-macos-sign/src/lib.rs)).
   (`pnpm-lock.yaml` resolves `@tauri-apps/cli` to 2.10.0.)
4. The verify step runs `codesign --verify --strict` on the `.dmg`. Then, for
   the `.app` and for the copy inside the mounted `.dmg`, it runs
   `codesign --verify --deep --strict`, `spctl --assess --type execute`
   (which must report `source=Notarized Developer ID`) and
   `xcrun stapler validate`.

Tauri staples the `.app`, not the `.dmg`, so the workflow does not run
`stapler validate` on the `.dmg`. Apple documents shipping a disk image
without notarization when the item inside carries its own stapled ticket
(its example is an installer package;
[Apple: Customizing the notarization workflow](https://developer.apple.com/documentation/security/customizing-the-notarization-workflow)).

## Updater signing (all platforms)

The existing matching public key (minisign key id `4EEDC34CBECA8E7C`)
sits in `tauri.conf.json` under `plugins.updater.pubkey`. Install the
existing private key and its password only in the protected signing
environment; do not assume a historical repository secret still exists.
The key has a password, so `release-secrets` requires `TAURI_SIGNING_PRIVATE_KEY_PASSWORD` too. Every build must produce
`.sig` files, and `.github/scripts/verify-updater-signatures.mjs` checks
each one against that public key, as the installed updater will. A key
secret that does not match it fails the build instead of shipping updates
that every installed copy refuses.

The keypair was generated with (run from the repo root):

```bash
pnpm --dir apps/desktop exec tauri signer generate -w ~/.tauri/glasswork-updater.key
```

Losing this private key means shipped apps can never auto-update again. It
was generated at `~/.tauri/glasswork-updater.key` on the generating machine;
recover the existing key from there or a backup and its password from the
password manager. Keep an offline backup of both. Rotating it
requires shipping a release signed by the old key whose config carries the new
public key.

## Windows (deferred until a later release)

An unsigned Windows installer triggers a SmartScreen warning. When you
want to remove the warning, two routes exist
([Tauri: Windows code signing](https://v2.tauri.app/distribute/sign/windows/)):

1. **Azure Artifact Signing** (formerly Trusted Signing): needs a paid Azure
   subscription (free and trial ones are refused) and an identity validation
   of GlassWork Enterprises Inc. Tauri calls `artifact-signing-cli` from
   `bundle.windows.signCommand`, with `AZURE_CLIENT_ID`, `AZURE_CLIENT_SECRET`
   and `AZURE_TENANT_ID` as secrets. It issues no EV certificates, and
   SmartScreen reputation builds with download history
   ([Microsoft: Artifact Signing FAQ](https://learn.microsoft.com/en-us/azure/artifact-signing/faq)).
2. **An OV or EV certificate from a certificate authority**, wired through
   `bundle.windows.signCommand` as the issuer documents. Tauri's thumbprint
   guide covers only OV certificates bought before June 1, 2023.

When restoring Windows release packaging, add a check in `release.yml` to fail on an
unsigned installer.

## Google OAuth built-in client (optional, not signing)

`GLASSWORK_GOOGLE_OAUTH_CLIENT_ID` / `GLASSWORK_GOOGLE_OAUTH_CLIENT_SECRET`
compile a default Google client into the binary. If used, keep them in the
same signing environment. Absent secrets only disable the built-in client;
bring-your-own still works.
