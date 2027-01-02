# Changelog

All notable changes to this project are recorded here. The format follows
[Keep a Changelog](https://keepachangelog.com/en/1.1.0/), and versions follow
[Semantic Versioning](https://semver.org/spec/v2.0.0.html).

## [Unreleased]

## [0.22.1] - 2027-01-02

### Fixed

- Select All takes only the conversation, the file or the terminal that you read. It no
  longer takes the text in the message box, or the conversation and a file together.
- Back in a file that you opened from a link in another file returns to that file, at the
  place where you left it.

## [0.22.0] - 2027-01-02

### Changed

- The app icon shows the troll in his cave. The game controller is gone.
- While an agent works, the troll digs his way out of the cave with a pickaxe.
- The plan usage in a narrow sidebar shows only the icon of each tool, so no name is cut.

## [0.21.2] - 2027-01-02

### Added

- The phone app's own screens, such as the one that connects to the computer, follow
  the dark mode of the phone.

### Fixed

- A session shows that it needs you while a background agent waits for permission, also
  when the main agent goes on with its work.
- An interruption shows as a line in the chat, not as a message that you wrote.
- A change of the time zone no longer makes a running session look closed.
- The strip behind the status bar of the phone has the colour of the page, also in dark.

## [0.21.1] - 2027-01-02

### Changed

- The session tools in the header always show their icons. Search has a name too when
  the header is wide enough.

### Fixed

- The phone app signs in again by itself after the computer restarts. A late answer
  about the old session no longer shows "The console session ended".

## [0.21.0] - 2027-01-01

### Added

- Stop an agent from the chat with the new Stop button.
- A message that was not confirmed stays after a reload, and you can edit or discard
  it.
- Search a whole conversation from the web console, including messages that are not
  loaded, and jump to a result.

### Changed

- A phone notification shows the start of the finished reply in place of "Finished".
  A phone that hides sensitive notifications on its lock screen shows only the state there.
- Only content can be selected in the web console and the phone app: messages, commands,
  output, files, the terminal and errors. Controls, names and times stay out of a copy.
- The Peeked mark appears as soon as the agent receives a user message, with the
  receipt time, and stays on every message the agent received.
- The zh-TW response duration reads 出洞穴花了 N 秒, 出洞穴花了 N 分 or 出洞穴花了 N 小時.
- A compaction summary shows as a closed "Context compacted" divider.
- Connect shows when remote access starts again after a crash, and you can turn it
  off.
- Long chats redraw less, and an open text selection stays.
- The rotate dialog says that each phone needs a new code.
- Tables in a message show as cards with a tinted header, and long text wraps. A
  wide table scrolls with its first column in place.
- The phone screen can sleep after five minutes without a touch.
- After Rotate address and a new scan, the phone offers to replace the old entry.
  Copy pairing link is gone, because that link could not pair a phone.
- The app names the Automation permission when macOS blocks control of Ghostty, and
  Diagnostics opens that setting.
- VoiceOver reads how many sessions need you and the state of each row.
- Settings shows when remote access is starting again and lets you stop it.
- The tmux sidebar uses less processor time when idle.

### Fixed

- A permission prompt of a background agent stays visible as waiting for you after the
  main agent ends another turn.
- A new host name from the network no longer splits the history of a machine or turns
  its sessions into remote ones. Each machine saves its first name and keeps it.
- A session press in the menu bar switches the open web console window to that
  session. It also brings back a window whose session has ended.
- A message from a phone is sent even if the phone loses its connection midway.
- A new session that fails leaves no window behind when the phone disconnects.
- Remote access starts again by itself after its pipe stops.
- A phone in the background no longer makes the plan usage reads more frequent.
- The audit log no longer fills with status reads.
- Events no longer go missing after travel to an earlier time zone. A remote machine
  needs the new helper.
- One damaged log line no longer stops updates.
- A Claude session stays running while it compacts.
- Earlier messages show how their tools ended.
- Enter that picks a word in an input method no longer sends the message.
- A message no longer shows twice when two updates overlap.
- File links keep working when one machine fails.
- The terminal opens on the right machine when two machines share a session id.
- The scroll keys work while your message is pinned.
- The session list keeps the keyboard position and updates its times.
- The chat says when the conversation cannot be read.
- A waiting message is no longer marked as delivered because an older message has
  the same words.
- Table columns follow their alignment, and a bar inside code no longer splits a
  cell.
- A notification reply that did not arrive is kept and returns to the message box of
  its session. It needs the new server and the new phone app.
- The phone connects again by itself when a computer comes back late.
- Every connection control can be reached when the phone is on its side.
- A click in the web console or Settings closes the menu panel.
- A second press of the menu bar icon closes the panel.
- A failed jump says why, and how to start the web server when it is off.
- The tmux installer keeps a linked `~/.tmux.conf` and the modes of your files and
  folders.
- Session status works when the system language is not English.

## [0.20.1] - 2027-01-01

### Changed

- The response duration counts to the latest item of the agent reply and updates
  while the reply grows.
- Only the latest message that the agent replied to shows Peeked, and its time is
  the reply start time. Other messages show only their send time.
- A pending message shows its send time, and a successful send no longer shows a
  Sent note. Sending, queued, late, unconfirmed and failure notes remain.

### Fixed

- The zh-TW response duration reads 出洞花了 N 秒, 出洞花了 N 分 or 出洞花了 N 小時.

## [0.20.0] - 2026-12-31

### Added

- Web console messages show the read status and time to the left of your bubble, and a
  header above each agent reply with the agent, time and response duration.
- The macOS app opens the web console in an in-app window. Each menu click reuses
  that window, and links that ask for a new window open in the default browser.
- Focusing the message box clears an unread reply, except permission prompts and
  running task notices.

### Changed

- The last message jumper uses a lighter tint of your message colour, with the
  same text colour.

## [0.19.0] - 2026-12-31

### Changed

- Opening a cached session refreshes its transcript at once, and the web console
  moves its topbar loading line while the fresh state is on its way.
- A session click in the menu bar panel tries the terminal first. When no terminal
  matches, the panel opens that session in the web console.

## [0.18.0] - 2026-12-31

### Added

- Unsent text, pasted text cards and images in the web console composer stay with their session
  and host in browser storage until sent. A page refresh, a closed tab or a browser restart
  restores the draft.

## [0.17.0] - 2026-12-31

### Added

- Named start commands through `[[starter]]` presets. A preset sets a display label, runtime,
  executable or zsh function, arguments, and an optional `hosts` list. The New Session dialog
  shows a starter only for its listed machines, and the server refuses it on other machines.
- A new session starts in a new window of the tmux session that holds the most agent sessions.
  If no tmux session holds an agent, it starts a new detached tmux session. A failed start
  closes only its new window.
- The New Session dialog shows the captured pane output when a wrapper refuses to start, such
  as an expired credential.
- The audit log records the starter name and session id in each `session.start` entry.
- A Copy file path button in the file preview header.

## [0.16.0] - 2026-12-30

### Added

- Traditional Chinese (Taiwan) interface for the macOS app, its Plan Usage widget, the web
  console and the Android phone shell. The name in zh-TW is 遠端來戳. The Mac and web console
  follow the system language, with a manual selector in Settings; the phone follows Android.
- Split view on an unfolded phone. With the session list hidden, the panel header offers a
  two-pane layout: chat and the side panel sit side by side, and the border resizes them.
  Cover mode stays the default.
- A cave animation with the troll while the session list connects. Offline machines show one
  sleeping cave on the first offline card, not one per machine.

### Changed

- The Mac menu bar icon rests in its idle or working image, and makes one short row sweep when
  work starts or stops.
- Closing the app stops web connections and phone sharing in parallel, with a one-second limit
  for each, instead of waiting up to nine seconds.
- The web console settings dialog has a language section and a scrolling body above the Done
  button. Usage labels no longer wrap in zh-TW, and on a phone the usage strip stays at the
  bottom while the list loads.

### Fixed

- Claude usage reads a reset date with an explicit year, so the weekly reset time appears again.
- No empty session list or "No tmux sessions." text shows before the first state arrives.
- Missing template strings in the console no longer show `${escapeHtml(...)}` on screen.
- The split view closes its panel from the split edge when the session list opens again.

## [0.15.0] - 2026-12-29

### Added

- The web console shows a slow grey dashed ring on a Claude Code session whose agent stopped while
  a background task still runs. The row names the number of tasks, and a line at the end of the chat
  opens them. The number comes from the end of the last turn. Each machine needs the new recorder:
  use Settings → Integrations.
- The Mac menu and the tmux sidebar show a running background task too: the menu with a still
  dashed ring, the sidebar with `◌` instead of `●`. Both name the number of tasks.
- An open background task shows its whole command, up to 4,000 characters, and its newest output,
  read again every 3 seconds. For this the server may now read the task folder of the open Claude
  Code session under `/tmp`. Enrolled phones can read that output too.
- The Tasks panel lists a command that Claude Code moved to the background after its
  timeout or for a new message.

### Changed

- The sidebar uses the same status rules as the menu and the web console. It now follows the
  status that Claude Code publishes, so an interrupted session no longer stays green. A later
  reminder no longer marks a viewed row as unread again.
- The task sign goes away when Claude Code reports that its last shell ended.

### Fixed

- A clear in the Mac menu or the web console also clears the tmux sidebar.
- An unread reply stays unread when Claude Code changes its own status after the turn.
- A press on a running task opens it again. Since 0.2.1 the row stayed closed.

## [0.14.3] - 2026-12-29

### Changed

- The menu bar icon no longer moves while an agent works. All three rows are bright during work.

### Fixed

- The app writes each remote status file in one operation, which lowers its processor use.
- A tmux server that the app starts has its own macOS energy group. The energy use of agents in
  that server no longer belongs to the app. A server that already runs keeps the old group.
- After a server stops, the next server can always read the open messages between agents. A
  process that started at that moment could keep the list locked.

## [0.14.2] - 2026-12-28

### Fixed

- A Codex queued question call with several questions stays open until each question gets an
  answer.

## [0.14.1] - 2026-12-28

### Changed

- The question terminal keys use the same grouped key buttons as the terminal panel.
- The file preview and raw switch uses the terminal button style.

### Fixed

- **Shift+←** appears only for Codex sessions in the terminal keys panel.

## [0.14.0] - 2026-12-28

### Added

- The desktop owner and enrolled phones can start a new Claude Code, Codex or Pi session from the
  web console. It runs in a new detached tmux session on this Mac or a configured remote, with an
  optional first message. Codex needs a first message. The web console trusts the selected
  folder for the start and warns that project settings and hooks can run. The session uses the
  default profile. **Browse** lists subfolders on the selected machine through a folder list for
  the owner and enrolled phones. In the phone app or a narrow layout, the **+** button sits in
  the session list footer.
- Touch screens use 16 px inputs. Phone dialogs open as bottom sheets with a drag handle and
  48 px controls, and the folder field is a read-only picker. The console blocks page zoom. In
  medium layouts the header actions collapse into one styled menu. In the phone app, press the
  server status message to open the connection menu; the footer has no injected button. The
  folder path stays fixed while the folder list scrolls, and phone dialogs keep their actions
  at the bottom edge. The folder Up button uses an arrow icon. Machine and agent use styled
  dropdown menus with icons and a check beside the current choice; no native select menu
  opens. The smallest phone layout uses the same styled dropdown for Tasks, Files and Terminal.
  The file preview and raw switch is compact, icon-only and sits at the top right of the
  preview. Codex queued questions include a **Shift+←** key in the console.

### Fixed

- Claude usage reads the default plan again when the app inherits
  `CLAUDE_CODE_PROVIDER_MANAGED_BY_HOST`. Before, `/usage` returned generic cost output and the
  panel showed **Not working**.

## [0.13.0] - 2026-12-27

### Added

- An assistant message can show a shell command as inline code starting with `!`. It appears as a
  button; pressing it opens a dialog with the full command, and confirming runs it in that
  session's terminal.
- An HTML preview copies local stylesheets, pictures, fonts and media from the session folder
  into the page. It still loads nothing from the internet, and the sealed frame policy still
  refuses external files.

### Fixed

- Messages between agents reach a Codex session whose hooks run in the shared app-server daemon
  on another machine. Before, the session was missing from the agent list.

## [0.12.2] - 2026-12-27

### Fixed

- A queued message to an agent on another machine now waits while that machine cannot be reached.
  Before, it failed at the first look, although nothing was sent. It goes out when the connection is
  back, or it ends at its deadline. If the connection drops during the paste, the message still ends
  as uncertain and is not sent again.

## [0.12.1] - 2026-12-26

### Fixed

- Messages between agents now also outlive a restart of the Mac app. In 0.12.0 only a server that
  you start with `rc-troll serve` kept them. The server in the app still lost them.

## [0.12.0] - 2026-12-26

### Changed

- Messages between agents outlive a restart of the server, such as an update of the app. The queued,
  the held and the unanswered ones go on where they were, and none is delivered twice. Until a
  message ends, its text is in `agent-messages.json` in the state folder, which only you can read.

### Fixed

- A message from the page or the phone no longer goes into your editor after Ctrl+G in the agent.
  The editor took the text as commands, and the page still said that it was sent. Now the page
  tells you to close the editor first.
- The terminal sidebar saves `rc-troll attach` itself, not the ssh that it starts. Before, the saved
  command changed at random while an attach was open, so older recovery snapshots were lost within
  minutes and a restore could not bring the attach back.

## [0.11.0] - 2026-12-26

### Added

- **Shaman preview** in the web settings of the owner. It is off until you turn it on. You choose the
  sessions and a stop time. When a session is idle for 20 minutes, Sonnet reads a short filtered
  excerpt and suggests one question. The suggestions stand in a report that only you see. Nothing
  goes to a session. It uses the Claude Code login of the Mac that runs the server, and your plan.
- `rc-troll task HOST/SESSION/TASK --cancel` takes back a message that still waits in the queue.
- `rc-troll ask` takes `--queue-seconds`, `--no-queue` and `--request-id`. A second call with the
  same request ID gives the first task back and sends nothing again.

### Changed

- `rc-troll ask` no longer fails when the other agent is busy, waits for its user, shows a menu or
  holds a draft. The message waits up to 30 minutes and goes out when the session can take it. The
  state is `queued`. Use `--no-queue` for the old behavior. A restart of the server forgets the
  queue. Other A2A clients get a queue only when they ask for it.
- A yellow **?** marks each session with an open prompt, in the Mac panel, the tmux sidebar, the web
  console and on the phone. It stays until the prompt is answered. In the tmux sidebar, red now
  means only an unread reply.

### Fixed

- A message to an idle Codex session no longer fails as a draft when the theme of Codex draws a
  shaded input box without lines.
- Two machines can have a session with the same ID. The console no longer shows old parts of the
  conversation of one machine under the other.
- Other text in a terminal no longer takes away the mark of a message that is still on its way.

## [0.10.1] - 2026-12-26

### Fixed

- A message no longer goes to the shell after somebody pressed Ctrl+Z in the agent. The shell ran
  the text as a command. The page now asks for `fg` first.
- A message to a session that another agent runs without a screen, such as `claude -p`, no longer
  goes to that other agent. It is refused now.
- A message no longer gets lost while Claude Code shows its transcript (Ctrl+O), or while Codex
  searches the older messages (Ctrl+R). The page said that it was sent. It now asks you to close
  the view first.
- A message arrives whole also when two tmux views are open in the pane, such as the list of keys on
  top of the older rows.
- **Send it** for a held message works while somebody looks at older rows in the terminal of the
  receiver. If it cannot go out, the card now names the reason, such as an open menu.
- On a phone, **Terminal** covered the reason why a message was not sent. It now shows the reason too.

## [0.10.0] - 2026-12-26

### Added

- Agents can ask each other. An agent sends a message to another Claude Code or Codex session with
  `rc-troll ask`, and gets its reply. It is off until you turn on **Settings → Advanced → Let
  agents send messages to each other**. A message goes at once only when the sender cannot get
  around its own permission prompts that way. Every other message waits in the receiving session
  until you press **Send it** or **Drop it** on the page or on the phone. The phone makes an alert
  for it. The plugin brings the skill `ask-another-agent`, which teaches an agent the commands.
  To get it, choose **Update Plugin** for each agent in **Settings → Integrations**. Codex then
  asks once if you trust the hooks of the new version. Before that, a new Codex session is not in
  the list. While the switch is on, each new Claude Code and Codex session in tmux reads one
  sentence about the skill.
  The server speaks a small part of the open protocol A2A 1.0 (Agent2Agent) for it. Version 0.9.0
  and older cannot load a configuration file with the new section `[agent_messages]`.
- Pi is the third agent, next to Claude Code and Codex. Its sessions show in the list with their
  state, their conversation and a mark of their own, from this machine and from others. You can
  write to them from the page and from the phone, and they take part in messages between agents.
  A session of Pi shows only with its recorder. Choose **Install Plugin** for Pi in **Settings →
  Integrations**, or run `rc-troll setup --component pi --apply`. The
  [guide](docs/guides.md#install-or-migrate-agent-integrations) lists the limits. Tested with Pi
  0.84.4 and 1.11.0.

### Changed

- A session of an agent that this version does not know shows no conversation and gets no keys.
  The server treated it as Claude Code before.

### Fixed

- A message reaches the agent also when its last word starts with `@`, `$` or `:`, when it ends
  with `\`, or when it holds a hidden mark that turns the direction of the text. It stayed in the
  input box, and the page said that it was sent.
- The page finds a sent message in the conversation also when the agent shows it with other
  spaces or without hidden characters. The same is true for a shell command such as `!ls`.
- The list of a remote machine no longer stops when a request ends in the middle of a look at it.
- A note, such as "Your keys may not have arrived", no longer covers the buttons of a question. It
  stands above the question, in the middle of the conversation.
- The page shows an agent that it does not know by its own name. It showed the name of Claude
  before.
- A message arrives also in a tmux pane that somebody scrolled back. It stayed in the input box,
  and the page said that it was sent. Of several lines, some could arrive as messages of their
  own. The pane now goes to its newest rows first.
- A message does not go into an open menu of Codex, or into its view of older messages. The Enter
  confirmed the chosen row, or it took the conversation back.
- Texts that you attach to a message for Codex no longer stick together.

## [0.9.0] - 2026-12-26

### Added

- A large screen (1,800 px and wider) uses its space. The side panel opens by itself on the last
  tab, stays open when you change the session, and is about twice as wide. Drag its border to
  change the width, or double-click the border to reset it. The Files tab shows the list beside
  the open file. Wide code and tables in the conversation take the free space on their right.
  If you close the panel, it stays closed. Escape does not close it on a screen of this size.

### Changed

- Each Markdown, SVG and HTML file opens in **Preview**. **Raw** is for the open file only, and
  the page no longer remembers it. A link to a line still opens the text.
- **Preview** and **Raw** are one switch. The terminal controls are part of the dark screen, with
  the keys in groups. On a wide panel the keys are beside the input.

### Fixed

- A Claude Code session stays in the list after you press Escape in it. It left the list some
  seconds later and came back only with its next message.
- A flick over the shared tmux sidebar no longer blocks the keyboard for seconds on a busy Mac.
  tmux started one process for each of about 300 wheel ticks, and the sidebar used at most ten per
  second. tmux now drops most of the other ticks itself. An update with `--restart` changes a
  running server.

## [0.8.0] - 2026-12-25

### Added

- The Android app shows notifications while it is behind other apps. A permanent one lists the
  running sessions. A session that asks a question, fails or finishes makes an alert, and each
  kind has its own switch in the Android settings. A finish waits 30 seconds first, so a reply
  that you read on the computer makes no alert. A tap opens the session. An alert goes away when
  you read the session on any device. A finished session takes a reply from the notification
  after the phone is unlocked. This needs the server and the phone app of this version.

### Security

- The phone app README now says to install a release build on a real phone. Android lets a
  computer that the phone allows for debugging open the page and the files of a debug build.

## [0.7.1] - 2026-12-25

### Changed

- Back on Android goes one step at a time: it closes what is on top, then the tool panel, then
  goes to the list of sessions, and leaves the app from there. The app stays ready behind the
  launcher. This needs the phone app of this version.

### Fixed

- In the phone app, the color sheet, the tool panels and the file reader keep their space above
  the system bar.
- In the phone app, the title of the session list no longer has an empty strip above it.

## [0.7.0] - 2026-12-25

### Added

- **Preview** and **Raw** in the file reader. A Markdown file and an SVG open as a page or a
  picture, and an HTML file opens as text. The reader remembers the last choice for each kind.
  Pictures in a Markdown file load as you scroll to them, and its links open files of the
  session.
- An HTML preview shows the page in a sealed frame. It cannot read the console, call the
  server or load anything from the internet. Its scripts stay off until you choose **Run
  scripts**. In the phone app, that button needs the app of this version.

### Changed

- Block quotes and small headings (`####`) now show as such, also in the conversation.
- On a phone, the title of the session list is on one line, and a long press in the list no
  longer selects text.

### Fixed

- On a phone with a smaller or larger text size, the text of the message box is in the middle.
- A link to a line scrolls to that line also when the line is empty or starts with coloured
  text.

## [0.6.0] - 2026-12-25

### Added

- Rename a session: tap its name at the top of the page. The new name goes to Claude Code
  or Codex as `/rename`, also while it works. You can also send `/rename` with a name from
  the message box.

### Fixed

- A new name from `/rename` shows within seconds. Before, the list kept the old name until
  the next event of the session, and the conversation could show the title that Claude
  Code found by itself.

## [0.5.2] - 2026-12-25

### Changed

- **Terminal** has no **Keyboard** button. Tap the field below it and each key goes to
  the terminal, until you leave the field. The Tab key passes the field by: press Enter
  on the terminal output to open it.
- The terminal keys share one row on a phone.

### Fixed

- **Terminal** shows a full-screen program, such as Claude Code, without the shell output
  from before it.
- **Terminal** paints the exact colors of a program. The 16 named colors follow the theme
  of the page. Reversed text is reversed, and a picture leaves its room empty.
- The focus ring of the terminal field touches nothing, and you can read **Jump to
  latest**.
- The text in the message box and the terminal field sits in the middle.

## [0.5.1] - 2026-12-25

### Changed

- When you open another session, its highlight glides through the list and the
  conversation fades in.

### Fixed

- In the phone app on an open foldable, the arrow beside **Server connected** lines up
  with the list above it.
- **Working** has no dots, like the other status words.
- **Terminal** shows lines, blocks, signs and prompt icons on every device, also on a
  phone. Tables stay in line with Chinese text and emoji, and pictures made of blocks
  have no gaps. Its rows stand closer together, like in a real terminal.
- The dent of a pressed row in the session list fills the whole row.

## [0.5.0] - 2026-12-25

The web console has new colors and type. Install the new phone app too, or its
first screen shows the old background for a moment.

### Added

- Answer a question from Claude Code or Codex with its choices, on the phone or the
  desktop. Pick one or several, or type your own answer. The server checks that the same
  question is still open first. It never sends an answer twice, and it says so when it
  cannot confirm one.
- A permission prompt shows the end of the terminal and its keys in place of the message
  box, so you no longer open **Terminal** first.

### Changed

- On a phone the session list fills the screen, with settings at the bottom.
  Sessions that need you come first. The troll sleeps while no agent needs you.
- Each row shows the agent's logo with its state on the corner, and says the state in
  words. An unread reply is now blue, because red marks a failed turn.
- The light at the edge of the list turns yellow when a session out of view needs you.
- On an open foldable or a tablet the session list stays beside the conversation. The
  button beside the title hides it, and the console remembers that. A phone, or a folded
  foldable, still opens the list as its own page.
- The list scrolls to the open session when a new order moves it out of sight. It waits
  until you stop scrolling.
- **Tasks**, **Files** and **Terminal** stand in the header of an open foldable or a
  tablet, without a menu.
- Each control feels like a cushion of moss. The side under your finger sinks first, and
  then it fills up again. The question panel follows your finger and then settles.
- The side panel slides in and out, and its left edge glides when you enlarge it. A new
  tab comes in from its own side, and the line below the tabs moves with it.
- The lines under the three headers meet, and names, icons and text share one left edge.
- A session opens at once. One you had open before shows its conversation while the news
  loads, and a new one shows its title. The console keeps recent conversations in memory
  only.
- A message you send moves into the conversation at once, with a short word below it:
  **Sending**, **Sent**, **Queued** or **Not sent** with the reason. **Edit** brings a
  failed message back.
- Without a connection you can still write. Only **Send** waits. A small sign says
  **Reconnecting** after two seconds, and **Back online** when it returns.
- A button shows its own result, such as **Copied**. Only an error opens a message.
- The browser keeps the files of the console until a new version, so it starts faster.
- Animations only move or fade, so they stay smooth on a slower phone.
- A reply uses the full width of the column. The message it answers stays in a bar above.
- Light and dark moved into **Settings**, which can also follow the system again.
- The console has a soft moss background with green accents, in light and dark.
- Text uses Atkinson Hyperlegible, a typeface made for easy reading. Small text is
  larger and darker, and a line of a reply is shorter. The terminal keeps its typeface.

### Fixed

- A short prompt in **Terminal** no longer opens with its first lines out of view.
- Code blocks in a reply now use the console's code typeface instead of Courier.
- A pane that you drop on **+ New** in the tmux sidebar no longer gets a window without
  its sidebar when another layout update is waiting.

## [0.4.1] - 2026-12-24

Only the names of the hooks changed. The phone app needs no update.

### Changed

- The hooks now have a name, so the `/hooks` list in Codex no longer shows
  "Unnamed hook". Codex asks you to review them again after the update.

## [0.4.0] - 2026-12-24

The Mac app and the tmux sidebar changed. The phone app needs no update: it shows
the web console of the Mac.

### Added

- A tmux sidebar row that needs attention now shows for how long, such as
  `14m`, at the right of its folder. Viewing the pane clears it.
- The web console and the phone can clear an unread status. Open the session, or
  press its red dot to clear it without opening it. The Mac panel clears too. A
  reply that arrives after the page last updated stays unread.

### Fixed

- A tmux sidebar row keeps its status after its session was open in a second
  pane for a moment. The row went blank until the session started again.

## [0.3.2] - 2026-12-22

Only the Mac app changed. The phone app needs no update.

### Fixed

- Scrolling over the shared tmux sidebar no longer freezes keys and clicks.
  A trackpad flick sends hundreds of wheel ticks, and tmux processed each
  one before the next key, so the sidebar stayed busy for seconds after the
  scroll stopped. A wheel tick at the first or last row now does no work.
- Resizing the terminal no longer fills it with `failed to run command`.
  Each resize step queued a tmux job behind the previous one, and a long drag
  used up the file descriptors of the tmux server. Waiting jobs now collapse
  into one.
- The shared tmux sidebar keeps its shape during a resize. Rows no longer
  split across lines, the header stays at the top, and the sidebar returns to
  its width at once.
- The Plan Usage widget keeps updating after the app is rebuilt. Each build
  gave the widget a new version number, and macOS rejected its updates until
  the widget service restarted.

## [0.3.1] - 2026-12-20

Only the Mac app changed. The phone app needs no update.

### Fixed

- Plan usage in the app, the console and the widgets reads the default Claude
  and Codex profiles. An app started from a terminal that ran under another
  profile showed that profile's account. `rc-troll usage` in a terminal still
  reads the terminal's profile.
- A sidebar restart no longer fails with "Shared service did not stop" when a
  window change or a resize starts the new renderer during the restart.
- A sidebar restart waits until the new shared renderer runs. Setup and
  Settings showed 0 renderers right after an update.

## [0.3.0] - 2026-12-19

Update the Mac app and the phone app together. The phone app changed in this
release.

### Added

- Plan usage for Claude, Codex and Ollama. `rc-troll usage` reads each tool's
  own interface on the machine. It uses no browser session and no tokens.
- Settings, Integrations, Plan usage: choose the tools to track. A tool that
  is not installed cannot be turned on. Nothing is read until you choose it.
- The web console shows one usage row per tracked tool under the session
  list. A tap shows the reset times and the read time. `usage.machines` adds
  an ssh machine with its own account.
- Two desktop widgets: Plan Usage with bars, and Plan Usage Dashboard with
  one dial per tool. Only a build signed with an Apple team includes them.
- Code blocks in the web console show their language and a Copy button.

### Changed

- The app reads plan usage from launch, also while the web server is stopped.
  Reads are more frequent while a session works and near a limit.
- Settings draws the Claude, OpenAI and Ollama logos, and keeps one width.
- The glow at the ends of the session list pulses.
- Phone: saved computers show the host name the computer reports, with the
  short id in parentheses. The server returns its host name from
  `/api/session` to a caller with a valid token.

### Fixed

- Phone: after a failed switch, the remove button removed the computer that
  still worked. It now removes the computer that failed, names it, and
  returns to the working computer.

## [0.2.2] - 2026-12-16

Update the Mac app and the phone app together. The phone app changed in this
release.

### Fixed

- A session, event stream, pairing code or delivery is checked against the trust,
  identity and remote that are current, so a revoked or replaced one stops working.
- The phone renews an expired session with its device token, and keeps a saved
  pairing until a new one connects.
- Settings redraws in place, and checks that the console server it starts is its own.
- A reload that cannot save the allowlist or the trust file keeps the running keys.
  The next reload saves again, even with the same or the previous settings. A
  failed rollback is reported with the original error.

### Changed

- Releases are published by hand to the Homebrew tap. The Release workflow is
  disabled until the signing secrets exist. See `docs/releasing.md`.

## [0.2.1] - 2026-12-15

Update the Mac app and the phone app together. The phone app changed in this
release.

### Added

- Settings opens as a regular app, so Cmd+Tab lists it. Closing Settings returns
  the app to the menu bar.
- Settings: Cmd+W closes the window, and Cmd+Q quits the app.
- Settings keeps saved, live, and observed values apart.
- A blank config file marks itself, so it cannot remove keys.

### Changed

- Phone access uses two columns. Revoke all devices sits below the device list.

### Fixed

- The device count names enrolled devices only, and reads "1 device" for one.
- Device rows show their full text, and the text stops before the Revoke button.
- A repeated remote name is refused at load and at save.
- The console scopes sessions to the selected host, and keeps per-session state
  apart by host.
- Connect writes configured keys in the form the pipe matches.
- The console checks badge files for each session separately.

### Security

- The pipe admits a peer only on the server's answer.
- Devices pair with one-time codes, and sessions scope by host.
- A launch code is refused as a bearer token.
- A stored device token goes only to the computer that issued it.
- A blank reload keeps the running keys. A later empty list revokes them.
- The allow file is left alone when no key was dropped.

## [0.2.0] - 2026-12-14

This release changes the phone pairing protocol. Update the Mac app and the
phone app together. Existing pairings must scan a new code once.

### Added

- The HTTP API now requires an owner or device credential on every sensitive route, including event streams. Browser sessions use an HttpOnly, SameSite=Strict cookie exchanged from a one-time launch code.
- Phone pairing uses a random, single-use, ten minute code. Enrollment binds the authenticated Iroh peer to a device token. Devices can be revoked individually or all at once, and revocation closes their live connections.
- The server records an audit trail of authentication, administration, enrollment, revocation and delivery outcomes without payloads.
- The phone WebView is restricted to the exact application origin, with debugging and backup disabled.

### Changed

- Breaking: the pipe protocol and ALPN changed. An older phone cannot connect to the new server, and an older server cannot serve the new phone.
- An empty `connect.allow` list now denies every peer. Previously it accepted every peer.
- The state directory is tightened to `0700`. New private files hold the owner token, device hashes, the revocation list, the effective allowlist and the audit log.
- File previews no longer include `/tmp` or the source checkout by default. Add `[safety] extra_roots` for paths outside the session workspace.
- Terminal targets are checked against host, pane, agent PID and process start time. Offline rows cannot drive live operations. A permission prompt that appears during delivery leaves the message in the draft and returns an unconfirmed result.

### Fixed

- Identical queued messages retain their order and are not collapsed.
- A malformed or oversized transcript record cannot grow memory without bound.
- Multiple event streams share one wake clock instead of each running a timer.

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
