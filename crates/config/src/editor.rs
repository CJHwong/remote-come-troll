//! Change only the requested TOML values. Validate with the runtime loader before publishing.
use super::*;
use std::io::Write;
use toml_edit::{DocumentMut, Item, value};

pub fn valid_alias(s: &str) -> bool {
    !s.is_empty()
        && !s.starts_with('-')
        && s.bytes()
            .all(|b| b.is_ascii_alphanumeric() || b"._-@:+".contains(&b))
}
pub enum Edit<'a> {
    Port(u16),
    Add(&'a str),
    Remove(&'a str),
    /// Point a configured machine at another SSH target. The name stays, because it
    /// is the machine's identity. Other overrides, including a custom route, stay as written.
    Ssh {
        name: &'a str,
        ssh: &'a str,
    },
    Advanced {
        discovery: f64,
        idle: f64,
        refuse: bool,
    },
    ShareOnStart(bool),
    /// Only the prompt protection key changes. Other safety fields stay as they are.
    RefuseOnPrompt(bool),
    /// Let agents send messages to each other. Nothing else writes this section, because
    /// an older version of the app cannot load a file with a section it does not know.
    AgentMessages(bool),
    /// Turn one plan meter on or off. The list stays in one fixed order, so the
    /// file does not change with the order of clicks.
    Track {
        provider: rc_troll_usage::Provider,
        on: bool,
    },
}
pub struct Editor {
    path: PathBuf,
    original: String,
    pub config: Config,
}
fn read(path: &Path) -> Result<String, String> {
    match fs::read_to_string(path) {
        Ok(s) => Ok(s),
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(String::new()),
        Err(e) => Err(e.to_string()),
    }
}
fn put(doc: &mut DocumentMut, section: &str, key: &str, mut update: Item) -> Result<(), String> {
    if doc.get(section).is_none() {
        doc[section] = Item::Table(Default::default());
    }
    let table = doc[section]
        .as_table_like_mut()
        .ok_or("Invalid configuration table")?;
    if let Some(old) = table.get(key).and_then(Item::as_value) {
        *update.as_value_mut().unwrap().decor_mut() = old.decor().clone();
    }
    table.insert(key, update);
    Ok(())
}
/// Set the SSH target of one machine. A shorthand alias gains a `[[remote]]` table
/// that names it, so the alias list and its order stay unchanged.
fn set_ssh(doc: &mut DocumentMut, config: &Config, name: &str, ssh: &str) -> Result<(), String> {
    if !valid_alias(ssh) {
        return Err("Enter an SSH alias or host, such as office.".into());
    }
    if config
        .remote
        .iter()
        .any(|r| r.name != name && (r.ssh == ssh || r.name == ssh))
    {
        return Err("Another machine already uses that SSH target.".into());
    }
    match config.remote.iter().filter(|r| r.name == name).count() {
        0 => return Err(format!("No machine is named \"{name}\".")),
        1 => {}
        _ => {
            return Err(format!(
                "The remote name \"{name}\" is defined more than once. Edit the file in a text editor."
            ));
        }
    }
    if let Some(tables) = doc.get_mut("remote").and_then(Item::as_array_of_tables_mut)
        && let Some(table) = tables
            .iter_mut()
            .find(|t| t.get("name").and_then(Item::as_str) == Some(name))
    {
        table.insert("ssh", value(ssh));
        return Ok(());
    }
    if doc.get("remote").is_some_and(|r| !r.is_array_of_tables()) {
        return Err("The remote entries use inline tables. Edit the file in a text editor.".into());
    }
    let mut table = toml_edit::Table::new();
    table.insert("name", value(name));
    table.insert("ssh", value(ssh));
    if doc.get("remote").is_none() {
        doc["remote"] = Item::ArrayOfTables(Default::default());
    }
    doc["remote"]
        .as_array_of_tables_mut()
        .ok_or("Invalid remote entries")?
        .push(table);
    Ok(())
}
impl Editor {
    /// The configuration file this editor reads and writes.
    pub fn path(&self) -> &Path {
        &self.path
    }
    /// True when the file no longer holds the text this editor read or wrote last.
    /// A save of this editor leaves it false, so the watcher's echo of that save is ignored.
    pub fn changed_on_disk(&self) -> bool {
        read(&self.path).map_or(true, |text| text != self.original)
    }
    pub fn open(path: Option<&Path>) -> Result<Self, String> {
        let file = match path {
            Some(p) => p.to_owned(),
            None => default_path()?,
        };
        let path = if file.exists() || file.is_symlink() {
            file.canonicalize().map_err(|e| e.to_string())?
        } else {
            file
        };
        let original = read(&path)?;
        let config =
            compact::decode(migration::parse_document(&original, &path)?)?.resolve(None, &[])?;
        Ok(Self {
            path,
            original,
            config,
        })
    }
    pub fn save(&mut self, edit: Edit<'_>) -> Result<(), String> {
        let mut doc = self
            .original
            .parse::<DocumentMut>()
            .map_err(|_| "Cannot edit invalid TOML")?;
        match edit {
            Edit::Port(p) => {
                put(&mut doc, "server", "port", value(i64::from(p)))?;
                if doc.get("connect").and_then(|c| c.get("port")).is_some() {
                    put(&mut doc, "connect", "port", value(i64::from(p)))?;
                }
            }
            Edit::Add(name) => {
                if !valid_alias(name)
                    || self
                        .config
                        .remote
                        .iter()
                        .any(|r| r.name == name || r.ssh == name)
                {
                    return Err("Enter a unique SSH alias, such as office.".into());
                }
                if doc.get("remotes").is_none() {
                    doc["remotes"] = value(toml_edit::Array::new());
                }
                doc["remotes"]
                    .as_array_mut()
                    .ok_or("Invalid remotes array")?
                    .push(name);
            }
            Edit::Remove(name) => {
                // One name can match two entries. Removing them both would pick for the owner.
                if self.config.remote.iter().filter(|r| r.name == name).count() > 1 {
                    return Err(format!(
                        "The remote name \"{name}\" is defined more than once. Edit the file in a text editor."
                    ));
                }
                if let Some(list) = doc.get_mut("remotes").and_then(Item::as_array_mut) {
                    list.retain(|v| v.as_str() != Some(name));
                }
                if let Some(entries) = doc.get_mut("remote") {
                    if let Some(list) = entries.as_array_of_tables_mut() {
                        list.retain(|t| t.get("name").and_then(Item::as_str) != Some(name));
                    } else if let Some(list) = entries.as_array_mut() {
                        list.retain(|t| {
                            t.as_inline_table()
                                .and_then(|it| it.get("name"))
                                .and_then(toml_edit::Value::as_str)
                                != Some(name)
                        });
                    }
                }
            }
            Edit::Ssh { name, ssh } => set_ssh(&mut doc, &self.config, name, ssh)?,
            Edit::Advanced {
                discovery,
                idle,
                refuse,
            } => {
                put(&mut doc, "agents", "discovery_ttl", value(discovery))?;
                put(&mut doc, "agents", "transcript_idle_interval", value(idle))?;
                put(&mut doc, "safety", "refuse_on_prompt", value(refuse))?;
            }
            Edit::ShareOnStart(on) => put(&mut doc, "connect", "enabled", value(on))?,
            Edit::RefuseOnPrompt(on) => put(&mut doc, "safety", "refuse_on_prompt", value(on))?,
            Edit::AgentMessages(on) => put(&mut doc, "agent_messages", "enabled", value(on))?,
            Edit::Track { provider, on } => {
                let tracked = &self.config.usage.providers;
                let names: toml_edit::Array = rc_troll_usage::Provider::ALL
                    .into_iter()
                    .filter(|p| {
                        if *p == provider {
                            on
                        } else {
                            tracked.contains(p)
                        }
                    })
                    .map(|p| p.name())
                    .collect();
                put(&mut doc, "usage", "providers", value(names))?;
            }
        }
        let text = doc.to_string();
        let decoded = compact::decode(migration::parse_document(&text, &self.path)?)?;
        check_unique_remote_names(&decoded, &self.path)?;
        let next = decoded.resolve(None, &[])?;
        if next.server.port != self.config.server.port {
            std::net::TcpListener::bind((next.server.host.as_str(), next.server.port))
                .map_err(|_| "That port is unavailable. Choose another port.")?;
        }
        let parent = self.path.parent().ok_or("Invalid config path")?;
        fs::create_dir_all(parent).map_err(|e| e.to_string())?;
        let mut file = tempfile::NamedTempFile::new_in(parent).map_err(|e| e.to_string())?;
        file.write_all(text.as_bytes()).map_err(|e| e.to_string())?;
        file.as_file().sync_all().map_err(|e| e.to_string())?;
        if read(&self.path)? != self.original {
            return Err("Configuration changed on disk. Settings reloaded it. Review the values and apply again.".into());
        }
        file.persist(&self.path).map_err(|e| e.to_string())?;
        self.config = next;
        self.original = text;
        Ok(())
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn edits_preserve_overrides_comments_and_symlinks() {
        let root = tempfile::tempdir().unwrap();
        let path = root.path().join("config.toml");
        let link = root.path().join("link");
        fs::write(&path,"# hello\nremotes = ['office']\n[[remote]]\nname='office'\n[remote.route]\nattach=['ssh','office']\n[agents]\ndiscovery_ttl = 4.0 # seconds\n").unwrap();
        std::os::unix::fs::symlink(&path, &link).unwrap();
        let mut ed = Editor::open(Some(&link)).unwrap();
        ed.save(Edit::Add("lab")).unwrap();
        assert!(ed.save(Edit::Add("lab")).is_err());
        assert!(ed.save(Edit::Add("-oProxyCommand")).is_err());
        ed.save(Edit::Advanced {
            discovery: 8.,
            idle: 2.,
            refuse: false,
        })
        .unwrap();
        assert!(link.is_symlink());
        let text = read(&path).unwrap();
        for part in ["# hello", "# seconds", "attach=['ssh','office']"] {
            assert!(text.contains(part), "{text}");
        }
        ed.save(Edit::Ssh {
            name: "office",
            ssh: "office-vpn",
        })
        .unwrap();
        ed.save(Edit::Ssh {
            name: "lab",
            ssh: "lab.example",
        })
        .unwrap();
        assert!(
            ed.save(Edit::Ssh {
                name: "lab",
                ssh: "-oProxyCommand"
            })
            .is_err()
        );
        assert!(
            ed.save(Edit::Ssh {
                name: "lab",
                ssh: "office-vpn"
            })
            .is_err(),
            "two machines must not share one target"
        );
        let text = read(&path).unwrap();
        // The custom route is an override the owner wrote. It does not follow the edit.
        for part in ["# hello", "attach=['ssh','office']", "ssh = \"office-vpn\""] {
            assert!(text.contains(part), "{text}");
        }
        let loaded = Config::load(Some(&path)).unwrap();
        let ssh = |name: &str| {
            loaded
                .remote
                .iter()
                .find(|r| r.name == name)
                .map(|r| r.ssh.clone())
        };
        assert_eq!(ssh("office").as_deref(), Some("office-vpn"));
        assert_eq!(ssh("lab").as_deref(), Some("lab.example"));
        assert!(!ed.changed_on_disk());
        fs::write(&path, format!("{text}\n# outside edit\n")).unwrap();
        assert!(ed.changed_on_disk());
        let mut ed = Editor::open(Some(&link)).unwrap();
        ed.save(Edit::Remove("office")).unwrap();
        assert_eq!(Config::load(Some(&path)).unwrap().remote.len(), 1);
    }
    #[test]
    fn refuse_on_prompt_changes_only_its_own_key() {
        let root = tempfile::tempdir().unwrap();
        let path = root.path().join("config.toml");
        fs::write(
            &path,
            "# keep me\n[safety]\nmax_message_bytes = 4096 # bytes\nrefuse_on_prompt = true\n",
        )
        .unwrap();
        let mut ed = Editor::open(Some(&path)).unwrap();
        assert!(ed.config.safety.refuse_on_prompt);
        ed.save(Edit::RefuseOnPrompt(false)).unwrap();
        assert!(!ed.config.safety.refuse_on_prompt);
        let text = read(&path).unwrap();
        for part in [
            "# keep me",
            "max_message_bytes = 4096 # bytes",
            "refuse_on_prompt = false",
        ] {
            assert!(text.contains(part), "{text}");
        }
        // Editor::open resolves symlinks, so compare with the resolved path.
        assert_eq!(ed.path(), path.canonicalize().unwrap().as_path());
    }
    /// An older version refuses a file with an unknown section, so only the switch adds it.
    #[test]
    fn only_its_own_switch_writes_the_section_of_agent_messages() {
        let root = tempfile::tempdir().unwrap();
        let path = root.path().join("config.toml");
        fs::write(
            &path,
            "# keep me\n[safety]\nmax_message_bytes = 4096 # bytes\n",
        )
        .unwrap();
        let mut ed = Editor::open(Some(&path)).unwrap();
        assert!(!ed.config.agent_messages.enabled);
        ed.save(Edit::RefuseOnPrompt(false)).unwrap();
        ed.save(Edit::ShareOnStart(true)).unwrap();
        assert!(!read(&path).unwrap().contains("agent_messages"));
        ed.save(Edit::AgentMessages(true)).unwrap();
        assert!(ed.config.agent_messages.enabled);
        let text = read(&path).unwrap();
        for part in [
            "# keep me",
            "max_message_bytes = 4096 # bytes",
            "[agent_messages]\nenabled = true",
        ] {
            assert!(text.contains(part), "{text}");
        }
        ed.save(Edit::AgentMessages(false)).unwrap();
        assert!(!Config::load(Some(&path)).unwrap().agent_messages.enabled);
    }
    #[test]
    fn tracking_keeps_one_canonical_list_and_the_comments() {
        use rc_troll_usage::Provider::{Claude, Codex, Ollama};
        let root = tempfile::tempdir().unwrap();
        let path = root.path().join("config.toml");
        fs::write(&path, "# keep me\n[server]\nport = 8787 # port\n").unwrap();
        let mut ed = Editor::open(Some(&path)).unwrap();
        assert!(ed.config.usage.providers.is_empty());
        ed.save(Edit::Track {
            provider: Claude,
            on: true,
        })
        .unwrap();
        ed.save(Edit::Track {
            provider: Ollama,
            on: true,
        })
        .unwrap();
        // Turning on a tracked provider again changes nothing.
        ed.save(Edit::Track {
            provider: Ollama,
            on: true,
        })
        .unwrap();
        assert_eq!(ed.config.usage.providers, [Ollama, Claude]);
        let text = read(&path).unwrap();
        for part in [
            "# keep me",
            "port = 8787 # port",
            "providers = [\"ollama\", \"claude\"]",
        ] {
            assert!(text.contains(part), "{text}");
        }
        ed.save(Edit::Track {
            provider: Claude,
            on: false,
        })
        .unwrap();
        ed.save(Edit::Track {
            provider: Codex,
            on: false,
        })
        .unwrap();
        assert_eq!(Config::load(Some(&path)).unwrap().usage.providers, [Ollama]);
    }
    #[test]
    fn usage_rejects_unknown_and_repeated_providers() {
        let root = tempfile::tempdir().unwrap();
        let path = root.path().join("config.toml");
        fs::write(&path, "[usage]\nproviders = [\"chatgpt\"]\n").unwrap();
        assert!(Config::load(Some(&path)).is_err());
        fs::write(&path, "[usage]\nproviders = [\"codex\", \"codex\"]\n").unwrap();
        assert!(Config::load(Some(&path)).unwrap_err().contains("usage"));
        fs::write(&path, "[usage]\nmachines = [\"avery\", \"avery\"]\n").unwrap();
        assert!(Config::load(Some(&path)).unwrap_err().contains("usage"));
        fs::write(&path, "").unwrap();
        let usage = Config::load(Some(&path)).unwrap().usage;
        assert!(usage.providers.is_empty() && usage.machines.is_empty());
    }
    #[test]
    fn invalid_stale_and_busy_edits_leave_original_intact() {
        let root = tempfile::tempdir().unwrap();
        let path = root.path().join("config.toml");
        let mut ed = Editor::open(Some(&path)).unwrap();
        assert!(ed.save(Edit::Port(0)).is_err());
        let socket = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        assert!(
            ed.save(Edit::Port(socket.local_addr().unwrap().port()))
                .is_err()
        );
        assert!(
            ed.save(Edit::Advanced {
                discovery: 0.,
                idle: 0.,
                refuse: true
            })
            .is_err()
        );
        assert!(!path.exists());
        fs::write(&path, "# changed").unwrap();
        assert!(ed.save(Edit::Add("lab")).is_err());
        assert_eq!(read(&path).unwrap(), "# changed");
    }
}
