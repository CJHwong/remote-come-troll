//! Each listener has its own shutdown signal. Retiring a listener stops new connections and lets existing streams finish.
use super::{
    config::{Args, Config},
    web::{self, App, Runtime},
};
use std::{net::SocketAddr, sync::Arc, time::Duration};

/// A quit waits briefly for open web streams, then aborts them. Phone sharing stops at the
/// same time, so neither wait adds to the other.
const SHUTDOWN_GRACE: Duration = Duration::from_secs(1);
use tokio::{
    net::TcpListener,
    sync::{mpsc, oneshot, watch},
    task::JoinSet,
};

pub(super) fn load(args: &Args) -> Result<Config, String> {
    Config::load_with(args.config.as_deref(), args.port, &args.profile_dir)
}

pub(super) async fn bind(config: &Config) -> Result<TcpListener, String> {
    let server = &config.server;
    TcpListener::bind((server.host.as_str(), server.port))
        .await
        .map_err(|e| format!("cannot listen on {}:{}: {e}", server.host, server.port))
}

struct Listeners {
    serving: JoinSet<Result<(), String>>,
    active: Option<oneshot::Sender<()>>,
    bound: SocketAddr,
}
impl Listeners {
    fn start(socket: TcpListener, app: Arc<App>) -> Result<Self, String> {
        let bound = socket.local_addr().map_err(|e| e.to_string())?;
        super::auth::set_bound_port(&app.bound_port, bound);
        let mut listeners = Self {
            bound,
            active: None,
            serving: JoinSet::new(),
        };
        listeners.replace(socket, app);
        Ok(listeners)
    }
    fn replace(&mut self, socket: TcpListener, app: Arc<App>) {
        let (tx, rx) = oneshot::channel::<()>();
        self.serving.spawn(async move {
            axum::serve(
                socket,
                web::router(app).into_make_service_with_connect_info::<SocketAddr>(),
            )
            .with_graceful_shutdown(async {
                let _ = rx.await;
            })
            .await
            .map_err(|e| e.to_string())
        });
        // Dropping the previous sender retires its listener while established streams keep the shared App.
        self.active = Some(tx);
    }
    async fn apply(&mut self, args: &Args, app: &Arc<App>) -> Result<(), String> {
        // The optional default file can disappear to select the zero-config defaults.
        // An explicitly selected file must exist on startup and on every reload.
        let next = load(args)?;
        // An empty file is most often a save in progress. Keep every running setting
        // until it has content. A missing default file is a reset to the defaults, and
        // even that never revokes a configured key.
        if next.blank_source && !next.missing_source {
            return Err(
                "The settings file is empty. The server keeps its running settings.".into(),
            );
        }
        let previous = app.runtime.borrow().clone();
        // A missing default file keeps the running pipe and its keys (see Connect::reconfigure),
        // so publish those, not the defaults, and Settings shows what really runs.
        let next = if next.blank_source {
            Config {
                connect: previous.config.connect.clone(),
                ..next
            }
        } else {
            next
        };
        // The same settings are a no-op only while the saved files match memory. After a
        // failed save, saving them again, or the old ones, retries the write.
        if next == previous.config && !app.sharing.lock().await.connect.unsynced() {
            return Ok(());
        }
        let rebind = next.server != previous.config.server;
        let same_address = if rebind {
            tokio::net::lookup_host((next.server.host.as_str(), next.server.port))
                .await
                .map_err(|e| e.to_string())?
                .any(|address| address == self.bound)
        } else {
            true
        };
        let new_socket = if same_address {
            None
        } else {
            let socket = bind(&next).await?;
            let addr = socket.local_addr().map_err(|e| e.to_string())?;
            Some((socket, addr))
        };
        // The new socket is bound but not serving yet. The pipe moves to it in one
        // restart. If that fails, the new socket is dropped and nothing is published,
        // so the old listener, the old pipe and the old runtime still agree.
        let forward = new_socket.as_ref().map_or(self.bound, |(_, addr)| *addr);
        app.sharing.lock().await.reconfigure(&next, forward).await?;
        let discovery = previous.discovery.reconfigured(&next);
        if let Some((socket, addr)) = new_socket {
            self.bound = addr;
            super::auth::set_bound_port(&app.bound_port, addr);
            self.replace(socket, app.clone());
        }
        app.runtime.send_replace(Arc::new(Runtime {
            config: next,
            discovery,
        }));
        Ok(())
    }
}

pub(super) async fn run(
    socket: TcpListener,
    app: Arc<App>,
    args: Args,
    mut changes: mpsc::Receiver<()>,
    stop: watch::Sender<bool>,
    shutdown: impl std::future::Future<Output = ()>,
) -> Result<(), String> {
    let mut listeners = Listeners::start(socket, app.clone())?;
    let mut upkeep = JoinSet::new();
    upkeep.spawn(super::connect::keep_running(app.clone()));
    tokio::pin!(shutdown);
    let mut result = Ok(());
    loop {
        tokio::select! {
            _=&mut shutdown=>break,
            changed=changes.recv()=>{
                if changed.is_none(){result=Err("Configuration watcher stopped.".into());break;}
                let error=listeners.apply(&args,&app).await.err().unwrap_or_default();
                if !error.is_empty() && *app.config_error.borrow()!=error{tracing::error!(%error, "configuration reload failed");}
                app.config_error.send_replace(error);
            }
            outcome=listeners.serving.join_next()=>{
                let failure=match outcome{Some(Ok(Ok(())))=>None,Some(Ok(Err(e)))=>Some(e),Some(Err(e))=>Some(e.to_string()),None=>Some("HTTP listener stopped".into())};
                if let Some(error)=failure {result=Err(error);break;}
            }
        }
    }
    stop.send_replace(true);
    listeners.active.take();
    let drain = async {
        if tokio::time::timeout(SHUTDOWN_GRACE, async {
            while listeners.serving.join_next().await.is_some() {}
        })
        .await
        .is_err()
        {
            listeners.serving.abort_all();
        }
    };
    let connect = async {
        // It can hold the lock in the middle of a start, and it must not start a pipe later.
        upkeep.shutdown().await;
        app.sharing
            .lock()
            .await
            .connect
            .stop()
            .await
            .map_err(|e| e.message)
    };
    let ((), connect) = tokio::join!(drain, connect);
    connect?;
    result
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::connect::Connect;
    use crate::test_program::write_program;
    use crate::web::Sharing;
    use clap::Parser;
    use std::{fs, os::unix::fs::PermissionsExt, path::Path};
    use tokio::sync::Mutex;

    /// The address the test controllers forward to, the default the controller starts with.
    fn forward() -> SocketAddr {
        "127.0.0.1:8787".parse().unwrap()
    }

    /// A free port that stays free. macOS and Linux give a listener on port 0 a number
    /// above 32767, so a test that runs beside this one never gets a port from here.
    async fn quiet_port() -> u16 {
        loop {
            let port = 20_000 + rand::random::<u16>() % 10_000;
            if TcpListener::bind(("127.0.0.1", port)).await.is_ok() {
                return port;
            }
        }
    }

    #[tokio::test]
    async fn occupied_port_preserves_runtime_until_a_valid_edit() {
        let root = std::env::temp_dir().join(format!("rct-reload-{:016x}", rand::random::<u64>()));
        fs::create_dir(&root).unwrap();
        let file = root.join("settings.toml");
        let first = TcpListener::bind(("127.0.0.1", 0)).await.unwrap();
        let old_port = first.local_addr().unwrap().port();
        let occupied = TcpListener::bind(("127.0.0.1", 0)).await.unwrap();
        let next_port = occupied.local_addr().unwrap().port();
        let args = Args::parse_from(["server", "--config", file.to_str().unwrap()]);
        // Keep the state directory in the test root. Without this, the reload writes the
        // owner's real connect-allow.txt from the default ~/.local/state/rc-troll.
        let state = format!("[agents]\nstate_dir = \"{}\"\n", root.display());
        fs::write(
            &file,
            format!("version=1\n{state}[server]\nport={old_port}\n"),
        )
        .unwrap();
        let cfg = load(&args).unwrap();
        let trust = Arc::new(crate::auth::Trust::open(&cfg.agents.state_dir).unwrap());
        let bound_port = std::sync::atomic::AtomicU16::new(0);
        let app = Arc::new(App {
            runtime: watch::channel(Arc::new(Runtime {
                config: cfg.clone(),
                discovery: crate::Discovery::new(cfg.clone()),
            }))
            .0,
            config_error: watch::channel(String::new()).0,
            transcripts: Default::default(),
            sharing: Mutex::new(Sharing::new(Connect::new(&cfg, false, trust.clone()))),
            stop: watch::channel(false).1,
            trust,
            bound_port,
            streams: Arc::new(tokio::sync::Semaphore::new(4)),
            ticks: watch::channel(0u64).1,
            usage: Default::default(),
            shaman: Default::default(),
            tasks: Default::default(),
        });
        let mut listeners = Listeners::start(first, app.clone()).unwrap();
        fs::write(
            &file,
            format!(
                "version=1\n{state}[server]\nport={next_port}\n[safety]\nmax_message_bytes=59\n"
            ),
        )
        .unwrap();
        assert!(
            listeners
                .apply(&args, &app)
                .await
                .unwrap_err()
                .contains("cannot listen")
        );
        assert_eq!(app.runtime.borrow().config, cfg);
        // Keep both reservations alive. Releasing a socket to claim its ephemeral port later
        // races the OS and other processes. A recovery edit can reuse the still-live listener.
        fs::write(
            &file,
            format!("version=1\n[server]\nport={old_port}\n[safety]\nmax_message_bytes=59\n"),
        )
        .unwrap();
        listeners.apply(&args, &app).await.unwrap();
        assert_eq!(app.runtime.borrow().config.server.port, old_port);
        assert_eq!(app.runtime.borrow().config.safety.max_message_bytes, 59);
        drop(listeners);
        fs::remove_dir_all(root).unwrap();
    }
    /// T05, T06 and F09 on a real listener and a running fake pipe. A port change whose
    /// pipe restart fails keeps the old listener, pipe and runtime together. The next good
    /// edit moves all three. An empty file then changes nothing.
    #[tokio::test]
    async fn a_port_change_moves_listener_and_pipe_together_or_not_at_all() {
        let root = std::env::temp_dir().join(format!("rct-move-{:016x}", rand::random::<u64>()));
        fs::create_dir(&root).unwrap();
        let identity = root.join("identity");
        fs::write(&identity, "a".repeat(64)).unwrap();
        fs::set_permissions(&identity, fs::Permissions::from_mode(0o600)).unwrap();
        let good = root.join("pipe");
        let broken = root.join("broken");
        let args_file = root.join("pipe-args");
        write_program(
            &good,
            &format!(
                "#!/bin/sh\nif [ \"$1\" = device-allowlist-version ]; then echo 3; exit 0; fi\necho \"$@\" > {}\necho endpointfixture\nexec sleep 40\n",
                args_file.display()
            ),
        );
        write_program(&broken, "#!/bin/sh\nexit 1\n");
        let file = root.join("settings.toml");
        let first = TcpListener::bind(("127.0.0.1", 0)).await.unwrap();
        let old_port = first.local_addr().unwrap().port();
        let new_port = quiet_port().await;
        let args = Args::parse_from(["server", "--config", file.to_str().unwrap()]);
        let settings = |port: u16, pipe: &Path| {
            format!(
                "version=1\n[agents]\nstate_dir = \"{}\"\n[server]\nport={port}\n[connect]\npipe_path = \"{}\"\npipe_identity = \"{}\"\n",
                root.display(),
                pipe.display(),
                identity.display()
            )
        };
        fs::write(&file, settings(old_port, &good)).unwrap();
        let cfg = load(&args).unwrap();
        let trust = Arc::new(crate::auth::Trust::open(&cfg.agents.state_dir).unwrap());
        let mut connect = Connect::new(&cfg, true, trust.clone());
        connect.forward_to("127.0.0.1");
        connect.start().await.unwrap();
        let app = Arc::new(App {
            runtime: watch::channel(Arc::new(Runtime {
                config: cfg.clone(),
                discovery: crate::Discovery::new(cfg.clone()),
            }))
            .0,
            config_error: watch::channel(String::new()).0,
            transcripts: Default::default(),
            sharing: Mutex::new(Sharing::new(connect)),
            stop: watch::channel(false).1,
            trust,
            bound_port: std::sync::atomic::AtomicU16::new(0),
            streams: Arc::new(tokio::sync::Semaphore::new(4)),
            ticks: watch::channel(0u64).1,
            usage: Default::default(),
            shaman: Default::default(),
            tasks: Default::default(),
        });
        let mut listeners = Listeners::start(first, app.clone()).unwrap();
        let health = |port: u16| async move {
            tokio::net::TcpStream::connect(("127.0.0.1", port))
                .await
                .is_ok()
        };
        let forwarded = || fs::read_to_string(&args_file).unwrap_or_default();
        assert!(forwarded().contains(&format!("--port {old_port}")));

        // The new pipe cannot start. Nothing moves.
        fs::write(&file, settings(new_port, &broken)).unwrap();
        assert!(listeners.apply(&args, &app).await.is_err());
        assert_eq!(app.runtime.borrow().config.server.port, old_port);
        assert!(health(old_port).await);
        // A program that a test beside this one starts has a copy of each socket until it runs.
        let closed = async { while health(new_port).await {} };
        let closed = tokio::time::timeout(Duration::from_secs(10), closed).await;
        closed.expect("the new socket was left open");
        assert!(app.sharing.lock().await.connect.running());
        assert!(forwarded().contains(&format!("--port {old_port}")));

        // A good edit moves the listener and the pipe together, and publishes last.
        fs::write(&file, settings(new_port, &good)).unwrap();
        listeners.apply(&args, &app).await.unwrap();
        assert_eq!(app.runtime.borrow().config.server.port, new_port);
        assert!(health(new_port).await);
        assert!(forwarded().contains(&format!("--port {new_port}")));

        // An empty file is a save in progress. The running settings stay.
        fs::write(&file, "").unwrap();
        let error = listeners.apply(&args, &app).await.unwrap_err();
        assert!(error.contains("empty"), "{error}");
        assert_eq!(app.runtime.borrow().config.server.port, new_port);
        assert!(app.sharing.lock().await.connect.running());
        app.sharing.lock().await.connect.stop().await.unwrap();
        drop(listeners);
        fs::remove_dir_all(root).unwrap();
    }

    /// `Share When Server Starts` acts only at launch. Changing it must not start or stop a share.
    #[tokio::test]
    async fn a_startup_preference_does_not_change_the_running_share() {
        let root = std::env::temp_dir().join(format!("rct-startup-{:016x}", rand::random::<u64>()));
        fs::create_dir(&root).unwrap();
        let identity = root.join("identity");
        fs::write(&identity, "a".repeat(64)).unwrap();
        fs::set_permissions(&identity, fs::Permissions::from_mode(0o600)).unwrap();
        let pipe = root.join("pipe");
        write_program(
            &pipe,
            "#!/bin/sh\nif [ \"$1\" = device-allowlist-version ]; then echo 3; exit 0; fi\necho endpointfixture\nexec sleep 40\n",
        );
        let mut cfg = Config::default();
        cfg.agents.state_dir = root.clone();
        cfg.connect.pipe_path = pipe.to_string_lossy().into_owned();
        cfg.connect.pipe_identity = identity;
        cfg.connect.allow = vec!["a".repeat(64)];
        let trust = Arc::new(crate::auth::Trust::open(&root).unwrap());
        let mut sharing = Sharing::new(Connect::new(&cfg, true, trust));

        let mut on = cfg.clone();
        on.connect.enabled = true;
        sharing.reconfigure(&on, forward()).await.unwrap();
        assert!(
            !sharing.connect.running(),
            "turning the preference on started a share"
        );

        sharing.connect.start().await.unwrap();
        let pid = sharing.connect.pipe_pid();
        sharing.connect.pair().await.unwrap();
        let code = sharing.connect.pairing_code();
        assert!(pid.is_some() && code.is_some());
        let mut off = on.clone();
        off.connect.enabled = false;
        sharing.reconfigure(&off, forward()).await.unwrap();
        // T11: the same pipe process keeps running and the code on screen stays valid.
        assert_eq!(sharing.connect.pipe_pid(), pid, "the pipe restarted");
        assert_eq!(
            sharing.connect.pairing_code(),
            code,
            "the pairing code changed"
        );
        // A settings change outside [connect] and a new allow list also keep the process.
        let mut other = off.clone();
        other.safety.max_message_bytes += 1;
        other.connect.allow.push("c".repeat(64));
        sharing.reconfigure(&other, forward()).await.unwrap();
        assert_eq!(sharing.connect.pipe_pid(), pid, "the pipe restarted");
        let allowed = fs::read_to_string(root.join("connect-allow.txt")).unwrap();
        assert!(allowed.contains(&"c".repeat(64)), "{allowed}");
        // A new forwarding port moves the pipe in one restart and keeps the code.
        sharing
            .reconfigure(&other, "127.0.0.1:9191".parse().unwrap())
            .await
            .unwrap();
        assert_ne!(sharing.connect.pipe_pid(), pid);
        assert_eq!(sharing.connect.forward_port(), 9191);
        assert_eq!(sharing.connect.pairing_code(), code);
        // A save that adds a key and breaks the pipe fails whole. The key is not admitted,
        // the old pipe runs again, and the code on screen stays valid.
        let broken = root.join("broken");
        write_program(&broken, "#!/bin/sh\nexit 1\n");
        let mut bad = other.clone();
        bad.connect.allow.push("d".repeat(64));
        bad.connect.pipe_path = broken.to_string_lossy().into_owned();
        let forward_9191 = "127.0.0.1:9191".parse().unwrap();
        assert!(sharing.reconfigure(&bad, forward_9191).await.is_err());
        let allowed = fs::read_to_string(root.join("connect-allow.txt")).unwrap();
        assert!(!allowed.contains(&"d".repeat(64)), "{allowed}");
        assert!(allowed.contains(&"c".repeat(64)), "{allowed}");
        assert!(sharing.connect.running());
        assert_eq!(sharing.connect.pairing_code(), code);
        sharing.connect.stop().await.unwrap();
        fs::remove_dir_all(root).unwrap();
    }

    /// A key the config drops loses access even when the pipe cannot restart.
    /// A blank reload changes nothing. A later explicit empty list, with the same
    /// settings, revokes the key the server still runs.
    #[tokio::test]
    async fn a_blank_reload_changes_nothing_and_a_later_empty_list_revokes() {
        let root = std::env::temp_dir().join(format!("rct-blank-{:016x}", rand::random::<u64>()));
        fs::create_dir(&root).unwrap();
        let identity = root.join("identity");
        fs::write(&identity, "a".repeat(64)).unwrap();
        fs::set_permissions(&identity, fs::Permissions::from_mode(0o600)).unwrap();
        let good = root.join("pipe");
        let broken = root.join("broken");
        write_program(
            &good,
            "#!/bin/sh\nif [ \"$1\" = device-allowlist-version ]; then echo 3; exit 0; fi\necho endpointfixture\nexec sleep 40\n",
        );
        write_program(&broken, "#!/bin/sh\nexit 1\n");
        let peer = "e".repeat(64);
        let mut cfg = Config::default();
        cfg.agents.state_dir = root.clone();
        cfg.connect.pipe_path = good.to_string_lossy().into_owned();
        cfg.connect.pipe_identity = identity;
        cfg.connect.allow = vec![peer.clone()];
        let trust = Arc::new(crate::auth::Trust::open(&root).unwrap());
        let mut sharing = Sharing::new(Connect::new(&cfg, true, trust.clone()));
        sharing.connect.reconcile_configured().unwrap();
        sharing.connect.start().await.unwrap();
        let mut enrolled = trust.snapshot();
        enrolled.grant(&peer);
        trust.commit(enrolled).unwrap();

        // The blank file names the same device but must not apply any setting from it.
        let mut blank = cfg.clone();
        blank.connect.allow.clear();
        blank.connect.pipe_path = broken.to_string_lossy().into_owned();
        blank.blank_source = true;
        sharing.reconfigure(&blank, forward()).await.unwrap();
        assert!(!trust.revoked_peers().contains(&peer));
        assert!(sharing.connect.runs_keys(std::slice::from_ref(&peer)));

        // The owner then writes an explicit empty list. Its settings equal the blank file's.
        let mut empty = blank.clone();
        empty.blank_source = false;
        assert!(sharing.reconfigure(&empty, forward()).await.is_err());
        assert!(trust.revoked_peers().contains(&peer));
        let allowed = fs::read_to_string(root.join("connect-allow.txt")).unwrap();
        assert!(!allowed.contains(&peer), "{allowed}");
    }

    /// The denial and the allowlist rewrite run before the pipe start.
    #[tokio::test]
    async fn a_dropped_key_is_denied_even_when_the_pipe_cannot_restart() {
        let root = std::env::temp_dir().join(format!("rct-dropped-{:016x}", rand::random::<u64>()));
        fs::create_dir(&root).unwrap();
        let identity = root.join("identity");
        fs::write(&identity, "a".repeat(64)).unwrap();
        fs::set_permissions(&identity, fs::Permissions::from_mode(0o600)).unwrap();
        let good = root.join("pipe");
        let broken = root.join("broken");
        write_program(
            &good,
            "#!/bin/sh\nif [ \"$1\" = device-allowlist-version ]; then echo 3; exit 0; fi\necho endpointfixture\nexec sleep 40\n",
        );
        write_program(&broken, "#!/bin/sh\nexit 1\n");
        let peer = "d".repeat(64);
        let mut cfg = Config::default();
        cfg.agents.state_dir = root.clone();
        cfg.connect.pipe_path = good.to_string_lossy().into_owned();
        cfg.connect.pipe_identity = identity;
        cfg.connect.allow = vec![peer.clone()];
        let trust = Arc::new(crate::auth::Trust::open(&root).unwrap());
        let mut sharing = Sharing::new(Connect::new(&cfg, true, trust.clone()));
        // Startup records the configured keys before the share starts.
        sharing.connect.reconcile_configured().unwrap();
        sharing.connect.start().await.unwrap();
        let mut enrolled = trust.snapshot();
        enrolled.grant(&peer);
        trust.commit(enrolled).unwrap();

        let mut dropped = cfg.clone();
        dropped.connect.allow.clear();
        dropped.connect.pipe_path = broken.to_string_lossy().into_owned();
        assert!(sharing.reconfigure(&dropped, forward()).await.is_err());
        assert!(trust.revoked_peers().contains(&peer));
        let allowed = fs::read_to_string(root.join("connect-allow.txt")).unwrap();
        assert!(!allowed.contains(&peer), "{allowed}");
        sharing.connect.stop().await.unwrap();
        fs::remove_dir_all(root).unwrap();
    }

    #[tokio::test]
    async fn share_changes_preserve_manual_mode_and_recover_when_replacement_exits() {
        let root = std::env::temp_dir().join(format!("rct-sharing-{:016x}", rand::random::<u64>()));
        fs::create_dir(&root).unwrap();
        let identity = root.join("identity");
        fs::write(&identity, "a".repeat(64)).unwrap();
        fs::set_permissions(&identity, fs::Permissions::from_mode(0o600)).unwrap();
        let good = root.join("pipe");
        let broken = root.join("broken");
        // The server checks the pipe version before it starts the listener.
        write_program(
            &good,
            "#!/bin/sh\nif [ \"$1\" = device-allowlist-version ]; then echo 3; exit 0; fi\necho endpointfixture\nexec sleep 40\n",
        );
        write_program(&broken, "#!/bin/sh\nexit 1\n");
        let mut cfg = Config::default();
        cfg.agents.state_dir = root.clone();
        cfg.connect.pipe_path = good.to_string_lossy().into_owned();
        cfg.connect.pipe_identity = identity;
        cfg.connect.allow = vec!["a".repeat(64)];
        let trust = Arc::new(crate::auth::Trust::open(&root).unwrap());
        let mut sharing = Sharing::new(Connect::new(&cfg, true, trust));
        sharing.connect.start().await.unwrap();
        let mut routine = cfg.clone();
        routine.safety.max_message_bytes += 1;
        sharing.reconfigure(&routine, forward()).await.unwrap();
        assert!(sharing.connect.running());
        let mut invalid = cfg.clone();
        invalid.connect.pipe_path = broken.to_string_lossy().into_owned();
        assert!(sharing.reconfigure(&invalid, forward()).await.is_err());
        assert_eq!(sharing.connect.status().await["address"], "endpointfixture");
        sharing.connect.stop().await.unwrap();
        let mut disabled = routine.clone();
        disabled.connect.allow = vec!["b".repeat(64)];
        sharing.reconfigure(&disabled, forward()).await.unwrap();
        assert!(!sharing.connect.running());
        fs::remove_dir_all(root).unwrap();
    }

    const PIPE: &str = "#!/bin/sh\nif [ \"$1\" = device-allowlist-version ]; then echo 3; exit 0; fi\necho endpointfixture\nexec sleep 40\n";

    fn key(c: char) -> String {
        c.to_string().repeat(64)
    }

    /// A state folder with a working pipe and these configured keys.
    fn bed(name: &str, allow: &[String]) -> (std::path::PathBuf, Config, Arc<crate::auth::Trust>) {
        let root = std::env::temp_dir().join(format!("rct-{name}-{:016x}", rand::random::<u64>()));
        fs::create_dir(&root).unwrap();
        let identity = root.join("identity");
        fs::write(&identity, "a".repeat(64)).unwrap();
        fs::set_permissions(&identity, fs::Permissions::from_mode(0o600)).unwrap();
        let pipe = root.join("pipe");
        write_program(&pipe, PIPE);
        let mut cfg = Config::default();
        cfg.agents.state_dir = root.clone();
        cfg.connect.pipe_path = pipe.to_string_lossy().into_owned();
        cfg.connect.pipe_identity = identity;
        cfg.connect.allow = allow.to_vec();
        let trust = Arc::new(crate::auth::Trust::open(&root).unwrap());
        (root, cfg, trust)
    }

    fn enroll(trust: &crate::auth::Trust, peer: &str) {
        let mut next = trust.snapshot();
        next.grant(peer);
        trust.commit(next).unwrap();
    }

    /// A directory where a state file goes makes the atomic rename onto it fail,
    /// for any user, root included. The file's earlier content is kept aside.
    fn block(path: &Path) -> Option<String> {
        let kept = fs::read_to_string(path).ok();
        let _ = fs::remove_file(path);
        fs::create_dir(path).unwrap();
        kept
    }

    /// Remove the block and put the earlier content back, as a disk that recovered.
    fn unblock(path: &Path, kept: Option<String>) {
        fs::remove_dir(path).unwrap();
        if let Some(kept) = kept {
            fs::write(path, kept).unwrap();
        }
    }

    fn allowlist(root: &Path) -> String {
        fs::read_to_string(root.join("connect-allow.txt")).unwrap_or_default()
    }

    /// R01. A failed allowlist write leaves the added key out, and the same settings
    /// saved again write it. A dropped key leaves the file on the retry too.
    #[tokio::test]
    async fn an_identical_reload_retries_a_failed_allowlist_write() {
        let (root, cfg, trust) = bed("r01", &[key('a'), key('b')]);
        let mut sharing = Sharing::new(Connect::new(&cfg, true, trust));
        sharing.connect.reconcile_configured().unwrap();
        sharing.reconfigure(&cfg, forward()).await.unwrap();
        let path = root.join("connect-allow.txt");
        fs::write(&path, format!("{}\n{}\n", key('a'), key('b'))).unwrap();

        let mut next = cfg.clone();
        next.connect.allow = vec![key('a'), key('c')];
        let kept = block(&path);
        assert!(sharing.reconfigure(&next, forward()).await.is_err());
        // The added key is not admitted by settings that did not apply.
        assert!(sharing.connect.runs_keys(&cfg.connect.allow));
        unblock(&path, kept);

        sharing.reconfigure(&next, forward()).await.unwrap();
        assert!(sharing.connect.runs_keys(&next.connect.allow));
        let allowed = allowlist(&root);
        assert!(allowed.contains(&key('c')), "{allowed}");
        assert!(!allowed.contains(&key('b')), "{allowed}");
        fs::remove_dir_all(root).unwrap();
    }

    /// R02 and R06. A failed trust save keeps the denial in memory. The same settings
    /// saved again, after more failures, write the denial to disk.
    #[tokio::test]
    async fn an_identical_reload_retries_a_failed_trust_save() {
        let peer = key('e');
        let (root, cfg, trust) = bed("r02", std::slice::from_ref(&peer));
        let mut sharing = Sharing::new(Connect::new(&cfg, true, trust.clone()));
        sharing.connect.reconcile_configured().unwrap();
        enroll(&trust, &peer);
        let ledger = root.join("trust.json");

        let mut next = cfg.clone();
        next.connect.allow.clear();
        let kept = block(&ledger);
        for _ in 0..3 {
            assert!(sharing.reconfigure(&next, forward()).await.is_err());
            assert!(trust.revoked_peers().contains(&peer));
            assert!(!allowlist(&root).contains(&peer));
        }
        unblock(&ledger, kept);

        sharing.reconfigure(&next, forward()).await.unwrap();
        let saved = fs::read_to_string(&ledger).unwrap();
        let saved: serde_json::Value = serde_json::from_str(&saved).unwrap();
        assert_eq!(saved["revoked"], serde_json::json!([peer]), "{saved}");
        assert_eq!(saved["devices"], serde_json::json!([]), "{saved}");
        assert!(!allowlist(&root).contains(&peer));
        fs::remove_dir_all(root).unwrap();
    }

    /// R03 and R05. The new pipe fails to start and the rollback write fails too. Both
    /// failures are reported, the old pipe runs again, the added key is not admitted, and
    /// the dropped enrolled key stays revoked. Restoring the old settings writes the file.
    #[tokio::test]
    async fn a_failed_restart_and_a_failed_rollback_are_both_reported() {
        let peer = key('e');
        let (root, cfg, trust) = bed("r03", &[peer.clone(), key('a')]);
        let mut sharing = Sharing::new(Connect::new(&cfg, true, trust.clone()));
        sharing.connect.reconcile_configured().unwrap();
        sharing.connect.start().await.unwrap();
        enroll(&trust, &peer);
        let path = root.join("connect-allow.txt");

        // The broken pipe blocks the allowlist when it runs, so the rollback write fails.
        let broken = root.join("broken");
        write_program(
            &broken,
            &format!(
                "#!/bin/sh\nrm -f {0}\nmkdir -p {0}\nexit 1\n",
                path.display()
            ),
        );
        let mut bad = cfg.clone();
        bad.connect.allow = vec![key('a'), key('d')];
        bad.connect.pipe_path = broken.to_string_lossy().into_owned();
        let error = sharing.reconfigure(&bad, forward()).await.unwrap_err();
        assert!(error.contains("could not be restored"), "{error}");
        assert!(sharing.connect.running(), "the old pipe did not restart");
        assert_eq!(sharing.connect.forward_port(), forward().port());
        assert!(sharing.connect.runs_keys(&cfg.connect.allow));
        assert!(trust.revoked_peers().contains(&peer));
        unblock(&path, None);

        sharing.reconfigure(&cfg, forward()).await.unwrap();
        let allowed = allowlist(&root);
        assert!(allowed.contains(&key('a')), "{allowed}");
        assert!(!allowed.contains(&key('d')), "{allowed}");
        assert!(
            !allowed.contains(&peer),
            "a revoked key came back: {allowed}"
        );
        assert!(trust.revoked_peers().contains(&peer));
        sharing.connect.stop().await.unwrap();
        fs::remove_dir_all(root).unwrap();
    }

    /// R07. A reload with the running settings writes nothing and keeps the pipe.
    #[tokio::test]
    async fn a_healthy_reload_with_the_same_settings_writes_nothing() {
        let (root, cfg, trust) = bed("r07", &[key('a')]);
        let mut sharing = Sharing::new(Connect::new(&cfg, true, trust));
        sharing.connect.reconcile_configured().unwrap();
        sharing.connect.start().await.unwrap();
        let pid = sharing.connect.pipe_pid();
        // Any write would now fail, so a passing reload proves that none happened.
        block(&root.join("connect-allow.txt"));
        block(&root.join("trust.json"));
        sharing.reconfigure(&cfg, forward()).await.unwrap();
        assert_eq!(sharing.connect.pipe_pid(), pid, "the pipe restarted");
        sharing.connect.stop().await.unwrap();
        fs::remove_dir_all(root).unwrap();
    }

    /// R04 and R08 through the reload loop. A failed save leaves the old runtime. Saving
    /// the old settings again is then not a no-op: it writes the allowlist, and the
    /// device the failed settings dropped stays revoked.
    #[tokio::test]
    async fn restoring_the_old_settings_after_a_failed_save_repairs_the_allowlist() {
        let root = std::env::temp_dir().join(format!("rct-r04-{:016x}", rand::random::<u64>()));
        fs::create_dir(&root).unwrap();
        let file = root.join("settings.toml");
        let socket = TcpListener::bind(("127.0.0.1", 0)).await.unwrap();
        let port = socket.local_addr().unwrap().port();
        let args = Args::parse_from(["server", "--config", file.to_str().unwrap()]);
        let peer = key('e');
        let settings = |allow: &[String]| {
            let keys: Vec<String> = allow.iter().map(|k| format!("\"{k}\"")).collect();
            format!(
                "version=1\n[agents]\nstate_dir = \"{}\"\n[server]\nport={port}\n[connect]\nallow = [{}]\n",
                root.display(),
                keys.join(", ")
            )
        };
        let original = settings(&[peer.clone(), key('a')]);
        fs::write(&file, &original).unwrap();
        let cfg = load(&args).unwrap();
        let trust = Arc::new(crate::auth::Trust::open(&cfg.agents.state_dir).unwrap());
        let connect = Connect::new(&cfg, false, trust.clone());
        connect.reconcile_configured().unwrap();
        enroll(&trust, &peer);
        let app = Arc::new(App {
            runtime: watch::channel(Arc::new(Runtime {
                config: cfg.clone(),
                discovery: crate::Discovery::new(cfg.clone()),
            }))
            .0,
            config_error: watch::channel(String::new()).0,
            transcripts: Default::default(),
            sharing: Mutex::new(Sharing::new(connect)),
            stop: watch::channel(false).1,
            trust: trust.clone(),
            bound_port: std::sync::atomic::AtomicU16::new(0),
            streams: Arc::new(tokio::sync::Semaphore::new(4)),
            ticks: watch::channel(0u64).1,
            usage: Default::default(),
            shaman: Default::default(),
            tasks: Default::default(),
        });
        let mut listeners = Listeners::start(socket, app.clone()).unwrap();
        let path = root.join("connect-allow.txt");

        fs::write(&file, settings(&[key('a'), key('c')])).unwrap();
        let kept = block(&path);
        assert!(listeners.apply(&args, &app).await.is_err());
        assert_eq!(app.runtime.borrow().config, cfg);
        assert!(trust.revoked_peers().contains(&peer));
        unblock(&path, kept);

        fs::write(&file, &original).unwrap();
        listeners.apply(&args, &app).await.unwrap();
        assert_eq!(app.runtime.borrow().config, cfg);
        let allowed = allowlist(&root);
        assert!(allowed.contains(&key('a')), "{allowed}");
        assert!(!allowed.contains(&key('c')), "{allowed}");
        assert!(
            !allowed.contains(&peer),
            "a revoked key came back: {allowed}"
        );
        assert!(trust.revoked_peers().contains(&peer));
        assert!(
            app.sharing
                .lock()
                .await
                .connect
                .runs_keys(&cfg.connect.allow)
        );
        drop(listeners);
        fs::remove_dir_all(root).unwrap();
    }

    /// A pipe that dies comes back with the same settings. It stays off once the owner
    /// turns remote access off, and the server never runs two pipes.
    #[tokio::test]
    async fn a_pipe_that_dies_comes_back_until_the_owner_stops_it() {
        let root = std::env::temp_dir().join(format!("rct-again-{:016x}", rand::random::<u64>()));
        fs::create_dir(&root).unwrap();
        let identity = root.join("identity");
        fs::write(&identity, "a".repeat(64)).unwrap();
        fs::set_permissions(&identity, fs::Permissions::from_mode(0o600)).unwrap();
        let (program, pids) = (root.join("pipe"), root.join("pids"));
        write_program(
            &program,
            &format!(
                "#!/bin/sh\nif [ \"$1\" = device-allowlist-version ]; then echo 3; exit 0; fi\necho $$ >> {}\necho endpointfixture\nexec sleep 40\n",
                pids.display()
            ),
        );
        let started = || -> Vec<i32> {
            let text = fs::read_to_string(&pids).unwrap_or_default();
            text.lines().map(|pid| pid.parse().unwrap()).collect()
        };
        // SAFETY: signal 0 only asks whether the process exists.
        let alive = |pid: &i32| unsafe { libc::kill(*pid, 0) } == 0;
        let running = || started().into_iter().filter(alive).count();
        let kill_last = || {
            // SAFETY: the fake pipe is a child of this test.
            unsafe { libc::kill(*started().last().unwrap(), libc::SIGKILL) };
        };
        let file = root.join("settings.toml");
        let socket = TcpListener::bind(("127.0.0.1", 0)).await.unwrap();
        let port = socket.local_addr().unwrap().port();
        fs::write(
            &file,
            format!(
                "version=1\n[agents]\nstate_dir = \"{}\"\nclaude_config_dirs = []\ncodex_home = \"{}\"\n[server]\nport={port}\n[connect]\npipe_path = \"{}\"\npipe_identity = \"{}\"\n",
                root.display(),
                root.join("codex").display(),
                program.display(),
                identity.display()
            ),
        )
        .unwrap();
        let args = Args::parse_from(["server", "--config", file.to_str().unwrap()]);
        let cfg = load(&args).unwrap();
        let trust = Arc::new(crate::auth::Trust::open(&cfg.agents.state_dir).unwrap());
        let mut connect = Connect::new(&cfg, true, trust.clone());
        connect.start().await.unwrap();
        let (stop, stopping) = watch::channel(false);
        let app = Arc::new(App {
            runtime: watch::channel(Arc::new(Runtime {
                config: cfg.clone(),
                discovery: crate::Discovery::new(cfg.clone()),
            }))
            .0,
            config_error: watch::channel(String::new()).0,
            transcripts: Default::default(),
            sharing: Mutex::new(Sharing::new(connect)),
            stop: stopping,
            trust,
            bound_port: std::sync::atomic::AtomicU16::new(0),
            streams: Arc::new(tokio::sync::Semaphore::new(4)),
            ticks: watch::channel(0u64).1,
            usage: Default::default(),
            shaman: Default::default(),
            tasks: Default::default(),
        });
        let (_changes, changed) = mpsc::channel(1);
        let (quit, quitting) = oneshot::channel::<()>();
        let server = tokio::spawn(run(socket, app.clone(), args, changed, stop, async {
            let _ = quitting.await;
        }));
        let starts = async |count: usize| {
            tokio::time::timeout(Duration::from_secs(20), async {
                while started().len() < count {
                    tokio::time::sleep(Duration::from_millis(50)).await;
                }
            })
            .await
            .is_ok()
        };

        kill_last();
        assert!(starts(2).await, "the pipe did not come back");
        // The lock is free only after the whole start.
        assert!(app.sharing.lock().await.connect.running());
        assert_eq!(running(), 1, "two pipes run");

        kill_last();
        app.sharing.lock().await.connect.stop().await.unwrap();
        tokio::time::sleep(Duration::from_secs(5)).await;
        assert_eq!(started().len(), 2, "a stopped pipe came back");

        app.sharing.lock().await.connect.start().await.unwrap();
        kill_last();
        quit.send(()).unwrap();
        server.await.unwrap().unwrap();
        tokio::time::sleep(Duration::from_secs(5)).await;
        assert_eq!(started().len(), 3, "a pipe started after the server ended");
        assert_eq!(running(), 0);
        fs::remove_dir_all(root).unwrap();
    }
}
