//! The native controller owns an optional listener. Stopping it leaves
//! discovery, the store and the worker runtime alive for the menu.
use super::{Args, Discovery, Session, connect::Connect, reload, web};
use rc_troll_config::{Config, ConfigWatcher};
use std::{io, path::PathBuf, sync::Arc};
use tokio::{
    runtime,
    sync::{Mutex, mpsc, oneshot, watch},
    task::JoinHandle,
};

#[derive(Clone)]
pub struct Desktop {
    state: watch::Sender<Arc<web::Runtime>>,
    executor: Arc<runtime::Runtime>,
}

#[derive(Clone, Copy)]
pub enum PhoneAction {
    Status,
    Start,
    Stop,
    Rotate,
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
        let discovery = Discovery::open(config.clone(), writable);
        Ok(Self {
            state: watch::channel(Arc::new(web::Runtime { config, discovery })).0,
            executor: Arc::new(executor),
        })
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
        self.reconfigure(config.clone());
        let mut connect = Connect::new(&config, true);
        if config.connect.enabled
            && let Err(e) = self.executor.block_on(connect.start())
        {
            tracing::warn!(error=%e.message,"remote access did not start");
        }
        let (stop, stopping) = watch::channel(false);
        let app = Arc::new(web::App {
            runtime: self.state.clone(),
            config_error: watch::channel(String::new()).0,
            transcripts: Default::default(),
            sharing: Mutex::new(web::Sharing::new(connect)),
            stop: stopping,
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
            }
            .map_err(|e| e.message)
        })
    }
    pub fn stop(&self, listener: Listener) -> Result<(), String> {
        let _ = listener.shutdown.send(());
        self.executor
            .block_on(listener.task)
            .map_err(|e| e.to_string())?
    }
}
