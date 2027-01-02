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

Every shell command and Python script requires approval for that exact call in Default, AcceptEdits and Auto, including reads, builds and tests. DontAsk refuses raw execution; Plan does not expose it. Tool-name grants and command allowlists cannot skip this requirement.

In Code mode the agent can also start a program that keeps running, such as a preview server. Starting one asks exactly as running a command does, and the card adds "This keeps running until you stop it." Checking or stopping a program does not ask: neither runs a new command, each reaches only programs started in the same thread, and GlassWork refuses either one if the call carries a command.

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

File tools can read a repository's `.git` folder and never change it.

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

Code mode with Auto-apply on keeps edits inside the project folder automatic. Every shell command asks, starting a program that keeps running included, and bounded reads or edits outside the project folder still ask. Checking or stopping a program that thread started does not.

Plan mode offers read-only tools only.

## Programs that keep running

A program the Code agent starts stays up after the run ends, so you can look at it. The thread shows one line for it with Stop, and with Open when its output names an address on this computer (`localhost`, `127.0.0.1` or `[::1]`) with a port. Open uses your default browser, and only when you click it.

- A thread can have three running at once. A fourth is refused.
- It stops when you press Stop on its line, stop the run that started it, delete or archive its thread, or quit GlassWork. Everything it started stops with it.
- GlassWork keeps the last 256 KB of what it printed, in memory only.
- After a crash on macOS or Linux, the next launch names any program still running and offers to stop it. It recognizes a program by its process id together with its start time, so it never stops another program that was given the same id. On Windows the programs end with GlassWork, even in a crash.

## With the window closed

On macOS 14.6 and later, closing the window while GlassWork works hides it, and the work goes on. Work is a live agent run, a program the Code agent left running, or a terminal with a program in the foreground. GlassWork asks the first time. With no work going on, closing the window quits, as it does on an older macOS, on Windows and on Linux.

- **Nothing is approved for you.** A step that needs approval waits. Its five minutes do not run while the window is hidden, and start again in full when you open it. If you do not answer then, the step is refused.
- **A card survives its window.** If the window reloads, the run goes on and the same approval card comes back. The first answer to a card counts, a second changes nothing, and a reload never answers one.
- **The Dock icon shows what goes on**: the number of runs waiting for your approval, a dot while work goes on, or a tick when all of it has ended. Click the icon to open the window, on the thread that waits if there is one.
- **Cmd+Q asks before it stops work.** GlassWork cannot hold Quit in the Dock menu, logging out, or shutting down or restarting the Mac: those stop the work without asking, and the next launch marks its runs as failed.
- **The Mac stays awake while a run works**, with the window open or closed, but not while every run waits for you. Closing the lid still puts it to sleep, and the work stops until it wakes.

Settings > General > Keep working when I close the window turns all of this off.

### Updating while GlassWork works

On every platform, **Update** restarts GlassWork at once when nothing goes on. With work going on it asks first: update when the work has finished, update now and stop it, or cancel.

- **Update when finished** waits until no work has gone on, and you have not typed or clicked, for ten seconds. A run waiting for your approval still counts as work. Click the button again to cancel.
- **Unsent text comes back.** What was in a message box is there again. Messages queued for a run come back above the message box, marked as saved from before the update, and are sent only when you send them. Attachments do not come back.
- That text is kept in one file in GlassWork's data folder, `unsent-after-update.json`, which is removed when GlassWork next opens and takes it back.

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
- **A program can detach itself.** On macOS and Linux, a program that
  moves itself into a session of its own (`setsid`, or a daemon) is no longer
  part of what Stop ends.
- **Auto still asks before raw execution.** Review both the exact code in its card and the run trace afterwards.
- **A proxy resolves names itself.** Behind an HTTP proxy, GlassWork checks
  the proxy's address, and the proxy decides where a name goes.
- **Model providers and connectors are yours to choose.** The web policy
  does not apply to the model providers or the MCP connectors you configure.
- **A ChatGPT sign-in can spend your plan.** GlassWork sends its tokens only
  to OpenAI's own servers, and never to a tool, a script or a connector. While
  you are signed in, any run you start on a ChatGPT plan model counts against
  the plan.
- **Windows and Linux are in beta.** PowerShell uploads, such as
  `Invoke-WebRequest -Method Post`, do not ask first.
