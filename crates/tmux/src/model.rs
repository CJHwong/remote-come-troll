use regex::Regex;
use serde::Serialize;
use serde_json::Value;
use std::{
    collections::{HashMap, HashSet},
    io,
    path::Path,
    process::Command,
    sync::LazyLock,
};

#[derive(Clone, Debug, Default, PartialEq, Serialize)]
pub struct Entry {
    pub window: String,
    pub pane: String,
    pub index: u32,
    pub title: String,
    pub folder: String,
    pub command: String,
    pub active: bool,
    pub window_active: bool,
    pub root_pid: u32,
    pub state: String,
    pub cwd: String,
    pub seen: String,
    pub session: String,
    pub completion: String,
    pub attention: String,
    pub unread: bool,
    /// Background tasks that run while the agent does not.
    pub tasks: u32,
    /// How long an unread row has needed you, such as `14m`. Empty under a minute.
    pub waited: String,
    pub group: bool,
    pub child: bool,
    pub window_label: String,
    pub recovery_available: bool,
}

#[derive(Clone, Debug)]
pub struct Process {
    pub parent: u32,
    pub group: u32,
    pub foreground: u32,
    pub started: String,
    pub command: String,
}

pub fn tmux(socket: &str, arguments: &[&str]) -> io::Result<String> {
    let output = Command::new("tmux")
        .args(["-S", socket])
        .args(arguments)
        .output()?;
    if !output.status.success() {
        return Err(io::Error::other(
            String::from_utf8_lossy(&output.stderr).trim().to_owned(),
        ));
    }
    Ok(String::from_utf8_lossy(&output.stdout)
        .trim_end_matches('\n')
        .to_owned())
}

/// The hook records each start time in the C locale, and other languages reorder or
/// join its words. Only the time format changes: the C character set would turn
/// other letters in a command into escape codes.
fn process_list() -> Command {
    let characters = ["LC_ALL", "LC_CTYPE", "LANG"]
        .iter()
        .filter_map(std::env::var_os)
        .find(|value| !value.is_empty());
    let mut command = Command::new("/bin/ps");
    command.env_remove("LC_ALL").env("LC_TIME", "C");
    if let Some(characters) = characters {
        command.env("LC_CTYPE", characters);
    }
    command
}

pub fn processes() -> io::Result<HashMap<u32, Process>> {
    let output = process_list()
        .args(["-axo", "pid=,ppid=,pgid=,tpgid=,lstart=,command="])
        .output()?;
    if !output.status.success() {
        return Err(io::Error::other("Cannot read process list"));
    }
    Ok(parse_processes(&String::from_utf8_lossy(&output.stdout)))
}

fn parse_processes(text: &str) -> HashMap<u32, Process> {
    let mut result = HashMap::new();
    for line in text.lines() {
        let fields: Vec<_> = line.split_whitespace().collect();
        if fields.len() < 10 {
            continue;
        }
        let Ok(pid) = fields[0].parse() else { continue };
        result.insert(
            pid,
            Process {
                parent: fields[1].parse().unwrap_or(0),
                group: fields[2].parse().unwrap_or(0),
                foreground: fields[3].parse().unwrap_or(0),
                started: fields[4..9].join(" "),
                command: redact(&fields[9..].join(" ")),
            },
        );
    }
    result
}

fn descendant_pids(parents: &HashMap<u32, u32>, roots: &HashSet<u32>) -> HashSet<u32> {
    let mut children = HashMap::<u32, Vec<u32>>::new();
    for (pid, parent) in parents {
        children.entry(*parent).or_default().push(*pid);
    }
    let mut selected = HashSet::new();
    let mut pending = roots.iter().copied().collect::<Vec<_>>();
    while let Some(pid) = pending.pop() {
        if !selected.insert(pid) {
            continue;
        }
        if let Some(descendants) = children.get(&pid) {
            pending.extend(descendants);
        }
    }
    selected
}

pub fn processes_for_roots(roots: &HashSet<u32>) -> io::Result<HashMap<u32, Process>> {
    if roots.is_empty() {
        return Ok(HashMap::new());
    }
    let output = Command::new("/bin/ps")
        .args(["-axo", "pid=,ppid="])
        .output()?;
    if !output.status.success() {
        return Err(io::Error::other("Cannot read process ancestry"));
    }
    let parents = String::from_utf8_lossy(&output.stdout)
        .lines()
        .filter_map(|line| {
            let mut fields = line.split_whitespace();
            Some((fields.next()?.parse().ok()?, fields.next()?.parse().ok()?))
        })
        .collect::<HashMap<u32, u32>>();
    let mut selected = descendant_pids(&parents, roots)
        .into_iter()
        .collect::<Vec<_>>();
    selected.sort_unstable();
    let identifiers = selected
        .iter()
        .map(u32::to_string)
        .collect::<Vec<_>>()
        .join(",");
    let output = process_list()
        .args([
            "-p",
            &identifiers,
            "-o",
            "pid=,ppid=,pgid=,tpgid=,lstart=,command=",
        ])
        .output()?;
    // Every selected process can exit between the ancestry scan and the detailed query.
    let all_exited =
        output.status.code() == Some(1) && output.stdout.is_empty() && output.stderr.is_empty();
    if !(output.status.success() || all_exited) {
        return Err(io::Error::other("Cannot read pane process details"));
    }
    Ok(parse_processes(&String::from_utf8_lossy(&output.stdout)))
}

pub fn belongs(pid: u32, root: u32, processes: &HashMap<u32, Process>) -> bool {
    let mut current = pid;
    for _ in 0..128 {
        if current == root {
            return true;
        }
        let Some(process) = processes.get(&current) else {
            return false;
        };
        if current == process.parent {
            return false;
        }
        current = process.parent;
    }
    false
}

static SECRETS: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(
    r#"(?i)(--?(?:password|passwd|token|api[-_]?key|secret|authorization)(?:=|\s+))('[^']*'|"[^"]*"|\S+)"#
).expect("constant credential pattern")
});
static ENV_SECRETS: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(
        r#"(?i)\b([A-Z0-9_]*(?:TOKEN|SECRET|PASSWORD|API_KEY)[A-Z0-9_]*=)('[^']*'|"[^"]*"|\S+)"#,
    )
    .expect("constant environment pattern")
});
static URL_SECRETS: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"https?://[^/\s]+:[^/\s]+@").expect("constant URL pattern"));

pub fn redact(command: &str) -> String {
    let clean: String = command
        .chars()
        .filter(|letter| !letter.is_control())
        .collect();
    let flags = SECRETS.replace_all(&clean, "${1}[hidden]");
    let environment = ENV_SECRETS.replace_all(&flags, "${1}[hidden]");
    URL_SECRETS
        .replace_all(&environment, "https://[hidden]@")
        .into_owned()
}

pub const ENTRY_FORMAT: &str = "#{window_id}\t#{window_index}\t#{window_active}\t#{pane_id}\t#{pane_current_path}\t#{@window_sidebar}\t#{pane_title}\t#{pane_active}\t#{host}\t#{pane_current_command}\t#{pane_pid}\t#{@window_sidebar_label}\t#{pane_last}\t#{@window_sidebar_seen}\t#{@window_sidebar_window_label}\t#{@window_sidebar_target}\t#{@window_sidebar_recovery}";

/// One `list-panes -a` answers both the shared renderer's pane discovery and its
/// entries, so an idle service spawns one tmux client per tick, not two.
pub fn row_format() -> String {
    format!(
        "{ENTRY_FORMAT}\t#{{session_id}}\t#{{pane_width}}\t#{{pane_height}}\t#{{@shared_sidebar}}"
    )
}

pub fn entries(
    socket: &str,
    session: &str,
    processes: &HashMap<u32, Process>,
) -> io::Result<Vec<Entry>> {
    let text = tmux(
        socket,
        &["list-panes", "-s", "-t", session, "-F", ENTRY_FORMAT],
    )?;
    Ok(parse_entries(&text, None, processes))
}

/// Parse rows already fetched with `row_format`, keeping only this session.
pub fn entries_from(text: &str, session: &str, processes: &HashMap<u32, Process>) -> Vec<Entry> {
    parse_entries(text, Some(session), processes)
}

fn parse_entries(
    text: &str,
    session: Option<&str>,
    processes: &HashMap<u32, Process>,
) -> Vec<Entry> {
    fn fields_of<'a>(line: &'a str, session: Option<&str>) -> Option<Vec<&'a str>> {
        let fields = line.split('\t').collect::<Vec<_>>();
        if session.is_some() && fields.len() != 21 {
            return None;
        }
        if fields.len() < 17 || session.is_some_and(|session| fields[17] != session) {
            return None;
        }
        Some(fields)
    }
    let mut result = Vec::new();
    for line in text.lines() {
        let Some(fields) = fields_of(line, session) else {
            continue;
        };
        if fields[5].is_empty() {
            result.push(entry(&fields, processes));
        }
    }
    for entry in &mut result {
        if !entry.window_active {
            entry.active = false;
        }
    }
    let active_content = text.lines().find_map(|line| {
        let fields = fields_of(line, session)?;
        (fields[2] == "1" && fields[7] == "1" && fields[5].is_empty()).then(|| fields[3])
    });
    if let Some(pane) = active_content {
        for entry in &mut result {
            entry.active = entry.window_active && entry.pane == pane;
        }
    }
    if !result.iter().any(|entry| entry.active)
        && let Some(entry) = result.iter_mut().find(|entry| entry.window_active)
    {
        entry.active = true;
    }
    result.sort_by_key(|entry| entry.index);
    result
}

fn entry(fields: &[&str], processes: &HashMap<u32, Process>) -> Entry {
    let root_pid = fields[10].parse().unwrap_or(0);
    let foreground = processes.get(&crate::commands::foreground(root_pid, processes));
    let mut command = foreground
        .map(|process| process.command.clone())
        .or_else(|| {
            processes
                .get(&root_pid)
                .map(|process| process.command.clone())
        })
        .unwrap_or_else(|| fields[9].to_owned());
    if command.contains("rc-troll-new-") {
        command = processes
            .get(&root_pid)
            .and_then(|process| process.command.split_whitespace().next())
            .and_then(|program| Path::new(program).file_name())
            .map(|name| name.to_string_lossy().into_owned())
            .unwrap_or_else(|| "shell".into());
    }
    let folder = Path::new(fields[4])
        .file_name()
        .unwrap_or_default()
        .to_string_lossy()
        .into_owned();
    let title = fields[6]
        .trim()
        .trim_start_matches(['✳', '✶', '✻', '✽', '✢', '*', ' ']);
    let title = if !fields[11].is_empty() {
        fields[11]
    } else if title.is_empty()
        || title == fields[8]
        || title == fields[8].split('.').next().unwrap_or_default()
        || title == fields[4]
        || title == folder
    {
        &command
    } else {
        title
    };
    Entry {
        window: fields[0].into(),
        pane: fields[3].into(),
        index: fields[1].parse().unwrap_or(0),
        title: title
            .chars()
            .filter(|letter| !letter.is_control())
            .collect(),
        folder,
        command,
        active: fields[2] == "1"
            && (fields[7] == "1" || fields[12] == "1" || fields[3] == fields[15]),
        window_active: fields[2] == "1",
        root_pid,
        state: String::new(),
        cwd: fields[4].into(),
        seen: fields[13].into(),
        window_label: fields[14].into(),
        recovery_available: fields[16] == "1",
        ..Entry::default()
    }
}

pub fn grouped(entries: Vec<Entry>) -> Vec<Entry> {
    let mut windows: Vec<Vec<Entry>> = Vec::new();
    for entry in entries {
        if let Some(window) = windows
            .last_mut()
            .filter(|window| window[0].window == entry.window)
        {
            window.push(entry);
        } else {
            windows.push(vec![entry]);
        }
    }
    let mut result = Vec::new();
    for mut window in windows {
        if window.len() == 1 {
            result.append(&mut window);
            continue;
        }
        let chosen = window
            .iter()
            .find(|entry| entry.active)
            .unwrap_or(&window[0]);
        let title = if chosen.window_label.is_empty() {
            format!("{} panes: {}", window.len(), chosen.folder)
        } else {
            chosen.window_label.clone()
        };
        result.push(Entry {
            title,
            folder: String::new(),
            group: true,
            active: chosen.window_active,
            ..chosen.clone()
        });
        for mut entry in window {
            entry.child = true;
            result.push(entry);
        }
    }
    result
}

pub fn matches(entry: &Entry, query: &str) -> bool {
    if query.trim().is_empty() {
        return true;
    }
    let haystack = format!(
        "{} {} {} {}",
        entry.index, entry.title, entry.folder, entry.command
    )
    .to_lowercase();
    query
        .to_lowercase()
        .split_whitespace()
        .all(|term| haystack.contains(term))
}

/// Selecting the current window fires `after-select-window`, which runs the
/// ensure, redraw, and auto-zoom hooks a second time. tmux decides after the
/// pane change, so a stale snapshot cannot skip a needed window select.
fn select_arguments(entry: &Entry) -> Vec<String> {
    vec![
        "if-shell".into(),
        "-F".into(),
        format!("#{{!=:#{{window_id}},{}}}", entry.window),
        format!(
            "select-pane -t {} ; select-window -t {}",
            entry.pane, entry.window
        ),
        format!("select-pane -t {}", entry.pane),
    ]
}

pub fn select(socket: &str, entry: &Entry) -> io::Result<()> {
    let arguments = select_arguments(entry);
    let references = arguments.iter().map(String::as_str).collect::<Vec<_>>();
    tmux(socket, &references)?;
    Ok(())
}

/// Mark a row seen without selecting its pane. The next snapshot reads the
/// same option and clears the dot.
pub fn ack(socket: &str, entry: &Entry) -> io::Result<()> {
    if entry.attention.is_empty() {
        return Ok(());
    }
    tmux(
        socket,
        &[
            "set-option",
            "-p",
            "-t",
            &entry.pane,
            "@window_sidebar_seen",
            &entry.attention,
        ],
    )?;
    Ok(())
}

pub fn swap_pane(socket: &str, source: &str, target: &str) -> io::Result<()> {
    tmux(socket, &["swap-pane", "-d", "-s", source, "-t", target])?;
    Ok(())
}

/// Move a window to the target row and shift the windows in between. tmux has
/// no insert for windows, so walk the source one adjacent swap at a time in a
/// single client call. The window keeps its id and takes the target's index.
pub fn reorder_window(socket: &str, session: &str, source: &str, target: &str) -> io::Result<()> {
    let rows = tmux(
        socket,
        &[
            "list-windows",
            "-t",
            session,
            "-F",
            "#{window_index}\t#{window_id}",
        ],
    )?;
    let mut order = rows
        .lines()
        .filter_map(|row| row.split_once('\t'))
        .collect::<Vec<_>>();
    order.sort_by_key(|(index, _)| index.parse::<u32>().unwrap_or(u32::MAX));
    let (Some(source_at), Some(target_at)) = (
        order.iter().position(|(_, id)| *id == source),
        order.iter().position(|(_, id)| *id == target),
    ) else {
        return Ok(());
    };
    if source_at == target_at {
        return Ok(());
    }
    let step: isize = if source_at < target_at { 1 } else { -1 };
    let mut arguments = Vec::new();
    let mut position = source_at;
    while position != target_at {
        let neighbor = order[(position as isize + step) as usize].1;
        arguments.extend(["swap-window", "-d", "-s", source, "-t", neighbor]);
        arguments.push(";");
        position = (position as isize + step) as usize;
    }
    arguments.pop();
    tmux(socket, &arguments)?;
    Ok(())
}

struct PaneBox {
    id: String,
    rail: bool,
    active: bool,
    last: bool,
    left: u16,
    top: u16,
}

fn window_panes(socket: &str, window: &str) -> io::Result<Vec<PaneBox>> {
    let rows = tmux(
        socket,
        &[
            "list-panes",
            "-t",
            window,
            "-F",
            "#{pane_id}\t#{@window_sidebar}\t#{pane_active}\t#{pane_last}\t#{pane_left}\t#{pane_top}",
        ],
    )?;
    let mut panes = Vec::new();
    for row in rows.lines() {
        let fields = row.split('\t').collect::<Vec<_>>();
        if fields.len() != 6 {
            continue;
        }
        let (Ok(left), Ok(top)) = (fields[4].parse::<u16>(), fields[5].parse::<u16>()) else {
            continue;
        };
        panes.push(PaneBox {
            id: fields[0].to_owned(),
            rail: fields[1] == "1",
            active: fields[2] == "1",
            last: fields[3] == "1",
            left,
            top,
        });
    }
    Ok(panes)
}

/// Resolve the pane that receives a join. tmux resolves a window target to the
/// active pane, and the sidebar is a pane too. When the sidebar is active,
/// a join on the window splits the sidebar and the new pane lands below it.
fn join_target(panes: &[PaneBox]) -> io::Result<&PaneBox> {
    let content = panes.iter().filter(|pane| !pane.rail).collect::<Vec<_>>();
    let index = content
        .iter()
        .position(|pane| pane.active)
        .or_else(|| content.iter().position(|pane| pane.last))
        .unwrap_or(0);
    content
        .get(index)
        .copied()
        .ok_or_else(|| io::Error::other("The target window has no content pane"))
}

/// Split a total size across cells, leaving one column or row for each border.
/// The first cells take the remainder, so the sizes differ by at most one.
fn cell_sizes(total: u16, count: u16) -> Option<Vec<u16>> {
    let space = total.checked_sub(count.checked_sub(1)?)?;
    let base = space / count;
    let extra = space % count;
    Some(
        (0..count)
            .map(|index| base + u16::from(index < extra))
            .collect(),
    )
}

/// Choose the grid for a content area. Two panes stay side by side when the
/// area is wide. Counts above two use square rows, and the last row spans.
fn grid_shape(count: u16, width: u16, height: u16) -> (u16, u16) {
    if count == 2 {
        return if width >= height { (1, 2) } else { (2, 1) };
    }
    let rows = (1..=u32::from(count))
        .find(|rows| rows * rows >= u32::from(count))
        .unwrap_or(u32::from(count)) as u16;
    let cols = u32::from(count).div_ceil(u32::from(rows)) as u16;
    (rows, cols)
}

/// Rebuild a tmux 3.8 layout as a grid: the rail keeps its width and the
/// content panes fill rows of about equal height. Older tmux returns a compact
/// layout string, so the join keeps its split and this function returns None.
fn grid_layout(raw: &str, rail: &str) -> Option<String> {
    let layout: Value = serde_json::from_str(raw).ok()?;
    let root = layout.get("L")?;
    let width = u16::try_from(root.get("w")?.as_u64()?).ok()?;
    let height = u16::try_from(root.get("h")?.as_u64()?).ok()?;
    let mut leaves = Vec::new();
    layout_leaves(root, &mut leaves);
    let rail_leaf = leaves
        .iter()
        .find(|leaf| leaf.get("I").and_then(Value::as_str) == Some(rail))?;
    let rail_width = u16::try_from(rail_leaf.get("w")?.as_u64()?).ok()?;
    let active = leaves
        .iter()
        .find(|leaf| leaf.get("a").and_then(Value::as_bool) == Some(true))
        .and_then(|leaf| leaf.get("I"))
        .and_then(Value::as_str)
        .map(str::to_owned);
    let mut content = leaves
        .iter()
        .filter(|leaf| leaf.get("I").and_then(Value::as_str) != Some(rail))
        .collect::<Vec<_>>();
    content.sort_by_key(|leaf| {
        (
            leaf.get("y").and_then(Value::as_u64).unwrap_or(0),
            leaf.get("x").and_then(Value::as_u64).unwrap_or(0),
        )
    });
    let count = u16::try_from(content.len()).ok()?;
    if count < 2 {
        return None;
    }
    let content_x = rail_width.checked_add(1)?;
    let content_width = width.checked_sub(content_x)?;
    let (rows, cols) = grid_shape(count, content_width, height);
    let row_heights = cell_sizes(height, rows)?;
    let mut remaining = count;
    let mut index = 0usize;
    let mut y = 0u16;
    let mut row_cells = Vec::with_capacity(rows as usize);
    for row_height in &row_heights {
        let in_row = cols.min(remaining);
        let widths = cell_sizes(content_width, in_row)?;
        let mut x = content_x;
        let mut pane_cells = Vec::with_capacity(in_row as usize);
        for (leaf, pane_width) in content[index..index + in_row as usize].iter().zip(&widths) {
            let id = leaf.get("I")?.as_str()?;
            pane_cells.push(leaf_cell(
                leaf,
                *pane_width,
                *row_height,
                x,
                y,
                active.as_deref() == Some(id),
            )?);
            x = x.checked_add(*pane_width + 1)?;
        }
        if in_row == 1 {
            row_cells.push(pane_cells.pop()?);
        } else {
            row_cells.push(serde_json::json!({
                "t": "h",
                "w": content_width,
                "h": row_height,
                "x": content_x,
                "y": y,
                "c": pane_cells,
            }));
        }
        index += in_row as usize;
        remaining -= in_row;
        y = y.checked_add(*row_height + 1)?;
    }
    let content_cell = if rows == 1 {
        row_cells.pop()?
    } else {
        serde_json::json!({
            "t": "v",
            "w": content_width,
            "h": height,
            "x": content_x,
            "y": 0,
            "c": row_cells,
        })
    };
    let children = vec![
        leaf_cell(
            rail_leaf,
            rail_width,
            height,
            0,
            0,
            active.as_deref() == Some(rail),
        )?,
        content_cell,
    ];
    Some(
        serde_json::json!({
            "V": layout.get("V").cloned().unwrap_or(serde_json::json!(2)),
            "L": {"t": "h", "w": width, "h": height, "x": 0, "y": 0, "c": children},
        })
        .to_string(),
    )
}

fn layout_leaves<'a>(cell: &'a Value, leaves: &mut Vec<&'a Value>) {
    if cell.get("t").and_then(Value::as_str) == Some("p") {
        leaves.push(cell);
    } else if let Some(children) = cell.get("c").and_then(Value::as_array) {
        for child in children {
            layout_leaves(child, leaves);
        }
    }
}

fn leaf_cell(
    source: &Value,
    width: u16,
    height: u16,
    x: u16,
    y: u16,
    active: bool,
) -> Option<Value> {
    let mut leaf = serde_json::Map::new();
    leaf.insert("t".into(), serde_json::json!("p"));
    leaf.insert("w".into(), serde_json::json!(width));
    leaf.insert("h".into(), serde_json::json!(height));
    leaf.insert("x".into(), serde_json::json!(x));
    leaf.insert("y".into(), serde_json::json!(y));
    leaf.insert("i".into(), source.get("i")?.clone());
    leaf.insert("I".into(), source.get("I")?.clone());
    if active {
        leaf.insert("a".into(), serde_json::json!(true));
    }
    Some(Value::Object(leaf))
}

/// Tile the content panes of the target window. The target window is not
/// current, so the change is unseen.
fn grid_content(socket: &str, window: &str, rail: &str) -> io::Result<()> {
    let raw = tmux(
        socket,
        &["display-message", "-p", "-t", window, "#{window_layout}"],
    )?;
    let Some(grid) = grid_layout(&raw, rail) else {
        return Ok(());
    };
    tmux(socket, &["select-layout", "-t", window, &grid])?;
    Ok(())
}

/// A window keeps at most four content panes, so each cell stays readable.
pub const MAX_CONTENT_PANES: usize = 4;

/// Move a pane into another window without making it active. The target is a
/// content pane, so a join never splits the sidebar. A window at the pane limit
/// refuses the join. A content area with one row or one column is tiled into a
/// balanced grid.
pub fn join_pane(socket: &str, pane: &str, window: &str) -> io::Result<()> {
    if content_panes(socket, window)? >= MAX_CONTENT_PANES {
        return Ok(());
    }
    let panes = window_panes(socket, window)?;
    let target = join_target(&panes)?;
    let content = panes.iter().filter(|pane| !pane.rail).collect::<Vec<_>>();
    let column = content.iter().all(|pane| pane.left == content[0].left);
    let row = content.iter().all(|pane| pane.top == content[0].top);
    let rail = panes
        .iter()
        .find(|pane| pane.rail)
        .map(|pane| pane.id.clone());
    tmux(
        socket,
        &["join-pane", "-d", "-s", pane, "-t", target.id.as_str()],
    )?;
    if let Some(rail) = rail
        && (row || column)
    {
        grid_content(socket, window, &rail)?;
    }
    Ok(())
}

/// Pull a pane out into its own window without making that window current.
/// The caller creates the sidebar there before it focuses the window.
pub fn break_pane(socket: &str, pane: &str) -> io::Result<String> {
    tmux(
        socket,
        &["break-pane", "-d", "-s", pane, "-P", "-F", "#{window_id}"],
    )
}

/// Focus one pane and its window. The pane is set before the window appears,
/// so the window paints with the dropped pane already active.
pub fn focus_pane(socket: &str, pane: &str, window: &str) -> io::Result<()> {
    tmux(
        socket,
        &[
            "select-pane",
            "-t",
            pane,
            ";",
            "select-window",
            "-t",
            window,
        ],
    )?;
    Ok(())
}

/// Count the content panes in a window. The sidebar can act on a row from an
/// older frame, so a join or break checks the live count before it removes the
/// last content pane and leaves the window holding only its sidebar.
pub fn content_panes(socket: &str, window: &str) -> io::Result<usize> {
    let rows = tmux(
        socket,
        &[
            "list-panes",
            "-t",
            window,
            "-F",
            "#{pane_id}\t#{@window_sidebar}",
        ],
    )?;
    Ok(rows
        .lines()
        .filter(|row| {
            row.split_once('\t')
                .is_some_and(|(_, role)| role.is_empty())
        })
        .count())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_join_tiles_the_content_around_the_rail() {
        let four = r#"{"V":2,"L":{"t":"h","w":167,"h":40,"x":0,"y":0,"c":[{"t":"p","w":28,"h":40,"x":0,"y":0,"i":1,"I":"%1"},{"t":"v","w":138,"h":40,"x":29,"y":0,"c":[{"t":"h","w":138,"h":10,"x":29,"y":0,"c":[{"t":"p","w":69,"h":10,"x":29,"y":0,"a":true,"i":2,"I":"%0"},{"t":"p","w":68,"h":10,"x":99,"y":0,"i":3,"I":"%6"}]},{"t":"p","w":138,"h":9,"x":29,"y":11,"i":4,"I":"%4"},{"t":"p","w":138,"h":19,"x":29,"y":21,"i":5,"I":"%2"}]}]}}"#;
        let grid = grid_layout(four, "%1").unwrap();
        let value: Value = serde_json::from_str(&grid).unwrap();
        let children = value["L"]["c"].as_array().unwrap();
        assert_eq!(children.len(), 2);
        assert_eq!(children[0]["I"].as_str(), Some("%1"));
        assert_eq!(children[0]["w"].as_u64(), Some(28));
        let content = &children[1];
        assert_eq!(content["t"].as_str(), Some("v"));
        let rows = content["c"].as_array().unwrap();
        assert_eq!(rows.len(), 2);
        let top = rows[0]["c"].as_array().unwrap();
        assert_eq!(top[0]["I"].as_str(), Some("%0"));
        assert_eq!(top[1]["I"].as_str(), Some("%6"));
        assert_eq!(top[0]["w"].as_u64(), Some(69));
        assert_eq!(top[1]["w"].as_u64(), Some(68));
        assert_eq!(rows[0]["h"].as_u64(), Some(20));
        assert_eq!(rows[1]["y"].as_u64(), Some(21));
        assert_eq!(rows[1]["h"].as_u64(), Some(19));
        assert_eq!(top[0]["a"].as_bool(), Some(true));
        let bottom = rows[1]["c"].as_array().unwrap();
        assert_eq!(bottom[0]["I"].as_str(), Some("%4"));
        assert_eq!(bottom[1]["I"].as_str(), Some("%2"));

        let three = r#"{"V":2,"L":{"t":"h","w":120,"h":40,"x":0,"y":0,"c":[{"t":"p","w":28,"h":40,"x":0,"y":0,"a":true,"i":0,"I":"%4"},{"t":"v","w":91,"h":40,"x":29,"y":0,"c":[{"t":"p","w":91,"h":10,"x":29,"y":0,"i":1,"I":"%3"},{"t":"p","w":91,"h":9,"x":29,"y":11,"i":2,"I":"%2"},{"t":"p","w":91,"h":19,"x":29,"y":21,"i":3,"I":"%5"}]}]}}"#;
        let grid = grid_layout(three, "%4").unwrap();
        let value: Value = serde_json::from_str(&grid).unwrap();
        assert_eq!(value["L"]["c"][0]["a"].as_bool(), Some(true));
        let rows = value["L"]["c"][1]["c"].as_array().unwrap();
        assert_eq!(rows.len(), 2);
        let top = rows[0]["c"].as_array().unwrap();
        assert_eq!(top.len(), 2);
        assert_eq!(top[0]["w"].as_u64(), Some(45));
        assert_eq!(rows[1]["t"].as_str(), Some("p"));
        assert_eq!(rows[1]["w"].as_u64(), Some(91));
        assert_eq!(rows[1]["y"].as_u64(), Some(21));
        assert_eq!(grid_layout("b25d,80x24,0,0", "%1"), None);
        assert_eq!(grid_layout(four, "%99"), None);
    }

    #[test]
    fn entries_from_keeps_only_the_named_session() {
        let row = |session: &str, pane: &str, title: &str| {
            [
                "@0", "0", "1", pane, "/work", "", title, "1", "host", "zsh", "1", "", "", "", "",
                "", "", session, "28", "40", "",
            ]
            .join("\t")
        };
        let text = format!(
            "{}\n{}",
            row("$1", "%1", "First"),
            row("$2", "%2", "Second")
        );
        let entries = entries_from(&text, "$1", &HashMap::new());
        assert_eq!(entries.len(), 1);
        assert_eq!(entries[0].title, "First");
        assert!(entries[0].active);
    }

    #[test]
    fn selecting_the_current_window_skips_the_window_command() {
        let entry = Entry {
            pane: "%1".into(),
            window: "@1".into(),
            ..Entry::default()
        };
        assert_eq!(
            select_arguments(&entry),
            vec![
                "if-shell",
                "-F",
                "#{!=:#{window_id},@1}",
                "select-pane -t %1 ; select-window -t @1",
                "select-pane -t %1"
            ]
        );
    }

    #[test]
    fn descendant_selection_keeps_roots_and_children_without_cycles() {
        let parents = HashMap::from([(10, 1), (11, 10), (12, 11), (20, 1), (30, 31), (31, 30)]);
        let selected = descendant_pids(&parents, &std::collections::HashSet::from([10, 30]));
        assert_eq!(
            selected,
            std::collections::HashSet::from([10, 11, 12, 30, 31])
        );
        assert!(descendant_pids(&parents, &std::collections::HashSet::new()).is_empty());
    }

    #[test]
    fn targeted_process_scan_keeps_process_identity_and_ancestry() {
        let mut child = Command::new("/bin/sleep").arg("5").spawn().unwrap();
        let root = std::process::id();
        let selected = processes_for_roots(&std::collections::HashSet::from([root]));
        child.kill().unwrap();
        child.wait().unwrap();
        let selected = selected.unwrap();
        assert!(belongs(child.id(), root, &selected));
        assert!(!selected[&root].started.is_empty());
        assert!(!selected[&root].command.is_empty());
        assert_eq!(selected[&root].started, processes().unwrap()[&root].started);
        assert!(
            processes_for_roots(&std::collections::HashSet::new())
                .unwrap()
                .is_empty()
        );
    }

    #[test]
    fn empty_and_whitespace_queries_match_all_titles() {
        let entry = Entry {
            title: "台灣 UTF8".into(),
            ..Entry::default()
        };
        for query in ["", " ", "\t\n", "\u{2003}"] {
            assert!(matches(&entry, query));
        }
        assert!(matches(&entry, "utf8"));
        assert!(!matches(&entry, "different"));
    }
    #[test]
    fn redacts_credentials_and_control_sequences() {
        assert_eq!(
            redact("tool --token 'sample value' --name example"),
            "tool --token [hidden] --name example"
        );
        assert!(!redact("tool https://name:sample@example.test").contains("sample"));
        assert!(!redact("SAMPLE_TOKEN=sample tool").contains("=sample"));
    }
    #[test]
    fn process_identity_requires_ancestry() {
        let processes = HashMap::from([(
            12,
            Process {
                parent: 11,
                group: 12,
                foreground: 12,
                started: String::new(),
                command: String::new(),
            },
        )]);
        assert!(belongs(12, 11, &processes));
        assert!(!belongs(12, 99, &processes));
    }
}
