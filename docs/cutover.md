# Remote Come Troll cutover

The repository, the running app and each machine’s agent registrations change independently. The repository can move once its source and packaging checks pass. The deployed recorder, event files and pairing identity use paths outside the checkout.

## Prepare the source

1. Include the workspace crates, the root `.claude-plugin/marketplace.json`, the entire `plugins/remote-come-troll` directory, the installer, native Settings, browser assets, scripts and tests. Keep local handoffs, browser recordings, application data, signing material and build products out of Git.
2. Check the candidate in a fresh directory under the proposed repository name. Run `prek run --all-files`, `cargo deny check`, `bash scripts/test.sh` and `bash crates/macos/Try.command --check`. The signed app test runs a deployed recorder outside the bundle. The menu check uses disposable settings and tmux.
3. Check the [Android companion](../apps/phone/README.md) separately. Confirm a real device can reconnect with the existing identity. Use a Developer ID Application identity for public macOS distribution and a separate Android release key. Verify notarization before distributing a macOS download.
4. Before changing the remote name, check the owner and destination, open pull requests, default branch and the final source diff. After the rename, update Git remotes, CI references, external documentation, local checkout paths and editor shortcuts. Launch a new shell before moving a working directory used by a terminal session. Keep the product bundle identifier, command names, Android application ID, marketplace name and data directories stable.

## Check each machine

Run the executable in the installed app, substituting its location as needed. Add `--remote HOST` to each setup command for a configured SSH alias. Work on one machine at a time.

```sh
rct="/Applications/Remote Come Troll.app/Contents/MacOS/rc-troll"
"$rct" doctor
"$rct" migrate-config
"$rct" setup --json
"$rct" setup --remote office --json
```

- Confirm the effective configuration, port, pairing identity and intended SSH routes. Save the current app, settings, plugin registrations and tmux configuration in a private rollback location. Keep secrets and event logs out of the checkout.
- For an older installation, [check existing storage](guides.md#move-existing-storage). When both directories contain logs, compare their retained events with `python3 scripts/merge-stores.py --verify`. Do not run a fresh directory swap against populated stores.
- Check for shell launchers that inject the old plugin directory, including `--plugin-dir`. Exclude only the superseded plugin when switching. Keep unrelated development plugins. Update orchestrators to use `~/.local/state/rc-troll/bin/rc-troll run-end SESSION_ID`.

## Switch integrations

1. Update the desktop app in its permanent location. Keep a single owner of the checkpoint and listener. Verify that the existing console reconnects.
2. Deploy the machine-local recorder, helper and marketplace with `setup --component runtime --apply`. The **Diagnostics** page verifies them. Confirm a working SSH stream on each remote.
3. Choose **Integrations → Claude Code → Details → Migrate Plugin** for an older registration. Verify the replacement and reload Claude plugins. Keep the shared skills directory intact for machines that still use it.
4. For Codex, use **Migrate Plugin**, review the new commands in `/hooks`, then choose **Finish Migration**. The CLI equivalent is `setup --component codex --apply --migrate` before and after review. A profile marked `awaiting-review` still has the prior plugin. A profile marked `ready` can retire it. Check the result in every profile, including those with linked homes.
5. For each tmux server use **Update & Restart** or `setup --component tmux --apply`. This replaces the shared renderer and reloads its bindings. Confirm that existing content panes survived and that both sidebar and prefix shortcuts can create a window and split a pane.
6. Verify new turns, completion, permission prompts, session dismissal and reconnects. Confirm a single event per hook and matching web and phone session IDs after discovery settles. The menu should include these sessions and any standalone terminal sessions. Check that offline rows show saved status and local rows remain usable. The Playwright fixture in `tests/offline-browser.js` exercises desktop and mobile without sending agent commands.

## Retire compatibility files

A clean integration report has the intended versions enabled, no direct duplicate hooks, no previous registration, and all ten Codex hooks trusted. A quiet agent can be idle. Confirm an actual new event before retiring anything.

Keep the old launchers while sessions still invoke cached commands. Keep older event archives outside the active seven-day window. Leave migration readers, tests and rollback tools available for older installations. If verification fails, restore the previous app and affected configuration from the backup, keep the original pairing identity, and verify the previous registration before removing the replacement. Never replace a live event log with an older snapshot.
