# How it works

Each of these is a decision that looks odd until you know what it stands on. Most of them
were measured, not assumed.

## The menu and web console share one session store

The macOS app runs discovery on a worker thread and reads the session store directly.
Starting the web server adds an HTTP listener in the same process.
The menu includes standalone terminal sessions reported by hooks. The phone and
browser use `/api/state` and `/api/events` to see only sessions that discovery
matched to a tmux pane through the agent’s process tree. A pane ID in a hook
alone is insufficient. If a machine goes offline, its last verified sessions
remain visible as read-only until it reconnects.
Stopping that listener leaves the store and discovery running.
An independent `rc-troll serve` process uses the same code.

Each row has a host, a runtime and a session ID, and those three together name
one session. Two machines can report the same ID, and so can two
agents. Each stays its own row with its own transcript, draft, attachments and
terminal target. Two reports of the same host, runtime and ID are one session,
and the newer report wins. The checkpoint keys a session by host and ID. If two
runtimes ever report one ID on one host, neither row becomes a terminal target.
If two terminals hold the same Pi or Codex session and the newer one quits, the
session leaves the list until the older one gets its next prompt.
A request that names an ID without a host works only while exactly one row has
that ID.

The app checks processes and tmux panes
every ten seconds by default. Between checks, local file changes and streamed
remote events wake the menu worker. It reads complete records and updates the
status and age of existing rows without waiting for SSH. Opening the panel
requests a fresh snapshot. Background scans also wake the worker when they finish.

A newer Claude status takes precedence over an older hook phase. An idle reminder
cannot make an earlier tool call look active again. An explicit session end
removes that thread even if the agent process continues with a different thread.
Terminal input still requires a verified live target.

## Checkpoint and recovery

The app saves session state, acknowledgements, dismissals and complete line offsets
in `state.json` under the state directory. At startup it resumes each daily log
after the last complete record. A partial line waits for the next append.
After a trip to an earlier time zone, the newest log goes on until the local date catches up,
because the order of the events follows the file names.
The app checks the live process list before displaying saved sessions.

After publishing the checkpoint, the app retains today and the six preceding calendar days.
It removes only unchanged, fully read daily logs for the matching host.
Malformed or partially written files stay in place. Transcript files are independent.
The remote helper accepts a seven-day window from a compatible receiver and continues
to validate the length and tail digest of each file in that window.

Run `rc-troll checkpoint` to preview a manual migration.
For a remote archive, add `--import-remote NAME DIRECTORY` with a configured remote name
and a directory of daily logs. Quit the app and stop any standalone writer before adding
`--apply`. The command verifies the saved state before pruning covered local days.
It leaves the imported archive intact.

## The sidebar reads the same hooks

The macOS panel and optional tmux sidebar read the events written by the same hooks.
Pi has no hooks that start a command, so an extension starts the same program there.
The terminal installer adds no agent hooks, and the sidebar needs no running macOS panel.
Run `bash build.sh` to package the Rust panel from `crates/macos/`.

The sidebar lives under `crates/tmux/` and has one Rust executable with a built-in installer.
With `--shared`, one renderer serves all enabled windows and sessions on each tmux server.
The sidebar panes run no renderer processes of their own.
Menus, overlays, recovery, snapshots, and shortcut detection run in Rust.
The terminal reads the shared events without a Python helper.
It saves conversation recovery data separately from the shared event history.
Clearing a row in the sidebar also clears it in the panel. A press on the status dot and a selection of the content pane both count.
The panel and the web console share one record, so a clear in one shows in the other.
A clear in the panel or the web console also clears the sidebar. The server writes the place of the cleared reply to the `@window_sidebar_seen` option of the tmux pane, on this machine or over SSH. The app or the server must run for this.
All three use one reducer, `crates/session`, for the state of a session. They also apply the status that Claude Code publishes in its own session file, when it is later than the last hook event. A prompt of a background agent is the exception: it can stay open while the main agent runs and ends a turn, so a status that still says `waiting` after that turn counts.
See the [terminal explanation](../crates/tmux/docs/explanation.md) for layout and recovery behavior.
See the [terminal reference](../crates/tmux/docs/reference.md) for supported hosts, controls, and recovery limits.

## One writer per file

Each machine writes its own events under `~/.local/state/rc-troll/hosts`.
The file name carries the host. The stream helper serves only files for its exact host.
It never forwards cached events from another machine.

macOS can take a new host name from the network when no fixed one is set. Each machine therefore saves its first name in `~/.local/state/rc-troll/host-names`, and the hook, the app, the web console and the sidebar all use that name.
The file name is the hardware ID of the Mac, or the machine ID on Linux. A cloned disk or a shared home folder then never gives one machine the name of another.
Without a machine ID, or when the folder takes no file, the current name of the system counts.

To change the name:

1. Write the new name into the file of this machine in `host-names`. Use letters, digits, dots, hyphens and underscores.
2. If another machine has a route for the old name, change it there.
3. Restart the app, or the server.

The panel stops reading logs under the old name. They stay in `hosts`.

Each machine installs its own scripts. Neither events nor scripts require Syncthing.
The hook writes locally, so a failed network connection cannot delay an agent.

## The hook can never block an agent

The shared marketplace command runs the native recorder with a three-second timeout and returns success even when the executable is missing. The recorder returns an empty JSON response for malformed input or storage failures. It takes the agent process ID from the invoking shell and writes only the fields needed by the session store.

The marketplace calls the Rust recorder. Remote event streaming and file previews run as subcommands of that same executable. Only the optional storage migration creates forwarding scripts for sessions with cached paths.

## A remote click needs a route

A tmux pane id is only unique inside one tmux server, and a folder name exists on both
machines, so acting locally on a session from another machine would land in the wrong
place. The panel refuses by default, and a route you write is the explicit exception. Two
facts from a real second machine shape the route: a non-interactive ssh has no `tmux` on
its `PATH`, and a select issued from a shell with no `TMUX` moves the client attached to
that machine, which is why the pane comes up in the tab you already have attached.

## The fold is deterministic

The shared reducer uses the file name and end offset of each complete event.
Replaying a record at the same position leaves the session unchanged.
Record positions also distinguish events that share a timestamp.
Clicks and dismissals save those positions, so a later event can restore attention within the same second.
Existing memory files remain readable.

## A remote stream resumes after a failure

An optional `events` command starts a helper over Secure Shell (SSH).
It is independent of the `tmux` command used for navigation.
The receiver stores remote files in its own `remote/<host>/hosts` cache.
It resumes each file from its raw byte length.
A SHA-256 digest of the last 4,096 bytes checks that the source still matches.
The helper withholds an incomplete trailing line until the writer completes it.
It closes each log after the read, so retained history cannot exhaust open file descriptors.
Unchanged logs with precise change timestamps skip the open and digest check.
Changed logs and logs with coarse timestamps receive full validation.

A failed stream shows the host as offline and retains its cached history.
Connected hosts with no visible sessions show a `No active sessions` placeholder.
Reconnect delays increase from one second to 30 seconds.
A stream with no heartbeat for 20 seconds also becomes offline.
During slow cached replay, compatible helpers send progress without marking the host connected.
The receiver requests these frames explicitly, so older receivers keep their existing protocol.
Request writes cannot block the watchdog. A helper that ignores shutdown receives a forced stop after one second.
The helper sends status every five seconds.
Status also carries names for known sessions from the local Codex indexes.
The helper checks process identifiers and start times when it reports liveness.
Discovery checks the current processes and tmux panes before exposing a terminal target.

## Work in flight counts whoever is doing it

A turn can finish while its subagents run on. That session is not waiting on you, so it
stays green and stays out of the badge until its last subagent stops. The count is starts
seen minus stops seen, so a subagent killed with its parent keeps its share of the count
until that session ends.

## A dot turns blue when you have seen it

Clicking a red row marks it as seen. The dot turns blue and the badge stops
counting it. A new question, permission prompt, notification or finished turn
can turn it red again. A [Codex question](reference.md#codex-questions) keeps
its original acknowledgement while background tools run. Claude's repeated
idle reminder in the same turn also keeps a seen dot blue.

A ready session also has a blue dot before work starts or resumes.
Claude's start source distinguishes a new session, resume, clear, and completed compaction.
These rows do not count toward the badge.

## Plan usage is read as often as it matters

The server reads plan usage for each machine on its own schedule. This Mac
counts only when Settings tracks a tool on it. An ssh machine counts only when
`usage.machines` names it, because two machines often share one account and
one meter is enough. A listed machine runs its deployed `rc-troll usage --json`,
and the page hides the tools it does not have.
A Claude read starts `claude` and takes about 10 seconds, so the interval
follows activity on that machine:

| That machine | Read every |
|---|---|
| A session on it is working | 3 minutes |
| Nothing working, a page is open | 10 minutes |
| Nothing working, no page open | 30 minutes |

When a window on the machine is at 80% or more, the interval halves, but never
below 2 minutes. When a session starts working and the reading is older than
3 minutes, the next check reads that machine at once. A tap on a meter expands
it in place with reset times and the read time, and asks for a new read if
the last one is more than a minute old or failed. A failed
read keeps the last good numbers and shows why it failed.

The page shows only the windows a plan reports. A plan without a 5-hour limit
draws one full-width weekly bar. The page header shows no usage warning: one
tool near its limit says nothing about the session you have open.

The app reads on this schedule from launch, also while the web server is
stopped.

The app always reads the default Claude and Codex profiles. It starts each tool
without `CLAUDE_CONFIG_DIR`, `CODEX_HOME`, `CLAUDECODE` and
`CLAUDE_CODE_PROVIDER_MANAGED_BY_HOST`, because the app inherits the environment
of whatever started it. A launch from a terminal that runs under another profile
would otherwise show that profile's account, with nothing to say so. `rc-troll usage` typed in a terminal keeps that terminal's
profile, so `CLAUDE_CONFIG_DIR=~/.claude-work rc-troll usage claude` reads the
work account.

After each read the app writes the numbers to `usage.json` in its App Group
folder and asks WidgetKit to redraw. Two widgets read that file: Plan Usage
draws bars like the web console, and Plan Usage Dashboard draws one dial per
tool. Neither starts a tool itself. Between reads each widget moves its
countdowns every 5 minutes and drops a limit to 0% once its reset time
passes. If the app writes nothing for 40 minutes, both say "Not updating".
The idle interval is 30 minutes, so this happens only when the app stopped
reading.

An App Group needs a team, so only a build signed with an Apple Development or
Developer ID certificate has the widgets. An ad hoc build has none. WidgetKit
accepts a reload only from the app's main executable, and Rust cannot call
WidgetKit. So the app loads `libRcTrollWidgets.dylib` from its bundle and
calls one function in it.
