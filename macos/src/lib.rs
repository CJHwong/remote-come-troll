//! Native macOS menu bar client for the agent-stat event store.
mod check;
mod identities;
mod login;
mod model;
mod navigation;
mod remote;
mod server;
mod status_icon;
mod view;
mod worker;

use block2::RcBlock;
use model::{Row, Snapshot};
use navigation::{Choice, Outcome};
use objc2::{
    DefinedClass, MainThreadMarker, MainThreadOnly, define_class, msg_send, rc::Retained,
    runtime::AnyObject, sel,
};
use objc2_app_kit::*;
use objc2_foundation::{NSObject, NSObjectProtocol, NSPoint, NSRect, NSSize, NSString};
use std::{
    cell::{Cell, OnceCell, RefCell},
    sync::mpsc,
};

#[derive(Clone)]
pub struct MenuOptions {
    pub host: String,
    pub port: u16,
    pub port_override: Option<u16>,
    pub config: Option<std::path::PathBuf>,
    pub check: bool,
}

type Routes = std::collections::BTreeMap<String, rc_troll_config::Route>;
struct Settings {
    peers: identities::Identities,
    events: std::path::PathBuf,
    codex_home: std::path::PathBuf,
    logs: std::path::PathBuf,
}
use std::sync::{Arc, RwLock};
static SETTINGS: RwLock<Option<Arc<Settings>>> = RwLock::new(None);
fn settings() -> Option<Arc<Settings>> {
    SETTINGS.read().expect("settings lock").clone()
}
pub fn configure(config: &rc_troll_config::Config) {
    let current = Arc::new(Settings {
        peers: identities::Identities::new(config),
        events: config.agents.agentstat_dir.clone(),
        codex_home: config.agents.codex_home.clone(),
        logs: config.agents.agentstat_dir.join("logs"),
    });
    *SETTINGS.write().expect("settings lock") = Some(current);
}

pub fn snapshot() {
    if let Some(s) = settings() {
        s.peers.resolve_snapshot();
    }
    worker::print_snapshot();
}
pub fn login_item(action: Option<&str>) -> Result<(), String> {
    login::cli(action)
}

thread_local! { static UI: OnceCell<Retained<Controller>> = const { OnceCell::new() }; }

fn on_main(action: impl FnOnce(&Controller) + Send + 'static) {
    dispatch2::DispatchQueue::main().exec_async(|| {
        UI.with(|ui| {
            if let Some(controller) = ui.get() {
                action(controller);
            }
        })
    });
}

const WIDTH: f64 = 380.;
fn panel_x(item: NSRect, visible: NSRect) -> f64 {
    let right = visible.origin.x + visible.size.width - 8.;
    let left = visible.origin.x + 8.;
    let x = if item.origin.x + WIDTH <= right {
        item.origin.x
    } else {
        item.origin.x + item.size.width - WIDTH
    };
    x.clamp(left, (right - WIDTH).max(left))
}

type PickerChoices = (String, Vec<(String, Choice)>);
struct State {
    item: Retained<NSStatusItem>,
    server: RefCell<Option<server::Control>>,
    config: Option<std::path::PathBuf>,
    icon: status_icon::Icon,
    _screen: status_icon::ScreenNotifications,
    panel: Retained<NSPanel>,
    snapshot: RefCell<Option<Snapshot>>,
    anchor: Cell<Option<(NSRect, NSRect)>>,
    status: RefCell<Option<String>>,
    config_error: RefCell<Option<String>>,
    picker: RefCell<Option<PickerChoices>>,
    monitor: RefCell<Option<Retained<AnyObject>>>,
    worker: mpsc::Sender<worker::Request>,
    jumps: mpsc::Sender<(u64, Navigation)>,
    generation: Cell<u64>,
}
enum Navigation {
    Jump(Box<Row>),
    Pick(Choice),
}

define_class!(
    #[unsafe(super = NSObject)]
    #[thread_kind = MainThreadOnly]
    #[ivars = OnceCell<State>]
    struct Controller;
    unsafe impl NSObjectProtocol for Controller {}
    unsafe impl NSApplicationDelegate for Controller {
        #[unsafe(method(applicationWillTerminate:))]
        fn will_terminate(&self, _: &objc2_foundation::NSNotification) {
            if let Some(control) = self.state().server.take() { control.shutdown(); }
            worker::shutdown(&self.state().worker);
        }
    }
    impl Controller {
        #[unsafe(method(toggle:))]
        fn toggle(&self, _: &NSObject) {
            let state = self.state();
            if NSApplication::sharedApplication(self.mtm()).currentEvent().is_some_and(|e| e.r#type() == NSEventType::RightMouseUp) {
                self.menu();
            } else if state.anchor.get().is_some() { self.close(); } else { self.open(); }
        }
        #[unsafe(method(jump:))]
        fn jump(&self, sender: &NSButton) {
            if let Some(row) = self.row(sender) {
                let title = if row.target.title.is_empty() { &row.folder } else { &row.target.title };
                self.state().status.replace(Some(format!("Jump to {title}")));
                self.navigate(Navigation::Jump(Box::new(row)));
            }
        }
        #[unsafe(method(dismiss:))]
        fn dismiss(&self, sender: &NSButton) {
            if let Some(row) = self.row(sender) {
                self.state().status.replace(None);
                self.request(worker::Request::Dismiss(Box::new(row)));
            }
        }
        #[unsafe(method(pick:))]
        fn pick(&self, sender: &NSButton) {
            let choice = self.state().picker.borrow().as_ref().and_then(|(_, options)| options.get(sender.tag() as usize)).map(|(_, c)| c.clone());
            if let Some(choice) = choice { self.navigate(Navigation::Pick(choice)); }
        }
        #[unsafe(method(cancel:))]
        fn cancel(&self, _: &NSObject) {
            self.state().picker.replace(None);
            self.draw();
        }
        #[unsafe(method(toggleLoginItem:))]
        fn toggle_login_item(&self, _: &NSObject) {
            if let Err(error) = login::toggle() {
                self.open();
                self.error(format!("Could not change start at login: {error}"));
            }
        }
        #[unsafe(method(openConfig:))]
        fn open_config(&self, _: &NSObject) {
            if let Err(error) = open_config_file(self.state().config.as_deref()) {
                self.open();
                self.error(format!("Could not open config file: {error}"));
            }
        }
        #[unsafe(method(openLogs:))]
        fn open_logs(&self, _: &NSObject) {
            if let Some(settings) = settings()
                && let Err(error) = std::process::Command::new("/usr/bin/open")
                    .arg(&settings.logs)
                    .spawn()
            {
                self.open();
                self.error(format!("Could not open logs folder: {error}"));
            }
        }
        #[unsafe(method(startServer:))]
        fn start_server(&self, _: &NSObject) {self.server_action(server::Action::Start);}
        #[unsafe(method(stopServer:))]
        fn stop_server(&self, _: &NSObject) {self.server_action(server::Action::Stop);}
        #[unsafe(method(openConsole:))]
        fn open_console(&self, _: &NSObject) {self.server_action(server::Action::Open);}
        #[unsafe(method(quit:))]
        fn quit(&self, _: &NSObject) { NSApplication::sharedApplication(self.mtm()).terminate(None); }
    }
);
impl Controller {
    fn state(&self) -> &State {
        self.ivars().get().expect("initialized status item")
    }
    fn request(&self, request: worker::Request) {
        if self.state().worker.send(request).is_err() {
            self.error("Session reader stopped".into());
        }
    }
    fn row(&self, sender: &NSButton) -> Option<Row> {
        self.state()
            .snapshot
            .borrow()
            .as_ref()?
            .groups
            .iter()
            .flat_map(|g| &g.rows)
            .nth(sender.tag() as usize)
            .cloned()
    }
    fn server_action(&self, action: server::Action) {
        if let Some(control) = self.state().server.borrow().as_ref()
            && let Err(e) = control.send(action)
        {
            self.error(e);
        }
    }
    fn menu(&self) {
        self.close();
        self.server_action(server::Action::Status);
    }
    fn build_menu(&self, server: server::Status) -> Retained<NSMenu> {
        let menu = NSMenu::new(self.mtm());
        unsafe {
            use server::Status;
            let (label, action) = match server {
                Status::Off => ("Start server", Some(sel!(startServer:))),
                Status::Owned | Status::External => ("Open web console", Some(sel!(openConsole:))),
                Status::Occupied => ("Server port in use", None),
            };
            let entry = menu.addItemWithTitle_action_keyEquivalent(
                &NSString::from_str(label),
                action,
                &NSString::from_str(""),
            );
            entry.setTarget(Some(self));
            if server == Status::Owned {
                let stop = menu.addItemWithTitle_action_keyEquivalent(
                    &NSString::from_str("Stop server"),
                    Some(sel!(stopServer:)),
                    &NSString::from_str(""),
                );
                stop.setTarget(Some(self));
            }
            menu.addItem(&NSMenuItem::separatorItem(self.mtm()));
            let edit = menu.addItemWithTitle_action_keyEquivalent(
                &NSString::from_str("Open config file"),
                Some(sel!(openConfig:)),
                &NSString::from_str(""),
            );
            edit.setTarget(Some(self));
            let logs = menu.addItemWithTitle_action_keyEquivalent(
                &NSString::from_str("Open logs folder"),
                Some(sel!(openLogs:)),
                &NSString::from_str(""),
            );
            logs.setTarget(Some(self));
            let status = login::state();
            let login = menu.addItemWithTitle_action_keyEquivalent(
                &NSString::from_str(login::menu_title(status)),
                Some(sel!(toggleLoginItem:)),
                &NSString::from_str(""),
            );
            login.setTarget(Some(self));
            login.setState(if login::enabled(status) {
                NSControlStateValueOn
            } else {
                NSControlStateValueOff
            });
            menu.addItem(&NSMenuItem::separatorItem(self.mtm()));
            let item = menu.addItemWithTitle_action_keyEquivalent(
                &NSString::from_str("Quit Remote Come Troll"),
                Some(sel!(quit:)),
                &NSString::from_str("q"),
            );
            item.setTarget(Some(self));
        }
        menu
    }
    fn show_menu(&self, server: server::Status) {
        let state = self.state();
        let menu = self.build_menu(server);
        state.item.setMenu(Some(&menu));
        if let Some(button) = state.item.button(self.mtm()) {
            unsafe {
                button.performClick(None);
            }
        }
        state.item.setMenu(None);
    }
    fn open(&self) {
        let state = self.state();
        let Some(window) = state.item.button(self.mtm()).and_then(|b| b.window()) else {
            return;
        };
        let Some(screen) = window.screen().or_else(|| NSScreen::mainScreen(self.mtm())) else {
            return;
        };
        state
            .anchor
            .set(Some((window.frame(), screen.visibleFrame())));
        self.request(worker::Request::Open(true));
        self.draw();
        let monitor = NSEvent::addGlobalMonitorForEventsMatchingMask_handler(
            NSEventMask::LeftMouseDown | NSEventMask::RightMouseDown,
            &RcBlock::new(|_| on_main(|controller| controller.close())),
        );
        state.monitor.replace(monitor);
    }
    fn close(&self) {
        let s = self.state();
        if s.anchor.take().is_none() {
            return;
        }
        s.panel.orderOut(None);
        if let Some(monitor) = s.monitor.take() {
            unsafe {
                NSEvent::removeMonitor(&monitor);
            }
        }
        self.request(worker::Request::Open(false));
    }
    fn navigate(&self, action: Navigation) {
        let s = self.state();
        let n = s.generation.get().wrapping_add(1);
        s.generation.set(n);
        s.picker.replace(None);
        self.draw();
        if s.jumps.send((n, action)).is_err() {
            self.error("Navigation worker stopped".into());
        }
    }
    fn outcome(&self, generation: u64, outcome: Outcome) {
        let s = self.state();
        if generation != s.generation.get() {
            return;
        }
        match outcome {
            Outcome::Status(status) => {
                s.status.replace(status);
                s.picker.replace(None);
            }
            Outcome::Picker { label, choices } => {
                s.picker.replace(Some((label, choices)));
            }
        }
        self.draw();
    }
    fn config_error(&self, error: Option<String>) {
        let s = self.state();
        if *s.config_error.borrow() != error {
            if let Some(text) = &error {
                eprintln!("{text}");
            }
            s.config_error.replace(error);
            self.draw();
        }
    }
    fn error(&self, message: String) {
        eprintln!("{message}");
        self.state().status.replace(Some(message));
        self.draw();
    }
    fn update_icon(&self, row: usize, attention: usize) {
        let state = self.state();
        if let Some(button) = state.item.button(self.mtm()) {
            state.icon.update(&button, row, attention);
        }
    }
    fn update(&self, snapshot: Snapshot) {
        let s = self.state();
        let updated = s.panel.isVisible()
            && s.picker.borrow().is_none()
            && s.status.borrow().is_none()
            && s.config_error.borrow().is_none()
            && s.snapshot
                .borrow()
                .as_ref()
                .is_some_and(|old| view::update_text(&s.panel, old, &snapshot));
        s.snapshot.replace(Some(snapshot));
        if !updated {
            self.draw();
        }
    }
    fn draw(&self) {
        let s = self.state();
        let Some((anchor, visible)) = s.anchor.get() else {
            return;
        };
        let snapshot = s.snapshot.borrow();
        let Some(snapshot) = snapshot.as_ref() else {
            return;
        };
        let x = panel_x(anchor, visible);
        let picker = s
            .picker
            .borrow()
            .as_ref()
            .map(|(label, options)| view::Picker {
                label: label.clone(),
                options: options.iter().map(|(label, _)| label.clone()).collect(),
            });
        let height = view::render(
            self.mtm(),
            &s.panel,
            self,
            snapshot,
            picker.as_ref(),
            s.config_error
                .borrow()
                .as_deref()
                .or(s.status.borrow().as_deref()),
            (visible.size.height - 40.).max(240.),
            anchor.origin.x + anchor.size.width / 2. - x,
        );
        let frame = NSRect::new(
            NSPoint::new(x, anchor.origin.y - 1. - height),
            NSSize::new(WIDTH, height),
        );
        if s.panel.frame() != frame {
            s.panel.setFrame_display(frame, true);
        }
        if !s.panel.isVisible() {
            s.panel.orderFrontRegardless();
        }
    }
}

// Lock the event directory itself so a second Rust process cannot write its stream cache.
fn acquire_writer(root: &std::path::Path) -> std::io::Result<Option<std::fs::File>> {
    use std::{env, fs, io, path::PathBuf};
    let home = PathBuf::from(
        env::var_os("HOME").ok_or_else(|| io::Error::other("missing home directory"))?,
    );
    // Older Swift releases do not know about the directory lock.
    fs::create_dir_all(root)?;
    if fs::canonicalize(root)?
        == home
            .join(".local/state/agent-stat")
            .canonicalize()
            .unwrap_or_default()
    {
        let apps = NSRunningApplication::runningApplicationsWithBundleIdentifier(
            &NSString::from_str("io.github.cjhwong.agentstat"),
        );
        if apps
            .iter()
            .any(|app| app.processIdentifier() != std::process::id() as i32 && !app.isTerminated())
        {
            return Ok(None);
        }
    }
    let directory = fs::File::open(root)?;
    match directory.try_lock() {
        Ok(()) => Ok(Some(directory)),
        Err(std::fs::TryLockError::WouldBlock) => Ok(None),
        Err(std::fs::TryLockError::Error(err)) => Err(err),
    }
}

fn open_config_file(explicit: Option<&std::path::Path>) -> Result<(), String> {
    let path = match explicit {
        Some(path) => path.to_owned(),
        None => rc_troll_config::editable_default_path()?,
    };
    let path = std::fs::canonicalize(&path).map_err(|e| format!("{}: {e}", path.display()))?;
    let output = std::process::Command::new("/usr/bin/open")
        .arg("-t")
        .arg(path)
        .output()
        .map_err(|e| e.to_string())?;
    if output.status.success() {
        Ok(())
    } else {
        Err(format!(
            "open -t exited with {}. {}",
            output.status,
            String::from_utf8_lossy(&output.stderr).trim()
        ))
    }
}

pub fn run(options: MenuOptions) -> Result<(), String> {
    let mtm = MainThreadMarker::new().ok_or("The menu bar requires the macOS main thread.")?;
    let app = NSApplication::sharedApplication(mtm);
    app.setActivationPolicy(NSApplicationActivationPolicy::Accessory);
    let start_settings = settings().ok_or("Missing menu configuration")?;
    let writer = acquire_writer(&start_settings.events)
        .map_err(|e| format!("Cannot open the session cache: {e}"))?;
    let options = if options.check {
        check::isolated_options()?
    } else {
        options
    };
    let check = options.check.then(|| options.clone());
    let config = options.config.clone();
    let server = server::Control::new(options.clone())?;
    let controller: Retained<Controller> = unsafe {
        msg_send![
            super(Controller::alloc(mtm).set_ivars(OnceCell::new())),
            init
        ]
    };
    let item = NSStatusBar::systemStatusBar().statusItemWithLength(NSVariableStatusItemLength);
    let button = item.button(mtm).expect("status button");
    let icon = status_icon::Icon::install(&button);
    button.sendActionOn(NSEventMask::LeftMouseUp | NSEventMask::RightMouseUp);
    unsafe {
        button.setTarget(Some(&controller));
        button.setAction(Some(sel!(toggle:)));
    }
    let panel = NSPanel::initWithContentRect_styleMask_backing_defer(
        NSPanel::alloc(mtm),
        NSRect::new(NSPoint::new(0., 0.), NSSize::new(WIDTH, 80.)),
        NSWindowStyleMask::NonactivatingPanel | NSWindowStyleMask::Borderless,
        NSBackingStoreType::Buffered,
        false,
    );
    panel.setLevel(NSStatusWindowLevel);
    panel.setFloatingPanel(true);
    panel.setBackgroundColor(Some(&NSColor::clearColor()));
    panel.setOpaque(false);
    panel.setHasShadow(true);
    panel.setBecomesKeyOnlyIfNeeded(true);
    panel.setHidesOnDeactivate(false);
    panel.setCollectionBehavior(
        NSWindowCollectionBehavior::CanJoinAllSpaces
            | NSWindowCollectionBehavior::FullScreenAuxiliary,
    );
    let worker = worker::start(writer, options)?;
    let screen = status_icon::ScreenNotifications::watch(mtm, worker.clone());
    let jumps = worker::navigation_queue(worker.clone());
    controller
        .ivars()
        .set(State {
            item,
            server: RefCell::new(Some(server)),
            config,
            icon,
            _screen: screen,
            panel,
            snapshot: RefCell::new(Some(Snapshot {
                empty_hint: Some("Loading sessions…".into()),
                ..Snapshot::default()
            })),
            anchor: Default::default(),
            status: Default::default(),
            config_error: Default::default(),
            picker: Default::default(),
            monitor: Default::default(),
            worker,
            jumps,
            generation: Default::default(),
        })
        .ok()
        .expect("new controller");
    UI.with(|ui| assert!(ui.set(controller).is_ok()));
    if let Some(options) = check {
        check::run(options);
    }
    UI.with(|ui| {
        app.setDelegate(Some(objc2::runtime::ProtocolObject::from_ref(
            &**ui.get().unwrap(),
        )))
    });
    app.run();
    Ok(())
}
