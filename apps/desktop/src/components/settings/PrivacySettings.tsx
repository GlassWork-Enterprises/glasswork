import type { ReactNode } from 'react';
import { ExternalLink } from 'lucide-react';
import { Button } from '@/components/ui/button';
import { openFullPrivacyPolicy } from '@/lib/privacyPolicy';

const CONTACT = 'privacy@glasswork.app';

function Part({ title, children }: { title: string; children: ReactNode }) {
  return (
    <section className="space-y-2">
      <h4 className="text-sm font-medium text-foreground">{title}</h4>
      {children}
    </section>
  );
}

/**
 * Settings > Privacy: the short privacy policy, which every ChatGPT sign-in
 * links. It says what `docs/legal/PRIVACY.md` says, in fewer words, and
 * carries the same dates (PrivacySettings.test.tsx). Change both together,
 * and only to what the code does.
 */
export function PrivacySettings() {
  return (
    <div className="space-y-5 text-sm text-foreground-secondary" data-testid="privacy-settings">
      <div>
        <h3 className="text-lg font-medium text-foreground">Privacy policy</h3>
        <p className="mt-1">Last updated: January 2, 2027. Effective December 21, 2026.</p>
      </div>
      <p>
        GlassWork is made by GlassWork Enterprises Inc. This is a short version of our privacy policy, for the app on
        your computer.
      </p>

      <Part title="What stays on your computer">
        <p>
          Your conversations, projects, settings and files stay on your computer, apart from what the next section
          lists. The app needs no GlassWork account and sends none of them to us. API keys and sign-in tokens are
          saved in your system&apos;s credential vault.
        </p>
      </Part>

      <Part title="What the app sends, and to whom">
        <ul className="list-disc space-y-1.5 pl-5">
          <li>
            <strong className="font-medium text-foreground">AI models:</strong> your prompts, and the files and results
            a request uses, go to the model provider you choose. Saving an API key sends that provider one short test
            message. Models you run with Ollama work on your computer.
          </li>
          <li>
            <strong className="font-medium text-foreground">Web search:</strong> the agent&apos;s searches go to Brave
            Search, and to DuckDuckGo if Brave finds nothing. If you set an Exa API key, they go to Exa first. Websites
            the agent opens see a visit from your computer.
          </li>
          <li>
            <strong className="font-medium text-foreground">Services you connect:</strong> a connector sends its
            service what your request needs.
          </li>
          <li>
            <strong className="font-medium text-foreground">Downloads:</strong> charts and PDF printing need a browser
            engine from Google, and the app asks you first. Voice and search models come from Hugging Face, and local
            models from Ollama, when you ask for them.
          </li>
          <li>
            <strong className="font-medium text-foreground">Updates:</strong> the app asks GitHub (github.com) about
            new versions at launch and every four hours. GitHub sees your IP address and the app&apos;s version, and
            none of your work.
          </li>
        </ul>
        <p>Each company handles what it receives under its own privacy terms.</p>
      </Part>

      <Part title="Sign in with ChatGPT">
        <p>
          You sign in at OpenAI in your browser, and the app sends OpenAI an ID it made for your computer. OpenAI
          sends the app your name, email address, profile picture and account ID, an ID for your copy of GlassWork,
          and whether GlassWork may use your plan. The app doesn&apos;t keep your name or picture. When you use a
          model on your plan, your request goes to OpenAI, with the files and results it uses. Nothing about this
          sign-in comes to us.
        </p>
        <p>
          Signing out in Settings &gt; Models asks OpenAI to cancel the sign-in, and removes its token and your email
          address from your computer. The app keeps the IDs for your computer, your copy of GlassWork and your ChatGPT
          account, so that it recognizes you if you sign in again. You can also remove GlassWork&apos;s access in
          ChatGPT&apos;s settings.
        </p>
      </Part>

      <Part title="Connect OpenRouter">
        <p>
          You approve GlassWork at OpenRouter in your browser. OpenRouter learns the app&apos;s name and an address on
          your computer that only your computer can reach. It sends the app an API key for your account and your
          OpenRouter user ID, which the app doesn&apos;t keep. Nothing about this comes to us.
        </p>
        <p>
          The key is saved like any other API key. Removing it in Settings &gt; Models deletes it from your computer
          only: to stop the key itself, delete it on OpenRouter&apos;s keys page.
        </p>
      </Part>

      <Part title="What we collect">
        <p>
          The app sends us no analytics or crash reports. Crash reports stay on your computer unless you share one. We
          don&apos;t sell personal data, and we don&apos;t use your prompts or files for advertising or to train
          models.
        </p>
      </Part>

      <Part title="Your choices">
        <p>
          Your data stays until you delete it. You can delete conversations in the app, and remove API keys or sign out
          of ChatGPT in Settings &gt; Models. Your project files stay in the folders you chose.
        </p>
        <p>
          GlassWork is not meant for children under 13. To ask about your data, or to use your privacy rights, email{' '}
          <span className="select-text text-foreground">{CONTACT}</span>.
        </p>
      </Part>

      <Button type="button" variant="outline" size="sm" onClick={openFullPrivacyPolicy}>
        Read the full privacy policy
        <ExternalLink className="ml-2 h-3.5 w-3.5" aria-hidden />
      </Button>
    </div>
  );
}
