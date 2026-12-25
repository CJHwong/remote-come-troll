# Your first session on Mac

In this walkthrough you’ll watch a session change status, then use the menu bar to return to its terminal. You need a Mac running macOS 14 or later, Rust, Xcode Command Line Tools and a working installation of Claude Code, Codex or Pi.

## Open the app

From the repository root, run the following commands. Skip this step if you already opened the app from the README.

```sh
./build.sh
open ".build/Remote Come Troll.app"
```

Look for the troll in the menu bar. You can follow this tutorial with one local terminal and the web server turned off.

## Connect one agent

1. In **Guided Setup**, choose **Set Up…** beside Claude Code, Codex or Pi. To reopen the assistant, right-click the menu bar icon and choose **Settings… → General → Guided Setup**.
2. Check the profiles shown, then choose **Install Plugin**. This installs the event recorder and registers the bundled plugin on this Mac.
3. Start a fresh session with the agent you chose. In Codex, open `/hooks` and review the Remote Come Troll commands before approving them.

## Follow a turn

Ask the agent to **summarize this repository in three bullets without changing files**. Click the troll to open the session list.

While the agent works, its dot is green. When the answer is ready, the dot turns red and the badge counts the unread reply. A short turn may finish before you open the panel.

Click the row. The app brings you back to the terminal and marks the reply as seen. The dot turns blue.

If the row is missing, open **Settings… → Integrations → This Mac**, choose **Check Again** and look for a recent event under your agent. [Check the installation](guides.md#install-or-migrate-agent-integrations) if the event time didn’t change.

## Try the same session in a browser

If you started the agent inside tmux, [open the web console](guides.md#use-the-web-console) and select the same session. Standalone terminal tabs appear only in the Mac menu. To try tmux next, follow [your first sidebar session](../crates/tmux/docs/tutorial.md).
