use crate::{Options, model, runtime as rt, shared};
use crossterm::event::{
    Event, KeyCode, KeyEvent, KeyModifiers, MouseButton, MouseEvent, MouseEventKind,
};
use serde::{Deserialize, Serialize};
use std::{collections::HashMap, env, io, os::unix::net::UnixDatagram, time::Duration};

/// An unbound mouse release reaches a pane only when the pane asked for mouse
/// events or a mode owns it. A bound key must forward under the same condition.
/// Floating overlays (roles 2 and 3) take clicks on the press, and a release
/// whose SGR sequence splits can parse as Escape and close them.
const POINTER_FALLBACK: &str = "if-shell -F '#{&&:#{||:#{pane_in_mode},#{mouse_any_flag}},#{||:#{==:#{@window_sidebar},},#{==:#{@window_sidebar},1}}}' 'send-keys -M'";

#[derive(Serialize, Deserialize)]
pub(crate) struct Request {
    pub pane: String,
    pub client: Option<String>,
    pub input: String,
}

pub fn send(options: &Options) -> io::Result<()> {
    let request = Request {
        pane: options
            .pane
            .clone()
            .ok_or_else(|| io::Error::other("Missing input pane"))?,
        client: options.client.clone(),
        input: options
            .input
            .clone()
            .ok_or_else(|| io::Error::other("Missing input event"))?,
    };
    let path = shared::endpoint(options)?;
    let socket = UnixDatagram::unbound()?;
    let bytes = serde_json::to_vec(&request)?;
    if socket.send_to(&bytes, &path).is_ok() {
        return Ok(());
    }
    shared::start(options)?;
    for _ in 0..20 {
        std::thread::sleep(Duration::from_millis(25));
        match socket.send_to(&bytes, &path) {
            Ok(_) => return Ok(()),
            Err(error)
                if matches!(
                    error.kind(),
                    io::ErrorKind::NotFound | io::ErrorKind::ConnectionRefused
                ) => {}
            Err(error) => return Err(error),
        }
    }
    Err(io::Error::other("Shared service is unavailable"))
}

/// The request that makes a running service drop its drawn frames.
pub(crate) const REPAINT: &str = "repaint";

/// A resize can shrink a rail and restore it between two polls. The service then
/// sees no size change, while tmux has already clipped the drawn frame. With no
/// service running there is nothing to paint, so this never starts one.
pub(crate) fn repaint(options: &Options) -> io::Result<()> {
    let request = Request {
        pane: String::new(),
        client: None,
        input: REPAINT.into(),
    };
    let socket = UnixDatagram::unbound()?;
    match socket.send_to(&serde_json::to_vec(&request)?, shared::endpoint(options)?) {
        Ok(_) => Ok(()),
        Err(error)
            if matches!(
                error.kind(),
                io::ErrorKind::NotFound | io::ErrorKind::ConnectionRefused
            ) =>
        {
            Ok(())
        }
        Err(error) => Err(error),
    }
}

pub(crate) fn event(input: &str) -> io::Result<Event> {
    let fields = input.split(':').collect::<Vec<_>>();
    if fields.len() == 3 {
        let kind = match fields[0] {
            // A click selects on release, so a drag keeps its source sidebar
            // visible. A drag ends in its own event and sends no release.
            "mouse-left" => MouseEventKind::Down(MouseButton::Left),
            "mouse-up" => MouseEventKind::Up(MouseButton::Left),
            "mouse-drag" => MouseEventKind::Drag(MouseButton::Left),
            "mouse-drag-end" => MouseEventKind::Up(MouseButton::Left),
            "mouse-right" => MouseEventKind::Up(MouseButton::Right),
            "wheel-up" => MouseEventKind::ScrollUp,
            "wheel-down" => MouseEventKind::ScrollDown,
            _ => return Err(io::Error::other("Unknown mouse event")),
        };
        let column = fields[1].parse::<u16>().map_err(io::Error::other)?;
        let row = fields[2].parse::<u16>().map_err(io::Error::other)?;
        return Ok(Event::Mouse(MouseEvent {
            kind,
            column,
            row,
            modifiers: KeyModifiers::NONE,
        }));
    }
    let code = match input {
        "Up" => KeyCode::Up,
        "Down" => KeyCode::Down,
        "Enter" => KeyCode::Enter,
        "Escape" => KeyCode::Esc,
        "F1" => KeyCode::F(1),
        "/" => KeyCode::Char('/'),
        _ => return Err(io::Error::other("Unknown sidebar key")),
    };
    Ok(Event::Key(KeyEvent::new(code, KeyModifiers::NONE)))
}

/// `SecondClick1Pane` carries the press that tmux suppresses when two clicks
/// land in the same pane inside its double-click window, even on another row.
/// `DoubleClick1Pane` then adds nothing, so it maps to a sentinel the service
/// ignores. Without the second press, a drag straight after a click is lost.
const BINDINGS: &[(&str, &str)] = &[
    ("MouseDown1Pane", "mouse-left"),
    ("MouseUp1Pane", "mouse-up"),
    ("SecondClick1Pane", "mouse-left"),
    ("DoubleClick1Pane", "mouse-double"),
    // The third press completes a triple click. A press that becomes a drag
    // must still reach the sidebar, so it carries the same press input.
    ("TripleClick1Pane", "mouse-left"),
    ("MouseDrag1Pane", "mouse-drag"),
    ("MouseDragEnd1Pane", "mouse-drag-end"),
    // The menu opens on the release. A press-bound menu closes on the release
    // that follows it, before the pointer can reach an item.
    ("MouseUp3Pane", "mouse-right"),
    ("WheelUpPane", "wheel-up"),
    ("WheelDownPane", "wheel-down"),
    ("Up", "Up"),
    ("Down", "Down"),
    ("Enter", "Enter"),
    ("Escape", "Escape"),
    ("F1", "F1"),
    ("/", "/"),
];

fn current_bindings(options: &Options) -> io::Result<HashMap<String, String>> {
    let lines = model::tmux(&options.socket, &["list-keys", "-T", "root"])?;
    Ok(lines
        .lines()
        .filter_map(|line| {
            let (_, binding) = line.split_once("root ")?;
            let (key, command) = binding.trim_start().split_once(char::is_whitespace)?;
            Some((key.to_owned(), command.trim_start().to_owned()))
        })
        .collect())
}

fn branch_commands(commands: &str) -> String {
    let mut result = String::new();
    let mut quoted = None;
    let mut letters = commands.chars().peekable();
    while let Some(letter) = letters.next() {
        if letter == '\\' {
            let next = letters.next();
            if next != Some(';') || quoted.is_some() {
                result.push(letter);
            }
            result.extend(next);
            continue;
        }
        if Some(letter) == quoted {
            quoted = None;
        } else if quoted.is_none() && matches!(letter, '\'' | '"') {
            quoted = Some(letter);
        }
        result.push(letter);
    }
    result
}

pub fn install(options: &Options) -> io::Result<()> {
    let _lock = rt::lock(&shared::bindings_lock(options)?, false)?;
    let current = current_bindings(options)?;
    let saved = model::tmux(
        &options.socket,
        &["show-option", "-sqv", "@shared_original_bindings"],
    )?;
    let mut originals: HashMap<String, String> = if saved.is_empty() {
        HashMap::new()
    } else {
        serde_json::from_str(&saved)?
    };
    let binary = env::current_exe()?.to_string_lossy().into_owned();
    for &(key, input) in BINDINGS {
        install_binding(options, &binary, &current, &mut originals, key, input)?;
    }
    model::tmux(
        &options.socket,
        &[
            "set-option",
            "-s",
            "@shared_original_bindings",
            &serde_json::to_string(&originals)?,
        ],
    )?;
    Ok(())
}

/// The tmux-side guard for each binding. Escape must reach the helper while a
/// sidebar drag holds the button, even when the focused pane is the content.
fn condition(key: &str) -> &'static str {
    match key {
        "MouseDrag1Pane" => "#{&&:#{@shared_sidebar},#{!=:#{mouse_y},#{@sidebar_drag_row}}}",
        "MouseDragEnd1Pane" => "#{@sidebar_dragging}",
        "Escape" => "#{||:#{@shared_sidebar},#{@sidebar_dragging}}",
        _ => "#{@shared_sidebar}",
    }
}

fn is_wheel(key: &str) -> bool {
    matches!(key, "WheelUpPane" | "WheelDownPane")
}

/// Run `send` for a wheel tick, then drop the ticks of the next 50 ms.
///
/// A trackpad flick sends about 300 ticks in 1.2 s, and the service acts on one
/// per 100 ms. One helper per tick keeps the tmux server of a busy Mac in `fork`
/// for seconds, and 300 at once reach its limit of 256 open files. So tmux drops
/// the ticks itself: `mark` shows that a tick passed, and a timer removes it.
///
/// - The mark holds the clock second of that tick and counts until the end of the
///   next second. The timer runs in the queue of the client that scrolled, and
///   tmux drops that queue when the client leaves. A mark without an age would
///   then stop the wheel for good. "Not the current second" is not enough: at each
///   new second a tick would pass beside the running timer and start one more.
/// - The mark is a hidden variable of the session. A change of an option, also of
///   a user option, redraws every client. A mark for the whole server would let a
///   scroll in one session stop the wheel in another one.
/// - tmux parses the braces with the branch, so `send` needs no more escapes.
fn pause_after(mark: &str, send: &str) -> String {
    let now = "#{T:#{l:%s}}";
    format!(
        "if-shell -F '#{{e|>|:#{{e|-|:{now},#{{{mark}}}}},1}}' {{ \
         set-environment -hF {mark} '{now}' ; \
         run-shell -b -d 0.05 -C {{ set-environment -u {mark} }} ; \
         {send} }}"
    )
}

fn install_binding(
    options: &Options,
    binary: &str,
    current: &HashMap<String, String>,
    originals: &mut HashMap<String, String>,
    key: &str,
    input: &str,
) -> io::Result<()> {
    let existing = current.get(key);
    // Rewrite our own binding too: an install keeps the same key names, and a
    // changed command must reach an existing server. The original stays in
    // @shared_original_bindings, so the fallback does not move.
    if let Some(command) = existing.filter(|command| !command.contains("shared-input")) {
        originals.insert(key.into(), command.clone());
    }
    let mouse = key.contains("Pane");
    let is_drag = key == "MouseDrag1Pane";
    let default_fallback = match key {
        "MouseDrag1Pane" => None,
        "MouseUp1Pane" | "MouseDragEnd1Pane" | "SecondClick1Pane" | "DoubleClick1Pane"
        | "TripleClick1Pane" => Some(POINTER_FALLBACK.to_owned()),
        _ if mouse => Some("send-keys -M".to_owned()),
        _ => Some(format!("send-keys {}", rt::quote(key))),
    };
    let fallback = originals
        .get(key)
        .cloned()
        .or(default_fallback)
        .map(|fallback| branch_commands(&fallback));
    let pane = if mouse { "#{mouse_pane}" } else { "#{pane_id}" };
    let input = if mouse {
        format!("{input}:#{{mouse_x}}:#{{mouse_y}}")
    } else {
        input.into()
    };
    let command = format!(
        "{} --socket '#{{socket_path}}' --session '#{{session_id}}' --pane '{}' --client '#{{client_name}}' --input '{}' shared-input",
        rt::quote(binary),
        pane,
        input
    );
    let quoted = quote_for_branch(&command);
    // The client queue must retain key order while each helper sends its event,
    // so the helper stays in the foreground. Its failure goes to the log, not
    // into the pane: a broken socket must not paint errors over the content.
    // A wheel tick is the exception. A trackpad flick sends hundreds of them,
    // and each foreground helper holds the queue for about 14 ms, so keys wait
    // seconds behind the burst. The service keeps one tick per 100 ms anyway,
    // so the order of ticks does not matter.
    let background = if is_wheel(key) { "-b " } else { "" };
    let branch = format!("run-shell {background}\"{quoted} >/dev/null 2>&1 || true\"");
    let branch = match key {
        "MouseDown1Pane" => format!("set-option -s @sidebar_dragging 0 ; {branch}"),
        // Cache the event's row in the same tmux queue that checks it. This
        // avoids starting another tmux client for every row crossed.
        "MouseDrag1Pane" => format!(
            "set-option -s @sidebar_dragging 1 ; set-option -pF -t = @sidebar_drag_row '#{{mouse_y}}' ; {branch}"
        ),
        "MouseDragEnd1Pane" => format!("set-option -s @sidebar_dragging 0 ; {branch}"),
        // Each direction has its own mark, because the service accepts a change
        // of direction at once.
        "WheelUpPane" => pause_after("RC_TROLL_WHEEL_UP", &branch),
        "WheelDownPane" => pause_after("RC_TROLL_WHEEL_DOWN", &branch),
        _ => branch,
    };
    let condition = condition(key);
    // A sidebar drag that stays on one row must not fall through to copy mode.
    // A drag that leaves the sidebar must not start copy mode in the content
    // pane. The inner branch swallows both cases. The helper still runs only for
    // a sidebar row change.
    let fallback = if is_drag {
        let swallow = "set-option -s @sidebar_dragging 1";
        let inner = format!(
            "if-shell -F '#{{||:#{{@shared_sidebar}},#{{@sidebar_dragging}},#{{==:#{{@window_sidebar}},2}},#{{==:#{{@window_sidebar}},3}}}}' \"{swallow}\""
        );
        match fallback {
            Some(original) => format!("{inner} \"{}\"", quote_for_branch(&original)),
            None => inner,
        }
    } else {
        fallback.unwrap_or_default()
    };
    let mut args = vec!["bind-key", "-T", "root", key, "if-shell", "-F"];
    if mouse {
        args.extend(["-t", "="]);
    }
    args.push(condition);
    args.push(&branch);
    if !fallback.is_empty() {
        args.push(&fallback);
    }
    model::tmux(&options.socket, &args)?;
    Ok(())
}

/// Escape a value embedded inside a double quoted tmux command argument. The
/// inner if-shell parses its branch a second time, so this one layer of
/// escaping survives both parses.
fn quote_for_branch(value: &str) -> String {
    value
        .replace('\\', "\\\\")
        .replace('"', "\\\"")
        .replace('$', "\\$")
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn a_wheel_tick_that_passes_pauses_the_next_ones_inside_tmux() {
        assert_eq!(
            pause_after(
                "RC_TROLL_WHEEL_UP",
                r#"run-shell -b "'/bin/agent' 'a \"b\"'""#
            ),
            concat!(
                "if-shell -F '#{e|>|:#{e|-|:#{T:#{l:%s}},#{RC_TROLL_WHEEL_UP}},1}' ",
                "{ set-environment -hF RC_TROLL_WHEEL_UP '#{T:#{l:%s}}' ; ",
                "run-shell -b -d 0.05 -C { set-environment -u RC_TROLL_WHEEL_UP } ; ",
                r#"run-shell -b "'/bin/agent' 'a \"b\"'" }"#
            )
        );
    }
    #[test]
    fn fallback_branches_keep_literal_semicolons() {
        assert_eq!(
            branch_commands("select-pane -t = \\; send-keys -M"),
            "select-pane -t = ; send-keys -M"
        );
        assert_eq!(
            branch_commands("send-keys 'literal \\; text'"),
            "send-keys 'literal \\; text'"
        );
    }
    #[test]
    fn mouse_coordinates_remain_relative_to_the_pane() {
        let Event::Mouse(mouse) = event("mouse-left:5:6").unwrap() else {
            panic!("mouse event expected")
        };
        assert_eq!((mouse.column, mouse.row), (5, 6));
        assert_eq!(mouse.kind, MouseEventKind::Down(MouseButton::Left));
        let Event::Mouse(release) = event("mouse-up:5:6").unwrap() else {
            panic!("mouse event expected")
        };
        assert_eq!(release.kind, MouseEventKind::Up(MouseButton::Left));
        let Event::Mouse(right) = event("mouse-right:5:6").unwrap() else {
            panic!("mouse event expected")
        };
        assert_eq!(right.kind, MouseEventKind::Up(MouseButton::Right));
        assert!(event("mouse-left:invalid:11").is_err());
        assert!(event("unknown").is_err());
    }
    #[test]
    fn the_second_click_restores_the_suppressed_press() {
        let input = |key: &str| {
            BINDINGS
                .iter()
                .find(|(name, _)| *name == key)
                .map(|(_, input)| *input)
        };
        assert_eq!(input("MouseDown1Pane"), Some("mouse-left"));
        assert_eq!(input("SecondClick1Pane"), Some("mouse-left"));
        assert_eq!(input("DoubleClick1Pane"), Some("mouse-double"));
        assert_eq!(input("TripleClick1Pane"), Some("mouse-left"));
        assert_eq!(input("MouseUp3Pane"), Some("mouse-right"));
        assert_eq!(input("Escape"), Some("Escape"));
        assert_eq!(
            condition("Escape"),
            "#{||:#{@shared_sidebar},#{@sidebar_dragging}}"
        );
        assert_eq!(condition("SecondClick1Pane"), "#{@shared_sidebar}");
    }

    #[test]
    fn drag_events_keep_their_kind_and_row() {
        let Event::Mouse(drag) = event("mouse-drag:5:6").unwrap() else {
            panic!("mouse event expected")
        };
        assert_eq!(drag.kind, MouseEventKind::Drag(MouseButton::Left));
        let Event::Mouse(end) = event("mouse-drag-end:5:6").unwrap() else {
            panic!("mouse event expected")
        };
        assert_eq!(end.kind, MouseEventKind::Up(MouseButton::Left));
        assert!(event("mouse-drag:bad:6").is_err());
        assert!(event("mouse-drag:5:bad").is_err());
    }
}
