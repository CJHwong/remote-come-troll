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
        .env("RC_TROLL_DIR", home.join("events"));
    command
}

#[test]
fn setup_replaces_direct_installation_without_writing_agent_settings() {
    let temp = tempfile::tempdir().unwrap();
    let home = temp.path();
    assert!(
        !invoke(home)
            .args(["install-hooks", "--apply"])
            .output()
            .unwrap()
            .status
            .success()
    );
    for path in [
        ".claude/settings.json",
        ".codex/hooks.json",
        ".codex/config.toml",
    ] {
        let file = home.join(path);
        assert!(!file.exists());
        fs::create_dir_all(file.parent().unwrap()).unwrap();
        fs::write(
            file,
            if path.ends_with(".toml") {
                "# review state\n"
            } else {
                "{}"
            },
        )
        .unwrap();
    }
    for _ in 0..2 {
        let out = invoke(home)
            .env("PATH", "/usr/bin:/bin")
            .args(["setup", "--apply", "--json"])
            .output()
            .unwrap();
        assert!(out.status.success());
    }
    assert_eq!(
        fs::read_to_string(home.join(".codex/config.toml")).unwrap(),
        "# review state\n"
    );
    for path in [".claude/settings.json", ".codex/hooks.json"] {
        assert_eq!(fs::read_to_string(home.join(path)).unwrap(), "{}");
    }
}

#[test]
fn migrating_a_list_of_ssh_aliases_preserves_the_order_and_short_form() {
    let home = tempfile::tempdir().unwrap();
    let source = home.path().join("source.toml");
    let destination = home.path().join("settings.toml");
    fs::write(&source, "remotes = [\"office\", \"laptop\"]\n").unwrap();
    let result = invoke(home.path())
        .current_dir(home.path())
        .env_remove("RC_TROLL_ROUTES")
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

#[test]
fn marketplace_is_shared_and_records_both_agents_without_the_checkout() {
    use serde_json::Value;
    let temp = tempfile::tempdir().unwrap();
    let home = temp.path();
    let run = |apply: bool| {
        let mut cmd = invoke(home);
        cmd.env("PATH", "/usr/bin:/bin").args(["setup", "--json"]);
        if apply {
            cmd.arg("--apply");
        }
        let out = cmd.output().unwrap();
        assert!(out.status.success());
        serde_json::from_slice::<Value>(&out.stdout).unwrap()
    };
    let root = home.join(".local/state/rc-troll");
    assert_eq!(run(false)["runtime"], false);
    assert!(!root.exists());
    assert_eq!(run(true)["runtime"], true);
    assert_eq!(run(true)["marketplace"], true);
    let market = root.join("marketplace");
    let read = |p: &Path| serde_json::from_slice::<Value>(&fs::read(p).unwrap()).unwrap();
    let index = read(&market.join(".claude-plugin/marketplace.json"));
    assert_eq!(index["name"], "rc-troll");
    let plugin = market.join(index["plugins"][0]["source"].as_str().unwrap());
    assert!(!plugin.join(".codex-plugin").exists());
    let manifest = read(&plugin.join(".claude-plugin/plugin.json"));
    assert_eq!(manifest["name"], index["plugins"][0]["name"]);
    let skill =
        fs::read_to_string(plugin.join("skills/ask-another-agent/SKILL.md")).expect("the skill");
    assert!(skill.starts_with("---\nname: ask-another-agent\ndescription: "));
    assert!(skill.lines().count() <= 60, "the skill is too long");
    let events = read(&plugin.join("hooks/hooks.json"));
    let hooks = events["hooks"].as_object().unwrap();
    assert_eq!(hooks.len(), 12);
    for groups in hooks.values() {
        assert_eq!(groups[0]["hooks"][0]["timeout"], 3);
        assert_eq!(groups, &hooks["Stop"]);
    }
    let command = hooks["Stop"][0]["hooks"][0]["command"].as_str().unwrap();
    for (agent, transcript) in [
        ("claude", "/home/.claude/projects/lab/example.jsonl"),
        ("codex", "/home/.codex/sessions/2026/rollout-example.jsonl"),
    ] {
        let mut child = Command::new("/bin/sh")
            .args(["-c", command])
            .env_clear()
            .env("HOME", home)
            .env("RC_TROLL_DIR", home.join(agent))
            .current_dir(home)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .spawn()
            .unwrap();
        let payload = serde_json::json!({"hook_event_name":"Stop","session_id":"example","transcript_path":transcript});
        child
            .stdin
            .take()
            .unwrap()
            .write_all(payload.to_string().as_bytes())
            .unwrap();
        let out = child.wait_with_output().unwrap();
        assert!(out.status.success());
        assert_eq!(out.stdout, b"{}\n");
        let file = fs::read_dir(home.join(agent).join("hosts"))
            .unwrap()
            .next()
            .unwrap()
            .unwrap()
            .path();
        assert_eq!(read(&file)["agent"], agent);
    }
    let dry = invoke(home)
        .args(["setup", "--remote=-oProxyCommand=invalid", "--json"])
        .output()
        .unwrap();
    assert!(!dry.status.success());
    assert!(String::from_utf8_lossy(&dry.stdout).contains("Invalid SSH alias"));
}
