# Guides

Tasks, one at a time. Each one ends with what you should see.

These guides describe the macOS panel and shared event collection.
For the terminal interface, see the [tmux guide](../tmux/README.md).

## Build or update the macOS app

Use macOS 14 or later with Rust, Cargo, and the Xcode Command Line Tools.
The shared hooks require `jq`. Use Python 3.11 or later for installation and tests.
The optional tmux component is not a build dependency.

1. Open a terminal in the repository root.
2. Run `bash build.sh`.
3. If Agent Board is running, quit it from its menu bar icon.
4. Run `open ".build/Remote Come Troll.app"`.
5. Check that its icon appears in the menu bar.

The build packages the unified `rc-troll` executable in `.build/Remote Come Troll.app`.
The builder uses an available Apple Development signing identity or signs locally.
Set `CODESIGN_IDENTITY` to choose a signing identity.

For native hooks, preview `rc-troll install-hooks` before running `rc-troll install-hooks --apply`.
Run the installer again when shared hook scripts change.
Restart Codex sessions after hook changes so they load the new configuration.
Rebuilding the app does not install hooks or update the tmux component.

Run `bash scripts/test.sh` to check both interfaces and build the app.
Make sure `python3` selects Python 3.11 or later before this check.

If you copy or move the app, enable Start at login from the copy you intend to use.
See [Start it at login](#start-it-at-login).

## Go to a session

Click a row and the panel takes you back to that session's terminal tab.

| Case | What happens |
|---|---|
| tmux session | Selects its pane on the recorded server. New hooks capture both identifiers. |
| the session's tty is on a tab | Selects that tab and raises the window. |
| the session's name is on one tab in its folder | Selects that tab. |
| one Ghostty tab in that folder | Selects that tab. |
| several tabs in that folder | Lists them by name and you pick. |
| no tab in that folder | Raises Ghostty and says so. |
| another machine, with a route | Selects the pane there over ssh, then brings the matching tab forward. |
| another machine, its stream not connected | Says so, and moves nothing. |
| another machine, no route | Says so, and moves nothing. |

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

Hiding a row and clicking one are both written to `~/.config/agent-stat/memory.json`, so
a restart keeps them. A hidden row still returns the moment its session asks for you
again, and a blue row turns red again the same way, which is what keeps either from
outliving the session it was about.

## Reach a session on another machine

List the SSH aliases you want the app to monitor in `~/.config/remote-come-troll/config.toml`:

```toml
remotes = ["laptop", "office"]
```

The app uses your SSH configuration for the connection and reads the event hostname from the remote machine. The menu uses SSH for events and tmux navigation. Configure a custom route if you need a particular terminal tab, attach command, or event source. Existing installations can import their routes with `rc-troll migrate-config`.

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

## Close a run an orchestrator finished

An orchestrator that runs an agent per turn and tears the pane down after each turn
leaves a row behind, because an interactive Codex reports no end for a session killed
that way. The orchestrator knows when the run is over, so give it one line to run when a
run finishes, passing the id of the agent session it just ran:

```
[ -n "$RUN_SESSION_ID" ] && ~/.local/state/agent-stat/bin/agent-stat-run-end.sh "$RUN_SESSION_ID"
```

The guard is there because a run event is not the only one an orchestrator raises: a
budget warning carries no session at all. If the run finished its turn, the row keeps the
answer and stays until you click it. If the run ended mid-turn, the row ends and clears
after ten seconds.

Send the line for every way a run can finish. A run that ends without it clears a minute
after its process exits, before you read its answer. That suits an unattended scheduled
job: nobody waits on its answer, so its row may clear on its own.

An orchestrator can resume the same session id for its next run. A new prompt starts a
new run, so that row works again until the bridge ends it too.

## Start it at login

Right click the icon and choose Start at login, which carries a checkmark while it is on. The same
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

Quit it with a right click on the icon, or `killall AgentStat`.

## Report from a second machine

1. From this checkout, run `python3 install.py --remote <host> --apply`. It runs the same
   install over ssh on the second machine, which needs no checkout. Run it again after a
   change to `hooks/` or `scripts/stream-events.py`.
   If you use the tmux sidebar there, also run
   `target/release/agent-stat-tmux install --remote <host> --shared --apply`.
2. Install hooks for each additional Claude or Codex profile that you use.
3. Add the host’s SSH alias to `remotes` in the receiving machine’s configuration.
4. Save the config and check the session list. The running menu and server pick up valid changes automatically.

Each host writes events locally under `~/.local/state/agent-stat`.
Each host also installs its own scripts there, including `bin/stream-events.py`.
Synced settings can reference the same deployment path on each machine.
Run the installer on each machine to create the programs at that path.
Neither event delivery nor script deployment requires Syncthing.

To use the sidebar on that host, follow [Install on another machine](../tmux/docs/how-to.md#install-on-another-machine).
The sidebar reads that host's local events and works without a local macOS panel.

The receiver caches remote events under `~/.local/state/agent-stat/remote/<host>/hosts`.
If the connection fails, the host shows offline and its cached history remains available.
The app reconnects and resumes from its saved byte position.
It checks the source bytes before it resumes, and waits for complete lines.
Remote status also checks process identifiers and start times.
A vanished remote process gets the same 60-second grace period as a local process.

## Move existing storage

Validate the transport before changing live storage on either machine.

1. Use separate test folders and a separate writer process on each machine.
2. Check new records, partial lines, daily file rotation, disconnection, and recovery.
3. Check that a vanished remote process clears after the grace period.
4. After all checks pass, retain the old history and move storage outside synced folders.
5. Update every agent profile and orchestrator end bridge caller on both machines.
6. Keep a compatibility launcher at the old script path for active sessions.
7. Check that both machines write to the new directory and the receiver receives remote events.

Active sessions can retain their old hook command until they restart.
The compatibility launcher must forward that command to the new local deployment.

The macOS migration script requires Python 3.11 or later.
Run `python3 scripts/migrate-storage.py` on each machine to check the plan without changes.
Pause sync for AgentStat and the affected settings on both machines before `--apply`.
The script retains history and configuration backups under `archive/` in the new directory.
It updates registered profiles and Codex trust entries. Name any other file that runs the end
bridge, such as an orchestrator config, with `--bridge-caller <file>`.
It swaps the directories atomically so open writers keep their file handles.
After in-flight hooks finish, remove the old `hosts` symbolic link and restore sync.
Keep the old script launchers until active sessions stop using their cached commands.
