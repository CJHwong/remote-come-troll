//! Shared executable for the desktop app, HTTP server, shell hooks and tmux.
mod setup;
use clap::{Args, Parser, Subcommand};
use std::{env, fs, path::PathBuf, process::ExitCode};

#[derive(Parser)]
#[command(name = "rc-troll", version, about = "Remote Come Troll")]
struct Cli {
    #[command(subcommand)]
    command: Option<Command>,
}

#[derive(Subcommand)]
enum Command {
    /// Open the macOS menu bar app.
    #[cfg(target_os = "macos")]
    Menu(Menu),
    /// Start the web server.
    #[command(disable_help_flag = true)]
    Serve(Pass),
    /// Control the tmux sidebar.
    #[command(disable_help_flag = true)]
    Tmux(Pass),
    /// Record one Claude or Codex hook from standard input.
    Hook { agent: String },
    /// Record the end of an orchestrated session.
    RunEnd { session: String },
    /// Inspect this machine or install the bundled marketplace and integrations.
    Setup(setup::Options),
    /// Legacy settings-based hook registration. Prefer setup.
    InstallHooks {
        #[arg(long)]
        apply: bool,
        #[arg(long)]
        claude_config: Option<PathBuf>,
        #[arg(long)]
        codex_home: Option<PathBuf>,
    },
    /// Preview or apply a verified checkpoint and seven-day event retention.
    Checkpoint {
        #[arg(long)]
        config: Option<PathBuf>,
        #[arg(long, num_args=2, value_names=["NAME","DIRECTORY"])]
        import_remote: Vec<String>,
        #[arg(long)]
        apply: bool,
    },
    /// Check the local installation and print what needs attention.
    Doctor {
        #[arg(long)]
        config: Option<PathBuf>,
        #[arg(long)]
        port: Option<u16>,
    },
    /// Preview or import settings into the unified configuration.
    MigrateConfig {
        #[arg(long)]
        config: Option<PathBuf>,
        #[arg(long)]
        server: Option<PathBuf>,
        #[arg(long)]
        routes: Option<PathBuf>,
        #[arg(long)]
        apply: bool,
    },
}

#[derive(Args)]
struct Pass {
    #[arg(trailing_var_arg = true, allow_hyphen_values = true)]
    args: Vec<String>,
}

#[cfg(target_os = "macos")]
#[derive(Args, Default)]
struct Menu {
    #[arg(long)]
    config: Option<PathBuf>,
    #[arg(long)]
    port: Option<u16>,
    #[arg(long)]
    snapshot: bool,
    #[arg(long, value_parser = ["state", "on", "off"])]
    login_item: Option<String>,
    #[arg(long, hide = true)]
    check: bool,
}

#[cfg(target_os = "macos")]
fn menu(args: Menu) -> Result<(), String> {
    if let Some(action) = args.login_item.as_deref() {
        return rc_troll_macos::login_item(Some(action));
    }
    let config = rc_troll_config::Config::load_with(args.config.as_deref(), args.port, &[])?;
    let _logging = rc_troll_logging::init(&config.agents.state_dir.join("logs"), "menu")?;
    tracing::info!(port = config.server.port, "menu starting");
    rc_troll_macos::configure(&config);
    if args.snapshot {
        return rc_troll_macos::snapshot(config);
    }
    rc_troll_macos::run(rc_troll_macos::MenuOptions {
        host: config.server.host,
        port: config.server.port,
        port_override: args.port,
        config: args.config,
        check: args.check,
    })
}

fn install_hooks(
    apply: bool,
    claude: Option<PathBuf>,
    codex: Option<PathBuf>,
) -> Result<(), String> {
    let dir = tempfile::tempdir().map_err(|e| e.to_string())?;
    let script = dir.path().join("install.py");
    fs::write(&script, include_bytes!("../install.py")).map_err(|e| e.to_string())?;
    let helpers = dir.path().join("scripts");
    fs::create_dir(&helpers).map_err(|e| e.to_string())?;
    fs::write(
        helpers.join("stream-events.py"),
        include_bytes!("../scripts/stream-events.py"),
    )
    .map_err(|e| e.to_string())?;
    let mut child = std::process::Command::new("python3");
    child
        .arg(script)
        .arg("--native-binary")
        .arg(env::current_exe().map_err(|e| e.to_string())?);
    if apply {
        child.arg("--apply");
    }
    if let Some(path) = claude {
        child.arg("--claude-config").arg(path);
    }
    if let Some(path) = codex {
        child.arg("--codex-home").arg(path);
    }
    let status = child
        .status()
        .map_err(|e| format!("starting hook installer: {e}"))?;
    if status.success() {
        Ok(())
    } else {
        Err(format!("hook installer exited with {status}"))
    }
}

fn run() -> Result<(), String> {
    let mut argv = env::args();
    let name = PathBuf::from(argv.next().unwrap_or_default());
    let args: Vec<_> = argv.collect();
    // A bundle signature references Info.plist. Hand installers off to the
    // independently signed copy so even older tmux self-copy paths are safe.
    #[cfg(target_os = "macos")]
    if matches!(args.first().map(String::as_str), Some("setup" | "install"))
        || (args.first().is_some_and(|a| a == "tmux")
            && args.get(1).is_some_and(|a| a == "install"))
    {
        use std::os::unix::process::CommandExt;
        let exe = env::current_exe().map_err(|e| e.to_string())?;
        if exe.ends_with("Contents/MacOS/rc-troll") {
            let helper = exe
                .parent()
                .unwrap()
                .parent()
                .unwrap()
                .join("Helpers/rc-troll-deploy");
            return Err(format!(
                "Cannot launch bundled installer: {}",
                std::process::Command::new(helper).args(&args).exec()
            ));
        }
    }
    // Installed sidebar launchers, remote installers, and spawned workers
    // invoke this same executable using the existing tmux command contract.
    if name.file_name().is_some_and(|n| n == "rc-troll-tmux")
        || args
            .first()
            .is_some_and(|s| matches!(s.as_str(), "--socket" | "install"))
    {
        return rc_troll_tmux::run(args).map_err(|e| e.to_string());
    }
    match Cli::parse().command {
        #[cfg(target_os = "macos")]
        Some(Command::Menu(args)) => menu(args),
        Some(Command::Serve(pass)) => rc_troll_server::serve(pass.args),
        Some(Command::Tmux(pass)) => rc_troll_tmux::run(pass.args).map_err(|e| e.to_string()),
        Some(Command::Hook { agent }) => {
            rc_troll_hooks::hook(&agent);
            Ok(())
        }
        Some(Command::RunEnd { session }) => rc_troll_hooks::run_end(&session),
        Some(Command::Setup(options)) => setup::run(options),
        Some(Command::InstallHooks {
            apply,
            claude_config,
            codex_home,
        }) => install_hooks(apply, claude_config, codex_home),
        Some(Command::Checkpoint {
            config,
            import_remote,
            apply,
        }) => {
            let cfg = rc_troll_config::Config::load_with(config.as_deref(), None, &[])?;
            let remote = match import_remote.as_slice() {
                [name, path] => Some((name.as_str(), std::path::Path::new(path))),
                _ => None,
            };
            rc_troll_server::checkpoint(&cfg, remote, apply)
        }
        Some(Command::Doctor { config, port }) => {
            rc_troll_server::doctor::run(config.as_deref(), port)
        }
        Some(Command::MigrateConfig {
            config,
            server,
            routes,
            apply,
        }) => {
            let migration = rc_troll_config::Migration::discover(
                config.as_deref(),
                server.as_deref(),
                routes.as_deref(),
            )?;
            println!("{}", migration.summary());
            if apply {
                migration.apply()?;
            }
            Ok(())
        }
        #[cfg(target_os = "macos")]
        None => menu(Menu::default()),
        #[cfg(not(target_os = "macos"))]
        None => {
            use clap::CommandFactory;
            Cli::command().print_help().map_err(|e| e.to_string())
        }
    }
}
fn main() -> ExitCode {
    match run() {
        Ok(()) => ExitCode::SUCCESS,
        Err(message) => {
            eprintln!("{message}");
            if env::args().nth(1).as_deref() == Some("run-end") {
                ExitCode::from(2)
            } else {
                ExitCode::FAILURE
            }
        }
    }
}
