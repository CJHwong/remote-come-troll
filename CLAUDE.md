# Remote Come Troll (rc-troll), notes for an agent working in this repo

`README.md` is for a person who wants to use the panel. This file is for an agent
changing the code. Keep that split.

## Commands

| Command | What it does |
|---|---|
| `bash build.sh` | Build and sign the native macOS app. |
| `crates/macos/Try.command --check` | Exercise the native panel and its controls against an isolated tmux server. |
| `crates/macos/Try.command --snapshot` | Print the session snapshot from the current event store. |
| `bash scripts/test.sh` | The unit tests, then the app build. Run it before you claim anything. |
| `bash scripts/ship.sh X.Y.Z` | Release one version: bump, pull request, checks, merge, tag, DMG and Homebrew tap. It asks before the tag. Run it only when the owner asks for a release. |
| `cargo test --release --locked -p rc-troll-tmux --test native -- --test-threads=1` | Native terminal checks, including recovery and real pseudo terminal input. Requires tmux. |
| `cargo clippy --locked -p rc-troll-tmux --all-targets -- -D warnings` | Native terminal lint checks. |
| `cargo build --release --locked -p rc-troll-tmux` | Build the terminal executable. |
| `target/release/rc-troll-tmux install` | Preview terminal deployment without writes. |
| `target/release/rc-troll-tmux install --shared --apply --reload --restart` | Deploy one shared renderer per server and replace sidebar processes. |
| `target/release/rc-troll-tmux install --remote <host> --shared --apply` | The same install over ssh on a host with no checkout. Same flags, except `--home` and `--socket`. |
| `python3 -m unittest discover -s tests -p 'test_stream_events.py'` | Run after `cargo build --bin rc-troll` to check the native stream with isolated event files. |
| `python3 tests/terminal-keyboard-probe.py --images target/debug/rc-troll` | Playwright desktop and mobile checks for image and text cards, including exact ordered pastes into isolated tmux. |
| `python3 tests/codex-title-probe.py` | Checks name capture and renames through real Codex hooks in an isolated profile. |
| `python3 tests/shared-render-probe.py --binary target/release/rc-troll-tmux` | Compare renderer memory in isolated tmux servers. |
| `python3 tests/shared-performance-probe.py --binary target/release/rc-troll-tmux --baseline <saved-binary>` | Compare shared renderer processor use and tmux launches in isolated servers. |
| `python3 scripts/migrate-storage.py` | Checks existing storage and profiles without changes. Requires Python 3.11 or later. |
| `rc-troll setup` | Check local components and agent registrations. |
| `rc-troll setup --component claude --apply` | Install the bundled marketplace plugin. Repeat for `codex` and review its hooks in the client. Avoid legacy settings-hook installs. |
| `rc-troll setup --remote HOST` | Inspect the remote installation over SSH. |
| `rc-troll usage [--json] [ollama\|codex\|claude]` | Read plan usage on this machine through each tool's own interface: Ollama `/api/balance`, `codex app-server`, and `claude --safe-mode -p /usage`. Claude takes about 10 seconds. |
| `python3 tests/live-probe.py` | Launch both clients in a disposable home. Review the Codex hooks in the interactive prompt. |
| `python3 tests/new-session-probe.py target/debug/rc-troll` | The new session API for the owner and enrolled phones, folder listing, trust prompts, explicit trust and cleanup, with real tmux and fake agents. |
| `python3 tests/connect-panel-probe.py target/debug/rc-troll target/debug/rc-troll-pipe` | Connect panel in Playwright, and the pairing code rules over HTTP, on an isolated server and pipe. |
| `python3 tests/phone-auth-probe.py target/debug/rc-troll` | The phone view renews its session after a server restart without a reload, and a removed device gets `auth-failed`, on a real isolated server. |
| `python3 tests/status-clear-probe.py target/debug/rc-troll target/debug/rc-troll-tmux` | Clears unread sessions in the web console with a dot press, a row click and a keyboard, and checks that the sidebar shows the same clears and background tasks, on an isolated server and tmux. |
| `python3 tests/task-running-probe.py target/debug/rc-troll` | The ring of a running background task, its line in the chat, and the open task with its command and live output, on an isolated server and tmux. |
| `python3 tests/search-probe.py target/debug/rc-troll` | Search in a conversation at desktop and phone width: the results, the jump to a message far before the loaded ones, the gap after it, a compaction summary, messages that wait, live messages, and the failed and offline states, on an isolated server and tmux. |
| `python3 tests/compaction-probe.py target/debug/rc-troll` | The divider of a compacted conversation, on load and while messages arrive, on an isolated server and tmux. |
| `python3 tests/usage-panel-probe.py target/debug/rc-troll` | The plan usage strip and its inline detail, on an isolated server with fake `claude` and `codex`. Never starts a real agent. |
| `scripts/widget-build.sh --check` | Type-check the Swift widget and draw every widget size from `crates/macos/widget/preview/sample.json`. The gate runs it. |
| `python3 tests/enrollment-live-probe.py target/debug/rc-troll target/debug/rc-troll-pipe` | Enroll a phone through the real server and pipe over iroh, then revoke it while its console is open. Needs n0 relay access. |
| `python3 tests/close-probe.py [claude\|codex]` | What a closed session reports, under a real pty. |
| `python3 scripts/demo-events.py /tmp/demo` | A synthetic events tree covering every state, plus a second machine. |

## Continuous integration

[Project checks](.github/workflows/project-checks.yml) runs on pull requests, pushes to `main` and manual dispatches. Keep the check names in sync with GitHub’s protection settings for `main`. A push that skips the pre-push hook gets no `native-local` status and cannot merge. The poster logs to `.git/local-check.log`.

The [Release](.github/workflows/release.yml) workflow is disabled in GitHub because the signing secrets are missing. `scripts/ship.sh` publishes releases to the Homebrew tap from the maintainer's Mac. Follow `docs/releasing.md`, and do not push a tag expecting CI to publish.

| Check | Coverage |
|---|---|
| `quality` | Actionlint, ShellCheck, Ruff, Rust formatting and dependency policy |
| `native-local` | The pre-push gate, `scripts/test.sh`, passed on a Mac for this exact commit. `scripts/local-check.sh` posts it after the push. This is the required macOS check |
| `native` | The same macOS checks on a hosted runner. Hosted macOS runners are often unavailable, so it is not a required check |
| `linux-x64` and `linux-arm64` | CLI build and Rust tests for the executable and server |
| `phone` | Locked Flutter dependencies, analysis, tests and an ARM64 Android debug APK |
| `enrollment` | A real phone enrollment, console stream and revocation over the Iroh pipe. It needs the n0 relay, so it is not a required check |

The x64 Linux job also runs the connect panel probe against the real pipe, and the browser probes with Chrome and `@playwright/cli@0.1.23`. Run `python3 tests/terminal-keyboard-probe.py target/debug/rc-troll` for offline, keyboard, reconnect and code block checks. Add `--images` for attachments. Both use an isolated tmux server.

## Rules that are not style

1. **The hook must exit 0 and never hang.** Exit code 2 from a hook means "block
   the tool call", so a hook that fails takes the whole agent down with it, and the
   registered timeout is 3 seconds.
2. **Ship one recorder.** The marketplace runs `rc-troll hook auto`. Keep the native stream, file previews and recorder usable on hosts without Python or a checkout.
3. **One writer per file in the events directory, and never truncate.** Each host
   writes its own history. The stream helper serves only that host's files.
   The file name carries the host. Remote caches belong to the receiver.
4. **Every part must agree on the host name byte for byte.** Every locality rule is a
   string compare, so a difference silently turns this machine into a remote one. Use
   `rc_troll_hooks::host`, and never call `gethostname(2)` or `uname -n` for a log or a
   row. The recorder and the server save the first name in
   `~/.local/state/rc-troll/host-names/<machine id>` with `host::fix`. All other code
   reads it with `host::read`. A remote machine answers `rc-troll host-name`, and
   `uname -n` is only the fallback for an older helper. The live name still counts for
   a tmux pane title, because tmux takes it from the system.
5. **Everything the panel hands to tmux must survive a shell.** A route runs the
   command through ssh, and ssh hands the other end to a shell. A space splits an
   argument and a leading `#` starts a comment; both were measured, and a test now
   refuses any argument a shell would break.
6. **A route's program must be startable.** Resolve bare executable names using the process search path.
7. **Keep rc-troll storage outside synced folders.** The default is
   `~/.local/state/rc-troll`. It holds local events, deployed scripts, and remote
   caches. The private `state.json` checkpoint owns row acknowledgements and log cursors. The store imports legacy receipts from `~/.config/rc-troll/memory.json`.
8. **Verify every profile.** Setup scans default and named profiles, deduplicates shared settings and plugin directories during writes, and checks hook trust through Codex. Keep existing hook sources until their replacements are verified.
9. **Loopback is not an identity.** The Iroh pipe forwards over loopback, so
   the owner browser, a phone and another local application all arrive from
   127.0.0.1. Every `/api/` route except `/api/health` and `POST /api/auth`
   requires a session cookie or bearer token. Never add a route that trusts a
   source address. Administrative routes, such as `/api/connect/*`, require the
   owner role; a device token gets 403. Session start and folder listing accept
   the owner and enrolled phones. The model is in `crates/server/src/auth.rs` and
   `docs/security.md`.
10. **An empty allowlist denies every peer.** A pairing code is random, single
    use, and expires. It lives only in the server's memory. The owner issues each
    code with `POST /api/connect/pair`. Starting, status polls, and QR loads never
    issue one. The pipe never admits
    a peer on its own: it asks the server for each enrollment and admits the peer
    only after the answer. The server writes `connect-allow.txt` as the
    authoritative list. Never fall back to accepting every peer when the list is
    empty or missing.
11. **Open previews through `safe_file::open`.** It walks one component per
    `openat` with `O_NOFOLLOW` and requires a regular file. Do not replace it
    with `canonicalize` followed by `File::open`. Task output paths come from
    untrusted transcripts and need the same containment.
12. **A session identity is (host, runtime, session id).** The same id can
    exist on two machines, or under two runtimes. Transcript tailers, revocations, and terminal
    targets are scoped by host. Reads carry the host the panel shows, and the
    server fails closed when the row is ambiguous or its host is offline.
13. **The server owns trust decisions.** Enrollment, revocation and pairing-code
    consumption happen in `crates/server` under one lock, and `trust.json` is
    written atomically. A revocation denies before it saves. Corrupt trust data stops
    startup and never becomes an empty list. Do not add a code path that writes
    `trust.json` or `connect-allow.txt` from the pipe.
14. **Keep the design page current.** When a change adds or changes a web console
    colour, type, component, state, icon or style, update `docs/design.html` in the
    same change. The page links the real `crates/server/web/assets/style.css`; it
    shows static markup copied from `page.html`, `app.js` and `troll.js`. GitHub
    Pages publishes it at `https://cjhwong.github.io/remote-come-troll/docs/design.html`.

## Linting

The commit gate is `.pre-commit-config.yaml`, installed once with `prek install`, which
writes `.git/hooks/pre-commit`, `.git/hooks/pre-push` and `.git/hooks/commit-msg`. Run the whole gate by hand
with `prek run --all-files`, and never bypass it.

| Hook | What it covers |
|---|---|
| `ruff check`, `ruff format` | The Python files. |
| `shellcheck -x` | The shell scripts, following sources. |
| `commitlint` | The commit message, at the commit-msg stage, judged by `@commitlint/config-conventional` through `.commitlintrc.yaml`. The convention is `type(scope): subject` in lower case, with a `[why]` and a `[how]` body. |
| The hygiene hooks | Trailing whitespace, end of file, mixed line endings, JSON validity, merge conflicts, large files, private keys. |
| The pre-push stage | `scripts/test.sh`, so a push carries passing tests and a building app. |

`scripts/test.sh` also runs the stream and migration tests. Python 3.11 or later is required for migration tests.
It runs the native terminal and macOS panel tests. The terminal integration tests require tmux.
Use isolated event folders and separate writer processes for a stream probe before migrating live storage.

## Layout

| Path | What it is |
|---|---|
| `crates/macos/src/` | The macOS app, session model, event reader, native controls, and navigation. |
| `crates/macos/widget/` | The Plan Usage widgets in Swift, bars and dashboard, because WidgetKit has no other interface. The app writes its data from `crates/macos/src/widget.rs`. Only a team-signed build includes it. |
| `crates/tmux/` | The optional terminal interface, its installer, configuration template, and tests. It reads the shared events without adding hooks. |
| `plugins/remote-come-troll/`, `src/setup.rs`, `crates/hooks/` | Shared plugin, native installer and recorder. |
| `scripts/` | The test gate and the demo event generator. |
| `crates/server/src/tmux_job.rs` | Starts the first local tmux server through `launchd`, so macOS does not charge the app for the energy of its agents. |
| `tests/` | The unit tests, and two probes that drive real agents. |
| `docs/` | The guides, the reference and the reasons, for a person using the panel. `docs/design.html` shows the web console tokens and components. `README.md` is the short version and points at them. |

## Naming

Every crate, binary, script, environment variable, and default path uses the
`rc-troll` name. Old `agent-stat` names remain only in migration code and in
tests that prove cleanup. Do not add an old-name alias outside a migration.

## Deploying a change

Build the app after changes to `plugins/remote-come-troll` or the native recorder. Relaunch it and use Settings → Integrations to deploy changes.
Run the installer on each machine, or `--remote <host>` for a machine with no checkout.
It deploys `~/.local/state/rc-troll/bin/rc-troll` for recording, streaming and file previews.
The terminal installer is separate. It deploys under `~/.agents/tmux/`.
Its `--remote <host>` sends this binary over ssh and runs the install there in the login shell,
because a Homebrew tmux is not on the plain ssh path.
Keep `--shared` in terminal installation and upgrade commands to retain one renderer per server.
Omitting the flag selects separate renderers.
The shared service and input bindings live in `crates/tmux/src/shared.rs` and `crates/tmux/src/shared_input.rs`.
Its recovery state stays under `~/.local/state/rc-troll-tmux/`.
Keep personal snapshots, logs, generated configuration, and backups out of the source tree.
Synced agent settings can reference the same absolute path on each machine.
They do not deploy the script at that path.

Remote routes have an optional `events` argument array, separate from `tmux`.
The app starts that command to receive events. It never derives the stream command
from the navigation command. Remote caches live under
`~/.local/state/rc-troll/remote/<host>/hosts`.

Before moving live files, validate the stream in isolated folders on both machines.
Retain old history. Keep a compatibility launcher for active sessions that retain
the old hook command. Update every profile and orchestrator end bridge caller.

The terminal migration retains empty compatibility hook endpoints only for recorded live callers.
The Rust monitor removes those guards after the callers exit.
Do not restore the retired Python terminal or a second renderer implementation.
