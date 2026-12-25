# Remote Come Troll

This plugin records Claude Code, Codex and Pi session activity for the macOS menu bar, web console, and tmux sidebar. Use the app’s Integrations settings on each machine first. This installs the native recorder at `~/.local/state/rc-troll/bin/rc-troll`. The plugin works without a source checkout or a running menu app. It writes local events that may include working directories, session titles and short assistant message previews. Review the command in Codex before trusting it. Reload plugins in Claude Code or start a new session after installation.

## Install from the bundled marketplace

Run `rc-troll setup --component runtime --apply` on this machine first. In Claude Code you can then use the following commands.

```
/plugin marketplace add ~/.local/state/rc-troll/marketplace
/plugin install remote-come-troll@rc-troll
```

For Codex, run `codex plugin marketplace add "$HOME/.local/state/rc-troll/marketplace"` and `codex plugin add remote-come-troll@rc-troll`. Review the commands in `/hooks`.

For Pi, run `pi install "$HOME/.local/state/rc-troll/marketplace/plugins/remote-come-troll"`. Start a new session, or run `/reload` in Pi. The [recorder](pi/recorder.ts) is an extension that starts the same program.

## Ask another agent

The skill `ask-another-agent` teaches an agent to send a message to another session with `rc-troll agents`, `rc-troll ask` and `rc-troll task`. It works only after the user turns on **Let agents send messages to each other** in **Settings → Advanced**. It needs the `rc-troll` command in PATH, which the Homebrew cask installs.
