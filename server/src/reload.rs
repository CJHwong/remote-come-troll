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
    Config::load_with(
        args.config.as_deref(),
        args.port,
        args.connect_key.as_deref(),
        &args.profile_dir,
    )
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
        let mut listeners = Self {
            bound: socket.local_addr().map_err(|e| e.to_string())?,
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
) -> Result<(), String> {
    let mut listeners = Listeners::start(socket, app.clone())?;
    let mut term = tokio::signal::unix::signal(tokio::signal::unix::SignalKind::terminate())
        .map_err(|e| e.to_string())?;
    let interrupt = tokio::signal::ctrl_c();
    tokio::pin!(interrupt);
    let mut result = Ok(());
    loop {
        tokio::select! {
            _=&mut interrupt =>break,
            _=term.recv()=>break,
            changed=changes.recv()=>{
                if changed.is_none(){result=Err("Configuration watcher stopped.".into());break;}
                let error=listeners.apply(&args,&app).await.err().unwrap_or_default();
                if !error.is_empty() && *app.config_error.borrow()!=error{eprintln!("Configuration reload failed: {error}");}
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
        fs::write(&file, format!("version=1\n[server]\nport={old_port}\n")).unwrap();
        let cfg = load(&args).unwrap();
        let app = Arc::new(App {
            runtime: watch::channel(Arc::new(Runtime {
                config: cfg.clone(),
                discovery: crate::Discovery::new(cfg.clone()),
            }))
            .0,
            config_error: watch::channel(String::new()).0,
            transcripts: Default::default(),
            sharing: Mutex::new(Sharing::new(Connect::new(&cfg, false))),
            stop: watch::channel(false).1,
        });
        let mut listeners = Listeners::start(first, app.clone()).unwrap();
        fs::write(
            &file,
            format!("version=1\n[server]\nport={next_port}\n[safety]\nmax_message_bytes=59\n"),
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
    #[tokio::test]
    async fn transport_changes_preserve_manual_mode_and_recover_when_replacement_exits() {
        let root = std::env::temp_dir().join(format!("rct-sharing-{:016x}", rand::random::<u64>()));
        fs::create_dir(&root).unwrap();
        let identity = root.join("private");
        script(&identity, "test-only");
        fs::set_permissions(&identity, fs::Permissions::from_mode(0o600)).unwrap();
        let good = root.join("tailcat");
        let broken = root.join("broken");
        script(
            &good,
            "#!/bin/sh\necho '{\"listenAddr\":\"fixture\"}'\nexec sleep 40\n",
        );
        script(&broken, "#!/bin/sh\nexit 1\n");
        let mut cfg = Config::default();
        cfg.connect.tailcat_path = good.to_string_lossy().into_owned();
        cfg.connect.key_path = identity;
        cfg.connect.allow = vec![format!("nodekey:{}", "a".repeat(64))];
        let mut sharing = Sharing::new(Connect::new(&cfg, true));
        sharing.connect.start().await.unwrap();
        let mut routine = cfg.clone();
        routine.safety.max_message_bytes += 1;
        sharing.reconfigure(&cfg, &routine, true).await.unwrap();
        assert!(sharing.connect.running());
        let mut invalid = cfg.clone();
        invalid.connect.tailcat_path = broken.to_string_lossy().into_owned();
        assert!(sharing.reconfigure(&routine, &invalid, true).await.is_err());
        assert_eq!(sharing.connect.status().await["address"], "fixture");
        sharing.connect.stop().await.unwrap();
        let mut disabled = routine.clone();
        disabled.connect.fixed_region = !disabled.connect.fixed_region;
        sharing
            .reconfigure(&routine, &disabled, true)
            .await
            .unwrap();
        assert!(!sharing.connect.running());
        fs::remove_dir_all(root).unwrap();
    }
}
