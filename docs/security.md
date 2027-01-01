# Security model

Remote Come Troll reads agent conversations, shows files, and types into
terminals. Treat every session row as privileged. This page states the trust
boundaries, the credentials, and the limits the code enforces.

## Trust boundaries

| Identity | What it can do | How it is proved |
| --- | --- | --- |
| Desktop owner | Read and type in every session, browse folders, start a new session, start and stop remote access, pair and revoke phones | The owner token in a 0600 file in the private state directory |
| Enrolled phone | Read and type in every session, browse folders and start a new session | A device token issued at pairing, stored in the phone's secure storage |
| Agent on this Mac | List the sessions, send them messages and read the replies. Only while the owner has messages between agents turned on | The agent token in a 0600 file in the private state directory |
| Unknown Iroh peer | Nothing | It is not in the pipe allowlist and has no valid pairing code |
| Unknown local application | Nothing on the HTTP API | It has no cookie and no token |
| Unrelated website | Nothing | Host, Origin and Fetch Metadata checks, and no CORS response |
| Agent output, transcripts, workspace files | Data only | Never treated as instructions or authorization |

A loopback address is not an identity. The Iroh pipe forwards over loopback, so
the HTTP server sees 127.0.0.1 for the owner browser, a phone, and any other
local application. Authentication is a credential check on every request.

## Credentials

The server creates these files under `~/.local/state/rc-troll/`:

| File | Mode | Purpose |
| --- | --- | --- |
| `owner.token` | 0600 | The desktop owner's 32 byte token |
| `agent.token` | 0600 | The 32 byte token for messages between agents. It opens `/api/a2a/` and nothing else |
| `agent-messages.json` | 0600 | The text, the two sessions and the state of each open message between agents. The server removes the file when no message is open |
| `trust.json` | 0600 | One token hash per enrolled device key, and the revoked device keys. Written atomically as one file |
| `connect-allow.txt` | 0600 | The effective pipe allowlist, derived from `trust.json` and `[connect] allow` |

The single-use pairing code is not stored. It exists only in server memory.
Earlier releases wrote `devices.json`, `revoked.json` and `pairing.json`. The
first start after an upgrade migrates the first two into `trust.json` and
removes them. It also removes `pairing.json`.
| `logs/audit.log` | 0600 | The security audit trail |

The native app mints a single-use owner code and opens the panel with that code
in the URL fragment. A fallback link from a session click also carries that
session's id and host in the fragment. The code expires after one minute and
works once. A fragment is not sent in an HTTP request and not sent in a
referrer. The page reads it, removes it with `history.replaceState`, posts the
code once to `POST /api/auth`, and receives an HttpOnly, SameSite=Strict session
cookie.
The long-lived owner token stays in its 0600 file; the code in the process
command line is a short-lived capability, not the owner token.

The phone follows the same exchange with its device token. The WebView loads
`http://127.0.0.1:<port>/?view=phone#token=<device-token>`.

The server stores only a SHA-256 hash of each device token. An empty allowlist
authorizes nobody. A configured key is trusted only because the owner wrote it
in `[connect] allow`.

Browser sessions live in memory and expire after twelve hours. Restarting the
server ends them. Open the panel again from the app. A new pairing code needs
Pair New Device in the panel. The long-lived owner and device tokens are not
affected. One device holds at most 8 browser sessions and the server at most
256. A new session over a limit ends the oldest one.

Each session's unsent text field draft, pasted text cards and images stay in the
browser until you send them or clear them. Text field drafts use `localStorage`
under `rct.draft.*`. Draft attachments use the `rc-troll-drafts` IndexedDB
database. They never reach the server before Send. A sent message keeps a copy
there, its text under `rct.unsent.*`, until the server confirms it or you edit or
discard it. Clear the site data to remove them. The session cookie and tokens are
not stored there.

A device session belongs to the exact device token that opened it. The server
creates the session while it holds the same lock a revocation takes, so a
revocation either comes first and refuses the token, or comes after and removes
the new session. Every request also checks that the ledger still holds that
token for the device. A revoked device, or a device whose token was replaced by
a new grant, loses every older session at its next request.

An open event stream (`/api/events`) keeps the credential that admitted it. It
re-checks that credential when device trust changes, when the server state
changes, and at least every 30 seconds. A revocation ends the stream within a
moment of the denial, not at the next timer.
EventSource then retries and receives 401.

In the phone app, the page then asks the app for a new session. The page posts
`auth-expired`, or `auth-missing` when it started with no session at all. The
app sends the saved device token to `POST /api/auth` through
`window.rcTrollAuthenticate`, only on the console origin. On success the page
resumes without a reload and keeps any draft. Only a token that `POST /api/auth`
refuses with 401 marks the phone as removed. After a 403, a 429 or no answer, the app
tries three more times, and again when you return to the app. The page ignores a late
401 that belongs to an earlier session. A pipe greeting refused with "device not enrolled" also marks the phone as removed.
A removed phone never renews by itself; it needs a new code from the computer.

## Pairing and revocation

Pairing separates reachability from authorization. The server decides every
authorization. The pipe only carries the requests.

1. The endpoint ticket in the QR code says how to reach the machine. It is not
   an authorization credential.
2. The pairing code is a random single-use value with a ten minute expiry. The
   server keeps it in memory, and a new code replaces the old one. The owner
   creates each code with **Pair New Device** or **Make a new code**. Turning on
   remote access, reading the status, and loading the QR image never create one.
   The panel shows the QR only while the code is live.
3. A phone that presents a code sends it to the pipe. The pipe asks the server.
   The server checks the code and consumes it only after the grant and the
   allowlist both save.
4. The server issues a random device token, stores only its hash, and returns
   the token through the pipe. The pipe sends it to the phone, which stores it in
   secure storage. The server writes the allowlist before it saves the grant. A
   failed allowlist write commits nothing. A failed grant save writes the
   allowlist again without the peer. The code stays usable for a retry in both
   cases. If that second rewrite also fails, the allowlist file can list a peer
   that the trust file does not hold. A restart rewrites the allowlist from the
   trust file, so the peer is removed then. This is a known limit.
5. The pipe admits a peer only after the server answers. It rereads the
   allowlist file when the server pushes a reload.

A peer that is allowed but has lost its token may ask for a new token with no
code. A revoked peer may not. Only a valid pairing code clears a revocation.

Revoking a device denies it first. The server removes the token, drops its
sessions, rewrites the allowlist, and pushes a reload to the pipe. When the
allowlist write succeeds, the pipe closes that peer's open connections at once.
If the write fails, the pipe keeps the old file until a later write succeeds. The
server still rejects the revoked token on every request. A revoked phone must pair again
with a fresh code. "Revoke all" also clears the pending code. It also denies each
configured key, and that key returns only through a new pairing, not a config reload.
If the save fails, the server reports the error and the denial holds for this run. Retry the
revocation so that it survives a restart.

Removing a key from `[connect] allow` revokes that key when a pairing enrolled
it. The server saves the configured keys in `trust.json`. At each start, and at
each config reload whose `[connect] allow` differs from the keys the server runs,
it compares the new list with the saved one. An enrolled key that left the list
is denied, and its open connections close. The denial stays after a restart.
Putting the key back into the config does not restore access. The phone must
pair again with a new code.

If a reload cannot save `connect-allow.txt` or `trust.json`, the reload fails and
the server keeps its running settings. A key that only the new list adds is not
admitted. A denial from the new list still holds in memory. The server remembers
that its files lag memory, so the next reload writes them again. This applies
to the same settings saved again, and to the previous settings saved back. The
error names both failures when the rollback write also fails.

A blank config file, zero length or only whitespace, is not an edit. Editors
often write one for a moment during a save. It changes nothing: the running
settings, the listener, the pipe, the saved list and the allowlist stay as they
were, and the server reports "The settings file is empty. The server keeps its
running settings." Deleting the default file is different: the server returns to
the default settings, but it still keeps the configured keys and the pipe
identity, so no phone loses access. To remove every key, write `allow = []` in
the file.

A key that was never enrolled is not revoked, so adding it back still works. A
device that only a pairing enrolled is not affected by config edits. An edit made
while the server is down applies at the next start. Before this change, the
server kept no list. A key removed before the first start of this version is
not revoked.

Rotating the host identity replaces the Iroh endpoint key and the ticket.
Enrolled device keys stay enrolled on the computer. The phone app keeps each token
under the endpoint id of its computer, so it never sends the old token to the new
identity. Each phone needs a new code from **Pair New Device**.

## Request policy

Every `/api/` route except `/api/health` and `POST /api/auth` requires a
session cookie or a bearer token. The check fails closed. The paths under
`/api/a2a/` have a check of their own. See [Messages between
agents](#messages-between-agents).

`POST /api/auth/launch` returns a new launch code to a caller with the owner
token. The desktop app uses it to open the console of a server it did not start,
such as `rc-troll serve` in a terminal. The app first checks that the process
holding the port runs as the same user and is an rc-troll binary, so it never
sends the owner token to an unrelated program. A device token gets 403.

The session cookie is named `rc_troll_session` and is scoped to the host, not
the port, as browsers do for every cookie. Two rc-troll servers on one machine
therefore share one cookie slot, and signing in to one replaces the other's
cookie. A process of the same user can read `owner.token` anyway, so the cookie
adds no boundary between local processes of one user.

A bearer token is the owner token or a device token. A launch code opens one
owner session at `POST /api/auth` and is used up there. A request that sends a
launch code as a bearer token is refused, and the code stays unused.

Failed launch codes are counted per server. After twenty failures in a minute,
`POST /api/auth` answers 429 for every wrong code. A valid owner or device token
is never throttled, so the owner can still sign in during a flood of wrong codes.

Enrollment has no rate limit. A pairing code is 128 random bits, expires after
ten minutes, and works once. A wrong code writes nothing to the audit log and
changes nothing, so guessing is not feasible and is accepted.

Before a credential is considered, the server rejects:

- a Host header that is not `127.0.0.1`, `localhost`, or `[::1]`
- a forwarded header (`Forwarded`, `X-Forwarded-*`, `X-Real-IP`)
- duplicate Host, Origin, Authorization, or Cookie headers
- an Origin that is not exactly this origin
- a state change with no same-origin Origin
- `Sec-Fetch-Site` other than `same-origin` or `none`
- a state change that is not `application/json`

The owner role is required for `/api/connect/*`. An enrolled phone gets 403
there. It cannot read the pairing code, start or stop remote access, rotate
the identity, or revoke a device.

The multipart attachment route also requires the `X-RC-Troll-Attachments: 1`
header, which a third-party HTML form cannot set. SSE uses the same session
cookie; EventSource sends it on the same origin.

## Start a new session

The desktop owner and an enrolled phone can start a new session through `POST /api/sessions`.
The agent token opens only `/api/a2a/`. The request names a machine, one of the three
agents or a configured starter for that machine, and an existing absolute folder. The server
starts no arbitrary command. It refuses a starter whose `hosts` list names other machines. It
starts the configured agent binary or starter in a new window of the busiest tmux
session, or in a new detached tmux session when no tmux session holds an agent. The agent then
runs with the rights and the default profile of the account that owns the server. The optional
first message is passed as the first user message; Codex requires one before it creates a
session.

The web console sends `trust: true` when the person starts a session and shows that folder
trust is on. Claude Code then accepts its folder prompt, and Codex starts with
`--dangerously-bypass-hook-trust`. The Codex flag applies to every enabled hook for that
invocation, including user, plugin and project hooks. Claude Code folder trust lets the project
settings, hooks and MCP servers of that folder run. Use the console only for folders that the
owner trusts.

A direct request to `POST /api/sessions` still defaults `trust` to false. If Claude Code shows
its folder trust prompt or Codex shows its hook review prompt with that default, the server
stops the new window or tmux session and returns `needs_trust`. A second request with
`trust: true` records an explicit owner or phone choice. The audit log records each start, its role and
device key, machine, agent, starter name, session id, folder and trust value. It does not record
session ends or why an agent stopped.

An enrolled phone has the same start and trust rights as the owner. Pair only a device that the
owner trusts.

The server returns the discovered session after its first hook event. It ends its new tmux
session when the agent exits, asks for trust, or does not appear before the wait ends.

The desktop owner and an enrolled phone can list folders through `GET /api/folders`. The route
returns direct subfolder names only, leaves out hidden folders, and accepts only an existing
absolute folder on the selected machine. The agent token opens only `/api/a2a/`. The folder
picker in the console uses this route. The start request still checks the folder and does not
rely on the picker.

## Messages between agents

An agent in a terminal can send a message to another session through `/api/a2a/`.
This is off by default. While `[agent_messages] enabled` is false, each of these
paths answers 403, and no message goes out. The server reads the switch on each
request, and again before each reply of a request that waits. A message that is on its
way into a pane when the switch goes off can still arrive.

Only `agent.token` opens these paths. The owner token, a phone token and a session
cookie get 401 there. The agent token gets 401 on every other protected route, and
`POST /api/auth` gives it no session. The clients are commands and not pages, so the server
refuses each request with an `Origin` header. It also refuses a foreign Host, a
forwarded header and a duplicate security header.

A message goes at once only if the sender has full access, or if both sessions run the
same program in the same mode. In the second case, a text for Claude Code must also name no
file with `@`, because Claude Code opens such a file without a question. The server holds
every other message for the user. It also holds a message if one of the two modes is
unknown. Only the owner or a paired phone can release or drop it. The first line of each
message says that it comes from an agent and approves nothing.

Before these checks, the server takes out each character that nobody sees, such as a
zero-width space. A client can take them out too, and would then read another text than the
one that was checked. A release names the mode of the receiver that the user saw. If the
receiver has another mode by then, the message stays held, unless it needs no hold in the
new mode.

The audit log gets one line for each message, release and drop. The line has the two
sessions, the decision and the code, never the text.

Pi asks for no permission, so its rights always count as full access. The server cannot
see an extension of the user that blocks tools. A message from an agent with limits to Pi
therefore waits for the user, and a message from Pi does not wait.

The agent token limits a mistake or a leak of this one file. It is no wall against a
hostile agent:

- An agent without a sandbox runs as the same user. It can read `owner.token`, type
  into tmux itself, or change the settings file.
- The sender names itself. A program with the token can give the id of any live
  session, and the message then has the name and the rights of that session.
- Each holder of the token can read the tasks and the replies of all agents.
- The first line is a text. The receiving model can still follow a bad request.
- The receiving client gets the text as if the user typed it. A word that the client
  itself acts on can work in a message too.

Open tasks outlive a restart of the server. Their text is in `agent-messages.json` until the
task ends. A queued message gets every check again before it goes out, and a held one still
waits for the user. Ended tasks and all replies live in memory only.
Delete `agent.token` and restart the server to issue a new one.

## Terminal targets

A terminal action resolves the session on the server. The client's
`expectedHost` and `expectedPaneId` must match, or the request fails with
`409 stale`.

Before every send, the server lists the tmux panes and the process table and
checks all of these:

- the pane still exists
- the agent PID is not a zombie
- the agent is still a descendant of the pane's process
- the agent's process start time equals the start time the discovery scan read
  from the same host's process table

The last check turns a recycled PID, or a new program in a reused pane, into a
different target. A tmux restart, an agent exit, a pane move, or a changed
thread fails the check. A row with no scanned start time, such as one from an
older cache, falls back to the agent registry's start time within two minutes.

A screen read runs the same owner check as a write, so a stale row never shows
another process's screen. A request that names no host is accepted only when
exactly one row has the session id; otherwise it fails with `409 host`. A key
sent without a terminal target can only answer a prompt that is on screen.

A per-pane lock serializes application requests, but it cannot stop an
external process from changing the pane. The checks run immediately before the
write. If the write fails after a paste, the API returns an uncertain delivery
error and does not retry.

A prompt check blocks ordinary messages while a permission marker is on
screen. The dedicated terminal interface still sends intentional keys.

## File access

The default preview roots are the session workspace and rc-troll's own image
store. `[safety] extra_roots` adds more. The filesystem root is never a root.
The compile-time source directory and `/tmp` are not defaults.

A preview resolves the path and checks that it is under a root. It then opens
the root itself one component at a time from `/`, and the path below it the same
way, each step with `openat` and `O_NOFOLLOW`. Only plain path components are
accepted: an absolute part or `..` is refused. The final descriptor must be a
regular file. A symlink that appears during the walk, a FIFO, a device, or a
directory is refused. If another process swaps a parent directory for a symlink
after the check, the read fails; it never follows the link. A symlink that was
already resolved inside the root before the walk is allowed.

`/` is never a root, on this machine or on a remote one. A remote session whose
working folder is `/` has no previews.

These assumptions remain:

- The open fixes which file is read. A process of the same user can still change
  that file's content after the open.
- A hard link inside a root to a file elsewhere reads as an ordinary file, and a
  mount point inside a root counts as part of the root. A path walk cannot see
  where an inode came from.
- Remote roots are narrower than local ones: no `extra_roots` and no image store.
  The remote helper applies the rules on the remote machine, as the remote user.

Background task output is readable only under the session workspace, the
runtime's own profile directory, rc-troll's image and task stores, or the task
folder of that one Claude Code session:
`/tmp/claude-UID/PROJECT/SESSION/tasks` (`/private/tmp` on macOS). The session in
the path must be the one that is open. On this machine the folder must also belong to
the user and contain no symlink. On a remote machine the server cannot check the
owner. The owner browser and every enrolled phone can read this output, with any
secret that a command prints. A task id
and a parent named `tasks` do not authorize a path by themselves. The remote
helper applies the same rule on the remote machine. It opens the output file once
through the same descriptor walk and reads its size and its tail from that one
open file. An older remote helper cannot do this; the server then answers "Update
the rc-troll helper on <host> to read task output." and never falls back to a
shell read.

### HTML previews

An HTML file in a session folder is data from an agent, so the console never puts it in
its own page. `GET /api/sessions/{id}/page` makes the same checks as the file reader and
answers with a policy of its own:

- `sandbox` without `allow-same-origin` gives the file an origin of its own, also when its
  address opens outside the frame. It has no cookie and no access to the console, and the
  request policy refuses its calls.
- `default-src 'none'` stops every load. Before delivery, the server copies local
  stylesheets, pictures, fonts and media that the page references into the page as inline
  styles and `data:` URLs. It reads them inside the session folder: stylesheets use
  `max_file_bytes`, and pictures, fonts and media use `max_image_bytes`. It also stops after
  256 asset attempts on this computer, or 16 over a remote connection, and a fixed output
  budget. An unresolved reference stays as written and the policy refuses it. External
  resources stay blocked, and the policy of the console page stops the frame from loading
  from another site.
- Scripts run only after the owner chooses **Run scripts**, and only for that file.

Android gives the `PhoneBridge` channel to every frame. The phone app hands the console
page a random key at each load, and then drops each message without it. In an app that has
no such key, the page does not offer **Run scripts**.

A script that never ends can still freeze the page or the app until you close it.

### Phone app builds

A real phone needs a release build. The app turns page inspection off, but Android keeps
it on in a debug build. A computer that the phone allows for debugging can then read the
page with its session, and list the private files of the app. In a release build, Android
refuses both. See [Release build](../apps/phone/README.md#release-build).

## Delivery guarantees

A message ends in one of four outcomes:

| Outcome | Code | Meaning |
| --- | --- | --- |
| Rejected | `stale`, `host`, `permission_prompt`, `tmux`, `timeout` and others | Nothing reached the pane. tmux refused, or a check failed before the first write |
| Delivered | `ok: true` | tmux accepted the paste and the Enter. The transcript shows the message when the agent reads it |
| In the draft | `draft_only` | The text is in the terminal draft. The check before Enter failed, so Enter was never pressed |
| Uncertain | `unconfirmed` | A paste or the Enter failed in a way that does not prove tmux did nothing, such as a timeout or a broken SSH link |

The server gives one message 25 seconds and one terminal keystroke request 12
seconds. Both end before the browser's own limits of 30 and 15 seconds, so the
server decides what the page says. A deadline that passes before the first
write is a rejection. One that passes after it is uncertain.

The page sends a random request id with each Send click. The server remembers
the last 256 ids for ten minutes. A repeat of a running id gets `in_progress`,
and a repeat of a finished id gets the first outcome without a second paste.
Neither the server nor the page retries on its own. Drafts and attachments stay
in the composer after every failure.

There is no exactly-once guarantee. tmux and SSH do not offer one.

## Resource limits

| Limit | Value |
| --- | --- |
| HTTP body | 8 MiB, except attachments |
| Attachments | 4 images of 256 KiB, plus 4 text pastes and 1 MiB of headers |
| Live SSE streams | 32 per server |
| Pipe connections | 64 |
| Streams per pipe connection | 32 |
| Streams per pipe in total | 128 |
| Greeting | 1024 bytes, 5 second deadline |
| Subprocess output | 16 MiB per stream. More is an error, never a silent cut |
| Remote transcript read per poll | 8 MB |
| Remote event backlog read per poll | 4 MiB per file |
| Transcript messages kept | 800 |
| Cached transcript text | 64 MiB per session, 256 MiB for all sessions. The least recently used session goes first. Older messages stay reachable by paging |
| Sparse transcript page index | 50,000 records |
| One transcript text block | 1 MiB |
| Images in one turn | 4, 16 MiB total |
| One JSONL record, complete or partial | 8 MiB. A longer record is skipped whole, and parsing resumes at the next line |
| Browser sessions | 8 per device, 256 in total |
| Phone local connections | 64 |
| Recent send request ids | 256, for ten minutes |
| Audit log | 8 MiB, then one rotated file |
| Plan usage reads | One at a time per machine, at most every 2 minutes on schedule. A tap reads again only when the last reading is over a minute old or failed. A phone may read and tap |

## Migration

The server and its bundled pipe use control protocol version 3. The server
checks `device-allowlist-version` before it starts a listener, and refuses a pipe
that reports another version. Install the app and its pipe together. The phone's
wire protocol did not change in this step.

This release changes the pipe protocol. The phone app and the server must both
update. An old phone cannot connect to the new pipe; that is intentional.

An existing `[connect] allow` list keeps working. The first connection from
each listed key receives a device token. An empty list now denies every peer;
previously it accepted every peer.

The state directory is tightened to 0700 when the server starts. Existing
files keep their contents. Delete `owner.token` to issue a new owner token.

A phone that enrolled with an older release keeps its saved pairing. It gets a
new device token on its next connection, with no scan. A saved pairing whose
code never enrolled needs a new code from **Pair New Device**.

## Limits of this verification

The finding-by-finding record and the commands that were run are in
[security-review.md](security-review.md).

The macOS app, the server, the pipe, and the web page are tested on macOS in
this repository. A debug APK was installed on a Samsung SM-F9560 (Android API
37). Pairing, device token bootstrap, and console rendering were verified on
that device. Per-device revocation after a live connection and WebView escape
were not exercised on the device.

Known limits of the trust changes:

- A revocation whose trust save fails denies the device for the current run
  only. A restart can restore the device until the owner retries the revocation.
  The owner receives the error.
- If the allowlist write fails during a revocation, the pipe keeps the older
  list until a later write succeeds. The server still rejects the revoked token
  on every request.
- Deleting `trust.json` resets the revocations of configured keys. Only the
  owner account can delete it. The old `revoked.json` behaved the same way.
- The phone keeps one saved connection per computer, keyed by the computer's
  endpoint id. A scanned code is only a candidate until the computer accepts it,
  so a failed pairing with a second computer leaves the first one working.
- A new pairing with a computer the phone already knows replaces its token on
  the computer at once. The phone writes the new token to a staging key before it
  checks it, and tries the staged token first on its next start. If the app dies
  after the computer issues the token but before that write, the phone needs a
  new code.
- A pairing code exists only after the owner chooses **Pair New Device** or
  **Make a new code**. It expires after ten minutes and does not change on each
  poll. The server does not make a new code by itself.
