# Release notes

User-visible changes, newest first. There is no changelog elsewhere: releases
are cut by `.github/workflows/release.yml`, which ships a fixed `releaseBody`,
so the entry for the version being cut is the text to paste into the GitHub
release.

## Next version — unreleased

- **Run on a copy always says what the run left there.** A run that failed or
  that you stopped now lists its changed files for review, as a finished one
  did, and the list is there again after a restart. A copy with no changes is
  removed when you press Stop, too.
- Flashcards and mind maps still show as cards after a restart. They came back
  as raw text.

## v0.0.2-beta.4 — unreleased

- **Use your ChatGPT plan.** Settings > Models > Continue with ChatGPT signs
  in with your own Plus or Pro plan, with no API key. Its models appear in the
  model picker, and requests go to OpenAI and count against your plan's
  limits. At the limit the run stops and says so; GlassWork never switches to
  an API key.
- **Sign in with ChatGPT on first launch.** A new install offers it first,
  with your own API keys (Settings > Models) and a local model as the other
  choices. A new install that finds Ollama models now asks instead of picking
  one. Settings > Models and the model picker have the same sign-in. Settings >
  Models also lists your local models, and tests each key you save and says if
  the provider refuses it. A message sent with no model connected offers the
  same choices and keeps your draft.
- **Connect OpenRouter without copying a key.** Approve GlassWork in your
  browser, and the app saves the key OpenRouter sends in your system's
  credential vault. Runs spend your OpenRouter credits, and you can set a
  limit on OpenRouter's page. It is on the first-launch screen, in Settings >
  Models, in the model picker, and beside a message sent with no model.
  GlassWork asks before it replaces a saved key.
- **Settings has a Privacy tab.** It is a short version of the privacy policy:
  what stays on your computer, and what goes to whom. Every ChatGPT sign-in
  links to it.
- **Updating no longer cuts off running work without asking.** If an agent or
  a program is still running, **Update** asks whether to update when it has
  finished, update now, or cancel.
- **Unsent messages survive an update.** Text in a message box is there again
  after the restart. Messages queued for a run come back above the message box
  for you to send or remove; none is sent on its own. Attachments are not kept.
- **Preview files in Workroom.** Browse a workbook, PDF, document or slide deck
  in the Output panel. Open it in Workbench to edit with the conversation
  alongside it. You can move the floating chat out of the way.
- **Move Workbench tabs between windows.** Drag a tab out to open its own
  window, group tabs in that window, or return them to Workbench.
- **Hold Space to dictate** in Workroom, Chat or Workbench. Release to insert
  the text, then review it before sending. A quick tap still types a space.
  Whisper Small English is available as a local dictation option.
- **Choose how long a model thinks.** The Effort menu appears for supported
  models and remembers your choice for each one.
- **Claude replies with thinking** now work when shortening a conversation
  and across tool calls.
- **Safer text edits.** GlassWork keeps the previous version and stops if
  another app changed the file since the agent read it.
- **API key protection.** GlassWork checks for stored credentials without
  keeping a plaintext copy of the keys in its redaction cache.

## v0.0.2-beta.3 — January 2, 2027

- **CSV exports keep every row.** Exporting a sheet to CSV, or saving a CSV
  over its original, stopped after 2,000 rows without saying so. Every row is
  now written, and an export that comes up short fails and leaves the existing
  file as it was. If you saved a CSV of more than 2,000 rows over its original
  in an earlier version, check that file and restore it from a backup.
- **The agent cannot change a project's `.git` folder with its file tools.**
  They can still read it, and git commands still change it. GlassWork's own
  Git calls no longer run programs that a project's Git settings name.
- **A refused spreadsheet entry stays out of other sheets.** If you switched
  sheets or workbooks before an edit was refused, its text could land in the
  sheet then showing. GlassWork now names the text, the cell and the sheet
  instead.
- Typing right after Enter, Backspace or a multi-line paste in a Word document
  no longer lands in the wrong paragraph on a Mac.
- GlassWork no longer refuses to open after a restart because another program
  has the process number it used before. A real second copy is still refused.
- **Mac beta.** To install it by hand, download the signed DMG and replace the
  app in Applications. Intel and Ventura runtime acceptance remains
  outstanding, and Windows and Linux will follow later.

## v0.0.2-beta.2 — January 1, 2027

- **File search reads documents.** It searches the text of Word, Excel,
  PowerPoint and PDF files, says which page, slide, row or paragraph matched,
  and lists what it could not search. Scanned PDFs are listed, not read.
- **Current models for every provider.** The list adds this year's releases,
  including Claude Fable 5.2 and Opus 5.6 and OpenAI's Astra 6.2, and drops
  models their providers have retired. Prices, limits and defaults now all
  come from GlassRouter's list, so a new model works without an app change
  to recognize its name.
- A damaged `.xls`, `.xlsb` or `.ods` file is less likely to crash the app.
  Old `.xls` workbooks with shared formulas now import. Editable imports of
  `.xls` or `.xlsb` workbooks with unsupported array or unresolved shared
  formulas require saving as `.xlsx` first.
- **Approvals show the whole action.** A long command shows its start and
  end, expands in full, and is checked for risky text throughout. In
  Workbench, Enter and Space now press Approve or Deny.
- **Auto asks before a connector sends or changes something.** Calls a
  connector marks as read-only still run. Connectors that mark nothing ask
  every time.
- **Terminals keep their screen and history.** Reloading the window or
  changing a setting no longer empties a terminal, for as long as its shell
  runs. Nothing is written to disk, and quitting GlassWork ends it.
- **Workbook queries cannot change the workbook.** `PRAGMA` is refused; use
  `DESCRIBE` or `SHOW`.
- **Local MCP servers no longer see your environment.** They get the basics
  plus the variables you set on the connector. If a server needs
  `HTTPS_PROXY` or another variable, add it there.
- The audit log hides API keys and other secrets it recognizes in new
  entries. Older entries are unchanged.
- A crash or a damaged file no longer erases API keys saved outside the
  system keychain. GlassWork keeps the damaged file and logs the problem.
- Very long command output keeps its first and last 2 MiB and says how much
  was dropped, so it cannot use up memory.
- Buttons use dark text on the accent color, which is easier to read.
- `https` links in messages open in your browser and show the real site name.
- **Grounded Research follows your app model by default.** Choose **Use my
  app model** in the research model picker to restore that preference for the
  open task or, with no task open, for new research tasks. Opening older tasks
  preserves their saved OpenRouter model selections.
- **Code programs can keep running.** A Code run can start a managed
  program such as a preview server. The thread shows its output and offers
  a Stop action. When GlassWork opens after an unexpected exit, it names
  recovered programs still running and lets you choose whether to stop them.
- **Work goes on when you close the window (macOS 14.6 and later).** While an
  agent run or a program is going, closing the window hides it, after asking
  the first time. The Dock icon shows how many runs wait for your approval,
  a dot while work goes on and a tick when it is done; click it to open the
  window. An approval waits until you are back, and is never given for you.
  Cmd+Q now asks before it stops work. The Mac does not go to sleep on its
  own while a run works. Turn it off in Settings > General.
- **A reload no longer loses a run.** When the window reloads, or opens late,
  the runs that are going show again with their activity so far, and so does
  an approval that waits. You can answer it, and the first answer counts.
- **Terminal output and history.** The updated terminal renderer and
  bounded flow control keep output responsive without dropping bytes when
  the renderer falls behind.
- **More reliable spreadsheet saves.** Structural edits preserve absolute
  named ranges, exports refuse conflicting Excel table headers rather than
  writing a damaged workbook, filtered-out rows stay hidden in the grid,
  and workbook discovery survives compatible LibreOffice Calc re-saves.
- **Formula fixes.** Recalculation preserves parentheses and error types;
  corrected formula results cover additional IronCalc calculation cases.
- **Less work on each spreadsheet edit.** Edits update the changed formula
  and dependency rows, and unnecessary database indexes are no longer kept.
- **Less work when editing documents or navigating slides.** The DOCX reader receives raw
  bytes, and ribbon edits redraw only affected paragraphs. Moving between
  PowerPoint slides no longer reopens the file for every slide.
- Workbench explains when the PDF reader is unavailable at import.
- Agent runs report unfinished steps rather than silently claiming success,
  and keep a drafted answer if a follow-up returns nothing.
- Three published `serde_json` security advisories are addressed by the
  dependency update to 1.0.157.
- **An Update button when a new version is ready.** GlassWork downloads new
  versions in the background, then shows **Update** in the title bar; click it
  to relaunch into the new one. **Settings** shows whether you are up to date
  and can check now.
- **Mac beta.** To install it by hand, download the signed DMG and replace the
  app in Applications. Intel and Ventura runtime
  acceptance remains outstanding, and Windows and Linux will follow later.

## v0.0.1-beta.2 — December 21, 2026

The first public beta, [on GitHub Releases](https://github.com/GlassWork-Enterprises/glasswork/releases/tag/v0.0.1-beta.2). Everything under v0.0.1 below ships in it. It is for Apple Silicon Macs: the universal installer includes Intel and requires macOS 13 or newer, but Intel and Ventura are not yet verified. Windows and Linux will follow in later releases.

- Text copied from other Mac apps pastes into GlassWork.
- Pasting after a spreadsheet Cut that is no longer current does not move
  the old source cells.
- Install it by hand. During the beta the app does not install new
  versions: download each one and replace the app in Applications.

## v0.0.1 — research preview

Versions restart at 0.0.1 for the public research preview; 1.0.0 is reserved for a stable product. Builds numbered 1.1.x were private test drafts and were never published. Install 0.0.1 over a 1.1.x build by hand.

### Bring your own model

- **No account needed.** GlassWork runs on your own model-provider API key
  or on local models through Ollama. Credit purchases, the starter credit
  grant and GlassWork Pro are gone from the app.
- **Connect a model on first launch.** Until a model works, GlassWork opens
  on Connect a model. Paste a provider API key (GlassWork sends one short
  test message and saves the key only if the provider answers), or pick a
  model from Ollama on your computer. If GlassWork already finds a saved key
  or an Ollama model, it skips the screen and uses that model.
- **Every surface checks for a model before it runs.** Workroom, Workbench
  and Chat send nothing when no model is connected. They keep your message
  and prompt you to connect a model.
- **Manage keys in Settings > Models.** Remove a stored key with its trash
  button. After Skip for now, saving a key makes that provider's default
  model your default and says which.
- **Clear provider errors.** When a provider refuses a request, GlassWork
  names the one thing to fix (add credit or raise a spend limit, check the
  key, or check the key's access) and does not resend the request.
- **Confirmations wait for you.** Deleting a project, thread, document,
  source or key, and reversing a spreadsheet change, now waits for your
  answer in a native dialog. Earlier builds ran these actions without
  asking.

### Safety

- In Ask-first mode and in Code mode, GlassWork now asks before a file tool
  reads outside your project, and before uploads with curl or wget, gh api
  writes and Python scripts that send email. It sees through wrappers such
  as `sudo`, `env`, `bash -l -c`, `xargs` and `git -C <dir>`. Files you
  attached, the file open in Workbench and your project folders stay
  readable without a prompt.
- The agent's web tools no longer reach localhost, your local network or
  the cloud metadata address, including through redirects and hostnames
  that resolve there. Hosts you list in the project's approved domains or
  in Trusted Sources are exempt.
- Logs and crash reports redact API keys and tokens before they reach disk.
- The new Safety page (`docs/safety.md`) explains what GlassWork checks,
  what Auto mode skips and where the checks stop. GlassWork is not a
  sandbox: shell and Python commands are judged by their text.

### Spreadsheet fidelity

- **Named ranges calculate.** `=SUM(Revenue)` shows the right number when a
  workbook opens and after every edit, instead of `#NAME?`. Names GlassWork
  cannot calculate keep the result Excel saved and are flagged.
- **Deleting rows or columns shrinks ranges as Excel does.** `=SUM(A1:A3)`
  with row 3 deleted reads `=SUM(A1:A2)`; it used to break to `#VALUE!`.
- **Renaming a sheet updates every reference the file keeps:** defined
  names, validation and conditional-format rules, hyperlinks, chart series,
  table formulas, pivot sources and cell links. References to a deleted
  sheet read `#REF!`, as in Excel.
- **Saved files stay readable.** Text with control characters is saved the
  way Excel saves it, and files from earlier builds that other apps
  rejected are repaired on the next edit.
- **Untouched cells keep their formatting.** Rich text, imported charts
  whose ranges only moved, and notes you add are all saved in place.
  Source citations are saved as Excel notes.
- **Export messages say what happened.** A save says "Lossless" only when
  nothing was repaired, redrawn or left out; otherwise it lists each part.
- TODAY() and NOW() use your computer's time zone.
- Checking an edited workbook against the original now follows inserted
  and deleted rows and columns and renamed sheets.
- Workbooks that would expand past 512 MiB are refused before GlassWork
  reads them, on every import path.
- Saved workbooks no longer record the path of GlassWork's working copy,
  which included your user name.

### Crash reports

- If GlassWork crashes, it saves a plain-text report on your computer and
  tells you the next time it opens, with buttons to start a GitHub bug
  report and to show the file. Nothing is uploaded. Settings > Feedback > Crash
  reports lists, shows and deletes them. Keep the full report local;
  only share a short excerpt after removing sensitive details.
- An agent run that hits an internal error now ends as failed instead of
  spinning.

### Releases and platforms

- **macOS:** releases are signed with Developer ID and notarized by Apple,
  and target macOS 13 (Ventura) or newer. This beta uses a manual DMG
  download. The regular release workflow additionally verifies updater
  signatures before publishing.
- **Windows and Linux:** not included in this preview.
- **Licenses:** Settings > Third-party licenses opens the full list of
  bundled software with every license text. Model downloads link their
  license; EmbeddingGemma links the Gemma Terms of Use.
- **Security updates:** zip 9 and quick-xml 0.41 fix five published
  advisories. `SECURITY.md` explains how to report a vulnerability.

### Agent tool recovery

- Workroom previews and agent text reads now keep only the requested prefix in memory while validating the whole file. A local 128 MiB text-file check returned the same 512 KiB preview and reduced peak process memory from 131 MiB to 2.7 MiB.
- Spreadsheet audits honor the requested sheet and reject unsupported filters instead of silently inspecting a different scope. Query failures explain single-statement SQL and safe date/number conversion; malformed edits identify misplaced operations before applying changes.
- Document tools explain which successful edit receipt supplies the current revision, allowing inspection to resume without losing unsaved edits. Command, connector, source-ingestion and output-selection errors explain recovery and possible partial effects.
- Regression coverage replays the October 16 spreadsheet failures, checks audit scope, and verifies document recovery through the SDK and host traces. The review found that successful calls could silently ignore scope; descriptions were shortened to retain the existing tool-context budgets.


### Word documents

- **Find and replace.** Home > Find replaces the current match or every
  match in the body; Enter replaces one match. Replace All warns when it
  moves a footnote, endnote or comment mark.
- **Text.** The Home tab sets the font, size, colour, highlight,
  superscript and subscript of the selected text. You can type next to a
  footnote mark or a picture and in headers, Shift+Enter starts a new line
  in the same paragraph, and Tab or Increase Indent moves a list item down a
  level. Typing, deleting, cutting or pasting over a selection that spans
  paragraphs replaces it as Word does.
- **Paste and undo.** Pasting keeps bold, italic, underline and
  strikethrough. Undo and Redo on the Home tab step through this session's
  saves to your working copy, and Version history shows those saves as one
  entry with a count.
- **Paragraphs and layout.** You can set a paragraph's indents, spacing and
  line spacing. Layout > Breaks inserts page, column and section breaks, and
  Ctrl+Enter inserts a page break. Page setup can apply to one section.
- **Fields, headers and footers.** Insert > Field adds a date, a document
  property or a cross-reference to a bookmark. Each section's default,
  first-page and even-page header or footer can hold lines of text, "Page X
  of Y" and a logo.
- **Tables and pictures.** The Layout tab inserts and deletes table rows and
  columns, merges and splits cells, repeats header rows and deletes tables.
  Layout > Picture resizes, describes, moves or replaces any picture in the
  body.
- **Track changes.** While tracking, new footnotes, endnotes, pictures,
  picture changes and tables are recorded as tracked changes, as Word
  records them. Link stays off while tracking. Tracked changes are coloured
  by author.
- **Limits up front.** The reader says before you edit what it will refuse
  to change, such as a header that holds more than text and a page number.
  It refuses encrypted documents and old `.doc` files by name. Editing a
  digitally signed document warns that the edit breaks the signature;
  GlassWork does not check signatures.
- **Saving while you type.** Undo during a typing save no longer reloads
  the page and brings the undone text back. A slow save no longer reports
  the file as changed outside GlassWork and stops your typing. Cmd+Z takes
  back a whole typed word even when a save lands mid-word. Undo after Enter
  takes effect at the key: keys pressed while it runs say "Wait for the
  undo to finish." instead of being saved and undone in its place. Keys
  typed while the pages redraw land in the new pages, a ribbon command
  waits for the typing save before it runs, and "Saved" stays up after the
  pages redraw.
- **Line breaks from other apps.** A carriage return some apps write inside
  a paragraph (`w:cr`) now shows as a line break, as in LibreOffice. It
  showed nothing and joined the two lines. You can type, delete and press
  Enter on either side of it; before, the edit failed and the page reloaded.
- **Characters Word cannot open.** Agent edits refuse text holding a
  control character that a Word file cannot hold, before writing anything.
  They also refuse a carriage return, which Word and LibreOffice show and
  save as a space; send a line break instead. Before, such a file saved and
  reported success but LibreOffice could not open it.

### PDFs

- **Edit history.** In the PDF reader, Undo and Redo step through your
  edits, and Revert to original reopens the file you started from; your
  edited version stays saved. GlassWork keeps no undo history for
  password-protected or very large PDFs.
- **Comments, text and forms.** You can re-word or delete a comment and add
  a line of text to a page. The form panel fills drop-down lists, list boxes
  and radio-button groups, and warns when Adobe Reader may show the filled
  form differently, as with XFA forms.
- **Password-protected PDFs** open once you type the password in the
  reader. GlassWork does not save it, and the agent's tools never take one.
- On a rotated page, text selection, links, comments and highlights now sit
  where the page shows them, and a note lands where you click.
- GlassWork refuses a PDF with a damaged page instead of opening only the
  pages before it.
- **Agent edits.** The agent edits PDFs in the same open, edit, check and
  save steps it uses for Word documents, and saves each result as a new file
  beside the original. It can also delete, reorder, insert and crop pages;
  fill drop-down, list and radio fields; flatten a form; remove or change
  comments; add text watermarks and image stamps; and save a page's
  pictures.
- **Redaction.** The agent's redaction removes the text and pictures inside
  the chosen areas instead of covering them, rebuilds the file and checks
  the result three ways. It delivers only a redaction that passes all three
  and refuses an object that crosses an area's edge. Most PDFs exported from
  Word or LibreOffice cannot pass these checks yet.
- **PDF from HTML** refuses a page that prints blank, and reports fonts it
  could not embed, a file over 10 MB and links lost in printing.

### Slides

- **Slides and layouts.** Home > Slides inserts a slide from a layout and
  duplicates, moves or deletes slides. Layout > Reset slide makes a moved
  placeholder follow its layout again.
- **Objects.** The Insert tab adds text boxes, shapes, PNG or JPEG pictures,
  tables and charts. Home > Font sets bold, italic, colour and alignment,
  and Home > Arrange moves an object in front of or behind others. You can
  type in a table cell and add speaker notes to a slide that has none.
- **Charts.** Insert > Chart draws a column, bar, line or pie chart from
  cells you paste, and the deck keeps the data so you can edit it later.
  GlassWork draws the chart as shapes, so other apps see a group of shapes,
  not a chart they can edit.
- **Staged edits.** Most edits wait until you apply them together, and Undo
  and Redo step through the applied batches.
- **Export PDF.** File > Export PDF prints every slide as the preview draws
  it, through Chromium (downloaded once on first use). It is GlassWork's
  rendering, not PowerPoint's. Unless you tick Allow gaps, it refuses a deck
  with objects it would print as placeholder boxes.
- **Checks.** Review > Checks keeps checks in the deck, such as "Slides have
  titles" or "Text fits its box", and runs them again after each edit.
  Review > Check layout compares the preview's line widths with Chromium's.
- **Preview.** The preview now draws tables, groups, slide backgrounds,
  layout and master artwork, bullets and line spacing, colours text through
  the theme, and shows PowerPoint review comments, read-only.
- Text that inherits its size, such as a title the slide master sizes,
  shows its real size and where it comes from in the font-size box, and you
  can set it to that size.
- **Blank presentation.** Workbench Add Sources > Blank presentation creates
  a one-slide 16:9 deck.
- **Agent edits.** The agent edits decks in the same open, edit, check and
  save steps it uses for Word documents. It can also insert, duplicate, move
  and delete slides and add tables and charts.

### Spreadsheets

- **Inserted and deleted rows keep their anchors.** Saving a workbook in
  place after inserting or deleting rows or columns now moves its merged
  cells, conditional formatting, data validation, hyperlinks and notes with
  their cells, the way Excel does after each edit. Before, they stayed at
  their old positions while the save still reported a lossless export.
  Anything the save cannot move safely stays where it was and is named:
  rules whose formulas point at cells, filters, pictures, pivot tables and
  charts GlassWork does not model on the moved sheet, and defined names,
  print ranges, pivot sources, other sheets' rules and links, controls,
  text boxes and linked pictures that show cells, and table formulas that
  point at the moved cells. The agent's export result lists each one, and the export message
  counts them by kind and names the first few; the save notice in Workbench
  does not show the list yet. An edit that moves an Excel table's range, or
  cells its formulas use, or a range the save cannot read, asks before the
  workbook is rebuilt and says what the rebuilt file loses; a table the edit
  does not touch no longer stops an in-place save.
- **Copied formulas over whole columns.** Importing a workbook whose copied
  formulas use whole columns or rows, such as `=SUM(A:A)` filled right, now
  gives each copy its own column (`=SUM(B:B)`, and so on), as Excel does.
  Before, every copy kept the first column.

### Agent work

- **Output files.** A run that you stop, that fails, or that ends without
  choosing its output files shows every file it saved as file chips, and
  continuing it reads every saved file. Runs from v1.1.12 and v1.1.13 that
  lost their chips this way show them again.
- **One row per stop.** A run you stop reopens as "Run stopped", not also as "Run
  failed", and a run its turn limit or budget cap stopped shows that stop once
  instead of twice.
- **Closing the window during a run asks first.** Closing GlassWork's window while an
  agent run is working asks "Quit GlassWork?" (Quit or Keep Running); quitting stops
  the run and records it as failed. On macOS, Cmd+Q, the app menu's Quit and the
  Dock's Quit cannot be intercepted yet: they quit without asking. The title bar's
  relaunch-to-update button, and on Windows an update GlassWork installs in the
  background, also quit without asking.
- After the agent chooses its output files, GlassWork keeps the answer it
  drafted instead of a one-line reply such as "Selected report.pdf.".
- When the agent checks an edited workbook against the original, a formula
  whose result changed is flagged for review instead of failing the check.
  The check still fails when a result turns into text, a sheet, formula or
  cached result goes missing, or a new error appears.
- **PDF from HTML.** The check GlassWork runs before printing an HTML report
  took 0.1 seconds on a 1,500-row table, down from 19 of the 30 seconds the
  print may take. It now refuses external stylesheets, scripts and fonts,
  whether or not they loaded.
- The agent no longer asks before choosing its output files: choosing
  writes only the run's own selection, and asking stopped every Ask-first
  run that saved a file.
- **File access.** The project folder check resolves a path as the system
  does. A path through a symbolic link and then `..`, such as
  `project/link/../file` with the link pointing outside the project, passed
  as inside it; so did a link to a file that does not exist yet, which a
  write would create outside the project.
- **GPT-5.6 commentary.** Over OpenAI's Responses API, a message the model labels as
  commentary, which OpenAI uses for status notes such as the note before a tool call,
  no longer goes into the answer, the run's progress notes or the history sent back to
  the model. A streamed reply shows it under Thinking; a non-streamed one drops it.
  Separate answer parts start new paragraphs. GlassWork does not yet send that label
  (`phase`) back with earlier messages, as OpenAI recommends. No live run has checked
  this yet: the doubled answer that prompted the check came through Chat Completions
  and was the model's own text.
- **Provider errors.** A 401 or 403 that reports a billing or quota problem,
  such as "insufficient quota", says so instead of telling you to check the
  API key.
- **Unreachable providers.** When a request cannot reach a hosted model provider (a
  DNS, connection or TLS failure), GlassWork sends it again after 1, 3 and then 7
  seconds, up to four sends in all, rate-limit retries included. Only a failure to
  connect is resent this way; a request that may have reached the provider is not
  resent after a dropped connection. Connecting to any provider, Ollama included, now
  gives up after 15 seconds; before, only the run's 4-minute stall limit ended a hung
  connection, and nothing ended one to Ollama.
- **Rate-limit waits.** When OpenAI's rate-limit error says "try again in 4.8s",
  GlassWork waits at least that long before retrying, up to its 120-second automatic
  limit, instead of retrying early and giving up. While a reply streams, each retry
  wait, rate limit or unreachable provider, shows as a warning row in the run's
  activity on every model turn, not only the first.
- **Turn limit.** On a run's last allowed model turn the agent is asked for a hand-off:
  what is done, what remains and what to do next. Any tool call that turn is refused,
  and the reply becomes the run's answer instead of a turn-limit error with no answer.
  If the agent still calls a tool or writes nothing, the run ends at the limit as before.
- **Continuing after a stop or failure.** After a run stops or fails, the next run in its
  thread is pointed at the newest of up to three unfinished runs that made tool calls,
  so a quick failed retry no longer hides the long run before it. It also gets that
  run's last checklist and its newest completed edits, up to eight, so it can carry on
  instead of redoing them.
- **Host rounds in the activity.** When GlassWork sends the agent back for another round,
  to act on a spreadsheet answer it only promised, fix citations or a mislabeled workbook
  value, export an edited workbook, choose output files or verify saved files, the run's
  activity shows a "Host round" row naming the round and any reasons or files it
  concerns.
- **Shell commands.** On macOS and Linux, a command that times out is killed with
  everything it started: a script the shell forked for a heredoc or a
  `cd folder && …` list no longer keeps running after "Command killed". A deleting
  command such as `rm -rf build` now runs on your machine even when Docker or Podman
  is installed; it used to run in a network-less container without your tools. To
  keep container isolation, set `GLASSWORK_SANDBOX_HIGH_RISK=1` before launching
  GlassWork: every writing or deleting command then runs in a container, and none
  runs if Docker or Podman is missing.
- **Your tools from a Dock or Finder launch.** When GlassWork starts from the Dock,
  Finder or Spotlight on macOS, the agent's shell, Python and connectors use the PATH
  your login shell sets, so `npm`, `pnpm`, `cargo`, Homebrew tools and your own
  `python3` are found. GlassWork asks `$SHELL` once and keeps the default PATH if the
  shell fails or takes more than 5 seconds.
- **Timeouts.** A shell command that times out keeps what a Python script printed before
  the kill (Python no longer buffers it), and the message no longer claims captured
  output when there is none.
- A shell command that ran and failed says how it ended in the run's activity,
  "Command exited with code 1" or "Command killed by signal 9", instead of
  "Couldn't run a project command"; the agent is told the signal too.
- A shell command whose working folder does not exist is refused with that reason
  instead of running in the project folder, and a relative working folder starts
  from the project folder.
- **Deletes ask in more spellings.** In Code mode and in Ask-first, the agent now asks
  before deletes written as `(rm x)`, `{ rm x; }`, `for f in *; do rm $f; done`,
  `rm $(cat list)`, `find … -exec rm {} \;`, `/bin/rm` or `Rm`, and on Windows before
  PowerShell's `Remove-Item` and its aliases (`del`, `erase`, `rd`, `ri`, `rm`, `rmdir`).
  Deletes inside scripts and one-line interpreter calls still run without asking.
- **Redirects ask however they are spaced.** With Auto-apply off, a command that writes
  a file through a redirect, such as `echo x>out.txt` or `cat a>>~/.bashrc`, now asks
  as `echo x > out.txt` already did. Output sent to `/dev/null` (`$null` in PowerShell)
  or merged with `2>&1` still runs without asking. A `>` inside quotes or a heredoc,
  such as `print(2>1)`, now asks too.
- In Code mode and in Ask-first, `git send-email` now asks before it sends, as `mail`
  and `sendmail` already did.
- **Text edits.** When a replace misses, the agent is told which file it looked in and
  that the text must match exactly, whitespace included. An empty or no-op replace is
  refused instead of corrupting the file, and the agent will not write `[REDACTED]`
  (the marker shown in place of a secret) over the real value.
- **Code mode reads CSV, TSV and HTML.** Code's `inspect` reads them as text instead of
  refusing them as spreadsheets or documents. A workbook still is not read there; the
  refusal now says to read it with Python in the shell, if `openpyxl` is installed, or to
  rerun the task in Work. A missing file names the full path it looked for.
- **Search offers only what works.** Each mode's `search` offers only the scopes it can
  use, so Workbench no longer tries a file search it cannot run.
- **Web search failures.** The error no longer tells you to set an `EXA_API_KEY`
  environment variable, which a desktop user cannot do, and the agent is asked to say in
  its answer which facts web search could not verify.
- **Web search goes through the browser.** The task's tools (+) menu no longer offers a
  paid "Search through" your model provider switch.

### Workroom and Workbench

- Git review cards open for files named `constructor` or `__proto__`. Both names previously caused the card to fail before it displayed the changes.
- **Approval cards say why they ask.** A card shows the gate's own reason, such as
  "bash allowlist requires approval for command: rm -rf build", and a text edit's file
  with its old and new text. A card the run resolves without you, when the approval
  times out or you press Stop, disappears instead of staying on screen.
- **No spell-check in the composer.** The Workroom composer, the Workbench chat box and
  the chat popup no longer spell-check, autocorrect or capitalize what you type. Whether
  macOS's smart dashes and quotes also stop there has not been checked in a built app yet.
- **Workbooks made by openpyxl.** Adding a sheet or a chart to one no longer exports
  a file that LibreOffice and openpyxl cannot open while GlassWork says "Exported".
  An export whose patched parts would still use an undeclared namespace prefix is
  rebuilt from the workbook instead of saved, and the export message says why.
- Number formats with literal text beside General, such as `"FY"General`,
  keep their text after an edit recalculates the cell instead of showing
  `#VALUE!`, and no longer repeat the literal (12 under `General"0"` showed
  1200).
- A PDF or deck whose file was moved or deleted offers to open an earlier
  version that is still on disk, as Word documents already did.
- When Enter would continue a numbered list in the Workroom composer, the
  run hint names ⌘⏎ (Ctrl+Enter on Windows and Linux) as the way to steer a
  running task, instead of claiming Enter does it.
- An image open in Workbench re-reads its file when the window regains
  focus: edits made in another app appear, and a deleted file shows an error.
  The image chat box no longer offers to "request a new version", which no
  Workbench tool can do.
- A bold cell reference in an answer, such as **Cell Q2**, no longer leaves
  stray asterisks around the cell link.

### Known issues

- A crafted workbook can still tie up an import for minutes: the bundled
  spreadsheet reader (calamine) uses an older XML parser.
- Some formulas that test a cell GlassWork cannot recalculate, such as
  IFERROR around a circular reference, show a wrong result instead of the
  one Excel saved.
- Saving a workbook from an earlier build without editing it writes an
  exact copy, so a file other apps rejected stays that way until you edit
  it.
- Hidden named ranges in workbooks opened in v1.1.12 or v1.1.13 now show as
  visible.
- Turning a very large HTML report into a PDF can time out: on an
  Apple-silicon Mac a 20,000-row table printed within the 30-second limit
  and a 30,000-row table did not.
- In Word, a paragraph that a page break splits across two pages is
  read-only. After Ctrl+Enter, once the pages redraw, typing in that
  paragraph shows why instead of doing nothing; type in another paragraph.
- **Not yet tested.** Our checks ran on a Mac: automated tests, editing
  tests in Chromium, Apple's PDFKit (the framework Preview uses) reading
  PDFs GlassWork edited, Word for Mac opening and re-saving our documents
  by script (no one watched for repair prompts), and LibreOffice. We have
  not tested:
  - **macOS Preview's own window**: no one opened GlassWork's PDFs in
    Preview itself, including slides exported as PDF.
  - **PowerPoint**, which we do not have: how it opens edited decks,
    shape-drawn charts and the checks a deck keeps.
  - **Adobe Acrobat and Adobe Reader**, which we do not have: how they show
    filled forms, redactions, comments, stamps and watermarks.
  - **Windows**: any Windows build of these changes, including Word for
    Windows opening the documents GlassWork saves.
  - **The desktop app's own browser engine** (WebKit on macOS): typing,
    selecting and pasting in Word documents, PDFs and slides ran in
    Chromium. A packaged Mac build ran one check: it created, saved and
    reopened a deck.

## v1.1.13 — 2026-09-26

v1.1.12 plus fixes from its code review. Most of them are internal.

- Workbook PDF export matches sheet names regardless of letter case, as
  Excel does, and prints each sheet under the workbook's own spelling. It
  refuses a name with leading or trailing spaces instead of matching it.
- The image preview shows "Loading image…" until it has measured the window,
  instead of drawing the image at full size first.

### Known issues

This build and v1.1.12 share these known issues, among others:

- A run that you stop, that fails or hits a limit, or that ends without
  choosing its output files shows no file chips, and continuing it loses
  track of the files it saved. The files stay on disk.
- After the agent chooses its output files, a run can end with a one-line
  reply, such as "Selected report.pdf.", in place of the answer it drafted.
- When the agent checks an edited workbook against the original, the check
  fails whenever the edit changes a formula's result, as most input edits
  do. GlassWork then tells the agent to fix a correct workbook.
- Turning a large HTML report into a PDF, such as one with a table of
  thousands of rows, can time out and fail.
- A number format with literal text before General, such as `"FY"General`,
  shows `#VALUE!` once an edit recalculates the cell.
- In Slides, text that inherits its size from the slide master shows 18 pt
  in the font-size box, and an 18 pt change to it can be refused as "no
  change".
- A provider's 403 "insufficient quota" error tells you to check the API
  key.

## v1.1.12 — 2026-09-26

Changes since 2026-09-09, including those in the internal test builds
v1.1.9 to v1.1.11, which had no notes of their own. Internal fixes are left
out.

### Workbench documents

- **Slides.** PowerPoint decks open in a Slides workspace with File, Home,
  Layout, Review and View tabs. You can change a shape's text, position,
  size and font size (1–400 pt, applied to all text in the shape), edit
  speaker notes, change a slide's layout or delete a shape. You review each
  edit before it saves as a new version; the original stays available. The
  agent can make the same edits.
- **Word.** You can type into the rendered pages. The first change saves a
  new `_vNN` copy, and later changes save into that copy on a timer; the
  original file stays unchanged. A Word-style ribbon adds fonts, paragraph
  styles, tables, images, links, headers and footers, footnotes, page setup
  and track changes, and you can accept or reject tracked changes one at a
  time. The agent can insert images from files and replace existing ones.
- **PDF.** The PDF reader can add sticky notes and highlights and fill form
  fields. The first edit saves a new `_vNN` copy and later edits save into
  it; an edit that fails its check writes nothing.
- **Images.** PNG and JPEG files open in a preview with zoom and fit, up to
  32 MiB and 40 million pixels.
- **Chats.** Workbench's chat picker lists chats by project, so you can
  continue a chat from another project on the open document.

### Spreadsheets

- Number formats that wrap General in literal text, such as `General"E"`
  (2020 shows as 2020E), show that text when the workbook opens. Before, the
  grid showed `GeneralE`.
- When an export would rebuild a workbook and drop its charts, pivot tables,
  macros or media, or replace the original file, GlassWork asks first.
  "Export anyway" confirms.
- Rebuilt exports keep hidden and very hidden sheets hidden. Before, a
  workbook whose first sheet was hidden came back with that sheet visible.
- The agent can style a whole range in one step and size columns to fit
  their contents.
- Editing a workbook inside the project folder no longer triggers an extra
  scope approval when the run has not opened it first.

### Agent work

- **Output files.** In Work mode and Workbench, the agent chooses which
  saved files appear as file chips under its answer, up to 12. Drafts,
  previews and test files stay in the run's trace. See the known issue under
  v1.1.13.
- **Workbook to PDF.** The agent can export up to 12 visible sheets or
  ranges of a workbook to one PDF. This needs LibreOffice. The export prints
  from a private copy, leaves the source workbook untouched and refuses
  results over 200 pages. It does not check which pages came from which
  selection, or print fidelity.
- **PDF from HTML.** The agent can embed local PNG and JPEG files in PDFs it
  builds from HTML. For artwork such as flyers it can render pages as images
  and check their text with OCR. A broken image stops the export before
  printing.
- **LibreOffice.** GlassWork finds LibreOffice in its standard install
  locations even when it is not on your PATH. Each conversion uses a private
  LibreOffice profile and stops after 120 seconds. Without LibreOffice, the
  agent checks Word and Excel files without a render, and its instructions
  tell it to say it did not check the layout.
- **Charts and HTML rendering.** A render stuck in the built-in Chromium
  fails after 30 seconds, and the next render starts a fresh browser.
  Before, renders queued behind a stuck one could wait for many minutes.
- **Web search.** Keyless web search skips DuckDuckGo and Brave ads instead
  of following their links.
- **Renamed saves.** An approval covers only the file names it showed you.
  If a name is taken before the save, the agent saves again under a new
  name, which goes through approval like any other.
- **Project instructions.** A repository's own `AGENTS.md` and
  `.github/instructions` files get the instruction budget before `AGENTS.md`
  files in the folders above it, and GlassWork skips an exact copy of an
  `AGENTS.md` it already loaded.
- **Run copies.** At startup GlassWork removes the git worktrees and
  branches it created for runs that no longer exist. It keeps any copy that
  holds uncommitted or unmerged work.
- **Stop.** Pressing Stop just after the model's final turn no longer
  discards the finished answer.
- **Tool-result records.** Each run keeps the tool results the model
  received, one file per run, in `run_results` under GlassWork's app data
  folder. GlassWork scrubs secrets from them as it does from the request to
  the provider. On macOS and Linux only your user account can read them.
  GlassWork deletes them after 30 days, when their run is removed, or oldest
  first beyond 256 MiB.
- **Routines.** Routines are off in this build: the Routines editor is
  hidden, and routines saved in an earlier build do not run.

### Models and providers

- With GlassWork Pro and every provider except Anthropic and Ollama, a
  rejected API key or model access (HTTP 401 or 403) stops the run with the
  provider's reason. GlassWork no longer retries it or switches to a
  fallback model. GlassWork still retries a rejected Anthropic key once
  before the run fails.
- A provider that reports a quota of zero stops the run with that reason.
  Ordinary rate limits still retry.
- If the connection drops after the model has started reasoning, the run
  stops and names the provider, model, elapsed time and error. Before,
  GlassWork re-sent the request, and you paid for the same reasoning twice.
- A task keeps the provider and model of its last run unless it follows the
  app model. A task you have not run follows the current default, and a model
  you pick for the task always wins.
- A curated list of local Ollama chat and embedding models shows install
  status and downloads with progress. Grounded Research can use a local
  embedding model and tells you when it falls back to its built-in one.
  `OLLAMA_HOST` applies to chat, status, downloads and embeddings.
- The model catalog has new models and prices. MiniMax M2.7 is now MiniMax
  M3; runs that used the old name still resolve.

### Answers and the composer

- When the model names a cell without a proper cell reference, only explicit
  wording such as "cell B4" becomes a cell link. A bare token such as Q2
  stays text.
- In the Workroom composer, Enter on a numbered line adds the next number,
  and Enter on an empty item ends the list. ⌘⏎ (Ctrl+Enter) sends.

### Code mode

Workroom has a fourth agent mode. Code runs on a five-tool surface — shell,
text_edit, inspect, search and result_slice — with a coding prompt and no
task-list tool; a long task keeps its checklist in a scratch file. With
Auto-apply on it runs at `accept_edits`, never the promptless `auto` posture
Work uses, and a project marked full access does not lift that cap. Edits
inside the project folder, builds, tests, package installs, `git commit` and
`git push` run without prompting. Deleting files and discarding uncommitted
work with git ask first.

Commands started by a Code run no longer inherit secret-shaped environment
variables. Any name containing TOKEN, SECRET, PASSWORD, API_KEY, ACCESS_KEY,
PRIVATE_KEY or CREDENTIAL is withheld from the child process, so `env` in a
coding run cannot print your keys into the transcript. `SSH_AUTH_SOCK` and
`GIT_AUTHOR_*` survive, so signing and pushing still work. Work mode is
unchanged and still passes the full environment through, because scripts there
read API keys from it. The check reads variable names, not values: a
connection string with a password inside it is not caught.

### Commands that discard work now ask before they run

The default Bash approval rules gained the git commands that throw away
uncommitted edits or local-only commits. Each ships in both its bare and its
argument-bearing form:

`git rm`, `git reset --hard`, `git clean`, `git checkout --`, `git checkout .`,
`git restore`, `git stash drop`, `git stash clear`, `git branch -D`.

They join the file-deletion rules (`rm`, `rmdir`, `find … -delete`) that
already asked. Nothing recovers what these commands destroy — the edits never
reached a commit, or the commit they reached is now unreferenced — so they get
the same answer. Compound lines are classified per segment, so
`cd apps && git reset --hard origin/main` asks too.

What changes per mode:

- **Work mode with "Auto-apply changes" off**, and the new **Code mode** in
  either switch position: an approval card appears before the command runs.
- **Work mode with "Auto-apply changes" on**: unchanged. The command still runs
  without prompting.
- **Plan mode**: the command is now refused with an error instead of running.
  Plan was deleting files while promising it only reads — `rm file.txt` reaches
  the gate as a read-category call, so the read-only check never saw it. Fixed.

`git push` is deliberately absent and stays promptless: it publishes commits,
it does not destroy them. Package installs and `git commit` stay promptless for
the same reason.

**If you have customised the agent Bash allowlist, none of this reaches you.**
A non-empty `bash_allowlist` in agent settings REPLACES the defaults wholesale
instead of merging with them, so a custom list has exactly the rules it names —
no deletion rules, no messaging rules, and none of the new git rules. To pick
these up, re-copy the current defaults (`default_rules` in
`apps/desktop/src-tauri/src/agent/bash_allowlist.rs`) and add your own rules on
top of them.
