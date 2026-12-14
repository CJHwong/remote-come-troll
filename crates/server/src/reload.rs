//! Each listener has its own shutdown signal. Retiring a listener stops new connections and lets existing streams finish.
use super::{
    config::{Args, Config},
    web::{self, App, Runtime},
};
use std::{net::SocketAddr, sync::Arc, time::Duration};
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
        let previous = app.runtime.borrow().clone();
        if next == previous.config {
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
        let discovery = previous.discovery.reconfigured(&next);
        app.sharing
            .lock()
            .await
            .reconfigure(&previous.config, &next, !args.no_connect)
            .await?;
        app.runtime.send_replace(Arc::new(Runtime {
            config: next,
            discovery,
        }));
        if let Some((socket, addr)) = new_socket {
            self.bound = addr;
            super::auth::set_bound_port(&app.bound_port, addr);
            // The pipe forwards to one concrete loopback address. A host
            // change (for example 127.0.0.1 to ::1) must move the target too,
            // or every remote request stops at the old address.
            let mut sharing = app.sharing.lock().await;
            sharing.connect.forward_to(&addr.ip().to_string());
            if sharing.connect.running() {
                sharing.connect.stop().await.map_err(|e| e.message)?;
                sharing.connect.start().await.map_err(|e| e.message)?;
            }
            drop(sharing);
            self.replace(socket, app.clone());
        }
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
    if tokio::time::timeout(Duration::from_secs(5), async {
        while listeners.serving.join_next().await.is_some() {}
    })
    .await
    .is_err()
    {
        listeners.serving.abort_all();
    }
    app.sharing
        .lock()
        .await
        .connect
        .stop()
        .await
        .map_err(|e| e.message)?;
    result
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::connect::Connect;
    use crate::web::Sharing;
    use clap::Parser;
    use std::{fs, os::unix::fs::PermissionsExt, path::Path};
    use tokio::sync::Mutex;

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
    fn script(path: &Path, source: &str) {
        fs::write(path, source).unwrap();
        fs::set_permissions(path, fs::Permissions::from_mode(0o700)).unwrap();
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
        script(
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
        sharing.reconfigure(&cfg, &on, true).await.unwrap();
        assert!(
            !sharing.connect.running(),
            "turning the preference on started a share"
        );

        sharing.connect.start().await.unwrap();
        let mut off = on.clone();
        off.connect.enabled = false;
        sharing.reconfigure(&on, &off, true).await.unwrap();
        assert!(
            sharing.connect.running(),
            "turning the preference off stopped a share"
        );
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
        script(
            &good,
            "#!/bin/sh\nif [ \"$1\" = device-allowlist-version ]; then echo 3; exit 0; fi\necho endpointfixture\nexec sleep 40\n",
        );
        script(&broken, "#!/bin/sh\nexit 1\n");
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
        sharing.reconfigure(&cfg, &blank, true).await.unwrap();
        assert!(!trust.revoked_peers().contains(&peer));
        assert!(sharing.connect.runs_keys(std::slice::from_ref(&peer)));

        // The owner then writes an explicit empty list. Its settings equal the blank file's.
        let mut empty = blank.clone();
        empty.blank_source = false;
        assert!(sharing.reconfigure(&blank, &empty, true).await.is_err());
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
        script(
            &good,
            "#!/bin/sh\nif [ \"$1\" = device-allowlist-version ]; then echo 3; exit 0; fi\necho endpointfixture\nexec sleep 40\n",
        );
        script(&broken, "#!/bin/sh\nexit 1\n");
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
        assert!(sharing.reconfigure(&cfg, &dropped, true).await.is_err());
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
        script(
            &good,
            "#!/bin/sh\nif [ \"$1\" = device-allowlist-version ]; then echo 3; exit 0; fi\necho endpointfixture\nexec sleep 40\n",
        );
        script(&broken, "#!/bin/sh\nexit 1\n");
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
        sharing.reconfigure(&cfg, &routine, true).await.unwrap();
        assert!(sharing.connect.running());
        let mut invalid = cfg.clone();
        invalid.connect.pipe_path = broken.to_string_lossy().into_owned();
        assert!(sharing.reconfigure(&routine, &invalid, true).await.is_err());
        assert_eq!(sharing.connect.status().await["address"], "endpointfixture");
        sharing.connect.stop().await.unwrap();
        let mut disabled = routine.clone();
        disabled.connect.allow = vec!["b".repeat(64)];
        sharing
            .reconfigure(&routine, &disabled, false)
            .await
            .unwrap();
        assert!(!sharing.connect.running());
        fs::remove_dir_all(root).unwrap();
    }
}
