use crate::{Options, model, runtime as rt};
use std::io;

struct Pane<'a> {
    id: &'a str,
    role: &'a str,
    active: bool,
    left: u16,
    top: u16,
    width: u16,
    height: u16,
}

fn panes(rows: &str) -> io::Result<Vec<Pane<'_>>> {
    rows.lines()
        .map(|row| {
            let fields = row.split('\t').collect::<Vec<_>>();
            if fields.len() != 7 {
                return Err(io::Error::other("Missing focus pane geometry"));
            }
            Ok(Pane {
                id: fields[0],
                role: fields[1],
                active: fields[2] == "1",
                left: fields[3].parse().map_err(io::Error::other)?,
                top: fields[4].parse().map_err(io::Error::other)?,
                width: fields[5].parse().map_err(io::Error::other)?,
                height: fields[6].parse().map_err(io::Error::other)?,
            })
        })
        .collect()
}

fn setting(arguments: &mut Vec<String>, window: &str, name: &str, value: &str) {
    if !arguments.is_empty() {
        arguments.push(";".into());
    }
    arguments.extend(["set-option", "-w", "-t", window, name, value].map(String::from));
}

pub fn refresh_styles(options: &Options) -> io::Result<()> {
    let style = model::tmux(&options.socket, &["show-option", "-gqv", "window-style"])?;
    // tmux caches formats in pane styles until a style option changes.
    model::tmux(
        &options.socket,
        &["set-option", "-g", "window-style", &style],
    )?;
    Ok(())
}

pub fn run(options: &Options, toggle: bool) -> io::Result<()> {
    let target = options.pane.as_deref().unwrap_or(&options.session);
    let _lock = rt::lock(&rt::state_root()?.join("layout.lock"), false)?;
    // One call reads the layout and the panes. Two calls let a split land between
    // them, which saved a layout with fewer panes than its signature. A later
    // restore then matched the signature and tmux refused the layout.
    let reading = model::tmux(
        &options.socket,
        &[
            "display-message",
            "-p",
            "-t",
            target,
            "#{window_id}\t#{window_zoomed_flag}\t#{@window_sidebar_enabled}\t#{@window_sidebar_focus_zoom}\t#{@window_sidebar_focus_layout}\t#{@window_sidebar_focus_panes}\t#{window_layout}",
            ";",
            "list-panes",
            "-t",
            target,
            "-F",
            "#{pane_id}\t#{@window_sidebar}\t#{pane_active}\t#{pane_left}\t#{pane_top}\t#{pane_width}\t#{pane_height}",
        ],
    )?;
    let (header, rows) = reading.split_once('\n').unwrap_or((&reading, ""));
    let fields = header.split('\t').collect::<Vec<_>>();
    if fields.len() != 7 {
        return Err(io::Error::other("Missing focus window settings"));
    }
    if fields[2] != "1" {
        return Ok(());
    }
    let window = fields[0];
    let enabled = if toggle {
        fields[3] == "0"
    } else {
        fields[3] != "0"
    };
    let panes = panes(rows)?;
    let mut identifiers = panes
        .iter()
        .filter(|pane| pane.role.is_empty() || pane.role == "1")
        .map(|pane| pane.id)
        .collect::<Vec<_>>();
    identifiers.sort_unstable();
    let signature = identifiers.join(",");
    let mut arguments = Vec::new();
    if toggle {
        setting(
            &mut arguments,
            window,
            "@window_sidebar_focus_zoom",
            if enabled { "1" } else { "0" },
        );
    }
    if fields[1] == "1" {
        // Keep native full zoom intact. Restore the baseline after unzoom instead.
        if !arguments.is_empty() {
            rt::call(options, arguments)?;
        }
        if toggle {
            refresh_styles(options)?;
        }
        return Ok(());
    }
    if !enabled {
        let active = panes
            .iter()
            .find(|pane| pane.active && pane.role.is_empty())
            .map(|pane| pane.id);
        restore(
            &mut arguments,
            window,
            fields[4],
            fields[5] == signature,
            active,
        );
    }
    let mut focused = None;
    if enabled {
        focused = enlarge(
            &mut arguments,
            window,
            &panes,
            fields[4].is_empty() || fields[5] != signature,
            fields[6],
            &signature,
        );
    }
    if !arguments.is_empty() {
        keep_sidebar(&mut arguments, &panes);
        match focused {
            Some(pane) => guarded(options, pane, &arguments)?,
            None => {
                rt::call(options, arguments)?;
            }
        }
    }
    if toggle {
        refresh_styles(options)?;
    }
    Ok(())
}

/// A focus process starts asynchronously. A later selection can make its pane
/// inactive before its resize runs, and the old pane would grow after the new
/// one. Each command is guarded, and tmux checks the guard when it runs the
/// command, so only the newest selection changes the layout.
fn guarded(options: &Options, pane: &str, arguments: &[String]) -> io::Result<()> {
    let mut commands = Vec::new();
    let mut segment = Vec::new();
    let push = |commands: &mut Vec<String>, segment: &[String]| {
        if segment.is_empty() {
            return;
        }
        if !commands.is_empty() {
            commands.push(";".into());
        }
        commands.extend([
            "if-shell".into(),
            "-F".into(),
            "-t".into(),
            pane.into(),
            "#{pane_active}".into(),
            command_string(segment),
        ]);
    };
    for argument in arguments {
        if argument == ";" {
            push(&mut commands, &segment);
            segment.clear();
        } else {
            segment.push(argument.clone());
        }
    }
    push(&mut commands, &segment);
    rt::call(options, commands)?;
    Ok(())
}

/// Join the argument vector into one tmux command list. Tokens go through
/// tmux's parser a second time, so each one is quoted for that parser.
fn command_string(arguments: &[String]) -> String {
    arguments
        .iter()
        .map(|argument| {
            if argument == ";" {
                argument.clone()
            } else {
                quote_command(argument)
            }
        })
        .collect::<Vec<_>>()
        .join(" ")
}

fn quote_command(token: &str) -> String {
    let plain = !token.is_empty()
        && token
            .chars()
            .all(|letter| letter.is_ascii_alphanumeric() || "-_./:@=+%".contains(letter));
    if plain {
        return token.to_owned();
    }
    format!(
        "\"{}\"",
        token
            .replace('\\', "\\\\")
            .replace('"', "\\\"")
            .replace('$', "\\$")
    )
}

fn keep_sidebar(arguments: &mut Vec<String>, panes: &[Pane<'_>]) {
    let Some(sidebar) = panes.iter().find(|pane| pane.role == "1") else {
        return;
    };
    if !arguments.is_empty() {
        arguments.push(";".into());
    }
    arguments.extend(
        [
            "resize-pane",
            "-t",
            sidebar.id,
            "-x",
            &sidebar.width.to_string(),
        ]
        .map(String::from),
    );
}

fn restore(
    arguments: &mut Vec<String>,
    window: &str,
    layout: &str,
    matching: bool,
    active: Option<&str>,
) {
    if layout.is_empty() {
        return;
    }
    if matching {
        if !arguments.is_empty() {
            arguments.push(";".into());
        }
        arguments.extend(["select-layout", "-t", window, layout].map(String::from));
        if let Some(pane) = active {
            arguments.extend([";", "select-pane", "-t", pane].map(String::from));
        }
    }
    setting(arguments, window, "@window_sidebar_focus_layout", "");
    setting(arguments, window, "@window_sidebar_focus_panes", "");
}

fn enlarge<'a>(
    arguments: &mut Vec<String>,
    window: &str,
    panes: &'a [Pane<'a>],
    save: bool,
    layout: &str,
    signature: &str,
) -> Option<&'a str> {
    let contents = panes
        .iter()
        .filter(|pane| pane.role.is_empty())
        .collect::<Vec<_>>();
    let focused = contents.iter().find(|pane| pane.active)?;
    if contents.len() < 2 {
        return None;
    }
    if save {
        setting(arguments, window, "@window_sidebar_focus_layout", layout);
        setting(arguments, window, "@window_sidebar_focus_panes", signature);
    }
    let left = contents.iter().map(|pane| pane.left).min().unwrap_or(0);
    let top = contents.iter().map(|pane| pane.top).min().unwrap_or(0);
    let right = contents
        .iter()
        .map(|pane| pane.left + pane.width)
        .max()
        .unwrap_or(0);
    let bottom = contents
        .iter()
        .map(|pane| pane.top + pane.height)
        .max()
        .unwrap_or(0);
    let horizontal = contents.iter().any(|pane| {
        pane.id != focused.id
            && pane.top < focused.top + focused.height
            && focused.top < pane.top + pane.height
    });
    let vertical = contents.iter().any(|pane| {
        pane.id != focused.id
            && pane.left < focused.left + focused.width
            && focused.left < pane.left + pane.width
    });
    for (resize, flag, size, current) in [
        (
            horizontal,
            "-x",
            (u32::from(right - left) * 85 / 100) as u16,
            focused.width,
        ),
        (
            vertical,
            "-y",
            (u32::from(bottom - top) * 85 / 100) as u16,
            focused.height,
        ),
    ] {
        if !resize || size == current {
            continue;
        }
        if !arguments.is_empty() {
            arguments.push(";".into());
        }
        arguments.extend(["resize-pane", "-t", focused.id, flag].map(String::from));
        arguments.push(size.max(1).to_string());
    }
    Some(focused.id)
}

#[cfg(test)]
mod tests {
    use super::command_string;

    #[test]
    fn focus_segments_survive_the_tmux_parser() {
        let layout = [
            "set-option",
            "-w",
            "-t",
            "@0",
            "@window_sidebar_focus_layout",
            "{\"V\":2,\"L\":{\"t\":\"h\"}}",
        ]
        .map(String::from);
        assert_eq!(
            command_string(&layout),
            "set-option -w -t @0 @window_sidebar_focus_layout \"{\\\"V\\\":2,\\\"L\\\":{\\\"t\\\":\\\"h\\\"}}\""
        );
        let resize = ["resize-pane", "-t", "%1", "-x", "77"].map(String::from);
        assert_eq!(command_string(&resize), "resize-pane -t %1 -x 77");
        let signature = [
            "set-option",
            "-w",
            "-t",
            "@0",
            "@window_sidebar_focus_panes",
            "%0,%1,%2",
        ]
        .map(String::from);
        assert_eq!(
            command_string(&signature),
            "set-option -w -t @0 @window_sidebar_focus_panes \"%0,%1,%2\""
        );
    }
}
