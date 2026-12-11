//! Exercise the public binary and hook installer using disposable profiles.
use std::{
    fs,
    io::Write,
    path::Path,
    process::{Command, Stdio},
};

fn invoke(home: &Path) -> Command {
    let mut command = Command::new(env!("CARGO_BIN_EXE_rc-troll"));
    command
        .env("HOME", home)
        .env("AGENT_STAT_DIR", home.join("events"));
    command
}

#[test]
fn native_registration_runs_from_both_agent_profiles_and_is_idempotent() {
    let temp = tempfile::tempdir().unwrap();
    let home = temp.path();
    for _ in 0..2 {
        let result = invoke(home)
            .args(["install-hooks", "--apply"])
            .output()
            .unwrap();
        assert!(
            result.status.success(),
            "{}",
            String::from_utf8_lossy(&result.stderr)
        );
    }
    for path in [".claude/settings.json", ".codex/hooks.json"] {
        let profile: serde_json::Value =
            serde_json::from_slice(&fs::read(home.join(path)).unwrap()).unwrap();
        let groups = profile["hooks"]["Stop"].as_array().unwrap();
        assert_eq!(groups.len(), 1);
        let command = groups[0]["hooks"][0]["command"].as_str().unwrap();
        let mut child = Command::new("sh")
            .args(["-c", command])
            .env("HOME", home)
            .env("AGENT_STAT_DIR", home.join("events"))
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .spawn()
            .unwrap();
        child
            .stdin
            .take()
            .unwrap()
            .write_all(br#"{"session_id":"example","hook_event_name":"Stop"}"#)
            .unwrap();
        let output = child.wait_with_output().unwrap();
        assert!(output.status.success());
        assert_eq!(output.stdout, b"{}\n");
    }
    let mut lines = Vec::new();
    for entry in fs::read_dir(home.join("events/hosts")).unwrap() {
        let content = fs::read_to_string(entry.unwrap().path()).unwrap();
        lines.extend(
            content
                .lines()
                .map(|line| serde_json::from_str::<serde_json::Value>(line).unwrap()),
        );
    }
    assert_eq!(lines.len(), 2);
    assert!(
        lines
            .iter()
            .all(|row| row["session"] == "example" && row["event"] == "Stop")
    );
}

#[test]
fn migrating_a_list_of_ssh_aliases_preserves_the_order_and_short_form() {
    let home = tempfile::tempdir().unwrap();
    let source = home.path().join("source.toml");
    let destination = home.path().join("settings.toml");
    fs::write(&source, "remotes = [\"office\", \"laptop\"]\n").unwrap();
    let result = invoke(home.path())
        .current_dir(home.path())
        .env_remove("AGENT_STAT_ROUTES")
        .arg("migrate-config")
        .arg("--server")
        .arg(&source)
        .arg("--config")
        .arg(&destination)
        .arg("--apply")
        .output()
        .unwrap();
    assert!(
        result.status.success(),
        "{}",
        String::from_utf8_lossy(&result.stderr)
    );
    let text = fs::read_to_string(&destination).unwrap();
    assert!(text.contains("remotes"), "{text}");
    assert!(!text.contains("[[remote]]"), "{text}");
    assert!(!text.contains("claude_bin"), "{text}");
    let loaded = rc_troll_config::Config::load(Some(&destination)).unwrap();
    let targets: Vec<_> = loaded.remote.iter().map(|r| r.ssh.as_str()).collect();
    assert_eq!(targets, ["office", "laptop"]);
}
