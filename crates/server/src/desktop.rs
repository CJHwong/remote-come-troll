//! The native controller owns an optional listener. Stopping it leaves
//! discovery, the store and the worker runtime alive for the menu.
use super::{Args, Discovery, Session, auth, connect::Connect, reload, web};
use crate::usage::{Machine, Reader, Usage};
use rc_troll_config::{Config, ConfigWatcher};
use std::{
    io,
    path::PathBuf,
    sync::{Arc, atomic::AtomicU16},
};
use tokio::{
    runtime,
    sync::{Mutex, Semaphore, mpsc, oneshot, watch},
    task::JoinHandle,
};

#[derive(Clone)]
pub struct Desktop {
    state: watch::Sender<Arc<web::Runtime>>,
    executor: Arc<runtime::Runtime>,
    trust: Arc<auth::Trust>,
    /// One plan usage reader for the app's life. Each listener shows it.
    usage: Arc<Usage>,
    streams: Arc<Semaphore>,
    /// Dropping the last clone ends the reader.
    usage_stop: Arc<watch::Sender<bool>>,
}

#[derive(Clone, Copy)]
pub enum PhoneAction {
    Status,
    Start,
    Stop,
    Rotate,
    /// Issue a new single-use pairing code. The same as `POST /api/connect/pair`.
    Pair,
}
pub struct Listener {
    app: Arc<web::App>,
    _watcher: ConfigWatcher,
    shutdown: oneshot::Sender<()>,
    task: JoinHandle<Result<(), String>>,
}

impl Listener {
    pub fn finished(&self) -> bool {
        self.task.is_finished()
    }
}

impl Desktop {
    pub fn new(config: Config, writable: bool) -> Result<Self, String> {
        let executor = runtime::Builder::new_multi_thread()
            .worker_threads(2)
            .thread_name("rc-troll-runtime")
            .enable_all()
            .build()
            .map_err(|e| e.to_string())?;
        let trust = Arc::new(auth::Trust::open(&config.agents.state_dir)?);
        let discovery = Discovery::open(config.clone(), writable);
        Ok(Self {
            state: watch::channel(Arc::new(web::Runtime { config, discovery })).0,
            executor: Arc::new(executor),
            trust,
            usage: Default::default(),
            streams: Arc::new(Semaphore::new(web::STREAMS)),
            usage_stop: Arc::new(watch::channel(false).0),
        })
    }

    /// Start reading plan usage. `publish` gets every machine after each
    /// finished read. Call this once.
    pub fn read_usage(&self, publish: impl Fn(Vec<Machine>) + Send + 'static) {
        self.executor.spawn(crate::usage::run(Reader {
            runtime: self.state.subscribe(),
            usage: self.usage.clone(),
            streams: self.streams.clone(),
            stop: self.usage_stop.subscribe(),
        }));
        let usage = self.usage.clone();
        let mut changes = usage.changes();
        self.executor.spawn(async move {
            while changes.changed().await.is_ok() {
                publish(usage.snapshot());
            }
        });
    }

    /// A single-use fragment the panel page exchanges for an owner session.
    pub fn bootstrap_fragment(&self) -> String {
        self.trust.mint_bootstrap()
    }

    pub fn reconfigure(&self, config: Config) {
        // An active HTTP listener publishes settings only after successful rebind.
        let old = self.state.borrow().clone();
        if old.config != config {
            let discovery = old.discovery.reconfigured(&config);
            self.state
                .send_replace(Arc::new(web::Runtime { config, discovery }));
        }
    }

    /// Wake the native worker when a background scan finishes, even if
    /// no further hook arrives and the panel is closed.
    pub fn on_discovery(&self, notify: impl Fn() + Send + 'static) {
        let mut changes = self.state.borrow().discovery.changes();
        self.executor.spawn(async move {
            while changes.changed().await.is_ok() {
                notify();
            }
        });
    }

    pub fn rows(&self, force: bool) -> Vec<Session> {
        let current = self.state.borrow().clone();
        self.executor.block_on(current.discovery.view(force))
    }
    pub fn mark(&self, action: rc_troll_session::Action) -> io::Result<()> {
        self.state.borrow().discovery.mark(action)
    }

    pub fn start(&self, path: Option<PathBuf>, port: Option<u16>) -> Result<Listener, String> {
        let args = Args {
            config: path,
            port,
            no_connect: false,
            profile_dir: vec![],
            open: false,
            qr: false,
            discover: false,
        };
        let (notify, changes) = mpsc::channel(1);
        let watcher = ConfigWatcher::new(args.config.as_deref(), move || {
            let _ = notify.try_send(());
        })?;
        let config = reload::load(&args)?;
        let socket = self.executor.block_on(reload::bind(&config))?;
        let address = socket.local_addr().map_err(|e| e.to_string())?;
        self.reconfigure(config.clone());
        let mut connect = Connect::new(&config, true, self.trust.clone());
        connect.forward_to(&address.ip().to_string());
        connect.reconcile_configured()?;
        if config.connect.enabled
            && let Err(e) = self.executor.block_on(connect.start())
        {
            tracing::warn!(error=%e.message,"remote access did not start");
        }
        let (stop, stopping) = watch::channel(false);
        let (tick, ticks) = watch::channel(0u64);
        self.executor.spawn(async move {
            let mut interval = tokio::time::interval(std::time::Duration::from_millis(500));
            loop {
                interval.tick().await;
                if tick.is_closed() {
                    break;
                }
                tick.send_modify(|value| *value = value.wrapping_add(1));
            }
        });
        let bound_port = AtomicU16::new(0);
        auth::set_bound_port(&bound_port, address);
        let app = Arc::new(web::App {
            runtime: self.state.clone(),
            config_error: watch::channel(String::new()).0,
            transcripts: Default::default(),
            sharing: Mutex::new(web::Sharing::new(connect)),
            stop: stopping,
            trust: self.trust.clone(),
            bound_port,
            streams: self.streams.clone(),
            ticks,
            usage: self.usage.clone(),
            shaman: Default::default(),
            tasks: Default::default(),
        });
        let (shutdown, rx) = oneshot::channel();
        let owner = app.clone();
        let task = self
            .executor
            .spawn(reload::run(socket, app, args, changes, stop, async move {
                let _ = rx.await;
            }));
        Ok(Listener {
            app: owner,
            _watcher: watcher,
            shutdown,
            task,
        })
    }

    /// The settings the server runs now and its last reload error. Settings shows them
    /// next to the saved file, so a reload the server refused is visible, not silent.
    /// Without a listener the error is empty: nothing tried to apply the file.
    pub fn running_config(&self, listener: Option<&Listener>) -> (Config, String) {
        let config = self.state.borrow().config.clone();
        let error = listener
            .map(|listener| listener.app.config_error.borrow().clone())
            .unwrap_or_default();
        (config, error)
    }

    /// Only the owner can reach the sharing controller. Never send a ticket over
    /// loopback to another process or persist one in the preferences.
    pub fn phone(
        &self,
        listener: &Listener,
        action: PhoneAction,
    ) -> Result<serde_json::Value, String> {
        self.executor.block_on(async {
            let mut sharing = listener.app.sharing.lock().await;
            let pipe = &mut sharing.connect;
            match action {
                PhoneAction::Status => Ok(pipe.status().await),
                PhoneAction::Start => pipe.start().await,
                PhoneAction::Stop => pipe.stop().await,
                PhoneAction::Rotate => pipe.rotate().await,
                PhoneAction::Pair => pipe.pair().await,
            }
            .map_err(|e| e.message)
        })
    }

    /// Revoke one device, or every device when `peer` is `None`. The same as `POST /api/connect/revoke`.
    pub fn revoke_devices(
        &self,
        listener: &Listener,
        peer: Option<&str>,
    ) -> Result<serde_json::Value, String> {
        self.executor.block_on(async {
            let mut sharing = listener.app.sharing.lock().await;
            sharing.connect.revoke(peer).await.map_err(|e| e.message)
        })
    }

    pub fn stop(&self, listener: Listener) -> Result<(), String> {
        let _ = listener.shutdown.send(());
        self.executor
            .block_on(listener.task)
            .map_err(|e| e.to_string())?
    }
}
