# Changelog

All notable changes to this project are recorded here. The format follows
[Keep a Changelog](https://keepachangelog.com/en/1.1.0/), and versions follow
[Semantic Versioning](https://semver.org/spec/v2.0.0.html).

## [Unreleased]

## [0.1.7] - 2026-12-13

### Fixed

- A touch screen uses the tools menu for the task and file counts at every width, including an unfolded phone wider than 600 px. The numbered icons no longer appear on touch.

## [0.1.6] - 2026-12-13

### Added

- The Tasks and Files tools show a count badge. On a phone, the tools menu shows the same counts.

### Fixed

- The Files badge counts only files that exist, the same set the panel lists.
- An async subagent stays running in the Tasks list until its completion notification arrives.
- Native latency checks keep the fastest of three attempts, so a loaded runner does not fail a correct build.

## [0.1.5] - 2026-12-13

### Fixed

- Background shell tasks clear from running when their completion notification arrives in a queued message.
- A server restart waits briefly for the checkpoint lock instead of starting read-only.

## [0.1.4] - 2026-12-13

### Fixed

- `!` shell commands render as a user shell block with the command and its output, not an agent tool group.
- Image messages update in place in the web console without a page refresh.

## [0.1.3] - 2026-12-13

### Added

- Local `!` shell commands and Codex shell calls render as a shell tool with the command and its output.

## [0.1.2] - 2026-12-13

### Fixed

- Local shell commands and their output no longer show Claude's `<bash-input>`, `<bash-stdout>` and `<bash-stderr>` transport tags in the web console.

## [0.1.1] - 2026-12-13

### Fixed

- Queued mid-turn messages no longer show Claude's internal `<pasted_content>` wrapper in the web console.
- Images attached to a queued mid-turn message now appear in the web console.

### Added

- The web console terminal has wrap, text size, copy and jump-to-latest controls.

### Changed

- The terminal key row wraps on phones, and hidden prompt keys no longer take space. Wrap defaults on for narrow and touch screens.

## [0.1.0] - 2026-12-13

### Fixed

- Codex migration keeps the original, trusted plugin files available to running clients and archives them after those processes exit.
- Interactive shell logins and custom tmux commands support the native image paste relay.

- Codex questions stay visible in the menu, tmux sidebar, web console and phone while other tools run.

### Added

- Integration details show per-session hook health. Update Machine compares build fingerprints, and Diagnostics can restore verified missing components.
- The release workflow builds Linux archives and publishes signed macOS and Android packages on matching version tags.
- A Homebrew cask in `CJHwong/homebrew-tap` installs the macOS app.

- Paste compact images into remote agent drafts over SSH or Mosh. The web and Android composers accept image attachments and show the prepared upload size.
- Review, edit or remove long pastes as text cards in the web and phone composer. Send replays text and image cards in order.
- A shared Claude Code and Codex marketplace, a separately signed deployable copy of the recorder, and checkout-free SSH setup.
- Native macOS Settings, per-machine integration checks, guided setup and a read-only view of cached sessions while a machine reconnects.
- A [cutover checklist](docs/cutover.md) and a retained-event check for existing split stores.

- Dumbpipe remote access with a v3 ticket QR, a bundled `rc-troll-pipe`, and an
  in-process Android transport.
- Console-first phone navigation: onboarding and error are full screens, and a
  saved ticket opens the console.
- A sidebar footer connection control that opens the native scan, copy, and
  disconnect sheet.
- Persistent daily logs, request panic capture, `rc-troll doctor`, and an Open
  logs folder action in Settings.
- CI checks for formatting, clippy, cargo-deny, native tests, and the phone app.

### Changed

- Web and phone show only sessions matched to a tmux pane. The Mac menu continues to include standalone terminal tabs.

- Consolidated Rust packages under `crates/`. The recorder, SSH event stream and remote file previews use the same executable.
- Removed the direct settings installer and duplicate shell hooks. Use Settings → Integrations or `rc-troll setup`.
- Renamed the crates, the `rc-troll-tmux` binary, the
  environment variables, and the default state, config, and tmux paths from
  `agent-stat` to `rc-troll`. Inspect the existing storage layout before applying any migration.
- Codex migrations keep the previous plugin until all replacement hooks are trusted.
- Android release builds require a release signing configuration.
- Centralized workspace metadata, lints, and the Rust 1.93 toolchain.
- Replaced the unmaintained `chrono` crate with `std` and `time`.
- Added a dedicated `phone` Cargo profile for the Android shared library.

### Removed

- The tailcat transport, its enrollment flow, and the Android `libtailcat.so`.
