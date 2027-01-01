mod ghostty;
use crate::i18n::{t, tf};
mod route;
mod run;

pub use ghostty::Tab;
use route::Route;
use run::{Runner, shell_quote, words};
use std::path::Path;

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Target {
    pub host: String,
    pub local: bool,
    pub folder: String,
    pub title: String,
    pub tty: String,
    pub pid: Option<i32>,
    pub started: String,
    pub term: String,
    pub pane: String,
    pub socket: String,
    pub alive: Option<bool>,
    pub refusal: Option<String>,
}

#[derive(Clone, Debug)]
pub struct Choice(Action);

#[derive(Clone, Debug)]
enum Action {
    Tab(Tab),
    Show {
        route: Route,
        session: String,
        name: String,
        pane: String,
        new_tab: bool,
    },
}

#[derive(Clone, Debug)]
pub enum Outcome {
    Status(Option<String>),
    Failed(String),
    Picker {
        label: String,
        choices: Vec<(String, Choice)>,
    },
}

pub(super) fn hostname(ssh: &str, command: &str) -> std::result::Result<String, String> {
    Runner::new().run(
        "/usr/bin/ssh",
        &words(&[
            "-T",
            "-o",
            "BatchMode=yes",
            "-o",
            "ConnectTimeout=5",
            "-o",
            "ClearAllForwardings=yes",
            "--",
            ssh,
            command,
        ]),
    )
}

pub fn tabs() -> Vec<Tab> {
    // The names only decorate the list. Diagnostics reports a refusal by macOS.
    ghostty::enumerate(&Runner::new()).unwrap_or_default()
}

/// For the check, which cannot change a permission of the owner.
pub fn refuse_control(refused: bool) {
    ghostty::REFUSED.store(refused, std::sync::atomic::Ordering::Relaxed);
}

/// Whether macOS refuses to let this app control Ghostty.
pub fn control_refused() -> bool {
    ghostty::REFUSED.load(std::sync::atomic::Ordering::Relaxed)
}

pub fn tab_label(target: &Target, tabs: &[Tab]) -> Option<String> {
    if !target.local || !target.pane.is_empty() {
        return None;
    }
    let (_, matches) = ghostty::matching(target, tabs);
    match matches.as_slice() {
        [] => None,
        [tab] => Some(tab.name.clone()),
        many => Some(tf("{count} tabs", &[("count", &many.len().to_string())])),
    }
}

type Result = std::result::Result<Outcome, String>;
fn done() -> Outcome {
    Outcome::Status(None)
}
fn outcome(result: Result) -> Outcome {
    result.unwrap_or_else(Outcome::Failed)
}

pub fn jump(target: &Target) -> Outcome {
    outcome(open(&Runner::new(), target))
}
pub fn choose(choice: &Choice) -> Outcome {
    let runner = Runner::new();
    outcome(match &choice.0 {
        Action::Tab(tab) => ghostty::focus(&runner, tab).map(|_| done()),
        Action::Show {
            route,
            session,
            new_tab: true,
            ..
        } => ghostty::new_tab(&runner, &route.attach_command(session)).map(|_| done()),
        Action::Show {
            route,
            session,
            name,
            pane,
            new_tab: false,
        } => switch_client(&runner, route, session, name, pane),
    })
}

fn open(runner: &Runner, target: &Target) -> Result {
    if let Some(reason) = &target.refusal {
        return Err(reason.clone());
    }
    if !target.socket.is_empty() && !Path::new(&target.socket).is_absolute() {
        return Err(t("the tmux socket path is invalid").into());
    }
    if !target.local {
        let route = Route::remote(&target.host, &target.socket).ok_or_else(|| {
            tf(
                "that session is on {host}, not on this machine",
                &[("host", &target.host)],
            )
        })?;
        if target.alive == Some(false) {
            return Err(tf(
                "that run has ended on {host}",
                &[("host", &target.host)],
            ));
        }
        return select_pane(runner, &route, target, None);
    }
    let mut local = target.clone();
    if let Some(pid) = target.pid.filter(|pid| *pid > 0) {
        let state = runner
            .run(
                "/bin/ps",
                &words(&["-p", &pid.to_string(), "-o", "tty=,stat=,lstart="]),
            )
            .map_err(|_| t("that session process has ended or changed"))?;
        let mut fields = state.split_whitespace();
        let tty = fields
            .next()
            .ok_or_else(|| t("cannot verify that session terminal"))?;
        let stat = fields
            .next()
            .ok_or_else(|| t("cannot verify that session process"))?;
        if stat.starts_with('Z')
            || (!target.started.is_empty()
                && !rc_troll_session::same_start(
                    &target.started,
                    &fields.collect::<Vec<_>>().join(" "),
                ))
        {
            return Err("that session process has ended or changed".into());
        }
        let tty = if tty == "??" {
            String::new()
        } else {
            format!("/dev/{tty}")
        };
        if !target.tty.is_empty() && target.tty != tty {
            return Err("that session terminal has changed".into());
        }
        local.tty = tty;
    }
    let route = Route::local(&target.socket);
    if !target.pane.is_empty() {
        return select_pane(runner, &route, &local, None);
    }
    let app = match target.term.as_str() {
        "Apple_Terminal" => "Terminal",
        "iTerm.app" => "iTerm",
        "WezTerm" => "WezTerm",
        "vscode" => "Code",
        _ => "Ghostty",
    };
    if app == "Ghostty" {
        let all_tabs = ghostty::enumerate(runner)?;
        let (folder, matches) = ghostty::matching(&local, &all_tabs);
        if !target.title.is_empty()
            && (matches.is_empty()
                || clients(runner, &route, None, &matches).is_ok_and(|tabs| !tabs.is_empty()))
        {
            return select_pane(runner, &route, &local, Some(all_tabs));
        }
        if !matches.is_empty() {
            return pick(runner, &folder, matches);
        }
    }
    ghostty::activate(runner, app);
    Err(format!("no tab found in that folder, raised {app}"))
}

const LIST: &str = "-F#{pane_id}\x1f#{window_id}\x1f#{session_attached}\x1f#{session_id}\x1f#{pane_tty}\x1f#{pane_current_path}\x1f#{pane_title}";

#[derive(Clone, Copy)]
struct Pane<'a> {
    id: &'a str,
    window: &'a str,
    attached: bool,
    session: &'a str,
    tty: &'a str,
    folder: &'a str,
    title: &'a str,
}

fn panes(listing: &str) -> Vec<Pane<'_>> {
    listing
        .lines()
        .filter_map(|line| {
            let [id, window, attached, session, tty, folder, title] =
                line.splitn(7, '\x1f').collect::<Vec<_>>().try_into().ok()?;
            Some(Pane {
                id,
                window,
                attached: attached.parse::<usize>().unwrap_or_default() > 0,
                session,
                tty,
                folder,
                title,
            })
        })
        .collect()
}

fn title_matches(title: &str, pane: &str) -> bool {
    let needle = title.trim().to_lowercase();
    if needle.is_empty() {
        return false;
    }
    let text = pane.to_lowercase();
    let Some((before, after)) = text.split_once(&needle) else {
        return false;
    };
    before
        .chars()
        .all(|c| c.is_whitespace() || (!c.is_alphanumeric() && !c.is_ascii_punctuation()))
        && (after.is_empty() || after.starts_with(" | "))
}

fn same_path(left: &Path, right: &Path) -> bool {
    !left.as_os_str().is_empty()
        && !right.as_os_str().is_empty()
        && (left == right
            || left
                .canonicalize()
                .ok()
                .zip(right.canonicalize().ok())
                .is_some_and(|(l, r)| l == r))
}
fn path_matches(folder: &str, pane: &str, local: bool) -> bool {
    folder.is_empty()
        || pane.is_empty()
        || Path::new(folder).ancestors().take(8).any(|p| {
            if local {
                same_path(p, Path::new(pane))
            } else {
                p == Path::new(pane)
            }
        })
}

fn select_pane(runner: &Runner, route: &Route, target: &Target, tabs: Option<Vec<Tab>>) -> Result {
    let local = target.local;
    let listed = route
        .tmux(runner, &["list-panes", "-a", LIST])
        .map_err(|_| {
            if local {
                t("tmux is not running at the recorded socket").into()
            } else {
                tf(
                    "cannot reach tmux on {host}",
                    &[("host", route.host.as_str())],
                )
            }
        })?;
    let listing = panes(&listed);
    let mut resolved = None;
    let mut matches_folder = |path: &str| {
        if path_matches(&target.folder, path, local) {
            return true;
        }
        if local {
            return false;
        }
        let remote = resolved.get_or_insert_with(|| {
            route
                .tmux(
                    runner,
                    &[
                        "run-shell",
                        &format!("cd -- {} && pwd -P", shell_quote(&target.folder)),
                    ],
                )
                .unwrap_or_default()
        });
        let canonical = remote.trim();
        canonical.starts_with('/') && path_matches(canonical, path, false)
    };

    let id = if !target.pane.is_empty() {
        target.pane.as_str()
    } else {
        if target.title.trim().is_empty() {
            return Err(if local {
                t("that session reports no tmux pane").into()
            } else {
                tf(
                    "that session reports no tmux pane on {host}",
                    &[("host", route.host.as_str())],
                )
            });
        }
        let named: Vec<_> = listing
            .iter()
            .filter(|pane| title_matches(&target.title, pane.title))
            .collect();
        let mut matches: Vec<_> = named
            .iter()
            .filter(|p| p.attached && matches_folder(p.folder))
            .map(|p| p.id)
            .collect();
        if !local && matches.is_empty() {
            matches.extend(named.iter().map(|p| p.id));
        }
        matches.sort_unstable();
        matches.dedup();
        if matches.len() != 1 {
            return Err(if local {
                t("no unique tmux pane matches that session").into()
            } else if matches.is_empty() {
                tf(
                    "no pane matches {title} on {host}",
                    &[("title", &target.title), ("host", route.host.as_str())],
                )
            } else {
                tf(
                    "multiple panes match {title} on {host}",
                    &[("title", &target.title), ("host", route.host.as_str())],
                )
            });
        }
        matches[0]
    };
    let pane = listing
        .iter()
        .filter(|p| p.id == id)
        .max_by_key(|p| p.attached)
        .ok_or_else(|| {
            if local {
                tf("pane {id} is gone", &[("id", id)])
            } else {
                tf(
                    "pane {id} is gone on {host}",
                    &[("id", id), ("host", route.host.as_str())],
                )
            }
        })?;
    if local && !target.tty.is_empty() {
        if target.tty != pane.tty {
            return Err(tf("pane {id} belongs to another terminal", &[("id", id)]));
        }
    } else {
        if local && target.folder.is_empty() {
            return Err(tf("cannot verify ownership of pane {id}", &[("id", id)]));
        }
        if !matches_folder(pane.folder) {
            return Err(if local {
                tf("pane {id} is at a different folder", &[("id", id)])
            } else {
                tf(
                    "pane {id} is at a different folder on {host}",
                    &[("id", id), ("host", route.host.as_str())],
                )
            });
        }
    }
    let window = format!("{}:{}", pane.session, pane.window);
    route
        .tmux(
            runner,
            &["select-window", "-t", &window, ";", "select-pane", "-t", id],
        )
        .map_err(|_| {
            if local {
                tf("could not select pane {id}", &[("id", id)])
            } else {
                tf(
                    "could not select pane {id} on {host}",
                    &[("id", id), ("host", route.host.as_str())],
                )
            }
        })?;
    if !pane.attached {
        let name = route
            .tmux(
                runner,
                &[
                    "display-message",
                    "-p",
                    "-t",
                    pane.session,
                    "#{session_name}",
                ],
            )
            .ok()
            .map(|s| s.trim().to_owned())
            .filter(|s| !s.is_empty())
            .unwrap_or_else(|| pane.session.into());
        let choices = [("Show in the current tab", false), ("Open a new tab", true)]
            .into_iter()
            .map(|(label, new_tab)| {
                (
                    t(label).into(),
                    Choice(Action::Show {
                        route: route.clone(),
                        session: pane.session.into(),
                        pane: id.into(),
                        name: name.clone(),
                        new_tab,
                    }),
                )
            })
            .collect();
        return Ok(Outcome::Picker {
            label: tf("No terminal shows {name}", &[("name", &name)]),
            choices,
        });
    }
    if !local && route.tab.is_empty() {
        return Ok(Outcome::Status(Some(if local {
            t("selected the pane").into()
        } else {
            tf(
                "selected the pane on {host}",
                &[("host", route.host.as_str())],
            )
        })));
    }
    let tabs = tabs.map_or_else(|| ghostty::enumerate(runner), Ok)?;
    if local {
        return focus_client(runner, route, id, pane.session, &tabs);
    }
    let matching = route.matching_tabs(runner, &tabs);
    if matching.is_empty() {
        return Err(if local {
            tf("selected, no tab named {tab} here", &[("tab", &route.tab)])
        } else {
            tf(
                "selected on {host}, no tab named {tab} here",
                &[("host", route.host.as_str()), ("tab", &route.tab)],
            )
        });
    }
    pick(runner, &route.tab, matching)
}

fn clients(
    runner: &Runner,
    route: &Route,
    session: Option<&str>,
    tabs: &[Tab],
) -> std::result::Result<Vec<Tab>, String> {
    let mut args = vec!["list-clients"];
    if let Some(id) = session {
        args.extend(["-t", id]);
    }
    args.push("-F#{client_tty}");
    let listing = route.tmux(runner, &args)?;
    Ok(tabs
        .iter()
        .filter(|tab| !tab.tty.is_empty() && listing.lines().any(|tty| tty == tab.tty))
        .cloned()
        .collect())
}

fn focus_client(runner: &Runner, route: &Route, pane: &str, session: &str, tabs: &[Tab]) -> Result {
    let matched = clients(runner, route, Some(session), tabs).map_err(|_| {
        tf(
            "selected pane {pane}, could not read tmux clients",
            &[("pane", pane)],
        )
    })?;
    if matched.is_empty() {
        ghostty::activate(runner, "Ghostty");
        return Err(tf(
            "selected pane {pane}, no matching Ghostty tab",
            &[("pane", pane)],
        ));
    }
    pick(runner, &tf("tmux pane {pane}", &[("pane", pane)]), matched)
}

fn switch_client(runner: &Runner, route: &Route, session: &str, name: &str, pane: &str) -> Result {
    route
        .tmux(runner, &["switch-client", "-t", session])
        .map_err(|_| tf("no tmux client could switch to {name}", &[("name", name)]))?;
    let tabs = ghostty::enumerate(runner)?;
    if route.host.is_empty() {
        return focus_client(runner, route, pane, session, &tabs);
    }
    let matched = route.matching_tabs(runner, &tabs);
    if matched.is_empty() {
        return Ok(Outcome::Status(Some(tf(
            "showing {name} on {host}",
            &[("name", name), ("host", &route.host)],
        ))));
    }
    pick(runner, &route.tab, matched)
}

fn pick(runner: &Runner, folder: &str, tabs: Vec<Tab>) -> Result {
    match tabs.as_slice() {
        [] => Err(t("no tab found in that folder").into()),
        [tab] => ghostty::focus(runner, tab).map(|_| done()),
        _ => {
            let name = Path::new(folder)
                .file_name()
                .and_then(|s| s.to_str())
                .unwrap_or(folder);
            let label = tf(
                "{count} tabs in {name}",
                &[("count", &tabs.len().to_string()), ("name", name)],
            );
            let choices = ghostty::pick_labels(&tabs)
                .into_iter()
                .zip(tabs.into_iter().map(|tab| Choice(Action::Tab(tab))))
                .collect();
            Ok(Outcome::Picker { label, choices })
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn title_matching_accepts_decorated_titles_with_a_suffix_only_at_the_boundary() {
        assert!(title_matches("review fixtures", "✳ Review fixtures | work"));
        assert!(!title_matches(
            "review fixtures",
            "Archived Review fixtures"
        ));
        assert!(!title_matches(
            "review fixtures",
            "Review fixtures tomorrow"
        ));
    }

    #[test]
    fn a_refused_target_never_dispatches_a_command() {
        let target = Target {
            refusal: Some("stale remote".into()),
            ..Target::default()
        };
        assert!(matches!(jump(&target), Outcome::Failed(s) if s == "stale remote"));
    }
}
