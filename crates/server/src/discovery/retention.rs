use std::{fs, io, path::Path};
pub(super) fn lock(root: &Path) -> io::Result<fs::File> {
    fs::create_dir_all(root)?;
    let file = fs::File::options()
        .create(true)
        .truncate(false)
        .write(true)
        .open(root.join(".state.lock"))?;
    file.try_lock()?;
    Ok(file)
}

use super::events;
use rc_troll_session::Store;
use std::path::PathBuf;
use time::{Date, Month, macros::format_description};

pub(crate) fn cutoff() -> io::Result<Date> {
    let stamp = super::now_secs() as libc::time_t;
    let mut out = std::mem::MaybeUninit::uninit();
    // SAFETY: localtime_r initializes the provided tm on success.
    if unsafe { libc::localtime_r(&stamp, out.as_mut_ptr()) }.is_null() {
        return Err(io::Error::last_os_error());
    }
    // SAFETY: localtime_r returned a non-null pointer.
    let t = unsafe { out.assume_init() };
    let month = Month::try_from((t.tm_mon + 1) as u8).map_err(io::Error::other)?;
    let today = Date::from_calendar_date(t.tm_year + 1900, month, t.tm_mday as u8)
        .map_err(io::Error::other)?;
    Ok(today - time::Duration::days(6))
}

fn day(name: &str, host: &str) -> Option<Date> {
    let date = name
        .strip_prefix(host)?
        .strip_prefix('-')?
        .strip_suffix(".jsonl")?;
    Date::parse(date, format_description!("[year]-[month]-[day]")).ok()
}

fn eligible(
    store: &Store,
    dir: &Path,
    host: &str,
    label: &str,
    before: Date,
) -> io::Result<Vec<PathBuf>> {
    if !dir.is_dir() || dir.is_symlink() {
        return Ok(vec![]);
    }
    let mut paths = Vec::new();
    for entry in fs::read_dir(dir)? {
        let file = entry?;
        let path = file.path();
        let Some(name) = path.file_name().and_then(|f| f.to_str()) else {
            continue;
        };
        if day(name, host).is_none_or(|d| d >= before) {
            continue;
        }
        let Some(saved) = store.files.get(&format!("{label}/{name}")) else {
            continue;
        };
        let meta = fs::symlink_metadata(&path)?;
        if meta.is_file()
            && saved.clean
            && saved.offset == saved.size
            && events::matches(saved, &meta)
        {
            paths.push(path);
        }
    }
    Ok(paths)
}

/// Only called after the checkpoint has been synced and atomically published.
pub(super) fn prune(store: &Store, dir: &Path, host: &str, label: &str) -> io::Result<usize> {
    let paths = eligible(store, dir, host, label, cutoff()?)?;
    let mut removed = 0;
    for path in paths {
        let meta = fs::symlink_metadata(&path)?;
        let name = path.file_name().unwrap().to_string_lossy();
        if meta.is_file() && events::matches(&store.files[&format!("{label}/{name}")], &meta) {
            fs::remove_file(path)?;
            removed += 1;
        }
    }
    Ok(removed)
}

/// Import a read-only set of legacy remote days. The source directory stays intact.
pub fn checkpoint(
    config: &rc_troll_config::Config,
    import: Option<(&str, &Path)>,
    apply: bool,
) -> Result<(), String> {
    run(config, import, apply).map_err(|err| err.to_string())
}
fn run(
    config: &rc_troll_config::Config,
    import: Option<(&str, &Path)>,
    apply: bool,
) -> io::Result<()> {
    let root = &config.agents.state_dir;
    let path = root.join("state.json");
    let _lock = if apply { Some(lock(root)?) } else { None };
    let mut store = Store::load(&path)?;
    store.local = "Local".into();
    store.sessions.retain(|_, s| s.position.is_some());
    let local = super::hostname(root);
    let dir = root.join("hosts");
    let mut paths = events::candidates(&dir, &local);
    paths.retain(|p| {
        p.file_name()
            .and_then(|n| n.to_str())
            .and_then(|n| day(n, &local))
            .is_some()
    });
    let legacy = super::board::legacy_memory();
    for memory in &legacy {
        store.memory.import(memory, &local, "Local");
        store.memory.import(memory, "Local", "Local");
    }
    events::replay(&mut store, "Local", &paths)?;
    if let Some((label, archive)) = import {
        if !config.remote.iter().any(|r| r.name == label) {
            return Err(io::Error::other("unknown remote name"));
        }
        let mut files = Vec::new();
        for entry in fs::read_dir(archive)? {
            let entry = entry?;
            let name = entry.file_name();
            let Some(name) = name.to_str() else { continue };
            if !entry.file_type()?.is_file() || !name.ends_with(".jsonl") {
                continue;
            }
            let Some(host) = name.get(..name.len().saturating_sub(17)) else {
                continue;
            };
            let Some(date) = day(name, host) else {
                continue;
            };
            for memory in &legacy {
                store.memory.import(memory, host, label);
            }
            files.push((date, entry.path()));
        }
        if files.is_empty() {
            return Err(io::Error::other("no remote day files found"));
        }
        files.sort();
        let files = files.into_iter().map(|(_, p)| p).collect::<Vec<_>>();
        events::replay(&mut store, label, &files)?;
    }
    for host in store.cursors.keys() {
        let prefix = format!("{host}/");
        let files = store
            .files
            .iter()
            .filter(|(k, _)| k.starts_with(&prefix))
            .map(|(_, v)| v)
            .collect::<Vec<_>>();
        println!(
            "{host}  {} files, {} records, {} incomplete or invalid files",
            files.len(),
            files.iter().map(|c| c.records).sum::<u64>(),
            files
                .iter()
                .filter(|c| !c.clean || c.size != c.offset)
                .count()
        );
    }
    let count = eligible(&store, &dir, &local, "Local", cutoff()?)?.len();
    println!(
        "{} sessions, {} old local files covered",
        store.sessions.len(),
        count
    );
    if !apply {
        println!("Preview only. Use --apply to save and prune.");
        return Ok(());
    }
    store.save(&path)?;
    let restored = Store::load(&path)?;
    if serde_json::to_value(&store)? != serde_json::to_value(&restored)? {
        return Err(io::Error::other("checkpoint did not round trip"));
    }
    let removed = prune(&restored, &dir, &local, "Local")?;
    println!("Verified checkpoint, pruned {removed} local files.");
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Write;
    fn append(path: &Path, line: &str) {
        let mut file = fs::OpenOptions::new()
            .create(true)
            .append(true)
            .open(path)
            .unwrap();
        file.write_all(line.as_bytes()).unwrap();
    }
    #[test]
    fn resume_at_newline_matches_full_replay_and_receipts_survive() {
        let root = tempfile::tempdir().unwrap();
        let file = root.path().join("desk-2020-01-01.jsonl");
        let state = root.path().join("state.json");
        let paths = std::slice::from_ref(&file);
        let first = "{\"session\":\"s\",\"agent\":\"codex\",\"ts\":3,\"event\":\"Stop\"}\n";
        append(&file, first);
        append(&file, "{\"event\":\"Acknowledged\",");
        let mut store = Store::default();
        events::replay(&mut store, "Local", paths).unwrap();
        assert_eq!(store.cursors["Local"].offset, first.len() as u64);
        store.save(&state).unwrap();
        assert_eq!(prune(&store, root.path(), "desk", "Local").unwrap(), 0);
        let mut restored = Store::load(&state).unwrap();
        assert!(!events::replay(&mut restored, "Local", paths).unwrap());
        append(
            &file,
            &format!(
                "\"session\":\"s\",\"ts\":4,\"file\":\"desk-2020-01-01.jsonl\",\"offset\":{}}}\n",
                first.len()
            ),
        );
        events::replay(&mut restored, "Local", paths).unwrap();
        assert!(restored.visible(5)[0].ack);
        append(&file, first);
        events::replay(&mut restored, "Local", paths).unwrap();
        assert!(!restored.visible(5)[0].ack);
        let mut full = Store::default();
        events::replay(&mut full, "Local", paths).unwrap();
        assert_eq!(
            serde_json::to_value(&full).unwrap(),
            serde_json::to_value(&restored).unwrap()
        );
        restored.save(&state).unwrap();
        assert_eq!(prune(&restored, root.path(), "desk", "Local").unwrap(), 1);
        assert!(!file.exists());
        assert_eq!(Store::load(&state).unwrap().cursors, full.cursors);
    }
    #[test]
    fn only_checkpointed_unchanged_whole_local_days_are_eligible() {
        let root = tempfile::tempdir().unwrap();
        let mut store = Store::default();
        let first = cutoff().unwrap();
        let record = "{\"session\":\"s\",\"agent\":\"codex\",\"ts\":3,\"event\":\"Stop\"}\n";
        for name in [
            format!("desk-{first}.jsonl"),
            "other-2000-01-01.jsonl".into(),
            "desk-2000-01-01.jsonl".into(),
            "desk-2000-01-02.jsonl".into(),
            "desk-2000-01-03.jsonl".into(),
        ] {
            append(&root.path().join(name), record);
        }
        append(&root.path().join("desk-2000-01-01.jsonl"), "bad record\n");
        events::replay(&mut store, "Local", &super::super::children(root.path())).unwrap();
        append(&root.path().join("desk-2000-01-02.jsonl"), record);
        append(&root.path().join("desk-2000-01-04.jsonl"), record);
        let selected = eligible(&store, root.path(), "desk", "Local", first).unwrap();
        assert_eq!(selected, [root.path().join("desk-2000-01-03.jsonl")]);
    }
}
