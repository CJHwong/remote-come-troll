# Reference

This reference describes the macOS panel and shared event storage.
The [terminal reference](../crates/tmux/docs/reference.md) covers tmux controls, status, and recovery.
The [design page](design.html) shows the web console colours, type and components.

## What a row shows

Rows are grouped by the machine that wrote them, this machine first. Inside a group, rows
that need you (red or orange) sort to the top, then work in flight, then everything else:
rows you cleared, rows whose process is gone, and finished rows. Each rank is newest first.

| State | Means |
|---|---|
| red | an unread reply, a permission prompt, or a Codex question needs your attention |
| blue | ready before work starts or resumes, or a waiting row reached by a successful jump |
| orange | the turn failed. It also needs you and counts in the badge |
| purple | you interrupted it |
| green | working, with the running tool and its elapsed time. The dot pulses |
| grey | closed, or a process that vanished without an end record |

One more sign is not a state. It means that the agent stopped while a background task, such as
a shell command, still runs:

| Where | Sign |
|---|---|
| Web console | A slow grey dashed ring around the agent icon. |
| Mac menu | A still grey dashed ring around the dot, and the number of tasks in the row. |
| tmux sidebar | `◌` in the colour of the state instead of `●`, and the number of tasks in the row. |

It shows together with the unread or question sign, and never while the agent works. Only Claude
Code reports these tasks. It counts them at the end of each turn, so the number can be old until
the next turn ends. The sign goes away when Claude Code reports that its last shell ended.

Red carries one meaning and no other, so a glance down the panel finds every row that
wants you. Orange is the second colour that needs you: a failure counts in the badge and
stays for up to 12 hours, or until a successful jump or dismissal.
A successful jump stops the count but keeps the orange dot.
The row still says the turn failed. Work in flight counts whoever is doing it: a
turn that finished while its subagents run on stays green, keeps pulsing, and stays out
of the badge until its last subagent stops. A session that vanished without an end record
is waiting on nobody, so it takes the same grey as a clean end and stays out of the count.
A `Stop` finishes a turn. A `SessionEnd` or `RunEnd` closes the session and removes
its row even when the same process continues with another conversation.
A click on a session whose process ended moves nothing, because its old pane can belong to
something else now. For the same reason, a click on a row from another machine moves
nothing while the stream from that machine is not connected. The row keeps the last
status the stream sent, and a tmux restart there can give its pane to another run.

## What a row says

| Row | Text |
|---|---|
| session starts | `ready` |
| Claude session resumes | `resumed` |
| Claude session clears | `cleared` |
| Claude compaction completes between turns | `context compacted` |
| Codex has an open question | `Waiting for your answer` |
| idle turn, nothing under it | its last message |
| idle turn, 2 subagents running | `2 subagents, turn finished` |
| tool in flight, 1 subagent | `Bash, 6s (1 subagent)` |
| no tool, subagents running | `2 subagents` |
| any other state with subagents | its own text, then the count in parentheses |
| a session with a captured name | its folder, then that name in parentheses |
| a local row with no name, one matching tab | its folder, then that tab's name |
| a local row whose folder matches several tabs | its folder, then `3 tabs`; the click asks which |

A subagent or an in-process teammate is not a session you can go back to, so it never
gets a row of its own, and its tool calls are not recorded: they belong to the parent's
row, and on a busy machine they were most of the file. The start and the stop are
recorded, two lines per subagent, which is what keeps a parent row fresh and lets it
count what is running under it.

### Codex questions

When Codex calls `request_user_input_async`, its immediate tool return confirms
that the question was posted. The menu, tmux sidebar and web console keep it
pending while Codex continues working. Visiting the pane clears the unread
indicator. The web and phone console shows the end of the terminal and its keys, because
Codex records no such question that the console can answer. The keys include **Shift+←**
to review the queued question. A synchronous
`request_user_input` question shows [its choices](guides.md#answer-a-question).

The recorder keeps the tool name, turn ID and number of queued questions. It does
not record the question text, choices or your answer. Each `UserPromptSubmit` in
that turn counts as a response to one pending question, including a free-form
follow-up. A new turn, interruption or turn end clears remaining questions. The
synchronous `request_user_input` tool also clears when its own `PostToolUse`
arrives.

## The events file

One JSON record per line, one file per host per day:

```json
{"ts":1792217767,"event":"Stop","agent":"claude","agent_pid":47158,"session":"a1b2","cwd":"/work/api","tool":"Bash"}
```

`ts` and `event` are the only fields a row needs. Other fields are optional.
An older build on another machine can write a smaller record.
The optional `tmux_socket` field identifies the server that owns a pane.
New processes replace old terminal, pane, and socket metadata.
The reader skips a record that cannot decode and continues with the file.
The file name carries the host, because only that machine writes it.

A tmux sidebar clear appends an `Acknowledged` record. A press on the status dot and a selection of the content pane both clear:

```json
{"ts":1792217790,"event":"Acknowledged","session":"a1b2","file":"devbox-2026-12-07.jsonl","offset":48213}
```

`file` and `offset` name the end of the last event the sidebar showed.
The panel clears that row up to that point, so a later ask shows again.
The record changes no state and no row age.
A clear in the menu or the web console goes the other way: the server sets the
`@window_sidebar_seen` option of the pane to `FILE:OFFSET` of the last ask.

The optional `source` field distinguishes Claude's `SessionStart` events.
Ready sessions have solid blue dots and do not count toward the badge.
Ordinary tool calls show green unless Codex still has a question open.
Older records without `source` show `ready`.
The hook does not report auto recap as a separate start source.

Claude Code can send `session_title` in a hook payload.
Pi sends the name from `/name`, or else the first text of the user. A new session has neither.
For Codex, the hook reads `thread_name` from the active profile's `session_index.jsonl`.
It matches the exact session identifier and uses the latest valid matching name.
`CODEX_HOME` selects the profile. If unset, the hook uses `~/.codex`.
Names created after startup and later renames appear on the next hook event.
The app also reads names every five seconds from `~/.codex*/session_index.jsonl` and `CODEX_HOME`.
The remote helper sends these names with its existing five-second status update.
This fills names for quiet sessions and detects renames without a new hook event.
If profiles contain the same session, the newest valid `updated_at` selects its name.
Profiles that share an index through a symbolic link read that index once.
The receiver caches names beside the remote logs in `titles.json`.
It also keeps the last liveness answer in `alive.json` for session snapshots.
Name updates preserve session status, event timestamps, and attention counts.
The hook limits indexed names to 200 characters and replaces line breaks with spaces.
If the index is missing or unreadable, the hook still writes the event without a name.

## Where things live

| Path | What |
|---|---|
| `~/.local/state/rc-troll/bin/rc-troll` | Native executable for plugin events, run completion and setup. |
| `~/.local/state/rc-troll/marketplace/` | The machine-local marketplace for all agents. |
| `~/.local/state/rc-troll/bin/rc-troll-*.sh` | Compatibility scripts for older registrations and orchestrators. |
| `~/.local/state/rc-troll/bin/rc-troll stream` | The helper that streams this host's events and process status. |
| `~/.local/state/rc-troll/hosts/<host>-<date>.jsonl` | Local events, one writer per file per day. |
| `~/.local/state/rc-troll/remote/<host>/hosts/` | The receiver's cache of that remote host's events. |
| `~/.local/state/rc-troll/agent.token` | The token of the commands `agents`, `ask` and `task`. It opens only the paths for agents, not the console. |
| `~/.config/remote-come-troll/config.toml` | Shared settings, SSH aliases, and optional custom routes. |
| `~/.config/rc-troll/routes.json` | Legacy navigation routes accepted by the migration command. |
| `~/.local/state/rc-troll/state.json` | Private checkpoint with session state, log cursors, acknowledgements and dismissals. |
| `~/.config/rc-troll/memory.json` | Legacy acknowledgements and dismissals imported by the session store. |
| `~/.agents/tmux/rc-troll-tmux` | The native terminal executable and installer. |
| `~/.config/tmux/window-sidebar.conf` | Generated terminal configuration and bindings. |
| `~/.local/state/rc-troll-tmux/` | Private terminal recovery state and installation backups. |

## Commands and environment

| Name | What it does |
|---|---|
| `rc-troll checkpoint` | Preview event counts and eligible local days. Add `--apply` to save, verify and prune. |
| `bash build.sh` | Builds `.build/Remote Come Troll.app`. |
| `open ".build/Remote Come Troll.app"` | Opens the built macOS app. |
| `rc-troll setup [--remote HOST] [--json]` | Inspect installed and available builds, live session hook health, profiles, compatibility and tmux. |
| `rc-troll setup --component update --apply` | Install this build and refresh an installed sidebar if it differs. |
| `rc-troll setup --component repair --apply` | Repair the runtime, restart an installed sidebar and recover verified missing compatibility files. |
| `rc-troll setup --component runtime\|claude\|codex\|pi\|tmux --apply` | Deploy one integration locally or with `--remote HOST`. Add `--migrate` to replace an old plugin. |
| `rc-troll usage [--json] [ollama\|codex\|claude]` | Read plan usage on this machine: the 5-hour and weekly meters of each tool. The Claude read takes about 10 seconds and uses no tokens. It reads the profile the terminal uses, while the app always reads the default profile. Settings, Integrations, Plan usage saves the tracked tools to `usage.providers`. The web console shows them under the session list. To add an ssh machine with its own account, name it in `usage.machines`, for example `machines = ["avery"]` under `[usage]`. |
| `rc-troll agents` | List the other agent sessions, one per line. See [Messages between agents](#messages-between-agents). |
| `rc-troll ask HOST/SESSION 'TEXT'` | Send a message from this agent session to another one. `-` reads the text from standard input. |
| `rc-troll task HOST/SESSION/TASK [--wait]` | Show what became of a message, and the reply. `--wait` returns when the task ends or needs a person, or after 9 minutes. |
| `rc-troll run-end SESSION_ID` | Mark a completed orchestrated run. |
| `python3 scripts/merge-stores.py --verify` | Check retained local events when both old and new stores exist. |
| `target/release/rc-troll-tmux install` | Prints the terminal installation plan without writes. |
| `target/release/rc-troll-tmux install --shared --apply --reload --restart` | Installs one shared renderer per tmux server; preserves running content processes. |
| `target/release/rc-troll-tmux install --remote <host> --shared --apply` | Runs the same install over ssh on another host, which needs no checkout. |
| `bash scripts/test.sh` | Checks the panel, shared helpers, and terminal component, then builds the app. |
| `RC_TROLL_DIR` | Override the hook recorder’s event directory. Configure the app with `agents.state_dir`. |
| `RC_TROLL_ROUTES` | Select a legacy route file for the configuration importer. |
| `RC_TROLL_MEMORY` | Select a legacy receipt file to import. |
| `RC_TROLL_TMUX_STATE_DIR` | Selects another directory for terminal recovery, logs, and runtime state. |

Keep `--shared` on terminal upgrades. Omitting it selects separate renderers.
The shared socket and its locks use a private temporary directory.
See the [terminal files reference](../crates/tmux/docs/reference.md#files-and-environment) for that exception and the deployment flags.

Tests, probes and the other development aids are in [../CLAUDE.md](../CLAUDE.md).

## Start a new session

The desktop owner and an enrolled phone start a new session with the **+** button in the web
console. On a narrow layout or in the phone app, the button is in the session list footer. The
same operation accepts a direct request. The agent token gets 401.

```json
POST /api/sessions
{
  "host": "Local",
  "runtime": "claude",
  "cwd": "/absolute/path",
  "prompt": "Check the failing tests",
  "trust": false
}
```

If this Mac has no tmux server, the app starts one through a temporary `launchd` job. macOS then
does not charge the app for the energy that agents, builds and tests in tmux use. A tmux server
that already runs keeps its energy group until it stops. `rc-troll serve` starts tmux directly.

`host` is `Local` or a configured remote name. `runtime` is `claude`, `codex` or `pi`. `cwd`
must be an existing absolute folder on that machine. `prompt` is optional for Claude Code and
Pi, and required for Codex. It is passed as the first message. `trust` is optional and defaults
to false. The web console sends `trust: true` and warns that folder trust is on. The server
starts the agent in a new window of the tmux session that holds the most agent sessions on that
machine. If no tmux session holds an agent, it starts a new detached tmux session. It returns
the session after its first hook event:

```json
{"session": {"id": "…", "host": "Local", "runtime": "claude", "cwd": "/absolute/path", "paneId": "%3"}}
```

A folder or hook review that needs trust returns 409 `needs_trust`. Repeat the request with
`trust: true` after the owner confirms. Other errors are 400 `invalid_request`, `host`, `runtime`,
`starter`, `cwd` or `prompt`, 409 `trust_failed`, 502 `tmux`, `host` or `agent_start`, and 504
`timeout`.
If the start fails, the server closes its new window, or ends its new tmux session.

Named start commands can be added to the configuration. The New Session dialog shows each
starter after the three built-in agents.

```toml
[[starter]]
name = "claude-ollama"
runtime = "claude"
command = "claude-ollama"

[[starter]]
name = "codex-avery"
label = "Codex (Avery)"
runtime = "codex"
function = "codex-avery"
args = ["--yes"]
hosts = ["Local"]

[[starter]]
name = "claude-avery"
label = "Claude Code (Avery)"
runtime = "claude"
function = "claude-avery"
args = ["--yes"]
hosts = ["Local"]
```

`label` is the text in the New Session dialog; empty uses `name`. `runtime` is `claude`, `codex`
or `pi` and selects the rules, hooks and transcript reader. Set exactly one of `command` or
`function`. `command` is an executable on PATH, including
`~/.local/bin`. `function` is a shell function name. The server runs it through the interactive
shell `shell` (default `zsh`) so the function from `~/.zshrc` is available. `args` go before
the runtime flags and the first message. `hosts` limits the machines that offer the starter.
List `Local` or a `[[remote]]` name. Empty or omitted offers the starter on every machine. A
name with no matching machine is ignored. The request names a starter in `starter`; the server
refuses a command that is not in the configuration with 400 `starter`. It also refuses a starter
on a machine outside its `hosts` list with 400 `starter`. An invalid starter stops configuration
load.

If the command exits before the agent starts, the server returns 502 `agent_start` and puts the
last pane lines in `detail`. The New Session dialog shows that text. A wrapper that waits for
input keeps the pane open until the start timeout. Give `--yes` in `args` to stop the profile
check from asking when a credential is close to expiry. It still refuses an expired or missing
credential with its message.

The **Browse** button uses a folder list for the desktop owner and enrolled phones. The agent
token gets 401.

```text
GET /api/folders?host=Local&path=/absolute/path
```

`path` is optional. An empty path opens the home folder of the selected machine. The response
contains the resolved folder, its parent and its direct subfolders. Hidden folders are left out.
The list is sorted by name and stops at 500 entries.

```json
{
  "host": "Local",
  "path": "/Users/me/work",
  "parent": "/Users/me",
  "folders": [{"name": "api", "path": "/Users/me/work/api"}],
  "truncated": false
}
```

Errors are 400 `host` or `cwd` for an unknown machine or missing folder, and 502 `host` or
`folders` when the machine does not answer or returns data that the server cannot read.

## Messages between agents

[Let agents ask each other](guides.md#let-agents-ask-each-other) explains how to turn this on. The setting is `enabled` under `[agent_messages]`, and it is `false` by default. While it is `true`, the start hook gives each new Claude Code and Codex session in a tmux pane one sentence about the skill `ask-another-agent`. The commands talk to the running server on this Mac. `--config` and `--port` select another server, as for `rc-troll doctor`.

`rc-troll agents` prints one line per session, with tabs between the columns: address, state, agent, title and folder. The address is `HOST/SESSION`, with `Local` for this Mac. The session that runs the command is not in the list. The states are `idle`, `busy`, `waiting` (for its user), `offline` and `unknown`.

By default `rc-troll ask` allows 30 minutes in the queue. Put options before the address. Use `--queue-seconds 120` for two minutes (range 1–3600), or `--no-queue` for immediate delivery only. For a retriable request, supply a unique `--request-id` from the start. Reusing it for the same sender and receiver returns the remembered task, even if the text changes. Do not resubmit after an uncertain outcome.

Use `rc-troll task HOST/SESSION/TASK --cancel` from the sending session before delivery. A server restart keeps queued messages with their deadline, and a settings reload cancels pending deliveries. While the other machine cannot be reached, a queued message waits. After a long outage the server can need up to five minutes to see that the machine is back. A closed session ends its pending task. The worker checks the sender, receiver, pane, input and permissions again before delivery.

A2A clients opt into queuing with `queueSeconds` alongside `session` in the sender extension metadata. Omission or zero retains immediate-only behavior. A queued task has state `TASK_STATE_SUBMITTED` and `metadata.queued` set to true. POST to `tasks/ID:cancel` with the same sender metadata to cancel it.

`rc-troll ask` prints the address of the task and its state. The second line is the next command, unless the task has ended. `rc-troll task` prints the state. Both print the words after an empty line.

| State of a task | Means |
|---|---|
| `queued` | Waiting for safe delivery. The sender can cancel it. |
| `canceled` | Delivery stopped before the paste. |
| `held` | It waits until you release or drop it. |
| `sent` | It is in the pane, and the agent has not taken it yet. |
| `working` | The agent works on it. The words are what it said so far. |
| `waiting` | The agent waits for its user. |
| `done` | The words are the reply. |
| `failed` | The code in parentheses says why: `unconfirmed`, `draft_only`, `interrupted`, `api`, `no_answer`, `closed` or `expired`. |
| `rejected` | You dropped the held message (`hold_dropped`), or 30 minutes went by (`hold_expired`). |

`(mixed)` after the state means that another message went into the same turn, so the reply may answer that one too. `(truncated)` means that the reply was too long and its end is missing.

| Exit code | Means |
|---|---|
| 0 | The list is there, the message was accepted, cancellation succeeded, or the reply is there |
| 1 | An error, or the task failed or was rejected |
| 2 | Wrong usage |
| 3 | `rc-troll task` only: not finished |
| 4 | A person must act: `held` or `waiting` |

An error is one line on standard error: `error CODE: sentence`. A Codex sandbox adds the two lines for its rules.

`--wait` looks every 3 seconds and also returns in these cases:

- The agent said something, its background work goes on, and its words did not change for 2 minutes. The exit code is 3.
- The server did not answer for 60 seconds.

The sender is the session in `CLAUDE_CODE_SESSION_ID`, `CODEX_THREAD_ID` or `PI_SESSION_ID`. If more than one is set, `--from claude`, `--from codex` or `--from pi` picks one.

The server keeps 64 tasks at most. The open ones are in `agent-messages.json` in the state folder, so they outlive a restart. If two servers use one state folder, only the first one has this file. The ended ones are in memory only. It ends an open task after 2 hours and a held one after 30 minutes. It forgets each task 1 hour after its end.

## Remote routes

Add SSH aliases to the top-level `remotes` list. For example, `remotes = ["office"]` enables the standard event stream and tmux navigation. Use detailed routes for hosts with custom commands or tab preferences. For example, this configuration uses the standard SSH commands but brings a specific Ghostty tab forward when you select a session:

```toml
remotes = ["office"]

[[remote]]
name = "office"

[remote.route]
tab = "Work terminal"
```

A `[[remote]]` name may appear only once. An alias in `remotes` with one matching
`[[remote]]` entry is an override, not a duplicate. Two entries with one name stop
the server and the menu bar app at startup. A running server keeps its settings
and logs the error. The error names the file and the name. Edit the file in a text
editor: rename or remove one entry, then save.

Route overrides support these fields:

| Field | What it does |
|---|---|
| `events` | An argument array that starts the remote stream helper. Optional. |
| `tmux` | An argument array that reaches remote tmux for navigation. Optional. |
| `tab` | A Ghostty tab title substring for navigation. Optional. |
| `attach` | An argument array that reaches remote tmux from a new tab, such as `["/Users/you/.local/bin/mosh-tailcat", "laptop", "--", "/opt/homebrew/bin/tmux"]`. Optional. Name the program by full path. Exit status 69 falls back to the `tmux` command over ssh. |

An `events` command does not require a `tmux` command.
Each custom command has its own argument list.
The helper serves only its own host's files.
An offline connection retains its cached records and retries automatically.
The receiver resumes from the raw byte length and checks the last 4,096 bytes with SHA-256.
It waits for a complete line before it adds a record to the cache.

## What a click can print

| Case | Message |
|---|---|
| selected on this machine | nothing, the tab is on screen |
| no route for that host | `that session is on <host>, not on this machine` |
| that session reports no pane | `that session reports no tmux pane on <host>` |
| no pane matches the session title | `no pane matches <title> on <host>` |
| several panes match the session title | `multiple panes match <title> on <host>` |
| cannot run tmux there | `cannot reach tmux on <host>` |
| the pane is gone | `pane <pane> is gone on <host>` |
| no tab matched | `selected on <host>, no tab named <name> here` |

When the terminal search fails, the panel opens the same session in the web console.
The session and host travel in the URL fragment with the one-time launch code. If
the web server is not running, the panel shows the web server error instead.

## How long things take

| Refresh | Default timing |
|---|---|
| New hook events | On local file change or receipt of a complete remote record |
| Panel opening | The first draw uses a fresh snapshot |
| Menu timer | Every second while open, every three seconds during work, otherwise every five seconds |
| Process and tmux discovery | Every ten seconds, controlled by `agents.discovery_ttl` |
| Session end | On receipt of `SessionEnd` or `RunEnd` |

These intervals describe the menu app. A first scan or an SSH reconnect can
take longer. A new process needs a discovery scan before it can receive input.

| Stream timing | Seconds |
|---|---|
| Helper status interval | 5 |
| Heartbeat timeout | 20 |
| Reconnect delay | 1 to 30 |

Helper status includes process identifiers and start times.
An offline connection cannot confirm whether a remote process still runs.
