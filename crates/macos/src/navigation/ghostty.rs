use super::{
    Target, path_matches,
    run::{Runner, words},
};
use crate::i18n::{t, tf};
use std::{
    collections::HashMap,
    path::Path,
    sync::atomic::{AtomicBool, Ordering},
};

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Tab {
    window: String,
    tab: String,
    pub(super) name: String,
    folder: String,
    pub(super) tty: String,
    surface: String,
}

const ENUMERATE: &str = r#"if application "Ghostty" is not running then return ""
tell application "Ghostty"
    set fs to ASCII character 31
    set out to ""
    repeat with w in windows
        repeat with t in tabs of w
            repeat with term in terminals of t
                set tt to ""
                set sid to ""
                try
                    set tt to tty of term as text
                    set sid to id of term as text
                end try
                set out to out & (id of w) & fs & (id of t) & fs & (name of t) & fs & (working directory of term) & fs & tt & fs & sid & linefeed
            end repeat
        end repeat
    end repeat
    return out
end tell"#;

/// Whether macOS refused the last Apple event to Ghostty. Diagnostics shows it.
pub(crate) static REFUSED: AtomicBool = AtomicBool::new(false);

const BLOCKED: &str =
    "macOS blocks control of Ghostty. Allow it in System Settings, Privacy & Security, Automation.";

/// Run one script that controls Ghostty. A refusal by macOS gets words that name the
/// permission, because its own text does not say where to change it.
fn control(runner: &Runner, arguments: &[&str]) -> Result<String, String> {
    explain(runner.run("/usr/bin/osascript", &words(arguments)))
}

fn explain(result: Result<String, String>) -> Result<String, String> {
    let refused = matches!(&result, Err(error) if error.contains("(-1743)"));
    // An empty listing can mean that Ghostty does not run, which proves no permission.
    if refused
        || result
            .as_ref()
            .is_ok_and(|output| !output.trim().is_empty())
    {
        REFUSED.store(refused, Ordering::Relaxed);
    }
    if refused {
        return Err(t(BLOCKED).into());
    }
    result
}

/// The open tabs. Only a refusal is an error: a jump can still go on without a listing that
/// failed for another reason.
pub(super) fn enumerate(runner: &Runner) -> Result<Vec<Tab>, String> {
    parse_tabs(control(runner, &["-e", ENUMERATE]))
}

fn parse_tabs(listing: Result<String, String>) -> Result<Vec<Tab>, String> {
    let listing = match listing {
        Err(error) if error == t(BLOCKED) => return Err(error),
        other => other.unwrap_or_default(),
    };
    Ok(listing
        .lines()
        .filter_map(|line| {
            let [window, tab, name, folder, tty, surface] =
                line.split('\x1f').collect::<Vec<_>>().try_into().ok()?;
            Some(Tab {
                window: String::from(window),
                tab: String::from(tab),
                name: String::from(name),
                folder: String::from(folder),
                tty: String::from(tty),
                surface: String::from(surface),
            })
        })
        .collect())
}

pub(super) fn pick_labels(tabs: &[Tab]) -> Vec<String> {
    let mut counts = HashMap::new();
    for tab in tabs {
        *counts.entry((&tab.window, &tab.tab)).or_insert(0) += 1;
    }
    let mut indices = HashMap::new();
    tabs.iter()
        .map(|tab| {
            let key = (&tab.window, &tab.tab);
            let index = indices.entry(key).or_insert(0);
            *index += 1;
            if counts[&key] > 1 {
                tf(
                    "{name} (split {index})",
                    &[("name", &tab.name), ("index", &index.to_string())],
                )
            } else {
                tab.name.clone()
            }
        })
        .collect()
}

pub(super) fn matching(target: &Target, tabs: &[Tab]) -> (String, Vec<Tab>) {
    let by_tty: Vec<_> = tabs
        .iter()
        .filter(|tab| !target.tty.is_empty() && target.tty == tab.tty)
        .collect();
    if let [tab] = by_tty.as_slice() {
        if target.pid.is_some()
            || (!target.folder.is_empty() && path_matches(&target.folder, &tab.folder, true))
        {
            return (tab.folder.clone(), vec![(*tab).clone()]);
        }
        return (String::new(), Vec::new());
    }
    let mut folder = String::new();
    let mut by_folder = Vec::new();
    let home = std::env::var_os("HOME").map(std::path::PathBuf::from);
    for ancestor in Path::new(&target.folder).ancestors().take(4) {
        by_folder = tabs
            .iter()
            .filter(|tab| super::same_path(ancestor, Path::new(&tab.folder)))
            .cloned()
            .collect();
        if !by_folder.is_empty() {
            folder = ancestor.to_string_lossy().into_owned();
            break;
        }
        if home.as_deref() == Some(ancestor) {
            break;
        }
    }
    if !target.title.is_empty() {
        let candidates = if by_folder.is_empty() {
            tabs
        } else {
            &by_folder
        };
        let title = target.title.to_lowercase();
        let named: Vec<_> = candidates
            .iter()
            .filter(|tab| tab.name.to_lowercase().contains(&title))
            .cloned()
            .collect();
        if named.len() == 1 {
            if folder.is_empty() {
                folder = target.folder.clone();
            }
            return (folder, named);
        }
    }
    (folder, by_folder)
}

pub(super) fn focus(runner: &Runner, tab: &Tab) -> Result<(), String> {
    // Dynamic values travel in argv; no window or surface title is AppleScript source.
    let script = r#"on run args
        set {wid, tid, sid, termTTY} to args
        tell application "Ghostty"
            set targetWindow to first window whose id is wid
            set targetTab to first tab of targetWindow whose id is tid
            select tab targetTab
            if sid is not "" then
                focus (first terminal of targetTab whose id is sid)
            else if termTTY is not "" then
                focus (first terminal of targetTab whose tty is termTTY)
            end if
            activate window targetWindow
            activate
        end tell
    end run"#;
    let arguments = ["-e", script, &tab.window, &tab.tab, &tab.surface, &tab.tty];
    control(runner, &arguments)
        .map(|_| ())
        .map_err(|e| tf("could not select the tab: {error}", &[("error", &e)]))
}

pub(super) fn new_tab(runner: &Runner, command: &str) -> Result<(), String> {
    let script = r#"on run args
        set launchCommand to item 1 of args
        tell application "Ghostty"
            set configuration to new surface configuration
            set command of configuration to launchCommand
            if (count of windows) is 0 then
                new window with configuration configuration
            else
                new tab in (front window) with configuration configuration
            end if
            activate
        end tell
    end run"#;
    control(runner, &["-e", script, command])
        .map(|_| ())
        .map_err(|e| tf("could not open a tab: {error}", &[("error", &e)]))
}
pub(super) fn activate(runner: &Runner, name: &str) {
    // name comes exclusively from the known terminal names in navigation::jump.
    let script =
        format!(r#"if application "{name}" is running then tell application "{name}" to activate"#);
    let _ = runner.run("/usr/bin/osascript", &words(&["-e", &script]));
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_refused_listing_names_the_permission() {
        let refusal =
            "31:50: execution error: Not authorized to send Apple events to Ghostty. (-1743)";
        let error = parse_tabs(explain(Err(refusal.into()))).unwrap_err();
        assert!(error.contains("Automation"), "{error}");
        assert!(REFUSED.load(Ordering::Relaxed));
        explain(Ok(String::new())).unwrap();
        assert!(REFUSED.load(Ordering::Relaxed), "Ghostty may not run");
        let other = parse_tabs(explain(Err("command timed out".into())));
        assert_eq!(other, Ok(Vec::new()));
        explain(Ok("a tab".into())).unwrap();
        assert!(!REFUSED.load(Ordering::Relaxed));
    }
}
