# GlassWork Privacy Policy

_Last updated: January 2, 2027. Effective January 2, 2027, the release date of v0.0.2-beta.4._

GlassWork is a desktop AI command center. The current release needs no GlassWork account: you use your own model-provider API keys, your own ChatGPT plan, or local models. This policy describes the data the current product handles. We do not sell personal data.

## Who we are

GlassWork is operated by GlassWork Enterprises Inc. ("GlassWork", "we", "us"). Contact: privacy@glasswork.app.

## Desktop data

The desktop app saves provider API keys and desktop connector secrets only in the operating system credential vault. On upgrade it imports previous encrypted credential files into the vault and removes the files after successful migration. It stores conversations, project settings, execution traces, trust policies, audit logs, and workspace state in the platform app-data directory:

- macOS: `~/Library/Application Support/com.glasswork.app/`
- Windows: `%APPDATA%\com.glasswork.app\`
- Linux: `~/.local/share/com.glasswork.app/`

Project files remain in the folders you select. Before GlassWork replaces one of your spreadsheets or text files, it keeps a copy of the old version in the app-data directory. Work you start without a project goes to `GlassWork/Scratchpad` in your Desktop folder. The desktop app does not sync local conversations or project files to GlassWork. Content leaves the device only when a feature requires it, such as a model request, web request, or connected service call.

Connected provider keys call the selected provider directly from the desktop app. Those providers receive the prompts and attachments included in the request and apply their own privacy terms. To check an API key you add, the app sends its provider one short, fixed test message with the key and none of your content. On a fresh profile, Grounded Research uses local retrieval by default. If you choose a remote embedding provider, the app sends the text needed to build its index to that provider.

If you choose **Continue with ChatGPT**, you sign in at OpenAI in your browser, and OpenAI sends the app your account identifier, your name, email address and profile picture, your permission to use your plan, and the tokens for the sign-in. It also issues an identifier for this copy of GlassWork. The app sends OpenAI (`auth.openai.com` and `api.openai.com`) an identifier it made for this device, the name GlassWork, and, when you run a model on the plan, the prompts, files' content and tool results in that request. OpenAI applies its own privacy terms and counts the requests against your plan. The refresh token stays in the operating system credential vault; the identifiers, your email address, plan permission and model list stay in `~/.glasswork/chatgpt.json`. The app does not keep your name or picture. Nothing about this sign-in goes to GlassWork. **Sign out** in Settings > Models asks OpenAI to cancel the sign-in and removes the token and your email address from the device; the app keeps three identifiers, for this device, this copy of GlassWork and your account, so that a later sign-in on this device is recognised. You can also disconnect GlassWork in ChatGPT's own settings.

If you choose **Connect OpenRouter**, you approve GlassWork at OpenRouter (`openrouter.ai`) in your browser. The address your browser opens gives OpenRouter the name GlassWork as a label for the key, a return address on your computer that only your computer can reach, and random values made for that one attempt. OpenRouter sends the app an API key for your account and your OpenRouter user ID. The key is saved in the operating system credential vault, like a key you paste, and the app does not keep the user ID or send a test message. Model requests then go to OpenRouter with that key and spend your OpenRouter credits, and OpenRouter and the model provider it chooses apply their own privacy terms. Nothing about this goes to GlassWork. Removing the key in Settings > Models deletes it from this device only; to stop the key itself, delete it on OpenRouter's keys page.

When the agent searches the web, it sends the search query to Brave Search (`search.brave.com`) and, if Brave returns nothing, to DuckDuckGo (`html.duckduckgo.com`, then `lite.duckduckgo.com`). The model writes the query, so it can contain words from your request or your files. If you set an `EXA_API_KEY`, the query goes to Exa (`api.exa.ai`) first. Web pages the agent opens receive ordinary requests from your computer.

Charts and PDF printing need a pinned Chromium build, about 180 MB, from Google's `storage.googleapis.com`. The first time GlassWork needs it, the app asks first and downloads nothing until you agree; until then, charts show as placeholders. The download goes to your cache folder and carries no content from your work.

## Telemetry, updates, and crash reports

The desktop app sends no analytics, usage events, or crash reports. It makes one automatic request, which carries no account, prompt, or file content: an update check against GitHub Releases (`github.com`) at launch and every four hours. During the beta, that check finds nothing to install: you download new beta versions from GitHub yourself. Once GlassWork publishes a full release, the app will download and install newer versions. GitHub sees ordinary request metadata, such as your IP address and the app version.

The model picker uses the model catalog bundled with the app. The current release does not download a catalog from `api.glasswork.app`.

If GlassWork crashes, it writes a crash report on your device. GlassWork never sends crash reports anywhere. Keep the full report local. If a short excerpt would help diagnose a bug, remove identifiers, file paths, and work content before you post it. Anything you post in a public GitHub issue is public.

## Account and hosted-service data

The current desktop release offers no GlassWork account sign-in and sends nothing to the GlassWork account service, even if an earlier build signed you in. If you create a GlassWork account, the hosted service may process:

- Account identity from WorkOS AuthKit, including email address, name, identity identifier, organization membership, and entitlement data.
- Hashed GlassWork API tokens and token metadata. The token-management endpoint stores only token hashes; the desktop sign-in handoff temporarily stores a short-lived plaintext token until its one-time code is exchanged or expires.
- Content-free product events such as app version, platform, selected surface, provider type, task status, and artifact counts, if a client sends them. The current desktop app sends none. The analytics endpoint rejects prompt, message, document, credential, token, and similar content fields.
- Authentication-security events, including email, IP address, device identifier, user agent, and timestamps, for abuse review and rate-limit forensics.
- Connector credentials and data when you explicitly connect or call an account-backed service. Connector secrets are encrypted before database storage.
- Prompts, payloads, results, and errors for cloud jobs when an account-backed workflow explicitly creates one.

The public website may record download metadata such as platform, asset, version, source, user agent, and timestamp.

## How we use data

We use data to:

- Authenticate accounts and provide requested desktop or hosted features.
- Route model and connector requests selected by the user.
- Maintain security, prevent abuse, diagnose failures, and support users.
- Measure content-free product operation and adoption.

We do not use customer prompts or project content to train models, and we do not use that content for advertising.

## Service providers

The current product relies on:

- **WorkOS AuthKit** for authentication, organizations, SSO, and directory-backed identity features.
- **GitHub** for releases, update checks, and issues.
- **Brave Search** and **DuckDuckGo** for the agent's web search, and **Exa** when you set an Exa API key.
- **Google**, whose `storage.googleapis.com` hosts the Chromium build the app downloads for charts and PDF printing.
- **GlassRouter**, which publishes the model catalog bundled with the desktop app.
- **Hugging Face**, which hosts the speech-to-text and EmbeddingGemma model files the app downloads when you turn those features on, and **Ollama**, which downloads the local models you choose.
- **Stripe** for payment processing through the hosted checkout flow, which the current release does not offer.
- **Model providers** you select with your own API keys.
- **OpenAI**, when you sign in with ChatGPT to use your own plan.
- **OpenRouter**, when you connect it or add its API key, and the model providers it sends your requests to.
- **Railway** for hosted-service infrastructure.
- **Neon-compatible Postgres** for GlassWork account and hosted-workflow data.
- **Connected service providers** when the user explicitly configures and calls a connector.

Each provider processes data under its own terms and only receives data needed for the selected feature.

## Retention and deletion

Local desktop data remains on the device until the user removes it. Provider keys remain in credential storage until removed, and a ChatGPT sign-in until you sign out or OpenAI ends it.

Hosted data is retained for account operation, security, support, and applicable legal obligations. Billing records may be retained by GlassRouter or Stripe where legally required.

The shipping desktop app does not currently expose a self-service account deletion or cloud-data export control. The internal `DELETE /api/account` route currently revokes GlassWork API tokens, deletes product events tied to the account, and tombstones the GlassWork user row; it does not by itself delete every record held by WorkOS, GlassRouter, Stripe, security logs, connector storage, or cloud jobs. See [GDPR_DELETION.md](GDPR_DELETION.md) for the implementation boundary.

Until an end-to-end deletion and export workflow is implemented and tested, users should send access, correction, export, restriction, objection, or deletion requests to privacy@glasswork.app. We will verify the requester and coordinate the applicable systems under the timelines required by law.

## Security

GlassWork uses operating-system credential storage for desktop secrets, encryption for hosted connector secrets, TLS for network transport, and repository secret scanning. No system is perfectly secure. Report suspected vulnerabilities privately, as [SECURITY.md](../../SECURITY.md) describes: through GitHub private vulnerability reporting or to security@glasswork.app.

## Children

GlassWork is not directed at children under 13, and we do not knowingly collect personal data from children under 13. Contact privacy@glasswork.app if you believe a child has provided data.

## Cookies

The desktop app does not use browser cookies. WorkOS AuthKit and hosted web flows may use session cookies required for authentication. GlassWork does not use third-party advertising cookies in the product.

## International rights

Depending on location, users may have rights to access, correct, delete, export, restrict, or object to processing and to complain to a data-protection authority. Contact privacy@glasswork.app to exercise those rights.

## Changes

We will post changes here. Material changes to data categories, processors, or purposes will receive notice as required by applicable law.

## Contact

privacy@glasswork.app
