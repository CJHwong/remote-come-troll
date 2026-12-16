# Security review and remediation

Baseline: `main` at `8adff91` (v0.1.7). This review and the fixes in the working
tree are uncommitted and unpublished. The trust model and the operator-facing
rules live in [security.md](security.md).

## Verification method

Each finding was traced through the current code before a fix. The checks in
the table below ran on macOS 27.2 (Darwin 27.2.0), Rust 1.93.0, Flutter 3.44.8.
The browser probes ran against a real `rc-troll` server with an isolated home,
event store, tmux server and loopback port. A debug APK was built from this
revision and installed on a Samsung SM-F9560 (Android API 37). Pairing, device
token bootstrap, and console rendering were verified on that device. Per-device
revocation end to end and WebView escape were not exercised on the device.

## Findings

| ID | Severity | Verification | Root cause | Resolution | Tests | Remaining limitation | Status |
| --- | --- | --- | --- | --- | --- | --- | --- |
| SEC-01 | Critical | Confirmed | No authentication existed on any `/api/` route | Added `auth.rs`: owner token in a 0600 file, device tokens, HttpOnly SameSite=Strict session cookies, bearer support, SSE cookie auth, owner/device roles | `auth.rs` unit tests; browser probes authenticate through the real server | Sessions are in memory and end on restart | Fixed and verified |
| SEC-02 | Critical | Confirmed | Empty `--allow` accepted every peer; the ticket doubled as authorization | Pipe denies an empty allowlist; pairing code is random, single-use, ten minute expiry; the server keeps the code in memory and consumes it only after the grant and the allowlist save; the pipe asks the server for every enrollment and admits no peer on its own; the server issues the device token; allowlist file is authoritative; revocation denies before it saves and closes connections | `a_pairing_code_enrolls_one_device_once`, `a_failed_allowlist_write_rolls_back_the_grant_and_keeps_the_code`, `concurrent_enrollments_consume_one_code_once`, `a_revoked_device_is_not_readmitted_without_a_pairing_code`, the pipe `admission` and `the_studio_closing_stdin_stops_the_listener` tests | End-to-end phone pairing not run on a device | Fixed, awaiting Android device verification |
| SEC-03 | High | Confirmed | The phone's loopback listener forwarded any local caller to the Mac API | The Mac API now requires a device token; a phone local app that borrows the tunnel gets 401 on every sensitive route; the token lives in Android secure storage | Server auth tests; Dart transport tests; probe of unrelated 200 response | A local app can still reach public page assets and `/api/health` | Fixed, awaiting Android device verification |
| SEC-04 | High | Confirmed | Sensitive POSTs had no origin/content-type policy; an IP check was used for pairing | Global policy: loopback Host, same-origin Origin, Fetch Metadata, duplicate-header rejection, forwarded-header rejection, JSON or multipart content type; CSP and frame/cache headers retained; no CORS response | `request_policy` tests; real browser probes | No explicit HTTP request timeout for non-SSE routes | Fixed and verified |
| SEC-05 | High | Confirmed | Admin routes were reachable by any loopback caller; source address was treated as trust | `/api/connect/*` requires the owner role; the source-address check was removed; the native menu uses the in-process controller | `operator` test; auth role tests | None for the current product scope | Fixed and verified |
| SEC-06 | High | Partly confirmed | The pane/descendant check existed but ignored process start identity, offline state and a prompt that appears between check and Enter | Added `ps -o etime` start identity with PID-reuse rejection, offline rejection, and a second check after paste before Enter; failures report an uncertain delivery, never retry | Recycled-start test, elapsed parser test, existing pty test | tmux cannot give atomicity; external changes remain possible | Fixed and verified (limits documented) |
| SEC-07 | High | Confirmed | `canonicalize` then `File::open` left a symlink race; special files were not rejected | `safe_file::open` walks one component per `openat` with `O_NOFOLLOW`, `O_DIRECTORY`, `O_NONBLOCK`, and requires a regular descriptor | safe-file tests (traversal, symlink, FIFO) | Hard links and mounts inside a root remain reachable | Fixed and verified |
| SEC-08 | High | Confirmed | A transcript-derived path with `tasks/<id>.output` was treated as authorization | Task output must canonicalize under the session workspace, runtime profile, or rc-troll stores; local reads use the safe open; remote reads check the real path in the remote shell | `task_output_is_limited_to_trusted_runtime_folders` | Remote shell check is string based; no remote integration run here | Fixed and verified locally |
| SEC-09 | Medium | Confirmed | Defaults included `CARGO_MANIFEST_DIR` and `/tmp` | Removed both; roots are the session workspace, the image store, and explicit `extra_roots`; `/` is rejected | `preview_roots_are_the_session_and_private_store...` | A session started in the home directory grants that directory | Fixed and verified |
| SEC-10 | Medium | Confirmed in parts | Unbounded parser state, SSE clients, pipe tasks and subprocess output | Added parser bounds, 32 SSE streams, 64 pipe connections, 32/128 streams, a 5 second greeting deadline, a 16 MiB subprocess cap, a 120 second non-SSE request deadline, and attachment cleanup | Parser bounds tests; constants reviewed | No measured stress test | Fixed and verified (limits documented) |
| SEC-11 | High | Confirmed | WebView navigation allowed any `127.0.0.1` port; debugging and backup were not disabled | Exact scheme/host/port navigation, bridge only on that origin, external HTTP(S) opened outside, WebView debugging off, backup and device transfer excluded | Dart analysis and tests | Not exercised on a device | Fixed, awaiting Android device verification |
| SEC-12 | Medium | Partly confirmed | Pastes, keys and images were validated; a plain agent message was not | Plain messages reject control characters except newline, carriage return and tab; the existing paste/key/image rules stay | Existing paste/key tests plus the message rule | Intentional terminal keys remain available through the terminal UI | Fixed and verified |
| SEC-13 | Medium | Confirmed | No security trail existed | Added `logs/audit.log` (0600, 8 MiB rotation) recording auth, request policy, admin, enrollment, revocation and delivery outcomes without payloads | Audit privacy/content test | No external log shipping | Fixed and verified |
| SEC-14 | Medium | Confirmed in parts | Tokens, device state and the state directory were not uniformly private; the owner token was briefly in `open` argv | State dir 0700; owner, trust, allow and audit files 0600 and atomic; the pairing code is memory only; one-time launch code replaces the long-lived token in the panel URL | Owner-token permission/stability, audit permission, enrollment persistence tests | Same-UID processes remain inside the trust boundary | Fixed and verified |
| CR-01 | High | Confirmed | `find` searched unmerged rows; transcript tailers keyed by id alone; reads had no host scope | `find` uses the displayed console rows; tailers key on `(host, id)`; reads carry the shown host and fail closed on mismatch | Existing merge test; offline `find` test | The wire id is still the runtime id, not a host-prefixed id | Fixed and verified |
| CR-02 | Medium | Confirmed | Offline rows could be used as live targets | `live()` rejects offline rows for terminal, file, task and existence operations; cached transcripts still read | Offline `find` test; existing offline transcript test | None for the current flows | Fixed and verified |
| CR-03 | Medium | Confirmed | The pipe always forwarded to `127.0.0.1` | The server passes the actually bound address; a rebind restarts the pipe on the new address | Code review; reload test uses loopback | No live IPv6 run in this environment | Fixed, IPv6 not live-tested |
| CR-04 | Medium | Confirmed | Offsets, pending tools, tasks, queued text and partial records could grow | Added caps for all of them plus 1 MiB message text, 4 images and 16 MiB images per turn | Oversized text/partial record test | No long-duration memory profile recorded | Fixed and verified (bounds) |
| CR-05 | Medium | Confirmed | Delivery had no request identifier; ambiguous failures were already reported | No automatic retry; the new second check reports `unconfirmed`; the pty and browser probes prove exact bytes | Browser probes; pty test | No bounded request-id registry | Partially fixed, accepted |
| CR-06 | High | Confirmed | A stale ARM64 `librc_troll_pipe.so` was committed and the normal checks did not rebuild it | Removed the binary; ignored the build directory; CI builds the library from the same revision and checks the new `rct_pipe_token` symbol | CI workflow review; local build script | No APK run on a device here | Fixed |
| CR-07 | High | Confirmed | The v0.1.7 release was created outside the workflow and contains only the macOS DMG and sums; the workflow preflight failed for missing Apple signing secrets | The workflow already requires all signing inputs and all four artifacts before publishing; no release was created or replaced | `gh run view` and `gh release view` | External signing credentials are required; the published v0.1.7 artifacts cannot be corrected here | Blocked by external configuration |
| CR-08 | Low | Confirmed | Every SSE client ran its own 500 ms timer | One shared watch ticker wakes all streams; discovery and transcript caches remain shared; 32-stream cap | Browser probes (desktop/mobile, reconnect) | Each client still computes its own snapshot | Partially fixed |
| CR-09 | Medium | Confirmed | The phone accepted any HTTP 200 from the reused port | Probe requires `service: rc-troll` and `protocol: 1` and bounds the body | `probe_test.dart`, including an unrelated 200 | No post-restart instance identity | Fixed and verified |
| CR-10 | Medium | Confirmed | Queued messages used their text as an identity | Per-text FIFO of occurrences; identical repeats resolve in order | `identical_queued_messages_are_counted_separately` | Runtime ids are used only where the runtime provides them | Fixed and verified |
| CR-11 | Low | Confirmed | Large modules remain large | No refactor was attempted | Not applicable | The modules are unchanged | Not done |

## Newly found issues

| ID | Finding | Resolution |
| --- | --- | --- |
| N-01 | The stale Android native library could corrupt the new FFI call | Same fix as CR-06 |
| N-02 | The long-lived owner token was in the `open` command line | One-time, 60 second, single-use launch code |
| N-03 | The WebView allowed every localhost port | Exact origin only |
| N-04 | An existing state directory could remain group-readable | Tightened to 0700 on start |
| N-05 | The new JSON policy initially rejected multipart uploads | Multipart is allowed only for the attachment route, which keeps its custom header |
| N-06 | The SSE ticker task lived after its listener was dropped | The ticker stops when its receiver closes |
| N-07 | The task output and preview root findings were confirmed, not false positives | SEC-08 and SEC-09 |

## Verification evidence

Commands run in the final tree:

```sh
cargo fmt --all -- --check
cargo clippy --offline --workspace --all-targets -- -D warnings
cargo test --offline --locked --workspace --exclude rc-troll-tmux
cargo test --offline -p rc-troll-server          # 70 passed
cargo test --offline -p rc-troll-pipe           # 15 passed (library and binary)
cargo deny --offline check                      # advisories, bans, licenses, sources
cd apps/phone && flutter analyze --no-pub        # no issues
cd apps/phone && flutter test --no-pub           # 10 passed
python3 tests/terminal-keyboard-probe.py target/debug/rc-troll
python3 tests/terminal-keyboard-probe.py --images target/debug/rc-troll
bash scripts/test.sh
```

The browser probes reported:

- `Desktop and mobile passed offline, cached, local, reconnect, and empty-host checks`
- `Desktop passed exact terminal bytes and reconnect.`
- `Mobile touch emulation passed exact terminal bytes and reconnect.`
- Image transfer verified 1280x720 output at about 253 KiB, exact ordered pastes and one final Enter.

The final `bash scripts/test.sh` run passed end to end (`EXIT:0`), including
the release build, the signed application bundle, the standalone signature
check, and the native hook from the signed app.

One run of `scripts/test.sh` failed in
`crates/config/tests/watcher.rs::follows_first_creation_atomic_replacement_deletion_and_recreation`
with a 5 second timeout under load. The test passed alone and in the next full
workspace run. The failure is in a file-watcher test that this change does not
modify; treat it as a pre-existing flake and re-run it if it recurs.

Not executed:

- Per-device revocation after a live device connection, WebView navigation to
  an external origin, and a long Android suspension test.
- The per-computer token binding and the no-code re-mint on a phone. No Android
  device was attached for this change. The Dart unit tests cover the binding
  rule, and the Rust tests cover the server path.
- Release signing, notarization and APK verification: the repository
  environment does not hold the Apple or Android signing credentials.
- Linux runtime tests for the new file walk and pipe caps.
- A long-duration memory profile with production-sized transcripts.

## Migration and operational impact

- The phone and server must both update. The pipe protocol and ALPN changed; an
  old phone cannot reach the new listener.
- An existing `[connect] allow` list still works and receives a device token on
  the first connection. An empty list now denies every peer.
- A phone enrolled before this change keeps its saved pairing. Its earlier
  token was not bound to a computer, so the app drops it. The first connection
  then asks the server for a new token with no code. A saved pairing whose code
  never enrolled needs a new scan, because the old code is gone.
- Device tokens are bound to the ticket of the computer that issued them. A
  token for one computer is never sent to another.
- The state directory is tightened to 0700. Delete `owner.token` to rotate the
  owner token.
- The panel no longer opens without a credential. Use the app, or
  `rc-troll serve --open`, which mints a one-time launch code.
- File previews no longer include `/tmp` or the source checkout by default.
  Add `[safety] extra_roots` entries if a workflow relies on them.
- Task output outside the workspace or runtime profile is no longer readable.
- A session started in the home directory still grants previews of that
  directory. Prefer a narrower session workspace or explicit roots.

## v0.2.1 follow-up

The follow-up after 0.2.1 changed these trust rules. Details are in
[security.md](security.md).

- A session is identified by host, runtime, and session id. A row that is
  ambiguous on one host is never a terminal target.
- A device session stores its token digest. Each request and each event stream
  frame checks the ledger, so a revoked or replaced token ends every older
  session. Logins concurrent with a revocation are tested in
  `concurrent_logins_and_a_revocation_leave_no_live_session`.
- The pipe admits a peer only if the allowlist still names it at the moment of
  admission (`a_late_answer_does_not_admit_a_revoked_peer`).
- A failed reload rolls back keys it added and keeps the pairing code. An empty
  settings file changes nothing.
- A terminal target must match the process start time the scan recorded, and
  the screen route checks it before capture.
- Each send reports sent, not sent, or uncertain, and a repeated request id
  never pastes twice.
- `/` is never a preview root. Remote task output is read through one open file
  on the remote host, with no shell fallback.
- The Android console renews its session with the saved device token. Pairing
  with another computer is a candidate until that computer accepts it.

The phone scenarios ran on an isolated Android 15 emulator, not on a physical
device. SEC-02, SEC-03 and SEC-11 still await a run on a physical device.
