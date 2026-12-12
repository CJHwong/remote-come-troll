use super::Tab;
use super::run::{Runner, executable_is, shell_quote, words};
use std::{
    env,
    path::{Path, PathBuf},
};

#[derive(Clone, Debug)]
pub(super) struct Route {
    argv: Vec<String>,
    attach: Vec<String>,
    pub(super) tab: String,
    pub(super) host: String,
    pub(super) socket: String,
}

impl Route {
    pub(super) fn local(socket: &str) -> Self {
        let binary = ["/opt/homebrew/bin/tmux", "/usr/local/bin/tmux"]
            .into_iter()
            .find(|s| Path::new(s).exists())
            .unwrap_or("tmux");
        // Honor a working tmux on the launcher's PATH.
        let program = env::var_os("PATH")
            .and_then(|paths| {
                env::split_paths(&paths)
                    .map(|p| p.join("tmux"))
                    .find(|p| p.is_file())
            })
            .unwrap_or_else(|| PathBuf::from(binary))
            .to_string_lossy()
            .into_owned();
        Route {
            argv: vec![program],
            attach: vec![],
            tab: String::new(),
            host: String::new(),
            socket: socket.to_string(),
        }
    }

    pub(super) fn remote(host: &str, socket: &str) -> Option<Self> {
        let peers = &crate::settings()?.peers;
        let routes = peers.routes(None);
        let data = routes.get(host)?;
        let mut argv = data.tmux.clone();
        if argv.is_empty() {
            if peers.is_compact(host) {
                return None;
            }
            argv.push("tmux".into());
        }
        Some(Route {
            argv,
            attach: data.attach.clone(),
            tab: data.tab.clone(),
            host: host.into(),
            socket: socket.into(),
        })
    }

    fn arguments(&self, args: &[&str]) -> Vec<String> {
        let mut result = vec!["-u".to_string()];
        if !self.socket.is_empty() {
            result.extend(words(&["-S", &self.socket]));
        }
        result.extend(words(args));
        result
    }

    pub(super) fn tmux(&self, runner: &Runner, args: &[&str]) -> Result<String, String> {
        let mut arguments = self.argv[1..].to_vec();
        arguments.extend(transport(&self.argv, self.arguments(args)));
        runner.run(&self.argv[0], &arguments)
    }
    // Use our local PTY only for the built-in SSH route or a recognized
    // transport. Arbitrary user-provided SSH options and commands stay intact.
    fn image_attach(&self, session: &str, via: &str) -> Option<String> {
        let host = ssh_destination(self.argv.iter().map(String::as_str))?;
        if !rc_troll_config::valid_alias(host)
            || (!self.socket.is_empty() && !self.socket.starts_with('/'))
        {
            return None;
        }
        if via == "ssh" {
            let generated = rc_troll_config::RemoteConfig {
                ssh: host.to_owned(),
                ..Default::default()
            }
            .menu_route();
            if self.argv != generated.tmux {
                return None;
            }
        }
        let binary = env::current_exe().ok()?;
        let mut args = words(&[binary.to_str()?, "attach", host, "--via", via]);
        if !self.socket.is_empty() {
            args.extend(words(&["--socket", &self.socket]));
        }
        args.extend(words(&["--", session]));
        Some(
            args.iter()
                .map(|s| shell_quote(s))
                .collect::<Vec<_>>()
                .join(" "),
        )
    }

    pub(super) fn attach_command(&self, session: &str) -> String {
        let arguments = self.arguments(&["attach-session", "-t", session]);
        let mut argv = self.argv.clone();
        if let Some(i) = argv.iter().position(|arg| arg == "-T") {
            argv[i] = "-t".into();
        } else if let Some(i) = argv.iter().position(|arg| executable_is(arg, "ssh")) {
            argv.insert(i + 1, "-t".into());
        }
        let fallback = self
            .image_attach(session, "ssh")
            .unwrap_or_else(|| command_line(&argv, &arguments));
        if self.attach.is_empty() {
            return fallback;
        }
        let first = match self.attach.as_slice() {
            [program, peer, separator, tmux]
                if executable_is(program, "mosh-tailcat")
                    && separator == "--"
                    && executable_is(tmux, "tmux")
                    && Some(peer.as_str())
                        == ssh_destination(self.argv.iter().map(String::as_str)) =>
            {
                self.image_attach(session, "mosh-tailcat")
            }
            _ => None,
        }
        .unwrap_or_else(|| command_line(&self.attach, &arguments));
        format!("{first}; code=$?; [ $code -eq 69 ] && exec {fallback}; exit $code")
    }
    pub(super) fn matching_tabs(&self, runner: &Runner, tabs: &[Tab]) -> Vec<Tab> {
        if self.tab.is_empty() {
            return vec![];
        }
        let name = self.tab.to_lowercase();
        let mut matches: Vec<_> = tabs
            .iter()
            .filter(|tab| tab.name.to_lowercase().contains(&name))
            .cloned()
            .collect();
        let Some(host) = ssh_destination(self.argv.iter().map(String::as_str)) else {
            return matches;
        };
        let ps = runner
            .run("/bin/ps", &words(&["-A", "-o", "tty=,command="]))
            .unwrap_or_default();
        let attach = self
            .attach
            .first()
            .and_then(|s| Path::new(s).file_name())
            .and_then(|s| s.to_str());
        let ttys: Vec<_> = ps
            .lines()
            .filter_map(|line| {
                let mut words = line.split_whitespace();
                let tty = words.next()?.strip_prefix("tty")?;
                let args: Vec<_> = words.collect();
                let from_attach = attach
                    .and_then(|name| args.iter().position(|arg| executable_is(arg, name)))
                    .and_then(|i| match args.get(i + 1) {
                        Some(&"proxy") => args.get(i + 2),
                        first => first,
                    })
                    .copied();
                let native = args.windows(3).any(|triple| {
                    executable_is(triple[0], "rc-troll")
                        && triple[1] == "attach"
                        && triple[2] == host
                });
                (native
                    || from_attach == Some(host)
                    || ssh_destination(args.into_iter()) == Some(host))
                .then(|| format!("/dev/tty{tty}"))
            })
            .collect();
        matches.retain(|tab| ttys.contains(&tab.tty));
        matches
    }
}

fn ssh_destination<'a>(mut args: impl Iterator<Item = &'a str>) -> Option<&'a str> {
    args.find(|arg| executable_is(arg, "ssh"))?;
    while let Some(arg) = args.next() {
        if !arg.starts_with('-') || arg.len() == 1 {
            return Some(arg);
        }
        if arg.len() == 2 && "BbcDEeFIiJLlmOoPpQRSWw".contains(&arg[1..]) {
            args.next();
        }
    }
    None
}

fn transport(argv: &[String], args: Vec<String>) -> Vec<String> {
    if argv.iter().any(|arg| executable_is(arg, "ssh")) {
        args.iter().map(|arg| shell_quote(arg)).collect()
    } else {
        args
    }
}
fn command_line(argv: &[String], args: &[String]) -> String {
    argv.iter()
        .cloned()
        .chain(transport(argv, args.to_owned()))
        .map(|s| shell_quote(&s))
        .collect::<Vec<_>>()
        .join(" ")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn built_in_routes_wrap_only_interactive_attach() {
        let data = rc_troll_config::RemoteConfig {
            ssh: "peer".into(),
            ..Default::default()
        }
        .menu_route();
        let mut route = Route {
            argv: data.tmux,
            attach: vec![],
            tab: String::new(),
            host: "peer".into(),
            socket: "/tmp/tmux socket".into(),
        };
        let command = route.attach_command("$2");
        assert!(
            command
                .contains("'attach' 'peer' '--via' 'ssh' '--socket' '/tmp/tmux socket' '--' '$2'")
        );
        route.attach = words(&["mosh-tailcat", "peer", "--", "tmux"]);
        let mosh = route.attach_command("$2");
        assert!(mosh.contains("'--via' 'mosh-tailcat'"));
        assert!(mosh.contains("code -eq 69"));
        route.attach = words(&["other-tool", "peer"]);
        assert!(
            route
                .attach_command("$2")
                .starts_with("'other-tool' 'peer'")
        );
    }

    #[test]
    fn ssh_route_preserves_session_and_socket_when_both_shells_parse_the_command() {
        let route = Route {
            argv: words(&["ssh", "-T", "-o", "BatchMode=yes", "office", "tmux"]),
            attach: Vec::new(),
            tab: String::new(),
            host: "office".into(),
            socket: "/tmp/test 'socket'".into(),
        };
        let arguments = route.arguments(&["attach-session", "-t", "$3"]);
        let remote_command = transport(&route.argv, arguments.clone()).join(" ");
        let runner = Runner::new();
        let output = runner
            .run(
                "/bin/sh",
                &words(&["-c", &format!("printf '%s\\n' {remote_command}")]),
            )
            .unwrap();
        assert_eq!(output.lines().collect::<Vec<_>>(), arguments);
        let line = route.attach_command("$3");
        let args = runner
            .run(
                "/bin/sh",
                &words(&["-c", &format!("printf '%s\\n' {line}")]),
            )
            .unwrap();
        assert!(args.starts_with("ssh\n-t\n-o\nBatchMode=yes\noffice\ntmux\n"));
        assert_eq!(
            ssh_destination(route.argv.iter().map(String::as_str)),
            Some("office")
        );
    }
}
