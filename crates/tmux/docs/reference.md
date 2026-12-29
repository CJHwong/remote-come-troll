# Reference

For procedures, see the [how-to guides](how-to.md). For a first session, use the [tutorial](tutorial.md).

## Requirements

| Component | Requirement |
|---|---|
| Checked host | macOS with tmux 3.7c or later; floating panes require that tmux version. |
| Build | Rust and Cargo. |
| Deployed sidebar | One Rust binary; no Python runtime or running macOS panel. |
| Optional status hooks | Shared marketplace plugin and native recorder from `rc-troll setup`. |

The macOS panel builds separately with Cargo through `bash build.sh`.

Use `install --shared --apply --reload --restart` to share one renderer across the server.
See the [shared renderer and memory measurements](shared-render-experiment.md) for controls, recovery, and measured memory use.

## Controls

Ctrl+b means the default tmux prefix: press it, release it, then press the next key.
If you use another prefix, substitute it for Ctrl+b.

| Control | Result |
|---|---|
| Click a sidebar row | Select its window or pane. |
| Click the chevron on a window header | Fold or unfold that window's pane rows. The header stays selected. |
| Click an unread status dot | Mark that row seen without switching panes. |
| Drag a sidebar row onto another row | Drag the window number to move that window to the dropped row. The rows in between shift one place toward the window's old row. Drag a window body to move its only pane into the target window. A pane row swaps panes inside its window, joins another window, or, over `+ New`, breaks into its own window with the focus. A join that takes a window's last content pane closes that window. A full window refuses the join. On tmux 3.8 or later, a join into one content row or column tiles the panes in a balanced grid. The bottom line names the pending move. Escape cancels. |
| Scroll over the sidebar | Select the adjacent entry. Shared mode repeats at most once every 100 milliseconds without requiring a pause. |
| New, Split, Rename | Create a window, choose a split direction, or name a pane. |
| F1 or right-click | Open Actions. Escape closes the menu. |
| Ctrl+b / or sidebar Search | Search titles, folders, and commands. |
| Ctrl+b f | Show the full title, folder, and command. |
| Ctrl+b r | Open the recovery preview. |
| `s` in recovery | Save all current windows as this session's newest snapshot. |
| `1` to `5`, Left, Right in recovery | Show another of the five saved snapshots. `1` is the newest. |
| `r` in recovery | Restore all eligible saved conversations and commands from the snapshot shown. |
| Ctrl+b Tab | Toggle the sidebar. |
| Ctrl+b z | Toggle full zoom for the content pane. |
| Ctrl+b ? | Show shortcuts. Escape or `q` closes the list. |
| Ctrl+b alone | Show the centered next-key sheet; it stays hidden during full zoom. |

### F1 menu keys

Separators group creation, layout, naming, information, and closing actions.
Items without a direct key remain selectable with the mouse or arrow keys.

| Key | Action |
|---|---|
| `c` | New window in the current content folder. |
| `%` | Split side by side. |
| `"` | Split above and below. |
| `a` | Toggle Auto zoom. |
| `z` | Toggle full zoom. |
| `p` | Rename pane. |
| `w` | Rename window. |
| No direct key | Reset pane name. |
| `/` | Search windows and panes. |
| `f` | View full command. |
| `s` | Explain status colors. |
| `r` | Recover saved work. |
| `d` | Detach. |
| `x` | Close pane, after confirmation. |
| No direct key | Close window, after confirmation. |

## Rows and layout

Rows stay in numeric window order. A manual label takes priority over the pane title or running command.
The second line shows the folder name. Windows with several content panes have a group heading and individual pane rows.
`▲ More above` and `▼ More below` mark entries outside the visible list.
When the last content pane exits, the sidebar closes that window and focuses a neighboring window's content pane.
It chooses the previous window, or the next window if no previous window exists.
Windows hold at most four content panes. A join into a full window is refused, and the Split menu names the limit.
Native tmux splits are not blocked.

| Setting | Default behavior |
|---|---|
| Sidebar width | 28 columns. |
| Narrow terminal | Below 100 columns, a three-column rail replaces the sidebar. |
| Rail arrow | Centered `▶`; clicking opens an overlay without narrowing content panes. |
| Overlay dismissal | Escape closes it. Widening the terminal restores the docked list. |
| Auto zoom | Enabled; about 85% of the available width or height, subject to native split limits. |
| Auto zoom setting | Saved per window and included in recovery snapshots. |
| Auto zoom dimming | On tmux 3.8 or later, inactive content panes use 50% dimming. The sidebar retains normal brightness. |
| Border label | `Auto zoom: on` or `Auto zoom: off`; compact labels are `Zoom:on` and `Zoom:off`. |
| Border toggle target | The top-right pane's border on tmux 3.7c and 3.8. |
| Disable auto zoom | Restore normal brightness and the base layout if the same panes remain. |

## Status colors

| Color | Meaning |
|---|---|
| Green | Working, including a finished parent with live subagents. |
| Yellow ? | Needs you. Select the marker or row to open the terminal. |
| Red | A finished response is unread. |
| Orange | Failed. |
| Blue | Ready, or a request or response you have viewed. |
| Purple | Interrupted. |
| Gray | Closed. |
| No dot | No recorded agent status. |
| ◌ instead of ● | The agent stopped, but its background task still runs. The row shows the number of tasks. |

An asterisk marks attention. Selecting the pane clears the asterisk, and so does a clear in the Mac panel or the web console. The yellow question mark stays until the prompt is resolved.
After one minute, the row also shows how long it has needed you, such as `14m`, `2h` or `3d`.
The time counts from the last stop or question. A later reminder does not restart it, and does not mark a row that you have viewed.
Viewing a permission request does not approve it.
A new event can request attention again, including one with the same timestamp.
Colors follow the macOS panel's meanings; terminal shades depend on the palette. A finished response does not prove task success.

## Recovery limits

Snapshots record layouts, folders, labels, auto zoom settings, conversation identifiers, profiles, and exact foreground arguments about every ten seconds.
Each session keeps its five newest distinct snapshots.
A save takes a new slot only when windows, folders, labels, conversations, profiles, launch options, or rerunnable commands changed.
Otherwise it updates the newest slot. Titles, agent states, window names, and layouts alone do not take a slot.
The recovery indicator reflects the newest snapshot only.
The sidebar shows Recover only when saved work is available; F1 and Ctrl+b r remain available.
Restore checks running processes again and skips conversations already running in the source session.
Restore sets `CLAUDE_CONFIG_DIR` or `CODEX_HOME` only for a profile outside the default `~/.claude` or `~/.codex`.
Claude reads another keychain entry when `CLAUDE_CONFIG_DIR` is set, even to the default folder, so the resumed conversation would start logged out.
Claude's native session registry can provide recovery metadata without supplying status dots.
Codex recovery also accepts a unique native name from the current terminal title with matching transcript metadata.
This fallback uses the current conversation name instead of an ID retained in the launch command.
Recovery chooses an unused destination name and preserves existing recovery sessions.
Ollama launchers retain their options and receive `--` before forwarded Claude or Codex resume arguments.

Restore all skips commands that remain running, contain masked credentials, or represent interactive shells.
Snapshots without exact arguments, a process identifier, or a process start time cannot supply a rerunnable command.
Argument boundaries preserve spaces, empty values, and shell punctuation.
Rerun uses the saved folder and the new terminal's environment.
Recovery does not restore process memory, shell aliases, or the previous environment.
Command masking covers known credential flags; it is not a general secret detector.

## Configuration defaults

The installer adds one source line to `~/.tmux.conf` and preserves its other content.
Generated configuration enables the mouse, hides the status bar, enables top pane titles, and sets `escape-time` to 20 milliseconds.
A pane title that only repeats the local host name stays hidden.
It installs the bindings listed above. It leaves native activity, silence, and bell alerts unchanged.
New attached sessions and windows in enabled sessions receive sidebars automatically.
An intentionally hidden sidebar stays hidden on reattachment.
An empty `default-command` receives the shell launcher; existing custom commands take priority.

## Installer flags

Run `target/release/rc-troll-tmux install [FLAGS]` from the repository root.

| Flag | Effect |
|---|---|
| None | Print the plan without writes. |
| `--apply` | Install the binary and configuration, with a private backup. |
| `--shared` | Use one renderer for all enabled windows and sessions on a server. Keep this flag on upgrades. |
| `--reload` | Reload bindings on a running server; requires `--apply`. |
| `--restart` | Reload and replace sidebar processes and monitors; preserve content processes. Requires `--apply`. |
| `--home DIR` | Choose an installation home. |
| `--socket PATH` | Choose the tmux server for reload or replacement. |

## Runtime commands

Inside tmux, use `~/.agents/tmux/rc-troll-tmux --session NAME ACTION`.
Outside tmux, or for another server, also supply `--socket PATH`.

| Action | Result |
|---|---|
| `snapshot` | Save a checkpoint and print its JSON. |
| `plan` | Print recovery eligibility. |
| `restore` | Resume eligible saved conversations. |
| `restore --rerun PANE` | Also rerun the selected stopped command. Repeat `--rerun` for several commands. |
| `plan --snapshot N`, `restore --snapshot N` | Use saved snapshot N. `1` is the newest and the default, `5` the oldest. |

## Files and environment

| Path | Purpose |
|---|---|
| `~/.agents/tmux/rc-troll-tmux` | Executable and installer. |
| `~/.config/tmux/window-sidebar.conf` | Generated bindings and hooks. |
| `~/.local/state/rc-troll-tmux/sidebar.log` | Errors. |
| `~/.local/state/rc-troll-tmux/snapshots/` | The newest private recovery snapshot of each session. |
| `~/.local/state/rc-troll-tmux/snapshot-history/` | The four older snapshots of each session, `1.json` is the newest of them. |
| `~/.local/state/rc-troll-tmux/backups/` | Installation backups. |
| `~/.local/state/rc-troll/hosts/` | Shared status events. |
| `/tmp/rc-troll-tmux-<user-id>/shared-<hash>.*` | Private shared socket, service identity, and locks for each server. |

`RC_TROLL_DIR` overrides the events directory. `RC_TROLL_TMUX_STATE_DIR` overrides recovery, logs, and other runtime state.
The shared socket and its locks stay in the private temporary directory shown above.
This keeps the socket path within the macOS length limit.
Snapshots use format V1 and retain compatibility with the retired implementation. Snapshots and backups use private permissions; keep them out of Git.

## Development

Run these commands from the repository root:

```sh
cargo test --release --locked -p rc-troll-tmux --test native -- --test-threads=1
cargo clippy --locked -p rc-troll-tmux --all-targets -- -D warnings
cargo fmt -p rc-troll-tmux --check
```

Integration checks require tmux and rustc. They use private homes, separate servers, compiled worker fixtures, and pseudo terminals.
They cover controls, latency, scrolling, status, arguments, profiles, layouts, recovery, and upgrades.
The [repository test gate](../../../CLAUDE.md#commands) runs Rust checks when Cargo is available and skips terminal integration checks without tmux.

| Source | Responsibility |
|---|---|
| [main.rs](../src/main.rs), [ui.rs](../src/ui.rs) | Dispatch, background refresh, sidebar, search, and previews. |
| [model.rs](../src/model.rs), [events.rs](../src/events.rs) | Pane metadata, grouping, selection, and shared status. |
| [shared.rs](../src/shared.rs), [shared_input.rs](../src/shared_input.rs) | One renderer per server, pane state, socket input, and binding fallbacks. |
| [commands.rs](../src/commands.rs) | Exact arguments, masking, and profile capture. |
| [actions.rs](../src/actions.rs), [focus.rs](../src/focus.rs) | Menus, layouts, editing, overlays, and zoom. |
| [prefix.rs](../src/prefix.rs) | Control connection and shortcut sheet. |
| [recovery.rs](../src/recovery.rs), [recovery_ui.rs](../src/recovery_ui.rs) | Snapshots, eligibility, preview, and restore. |
| [install.rs](../src/install.rs), [runtime.rs](../src/runtime.rs) | Deployment, compatibility, private files, locks, and quoting. |
