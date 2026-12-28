//! Plan usage for Ollama, Codex and Claude, read through each tool's own interface.
//!
//! Every probe works for any user of the tool. None reads a browser cookie, a
//! keychain token or another program's cache.
mod claude;
mod codex;
pub mod http;
mod ollama;
mod process;
mod time;

use serde::{Deserialize, Serialize};
use std::ffi::OsStr;
use std::os::unix::fs::PermissionsExt;
use std::path::PathBuf;
use std::process::Command;

#[derive(Serialize, Deserialize, Clone, Copy, PartialEq, Eq, Hash, Debug)]
#[serde(rename_all = "lowercase")]
pub enum Provider {
    Ollama,
    Codex,
    Claude,
}

impl Provider {
    pub const ALL: [Provider; 3] = [Provider::Ollama, Provider::Codex, Provider::Claude];

    pub fn name(self) -> &'static str {
        match self {
            Provider::Ollama => "ollama",
            Provider::Codex => "codex",
            Provider::Claude => "claude",
        }
    }

    pub fn parse(name: &str) -> Option<Provider> {
        Provider::ALL.into_iter().find(|p| p.name() == name)
    }
}

/// The length of a limit window. Each provider resets these independently.
#[derive(Serialize, Deserialize, Clone, Copy, PartialEq, Eq, Debug)]
#[serde(rename_all = "lowercase")]
pub enum Span {
    /// The five-hour window.
    Session,
    /// The seven-day window.
    Weekly,
}

#[derive(Serialize, Deserialize, Clone, PartialEq, Debug)]
pub struct Window {
    pub span: Span,
    /// Set when the limit covers one model family, not the whole plan.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub model: Option<String>,
    pub used_percent: f64,
    /// Unix seconds. None when the tool printed no reset time we can read.
    pub resets_at: Option<i64>,
}

/// The three states the settings page shows. A missing tool and a tool that
/// is installed but signed out need different actions from the user.
#[derive(Serialize, Deserialize, Clone, PartialEq, Debug)]
#[serde(tag = "state", rename_all = "lowercase")]
pub enum Probe {
    Missing { reason: String },
    Failing { reason: String },
    Working { windows: Vec<Window> },
}

#[derive(Serialize, Deserialize, Clone, PartialEq, Debug)]
pub struct Reading {
    pub provider: Provider,
    /// Unix seconds.
    pub read_at: i64,
    #[serde(flatten)]
    pub probe: Probe,
}

/// Which account a probe reads when the caller's environment names a profile.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Profile {
    /// Keep the caller's environment, as a command typed in a terminal does.
    Inherited,
    /// Read the default profile. The app inherits whatever shell started it, and
    /// an agent session's CLAUDE_CONFIG_DIR once made the app show another
    /// account's usage with nothing to say so.
    Default,
}

/// Variables that choose another profile, mark a run inside an agent session,
/// or make Claude omit plan limits because a host application manages the provider.
pub const SESSION_VARIABLES: [&str; 4] = [
    "CLAUDE_CONFIG_DIR",
    "CODEX_HOME",
    "CLAUDECODE",
    "CLAUDE_CODE_PROVIDER_MANAGED_BY_HOST",
];

/// Where the probes look for programs. The same search path goes to every
/// child as its PATH, because a version-manager shim (mise, asdf) finds its
/// manager through PATH and fails under launchd's short default.
pub(crate) struct Tools<'a> {
    search_path: &'a OsStr,
    profile: Profile,
}

impl Tools<'_> {
    pub(crate) fn find(&self, name: &str) -> Option<PathBuf> {
        let executable = |path: &PathBuf| {
            path.metadata()
                .is_ok_and(|m| m.is_file() && m.permissions().mode() & 0o111 != 0)
        };
        std::env::split_paths(self.search_path)
            .map(|dir| dir.join(name))
            .find(executable)
    }

    pub(crate) fn command(&self, program: PathBuf) -> Command {
        let mut command = Command::new(program);
        command.env("PATH", self.search_path);
        if self.profile == Profile::Default {
            for name in SESSION_VARIABLES {
                command.env_remove(name);
            }
        }
        command
    }
}

/// Reads one provider. `search_path` is a PATH-style list; the caller decides
/// it, because a launchd app and an SSH login see different ones.
pub fn probe(provider: Provider, search_path: &OsStr, profile: Profile) -> Reading {
    let tools = Tools {
        search_path,
        profile,
    };
    let probe = match provider {
        Provider::Ollama => ollama::probe(&tools),
        Provider::Codex => codex::probe(&tools),
        Provider::Claude => claude::probe(&tools),
    };
    Reading {
        provider,
        read_at: time::now(),
        probe,
    }
}

/// Probes run side by side: Claude takes about ten seconds, the others one.
pub fn probe_all(providers: &[Provider], search_path: &OsStr, profile: Profile) -> Vec<Reading> {
    std::thread::scope(|scope| {
        let probes: Vec<_> = providers
            .iter()
            .map(|&p| scope.spawn(move || probe(p, search_path, profile)))
            .collect();
        probes
            .into_iter()
            .zip(providers)
            .map(|(probe, &provider)| probe.join().unwrap_or_else(|_| panicked(provider)))
            .collect()
    })
}

fn panicked(provider: Provider) -> Reading {
    Reading {
        provider,
        read_at: 0,
        probe: Probe::Failing {
            reason: "the probe panicked".into(),
        },
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reading_serializes_state_beside_provider() {
        let reading = Reading {
            provider: Provider::Codex,
            read_at: 1_797_600_000,
            probe: Probe::Failing {
                reason: "timed out".into(),
            },
        };
        let json = serde_json::to_value(&reading).unwrap();
        assert_eq!(
            json,
            serde_json::json!({
                "provider": "codex",
                "read_at": 1_797_600_000,
                "state": "failing",
                "reason": "timed out",
            })
        );
        let back: Reading = serde_json::from_value(json).unwrap();
        assert_eq!(back, reading);
    }

    #[test]
    fn provider_names_round_trip() {
        for provider in Provider::ALL {
            assert_eq!(Provider::parse(provider.name()), Some(provider));
        }
        assert_eq!(Provider::parse("chatgpt"), None);
    }

    #[test]
    fn a_tool_outside_the_search_path_is_missing() {
        for provider in [Provider::Codex, Provider::Claude] {
            let reading = probe(provider, OsStr::new("/nonexistent"), Profile::Default);
            assert!(
                matches!(reading.probe, Probe::Missing { .. }),
                "{provider:?}"
            );
        }
    }

    fn removed(command: &Command) -> Vec<String> {
        let mut names: Vec<String> = command
            .get_envs()
            .filter(|(_, value)| value.is_none())
            .map(|(name, _)| name.to_string_lossy().into_owned())
            .collect();
        names.sort();
        names
    }

    #[test]
    fn the_default_profile_drops_the_session_variables() {
        let tools = Tools {
            search_path: OsStr::new("/bin:/usr/bin"),
            profile: Profile::Default,
        };
        let command = tools.command(PathBuf::from("/bin/sh"));
        assert_eq!(
            removed(&command),
            [
                "CLAUDECODE",
                "CLAUDE_CODE_PROVIDER_MANAGED_BY_HOST",
                "CLAUDE_CONFIG_DIR",
                "CODEX_HOME",
            ]
        );
    }

    #[test]
    fn the_inherited_profile_keeps_the_callers_variables() {
        let tools = Tools {
            search_path: OsStr::new("/bin:/usr/bin"),
            profile: Profile::Inherited,
        };
        let command = tools.command(PathBuf::from("/bin/sh"));
        assert!(removed(&command).is_empty(), "{:?}", removed(&command));
    }

    #[test]
    fn children_inherit_the_search_path() {
        let tools = Tools {
            search_path: OsStr::new("/bin:/usr/bin"),
            profile: Profile::Default,
        };
        let sh = tools.find("sh").unwrap();
        let mut command = tools.command(sh);
        command.args(["-c", "printf %s \"$PATH\""]);
        let out = crate::process::output(command, std::time::Duration::from_secs(5));
        assert_eq!(out, Ok(b"/bin:/usr/bin".to_vec()));
    }
}
