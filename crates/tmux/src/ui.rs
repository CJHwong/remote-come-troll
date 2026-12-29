use crate::{
    Options,
    model::{self, Entry},
};
use crossterm::{
    cursor::{Hide, MoveTo, Show},
    event::{
        self, DisableMouseCapture, EnableMouseCapture, Event, KeyCode, KeyEventKind, KeyModifiers,
        MouseButton, MouseEventKind,
    },
    execute, queue,
    style::{
        Attribute, Color, Print, ResetColor, SetAttribute, SetBackgroundColor, SetForegroundColor,
    },
    terminal::{
        self, Clear, ClearType, DisableLineWrap, EnterAlternateScreen, LeaveAlternateScreen,
    },
};
use std::{
    collections::HashSet,
    io::{self, Write},
    sync::mpsc::{Receiver, Sender},
    time::Duration,
};
use unicode_width::{UnicodeWidthChar, UnicodeWidthStr};

const PADDING: u16 = 2;

pub(crate) struct Terminal;
impl Terminal {
    pub(crate) fn open() -> io::Result<Self> {
        terminal::enable_raw_mode()?;
        let guard = Self;
        execute!(io::stdout(), EnterAlternateScreen, Hide, EnableMouseCapture)?;
        Ok(guard)
    }
}
impl Drop for Terminal {
    fn drop(&mut self) {
        if let Err(failure) = execute!(
            io::stdout(),
            ResetColor,
            SetAttribute(Attribute::Reset),
            DisableMouseCapture,
            Show,
            LeaveAlternateScreen
        ) {
            eprintln!("Cannot restore terminal display: {failure}");
        }
        if let Err(failure) = terminal::disable_raw_mode() {
            eprintln!("Cannot restore terminal input: {failure}");
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum DropTarget {
    Row(usize),
    NewWindow,
}

#[derive(Clone)]
struct Drag {
    source: Entry,
    // The row under the pointer, even when the drop is refused.
    hover: Option<DropTarget>,
    target: Option<DropTarget>,
    cancelled: bool,
    window_grip: bool,
}

#[derive(Debug, PartialEq, Eq)]
enum Move {
    Pane { pane: String },
    Window { window: String },
    Join { window: String },
    Break,
}

enum SelectionAnchor {
    Pane(String),
    Window(String),
}

/// A window row is a header or a single pane window. A child row moves a pane.
/// A pane can swap inside its window, join another window, or break into a new
/// window from the `+ New` drop zone.
fn drop_action(
    source: &Entry,
    target: Option<&Entry>,
    new_window: bool,
    window_grip: bool,
    target_full: bool,
) -> Option<Move> {
    if new_window {
        return (source.child && !source.group).then_some(Move::Break);
    }
    let target = target?;
    if source.group {
        return (source.window != target.window).then(|| Move::Window {
            window: target.window.clone(),
        });
    }
    if source.child {
        if source.window != target.window {
            return (!target_full).then(|| Move::Join {
                window: target.window.clone(),
            });
        }
        return (!target.group && target.child && source.pane != target.pane).then(|| Move::Pane {
            pane: target.pane.clone(),
        });
    }
    // A window with one content pane has no child row. Its index is the window
    // handle and its body is the pane, so both moves stay available.
    if source.window == target.window {
        return None;
    }
    if window_grip {
        Some(Move::Window {
            window: target.window.clone(),
        })
    } else if target_full {
        None
    } else {
        Some(Move::Join {
            window: target.window.clone(),
        })
    }
}

/// Name the move a release would make. With no valid target, name the handle
/// in use, so the two zones of a single pane row stay visible during a drag.
fn drag_hint(drag: &Drag, target: Option<&Entry>, target_full: bool) -> String {
    let new_window = drag.target == Some(DropTarget::NewWindow);
    let joining = !drag.source.group
        && !drag.window_grip
        && target.is_some_and(|target| target.window != drag.source.window);
    if joining && target_full {
        return "Four panes max".into();
    }
    match drop_action(
        &drag.source,
        target,
        new_window,
        drag.window_grip,
        target_full,
    ) {
        Some(Move::Window { .. }) => {
            format!("Reorder to {}", target.map_or(0, |entry| entry.index))
        }
        Some(Move::Join { .. }) => format!("Join to {}", target.map_or(0, |entry| entry.index)),
        Some(Move::Pane { .. }) => "Swap panes".into(),
        Some(Move::Break) => "Break to new window".into(),
        None if drag.source.group || drag.window_grip => "Move window".into(),
        None => "Move pane".into(),
    }
}

#[derive(Default)]
struct View {
    entries: Vec<Entry>,
    query: String,
    selected: usize,
    search: bool,
    help: bool,
    details: bool,
    error: String,
    live: bool,
    overlay: bool,
    press: Option<Entry>,
    press_grip: bool,
    press_action: Option<&'static str>,
    drag: Option<Drag>,
    reordered: bool,
    navigated: bool,
    collapsed: HashSet<String>,
}

impl View {
    fn can_recover(&self) -> bool {
        self.entries.iter().any(|entry| entry.recovery_available)
    }
    fn footer_rows(&self) -> u16 {
        3 + u16::from(self.can_recover())
    }
    fn list_start(&self) -> u16 {
        if self.live { 2 } else { 3 }
    }
    fn matches(&self) -> Vec<&Entry> {
        self.entries
            .iter()
            .filter(|entry| model::matches(entry, &self.query))
            .filter(|entry| {
                !(entry.child && !entry.group && self.collapsed.contains(&entry.window))
            })
            .collect()
    }

    /// The entry list is the snapshot at the last refresh. The live check in
    /// `model::join_pane` guards a race with a native split.
    fn window_full(&self, window: &str) -> bool {
        self.entries
            .iter()
            .filter(|entry| entry.window == window && !entry.group)
            .count()
            >= model::MAX_CONTENT_PANES
    }

    /// Fold or unfold a multi-pane window. A hidden selected child moves the
    /// selection to its header.
    fn toggle_collapse(&mut self, window: &str) {
        let was_child = self
            .matches()
            .get(self.selected)
            .is_some_and(|entry| entry.child && entry.window == window);
        let collapsing = !self.collapsed.remove(window);
        if collapsing {
            self.collapsed.insert(window.to_owned());
        }
        if collapsing
            && was_child
            && let Some(index) = self
                .matches()
                .iter()
                .position(|entry| entry.group && entry.window == window)
        {
            self.selected = index;
        }
    }

    fn move_selection(&mut self, movement: i32) {
        let last = self.matches().len().saturating_sub(1);
        self.selected = self
            .selected
            .saturating_add_signed(movement as isize)
            .min(last);
    }

    fn update(&mut self, entries: Vec<Entry>) -> bool {
        // An exit hook selects adjacent content. Do not flash the first row meanwhile.
        if self.live && !self.entries.is_empty() && !entries.iter().any(|entry| entry.active) {
            return false;
        }
        let entries = if self.search {
            entries
        } else {
            model::grouped(entries)
        };
        if entries == self.entries {
            return false;
        }
        let previous_active = self
            .entries
            .iter()
            .find(|entry| entry.active && !entry.group)
            .map(|entry| entry.pane.clone());
        let new_active = entries
            .iter()
            .find(|entry| entry.active && !entry.group)
            .map(|entry| entry.pane.clone());
        let previous = self.matches().get(self.selected).map(|entry| {
            if entry.group {
                SelectionAnchor::Window(entry.window.clone())
            } else {
                SelectionAnchor::Pane(entry.pane.clone())
            }
        });
        self.entries = entries;
        let grouped = self
            .entries
            .iter()
            .filter(|entry| entry.group)
            .map(|entry| entry.window.clone())
            .collect::<HashSet<_>>();
        self.collapsed.retain(|window| grouped.contains(window));
        let matches = self.matches();
        let previous = if previous_active != new_active {
            new_active.map(SelectionAnchor::Pane)
        } else {
            previous
        };
        self.selected = previous
            .and_then(|anchor| match anchor {
                SelectionAnchor::Pane(pane) => matches
                    .iter()
                    .position(|entry| entry.pane == pane && !entry.group),
                SelectionAnchor::Window(window) => matches
                    .iter()
                    .position(|entry| entry.group && entry.window == window),
            })
            .unwrap_or_else(|| {
                matches
                    .iter()
                    .position(|entry| entry.active && !entry.group)
                    .unwrap_or(0)
            });
        true
    }
}

pub fn clip(text: &str, columns: usize) -> String {
    let mut width = 0;
    text.chars()
        .filter(|letter| !letter.is_control())
        .take_while(|letter| {
            width += letter.width().unwrap_or(0);
            width <= columns
        })
        .collect()
}

/// The folder with the waiting time at the right edge. The folder gives way.
fn folder_line(folder: &str, waited: &str, columns: usize) -> String {
    let room = columns.saturating_sub(waited.width() + 1);
    if waited.is_empty() || room == 0 {
        return clip(folder, columns);
    }
    let folder = clip(folder, room);
    let gap = columns - waited.width() - folder.width();
    format!("{folder}{}{waited}", " ".repeat(gap))
}

fn line(buffer: &mut Vec<u8>, row: u16, text: &str, width: u16) -> io::Result<()> {
    styled_line(buffer, row, text, width, Attribute::Reset)
}

fn styled_line(
    buffer: &mut Vec<u8>,
    row: u16,
    text: &str,
    width: u16,
    style: Attribute,
) -> io::Result<()> {
    queue!(
        buffer,
        MoveTo(PADDING, row),
        SetAttribute(Attribute::Reset),
        ResetColor,
        Clear(ClearType::CurrentLine),
        SetAttribute(style),
        Print(clip(text, width.saturating_sub(PADDING + 1) as usize))
    )
}

fn dot_column(entry: &Entry) -> u16 {
    PADDING
        + if entry.child {
            2
        } else {
            entry.index.to_string().len() as u16 + 1
        }
}

fn status_color(state: &str, _unread: bool) -> Option<u8> {
    match state {
        "working" => Some(78),
        "waiting" => Some(220),
        "done" => Some(203),
        "failed" => Some(208),
        "idle" => Some(75),
        "interrupted" => Some(141),
        "closed" => Some(244),
        _ => None,
    }
}

/// The color says how the agent is. The shape says that its background task still runs.
fn status_sign(entry: &Entry) -> char {
    match entry.state.as_str() {
        "waiting" => '?',
        "working" => '●',
        _ if entry.tasks > 0 => '◌',
        _ => '●',
    }
}

/// The right side of the second line: the running tasks, then the time that an unread row waits.
fn row_note(entry: &Entry) -> String {
    let tasks = match entry.tasks {
        0 => String::new(),
        1 => "1 task".into(),
        count => format!("{count} tasks"),
    };
    let waited = if entry.unread { &entry.waited } else { "" };
    [tasks.as_str(), waited]
        .into_iter()
        .filter(|note| !note.is_empty())
        .collect::<Vec<_>>()
        .join(" ")
}

fn draw_entry(
    buffer: &mut Vec<u8>,
    entry: &Entry,
    selected: bool,
    target: bool,
    collapsed: bool,
    row: u16,
    width: u16,
) -> io::Result<()> {
    line(buffer, row, "", width)?;
    if selected {
        queue!(buffer, SetAttribute(Attribute::Reverse))?;
    }
    if entry.group {
        styled_line(
            buffer,
            row,
            &format!("{}  {}", entry.index, entry.title),
            width,
            Attribute::Bold,
        )?;
        queue!(
            buffer,
            MoveTo(0, row),
            SetAttribute(Attribute::Bold),
            Print(if collapsed { "▸" } else { "▾" }),
            SetAttribute(Attribute::Reset)
        )?;
    } else {
        let prefix = if entry.child {
            "    ".into()
        } else {
            format!("{}   ", entry.index)
        };
        let title = format!(
            "{prefix}{}{}",
            if entry.unread { "* " } else { "" },
            entry.title
        );
        let title = clip(&title, width.saturating_sub(PADDING + 1) as usize);
        queue!(
            buffer,
            Print(format!(
                "{}{}",
                title,
                " ".repeat(
                    (width.saturating_sub(PADDING + 1) as usize).saturating_sub(title.width())
                )
            ))
        )?;
        if let Some(color) = status_color(&entry.state, entry.unread) {
            queue!(buffer, MoveTo(dot_column(entry), row))?;
            if selected {
                queue!(
                    buffer,
                    SetForegroundColor(Color::Reset),
                    SetBackgroundColor(Color::AnsiValue(color))
                )?;
            } else {
                queue!(buffer, SetForegroundColor(Color::AnsiValue(color)))?;
            }
            queue!(buffer, Print(status_sign(entry)))?;
        }
        let indent = if entry.child {
            4
        } else {
            entry.index.to_string().len() + 3
        };
        let columns = (width.saturating_sub(PADDING + 1) as usize).saturating_sub(indent);
        styled_line(
            buffer,
            row + 1,
            &format!(
                "{}{}",
                " ".repeat(indent),
                folder_line(&entry.folder, &row_note(entry), columns)
            ),
            width,
            Attribute::Dim,
        )?;
    }
    if target {
        queue!(
            buffer,
            MoveTo(1, row),
            SetAttribute(Attribute::Bold),
            SetForegroundColor(Color::White),
            Print("↕"),
            ResetColor,
            SetAttribute(Attribute::Reset)
        )?;
    }
    Ok(())
}

fn draw(view: &View) -> io::Result<()> {
    let (width, height) = terminal::size()?;
    io::stdout().write_all(&frame(view, width, height)?)?;
    io::stdout().flush()
}

pub(crate) struct SharedView(View);

impl SharedView {
    pub fn new() -> Self {
        Self(View {
            live: true,
            ..View::default()
        })
    }

    pub fn refresh(&mut self, entries: Vec<Entry>) {
        self.0.update(entries);
    }

    pub fn frame(&self, width: u16, height: u16) -> io::Result<Vec<u8>> {
        frame(&self.0, width, height)
    }

    pub fn input(&mut self, options: &Options, event: Event, size: (u16, u16)) -> io::Result<bool> {
        match event {
            Event::Mouse(event) => {
                mouse_at(&mut self.0, options, event, size)?;
            }
            Event::Key(event) => {
                key(&mut self.0, options, event)?;
            }
            _ => {}
        }
        let navigated = std::mem::take(&mut self.0.navigated);
        Ok(std::mem::take(&mut self.0.reordered) || navigated)
    }

    pub fn pressed_entry(&self) -> Option<Entry> {
        self.0.press.clone()
    }

    /// A press on a row will select it on release. The destination sidebar is
    /// not on screen yet, so it can show that row now and the window switch
    /// lands on the right frame instead of the previous window's highlight.
    pub fn predict(&mut self, entry: &Entry) -> bool {
        let matches = self.0.matches();
        let index = matches
            .iter()
            .position(|current| !current.group && current.pane == entry.pane)
            .or_else(|| {
                matches
                    .iter()
                    .position(|current| current.group && current.window == entry.window)
            });
        let Some(index) = index else {
            return false;
        };
        if self.0.selected == index {
            return false;
        }
        self.0.selected = index;
        true
    }

    pub fn cancel_drag(&mut self) {
        self.0.press = None;
        self.0.press_action = None;
        self.0.drag = None;
    }
}

/// The shared renderer injects each frame into the pane, and a terminal resize
/// reaches the pane before the frame for its new size. These modes decide how
/// tmux treats the old frame meanwhile:
/// - The alternate screen stops tmux from reflowing it. A reflow splits every
///   row that is wider than the narrower pane onto the next row.
/// - Line wrap off clips a write past the right edge instead of wrapping it.
/// - A cursor on the top row makes tmux drop rows from the bottom when the
///   pane gets shorter. With the cursor on a lower row, the header goes first.
fn frame(view: &View, width: u16, height: u16) -> io::Result<Vec<u8>> {
    let mut buffer = Vec::new();
    queue!(buffer, EnterAlternateScreen, DisableLineWrap, Hide)?;
    draw_frame(&mut buffer, view, width, height)?;
    queue!(buffer, MoveTo(0, 0))?;
    Ok(buffer)
}

fn draw_frame(buffer: &mut Vec<u8>, view: &View, width: u16, height: u16) -> io::Result<()> {
    queue!(
        buffer,
        ResetColor,
        SetAttribute(Attribute::Reset),
        MoveTo(0, 0),
        Clear(ClearType::All)
    )?;
    if width < 7 || height < 8 {
        queue!(
            buffer,
            MoveTo(width.saturating_sub(1) / 2, height.saturating_sub(1) / 2),
            SetAttribute(Attribute::Bold),
            SetForegroundColor(Color::White),
            Print("▶")
        )?;
        queue!(buffer, ResetColor, SetAttribute(Attribute::Reset))?;
        return Ok(());
    }
    let matches = view.matches();
    let drop_target = view.drag.as_ref().and_then(|drag| drag.target);
    if view.live {
        styled_line(buffer, 0, "+ New  Split  Rename", width, Attribute::Dim)?;
        if drop_target == Some(DropTarget::NewWindow) {
            queue!(
                buffer,
                MoveTo(PADDING, 0),
                SetAttribute(Attribute::Reverse),
                Print("+ New"),
                SetAttribute(Attribute::Reset)
            )?;
        }
    } else {
        let heading = if view.search {
            format!("/ {}", view.query)
        } else {
            "FIND WINDOW OR PANE".into()
        };
        styled_line(buffer, 0, &heading, width, Attribute::Bold)?;
        styled_line(buffer, 1, "Arrows: Select a pane", width, Attribute::Dim)?;
    }
    let shown = visible(view, height);
    let (above, below) = overflow(&shown, matches.len());
    for (index, entry, row) in shown {
        draw_entry(
            buffer,
            entry,
            index == view.selected,
            matches!(drop_target, Some(DropTarget::Row(target)) if target == index),
            view.collapsed.contains(&entry.window),
            row,
            width,
        )?;
    }
    if view.help {
        draw_help(buffer, width, height)?;
    }
    if view.details {
        draw_details(buffer, matches.get(view.selected).copied(), width, height)?;
    }
    if view.live {
        if above {
            styled_line(buffer, 1, "▲ More above", width, Attribute::Bold)?;
        }
        if below {
            styled_line(
                buffer,
                height - view.footer_rows() - 1,
                "▼ More below",
                width,
                Attribute::Bold,
            )?;
        }
        if !view.error.is_empty() {
            line(buffer, height - view.footer_rows() - 2, &view.error, width)?;
        }
        if view.can_recover() {
            styled_line(buffer, height - 4, "Recover", width, Attribute::Dim)?;
        }
        styled_line(
            buffer,
            height - 3,
            "Search     Ctrl+b /",
            width,
            Attribute::Dim,
        )?;
        styled_line(buffer, height - 2, "Actions    F1", width, Attribute::Dim)?;
        let hint = view
            .drag
            .as_ref()
            .filter(|drag| !drag.cancelled)
            .map(|drag| {
                let target = match drag.hover {
                    Some(DropTarget::Row(index)) => matches.get(index).copied(),
                    _ => None,
                };
                let full = target.is_some_and(|entry| view.window_full(&entry.window));
                drag_hint(drag, target, full)
            });
        match hint {
            Some(hint) => styled_line(buffer, height - 1, &hint, width, Attribute::Bold)?,
            None => styled_line(
                buffer,
                height - 1,
                if view.overlay {
                    "Esc: Close overlay"
                } else {
                    "Shortcuts  Ctrl+b ?"
                },
                width,
                Attribute::Dim,
            )?,
        }
    } else {
        line(buffer, height - 2, &view.error, width)?;
        line(
            buffer,
            height - 1,
            "F1: Help  /: Search  Enter: Select  Esc: Close",
            width,
        )?;
    }
    Ok(())
}

fn draw_help(buffer: &mut Vec<u8>, width: u16, height: u16) -> io::Result<()> {
    let help = [
        "SHORTCUTS",
        "Arrows / wheel: Move",
        "Enter / click: Select pane",
        "/: Search title, folder, command",
        "f / right-click: Full details",
        "F1: Close this help",
        "Esc: Close view",
        "F1: Pane controls and full command",
    ];
    for (index, text) in help
        .iter()
        .take(height.saturating_sub(4) as usize)
        .enumerate()
    {
        line(buffer, index as u16 + 2, text, width)?;
    }
    Ok(())
}

fn draw_details(
    buffer: &mut Vec<u8>,
    entry: Option<&Entry>,
    width: u16,
    height: u16,
) -> io::Result<()> {
    let Some(entry) = entry else { return Ok(()) };
    let text = format!(
        "Title: {}\nFolder: {}\nCommand: {}",
        entry.title, entry.folder, entry.command
    );
    for (index, text) in text
        .lines()
        .take(height.saturating_sub(5) as usize)
        .enumerate()
    {
        line(buffer, index as u16 + 3, text, width)?;
    }
    Ok(())
}

fn invoke(options: &Options, action: &str, entry: Option<&Entry>) -> io::Result<()> {
    if options.detached_actions {
        let options = options.clone();
        let entry = entry.cloned();
        let action = action.to_owned();
        std::thread::spawn(move || {
            let result = crate::actions::with_entry(
                &options,
                &action,
                entry.as_ref().map(|entry| entry.pane.as_str()),
                entry.as_ref(),
            );
            if let Err(error) = result {
                crate::runtime::log(&format!("Sidebar action: {error}"));
            }
        });
        return Ok(());
    }
    crate::actions::with_entry(
        options,
        action,
        entry.map(|entry| entry.pane.as_str()),
        entry,
    )
}

/// A folded window keeps one blank row below its header, so the next window
/// does not sit against it.
fn row_height(view: &View, entry: &Entry) -> u16 {
    match (entry.group, view.collapsed.contains(&entry.window)) {
        (true, true) => 2,
        (true, false) => 1,
        (false, _) => 3,
    }
}

fn hit_height(view: &View, entry: &Entry) -> u16 {
    match (entry.group, view.collapsed.contains(&entry.window)) {
        (true, true) => 2,
        (true, false) => 1,
        (false, _) => 2,
    }
}

fn visible(view: &View, height: u16) -> Vec<(usize, &Entry, u16)> {
    let entries = view.matches();
    let limit = height.saturating_sub(if view.live {
        view.footer_rows() + 1 + u16::from(!view.error.is_empty())
    } else {
        2
    });
    let capacity = limit.saturating_sub(view.list_start()).max(1);
    let mut offset = view.selected.min(entries.len().saturating_sub(1));
    let mut used = entries
        .get(offset)
        .map(|entry| row_height(view, entry))
        .unwrap_or(0);
    while offset > 0 && used + row_height(view, entries[offset - 1]) <= capacity {
        offset -= 1;
        used += row_height(view, entries[offset]);
    }
    let mut row = view.list_start();
    let mut result = Vec::new();
    for (index, entry) in entries.into_iter().enumerate().skip(offset) {
        let height = row_height(view, entry);
        if row + height > limit {
            break;
        }
        result.push((index, entry, row));
        row += height;
    }
    result
}
fn overflow(shown: &[(usize, &Entry, u16)], total: usize) -> (bool, bool) {
    let above = shown.first().is_some_and(|(index, _, _)| *index > 0);
    let below = shown
        .last()
        .map_or(total > 0, |(index, _, _)| index + 1 < total);
    (above, below)
}

fn mouse(view: &mut View, options: &Options, event: event::MouseEvent) -> io::Result<bool> {
    mouse_at(view, options, event, terminal::size()?)
}

fn mouse_at(
    view: &mut View,
    options: &Options,
    event: event::MouseEvent,
    (width, height): (u16, u16),
) -> io::Result<bool> {
    if view.live {
        return live_mouse(view, options, event, (width, height));
    }
    // A standalone view gets real terminal events. The press selects nothing and
    // the release selects, matching the shared sidebar.
    let mut event = event;
    if event.kind == MouseEventKind::Down(MouseButton::Left) {
        return Ok(false);
    }
    if event.kind == MouseEventKind::Up(MouseButton::Left) {
        event.kind = MouseEventKind::Down(MouseButton::Left);
    }
    match event.kind {
        MouseEventKind::ScrollDown | MouseEventKind::ScrollUp => {
            view.move_selection(if event.kind == MouseEventKind::ScrollDown {
                1
            } else {
                -1
            });
        }
        MouseEventKind::Down(button) => {
            let Some(index) = list_row_index(view, event.row, height) else {
                return Ok(false);
            };
            view.selected = index;
            if button == MouseButton::Right {
                view.details = true;
            }
            if button == MouseButton::Left {
                return choose(view, options);
            }
        }
        _ => {}
    }
    Ok(false)
}

fn live_mouse(
    view: &mut View,
    options: &Options,
    event: event::MouseEvent,
    (width, height): (u16, u16),
) -> io::Result<bool> {
    match event.kind {
        MouseEventKind::Drag(MouseButton::Left) => drag_motion(view, event, height),
        MouseEventKind::Up(MouseButton::Left) if view.drag.is_some() => {
            drag_drop(view, options, event, height)
        }
        MouseEventKind::Up(MouseButton::Left) => {
            if let Some(action) = view.press_action.take() {
                let active = view
                    .entries
                    .iter()
                    .find(|entry| entry.active && !entry.group);
                invoke(options, action, active)?;
                return Ok(false);
            }
            let Some(pressed) = view.press.take() else {
                return Ok(false);
            };
            model::select(&options.socket, &pressed)?;
            view.navigated = true;
            Ok(false)
        }
        MouseEventKind::Down(MouseButton::Left) => {
            live_press(view, options, event, (width, height))
        }
        MouseEventKind::Up(MouseButton::Right) => live_menu(view, options, event, height),
        MouseEventKind::ScrollDown | MouseEventKind::ScrollUp => {
            let before = view.selected;
            view.move_selection(if event.kind == MouseEventKind::ScrollDown {
                1
            } else {
                -1
            });
            // A trackpad keeps sending ticks after the first or last row. Each
            // select of the pane that is already active costs a tmux call and a
            // full refresh of every rail.
            let at_edge = view.selected == before
                && view
                    .matches()
                    .get(before)
                    .is_some_and(|entry| entry.active && !entry.group);
            if at_edge {
                return Ok(false);
            }
            choose(view, options)
        }
        _ => Ok(false),
    }
}

fn live_press(
    view: &mut View,
    options: &Options,
    event: event::MouseEvent,
    (width, height): (u16, u16),
) -> io::Result<bool> {
    view.press = None;
    view.press_grip = false;
    view.press_action = None;
    if let Some(window) = collapse_target(view, event.row, event.column, height) {
        view.toggle_collapse(&window);
        return Ok(false);
    }
    if let Some(index) = ack_target(view, event.row, event.column, height) {
        let entry = view.matches().get(index).copied().cloned();
        if let Some(entry) = entry {
            model::ack(&options.socket, &entry)?;
            crate::share_acknowledgement(options, &entry);
            if let Some(current) = view
                .entries
                .iter_mut()
                .find(|current| current.pane == entry.pane && !current.group)
            {
                current.unread = false;
                if current.state == "done" {
                    current.state = "idle".into();
                }
            }
            return Ok(false);
        }
    }
    let active = view
        .entries
        .iter()
        .find(|entry| entry.active && !entry.group);
    let column = event.column.saturating_sub(PADDING);
    let action = if width < 7 {
        Some("expand")
    } else if event.row == 0 {
        Some(if column < 7 {
            "new"
        } else if column < 14 {
            "split"
        } else {
            "rename"
        })
    } else if view.can_recover() && event.row == height - 4 {
        Some("recover")
    } else if event.row == height - 3 {
        Some("search")
    } else if event.row == height - 2 {
        Some("menu")
    } else if event.row == height - 1 && !view.overlay {
        Some("keys")
    } else {
        None
    };
    if let Some(action) = action {
        if view.overlay {
            // A floating overlay gets no release, so it acts on the press.
            invoke(options, action, active)?;
        } else {
            view.press_action = Some(action);
        }
        return Ok(false);
    }
    if view.overlay {
        // A floating overlay gets no release, so it selects on the press.
        let chosen = list_row_index(view, event.row, height).and_then(|index| {
            view.matches()
                .get(index)
                .copied()
                .cloned()
                .map(|entry| (index, entry))
        });
        if let Some((index, entry)) = chosen {
            view.selected = index;
            model::select(&options.socket, &entry)?;
            view.navigated = true;
        }
        return Ok(false);
    }
    let pressed = list_row_index(view, event.row, height).and_then(|index| {
        view.matches()
            .get(index)
            .copied()
            .map(|entry| (index, entry.clone()))
    });
    if let Some((index, entry)) = pressed {
        view.selected = index;
        view.press_grip = !entry.child
            && (entry.group || usize::from(event.column) < entry.index.to_string().len() + 3);
        view.press = Some(entry);
    }
    Ok(false)
}

fn live_menu(
    view: &mut View,
    options: &Options,
    event: event::MouseEvent,
    height: u16,
) -> io::Result<bool> {
    if view.drag.is_some() {
        return Ok(false);
    }
    view.press = None;
    view.press_grip = false;
    view.press_action = None;
    if let Some(index) = list_row_index(view, event.row, height) {
        view.selected = index;
        invoke(options, "menu", view.matches().get(index).copied())?;
    }
    Ok(false)
}

fn drag_motion(view: &mut View, event: event::MouseEvent, height: u16) -> io::Result<bool> {
    if view.overlay {
        return Ok(false);
    }
    view.press_action = None;
    if view.drag.is_none() {
        let Some(source) = view.press.take() else {
            return Ok(false);
        };
        view.drag = Some(Drag {
            source,
            hover: None,
            target: None,
            cancelled: false,
            window_grip: view.press_grip,
        });
    }
    update_drag_target(view, event.row, event.column, height);
    Ok(false)
}

fn update_drag_target(view: &mut View, row: u16, column: u16, height: u16) {
    let (source, window_grip) = match view.drag.as_ref() {
        Some(drag) if !drag.cancelled => (drag.source.clone(), drag.window_grip),
        _ => return,
    };
    let target = drop_target(view, row, column, height);
    let valid = match target {
        Some(DropTarget::NewWindow) => {
            drop_action(&source, None, true, window_grip, false).is_some()
        }
        Some(DropTarget::Row(index)) => view.matches().get(index).copied().is_some_and(|target| {
            drop_action(
                &source,
                Some(target),
                false,
                window_grip,
                view.window_full(&target.window),
            )
            .is_some()
        }),
        None => false,
    };
    if let Some(drag) = view.drag.as_mut() {
        drag.hover = target;
        drag.target = target.filter(|_| valid);
    }
}

fn drag_drop(
    view: &mut View,
    options: &Options,
    event: event::MouseEvent,
    height: u16,
) -> io::Result<bool> {
    let Some(drag) = view.drag.take() else {
        return Ok(false);
    };
    view.press = None;
    if drag.cancelled {
        return Ok(false);
    }
    let action = match drop_target(view, event.row, event.column, height) {
        Some(DropTarget::NewWindow) => {
            drop_action(&drag.source, None, true, drag.window_grip, false)
        }
        Some(DropTarget::Row(index)) => {
            let matches = view.matches();
            matches.get(index).copied().and_then(|target| {
                drop_action(
                    &drag.source,
                    Some(target),
                    false,
                    drag.window_grip,
                    view.window_full(&target.window),
                )
            })
        }
        None => None,
    };
    let Some(action) = action else {
        // A press that never produced a drop still selects its row.
        model::select(&options.socket, &drag.source)?;
        view.navigated = true;
        return Ok(false);
    };
    match action {
        Move::Pane { pane } => {
            model::swap_pane(&options.socket, &drag.source.pane, &pane)?;
        }
        Move::Window { window } => {
            model::reorder_window(
                &options.socket,
                &options.session,
                &drag.source.window,
                &window,
            )?;
        }
        Move::Join { window } => {
            view.collapsed.remove(&window);
            model::join_pane(&options.socket, &drag.source.pane, &window)?;
            prepare_empty_source(options, &drag.source.window);
        }
        Move::Break => {
            let window = model::break_pane(&options.socket, &drag.source.pane)?;
            prepare_broken_window(options, &drag.source.pane, &window);
        }
    }
    view.reordered = true;
    Ok(false)
}

/// A join can take a window's only content pane, and that window then holds
/// only its sidebar. Close it with the normal ensure pass instead of leaving a
/// rail-only window until some later hook runs.
fn prepare_empty_source(options: &Options, window: &str) {
    if !model::content_panes(&options.socket, window).is_ok_and(|count| count == 0) {
        return;
    }
    let options = options.clone();
    std::thread::spawn(move || {
        if let Err(error) = crate::actions::with_entry(&options, "ensure", None, None) {
            crate::runtime::log(&format!("Sidebar join: {error}"));
        }
    });
}

/// A broken pane lands in a window with no sidebar, because `break-pane`
/// fires no new-window hook. Create the rail first, then focus the pane, so
/// the window never paints without it and the drop lands on the dragged pane.
fn prepare_broken_window(options: &Options, pane: &str, window: &str) {
    let options = options.clone();
    let pane = pane.to_owned();
    let window = window.to_owned();
    std::thread::spawn(move || {
        let result = (|| {
            crate::actions::with_entry(&options, "prepare", None, None)?;
            model::focus_pane(&options.socket, &pane, &window)
        })();
        if let Err(error) = result {
            crate::runtime::log(&format!("Sidebar break: {error}"));
        }
    });
}

fn drop_target(view: &View, row: u16, column: u16, height: u16) -> Option<DropTarget> {
    if row == 0 && column.saturating_sub(PADDING) < 7 {
        return Some(DropTarget::NewWindow);
    }
    list_row_index(view, row, height).map(DropTarget::Row)
}

fn list_row_index(view: &View, row: u16, height: u16) -> Option<usize> {
    if row < view.list_start() || row >= height.saturating_sub(if view.live { 4 } else { 2 }) {
        return None;
    }
    visible(view, height)
        .into_iter()
        .find(|(_, entry, top)| row >= *top && row < *top + hit_height(view, entry))
        .map(|(index, _, _)| index)
}

fn collapse_target(view: &View, row: u16, column: u16, height: u16) -> Option<String> {
    if !view.live || column >= PADDING {
        return None;
    }
    let index = list_row_index(view, row, height)?;
    let entries = view.matches();
    let entry = entries.get(index)?;
    entry.group.then(|| entry.window.clone())
}

fn ack_target(view: &View, row: u16, column: u16, height: u16) -> Option<usize> {
    if !view.live {
        return None;
    }
    let index = list_row_index(view, row, height)?;
    let entries = view.matches();
    let entry = entries.get(index)?;
    if entry.group
        || entry.state == "waiting"
        || !entry.unread
        || status_color(&entry.state, entry.unread).is_none()
    {
        return None;
    }
    (column.abs_diff(dot_column(entry)) <= 1).then_some(index)
}

fn choose(view: &mut View, options: &Options) -> io::Result<bool> {
    let entry = view.matches().get(view.selected).copied().cloned();
    if let Some(entry) = entry {
        model::select(&options.socket, &entry)?;
        view.navigated = true;
        return Ok(options.action == "search-ui" || options.action == "overlay");
    }
    Ok(false)
}

fn key(view: &mut View, options: &Options, key: event::KeyEvent) -> io::Result<bool> {
    if key.kind == KeyEventKind::Release {
        return Ok(false);
    }
    match key.code {
        KeyCode::Esc | KeyCode::Char('q') if view.overlay => {
            let entry = view
                .entries
                .iter()
                .find(|entry| entry.active && !entry.group)
                .cloned();
            if let Some(entry) = entry {
                model::select(&options.socket, &entry)?;
                view.navigated = true;
            }
            return Ok(true);
        }
        KeyCode::Esc if view.drag.is_some() => {
            if let Some(drag) = view.drag.as_mut() {
                drag.cancelled = true;
                drag.target = None;
            }
            view.press = None;
            view.press_action = None;
        }
        KeyCode::Esc if view.live => {
            let entry = view
                .entries
                .iter()
                .find(|entry| entry.active && !entry.group)
                .cloned();
            if let Some(entry) = entry {
                model::select(&options.socket, &entry)?;
                view.navigated = true;
            }
        }
        KeyCode::Esc => return Ok(true),
        KeyCode::Char('c') if key.modifiers.contains(KeyModifiers::CONTROL) => return Ok(true),
        KeyCode::F(1) if view.live => invoke(
            options,
            "menu",
            view.entries
                .iter()
                .find(|entry| entry.active && !entry.group),
        )?,
        KeyCode::F(1) => view.help = !view.help,
        KeyCode::Down => view.move_selection(1),
        KeyCode::Up => view.move_selection(-1),
        KeyCode::Enter => return choose(view, options),
        KeyCode::Backspace if view.search => {
            view.query.pop();
            view.selected = 0;
        }
        KeyCode::Char('/') if view.live => invoke(
            options,
            "search",
            view.entries
                .iter()
                .find(|entry| entry.active && !entry.group),
        )?,
        KeyCode::Char('/') if !view.search => {
            view.search = true;
            view.selected = 0;
        }
        KeyCode::Char(letter) if view.search => {
            view.query.push(letter);
            view.selected = 0;
        }
        KeyCode::Char('f') => view.details = !view.details,
        _ => {}
    }
    Ok(false)
}

pub fn run(
    options: &Options,
    receiver: Receiver<Result<Vec<Entry>, String>>,
    wake: Sender<()>,
) -> io::Result<()> {
    let _terminal = Terminal::open()?;
    let mut view = View {
        search: options.action == "search-ui",
        live: options.action != "search-ui",
        overlay: options.action == "overlay",
        ..View::default()
    };
    if let Ok(initial) = receiver.try_recv() {
        match initial {
            Ok(entries) => {
                view.update(entries);
            }
            Err(error) => view.error = error,
        }
    }
    draw(&view)?;
    let mut docking = std::time::Instant::now();
    let mut dirty = false;
    let mut frame = std::time::Instant::now();
    loop {
        if view.overlay && docking.elapsed() >= Duration::from_millis(150) {
            docking = std::time::Instant::now();
            let width = model::tmux(
                &options.socket,
                &[
                    "display-message",
                    "-p",
                    "-t",
                    options.pane.as_deref().unwrap_or(&options.session),
                    "#{window_width}",
                ],
            )?;
            if width.parse::<u16>().unwrap_or(0) >= 100 {
                if let Some(entry) = view
                    .entries
                    .iter()
                    .find(|entry| entry.active && !entry.group)
                {
                    model::select(&options.socket, entry)?;
                }
                return Ok(());
            }
        }
        let mut changed = false;
        while let Ok(result) = receiver.try_recv() {
            match result {
                Ok(entries) => {
                    changed |= view.update(entries);
                }
                Err(failure) => {
                    view.error = failure;
                    changed = true;
                }
            }
        }
        if event::poll(Duration::from_millis(10))? {
            let input = event::read()?;
            // A mouse event forwarded by tmux can split after its leading
            // Escape. The rest of the SGR sequence follows at once, so a real
            // Escape is the only one that has no input behind it.
            let fragment = options.action == "overlay"
                && matches!(&input, Event::Key(key) if key.code == KeyCode::Esc)
                && event::poll(Duration::from_millis(10))?;
            if fragment {
                while event::poll(Duration::ZERO)? {
                    let _ = event::read()?;
                }
            }
            let outcome = if fragment {
                Ok(false)
            } else {
                match input {
                    Event::Key(event) if matches!(event.code, KeyCode::F(12) | KeyCode::F(24)) => {
                        if wake.send(()).is_err() {
                            return Err(io::Error::other("Sidebar refresh worker exited"));
                        }
                        Ok(false)
                    }
                    Event::Key(event) => key(&mut view, options, event),
                    Event::Mouse(event) => mouse(&mut view, options, event),
                    _ => Ok(false),
                }
            };
            let exit = match outcome {
                Ok(exit) => exit,
                Err(failure) => {
                    view.error = failure.to_string();
                    false
                }
            };
            if exit {
                return Ok(());
            }
            changed = true;
        }
        dirty |= changed;
        if dirty && (frame.elapsed() >= Duration::from_millis(16) || !event::poll(Duration::ZERO)?)
        {
            draw(&view)?;
            dirty = false;
            frame = std::time::Instant::now();
        }
    }
}

pub fn text_frame(heading: &str, lines: &[String], footer: &str) -> io::Result<()> {
    let (width, height) = terminal::size()?;
    let mut buffer = Vec::new();
    queue!(buffer, MoveTo(0, 0), Clear(ClearType::All))?;
    styled_line(&mut buffer, 0, heading, width, Attribute::Bold)?;
    for (index, text) in lines
        .iter()
        .take(height.saturating_sub(2) as usize)
        .enumerate()
    {
        line(&mut buffer, index as u16 + 1, text, width)?;
    }
    if height > 1 {
        styled_line(&mut buffer, height - 1, footer, width, Attribute::Dim)?;
    }
    io::stdout().write_all(&buffer)?;
    io::stdout().flush()
}

pub fn pager(heading: &str, text: String) -> io::Result<()> {
    let _terminal = Terminal::open()?;
    let mut offset = 0usize;
    let mut dirty = true;
    let mut wrapped_width = 0;
    let mut lines = Vec::new();
    let mut frame = std::time::Instant::now() - Duration::from_secs(1);
    loop {
        let (width, height) = terminal::size()?;
        let capacity = height.saturating_sub(2).max(1) as usize;
        if wrapped_width != width {
            lines = wrapped_lines(&text, width.saturating_sub(4).max(1) as usize);
            wrapped_width = width;
            dirty = true;
        }
        offset = offset.min(lines.len().saturating_sub(capacity));
        if dirty && (frame.elapsed() >= Duration::from_millis(16) || !event::poll(Duration::ZERO)?)
        {
            text_frame(
                heading,
                &lines
                    .iter()
                    .skip(offset)
                    .take(capacity)
                    .cloned()
                    .collect::<Vec<_>>(),
                &format!(
                    "{}-{}/{}  Arrows/wheel: Scroll  Esc/q: Close",
                    offset + 1,
                    (offset + capacity).min(lines.len()),
                    lines.len()
                ),
            )?;
            dirty = false;
            frame = std::time::Instant::now();
        }
        if !event::poll(Duration::from_millis(20))? {
            continue;
        }
        match event::read()? {
            Event::Key(key) if key.kind != KeyEventKind::Release => match key.code {
                KeyCode::Esc | KeyCode::Char('q') => return Ok(()),
                KeyCode::Down => offset = offset.saturating_add(1),
                KeyCode::Up => offset = offset.saturating_sub(1),
                KeyCode::PageDown => offset = offset.saturating_add(capacity),
                KeyCode::PageUp => offset = offset.saturating_sub(capacity),
                _ => {}
            },
            Event::Mouse(mouse) => match mouse.kind {
                MouseEventKind::ScrollDown => offset = offset.saturating_add(3),
                MouseEventKind::ScrollUp => offset = offset.saturating_sub(3),
                _ => {}
            },
            _ => {}
        }
        dirty = true;
    }
}

pub fn wrapped_lines(text: &str, width: usize) -> Vec<String> {
    text.lines()
        .flat_map(|line| wrapped_line(line, width))
        .collect()
}
fn wrapped_line(text: &str, width: usize) -> Vec<String> {
    let clean: String = text.chars().filter(|letter| !letter.is_control()).collect();
    if clean.is_empty() {
        return vec![String::new()];
    }
    let mut result = Vec::new();
    let mut remaining = clean.as_str();
    while !remaining.is_empty() {
        let part = clip(remaining, width.max(1));
        if part.is_empty() {
            break;
        }
        let length = part.len();
        result.push(part);
        remaining = &remaining[length..];
    }
    result
}

#[cfg(test)]
mod tests {
    #[test]
    fn shared_frame_draws_content_and_handles_narrow_panes() {
        let entries = vec![crate::model::Entry {
            window: "@0".into(),
            pane: "%0".into(),
            title: "Shared probe".into(),
            folder: "example".into(),
            active: true,
            ..Default::default()
        }];
        let mut view = super::SharedView::new();
        view.refresh(entries);
        let frame = view.frame(28, 40).unwrap();
        let text = String::from_utf8(frame).unwrap();
        assert!(text.contains("Shared probe"));
        assert!(text.contains("example"));
        let narrow = view.frame(3, 40).unwrap();
        assert!(String::from_utf8(narrow).unwrap().contains('▶'));
    }

    use super::*;
    #[test]
    fn search_wheel_moves_one_entry_without_choosing() {
        let mut view = View {
            entries: vec![Entry::default(); 4],
            selected: 1,
            ..View::default()
        };
        for (kind, expected) in [
            (MouseEventKind::ScrollDown, 2),
            (MouseEventKind::ScrollUp, 1),
            (MouseEventKind::ScrollUp, 0),
            (MouseEventKind::ScrollUp, 0),
        ] {
            let event = event::MouseEvent {
                kind,
                column: 5,
                row: 6,
                modifiers: KeyModifiers::NONE,
            };
            assert!(!mouse_at(&mut view, &Options::default(), event, (28, 40)).unwrap());
            assert_eq!(view.selected, expected);
        }
        view.entries.clear();
        let event = event::MouseEvent {
            kind: MouseEventKind::ScrollDown,
            column: 5,
            row: 6,
            modifiers: KeyModifiers::NONE,
        };
        assert!(!mouse_at(&mut view, &Options::default(), event, (28, 40)).unwrap());
        assert_eq!(view.selected, 0);
    }

    #[test]
    fn live_wheel_at_an_edge_runs_no_tmux_command() {
        let entry = |index: u32, active: bool| Entry {
            index,
            window: format!("@{index}"),
            pane: format!("%{index}"),
            active,
            ..Entry::default()
        };
        // The socket does not exist, so any tmux command fails the input.
        let options = Options {
            socket: "/nonexistent/rc-troll-wheel-edge".into(),
            ..Options::default()
        };
        for (kind, active, selected) in [
            (MouseEventKind::ScrollUp, 0, 0),
            (MouseEventKind::ScrollDown, 2, 2),
        ] {
            let mut view = View {
                live: true,
                entries: (0..3).map(|index| entry(index, index == active)).collect(),
                selected,
                ..View::default()
            };
            let event = event::MouseEvent {
                kind,
                column: 5,
                row: 6,
                modifiers: KeyModifiers::NONE,
            };
            assert!(!mouse_at(&mut view, &options, event, (28, 40)).unwrap());
            assert_eq!(view.selected, selected);
            assert!(!view.navigated);
        }
        // A selection that differs from the active pane still selects at an edge.
        let mut view = View {
            live: true,
            entries: (0..3).map(|index| entry(index, index == 1)).collect(),
            selected: 0,
            ..View::default()
        };
        let event = event::MouseEvent {
            kind: MouseEventKind::ScrollUp,
            column: 5,
            row: 6,
            modifiers: KeyModifiers::NONE,
        };
        assert!(mouse_at(&mut view, &options, event, (28, 40)).is_err());
    }

    #[test]
    fn recover_row_uses_only_published_availability() {
        let mut view = View {
            live: true,
            entries: vec![Entry::default()],
            ..View::default()
        };
        assert!(!view.can_recover());
        assert_eq!(view.footer_rows(), 3);
        view.entries[0].recovery_available = true;
        assert!(view.can_recover());
        assert_eq!(view.footer_rows(), 4);
    }
    #[test]
    fn every_frame_holds_still_while_tmux_resizes_the_pane() {
        let view = View {
            live: true,
            entries: vec![Entry::default()],
            ..View::default()
        };
        for (width, height) in [(28, 40), (3, 40)] {
            let frame = frame(&view, width, height).unwrap();
            // Alternate screen, no line wrap, hidden cursor.
            assert!(
                frame.starts_with(b"\x1b[?1049h\x1b[?7l\x1b[?25l"),
                "{width}x{height}"
            );
            assert!(frame.ends_with(b"\x1b[1;1H"), "{width}x{height}");
        }
    }

    #[test]
    fn overflow_indicators_follow_scroll_and_resize() {
        let entries = (0..6)
            .map(|index| Entry {
                index,
                window: format!("@{index}"),
                pane: format!("%{index}"),
                ..Entry::default()
            })
            .collect();
        let mut view = View {
            live: true,
            entries,
            ..View::default()
        };
        assert_eq!(overflow(&visible(&view, 17), 6), (false, true));
        view.selected = 3;
        assert_eq!(overflow(&visible(&view, 17), 6), (true, true));
        view.selected = 5;
        assert_eq!(overflow(&visible(&view, 17), 6), (true, false));
        assert_eq!(overflow(&visible(&view, 40), 6), (false, false));
        view.entries.clear();
        assert_eq!(overflow(&visible(&view, 17), 0), (false, false));
    }
    #[test]
    fn a_folded_group_keeps_a_blank_row_before_the_next_window() {
        let group = Entry {
            window: "@0".into(),
            pane: "%0".into(),
            group: true,
            ..Entry::default()
        };
        let child = Entry {
            window: "@0".into(),
            pane: "%1".into(),
            child: true,
            ..Entry::default()
        };
        let other = Entry {
            window: "@1".into(),
            pane: "%2".into(),
            ..Entry::default()
        };
        let mut view = View {
            entries: vec![group, child, other],
            ..View::default()
        };
        view.collapsed.insert("@0".into());
        let rows = visible(&view, 40)
            .into_iter()
            .map(|(_, entry, row)| (entry.pane.clone(), row))
            .collect::<Vec<_>>();
        assert_eq!(rows, vec![("%0".into(), 3), ("%2".into(), 5)]);
        assert_eq!(list_row_index(&view, 3, 40), Some(0));
        assert_eq!(list_row_index(&view, 4, 40), Some(0));
        assert_eq!(list_row_index(&view, 5, 40), Some(1));
    }
    #[test]
    fn sidebar_selection_waits_for_the_next_content_window() {
        let first = Entry {
            window: "@0".into(),
            pane: "%0".into(),
            index: 0,
            ..Entry::default()
        };
        let second = Entry {
            window: "@1".into(),
            pane: "%1".into(),
            index: 1,
            ..Entry::default()
        };
        let third = Entry {
            window: "@2".into(),
            pane: "%2".into(),
            index: 2,
            active: true,
            ..Entry::default()
        };
        let mut view = View {
            live: true,
            ..View::default()
        };
        view.update(vec![first.clone(), second.clone(), third]);
        assert_eq!(view.selected, 2);
        assert!(!view.update(vec![first.clone(), second.clone()]));
        assert_eq!(view.selected, 2);
        let next = Entry {
            active: true,
            ..second
        };
        assert!(view.update(vec![first, next]));
        assert_eq!(view.selected, 1);
    }
    #[test]
    fn unchanged_grouped_windows_do_not_request_a_redraw() {
        let first = Entry {
            window: "@0".into(),
            pane: "%0".into(),
            active: true,
            ..Entry::default()
        };
        let second = Entry {
            pane: "%1".into(),
            ..first.clone()
        };
        let mut view = View {
            live: true,
            ..View::default()
        };
        assert!(view.update(vec![first.clone(), second.clone()]));
        assert!(!view.update(vec![first, second]));
    }
    #[test]
    fn clips_wide_text_by_terminal_columns() {
        assert_eq!(clip("台灣abc", 5), "台灣a");
        assert_eq!(clip("abc", 2), "ab");
    }
    #[test]
    fn a_folder_line_ends_with_the_waiting_time() {
        assert_eq!(folder_line("example", "", 12), "example");
        assert_eq!(folder_line("example", "14m", 12), "example  14m");
        assert_eq!(folder_line("long-folder-name", "14m", 12), "long-fol 14m");
        assert_eq!(folder_line("台灣資料夾", "2h", 9), "台灣資 2h");
        assert_eq!(folder_line("example", "14m", 3), "exa", "no room for both");
    }
    #[test]
    fn only_an_unread_row_shows_its_waiting_time() {
        let mut entry = row(0, "@0", "%0", false, false);
        entry.folder = "example".into();
        entry.state = "done".into();
        entry.waited = "14m".into();
        for unread in [true, false] {
            entry.unread = unread;
            let mut view = SharedView::new();
            view.refresh(vec![entry.clone()]);
            let frame = String::from_utf8(view.frame(28, 40).unwrap()).unwrap();
            assert!(frame.contains("example"));
            assert_eq!(frame.contains("14m"), unread);
        }
    }
    #[test]
    fn a_running_task_changes_the_shape_and_never_the_color() {
        let mut entry = row(0, "@0", "%0", false, false);
        entry.folder = "example".into();
        entry.waited = "14m".into();
        for (state, tasks, unread, sign, note) in [
            ("idle", 0, false, '●', ""),
            ("idle", 1, false, '◌', "1 task"),
            ("done", 2, true, '◌', "2 tasks 14m"),
            ("waiting", 1, true, '?', "1 task 14m"),
            ("working", 0, false, '●', ""),
        ] {
            entry.state = state.into();
            entry.tasks = tasks;
            entry.unread = unread;
            assert_eq!(status_sign(&entry), sign, "{state}");
            assert_eq!(row_note(&entry), note, "{state}");
            let mut view = SharedView::new();
            view.refresh(vec![entry.clone()]);
            let frame = String::from_utf8(view.frame(28, 40).unwrap()).unwrap();
            assert!(frame.contains(sign) && frame.contains(note), "{state}");
        }
    }
    #[test]
    fn unknown_status_has_no_indicator() {
        assert_eq!(status_color("", false), None);
        assert_eq!(status_color("idle", false), Some(75));
        assert_eq!(status_color("waiting", true), Some(220));
        assert_eq!(status_color("waiting", false), Some(220));
    }

    fn row(index: u32, window: &str, pane: &str, group: bool, child: bool) -> Entry {
        Entry {
            index,
            window: window.into(),
            pane: pane.into(),
            group,
            child,
            ..Entry::default()
        }
    }

    #[test]
    fn window_rows_swap_or_join_by_grip() {
        let header = row(0, "@0", "%0", true, false);
        let single = row(1, "@1", "%1", false, false);
        let other = row(2, "@2", "%2", false, false);
        assert_eq!(
            drop_action(&header, Some(&other), false, false, false),
            Some(Move::Window {
                window: "@2".into()
            })
        );
        assert_eq!(
            drop_action(&single, Some(&header), false, true, false),
            Some(Move::Window {
                window: "@0".into()
            })
        );
        assert_eq!(
            drop_action(&single, Some(&header), false, false, false),
            Some(Move::Join {
                window: "@0".into()
            })
        );
        assert_eq!(
            drop_action(&single, Some(&single), false, false, false),
            None
        );
        assert_eq!(drop_action(&single, None, true, false, false), None);
        // A full target refuses the join but keeps the window handle usable.
        assert_eq!(drop_action(&single, Some(&other), false, false, true), None);
        assert_eq!(
            drop_action(&single, Some(&other), false, true, true),
            Some(Move::Window {
                window: "@2".into()
            })
        );
        assert_eq!(
            drop_action(&header, Some(&other), false, false, true),
            Some(Move::Window {
                window: "@2".into()
            })
        );
    }

    #[test]
    fn drag_hint_names_the_pending_move() {
        let header = row(0, "@0", "%0", true, false);
        let single = row(1, "@1", "%1", false, false);
        let other = row(2, "@2", "%2", false, false);
        let pane = row(0, "@0", "%3", false, true);
        let sibling = row(0, "@0", "%4", false, true);
        let foreign = row(2, "@2", "%5", false, true);
        let drag = |source: &Entry, target: Option<DropTarget>, window_grip: bool| Drag {
            source: source.clone(),
            hover: target,
            target,
            cancelled: false,
            window_grip,
        };
        assert_eq!(
            drag_hint(&drag(&header, None, false), None, false),
            "Move window"
        );
        assert_eq!(
            drag_hint(
                &drag(&header, Some(DropTarget::Row(0)), false),
                Some(&other),
                false
            ),
            "Reorder to 2"
        );
        assert_eq!(
            drag_hint(
                &drag(&single, Some(DropTarget::Row(0)), true),
                Some(&other),
                false
            ),
            "Reorder to 2"
        );
        assert_eq!(
            drag_hint(
                &drag(&single, Some(DropTarget::Row(0)), false),
                Some(&other),
                false
            ),
            "Join to 2"
        );
        assert_eq!(
            drag_hint(&drag(&single, None, false), None, false),
            "Move pane"
        );
        assert_eq!(
            drag_hint(
                &drag(&pane, Some(DropTarget::Row(0)), false),
                Some(&sibling),
                false
            ),
            "Swap panes"
        );
        assert_eq!(
            drag_hint(
                &drag(&pane, Some(DropTarget::Row(0)), false),
                Some(&foreign),
                false
            ),
            "Join to 2"
        );
        assert_eq!(
            drag_hint(
                &drag(&pane, Some(DropTarget::NewWindow), false),
                None,
                false
            ),
            "Break to new window"
        );
        assert_eq!(
            drag_hint(&drag(&pane, None, false), None, false),
            "Move pane"
        );
        // A full target refuses the join with a named reason, but the window
        // handle still reorders.
        assert_eq!(
            drag_hint(
                &drag(&pane, Some(DropTarget::Row(0)), false),
                Some(&foreign),
                true
            ),
            "Four panes max"
        );
        assert_eq!(
            drag_hint(
                &drag(&single, Some(DropTarget::Row(0)), false),
                Some(&other),
                true
            ),
            "Four panes max"
        );
        assert_eq!(
            drag_hint(
                &drag(&single, Some(DropTarget::Row(0)), true),
                Some(&other),
                true
            ),
            "Reorder to 2"
        );
        assert_eq!(
            drag_hint(
                &drag(&header, Some(DropTarget::Row(0)), false),
                Some(&other),
                true
            ),
            "Reorder to 2"
        );
    }

    #[test]
    fn a_window_is_full_at_four_content_panes() {
        let header = row(0, "@0", "%0", true, true);
        let child = |pane: &str| row(0, "@0", pane, false, true);
        let single = row(1, "@1", "%9", false, false);
        let mut view = View {
            entries: vec![header, child("%1"), child("%2"), child("%3"), single],
            ..View::default()
        };
        assert!(!view.window_full("@0"));
        assert!(!view.window_full("@1"));
        view.entries.push(child("%4"));
        assert!(view.window_full("@0"));
        assert!(!view.window_full("@1"));
    }

    #[test]
    fn pane_rows_swap_join_and_break() {
        let pane = row(0, "@0", "%0", false, true);
        let sibling = row(0, "@0", "%1", false, true);
        let foreign = row(1, "@1", "%2", false, true);
        let header = row(0, "@0", "%0", true, false);
        assert_eq!(
            drop_action(&pane, Some(&sibling), false, false, false),
            Some(Move::Pane { pane: "%1".into() })
        );
        assert_eq!(
            drop_action(&pane, Some(&foreign), false, false, false),
            Some(Move::Join {
                window: "@1".into()
            })
        );
        assert_eq!(drop_action(&pane, Some(&header), false, false, false), None);
        assert_eq!(drop_action(&pane, Some(&pane), false, false, false), None);
        assert_eq!(
            drop_action(&pane, None, true, false, false),
            Some(Move::Break)
        );
        // A join into a full window is refused. Break and window moves stay.
        assert_eq!(drop_action(&pane, Some(&foreign), false, false, true), None);
        assert_eq!(
            drop_action(&pane, None, true, false, true),
            Some(Move::Break)
        );
        // A group header inherits child=true; it is still a window row.
        let grouped = row(0, "@0", "%0", true, true);
        assert_eq!(drop_action(&grouped, None, true, false, false), None);
        assert_eq!(
            drop_action(&grouped, Some(&foreign), false, false, true),
            Some(Move::Window {
                window: "@1".into()
            })
        );
    }

    #[test]
    fn the_new_window_drop_zone_is_the_new_cell() {
        let first = row(0, "@0", "%0", false, false);
        let view = View {
            live: true,
            entries: vec![first],
            ..View::default()
        };
        assert_eq!(drop_target(&view, 0, 4, 40), Some(DropTarget::NewWindow));
        assert_eq!(drop_target(&view, 0, 12, 40), None);
        assert_eq!(drop_target(&view, 2, 4, 40), Some(DropTarget::Row(0)));
    }

    #[test]
    fn drag_tracks_a_valid_target_and_escape_cancels() {
        let first = row(0, "@0", "%0", false, true);
        let second = row(0, "@0", "%1", false, true);
        let mut view = View {
            live: true,
            entries: vec![first.clone(), second],
            selected: 0,
            press: Some(first),
            ..View::default()
        };
        let event = event::MouseEvent {
            kind: MouseEventKind::Drag(MouseButton::Left),
            column: 5,
            row: 5,
            modifiers: KeyModifiers::NONE,
        };
        assert!(!mouse_at(&mut view, &Options::default(), event, (28, 40)).unwrap());
        assert_eq!(
            view.drag.as_ref().and_then(|drag| drag.target),
            Some(DropTarget::Row(1))
        );
        let escape = event::KeyEvent::new(KeyCode::Esc, KeyModifiers::NONE);
        assert!(!key(&mut view, &Options::default(), escape).unwrap());
        let drag = view.drag.as_ref().unwrap();
        assert!(drag.cancelled);
        assert_eq!(drag.target, None);
    }

    #[test]
    fn a_window_header_stays_selected_after_its_window_moves() {
        let first = Entry {
            active: true,
            ..row(0, "@0", "%0", false, true)
        };
        let second = row(0, "@0", "%1", false, true);
        let other = row(1, "@1", "%2", false, false);
        let mut view = View {
            live: true,
            ..View::default()
        };
        view.update(vec![first.clone(), second.clone(), other.clone()]);
        assert!(view.entries[0].group);
        view.selected = 0;
        let moved_other = Entry { index: 0, ..other };
        let moved_header = Entry {
            index: 1,
            ..view.entries[0].clone()
        };
        let moved_first = Entry { index: 1, ..first };
        let moved_second = Entry { index: 1, ..second };
        assert!(view.update(vec![moved_other, moved_header, moved_first, moved_second]));
        assert!(view.matches()[view.selected].group);
        assert_eq!(view.matches()[view.selected].window, "@0");
    }

    #[test]
    fn collapsing_a_window_hides_its_panes_and_selects_the_header() {
        let first = Entry {
            active: true,
            ..row(0, "@0", "%0", false, true)
        };
        let second = row(0, "@0", "%1", false, true);
        let other = row(1, "@1", "%2", false, false);
        let mut view = View {
            live: true,
            ..View::default()
        };
        view.update(vec![first, second, other]);
        assert_eq!(view.matches().len(), 4);
        assert_eq!(view.selected, 1);
        view.toggle_collapse("@0");
        assert_eq!(view.matches().len(), 2);
        assert!(view.matches()[view.selected].group);
        assert_eq!(view.matches()[view.selected].window, "@0");
        view.toggle_collapse("@0");
        assert_eq!(view.matches().len(), 4);
    }

    #[test]
    fn the_chevron_zone_is_only_the_left_gutter_of_a_group_row() {
        let first = Entry {
            active: true,
            ..row(0, "@0", "%0", false, true)
        };
        let second = row(0, "@0", "%1", false, true);
        let mut view = View {
            live: true,
            ..View::default()
        };
        view.update(vec![first, second]);
        assert_eq!(collapse_target(&view, 2, 0, 40).as_deref(), Some("@0"));
        assert_eq!(collapse_target(&view, 2, 1, 40).as_deref(), Some("@0"));
        assert_eq!(collapse_target(&view, 2, 2, 40), None);
        assert_eq!(collapse_target(&view, 3, 0, 40), None);
        assert_eq!(collapse_target(&view, 0, 0, 40), None);
    }

    #[test]
    fn the_status_dot_zone_acknowledges_only_an_unread_row() {
        let mut entry = row(0, "@0", "%0", false, false);
        entry.state = "done".into();
        entry.unread = true;
        entry.attention = "42".into();
        let view = View {
            live: true,
            entries: vec![entry.clone()],
            ..View::default()
        };
        assert_eq!(dot_column(&view.entries[0]), 4);
        assert_eq!(ack_target(&view, 2, 4, 40), Some(0));
        assert_eq!(ack_target(&view, 2, 3, 40), Some(0));
        assert_eq!(ack_target(&view, 2, 5, 40), Some(0));
        assert_eq!(ack_target(&view, 2, 2, 40), None);
        assert_eq!(ack_target(&view, 2, 6, 40), None);
        let mut prompt = entry.clone();
        prompt.state = "waiting".into();
        let waiting = View {
            live: true,
            entries: vec![prompt],
            ..View::default()
        };
        assert_eq!(ack_target(&waiting, 2, 4, 40), None);
        let mut read = entry;
        read.unread = false;
        let view = View {
            live: true,
            entries: vec![read],
            ..View::default()
        };
        assert_eq!(ack_target(&view, 2, 4, 40), None);
    }
}
