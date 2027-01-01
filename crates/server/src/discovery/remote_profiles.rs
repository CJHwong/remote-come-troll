use super::{
    Session,
    events::Events,
    profiles::{codex_header, profile_name},
    remotes::script,
    scan::{self, Origin, Panes, Processes},
    valid_id,
};
use crate::{
    config::RemoteConfig,
    transport::{Host, quote, remote_path_expr},
};
use serde_json::Value;
use std::{
    collections::{BTreeMap, HashMap, HashSet},
    path::Path,
};

// Resolve the parent directory without following a file symlink outside the approved data directory.
pub(super) const SAFE_FILE: &str = r#"safe_file() {
  [ -f "$2" ] && [ -O "$2" ] || return 1
  base=$(CDPATH= cd -P "$1" && pwd -P) || return 1
  if [ -L "$2" ]; then actual=$(realpath "$2") || return 1
  else parent=$(CDPATH= cd -P "${2%/*}" && pwd -P) || return 1; actual=$parent/${2##*/}; fi
  case "$actual" in "$base"/*) printf '%s' "$actual";; *) return 1;; esac
}
"#;
pub(super) struct Homes {
    pub hostname: String,
    claude: Vec<String>,
    codex: Vec<String>,
    stores: HashMap<String, String>,
}
impl Homes {
    pub async fn read(host: &Host, config: &RemoteConfig) -> Result<Self, String> {
        let mut body = format!(
            "{{ {}; }} || exit 1; printf '\\0'\n",
            config.host_name_command()
        );
        for (tag, root, env, pattern, infer) in [
            (
                "C",
                &config.claude_config_dir,
                "CLAUDE_CONFIG_DIR",
                ".claude",
                config.infer_claude_profiles,
            ),
            (
                "X",
                &config.codex_home,
                "CODEX_HOME",
                ".codex",
                config.infer_codex_home,
            ),
        ] {
            let primary = remote_path_expr(root);
            let explicit = if infer {
                format!("{primary} \"${{{env}:-}}\"")
            } else {
                primary
            };
            body.push_str(&format!(
                r#"emit() {{ [ -d "$1" ] && [ -O "$1" ] || return 0
  store=$(CDPATH= cd -P "$1/sessions" 2>/dev/null && pwd -P) || store="$1/sessions"
  printf '{tag}\0%s\0%s\0' "$1" "$store"; }}
for d in {explicit}; do emit "$d"; done
"#
            ));
            if infer {
                body.push_str(&format!(
                    r#"for d in "$HOME"/{pattern}-* "$HOME"/{pattern}.*; do
 [ -d "$d/sessions" ] || continue; emit "$d"; done
"#
                ));
            }
        }
        let bytes = script(host, &body, 10).await?;
        let mut parts = bytes.split(|b| *b == 0);
        let hostname = std::str::from_utf8(parts.next().unwrap_or_default())
            .map_err(|e| e.to_string())?
            .trim()
            .trim_end_matches(".local");
        if hostname.is_empty() || matches!(hostname, "." | "..") || hostname.contains('/') {
            return Err("Remote hostname was invalid.".into());
        }
        let mut homes = Self {
            hostname: hostname.into(),
            claude: vec![],
            codex: vec![],
            stores: HashMap::new(),
        };
        while let Some(tag) = parts.next().filter(|v| !v.is_empty()) {
            let path = std::str::from_utf8(parts.next().ok_or("incomplete remote home record")?)
                .map_err(|e| e.to_string())?;
            let store = std::str::from_utf8(parts.next().ok_or("missing registry location")?)
                .map_err(|e| e.to_string())?;
            if !Path::new(path).is_absolute() {
                continue;
            }
            let roots = if tag == b"C" {
                homes.stores.insert(path.into(), store.into());
                &mut homes.claude
            } else {
                &mut homes.codex
            };
            if !roots.iter().any(|p| p == path) {
                roots.push(path.into());
            }
        }
        Ok(homes)
    }
    pub async fn claude(
        &self,
        host: &Host,
        config: &RemoteConfig,
        events: &Events,
        panes: &Panes,
        procs: &Processes,
    ) -> Result<Vec<Session>, String> {
        let hints = if config.infer_claude_profiles {
            super::profiles::session_homes("claude", events, panes, procs)
        } else {
            HashMap::new()
        };
        let mut roots = self.claude.clone();
        for path in hints.keys() {
            let path = path.to_string_lossy();
            if !roots.contains(&path.to_string()) {
                roots.push(path.into_owned());
            }
        }
        let mut scanned = HashSet::new();
        let mut body = String::from(SAFE_FILE);
        body.push_str(
            r#"registry() {
  file=$(safe_file "$1" "$2") || return 0
  printf '%s\0' "$1"; cat "$file" || exit 1; printf '\0'
}
"#,
        );
        for root in &roots {
            let store = self
                .stores
                .get(root)
                .cloned()
                .unwrap_or_else(|| format!("{root}/sessions"));
            if !scanned.insert(store.clone()) {
                continue;
            }
            let dir = quote(&store);
            if self.claude.contains(root) {
                body.push_str(&format!(
                    "for f in {dir}/*.json; do registry {dir} \"$f\"; done\n"
                ));
            } else if let Some(ids) = hints.get(Path::new(root)) {
                // A hook-supplied location can nominate only its recorded PID until the registry confirms it.
                for (_, pid) in ids {
                    body.push_str(&format!("registry {dir} {dir}/{pid}.json\n"));
                }
            }
        }
        body.push_str("\n:");
        let read_at = (super::now_secs() * 1000.) as i64;
        let data = script(host, &body, 10).await?;
        let mut parts = data.split(|b| *b == 0);
        let mut grouped = HashMap::<String, Vec<Value>>::new();
        while let Some(path) = parts.next().filter(|b| !b.is_empty()) {
            let bytes = parts.next().ok_or("incomplete remote registry")?;
            if let (Ok(p), Ok(row)) = (
                std::str::from_utf8(path),
                serde_json::from_slice::<Value>(bytes),
            ) {
                grouped.entry(p.into()).or_default().push(row);
            }
        }
        roots.retain(|p| {
            self.claude.contains(p)
                || hints.get(Path::new(p)).is_some_and(|ids| {
                    grouped.get(&format!("{p}/sessions")).is_some_and(|rows| {
                        rows.iter().any(|v| {
                            ids.iter().any(|(id, pid)| {
                                v["sessionId"] == *id
                                    && super::integer(v, "pid") == Some(i64::from(*pid))
                            })
                        })
                    })
                })
        });
        let all = roots
            .iter()
            .filter_map(|p| {
                grouped.get(
                    self.stores
                        .get(p)
                        .cloned()
                        .unwrap_or_else(|| format!("{p}/sessions"))
                        .as_str(),
                )
            })
            .flatten()
            .cloned()
            .collect::<Vec<_>>();
        let fallback = scan::missing_claude(panes, procs, &all, events);
        let mut rows = vec![];
        for root in roots {
            let official = if fallback {
                scan::official(host, &config.claude_bin, &root)
                    .await
                    .unwrap_or_default()
            } else {
                vec![]
            };
            let origin = Origin {
                host: &config.name,
                hostname: &self.hostname,
                ssh: &config.ssh,
                profile: profile_name(Path::new(&root)),
                config: &root,
            };
            rows.extend(scan::claude_rows(
                &origin,
                panes,
                procs,
                grouped
                    .get(
                        self.stores
                            .get(&root)
                            .cloned()
                            .unwrap_or_else(|| format!("{root}/sessions"))
                            .as_str(),
                    )
                    .map_or(&[], Vec::as_slice),
                &official,
            ));
        }
        scan::stamp(&mut rows, read_at);
        self.claude_paths(host, &mut rows, events).await?;
        Ok(super::profiles::select_claude(rows, events))
    }
    async fn claude_paths(
        &self,
        host: &Host,
        rows: &mut [Session],
        events: &Events,
    ) -> Result<(), String> {
        if rows.is_empty() {
            return Ok(());
        }
        let mut command = String::from(SAFE_FILE);
        command.push_str(
            r#"claude_file() {
 base=$1/projects; path=$(safe_file "$base" "$3") || return 1
 printf '%s\0%s\0%s\0' "$1" "$2" "$path"
}
lookup() {
 root=$1; id=$2; shift 2
 for path do claude_file "$root" "$id" "$path" && return 0; done
 for path in "$root"/projects/*/"$id.jsonl"; do claude_file "$root" "$id" "$path" && return 0; done
 return 0
}
"#,
        );
        for row in rows.iter_mut() {
            let id = &row.session_id;
            let home = Path::new(&row.config_dir);
            let hint = events
                .latest
                .get(id)
                .filter(|e| e.pid == row.agent_pid)
                .map(|e| Path::new(&e.transcript_path))
                .filter(|p| {
                    p.starts_with(home.join("projects"))
                        && p.file_name()
                            .is_some_and(|n| n.to_string_lossy() == format!("{id}.jsonl"))
                });
            let mut paths = vec![quote(&row.transcript_path)];
            if let Some(p) = hint {
                paths.push(quote(&p.to_string_lossy()));
            }
            command.push_str(&format!(
                "lookup {} {} {}\n",
                quote(&row.config_dir),
                quote(id),
                paths.join(" ")
            ));
            row.transcript_path.clear();
        }
        let data = script(host, &command, 10).await?;
        let mut fields = data.split(|b| *b == 0);
        while let Some(home) = fields.next().filter(|b| !b.is_empty()) {
            let id = fields.next().ok_or("missing remote Claude session")?;
            let path = fields.next().ok_or("missing remote Claude path")?;
            if let Some(row) = rows
                .iter_mut()
                .find(|s| s.config_dir.as_bytes() == home && s.session_id.as_bytes() == id)
                && let Ok(path) = std::str::from_utf8(path)
            {
                row.transcript_path = path.into();
            }
        }
        Ok(())
    }
    pub async fn codex_paths(
        &self,
        host: &Host,
        infer: bool,
        events: &Events,
        paths: &mut HashMap<(String, i32), (String, String)>,
        rows: &mut [Session],
    ) -> Result<(), String> {
        let live = rows
            .iter()
            .map(|s| (s.session_id.clone(), s.agent_pid))
            .collect::<HashSet<_>>();
        paths.retain(|k, _| live.contains(k));
        let mut search = BTreeMap::<String, Vec<String>>::new();
        let mut direct = String::new();
        let mut preferred = HashMap::<String, &str>::new();
        for row in rows.iter() {
            let id = &row.session_id;
            if !valid_id(id) {
                continue;
            }
            let e = events.latest.get(id).filter(|e| e.pid == row.agent_pid);
            let verified_home = e
                .filter(|e| infer && !e.agent_home.is_empty())
                .map(|e| e.agent_home.as_str());
            let mut roots = self.codex.clone();
            if let Some(p) = verified_home {
                preferred.insert(id.clone(), p);
                if !roots.iter().any(|r| r == p) {
                    roots.push(p.into());
                }
            }
            let cached = paths
                .get(&(id.clone(), row.agent_pid))
                .filter(|(h, _)| roots.contains(h));
            let metadata = e.map(|e| Path::new(&e.transcript_path)).filter(|p| {
                p.file_name()
                    .is_some_and(|n| n.to_string_lossy().contains(id))
            });
            if let Some((h, path)) = cached
                && verified_home.is_none_or(|expected| expected == h)
                && metadata.is_none_or(|hint| hint == Path::new(path))
            {
                continue;
            }
            for root in roots {
                if let Some(p) = metadata.filter(|p| {
                    p.starts_with(Path::new(&root).join("sessions"))
                        || p.starts_with(Path::new(&root).join("archived_sessions"))
                }) {
                    direct.push_str(&format!(
                        "emit {} {}\n",
                        quote(&root),
                        quote(&p.to_string_lossy())
                    ));
                }
                search.entry(root).or_default().push(id.clone());
            }
        }
        if !search.is_empty() {
            // Read only the matching header. The session metadata must agree with the live hook before the file is exposed.
            let emit = String::from(SAFE_FILE)
                + r#"emit() {
   [ -O "$1" ] && [ -d "$1" ] || return 0
   case "$2" in "$1"/sessions/*) base=$1/sessions;; "$1"/archived_sessions/*) base=$1/archived_sessions;; *) return 0;; esac
   actual=$(safe_file "$base" "$2") || return 0
   modified=$(stat -f %m "$actual" 2>/dev/null) || modified=$(stat -c %Y "$actual" 2>/dev/null) || return 0
   printf '%s\0%s\0%s\0' "$1" "$actual" "$modified"
   head -c 524288 "$actual" | head -n 1
   printf '\0'
}
"#;
            let mut body = emit.to_owned() + &direct;
            let visitor = quote(&format!(
                "{emit} root=$1; shift; for f do emit \"$root\" \"$f\"; done"
            ));
            for (root, ids) in search {
                let selectors = ids
                    .iter()
                    .map(|id| format!("-name {}", quote(&format!("rollout-*{id}*.jsonl"))))
                    .collect::<Vec<_>>()
                    .join(" -o ");
                let root = quote(&root);
                body.push_str(&format!("for d in {root}/sessions {root}/archived_sessions; do [ -d \"$d\" ] || continue; find -H \"$d\" -type f \\( {selectors} \\) -exec /bin/sh -c {visitor} _ {root} {{}} + || exit 1; done\n"));
            }
            let data = script(host, &(body + "\n:"), 15).await?;
            let mut selected = HashMap::new();
            let mut fields = data.split(|b| *b == 0);
            while let Some(root) = fields.next().filter(|s| !s.is_empty()) {
                let p = fields.next().ok_or("missing remote rollout path")?;
                let modified = fields
                    .next()
                    .and_then(|b| std::str::from_utf8(b).ok())
                    .and_then(|s| s.parse::<i64>().ok())
                    .unwrap_or(0);
                let line = fields.next().ok_or("missing remote rollout header")?;
                let (Ok(home), Ok(path)) = (std::str::from_utf8(root), std::str::from_utf8(p))
                else {
                    continue;
                };
                if let Some(row) = rows.iter().find(|s| codex_header(line, &s.session_id)) {
                    let key = (row.session_id.clone(), row.agent_pid);
                    let score = (
                        events
                            .latest
                            .get(&row.session_id)
                            .is_some_and(|e| e.transcript_path == path),
                        preferred.get(&row.session_id).copied() == Some(home),
                        !path.contains("/archived_sessions/"),
                        modified,
                        path,
                    );
                    if selected.get(&key).is_none_or(|old| old < &score) {
                        selected.insert(key.clone(), score);
                        paths.insert(key, (home.into(), path.into()));
                    }
                }
            }
        }
        for row in rows {
            if let Some((home, path)) = paths.get(&(row.session_id.clone(), row.agent_pid)) {
                row.config_dir.clone_from(home);
                row.transcript_path.clone_from(path);
            }
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    use std::{fs, os::unix::fs::symlink};

    #[tokio::test]
    async fn custom_home_must_match_the_live_thread_and_contain_its_transcript() {
        let temp =
            std::env::temp_dir().join(format!("rct-profile-test-{:016x}", rand::random::<u64>()));
        let home = temp.join("special home");
        let dir = home.join("sessions/2026/12/10");
        fs::create_dir_all(&dir).unwrap();
        let path = dir.join("rollout-time-test_run-id.jsonl");
        let outside = temp.join("outside");
        fs::write(
            &outside,
            b"{\"type\":\"session_meta\",\"payload\":{\"id\":\"test\"}}\n",
        )
        .unwrap();
        symlink(&outside, &path).unwrap();
        let mut events = Events::default();
        events.ingest_at(
            json!({"agent":"codex","event":"SessionStart","ts":20,"session":"test","agent_pid":123,
           "agent_home":home,"transcript_path":path})
            .to_string()
            .as_bytes(),
            "host.jsonl",
            100,
        );
        let session = Session {
            runtime: "codex".into(),
            session_id: "test".into(),
            agent_pid: 123,
            ..Default::default()
        };
        let homes = Homes {
            hostname: "fixture".into(),
            claude: vec![],
            codex: vec![],
            stores: HashMap::new(),
        };
        let mut cache = HashMap::new();
        let mut rows = vec![session];
        homes
            .codex_paths(&Host::local(), true, &events, &mut cache, &mut rows)
            .await
            .unwrap();
        assert!(rows[0].transcript_path.is_empty(), "escaping symlink");
        fs::remove_file(&path).unwrap();
        fs::write(
            &path,
            b"{\"type\":\"session_meta\",\"payload\":{\"session_id\":\"other\"}}\n",
        )
        .unwrap();
        homes
            .codex_paths(&Host::local(), true, &events, &mut cache, &mut rows)
            .await
            .unwrap();
        assert!(rows[0].transcript_path.is_empty(), "mismatched thread");
        fs::copy(&outside, &path).unwrap();
        homes
            .codex_paths(&Host::local(), false, &events, &mut cache, &mut rows)
            .await
            .unwrap();
        assert!(
            rows[0].transcript_path.is_empty(),
            "explicit home overrides hook"
        );
        homes
            .codex_paths(&Host::local(), true, &events, &mut cache, &mut rows)
            .await
            .unwrap();
        assert_eq!(
            fs::canonicalize(&rows[0].transcript_path).unwrap(),
            fs::canonicalize(&path).unwrap()
        );
        assert_eq!(Path::new(&rows[0].config_dir), home);
        fs::remove_dir_all(temp).unwrap();
    }
    #[tokio::test]
    async fn shared_registries_use_default_profile_until_a_live_hook_identifies_the_alias() {
        let temp =
            std::env::temp_dir().join(format!("rct-registry-test-{:016x}", rand::random::<u64>()));
        let real = temp.join(".claude");
        let alias = temp.join(".claude-work");
        let store = real.join("sessions");
        fs::create_dir_all(&store).unwrap();
        fs::create_dir(&alias).unwrap();
        symlink(&store, alias.join("sessions")).unwrap();
        let project = real.join("projects/work");
        fs::create_dir_all(&project).unwrap();
        symlink(real.join("projects"), alias.join("projects")).unwrap();
        fs::write(project.join("abc.jsonl"), b"{}\n").unwrap();
        fs::write(
            store.join("123.json"),
            json!({"pid":123,"sessionId":"abc","cwd":"/work","status":"idle"}).to_string(),
        )
        .unwrap();
        let real = real.to_string_lossy().into_owned();
        let alias = alias.to_string_lossy().into_owned();
        let store = store.to_string_lossy().into_owned();
        let homes = Homes {
            hostname: "fixture".into(),
            claude: vec![real.clone(), alias.clone()],
            codex: vec![],
            stores: HashMap::from([(real.clone(), store.clone()), (alias.clone(), store)]),
        };
        let cfg = RemoteConfig {
            name: "fixture".into(),
            ssh: "fixture".into(),
            ..Default::default()
        };
        let panes = HashMap::from([(
            "%1".into(),
            crate::terminal::Pane {
                pane_id: "%1".into(),
                pane_pid: 100,
                ..Default::default()
            },
        )]);
        let procs = HashMap::from([(
            123,
            crate::terminal::Proc {
                started: String::new(),
                start_epoch: None,
                pid: 123,
                ppid: 100,
                comm: "claude".into(),
                stat: "S".into(),
            },
        )]);
        let mut events = Events::default();
        let legacy = homes
            .claude(&Host::local(), &cfg, &events, &panes, &procs)
            .await
            .unwrap();
        assert_eq!(legacy.len(), 1);
        assert_eq!(legacy[0].config_dir, real);
        assert!(Path::new(&legacy[0].transcript_path).is_file());
        events.ingest_at(json!({"agent":"claude","event":"PreToolUse","session":"abc","ts":50,"agent_pid":123,"agent_home":alias}).to_string().as_bytes(),"day",30);
        let selected = homes
            .claude(&Host::local(), &cfg, &events, &panes, &procs)
            .await
            .unwrap();
        assert_eq!(selected.len(), 1);
        assert_eq!(selected[0].profile, "claude-work");
        assert_eq!(selected[0].config_dir, alias);
        assert!(Path::new(&selected[0].transcript_path).is_file());
        fs::remove_dir_all(temp).unwrap();
    }
}
