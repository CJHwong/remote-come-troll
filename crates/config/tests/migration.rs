use rc_troll_config::{Config, Migration};
use std::{fs, os::unix::fs::PermissionsExt, path::PathBuf};

struct Setup {
    _root: tempfile::TempDir,
    dest: PathBuf,
    server: PathBuf,
    routes: PathBuf,
}
impl Setup {
    fn new() -> Self {
        let root = tempfile::tempdir().unwrap();
        let dest = root.path().join("canonical/config.toml");
        let server = root.path().join("rc-troll.toml");
        let routes = root.path().join("routes.json");
        fs::write(&server, "[server]\nport=8911\n[connect]\nkey_path='~/.local/test/key.json'\n[[remote]]\nname='office'\nssh='off'\n").unwrap();
        fs::write(&routes,r#"{"Office-Mac":{"events":["ssh","-o","BatchMode=yes","off","events"],"tmux":["ssh","off","tmux"],"tab":"office"},"Other":{"events":["tool","capture"]}}"#).unwrap();
        Self {
            _root: root,
            dest,
            server,
            routes,
        }
    }
    fn plan(&self) -> Migration {
        Migration::discover(Some(&self.dest), Some(&self.server), Some(&self.routes)).unwrap()
    }
}

#[test]
fn preview_preserves_alias_identity_commands_and_permissions() {
    let f = Setup::new();
    let plan = f.plan();
    assert!(plan.conflicts().is_empty());
    assert!(!f.dest.parent().unwrap().exists());
    plan.apply().unwrap();
    let config = Config::load(Some(&f.dest)).unwrap();
    assert_eq!(config.server.port, 8911);
    assert_eq!(config.remote[0].event_host.as_deref(), Some("Office-Mac"));
    assert_eq!(
        config.routes()["Office-Mac"].events,
        ["ssh", "-o", "BatchMode=yes", "off", "events"]
    );
    assert_eq!(config.routes()["Other"].events, ["tool", "capture"]);
    assert_eq!(
        fs::metadata(&f.dest).unwrap().permissions().mode() & 0o777,
        0o600
    );
    let snapshot = fs::read(&f.dest).unwrap();
    let again = f.plan();
    assert!(again.summary().contains("Already up to date"));
    again.apply().unwrap();
    assert_eq!(fs::read(&f.dest).unwrap(), snapshot);
}

#[test]
fn conflicts_and_concurrent_edits_never_overwrite_inputs() {
    let f = Setup::new();
    let plan = f.plan();
    fs::write(&f.routes, "{}").unwrap();
    assert!(plan.apply().is_err());
    assert!(!f.dest.exists());
    fs::create_dir(f.dest.parent().unwrap()).unwrap();
    let current = "version=1\n[server]\nport=8888\n";
    fs::write(&f.dest, current).unwrap();
    let plan = f.plan();
    assert_eq!(plan.conflicts(), ["server.port"]);
    assert!(plan.apply().is_err());
    assert_eq!(fs::read_to_string(&f.dest).unwrap(), current);
}

#[test]
fn two_event_hosts_on_one_ssh_destination_are_not_arbitrarily_merged() {
    let f = Setup::new();
    fs::write(
        &f.routes,
        r#"{"alpha":{"tmux":["ssh","off","tmux"]},"beta":{"tmux":["ssh","off","tmux"]}}"#,
    )
    .unwrap();
    f.plan().apply().unwrap();
    let config = Config::load(Some(&f.dest)).unwrap();
    assert!(config.remote[0].route.is_none());
    assert_eq!(config.routes().len(), 2);
}

#[test]
fn cli_port_override_wins_over_the_config() {
    let f = Setup::new();
    f.plan().apply().unwrap();
    let config = Config::load_with(Some(&f.dest), Some(9941), &[]).unwrap();
    assert_eq!(config.server.port, 9941);
    assert_eq!(config.connect.port, Some(9941));
}

#[test]
fn shorthand_aliases_support_overrides_and_explicit_disabled_commands() {
    let f = Setup::new();
    fs::write(
        &f.server,
        r#"
remotes = ["lab", "office"]
[agents]
codex_home="~/.codex"
[[remote]]
name="office"
ssh="code@example"
claude_config_dir="~/.private-claude"
[remote.route]
events=[]
tab="Remote window"
tmux="/opt/test/tmux"
"#,
    )
    .unwrap();
    let c = Config::load(Some(&f.server)).unwrap();
    assert_eq!(
        c.remote.iter().map(|r| r.name.as_str()).collect::<Vec<_>>(),
        ["lab", "office"]
    );
    assert!(c.agents.infer_claude_profiles);
    assert!(!c.agents.infer_codex_home);
    assert_eq!(c.remote[0].ssh, "lab");
    assert!(c.remote[0].needs_event_host_lookup());
    assert!(c.remote[1].infer_codex_home);
    assert!(!c.remote[1].infer_claude_profiles);
    let routes = c.routes();
    assert_eq!(routes["office"].tmux.last().unwrap(), "/opt/test/tmux");
    assert!(routes["office"].events.is_empty());
    assert_eq!(routes["office"].tab, "Remote window");
    assert_eq!(
        routes["lab"].events.last().unwrap(),
        ".local/state/rc-troll/bin/rc-troll stream"
    );
}

#[test]
fn verbose_config_compacts_without_changing_commands_or_pairing_identity() {
    let f = Setup::new();
    let mut config = Config::default();
    config
        .agents
        .claude_config_dirs
        .push("~/.claude-ollama".into());
    config.connect.allow = vec!["a".repeat(64)];
    let mut remote = rc_troll_config::RemoteConfig {
        name: "office".into(),
        ssh: "office".into(),
        event_host: Some("Office-Host".into()),
        ..Default::default()
    };
    let mut route = remote.menu_route();
    *route.tmux.last_mut().unwrap() = "/opt/homebrew/bin/tmux".into();
    route.attach = vec![
        "/tmp/custom attach".into(),
        "office".into(),
        "--".into(),
        "/opt/homebrew/bin/tmux".into(),
    ];
    route.tab = "Office window".into();
    remote.route = Some(route.clone());
    config.remote.push(remote);
    fs::write(&f.server, toml::to_string_pretty(&config).unwrap()).unwrap();
    fs::write(&f.routes, "{}").unwrap();
    f.plan().apply().unwrap();
    let text = fs::read_to_string(&f.dest).unwrap();
    assert!(text.contains("remotes = [\"office\"]"));
    assert!(!text.contains("ControlMaster"));
    assert!(!text.contains("BatchMode"));
    assert!(!text.contains("claude_config_dirs"));
    assert!(!text.contains("codex_home"));
    assert!(text.contains("tmux = \"/opt/homebrew/bin/tmux\""));
    let loaded = Config::load(Some(&f.dest)).unwrap();
    assert_eq!(loaded.routes()["Office-Host"], route);
    assert_eq!(loaded.connect.allow, config.connect.allow);
    assert!(loaded.agents.infer_claude_profiles && loaded.remote[0].infer_codex_home);
    let again = f.plan();
    assert!(again.conflicts().is_empty(), "{:?}", again.conflicts());
    assert!(
        again.summary().contains("Already up to date"),
        "{}",
        again.summary()
    );
}

#[test]
fn unmatched_legacy_navigation_is_not_enabled_implicitly() {
    let f = Setup::new();
    fs::write(&f.routes, "{}").unwrap();
    f.plan().apply().unwrap();
    assert!(Config::load(Some(&f.dest)).unwrap().routes().is_empty());
}

#[test]
fn legacy_route_with_local_tmux_fallback_keeps_its_navigation_behavior() {
    let f = Setup::new();
    fs::write(&f.server,"version=1\n[[remote]]\nname='office'\nssh='office'\n[remote.route]\nevents=['legacy-stream']\n").unwrap();
    fs::write(&f.routes, "{}").unwrap();
    f.plan().apply().unwrap();
    let config = Config::load(Some(&f.dest)).unwrap();
    assert!(!config.remote[0].shorthand);
    assert_eq!(config.routes()["office"].events, ["legacy-stream"]);
    assert!(config.routes()["office"].tmux.is_empty());
}

#[test]
fn upgrades_only_the_old_default_stream_command() {
    let f = Setup::new();
    fs::write(
        &f.server,
        r#"
[routes.first]
events=["ssh","one","python3 .local/state/rc-troll/bin/stream-events.py"]
[routes.custom]
events=["ssh","two","python3 /other/stream-events.py"]
"#,
    )
    .unwrap();
    let routes = Config::load(Some(&f.server)).unwrap().routes();
    assert_eq!(
        routes["first"].events[2],
        ".local/state/rc-troll/bin/rc-troll stream"
    );
    assert_eq!(
        routes["custom"].events[2],
        "python3 /other/stream-events.py"
    );
}
