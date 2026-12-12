<p align="center">
  <img src="apps/phone/assets/logo.png" width="96" height="96" alt="Remote Come Troll">
</p>

<h1 align="center">Remote Come Troll</h1>

<p align="center"><strong>Know which agent needs you.</strong></p>

<p align="center">Claude Code and Codex status, in your menu bar and your terminal.</p>

Remote Come Troll shows which sessions are working, waiting for you, or finished.
Use the macOS menu bar panel across machines, or keep the optional tmux sidebar beside your work.

The `rc-troll` executable includes the macOS app, web server, tmux sidebar, and native hook recorder. The phone app connects to the web server. Session state and configuration live in shared Rust crates.

<table>
  <tr>
    <th align="left">macOS menu bar</th>
    <th align="left">tmux sidebar</th>
  </tr>
  <tr>
    <td valign="top" width="38%"><a href="docs/assets/macos-panel.png"><img src="docs/assets/macos-panel.png" width="380" alt="macOS panel with Claude Code and Codex sessions grouped under laptop and office"></a></td>
    <td valign="top" width="62%"><a href="docs/assets/tmux-sidebar.png"><img src="docs/assets/tmux-sidebar.png" width="640" alt="tmux sidebar beside actual rc-troll test output"></a></td>
  </tr>
  <tr>
    <td>See session status across machines. Click a session to return to its work.</td>
    <td>Switch panes, search sessions, and recover conversations without leaving tmux.</td>
  </tr>
</table>

<sub>Captures use demo session names and events. The panel uses an opaque background; the terminal image renders a tmux capture. Click either image to enlarge it.</sub>

## What you get

- **See what needs attention.** Status indicators distinguish work, permission requests, and finished turns.
- **Return to the right session.** Navigate from the panel or the terminal sidebar.
- **Use either interface.** The tmux sidebar works without the macOS app. Both read the same hook events.
- **Share the renderer.** With `--shared`, enabled tmux windows use one renderer per server.

The hooks write events and rc-troll reads them. It does not modify or wrap Claude Code or Codex.

## Build and run the macOS app

Use macOS 14 or later with Rust, Cargo, and the Xcode Command Line Tools.
Build and open the signed app from the repository root.

```sh
./build.sh
open ".build/Remote Come Troll.app"
```

For existing installations, read the [cutover checklist](docs/cutover.md) before switching plugins or moving storage.

The menu app tracks sessions even with the web server off. Right-click the icon and choose **Start Server** to open the web interface on port 8787. The menu, web console and phone share one session store. The menu can also open standalone terminal tabs. Web and phone show only agents matched to a tmux pane. **Stop Server** leaves the menu running. The app remembers this choice per configuration. Choose **Connect Phone…** to control sharing, scan the pairing code or review devices.

For a standalone server, run `rc-troll serve`. Only one process can write the session checkpoint for a given state directory. The app keeps seven calendar days of raw events. See [checkpoint and recovery](docs/how-it-works.md#checkpoint-and-recovery) for details.

In the web console, open **Terminal** and click the output to type into the displayed pane. On a phone, tap **Keyboard** to type with the native keyboard. The toolbar provides Esc, Tab, arrows, Enter, and a one-shot Ctrl modifier. Paste inserts clipboard text without adding Enter. After a connection error, check the pane before typing again.

In the message composer, [long pastes](docs/guides.md#paste-text) become cards you can review, edit or remove. Paste, drop, or select a [screenshot](docs/guides.md#paste-images) with **+**. Images shrink automatically on the sending device.

For an interactive remote tmux session, run `rc-troll attach office` or `rc-troll attach office --via mosh` and press **Ctrl+V** in Claude Code or Codex.

### Configuration

The menu and server read `~/.config/remote-come-troll/config.toml`. Right-click the menu icon and select **Settings…**. The five sections cover launch and badge preferences, SSH machines, integrations, web and phone access, and advanced options. **Advanced → Open TOML** opens the underlying file. Saving the file updates the running menu and server. Invalid settings keep the previous configuration active. Port changes take effect only after the new listener opens. Changing the sharing configuration can reconnect phone clients.

Local sessions work without a config file. To monitor a machine you already reach with `ssh office`, add its alias:

```toml
remotes = ["office"]
```

Add more aliases to the same list. Each host needs working SSH access. Install the event hooks and stream helper on hosts whose sessions you want in the menu bar.

To import an existing server configuration, preview the migration first. Supply the path to your previous `rc-troll.toml`.

```sh
./target/release/rc-troll migrate-config --server /path/to/rc-troll.toml
```

Review the summary. Repeat with `--apply` to write the configuration. The import retains device identity paths and navigation routes. To test separately, pass an alternate `--config PATH` to migration, menu, and server commands.

### Install the shared plugin

Open **Settings → General → Guided Setup** or select a machine under **Integrations**. Open **Details** for each agent you use. Installation places a private recorder and the bundled marketplace on that machine and registers the same plugin through both clients’ marketplace commands. Review the commands in Codex with `/hooks` in each profile. Start a fresh Claude Code session or run `/reload-plugins`.

The same operations are available from the executable inside the app. An inspection without `--apply` leaves the integrations unchanged.

```sh
rct="/Applications/Remote Come Troll.app/Contents/MacOS/rc-troll"
"$rct" setup
"$rct" setup --component claude --apply
"$rct" setup --component codex --apply
"$rct" setup --remote office
```

The marketplace is `rc-troll`, with one plugin named `remote-come-troll`. Both clients use [the same manifest](plugins/remote-come-troll/.claude-plugin/plugin.json) and [hook definitions](plugins/remote-come-troll/hooks/hooks.json). The recorder and events live under `~/.local/state/rc-troll`. Each machine needs its own deployment. See [installation and migration](docs/guides.md#install-or-migrate-agent-integrations) before replacing older hooks. Orchestrators can report completion with `rc-troll run-end SESSION_ID`.

## Terminal interface

The optional [tmux component](crates/tmux/README.md) uses the same saved events.
It provides a persistent sidebar, colored status indicators, search, and conversation recovery.
It works without the macOS panel running and adds no duplicate status hooks.

The terminal component is a Rust binary with no Python runtime dependency.
Use `--shared` when installing or upgrading it to share one renderer across each tmux server.
Follow [your first sidebar session](crates/tmux/docs/tutorial.md) to build, install, and try it.
Shared hooks are optional when you do not need agent status dots.

See the [server guide](crates/server/README.md) for server options and dependencies. The [phone app](apps/phone/README.md) connects with a dumbpipe ticket.

## Repository layout

Start with [src/main.rs](src/main.rs) for the CLI and [src/setup.rs](src/setup.rs) for deployment. Run `cargo build --locked` for the Rust executable or `bash build.sh` for the signed Mac app.

| Directory | Contents |
|---|---|
| [crates](crates) | Rust libraries for the Mac app, server, terminal, phone relay, hooks, configuration, sessions and logs. The server embeds its [browser assets](crates/server/web). |
| [plugins](plugins) | One marketplace plugin for Claude Code and Codex. |
| [apps/phone](apps/phone) | Flutter companion for Android. |
| [scripts](scripts) and [tests](tests) | Packaging, optional storage migration, tests and developer probes. |

The installed app and its SSH commands run without Python or jq. Python 3.11 is used for development checks and optional storage migration.

## Documentation

| Document | What is in it |
|---|---|
| [crates/tmux/README.md](crates/tmux/README.md) | Start here for the terminal tutorial, how-to guides, reference, and explanation. |
| [docs/guides.md](docs/guides.md) | Build or update the app, navigate sessions, configure login, and receive events from another machine. |
| [docs/reference.md](docs/reference.md) | What each colour means, what a row says, the shape of the events file, where the files live, the messages a click can print, and the timing constants. |
| [docs/how-it-works.md](docs/how-it-works.md) | Why one writer per file, why the hook cannot block an agent, why a remote click needs a route, and why the fold is deterministic. |

Tests and development aids are in [CLAUDE.md](CLAUDE.md).

## License

MIT. See [LICENSE](LICENSE).
