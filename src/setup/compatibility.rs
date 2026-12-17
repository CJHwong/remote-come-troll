//! Preserve the exact reviewed cache for clients that loaded it at startup.
//! Only archive the known 0.1.0 package. Never rewrite hook trust or remove
//! a user-managed installation, a linked package or a modified file.
use super::*;
use std::collections::BTreeSet;

const CACHE: &str = ".codex/plugins/cache/agents/remote-come-troll/0.1.0";
const ARCHIVE: &str = "backups/retired-codex-0.1.0";
const PENDING: &str = "retirement.json";
const RELEASE: &str = "00bd6155720cef8080269b53c1589b12bade3f15b6431f495b063d65213dabb1";
const FILES: &[&str] = &[
    ".claude-plugin/plugin.json",
    ".codex-plugin/plugin.json",
    "LICENSE",
    "README.md",
    "hooks/claude.json",
    "hooks/codex.json",
    "hooks/rc-troll-hook.sh",
];

fn known(dir: &Path) -> bool {
    if dir.is_symlink() || !dir.is_dir() || !health::executable(&dir.join("hooks/rc-troll-hook.sh"))
    {
        return false;
    }
    let mut hash = Sha256::new();
    for (folder, n) in [
        ("", 5),
        (".claude-plugin", 1),
        (".codex-plugin", 1),
        ("hooks", 3),
    ] {
        let p = dir.join(folder);
        if p.is_symlink() || !fs::read_dir(p).is_ok_and(|entries| entries.count() == n) {
            return false;
        }
    }
    for name in FILES {
        let path = dir.join(name);
        if !path
            .symlink_metadata()
            .is_ok_and(|m| m.is_file() && m.len() < 128 * 1024)
        {
            return false;
        }
        let Ok(b) = fs::read(path) else { return false };
        hash.update(name.as_bytes());
        hash.update([0]);
        hash.update(Sha256::digest(&b));
    }
    hash.finalize()
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect::<String>()
        == RELEASE
}

fn source(home: &Path, state: &Path) -> Option<PathBuf> {
    let backups = fs::read_dir(state.join("backups"))
        .into_iter()
        .flatten()
        .flatten()
        .filter(|d| d.file_name().to_string_lossy().starts_with("cutover-"))
        .map(|d| d.path().join(CACHE));
    std::iter::once(home.join(".agents/plugins/remote-come-troll"))
        .chain(backups)
        .find(|p| known(p))
}
fn config(profile: &Path) -> Option<toml::Table> {
    fs::read_to_string(profile.join("config.toml"))
        .ok()?
        .parse()
        .ok()
}
fn had_old(home: &Path) -> bool {
    config(&home.join(".codex")).is_some_and(|doc| {
        doc.get("plugins").and_then(|v| v.get(OLD)).is_some()
            || doc
                .get("hooks")
                .and_then(|v| v.get("state"))
                .and_then(|v| v.as_table())
                .is_some_and(|t| t.keys().any(|k| k.starts_with(&format!("{OLD}:"))))
    })
}
fn no_longer_enabled(home: &Path) -> bool {
    paths(home, "codex").iter().all(|p| {
        config(p).is_some_and(|c| {
            let enabled = |id: &str| {
                c.get("plugins")
                    .and_then(|v| v.get(id))
                    .and_then(|v| v.get("enabled"))
                    .and_then(|v| v.as_bool())
                    == Some(true)
            };
            !enabled(OLD) && enabled(ID)
        })
    })
}

struct Clients {
    codex: BTreeSet<u32>,
    old_terminals: usize,
}
fn clients() -> Result<Clients, String> {
    // SAFETY: geteuid takes no arguments and has no preconditions.
    let uid = unsafe { libc::geteuid() }.to_string();
    let ps = output(
        Command::new("/bin/ps").args(["-axww", "-o", "uid=,pid=,ppid=,command="]),
        5,
    )?;
    let mut codex = BTreeSet::new();
    let mut old_terminals = 0;
    let mut observed = false;
    for line in ps.lines() {
        let mut words = line.split_whitespace();
        if words.next() != Some(&uid) {
            continue;
        }
        let Some(pid) = words.next().and_then(|v| v.parse::<u32>().ok()) else {
            continue;
        };
        observed |= pid == std::process::id();
        words.next();
        let Some(command) = words.next() else {
            continue;
        };
        let exe = command.rsplit('/').next().unwrap_or("");
        if exe == "codex"
            || exe.starts_with("codex-")
            || (exe == "node"
                && words
                    .clone()
                    .next()
                    .is_some_and(|s| s.ends_with("/codex") || s.ends_with("/codex.js")))
        {
            codex.insert(pid);
        }
        // Old Mosh clients call the Python worker on each keystroke. The
        // current transport callback runs sh -c with a unique login marker.
        if (exe == "mosh-tailcat"
            || (exe.starts_with("python")
                && words.next().is_some_and(|s| s.ends_with("/mosh-tailcat"))))
            && !line.contains("paste-login-")
            && words.next().is_some_and(|s| {
                !matches!(s, "server" | "doctor" | "proxy" | "colours" | "forwarder")
            })
        {
            old_terminals += 1;
        }
    }
    if !observed {
        return Err("Process inventory unavailable".into());
    }
    Ok(Clients {
        codex,
        old_terminals,
    })
}

pub(super) fn diagnose(home: &Path, state: &Path, data: &mut Value) {
    let procs = clients().ok();
    let cache = home.join(CACHE);
    let status = if cache.symlink_metadata().is_ok() {
        if known(&cache) {
            "retained"
        } else {
            "modified"
        }
    } else if state.join(ARCHIVE).is_dir() {
        "archived"
    } else if had_old(home) && source(home, state).is_some() {
        "missing"
    } else {
        "none"
    };
    data["compatibility"] = json!({"cache":status,"terminalClients":procs.as_ref().map(|p|p.old_terminals),
        "pending":state.join(PENDING).is_file(),"processCheck":procs.is_some()});
}

pub(super) fn restore(home: &Path, state: &Path) -> Result<(), String> {
    let dest = home.join(CACHE);
    if dest.symlink_metadata().is_ok() || state.join(ARCHIVE).exists() || !had_old(home) {
        return Ok(());
    }
    let Some(src) = source(home, state) else {
        return Ok(());
    };
    let parent = dest.parent().unwrap();
    fs::create_dir_all(parent).map_err(err)?;
    let staging = tempfile::tempdir_in(parent).map_err(err)?;
    for name in FILES {
        let path = staging.path().join(name);
        fs::create_dir_all(path.parent().unwrap()).map_err(err)?;
        fs::copy(src.join(name), path).map_err(err)?;
    }
    if !known(staging.path()) || dest.symlink_metadata().is_ok() {
        return Err("Could not verify the previous plugin files".into());
    }
    fs::rename(staging.path(), dest).map_err(err)
}

fn reviewed(data: &Value) -> bool {
    data["codex"]["profiles"].as_array().is_some_and(|rows| {
        !rows.is_empty()
            && rows.iter().all(|r| {
                r["enabled"] == true
                    && r["current"] == true
                    && r["reviewed"] == CODEX_HOOK_EVENTS
                    && r["hookCount"] == CODEX_HOOK_EVENTS
                    && r["legacy"].is_null()
            })
    })
}

pub(super) fn schedule(home: &Path, state: &Path, data: &Value) -> Result<(), String> {
    if !known(&home.join(CACHE))
        || !reviewed(data)
        || !no_longer_enabled(home)
        || state.join(ARCHIVE).exists()
    {
        return Ok(());
    }
    let pending = state.join(PENDING);
    if !pending.exists() {
        let Ok(snapshot) = clients() else {
            return Ok(());
        };
        deploy(
            &pending,
            json!(snapshot.codex).to_string().as_bytes(),
            0o600,
        )?;
    }
    // This worker has no access to agent input. A lock coalesces repeated
    // updates. Its list is fixed at cutover so later clients cannot delay it.
    let mut child = Command::new(state.join("bin/rc-troll"));
    use std::os::unix::process::CommandExt;
    child
        .arg("retire-cache")
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .process_group(0);
    child.spawn().map_err(err)?;
    Ok(())
}

pub(crate) fn retire() -> Result<(), String> {
    let home = PathBuf::from(env::var_os("HOME").ok_or("Missing HOME")?);
    let state = home.join(".local/state/rc-troll");
    let pending = state.join(PENDING);
    let mut file = fs::File::open(&pending).map_err(err)?;
    if file.try_lock().is_err() {
        return Ok(());
    }
    let mut bytes = Vec::new();
    file.read_to_end(&mut bytes).map_err(err)?;
    let owners: BTreeSet<u32> = serde_json::from_slice(&bytes).map_err(err)?;
    let cache = home.join(CACHE);
    let archive = state.join(ARCHIVE);
    loop {
        if !no_longer_enabled(&home) || archive.exists() || !known(&cache) {
            // A later migration must take a new process snapshot.
            fs::remove_file(&pending).map_err(err)?;
            return Ok(());
        }
        let active = clients()?.codex;
        if owners.is_disjoint(&active) {
            let report = inventory(
                &home,
                &state,
                &fs::read(state.join("bin/rc-troll")).map_err(err)?,
            );
            if !reviewed(&report) || !no_longer_enabled(&home) || !known(&cache) || archive.exists()
            {
                fs::remove_file(&pending).map_err(err)?;
                return Ok(());
            }
            fs::create_dir_all(archive.parent().unwrap()).map_err(err)?;
            fs::rename(cache, &archive).map_err(err)?;
            return fs::remove_file(pending).map_err(err);
        }
        thread::sleep(Duration::from_secs(60));
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn no_retirement_when_a_profile_is_missing_unreviewed_or_has_legacy_enabled() {
        let home = tempfile::tempdir().unwrap();
        let base = home.path().join(".codex");
        fs::create_dir(&base).unwrap();
        assert!(!no_longer_enabled(home.path()));
        fs::write(
            base.join("config.toml"),
            format!("[plugins.\"{ID}\"]\nenabled=true\n"),
        )
        .unwrap();
        assert!(no_longer_enabled(home.path()));
        let other = home.path().join(".codex-test");
        fs::create_dir(&other).unwrap();
        fs::write(
            other.join("config.toml"),
            format!("[plugins.\"{OLD}\"]\nenabled=true\n"),
        )
        .unwrap();
        assert!(!no_longer_enabled(home.path()));
        let mut report = json!({"codex":{"profiles":[{"enabled":true,"current":true,"reviewed":10,"hookCount":10}]}});
        assert!(reviewed(&report));
        report["codex"]["profiles"][0]["reviewed"] = json!(9);
        assert!(!reviewed(&report));
        // A partial install reports fewer events. It must not count as the full set.
        report["codex"]["profiles"][0]["reviewed"] = json!(8);
        report["codex"]["profiles"][0]["hookCount"] = json!(8);
        assert!(!reviewed(&report), "a partial install counted as reviewed");
    }

    #[test]
    fn repair_never_replaces_unrecognized_cache_files() {
        let home = tempfile::tempdir().unwrap();
        let state = home.path().join(".local/state/rc-troll");
        let dir = home.path().join(CACHE);
        fs::create_dir_all(&dir).unwrap();
        let file = dir.join("local.txt");
        fs::write(&file, "untouched").unwrap();
        assert!(!known(&dir));
        restore(home.path(), &state).unwrap();
        assert_eq!(fs::read_to_string(file).unwrap(), "untouched");
    }
}
