use regex::Regex;
use serde_json::{Value, json};
use std::sync::LazyLock;

macro_rules! pattern {
    ($name:ident,$pattern:literal) => {
        static $name: LazyLock<Regex> =
            LazyLock::new(|| Regex::new($pattern).expect("static regex"));
    };
}
pattern!(OP, r"tools\.(\w+)\s*\(");
pattern!(CMD, r#"cmd\s*:\s*("(?:\\.|[^"\\])*")"#);
pattern!(TICK, r"cmd\s*:\s*`([^`]*)`");
pattern!(JOBS, r"jobs\s*=\s*\[\s*`([^`]*)`");
pattern!(CHARS, r#"chars\s*:\s*("(?:\\.|[^"\\])*")"#);
pattern!(PATH, r#"path\s*:\s*("(?:\\.|[^"\\])*")"#);
pattern!(SESSION, r"session_id\s*:\s*(\d+)");
pattern!(STDIN, r"tools\.write_stdin\(\{session_id:(\d+)");
pattern!(PATCH, r"\*\*\* (?:Update|Add|Delete) File: ([^\n]+)");
pattern!(CELL, r"Script running with cell ID (\d+)");
pattern!(SESSION_ID, r#""session_id":(\d+)"#);
pattern!(EXIT, r#""exit_code":(-?\d+)"#);
pattern!(
    BACKGROUND,
    r"(?:Command running in background with |was moved to the background \()ID: (\w+)\)?[^.]*\. Output is being written to: ([^\s]+)"
);
pattern!(
    NOTICE,
    r"(?s)<task-notification>.*?<task-id>([^<]+)</task-id>.*?<status>([^<]+)</status>"
);
pattern!(
    AGENT,
    r"(?s)Async agent launched successfully\..*?agentId: (\w+)"
);
pattern!(
    AGENT_OUTPUT,
    r"(?s)Async agent launched successfully\..*?output_file: ([^\s]+)"
);

fn capture<'a>(pattern: &Regex, value: &'a str) -> Option<&'a str> {
    Some(pattern.captures(value)?.get(1)?.as_str())
}
fn decode(text: &str) -> String {
    serde_json::from_str::<String>(text).unwrap_or_else(|_| text.trim_matches('"').into())
}
/// A console shows the whole command of a background task. A longer one is not for reading.
const COMMAND_LIMIT: usize = 4000;

fn limited(text: &str, limit: usize) -> String {
    let mut kept: String = text.chars().take(limit).collect();
    if kept.len() < text.len() {
        kept.push('…');
    }
    kept
}

fn short(text: &str) -> String {
    let text = text.split_whitespace().collect::<Vec<_>>().join(" ");
    if text.chars().count() <= 180 {
        return text;
    }
    text.chars().take(179).chain(['…']).collect()
}

fn presentation<'a>(name: &'a str, op: &str) -> (&'a str, &'static str) {
    match (name, op) {
        ("exec", "apply_patch") => ("Edit", "edit"),
        ("exec", "write_stdin") => ("Shell input", "shell"),
        ("exec", "view_image") => ("View image", "image"),
        ("exec", "web__run") => ("Web", "web"),
        ("Bash" | "BashOutput" | "shell" | "exec" | "bash" | "powershell", _) => ("Shell", "shell"),
        ("Read" | "read", _) => ("Read", "read"),
        ("Write" | "Edit" | "MultiEdit" | "NotebookEdit" | "write" | "edit", _) => ("Edit", "edit"),
        ("Glob" | "Grep" | "grep" | "find" | "ls", _) => ("Search", "search"),
        ("WebFetch" | "WebSearch", _) => ("Web", "web"),
        ("Task" | "Agent", _) => ("Subagent", "agent"),
        ("TodoWrite" | "update_plan", _) => ("Plan", "plan"),
        ("Skill", _) => ("Skill", "skill"),
        ("Monitor", _) => ("Monitor", "task"),
        ("TaskStop", _) => ("Stop task", "task"),
        ("CronCreate" | "CronList" | "CronDelete" | "ScheduleWakeup", _) => {
            ("Schedule", "schedule")
        }
        _ => (name, "tool"),
    }
}
fn exec_summary(op: &str, raw: &str) -> Option<String> {
    match op {
        "exec_command" => capture(&CMD, raw)
            .map(decode)
            .filter(|s| !s.trim().is_empty())
            .or_else(|| {
                capture(&TICK, raw)
                    .filter(|s| !s.trim().is_empty())
                    .map(str::to_owned)
            })
            .or_else(|| capture(&JOBS, raw).map(str::to_owned)),
        "write_stdin" => Some(
            capture(&CHARS, raw)
                .map(decode)
                .filter(|s| !s.trim().is_empty())
                .unwrap_or_else(|| {
                    capture(&SESSION, raw)
                        .map_or_else(|| "stdin".into(), |id| format!("session {id}"))
                }),
        ),
        "view_image" => Some(capture(&PATH, raw).map_or_else(|| "image".into(), decode)),
        "web__run" => Some("open search results".into()),
        "apply_patch" => Some(capture(&PATCH, raw).unwrap_or("patch").into()),
        _ => None,
    }
}
fn summary(name: &str, op: &str, data: &Value) -> String {
    let decoded;
    let data = if let Some(raw) = data.as_str() {
        if matches!(name, "exec" | "shell")
            && let Some(text) = exec_summary(op, raw)
            && !text.trim().is_empty()
        {
            return short(&text);
        }
        let raw = raw.trim();
        if !raw.starts_with(['{', '[']) {
            return short(raw);
        }
        let Ok(parsed) = serde_json::from_str::<Value>(raw) else {
            return short(raw);
        };
        decoded = parsed;
        &decoded
    } else {
        data
    };
    let Some(map) = data.as_object() else {
        return if data.is_null() {
            "None".into()
        } else {
            short(&data.to_string())
        };
    };
    let keys: &[&str] = match name {
        "Bash" | "bash" | "powershell" => &["command"],
        "BashOutput" => &["bash_id"],
        "Read" | "Write" | "Edit" | "MultiEdit" => &["file_path"],
        "NotebookEdit" => &["notebook_path"],
        "Glob" | "Grep" | "grep" | "find" => &["pattern", "path"],
        "read" | "write" | "edit" => &["path"],
        // Without a folder it lists the one of the session.
        "ls" if map.get("path").is_none_or(Value::is_null) => return ".".into(),
        "ls" => &["path"],
        "Task" | "Agent" => &["description"],
        "WebFetch" => &["url"],
        "WebSearch" => &["query"],
        "Skill" => &["skill"],
        "exec" => &["cmd", "command"],
        "shell" => &["command", "cmd"],
        "apply_patch" => &["path"],
        _ => &[],
    };
    keys.iter()
        .filter_map(|k| map.get(*k))
        .chain(map.values())
        .filter_map(Value::as_str)
        .find(|s| !s.trim().is_empty())
        .map_or_else(
            || {
                short(
                    &map.keys()
                        .map(String::as_str)
                        .collect::<Vec<_>>()
                        .join(", "),
                )
            },
            short,
        )
}

pub fn make(id: &str, name: &str, data: &Value) -> Value {
    let raw = data.as_str().unwrap_or_default();
    let op = capture(&OP, raw).unwrap_or("");
    let (label, kind) = presentation(name, op);
    let mut result = json!({"id":id,"name":name,"label":label,"kind":kind,"summary":summary(name,op,data),"status":"running"});
    if name == "exec"
        && let Some(session) = capture(&STDIN, raw).and_then(|v| v.parse::<u64>().ok())
    {
        result["sessionId"] = session.into();
    }
    if name == "wait" {
        let parsed = serde_json::from_str::<Value>(raw).ok();
        if let Some(cell) = parsed
            .as_ref()
            .unwrap_or(data)
            .get("cell_id")
            .filter(|v| !v.is_null())
        {
            result["cellId"] = cell
                .as_str()
                .map(str::to_owned)
                .unwrap_or_else(|| cell.to_string())
                .into();
        }
    }
    if name == "Bash" && data["run_in_background"] == true {
        result["background"] = true.into();
    }
    // Any command can move to the background later. The timeline drops this when it did not.
    if name == "Bash"
        && let Some(command) = data["command"].as_str()
    {
        result["command"] = limited(command, COMMAND_LIMIT).into();
    }
    let fields: &[&str] = match name {
        "Agent" | "Task" => &["subagent_type", "description"],
        "CronCreate" => &["cron", "prompt", "recurring"],
        "ScheduleWakeup" => &["delaySeconds", "prompt"],
        _ => &[],
    };
    for key in fields {
        let v = &data[key];
        if v.as_str().is_some_and(|s| !s.trim().is_empty())
            || matches!(name, "CronCreate") && v.is_boolean()
            || name == "ScheduleWakeup" && (v.is_i64() || v.is_u64() || v.is_boolean())
        {
            result[key] = v.clone();
        }
    }
    for (tool, key, dest) in [
        ("CronDelete", "id", "deleteId"),
        ("TaskStop", "task_id", "stopTaskId"),
    ] {
        if tool == name && data[key].is_string() {
            result[dest] = data[key].clone()
        }
    }
    result
}
/// Claude Code moves a command to the background when it runs past its timeout, or when a
/// message arrives. Only the start of the result counts, because the rest can be output of
/// the command.
pub fn moved_to_background(text: &str) -> bool {
    [
        "Command did not complete within its ",
        "Command was moved to the background (ID: ",
    ]
    .iter()
    .any(|start| text.starts_with(start))
}
pub fn background(text: &str) -> Option<(&str, &str)> {
    let cap = BACKGROUND.captures(text)?;
    Some((
        cap.get(1)?.as_str(),
        cap.get(2)?.as_str().trim_end_matches(['.', ',', ';']),
    ))
}
pub fn notification(text: &str) -> Option<(&str, &str)> {
    let cap = NOTICE.captures(text)?;
    Some((cap.get(1)?.as_str().trim(), cap.get(2)?.as_str().trim()))
}
/// The tool result of an async `Agent` call reports a launch, not a finish.
/// Keep the task id so the completion notification can close it.
pub fn agent_launch(text: &str) -> Option<(&str, Option<&str>)> {
    if !text.contains("Async agent launched successfully") {
        return None;
    }
    Some((capture(&AGENT, text)?, capture(&AGENT_OUTPUT, text)))
}
pub fn cell(text: &str) -> Option<&str> {
    capture(&CELL, text)
}
pub fn session(text: &str) -> Option<i64> {
    capture(&SESSION_ID, text)?.parse().ok()
}
pub fn exit_code(text: &str) -> Option<i64> {
    text.contains("\"exit_code\"").then(|| {
        capture(&EXIT, text)
            .and_then(|s| s.parse().ok())
            .unwrap_or(0)
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_background_shell_carries_its_whole_command() {
        let command = format!(
            "for part in unit native; do\n  {}\ndone",
            "gate ".repeat(60)
        );
        let tool = make(
            "c",
            "Bash",
            &json!({"command":command,"run_in_background":true}),
        );
        assert_eq!(tool["command"], command.as_str());
        assert_eq!(tool["summary"].as_str().unwrap().chars().count(), 180);
        let long = "語".repeat(COMMAND_LIMIT + 5);
        let tool = make(
            "c",
            "Bash",
            &json!({"command":long,"run_in_background":true}),
        );
        assert_eq!(
            tool["command"].as_str().unwrap().chars().count(),
            COMMAND_LIMIT + 1
        );
    }
}
