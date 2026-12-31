<p align="center"><img src="apps/phone/assets/logo.png" width="72" alt=""></p>
<h1 align="center">Remote Come Troll</h1>

See which Claude Code, Codex and Pi sessions need you across local and remote machines.
Jump to a terminal from the macOS menu bar or tmux sidebar, or reply from the web console and Android app.
Watch your Claude, Codex and Ollama plan limits in the console and in desktop widgets.
Let one agent [ask another one](docs/guides.md#let-agents-ask-each-other) and get its reply.

<table>
  <tr>
    <td width="55%" rowspan="2"><a href="docs/assets/web-console.png"><img src="docs/assets/web-console.png" alt="Web console showing local and remote sessions beside a Claude conversation, with plan usage under the session list"></a></td>
    <td width="27%"><a href="docs/assets/macos-panel.png"><img src="docs/assets/macos-panel.png" alt="macOS menu bar panel with five sessions, two that need attention"></a></td>
    <td width="18%" rowspan="2"><a href="docs/assets/web-console-phone.png"><img src="docs/assets/web-console-phone.png" alt="Phone view of the web console showing a conversation and the message box"></a></td>
  </tr>
  <tr>
    <td><a href="docs/assets/tmux-sidebar.png"><img src="docs/assets/tmux-sidebar.png" alt="tmux sidebar showing session status beside terminal output"></a></td>
  </tr>
  <tr>
    <td colspan="3"><a href="docs/assets/usage-widgets.webp"><img src="docs/assets/usage-widgets.webp" alt="Plan Usage Dashboard widgets with one dial per tool, and the Plan Usage widget with bars"></a></td>
  </tr>
</table>

<sub>Demo sessions. Select a screenshot to enlarge it.</sub>

See the [design page](https://cjhwong.github.io/remote-come-troll/docs/design.html) for the web console colours, type and components.

## Install the macOS app

Install the released app from the Homebrew tap on macOS 14 or later. This adds the menu bar app and the `rc-troll` command.

```sh
brew install --cask CJHwong/tap/remote-come-troll
```

To build from source, install Rust and Xcode Command Line Tools on macOS 14 or later. Run these commands from the repository root.

```sh
./build.sh
open ".build/Remote Come Troll.app"
```

Open **Guided Setup** to connect an agent. Already using an older version? Follow the [upgrade checklist](docs/cutover.md).

## Documentation

| | Start here |
| --- | --- |
| Tutorials | [Your first session on Mac](docs/tutorial.md) · [Your first tmux sidebar](crates/tmux/docs/tutorial.md) |
| How-to guides | [Connect a machine](docs/guides.md#report-from-a-second-machine) · [Use the web console](docs/guides.md#use-the-web-console) · [Pair Android](apps/phone/README.md#pair-and-verify) · [All guides](docs/guides.md) |
| Reference | [Status colors, commands and paths](docs/reference.md) · [Server options](crates/server/README.md) · [tmux keys](crates/tmux/docs/reference.md) |
| Explanation | [How sessions and hooks work](docs/how-it-works.md) · [How the sidebar works](crates/tmux/docs/explanation.md) · [Security model](docs/security.md) |

[Development](CLAUDE.md) · [Changelog](CHANGELOG.md) · [Releases](docs/releasing.md) · [MIT license](LICENSE)
