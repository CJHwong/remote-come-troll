# Remote Come Troll for macOS

Run `bash build.sh` from the repository root. Open `.build/Remote Come Troll.app`
to test the signed app. A left click on the menu bar icon opens the session list.

Right-click the icon and choose **Start server** to serve the web console.
The menu remembers this choice for the current configuration. On the next launch, it starts the server again. Choose **Stop server** to keep it off on launch. New configurations start with the server off.

Right-click again and choose **Open web console**. The app reads the same
configuration as `rc-troll serve`. **Stop server** and **Quit Remote Come Troll**
stop a server started by this app. An independently launched server offers
**Open web console** and keeps running when the app quits.

Choose **Settings…** to configure machines, integrations and server options. **Advanced → Open TOML** opens the file. Saving applies valid changes
to the running app. If the file contains an error, the session panel shows it and
continues using the previous settings. A port supplied with `--port` remains active
when the configured port changes.

Install the app in a permanent location before enabling **Start at login**.
To use a specific configuration, run `rc-troll menu --config /path/to/config.toml`.

Run `crates/macos/Try.command --check` to exercise server ownership and session controls
with an isolated configuration and tmux server. Run `crates/macos/Try.command --snapshot`
for a read-only session snapshot.
