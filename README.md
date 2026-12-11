<p align="center">
  <img src="docs/assets/agent-stat-icon.webp" width="96" height="96" alt="agent-stat icon: three terminal rows with status dots">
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
    <td valign="top" width="62%"><a href="docs/assets/tmux-sidebar.png"><img src="docs/assets/tmux-sidebar.png" width="640" alt="tmux sidebar beside actual agent-stat test output"></a></td>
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

The hooks write events and agent-stat reads them. It does not modify or wrap Claude Code or Codex.

## Build and run the macOS app

Use macOS 14 or later with Rust, Cargo, and the Xcode Command Line Tools.
Build and open the signed app from the repository root.

```sh
./build.sh
open ".build/Remote Come Troll.app"
```

Right-click the menu icon to start the server. Open the web interface on port 8787. Quit the app to stop a server it started. Use `rc-troll serve` for an independently managed server. Use **Connect** in the web interface to enable phone access.

In the web console, open **Terminal** and click the output to type into the displayed pane. On a phone, tap **Keyboard** to type with the native keyboard. The toolbar provides Esc, Tab, arrows, Enter, and a one-shot Ctrl modifier. Paste inserts clipboard text without adding Enter. After a connection error, check the pane before typing again.

### Configuration

The menu and server read `~/.config/remote-come-troll/config.toml`. Right-click the menu icon and select **Open config file** to edit it in the default text editor. Saving the file updates the running menu and server. Invalid settings keep the previous configuration active. Port changes take effect only after the new listener opens. Changing the sharing configuration can reconnect phone clients.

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

### Native hooks

Existing hooks continue to supply session events. To switch to native hooks, install the app in its permanent location first. Use the executable inside that bundle to preview the registration.

```sh
"/Applications/Remote Come Troll.app/Contents/MacOS/rc-troll" install-hooks
```

Repeat with `--apply` to register the hook commands. The installer needs Python 3.11 or later. Each hook invocation executes native code. Events stay in `~/.local/state/agent-stat`. Orchestrators can report a completed run with `rc-troll run-end SESSION_ID`.

## Terminal interface

The optional [tmux component](tmux/README.md) uses the same saved events.
It provides a persistent sidebar, colored status indicators, search, and conversation recovery.
It works without the macOS panel running and adds no duplicate status hooks.

The terminal component is a Rust binary with no Python runtime dependency.
Use `--shared` when installing or upgrading it to share one renderer across each tmux server.
Follow [your first sidebar session](tmux/docs/tutorial.md) to build, install, and try it.
Shared hooks are optional when you do not need agent status dots.

See the [server guide](server/README.md) for server options and dependencies. The [phone app](apps/phone/README.md) uses the existing Tailcat protocol.

## Documentation

| Document | What is in it |
|---|---|
| [tmux/README.md](tmux/README.md) | Start here for the terminal tutorial, how-to guides, reference, and explanation. |
| [docs/guides.md](docs/guides.md) | Build or update the app, navigate sessions, configure login, and receive events from another machine. |
| [docs/reference.md](docs/reference.md) | What each colour means, what a row says, the shape of the events file, where the files live, the messages a click can print, and the timing constants. |
| [docs/how-it-works.md](docs/how-it-works.md) | Why one writer per file, why the hook cannot block an agent, why a remote click needs a route, and why the fold is deterministic. |

Tests and development aids are in [CLAUDE.md](CLAUDE.md).

## License

MIT. See [LICENSE](LICENSE).
