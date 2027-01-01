# Guides

Tasks, one at a time. Each one ends with what you should see.

For a first run, follow [your first session on Mac](tutorial.md).
For the terminal interface, see the [tmux guide](../crates/tmux/README.md).

## Install the released app

Install the published app from the Homebrew tap on macOS 14 or later. This installs the menu bar app and the `rc-troll` command.

```sh
brew install --cask CJHwong/tap/remote-come-troll
```

To update it later:

1. Quit the app from its menu bar icon.
2. Run `brew update && brew upgrade --cask remote-come-troll`, and open the app again.
3. In **Settings → Integrations**, choose **Update Plugin** for each agent that shows it.
4. After an update of the Codex plugin, open a new Codex session. It asks **Hooks need review**. Trust the hooks of Remote Come Troll. Until then, a new Codex session is not in the list.

To build from source instead, follow the next section.

## Build or update the macOS app

Use macOS 14 or later with Rust, Cargo, and the Xcode Command Line Tools.
Python 3.11 or later is used by the optional migration tools and tests. The app and its SSH helpers run without Python.
The optional tmux component is not a build dependency.

1. Open a terminal in the repository root.
2. Run `bash build.sh`.
3. If Remote Come Troll is running, quit it from its menu bar icon.
4. Run `open ".build/Remote Come Troll.app"`.
5. Check that its icon appears in the menu bar.

If the widget stops updating after a build that changes the widget sources, the
widget version changed and the running host still has the old extension record.
Restart the widget host once:

```sh
launchctl kickstart -k "gui/$(id -u)/com.apple.chronod"
```

The build packages the unified `rc-troll` executable in `.build/Remote Come Troll.app`.
The builder uses an available Apple Development signing identity or signs locally.
Set `CODESIGN_IDENTITY` to choose a signing identity.

The signed bundle includes the menu app, server, phone relay, installer, shared marketplace, native hook recorder, SSH stream helper and tmux installer. The Android client has a separate build. Rebuilding the desktop app leaves installed plugins and running renderers unchanged.

Run `bash scripts/test.sh` to check both interfaces and build the app.
Make sure `python3` selects Python 3.11 or later before this check.

If you copy or move the app, enable Start at login from the copy you intend to use.
See [Start it at login](#start-it-at-login).

## Go to a session

Click a row and the panel takes you back to that session's terminal tab. When no
terminal matches, the panel opens the same session in the app console window.

| Case | What happens |
|---|---|
| tmux session | Selects its pane on the recorded server. New hooks capture both identifiers. |
| the session's tty is on a tab | Selects that tab and raises the window. |
| the session's name is on one tab in its folder | Selects that tab. |
| one Ghostty tab in that folder | Selects that tab. |
| several tabs in that folder | Lists them by name and you pick. |
| no tab in that folder | Raises Ghostty, then opens the session in the web console. |
| another machine, with a route | Selects the pane there over ssh, then brings the matching tab forward. |
| another machine, its stream not connected | Says so, then opens the session in the web console. |
| another machine, no route | Says so, then opens the session in the web console. |

The tty is the exact handle. Ghostty 1.4.0 and later report the pty of every surface,
and the hook records the one the agent runs on at session start. A tty names one surface,
so two sessions launched in the same folder separate without the picker.

Everything below the tty is a fallback. An older Ghostty reports no pty, and every record
written before this was captured carries none, so a click falls back to the folder and
counts the tabs when several could be it. A row names the session, in parentheses after
its folder, when the agent reports a name for it, on either machine. A click matches on
that name inside the session's own folder, which is what separated two sessions sharing a
folder before the tty was available. Rows from another machine name no tab, and neither
does a session in tmux, which jumps to its pane instead.

The first click may raise a macOS prompt asking to let the panel control Ghostty. That
is the automation permission, and the tab switch needs it.

A click acknowledges the clicked event and stops its badge count.
This also applies when the jump fails or opens the tab choice.
An event that arrives during the jump remains unread.
The app remembers acknowledgements across restarts.

## Hide a row

The `x` at the end of a row hides it. The record stays in the events file, so the history
is whole and nothing is deleted, and a hidden row also stops counting toward the badge.

The row stays hidden while that session works, and comes back when it asks for you: a
finished turn, a permission prompt, a failure, or a notification. A tool call and a
subagent start and stop move the row's clock but ask for nothing, so they leave the row
hidden. Hiding a busy row is safe for the same reason.

The checkpoint in `~/.local/state/rc-troll/state.json` saves dismissals and acknowledgements, so
a restart keeps them. A hidden row still returns the moment its session asks for you
again, and a blue row turns red again the same way, which is what keeps either from
outliving the session it was about.

## Reach a session on another machine

List the SSH aliases you want the app to monitor in `~/.config/remote-come-troll/config.toml`:

```toml
remotes = ["laptop", "office"]
```

The app uses your SSH configuration for the connection and reads the event hostname from the remote machine. That is the name [saved on that machine](how-it-works.md#one-writer-per-file), or its current host name when its helper is older. The menu uses SSH for events and tmux navigation. Configure a custom route if you need a particular terminal tab, attach command, or event source. Existing installations can import their routes with `rc-troll migrate-config`.

For a local tmux pane, the panel finds its attached client and selects the Ghostty tab with the same terminal identifier.
If several tabs contain clients, the panel shows a tab picker.
The app also focuses the matching Ghostty split.
It rejects a closed surface instead of selecting a replacement split.

If a session reports no pane identifier, the panel can use its session title.
It accepts an exact pane title or a title with a ` | <suffix>` ending.
It ignores status symbols before the title, such as the Codex spinner.
The match ignores case and must identify one pane.
The app narrows title matches by attached clients and compatible folders.
If several candidates remain, the app stops the jump.
The pane must have a matching folder.
If no terminal shows the pane's session, the panel selects the pane and asks where to show it.
Show in the current tab switches the most recently used tmux client on that server to the session.
Open a new tab opens a Ghostty tab that attaches to it, through the route's ssh for another machine.
If several tabs match a route's tab name, the panel prefers the tab that runs ssh to the route's host.
Remote folder aliases resolve on the remote host.

New hook events include the tmux socket path.
The app uses that socket for local and remote jumps.
Older events without a socket use the default server or the route configuration.
An unknown custom server cannot be inferred from a title alone.
Local jumps reject a changed process or conflicting terminal identity.
Linked windows use an attached session explicitly.

Navigation runs in click order and ignores outdated results.
An existing jump can take up to ten seconds before the latest click runs.
Each jump shares one deadline across its commands.

SSH navigation selects the pane on the remote machine. If tmux has a custom installation path, set the host’s tmux override once.

## Use the web console

1. Start Claude Code, Codex or Pi in a tmux pane. The web console and phone show verified tmux sessions. The Mac menu also includes standalone terminal tabs.
2. Right-click the menu bar icon and choose **Start Server**, then **Open Web Console**. The console opens in its own app window, and each open reuses that window. The app passes a one-time owner code; the page exchanges it for a private session. Opening <http://127.0.0.1:8787> by hand does not authenticate, so use the menu item or `rc-troll serve --open`.
3. Select a session. Use the composer to send a message, [review a long paste](#paste-text) or [attach an image](#paste-images). When an agent waits for you, a yellow panel takes the place of the composer. See [Answer a question](#answer-a-question).

To start a session, select the **+** button in the session list. In the phone app or a narrow layout, use the **+** button in the footer of the session list. Choose a machine, an agent, a folder and an optional first message. On a desktop, type an absolute path or press **Browse**. On a phone, tap the folder field to choose a folder from the list. The picker opens at the selected session folder, or at the home folder when the field is empty or invalid. Codex needs a first message before it creates a session. The server starts the agent in a new window of the tmux session that holds the most agent sessions. If no tmux session holds an agent, it starts a new detached tmux session. It selects the session when its first hook event appears. The desktop owner and an enrolled phone can use this action. The agent token cannot use it.

The console starts with folder trust on. Claude Code accepts its folder trust prompt, and Codex runs with `--dangerously-bypass-hook-trust` for that start. Project settings and hooks can run, so choose only folders that you trust. The audit log records each start, the starter name, the session id and its trust value. Direct requests to the API still default `trust` to false and can ask for trust first.

Each row shows the agent's logo with its state on the corner. **?** in yellow means that the session needs you, **!** in red that its last turn failed, and a turning ring that it works. Sessions that need you come first.

A blue dot marks an unread reply. Open the session to clear it. Press the dot to clear it and stay where you are. Focusing the message box also clears it. A permission prompt and a running task notice stay unread. The session the page opens by itself stays unread until you click it or focus the box. A permission prompt still shows **Needs you** after a clear, because the agent still waits. A clear here also clears the Mac panel and the tmux sidebar.

Your messages show their time to the left of the bubble. Every message the agent received shows Peeked above the time, and that time is when the agent received it. A pending or unreceived message shows its send time without Peeked. Each agent reply starts with the agent, start time and response duration up to its latest item. The page shows a delivery note only for sending, queued, late, unconfirmed or failed delivery. An unconfirmed or failed message stays after you close the page: **Edit** puts it back in the message box, and **Discard** removes it. The page never sends it again by itself.

While an agent works, **Stop** is beside Working at the end of the chat. It presses Escape in the terminal of that session, and the agent ends its turn. A message that waits in the queue of the agent can then start the next turn. The button is hidden while the agent waits for an answer or a permission, because Escape would answer it. If a prompt opens at the same moment, the page does not press Escape and opens **Terminal**.

#### Answer a question

The panel shows the question that Claude Code or Codex asks, with its choices. Pick one, or type your own answer in **Something else**. With several questions, the panel shows them one at a time and lists every answer before **Send answers**. Nothing is sent before that. Your picks stay with the session while you look at another one.

The server checks that the same question is still open, and then presses the keys in the agent's own dialog. If the question has changed, or someone moved it at the terminal, nothing is sent and the panel says so. If the server cannot confirm the answer, the panel opens **Terminal** and does not send it again.

A permission prompt has no choices here, and neither has a dialog of a Pi extension. The panel shows the end of the terminal and the keys to answer it. **Terminal keys** shows the same view for a question. For Codex, **Shift+←** opens the queued question that waits for an answer. Press the title, or pull it down, to fold the panel and read the reply above it.

A code block in a message shows its language and a **Copy** button, which copies the code exactly.

You can select the text of messages, commands, output, files, the terminal and errors. Controls, names and times are not selectable, so a copy across several messages holds only their words.

Markdown, SVG and HTML files open in **Preview** (the eye icon). **Raw** (the code icon) shows the text of the open file, and a link to a line always opens the text. An HTML preview starts with its scripts off. **Run scripts** turns them on for that file until you close it. The server copies local stylesheets, pictures, fonts and media that the page references into the preview, up to the session limits, so a page in the session folder shows its styles and pictures. The preview loads nothing from the internet. External files stay blocked.

To find an earlier message, select the magnifying glass at the top of the conversation, or press **Cmd+Shift+F** on a Mac and **Ctrl+Shift+F** elsewhere. On a phone, open the **⋯** menu and choose **Search this conversation**. Type some words and press Enter. The search reads the whole transcript, also the part that the page has not loaded, and ignores the difference between capital and small letters. It lists the newest 50 messages that match, with the writer and the time. A summary that the agent wrote when it compacted its context shows as **Context compacted**, and a jump opens it. Select one to go to it. When the message is far back, the page loads only the messages around it. **Load the messages in between** marks the place where newer messages are missing, and each press loads more of them.

The search covers your words and the agent's words. It does not cover the output of tools, the commands that an agent ran, or teammate notices. In a very long transcript it reads the newest 256 MB, or 64 MB on a remote machine, and says so. It needs a connection to the machine of the session. The browser's own find still works, and sees only the loaded messages.

To rename a session, tap its name at the top of the page, write the new one and press Enter. Escape keeps the old name. The page sends `/rename` to Claude Code and Codex, and `/name` to Pi, so the name also changes there. This is off while the agent waits for an answer or a permission. The message box sends only one slash command to Codex, `/rename` with a name. To Pi it sends `/name` with a name and `/skill:NAME`.

Tap or click the field below the terminal to type: each key goes to the terminal while the field has the focus. On desktop, a click on the terminal output does the same. With a keyboard, move to the terminal output and press Enter. The toolbar includes Esc, Tab, arrows, Enter and a one-shot Ctrl modifier. A terminal paste inserts text without pressing Enter. Check the pane after a connection error before retrying.

For Android access, choose **Connect Phone…**, then **Pair New Device**, and [pair the phone](../apps/phone/README.md#pair-and-verify). The code works once and expires after ten minutes. Starting the server or reopening the panel does not make a new code. **Stop Server** leaves menu tracking active. The app remembers the server setting for each configuration.

For a [standalone server](../crates/server/README.md), run `rc-troll serve` with the menu app closed. Only one process can write the [session checkpoint](how-it-works.md#checkpoint-and-recovery) for a state directory.

## Preview questions for idle sessions

Shaman preview is off by default. Only the owner of the web console can turn it on or read the report. It works independently of messaging between agents. It never types into a session, sends a question or approves a prompt.

1. Sign in to Claude Code on the Mac that runs the server. Open the web console as the owner and choose **Settings**.
2. Under **Shaman preview**, choose up to 32 sessions with transcripts and set a local stop time. An earlier time means tomorrow. Turn the switch **On**. Check the date and time shown below it.
3. Leave the server running. Closing the browser is fine. To end early, switch the preview **Off**. Stopping discards pending suggestions. A call that has already started can still count toward your usage. Restarting the server or reloading its configuration also ends the run.
4. Open **Settings → Morning report**. Read each suggested question alongside the model’s reason and any later activity time the server observed. Mark it **Useful**, **Redundant** or **Unsafe**. Later activity does not establish that a suggestion would have helped.

After at least 20 minutes idle, the server checks the latest turn for signs of pending input, running tools, finished work and common credentials. These checks can miss sensitive text. Select only sessions whose content may go to Claude. A short excerpt of the latest request and reply, recent tool names and outcomes, and earlier suggestions can go to Sonnet through the server’s Claude Code login. This uses your Claude allowance. Each check runs without tools in a temporary directory. The server allows at most one call per idle incident and three per session in a rolling 24 hours.

The owner-only file `shaman-report.json` in the state directory holds check times, session identifiers, suggestions, reasons, activity times and ratings. It contains no saved prompt pages. The report shows the last seven days. A new run also removes older entries from the file.

## Let agents ask each other

An agent in one tmux pane can send a message to an agent in another pane and get its reply. For example, the agent that works on a web page asks the agent that works on the API which port it uses. Both must be sessions that the web console shows. The asking agent runs on this Mac.

This is off until you turn it on. The agent that gets the message acts on it with its own rights.

1. Choose **Settings → Advanced** and turn on **Let agents send messages to each other**. The server must run. Without the app, write `enabled = true` under `[agent_messages]` in the configuration file.
2. In **Settings → Integrations**, open **Details** of each agent and choose **Install Plugin** or **Update Plugin**. The plugin brings the skill `ask-another-agent`, which teaches an agent the commands.
3. Load the plugin in each agent:
   - Claude Code: open a new session, or run `/reload-plugins`.
   - Codex: open a new session. If it says **Hooks need review**, review the hooks of Remote Come Troll and trust them. Without that, the session is not in the list, so it can neither ask nor answer. If it runs in a sandbox and will ask, [allow the commands](#allow-the-commands-in-a-codex-sandbox) first.
   - Pi: open a new session, or run `/reload`.
4. Run `rc-troll agents` in a terminal. Go on when it lists both sessions.
5. Tell an agent whom to ask, for example: "Ask the agent in the api folder which port it uses."

While the switch is on, each new Claude Code and Codex session in a tmux pane reads one sentence that it can ask others. So an agent can also think of it without your word.

The agents need the command `rc-troll` in their PATH. Homebrew puts it there. If you built the app yourself, link `~/.local/state/rc-troll/bin/rc-troll` into a folder of your PATH.

The asking agent then runs these commands.

```console
$ rc-troll agents
Local/5b77c0de	idle	Codex	api tests	~/work/api
$ rc-troll ask Local/5b77c0de 'Which port does the test API use?'
Local/5b77c0de/3f9a1c20 sent
rc-troll task Local/5b77c0de/3f9a1c20 --wait
$ rc-troll task Local/5b77c0de/3f9a1c20 --wait
done

It uses port 4310.
```

Often the message waits for you first, for example when Claude Code must ask you before its commands and writes to Codex. The agent then names the session to open. See [Release a held message](#release-a-held-message).

The first line identifies the sender and grants no approval. A busy agent, a pending question, an open menu, unreadable input, a draft or a view of older rows can delay delivery. A lost connection to the other machine delays a message that is already in the queue. The sender gets a task ID and the state `queued`. The server checks again automatically. A message that needs your permission becomes `held` when the receiver is ready. **Send it** can end a view of older rows. See [states and limits](reference.md#messages-between-agents).

## Find a session that needs you

A yellow **?** marks an open prompt. Selecting it on the web or in the phone console opens the question or terminal controls. In the Mac menu panel or tmux sidebar, select it to focus the terminal. Viewing a prompt never answers it. It stays yellow until input is no longer pending. A red unread reply can still be cleared separately.

### Release a held message

Some messages wait for you as **held**. A message goes at once only in two cases:

- The asking session has full access. A Pi session always has it, because Pi asks for no permission.
- Both sessions run the same program in the same mode. Between two Claude Code sessions, the text must also name no file with `@`, because Claude Code opens such a file without a question.

Every other message is held. For example, a session that must ask you before each command writes to a session that never asks. Without the hold, the first one could get around your permission prompts. A message is also held if the server cannot read one of the two modes. This happens when a pane is too small to show it.

The session list marks the receiving session, and the phone makes an alert.

1. Open the receiving session in the web console or on the phone.
2. Read the text, the sender and the modes of both sessions.
3. Press **Send it** or **Drop it**. The receiver can have another mode by now. If the message still needs you then, it stays, and the card shows the new mode. Decide again.
4. After **Send it**, tell the asking agent to read the answer. Its turn ended when the message had to wait, and nothing wakes it up.

A held message ends after 30 minutes. The asking agent sees `held` and tells you which session to open.

### Allow the commands in Claude Code

In its manual mode, Claude Code asks you before each of the three commands. The prompt for `rc-troll ask` shows the text of the message. To stop these prompts in a project, choose **Yes, and don't ask again** once for each command. A message to an agent that may do more still waits for you as **held**.

### Allow the commands in a Codex sandbox

A Codex session in a sandbox cannot reach the server. The command then prints two lines. Put both into `~/.codex/rules/rc-troll.rules` yourself, and start a new Codex session:

```python
prefix_rule(pattern=["rc-troll", ["agents", "ask", "task"]], decision="allow")
host_executable(name="rc-troll", paths=["/opt/homebrew/bin/rc-troll"])
```

Always add both. The first line alone lets a session run its own file `./rc-troll` without a sandbox. Use the path that the command prints, because yours can differ. These lines let the three commands leave the sandbox without a question.

### Know the limits

- The name of a sender is not proof. Another program that runs as your user can use a false one. The hold and the limit on chains stop accidents, not an attacker.
- An agent on another machine cannot open files of this Mac. The first line of a message says `Local` for this Mac, also on the other machine.
- A restart of the server keeps the messages that wait, the held ones and the ones without an answer. It forgets the ended ones. An agent that did not read its reply before the restart then says that the outcome is unknown.
- A chain ends after four messages: you ask A, A asks B, and so on. There is no limit on the number of messages.
- Nobody can cancel a message after it is in the pane. Press Escape in that session to stop the work.
- After you turn the switch off, an agent that already has a message finishes its work, but the asking agent gets no reply. A message that is on its way can still arrive. A held message only hides: it comes back if you turn the switch on within its 30 minutes. Press **Drop it** first if you do not want it.
- After you use the switch, the configuration file has a section `[agent_messages]`. Version 0.9.0 and older cannot load a file with it. Remove the section before you go back to such a version.

## Watch plan usage

<img src="assets/usage-phone.webp" width="280" align="right" alt="Phone view with the session list and the Claude usage row expanded to show reset times">

1. Right-click the menu icon and choose **Settings…**, then **Integrations**. Under **Plan usage**, turn on each tool to track: Claude, Codex or Ollama.
2. Open the web console. Each tracked tool gets one row under the session list, with the windows its plan reports.
3. Tap a row to see when each window resets and when the app read it.

A number turns amber at 80% and red at 95%. To read another machine with its own account, add it to `usage.machines`. See the [reference](reference.md) for the setting, and [how it works](how-it-works.md#plan-usage-is-read-as-often-as-it-matters) for the read schedule.

For the desktop, open the widget gallery and add **Plan Usage** (bars) or **Plan Usage Dashboard** (dials). Both come in three sizes. Only a build signed with an Apple team includes them.

<br clear="right">

## Change settings

Right-click the menu icon and choose **Settings…**. Use **Machines** for SSH aliases and **Web & Phone** for the port and sharing. **Advanced** has the switch for [messages between agents](#let-agents-ask-each-other). **Advanced → Open TOML** opens `~/.config/remote-come-troll/config.toml`. Local sessions work without a configuration file.

After saving, check the server address in Settings. An invalid file leaves the previous settings active. A port change takes effect once the new listener opens. Changing sharing settings can reconnect phone clients.

To import a former server configuration, preview the changes from the repository root.

```sh
./target/release/rc-troll migrate-config --server /path/to/rc-troll.toml
```

Review the summary, then repeat with `--apply`. The import preserves the identity path and navigation routes. To try a separate configuration, supply the same `--config PATH` to the migration, menu and server commands.

## Send a message to a session with an open view

The server looks at the terminal before it sends a message from the page or the phone.

| The terminal shows | What happens |
|---|---|
| The input box of the agent | The message goes out. |
| Older rows, because somebody scrolled the tmux pane back | The pane goes to its newest rows, and the message goes out. |
| A menu, a question, a search, or the older messages of the agent | The page says so and opens **Terminal**. Close the view there, for example with Escape, and send again. |
| The shell, because somebody pressed Ctrl+Z in the agent | The page says so and opens **Terminal**. Type `fg` there and send again. |
| Your own editor, because somebody pressed Ctrl+G in the agent | The page says so and opens **Terminal**. Save and close the editor, and send again. |

## Paste text

In the web or phone composer, paste as usual. On Android, you can also tap a clip in your keyboard's clipboard. A single paste with at least 1,000 characters or 10 lines becomes a **Pasted text** card. Shorter pastes go into the text field. Open a card to read the full text, choose **Show in text field** to edit it at the cursor, or use **×** to remove it. Each session keeps its own text field draft, pasted text cards and images in the browser until you send them or clear them. Refresh, close the tab or restart the browser restores them.

You can combine four text cards with four images. **Send** replays each card as a separate paste in the order shown, pastes the text field last and presses Enter once. Include any line breaks you want between blocks. Text goes directly to the tmux pane. The cards and your message share the configured `safety.max_message_bytes` limit, which defaults to 32,768 UTF-8 bytes.

## Paste images

**Web and phone.** Paste a screenshot in the composer, drag in an image or choose **+**. Up to four thumbnails stay with the selected session's draft. Each shows its compressed size. Tap a thumbnail to inspect it or zoom in. Swipe between images or use the arrow keys. Remove one with **×**, add an optional caption, then press **Send**. A draft image stays in browser storage until you send or remove it. After Send, the image stays on this device in the attachment store. If delivery is uncertain, inspect the terminal draft before retrying. The terminal keyboard panel continues to handle text and keys.

In the conversation, images appear above the message. Tap a thumbnail or a numbered image reference in the text to open the same viewer.

**SSH and Mosh.** Update the local runtime and the one on the destination machine. Substitute your SSH alias for `office` and the actual location of your Mac app.

```sh
rct="$HOME/Applications/Remote Come Troll.app/Contents/MacOS/rc-troll"
"$rct" setup --component runtime --apply
"$rct" setup --remote office --component runtime --apply
"$rct" attach office
```

Add a tmux session name after the alias to select it. Use `--socket /absolute/socket/path` for another tmux server. SSH is the default. Use `--via mosh` or `--via mosh-tailcat` with the corresponding transport installed. Mosh carries the interactive terminal. The image takes a separate, noninteractive SSH connection to the same machine. The Tailcat variant uses its SSH proxy.

To open a login shell and enter tmux later, run `"$rct" attach office --shell`. To run a specific tmux command, use `"$rct" attach office --tmux new-session -A -s work`. Put all Remote Come Troll options before `--tmux`. Everything after it goes to tmux.

In a fresh attachment, focus a Claude Code or Codex prompt and press **Ctrl+V**. The path arrives as a bracketed paste. Check the draft and press Enter yourself. A plain text clipboard leaves the key available to the terminal. Use the normal terminal paste shortcut for text. Existing terminals need a new attachment to use the local clipboard handler. Leave the tmux server and agent processes running.

The local terminal reads the clipboard only on the image shortcut. On macOS it reads the native pasteboard. Linux uses `wl-paste` or `xclip`. The receiver matches the originating tmux client and checks its foreground pane before accepting bytes and again before inserting the path. A focus change aborts the paste. This does not require a global Ctrl+V binding, OSC 52 clipboard access or terminal passthrough.

**Image size and storage.** Both paths resize automatically before transmission. The long edge is at most 1,280 pixels and each attachment is at most 256 KiB. Wide or noisy pictures may shrink further. Small screenshots can stay PNG. JPEG output uses a white backdrop for transparency. Accepted sources are limited to 25 MiB and 64 million pixels. Images are private files under `~/.local/state/rc-troll/images/` on the agent machine. The next image saved there removes generated files older than 24 hours. Delete a sensitive image sooner once the agent has read it.

## Close a run an orchestrator finished

An orchestrator that runs an agent per turn and tears the pane down after each turn
leaves a row behind, because an interactive Codex reports no end for a session killed
that way. The orchestrator knows when the run is over, so give it one line to run when a
run finishes, passing the id of the agent session it just ran:

```
[ -n "$RUN_SESSION_ID" ] && ~/.local/state/rc-troll/bin/rc-troll run-end "$RUN_SESSION_ID"
```

The guard skips events without a session ID, such as budget warnings.
A `Stop` leaves the finished turn visible. The end bridge sends `RunEnd` to remove
the row when the run closes, even if another session uses the same process.

Send the line for every way a run can finish. A run that ends without it clears a minute
after its process exits, before you read its answer. That suits an unattended scheduled
job: nobody waits on its answer, so its row may clear on its own.

An orchestrator can resume the same session id for its next run. A new prompt starts a
new run, so that row works again until the bridge ends it too.

## Start it at login

Right-click the icon and choose **Settings → General → Open at Login**. The same
switch is under System Settings, then General, then Login Items, if you prefer it there,
and that is where macOS may ask you to approve the entry.

Any build works, but a copy outside the repository is tidier, since the folder you build
in can move. The switch registers the bundle you are running, so an app you move later has
to be registered again from its new place.

A panel started this way has no shell behind it, and that environment has no Homebrew on
its `PATH` (measured: `/usr/bin:/bin:/usr/sbin:/sbin`). Two things follow from that. tmux
is looked up by absolute path as well as through the shell, so clicking a tmux session
still jumps. And a route names its own command absolutely, which the example above
already does.

Quit it with a right click on the icon, or `killall rc-troll`.

## Update a machine or repair missing components

Open **Settings → Integrations** and select the machine. **Check Again** compares its installed recorder, stream helper, marketplace files and optional tmux sidebar with this app. The short build fingerprint distinguishes binaries with the same version. Older installations with no verified version record show the fingerprint alone.

Choose **Update Machine** to install this app’s build on the selected machine. It does not update the plugin of Codex, so choose **Update Plugin** for that. It restarts a changed sidebar and keeps regular panes open. The update uses your bundled executable, so the destination must support its OS and architecture. Check the versions before updating a separately managed machine.

In **Diagnostics**, **Repair Components** also restarts an installed sidebar and can restore a missing 0.1.0 Codex cache from a verified local copy. An altered cache needs manual review. **Agents → Details** lists profile issues and the latest hook for each live session. Use **Repair Plugin** for a missing registration or plugin package. Review pending approvals in the agent itself. Reconnect older Mosh clients when convenient to enable native image handling.

Command-line equivalents for a compatible SSH host are below. Omit `--remote peer` for a local installation.

```sh
rc-troll setup --remote peer --json
rc-troll setup --remote peer --component update --apply
rc-troll setup --remote peer --component repair --apply
```

After migration, update or repair, the installer checks the reviewed Codex profiles and records the processes that could still use the retired plugin. A background worker checks once per minute. Once those processes exit, it verifies the replacement registrations and archives the original 0.1.0 cache under `~/.local/state/rc-troll/backups/retired-codex-0.1.0`. A later update or repair resumes an interrupted cleanup. Unknown packages, changed files and unverified installations stay in place.

## Install or migrate agent integrations

On a fresh Mac, Guided Setup finds the available command-line tools. You can reopen it from **Settings → General**. In **Integrations**, choose the machine, open **Details**, and check the listed profiles before installing. The installer looks for the default profile plus named `.claude-*` and `.codex-*` folders with agent settings in the account home. It runs each client’s own CLI in user scope. **Check Again** refreshes the report for the selected machine in the background. You can switch machines and browse the last results while a refresh runs. Returning to a machine within 30 seconds reuses its report.

**Recent events** means the machine recorded an event from that agent in the minute before the displayed check time. **Quiet** means the last event was older. An idle agent can be quiet. **Possible gap** means that session has a timestamped turn or tool record in the last two minutes and its last matching hook is missing or more than 90 seconds behind the write. A long-running tool can cause a temporary gap. **Renderer active** means a shared tmux renderer process was running. A warning about two hook sources identifies a profile with both direct settings hooks and an enabled plugin. These can record an event twice.

To install from the command line, use `rc-troll`, which Homebrew installs. If you built the app yourself, write `".build/Remote Come Troll.app/Contents/MacOS/rc-troll"` in its place. The first command only inspects the machine. Run the install command for each agent you use.

```sh
rc-troll setup
rc-troll setup --component claude --apply
rc-troll setup --component codex --apply
rc-troll setup --component pi --apply
```

Claude Code and Codex use the same [plugin manifest](../plugins/remote-come-troll/.claude-plugin/plugin.json) and [hook definitions](../plugins/remote-come-troll/hooks/hooks.json). Review commands with `/hooks` in each Codex profile. Start a fresh Claude Code session or run `/reload-plugins`.

The command `rc-troll setup --component runtime --apply` deploys the native recorder, SSH helper and local marketplace only. The marketplace root is `~/.local/state/rc-troll/marketplace`. The agent install actions also deploy these files and run the equivalent of the following commands for their profiles.

```sh
market="$HOME/.local/state/rc-troll/marketplace"
claude plugin marketplace add "$market"
claude plugin install remote-come-troll@rc-troll --scope user
codex plugin marketplace add "$market"
codex plugin add remote-come-troll@rc-troll
pi install "$market/plugins/remote-come-troll"
```

Pi reads the recorder from that folder, so an update needs no new install. Start a new session, or run `/reload` in Pi. Pi then lists `recorder.ts` under **Extensions** and `ask-another-agent` under **Skills**, and the session is in the web console. If you turned the recorder off in `pi config`, only the install action turns it on again.

If you keep the settings of Pi in another folder, run `rc-troll setup --component pi --apply` in a shell that has `PI_CODING_AGENT_DIR`. The app does not see a variable of your shell, so its settings window still reports on `~/.pi/agent` and does not show this install.

To remove the recorder and the skill from Pi, run the next command. Then run `/reload` in each open session, or close it. Until you close it, its row can stay in the list with the last state.

```sh
pi remove "$HOME/.local/state/rc-troll/marketplace/plugins/remote-come-troll"
```

These limits apply to Pi:

- A session shows only with the recorder. Start a new session or run `/reload` after the install.
- A session shows its state but no conversation when Pi keeps it outside of its own `sessions` folder. This is the case with `sessionDir`, `--session-dir` and `PI_CODING_AGENT_SESSION_DIR`. Such a session cannot ask another agent, because the server checks the sender in its transcript.
- Ctrl+V does not paste an image into Pi over SSH.
- After a restart of tmux, nothing starts Pi again in its pane.
- The state "waits for you" can be missing when an extension draws its own window. A message from the page then goes into that window, and Pi never gets it. If your message is not in the conversation, open **Terminal**, close the window and send the message again.

For the older skills-directory or `@agents` plugin, choose **Migrate Plugin** or add `--migrate` to the agent install command. The installer checks each profile and updates each shared settings and plugin directory pair once.

- **Claude Code** backs up and removes explicitly marked settings hooks only after it verifies the replacement. The backup lives in `~/.local/state/rc-troll/backups`. Exclude the previous Remote Come Troll plugin from custom `--plugin-dir` launchers. Keep unrelated plugins available. Run `/reload-plugins` or open a fresh session.
- **Codex** keeps the older registration until the client confirms that all ten replacement hooks are enabled and trusted. Review the new `remote-come-troll@rc-troll` commands in `/hooks`, then choose **Finish Migration** or rerun the same migration command. Finishing disables the old registration for new clients. Keep the old plugin cache until all sessions opened before the migration have exited. Those sessions can still use it for status updates. If direct Codex settings hooks exist, remove those separately and review the remaining registrations.
- **tmux** backs up its previous installation, reloads the shared sidebar configuration and restarts the renderer. The installer preserves regular content panes.

After a turn, use **Check Again** to verify the last event. See the [cutover checklist](cutover.md) for upgrade order and recovery.

## Report from a second machine

1. In **Settings → Machines**, add an SSH alias that works without interactive prompts. Choose **Test & Manage**.
2. Select the remote machine in **Integrations**. Install or migrate each agent and optionally the tmux sidebar. Approve the Codex plugin locally on that machine.
3. For the command line, use `rc-troll setup --remote office` to inspect, then add `--component claude --apply`, `--component codex --apply`, `--component pi --apply` or `--component tmux --apply`. The SSH account needs a compatible OS and CPU for this build and `shasum`. Status checks reuse the installed recorder if its digest matches the bundled build. For other checks and deployments, the app sends the executable to a private temporary file, verifies its digest, and removes it when done.
4. Check the remote’s event times and confirm the session list updates.

Each host writes events locally under `~/.local/state/rc-troll`.
Each host uses `bin/rc-troll stream` for SSH event updates and `bin/rc-troll remote-files` for file previews. Deploy the runtime on each host before restarting a client with the new routes.
Synced settings can reference the same deployment path on each machine.
Run the installer on each machine to create the programs at that path.
Neither event delivery nor script deployment requires Syncthing.

To use the sidebar on that host, follow [Install on another machine](../crates/tmux/docs/how-to.md#install-on-another-machine).
The sidebar reads that host's local events and works without a local macOS panel.

The receiver caches remote events under `~/.local/state/rc-troll/remote/<host>/hosts`.
If the connection fails, the web sidebar marks that machine **Offline**. Expand the notice for a troubleshooting hint. Hollow dots mark saved sessions whose current activity is unknown. Previously loaded messages remain readable while the machine reconnects. Sending and terminal controls resume when it returns. **Server connected** refers to the browser’s link to the web server.
The app reconnects and resumes from its saved byte position.
It checks the source bytes before it resumes, and waits for complete lines.
Remote status also checks process identifiers and start times.
A vanished remote process gets the same 60-second grace period as a local process.

## Move existing storage

Preview the storage layout from the repository root with `python3 scripts/migrate-storage.py`. Keep backups of both directories and the configuration. The scripts do not need a GitHub rename to operate.

- **New installations** use `~/.local/state/rc-troll` immediately. No storage migration is necessary.
- **An older store alone** can use the macOS directory migration. Pause sync on both machines and inspect the dry run, including any orchestrator files supplied with `--bridge-caller PATH`. Run the same command with `--apply` only after checking the plan. The tool archives the original files, swaps directories and preserves compatibility launchers for sessions with cached commands. Build the app first so the migration can copy its standalone recorder. Agent registrations and Codex approvals stay unchanged. Switch each integration through Settings after the storage move.
- **Both stores already populated** require a separate event check. Run `python3 scripts/merge-stores.py --verify`. It compares complete local event records for the seven retained calendar days and leaves older history and foreign logs in the source archive. A version 1 marker records an earlier import and does not certify the version 2 configuration migration. If records are missing, stop writers, including the menu app, server and hooks, then use `python3 scripts/merge-stores.py --apply` and verify again. Preserve the backup and source archive. Avoid swapping populated directories.
- **Configuration** stays in `~/.config/remote-come-troll/config.toml`. Run `rc-troll migrate-config` to inspect old route and server files. Review the proposed changes before using `--apply`. Keep the original pairing identity and existing agent homes.

An older process can retain the hook command it loaded at startup. Keep compatibility launchers until those sessions have ended and any orchestrator end hooks have been updated.
