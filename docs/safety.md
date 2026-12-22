# Safety

GlassWork protects you with approvals, traces and audit logs. It is not a
sandbox: the agent runs as you, on your computer, with your files and your
network. This page says what GlassWork checks, how, and where the checks stop.

## What GlassWork checks

Before a tool call runs, GlassWork sorts it into one of three outcomes:

- **Runs**: ordinary work inside your project folder.
- **Asks first**: GlassWork shows an approval card with the tool, its target
  and its inputs, and waits for you.
- **Always refused**: the floor below. No setting turns it off.

### Asks first

Every shell command and Python script requires approval for that exact call in Default, AcceptEdits, Auto and Bypass, including reads, builds and tests. DontAsk refuses raw execution; Plan does not expose it. Tool-name grants and command allowlists cannot skip this requirement.

With Auto-apply off (Ask-first), GlassWork also asks before spreadsheet writes, connector calls, and bounded file tools that read or edit outside the project folder. An unknown command still needs raw-execution approval; a Read classification is not a promise about what its code does.

Some files outside the project folder stay readable without asking, because
you gave them to the run: files you attach in the conversation, on this
message or an earlier one, the file open in Workbench and the version its
conversation saved beside it, folders you added to the project, GlassWork's
own app files, and the previews tools write to a `glasswork` folder in the
system temp directory. For bounded file tools, an approved call can grant later reads of its named paths for the same run. A folder grant covers reads inside that folder. A read grant does not authorize writes, and it never skips raw-execution consent.

If you edit an approval without configured hooks, only the edited call's validated paths are granted. With hooks configured, changed input is refused and must go through a fresh ordinary call; the refusal grants nothing.

### Always refused

In every mode, Auto included, GlassWork refuses to read or write:

- credential folders in your home directory, such as `~/.ssh`, `~/.aws`,
  `~/.gnupg` and GlassWork's own key store `~/.glasswork`;
- key and secret files anywhere, such as `.env`, `id_rsa`, `.netrc` and
  `.pem` or `.key` files;
- credential stores, such as the macOS keychain through `security
  find-generic-password`.

[Configuration](configuration.md#file-access) lists every entry.

### Web fetches

The agent's own web tools follow the project's web policy: the open web
minus blocked domains, or approved domains only. They cover fetching a page,
web research, downloading a data file, and the agent adding a web page as a
Grounded Research source.

They also never reach your computer or your local network: `localhost`,
`127.0.0.1`, private addresses such as `10.x` and `192.168.x`, and the cloud
metadata address `169.254.169.254`. GlassWork checks the address in the link,
every address a name resolves to, and every redirect. Only a host you list
yourself opens that door: a project that lists such a host in its approved
domains, such as its own `localhost` dev server, or a host in your Trusted
Sources, can still reach it. A host the agent names, or a web page the agent
added as a source, never does.

The headless browser that draws charts and prints the agent's HTML to PDF
reaches no network at all: it resolves no name or address, so a page can
only use what it carries inline.

## Auto mode

Auto-apply on is the default outside Code mode. Bounded tools keep their existing Auto permissions, but every raw shell command and Python script still asks. So does every connector call that may change or send something, such as an email or an issue; a connector's reads run without asking when the server marks them read-only. Workbook access outside the run's scope also asks. The protected-file floor remains active.

Code mode with Auto-apply on keeps edits inside the project folder automatic. Every shell command or Python script asks, and bounded reads or edits outside the project folder still ask.

Plan mode offers read-only tools only.

## How GlassWork checks

| What | Checked by | What that means |
|---|---|---|
| File tools: inspect, search, edit, documents | The path they name, after resolving `..` and symlinks | A link inside the project that points outside counts as outside |
| Shell commands and Python scripts | Per-call consent and protected names in command text | Approval does not confine what the program actually does |
| The agent's web tools | The address, and what a name resolves to | Shell and Python network traffic is not covered |
| Charts and PDF printing | The browser resolves nothing | Pages must carry their images and fonts inline |

## What GlassWork records

Every tool call, its input, its result and each approval decision appear in
the run's timeline in Workroom. GlassWork also writes each trust decision to
an audit log in its local database. Nothing leaves your computer for this.

## Known limits

- **Command-text checks can be fooled.** A command that builds a path or an
  option at run time, decodes a script, or runs a script file can do what
  its text hides.
- **Approval does not restrict what a script can read.** A command or
  script can read any file you can, such as `cat ~/Documents/payroll.csv` or
  Python's `open()`. Only the always-refused floor applies to their text,
  and the command's working folder is the one path GlassWork checks.
- **Some ways to publish or send are not recognized.** `gh issue create`,
  `gh pr create`, `gh gist create`, `gh release upload` and AppleScript that
  sends mail (`osascript`) require raw-execution approval even if the command classifier does not recognize their effects.
- **Shell and Python networking bypass the web policy.** After execution approval, a script can reach addresses outside that policy, including the local network.
- **It is not process isolation.** Programs run as you and read what their
  own code opens: `ssh` reads your key during `git push`. Commands inherit
  your environment variables, except that the shell removes secret-shaped
  ones (such as `OPENAI_API_KEY`) in every run. Scripts the `python` tool
  runs still inherit them.
- **Auto still asks before raw execution.** Review both the exact code in its card and the run trace afterwards.
- **A proxy resolves names itself.** Behind an HTTP proxy, GlassWork checks
  the proxy's address, and the proxy decides where a name goes.
- **Model providers and connectors are yours to choose.** The web policy
  does not apply to the model providers or the MCP connectors you configure.
- **Windows and Linux are in beta.** PowerShell uploads, such as
  `Invoke-WebRequest -Method Post`, do not ask first.
