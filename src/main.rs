//! Shared executable for the desktop app, HTTP server, agent hooks and tmux.
mod agents;
mod paste;
mod setup;
mod usage;
use clap::{Args, Parser, Subcommand};
use std::{env, path::PathBuf, process::ExitCode};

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
    /// Attach to tmux over SSH or Mosh with local Ctrl+V image paste.
    Attach(paste::Attach),
    /// Handle a Ctrl+V from a login wrapper.
    #[command(hide = true)]
    PasteImage(paste::Paste),
    /// Confirm the focused terminal agent and receive a compact image.
    #[command(hide = true)]
    ReceiveImage(paste::Receive),
    /// Stream this host's events and process status over standard I/O.
    Stream(rc_troll_server::stream::Options),
    /// Print the name of this machine in its event files.
    #[command(hide = true)]
    HostName {
        #[arg(long)]
        directory: Option<PathBuf>,
    },
    /// Serve a single bounded file request over SSH.
    #[command(hide = true)]
    RemoteFiles,
    /// Stage a compact composer attachment on its destination machine.
    #[command(hide = true)]
    StoreImage,
    /// Record one event of Claude Code, Codex or Pi from standard input.
    Hook { agent: String },
    /// Record the end of an orchestrated session.
    RunEnd { session: String },
    /// Read plan usage from Ollama, Codex and Claude on this machine.
    Usage(usage::Options),
    /// List the Claude Code, Codex and Pi sessions that an agent can ask.
    Agents(agents::List),
    /// Send a message from this agent session to another one.
    Ask(agents::Ask),
    /// Show what became of a message, and the reply.
    Task(agents::Follow),
    /// Inspect this machine or install the bundled marketplace and integrations.
    Setup(setup::Options),
    #[command(hide = true)]
    RetireCache,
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

fn host_name(directory: Option<PathBuf>) -> Result<(), String> {
    let name = rc_troll_server::stream::state_directory(directory)
        .and_then(|state| rc_troll_hooks::host::read(&state))
        .map_err(|error| error.to_string())?;
    println!("{name}");
    Ok(())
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
        Some(Command::Attach(options)) => paste::attach(options),
        Some(Command::ReceiveImage(options)) => paste::receive(options),
        Some(Command::PasteImage(options)) => match paste::paste(options) {
            Ok(true) => Ok(()),
            Ok(false) => std::process::exit(1),
            Err(message) => Err(message),
        },
        Some(Command::Stream(options)) => rc_troll_server::stream::run(options),
        Some(Command::HostName { directory }) => host_name(directory),
        Some(Command::StoreImage) => rc_troll_server::images::store_stdin(),
        Some(Command::RemoteFiles) => rc_troll_server::remote_files(),
        Some(Command::Hook { agent }) => {
            rc_troll_hooks::hook(&agent, agents::note);
            Ok(())
        }
        Some(Command::RunEnd { session }) => rc_troll_hooks::run_end(&session),
        Some(Command::Usage(options)) => usage::run(options),
        // These have more than two results, and each one has its own exit code.
        Some(Command::Agents(options)) => std::process::exit(agents::list(options)),
        Some(Command::Ask(options)) => std::process::exit(agents::ask(options)),
        Some(Command::Task(options)) => std::process::exit(agents::follow(options)),
        Some(Command::Setup(options)) => setup::run(options),
        Some(Command::RetireCache) => setup::compatibility::retire(),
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
            if matches!(
                env::args().nth(1).as_deref(),
                Some("run-end" | "paste-image")
            ) {
                ExitCode::from(2)
            } else {
                ExitCode::FAILURE
            }
        }
    }
}
