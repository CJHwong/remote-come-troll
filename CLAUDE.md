# Remote Come Troll (rc-troll), notes for an agent working in this repo

`README.md` is for a person who wants to use the panel. This file is for an agent
changing the code. Keep that split.

## Commands

| Command | What it does |
|---|---|
| `bash build.sh` | Build and sign the native macOS app. |
| `macos/Try.command --check` | Exercise the native panel and its controls against an isolated tmux server. |
| `macos/Try.command --snapshot` | Print the session snapshot from the current event store. |
| `bash scripts/test.sh` | The unit tests, then the app build. Run it before you claim anything. |
| `cargo test --locked -p rc-troll-tmux -- --test-threads=2` | Native terminal checks, including recovery and real pseudo terminal input. Requires tmux. |
| `cargo clippy --locked -p rc-troll-tmux --all-targets -- -D warnings` | Native terminal lint checks. |
| `cargo build --release --locked -p rc-troll-tmux` | Build the terminal executable. |
| `target/release/rc-troll-tmux install` | Preview terminal deployment without writes. |
| `target/release/rc-troll-tmux install --shared --apply --reload --restart` | Deploy one shared renderer per server and replace sidebar processes. |
| `target/release/rc-troll-tmux install --remote <host> --shared --apply` | The same install over ssh on a host with no checkout. Same flags, except `--home` and `--socket`. |
| `python3 -m unittest discover -s tests -p 'test_stream_events.py'` | Tests the stream helper with isolated event files. |
| `python3 tests/codex-title-probe.py` | Checks name capture and renames through real Codex hooks in an isolated profile. |
| `python3 tests/shared-render-probe.py --binary target/release/rc-troll-tmux` | Compare renderer memory in isolated tmux servers. |
| `python3 tests/shared-performance-probe.py --binary target/release/rc-troll-tmux --baseline <saved-binary>` | Compare shared renderer processor use and tmux launches in isolated servers. |
| `python3 scripts/migrate-storage.py` | Checks existing storage and profiles without changes. Requires Python 3.11 or later. |
| `rc-troll setup` | Check local components and agent registrations. |
| `rc-troll setup --component claude --apply` | Install the bundled marketplace plugin. Repeat for `codex` and review its hooks in the client. Avoid legacy settings-hook installs. |
| `rc-troll setup --remote HOST` | Inspect the remote installation over SSH. |
| `python3 tests/live-probe.py` | A real `claude` and a real `codex` against throwaway config trees. Points `HOME` at a temp tree. |
| `python3 tests/close-probe.py [claude\|codex]` | What a closed session reports, under a real pty. |
| `python3 scripts/demo-events.py /tmp/demo` | A synthetic events tree covering every state, plus a second machine. |

## Rules that are not style

1. **The hook must exit 0 and never hang.** Exit code 2 from a hook means "block
   the tool call", so a hook that fails takes the whole agent down with it, and the
   registered timeout is 3 seconds.
2. **No apostrophe in a comment in `hooks/*.sh`.** The hook's jq program is one
   single-quoted string, so one apostrophe in a comment ends it early and makes the
   file unparseable. `scripts/test.sh` checks for this before it builds.
3. **One writer per file in the events directory, and never truncate.** Each host
   writes its own history. The stream helper serves only that host's files.
   The file name carries the host. Remote caches belong to the receiver.
4. **The app and the hook must agree on the host name byte for byte.** The app calls
   `gethostname(2)`; the hook prints `uname -n`. Every locality rule is a string
   compare between them, so a difference silently turns this machine into a remote
   one. A test runs `uname -n` and compares.
5. **Everything the panel hands to tmux must survive a shell.** A route runs the
   command through ssh, and ssh hands the other end to a shell. A space splits an
   argument and a leading `#` starts a comment; both were measured, and a test now
   refuses any argument a shell would break.
6. **A route's program must be startable.** Resolve bare executable names using the process search path.
7. **Keep rc-troll storage outside synced folders.** The default is
   `~/.local/state/rc-troll`. It holds local events, deployed scripts, and remote
   caches. The private `state.json` checkpoint owns row acknowledgements and log cursors. The store imports legacy receipts from `~/.config/rc-troll/memory.json`.
8. **Verify every profile.** Setup scans default and named profiles, deduplicates shared settings and plugin directories during writes, and checks hook trust through Codex. Keep existing hook sources until their replacements are verified.

## Linting

The commit gate is `.pre-commit-config.yaml`, installed once with `prek install`, which
writes `.git/hooks/pre-commit`, `.git/hooks/pre-push` and `.git/hooks/commit-msg`. Run the whole gate by hand
with `prek run --all-files`, and never bypass it.

| Hook | What it covers |
|---|---|
| `ruff check`, `ruff format` | The Python files. |
| `shellcheck -x` | The shell scripts, following sources. |
| `hook scripts parse, with no apostrophe in a comment` | The two scripts in `hooks/`, through `scripts/guard-hooks.sh`. |
| `commitlint` | The commit message, at the commit-msg stage, judged by `@commitlint/config-conventional` through `.commitlintrc.yaml`. The convention is `type(scope): subject` in lower case, with a `[why]` and a `[how]` body. |
| The hygiene hooks | Trailing whitespace, end of file, mixed line endings, JSON validity, merge conflicts, large files, private keys. |
| The pre-push stage | `scripts/test.sh`, so a push carries passing tests and a building app. |

`scripts/test.sh` also runs the stream and migration tests. Python 3.11 or later is required for migration tests.
It runs the native terminal and macOS panel tests. The terminal integration tests require tmux.
Use isolated event folders and separate writer processes for a stream probe before migrating live storage.

## Layout

| Path | What it is |
|---|---|
| `macos/src/` | The macOS app, session model, event reader, native controls, and navigation. |
| `tmux/` | The optional terminal interface, its installer, configuration template, and tests. It reads the shared events without adding hooks. |
| `plugins/remote-come-troll/`, `src/setup.rs`, `crates/hooks/` | Shared plugin, native installer and recorder. |
| `hooks/` | Older shell commands for migration, legacy sessions and regression tests. |
| `install.py` | Legacy settings migration and tests. New deployments use `rc-troll setup`. |
| `scripts/` | The test gate and the demo event generator. |
| `tests/` | The unit tests, and two probes that drive real agents. |
| `docs/` | The guides, the reference and the reasons, for a person using the panel. `README.md` is the short version and points at them. |

## Naming

Every crate, binary, script, environment variable, and default path uses the
`rc-troll` name. Old `agent-stat` names remain only in migration code and in
tests that prove cleanup. Do not add an old-name alias outside a migration.

## Deploying a change

Build the app after changes to `plugins/remote-come-troll` or the native recorder. Relaunch it and use Settings → Integrations to deploy changes.
Run the installer on each machine, or `--remote <host>` for a machine with no checkout.
It deploys scripts under
`~/.local/state/rc-troll/bin`, including `stream-events.py`.
The terminal installer is separate. It deploys under `~/.agents/tmux/`.
Its `--remote <host>` sends this binary over ssh and runs the install there in the login shell,
because a Homebrew tmux is not on the plain ssh path.
Keep `--shared` in terminal installation and upgrade commands to retain one renderer per server.
Omitting the flag selects separate renderers.
The shared service and input bindings live in `tmux/src/shared.rs` and `tmux/src/shared_input.rs`.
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
