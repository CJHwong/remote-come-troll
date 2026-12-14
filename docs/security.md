# Security model

Remote Come Troll reads agent conversations, shows files, and types into
terminals. Treat every session row as privileged. This page states the trust
boundaries, the credentials, and the limits the code enforces.

## Trust boundaries

| Identity | What it can do | How it is proved |
| --- | --- | --- |
| Desktop owner | Read and type in every session, start and stop remote access, pair and revoke phones | The owner token in a 0600 file in the private state directory |
| Enrolled phone | Read and type in every session | A device token issued at pairing, stored in the phone's secure storage |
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
| `trust.json` | 0600 | One token hash per enrolled device key, and the revoked device keys. Written atomically as one file |
| `connect-allow.txt` | 0600 | The effective pipe allowlist, derived from `trust.json` and `[connect] allow` |

The single-use pairing code is not stored. It exists only in server memory.
Earlier releases wrote `devices.json`, `revoked.json` and `pairing.json`. The
first start after an upgrade migrates the first two into `trust.json` and
removes them. It also removes `pairing.json`.
| `logs/audit.log` | 0600 | The security audit trail |

The native app mints a single-use owner code and opens the panel with that code
in the URL fragment. The code expires after one minute and works once. A
fragment is not sent in an HTTP request and not sent in a referrer. The page
reads it, removes it with `history.replaceState`, posts it once to
`POST /api/auth`, and receives an HttpOnly, SameSite=Strict session cookie.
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
affected.

An open event stream (`/api/events`) keeps the credential that admitted it. It
re-checks that credential at least every 30 seconds and when the server state
changes. It ends when the session expires, or when the device is revoked.
EventSource then retries and receives 401. The web page does not yet
re-authenticate on its own; the phone app must reconnect. This is a known
limitation.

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

A blank config file, zero length or only whitespace, is not an edit. It changes
nothing: the running settings, the saved list and the allowlist stay as they
were. To remove every key, write `allow = []` in the file.

A key that was never enrolled is not revoked, so adding it back still works. A
device that only a pairing enrolled is not affected by config edits. An edit made
while the server is down applies at the next start. Before this change, the
server kept no list. A key removed before the first start of this version is
not revoked.

Rotating the host identity replaces the Iroh endpoint key and the ticket.
Enrolled device keys stay enrolled; they need the new ticket.

## Request policy

Every `/api/` route except `/api/health` and `POST /api/auth` requires a
session cookie or a bearer token. The check fails closed.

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

## Terminal targets

A terminal action resolves the session on the server. The client's
`expectedHost` and `expectedPaneId` must match, or the request fails with
`409 stale`.

Before every send, the server lists the tmux panes and the process table and
checks all of these:

- the pane still exists
- the agent PID is not a zombie
- the agent is still a descendant of the pane's process
- when the session has a recorded start time, the process start time matches
  within two minutes

The last check turns a recycled PID into a different target. A tmux restart,
an agent exit, a pane move, or a changed thread fails the check.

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

A preview resolves the path, checks that it is under a root, then opens it one
component at a time with `openat` and `O_NOFOLLOW`. The final descriptor must be
a regular file. A symlink that appears during the walk, a FIFO, a device, or a
directory is refused. Hard links and mount points inside a root remain
reachable, because Unix gives a path walk no way to tell where an inode came
from. A symlink that was already resolved inside the root before the walk is
allowed.

Background task output is readable only under the session workspace, the
runtime's own profile directory, or rc-troll's image and task stores. A task id
and a parent named `tasks` do not authorize a path by themselves. The remote
helper applies the same rule on the remote machine.

## Delivery guarantees

A message has three outcomes: rejected, delivered, or unconfirmed.

- Rejected means the server refused before writing.
- Delivered means the paste and the Enter both returned success.
- Unconfirmed means a transport failure happened after a write may have
  reached the pane. The API says so, and neither the server nor the page
  retries automatically.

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
| Subprocess output | 16 MiB per stream, then the timeout kills it |
| Transcript messages kept | 800 |
| Sparse transcript page index | 50,000 records |
| One transcript text block | 1 MiB |
| Images in one turn | 4, 16 MiB total |
| Partial JSONL record | 8 MiB |
| Audit log | 8 MiB, then one rotated file |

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
- The phone saves one pairing, so it remembers one computer. Tokens for other
  computers are not kept, and the phone must scan again to switch.
- A pairing code exists only after the owner chooses **Pair New Device** or
  **Make a new code**. It expires after ten minutes and does not change on each
  poll. The server does not make a new code by itself.
