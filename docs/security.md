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
| `devices.json` | 0600 | One token hash per enrolled device key |
| `revoked.json` | 0600 | Device keys that must stay denied |
| `connect-allow.txt` | 0600 | The effective pipe allowlist |
| `pairing.json` | 0600 | The current single-use pairing code and expiry |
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
server ends them. Open the panel again from the app, or scan the current code
again on the phone. The long-lived owner and device tokens are not affected.

## Pairing and revocation

Pairing separates reachability from authorization.

1. The endpoint ticket in the QR code says how to reach the machine. It is not
   an authorization credential.
2. The pairing code is a random single-use value with a ten minute expiry.
3. The pipe accepts an unknown peer only when it presents the current code.
   The pipe moves `pairing.json` away in the same step, so a second peer cannot
   use the code.
4. The pipe issues a random device token, prints it once to the server, and
   sends it to the phone. The phone stores it in secure storage.
5. The server adds the peer to the allowlist file. The pipe rereads that file
   every two seconds.

Revoking a device removes its token, drops its server sessions, and rewrites
the allowlist. The pipe closes that peer's open connections on its next poll.
A revoked phone must pair again with a fresh code.

Rotating the host identity replaces the Iroh endpoint key and the ticket.
Enrolled device keys stay enrolled; they need the new ticket.

## Request policy

Every `/api/` route except `/api/health` and `POST /api/auth` requires a
session cookie or a bearer token. The check fails closed.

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

This release changes the pipe protocol. The phone app and the server must both
update. An old phone cannot connect to the new pipe; that is intentional.

An existing `[connect] allow` list keeps working. The first connection from
each listed key receives a device token. An empty list now denies every peer;
previously it accepted every peer.

The state directory is tightened to 0700 when the server starts. Existing
files keep their contents. Delete `owner.token` to issue a new owner token.

A phone that was paired with an older release must scan a new code once.

## Limits of this verification

The finding-by-finding record and the commands that were run are in
[security-review.md](security-review.md).

The macOS app, the server, the pipe, and the web page are tested on macOS in
this repository. A debug APK was installed on a Samsung SM-F9560 (Android API
37). Pairing, device token bootstrap, and console rendering were verified on
that device. Per-device revocation after a live connection and WebView escape
were not exercised on the device.
