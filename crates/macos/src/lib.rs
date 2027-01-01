//! Native macOS menu bar client for the rc-troll event store.
#![warn(clippy::undocumented_unsafe_blocks)]
mod check;
mod clipboard;
mod console;
pub use clipboard::clipboard_png;
mod i18n;
mod identities;
mod login;
mod model;
mod navigation;
mod preferences;
mod remote;
mod server;
mod status_icon;
mod view;
mod widget;
mod worker;

use block2::RcBlock;
use i18n::{t, tf};
use model::{Row, Snapshot};
use navigation::{Choice, Outcome};
use objc2::{
    DefinedClass, MainThreadMarker, MainThreadOnly, Message, define_class, msg_send, rc::Retained,
    runtime::AnyObject, sel,
};
use objc2_app_kit::*;
use objc2_foundation::{NSObject, NSObjectProtocol, NSPoint, NSRect, NSSize, NSString};
use std::{
    cell::{Cell, OnceCell, RefCell},
    ptr::NonNull,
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
        events: config.agents.state_dir.clone(),
        logs: config.agents.state_dir.join("logs"),
    });
    *SETTINGS.write().expect("settings lock") = Some(current);
}

pub fn snapshot(config: rc_troll_config::Config) -> Result<(), String> {
    if let Some(s) = settings() {
        s.peers.resolve_snapshot();
    }
    worker::print_snapshot(rc_troll_server::Desktop::new(config, false)?);
    Ok(())
}
pub fn login_item(action: Option<&str>) -> Result<(), String> {
    login::cli(action)
}

thread_local! { static UI: OnceCell<Retained<Controller>> = const { OnceCell::new() }; }

/// Whether the Settings window is open. Used when the console closes.
fn settings_window_visible() -> bool {
    UI.with(|ui| {
        ui.get()
            .is_some_and(|c| c.state().prefs.get().is_some_and(|w| w.window.isVisible()))
    })
}
/// Whether the console window is open. Used when Settings closes.
fn console_window_visible() -> bool {
    UI.with(|ui| {
        ui.get().is_some_and(|c| {
            c.state()
                .console
                .get()
                .is_some_and(|w| w.window.isVisible())
        })
    })
}

fn on_main(action: impl FnOnce(&Controller) + Send + 'static) {
    dispatch2::DispatchQueue::main().exec_async(|| {
        UI.with(|ui| {
            if let Some(controller) = ui.get() {
                action(controller);
            }
        })
    });
}

/// Pass one press to the controller, with its place on the screen.
fn pressed(event: &NSEvent) {
    UI.with(|ui| {
        let Some(controller) = ui.get() else { return };
        let window = event.window(controller.mtm());
        // An event of another app has no window here and already uses screen coordinates.
        let point = window.as_ref().map_or(event.locationInWindow(), |window| {
            window.convertPointToScreen(event.locationInWindow())
        });
        controller.press(window.as_deref(), point);
    });
}

/// The top edge of a screen belongs to it, and the pointer stops there over the menu bar.
fn covers(area: NSRect, point: NSPoint) -> bool {
    let (left, bottom) = (area.origin.x, area.origin.y);
    (left..left + area.size.width).contains(&point.x)
        && point.y > bottom
        && point.y <= bottom + area.size.height
}

/// Whether a press is on the icon. Another process draws the menu bar, so a global monitor
/// reports that press too. Each display shows the icon, but the button has one window. The
/// icons count from the right, so that distance finds the icon on the display of the press.
fn icon_covers(icon: NSRect, screens: &[NSRect], point: NSPoint) -> bool {
    let corner = |at: NSPoint| {
        let screen = screens.iter().find(|screen| covers(**screen, at))?;
        Some(screen.max())
    };
    let (Some(home), Some(pressed)) = (corner(icon.mid()), corner(point)) else {
        return covers(icon, point);
    };
    let moved = NSPoint::new(
        icon.origin.x + pressed.x - home.x,
        icon.origin.y + pressed.y - home.y,
    );
    covers(NSRect::new(moved, icon.size), point)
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
    prefs: OnceCell<preferences::Window>,
    console: OnceCell<console::Window>,
    item: Retained<NSStatusItem>,
    server: RefCell<Option<server::Control>>,
    server_view: RefCell<Option<server::Snapshot>>,
    config: Option<std::path::PathBuf>,
    /// True when Try.command --check drives the app. No person sits at its dialogs.
    check_mode: bool,
    icon: status_icon::Icon,
    _screen: status_icon::ScreenNotifications,
    panel: Retained<NSPanel>,
    snapshot: RefCell<Option<Snapshot>>,
    anchor: Cell<Option<(NSRect, NSRect)>>,
    status: RefCell<Option<String>>,
    config_error: RefCell<Option<String>>,
    picker: RefCell<Option<PickerChoices>>,
    /// Both watch for a press outside the open panel: one in other apps, one in this app.
    monitors: RefCell<Vec<Retained<AnyObject>>>,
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
                self.state().status.replace(Some(tf("Jump to {title}", &[("title", title)])));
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
        #[unsafe(method(openSettings:))]
        fn open_settings(&self,_:&NSObject){self.present(preferences::Page::General);}
        #[unsafe(method(connectPhone:))]
        fn connect_phone(&self,_:&NSObject){self.present(preferences::Page::Phone);}
        #[unsafe(method(diagnostics:))]
        fn diagnostics(&self,_:&NSObject){self.present(preferences::Page::Diagnostics);}
        #[unsafe(method(settingAction:))]
        fn setting_action(&self,sender:&NSControl){self.handle_setting(sender);}
        #[unsafe(method(toggleLoginItem:))]
        fn toggle_login_item(&self, _: &NSObject) {
            if let Err(error) = login::toggle() {
                self.open();
                self.error(tf("Could not change start at login: {error}", &[("error", &error)]));
            }
        }
        #[unsafe(method(openConfig:))]
        fn open_config(&self, _: &NSObject) {
            if let Err(error) = open_config_file(self.state().config.as_deref()) {
                self.open();
                self.error(tf("Could not open config file: {error}", &[("error", &error)]));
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
                self.error(tf("Could not open logs folder: {error}", &[("error", &error.to_string())]));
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
            self.error(t("Session reader stopped").into());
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
    fn console(&self) -> &console::Window {
        self.state()
            .console
            .get_or_init(|| console::Window::new(self.mtm()))
    }
    /// Show the web console in the app's one console window.
    fn open_console_window(&self, url: String) {
        // A failed jump opens the console in its place, so nobody read its reason yet.
        let unread = self.state().status.take();
        self.close();
        self.state().status.replace(unread);
        let console = self.console();
        if let Err(error) = console.show(&url) {
            self.open();
            self.error(error);
            return;
        }
        let app = NSApplication::sharedApplication(self.mtm());
        app.setActivationPolicy(NSApplicationActivationPolicy::Regular);
        app.activate();
        console.window.makeKeyAndOrderFront(None);
    }
    fn console_closed(&self) {
        if let Some(console) = self.state().console.get() {
            console.unload();
        }
    }
    fn menu(&self) {
        self.close();
        self.server_action(server::Action::Status);
    }
    fn build_menu(&self, server: server::Status) -> Retained<NSMenu> {
        let menu = NSMenu::new(self.mtm());
        use server::Status;
        let add = |title: &str, action: Option<objc2::runtime::Sel>, key: &str, icon: &str| {
            // SAFETY: Only single-argument selectors implemented on this controller are passed.
            let item = unsafe {
                menu.addItemWithTitle_action_keyEquivalent(
                    &NSString::from_str(title),
                    action,
                    &NSString::from_str(key),
                )
            };
            if action.is_some() {
                // SAFETY: Each selector above is implemented on the retained controller.
                unsafe {
                    item.setTarget(Some(self));
                }
            }
            if !icon.is_empty() {
                item.setImage(
                    NSImage::imageWithSystemSymbolName_accessibilityDescription(
                        &NSString::from_str(icon),
                        None,
                    )
                    .as_deref(),
                );
            }
        };
        let address = self
            .state()
            .server_view
            .borrow()
            .as_ref()
            .map(|v| v.address.clone())
            .unwrap_or_default();
        let label = match server {
            Status::Owned => t("Server running"),
            Status::External => t("External server"),
            Status::Occupied => t("Port in use"),
            Status::Off => t("Server stopped"),
            Status::Unavailable => t("Server not responding"),
        };
        add(t("Remote Come Troll"), None, "", "");
        add(
            &tf(
                "{status} ({address})",
                &[("status", label), ("address", &address)],
            ),
            None,
            "",
            "circle.fill",
        );
        menu.addItem(&NSMenuItem::separatorItem(self.mtm()));
        // An independent server that failed verification gets no item that would fail.
        let console_blocked = self
            .state()
            .server_view
            .borrow()
            .as_ref()
            .is_some_and(|v| v.console.is_some());
        if server == Status::Owned || (server == Status::External && !console_blocked) {
            add(
                t("Open Web Console"),
                Some(sel!(openConsole:)),
                "",
                "macwindow",
            );
        }
        add(t("Connect Phone…"), Some(sel!(connectPhone:)), "", "iphone");
        if server == Status::Owned {
            add(t("Stop Server"), Some(sel!(stopServer:)), "", "stop");
        }
        if server == Status::Off {
            add(t("Start Server"), Some(sel!(startServer:)), "", "play");
        }
        menu.addItem(&NSMenuItem::separatorItem(self.mtm()));
        add(t("Settings…"), Some(sel!(openSettings:)), ",", "gearshape");
        add(
            t("Diagnostics…"),
            Some(sel!(diagnostics:)),
            "",
            "waveform.path.ecg",
        );
        menu.addItem(&NSMenuItem::separatorItem(self.mtm()));
        add(t("Quit Remote Come Troll"), Some(sel!(quit:)), "q", "power");
        menu
    }
    fn show_menu(&self, server: server::Status) {
        let state = self.state();
        let menu = self.build_menu(server);
        state.item.setMenu(Some(&menu));
        if let Some(button) = state.item.button(self.mtm()) {
            // SAFETY: This menu path runs on the main thread; the button belongs to the live status item.
            unsafe {
                button.performClick(None);
            }
        }
        state.item.setMenu(None);
    }
    fn open(&self) {
        let state = self.state();
        // An error can ask for a panel that is open. One more monitor would never go away.
        if state.anchor.get().is_some() {
            return;
        }
        let Some(window) = state.item.button(self.mtm()).and_then(|b| b.window()) else {
            return;
        };
        let Some(screen) = window.screen().or_else(|| NSScreen::mainScreen(self.mtm())) else {
            return;
        };
        state
            .anchor
            .set(Some((window.frame(), screen.visibleFrame())));
        // The worker always replies to Open, including for an unchanged list.
        // Display that fresh snapshot instead of briefly painting the old one.
        self.request(worker::Request::Open(true));
        let mask = NSEventMask::LeftMouseDown | NSEventMask::RightMouseDown;
        // A global monitor sees only the presses in other apps.
        let others = NSEvent::addGlobalMonitorForEventsMatchingMask_handler(
            mask,
            // SAFETY: AppKit passes a live event for the time of the call.
            &RcBlock::new(|event: NonNull<NSEvent>| pressed(unsafe { event.as_ref() })),
        );
        // The console and Settings belong to this app, so their presses need a local one. It
        // returns each event, and the window still gets the click.
        let handler = RcBlock::new(|event: NonNull<NSEvent>| {
            // SAFETY: AppKit passes a live event for the time of the call.
            pressed(unsafe { event.as_ref() });
            event.as_ptr()
        });
        // SAFETY: The handler returns the valid event that it received.
        let own = unsafe { NSEvent::addLocalMonitorForEventsMatchingMask_handler(mask, &handler) };
        state
            .monitors
            .borrow_mut()
            .extend(others.into_iter().chain(own));
    }
    /// A press outside the panel closes it.
    fn press(&self, window: Option<&NSWindow>, point: NSPoint) {
        // The release of this press runs toggle:. A panel that closed now would open again.
        if window.is_some_and(|window| self.in_panel(window)) || self.on_icon(point) {
            return;
        }
        // AppKit must not lose a monitor while the monitor runs.
        on_main(|controller| controller.close());
    }
    fn on_icon(&self, point: NSPoint) -> bool {
        let button = self.state().item.button(self.mtm());
        let Some(window) = button.and_then(|button| button.window()) else {
            return false;
        };
        let screens: Vec<NSRect> = NSScreen::screens(self.mtm())
            .iter()
            .map(|screen| screen.frame())
            .collect();
        icon_covers(window.frame(), &screens, point)
    }
    /// The panel, or a window that it opened above itself.
    fn in_panel(&self, window: &NSWindow) -> bool {
        let mut current = Some(window.retain());
        while let Some(window) = current {
            if *window == **self.state().panel {
                return true;
            }
            current = window.parentWindow();
        }
        false
    }
    fn close(&self) {
        let s = self.state();
        if s.anchor.take().is_none() {
            return;
        }
        s.panel.orderOut(None);
        // The next look starts clean. An old failure says nothing about the present.
        s.status.take();
        for monitor in s.monitors.take() {
            // SAFETY: The monitor came from open(), and take() lets each one go only once.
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
            self.error(t("Navigation worker stopped").into());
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
            Outcome::Failed(message) => {
                s.status.replace(Some(message));
                s.picker.replace(None);
            }
            Outcome::Picker { label, choices } => {
                s.picker.replace(Some((label, choices)));
            }
        }
        self.draw();
    }
    /// A terminal jump found no target. Open the same session in the web console.
    fn jump_failed(&self, row: Row, message: String) {
        let s = self.state();
        s.status.replace(Some(message.clone()));
        s.picker.replace(None);
        self.draw();
        self.server_action(server::Action::OpenSession {
            session: row.id,
            host: row.web_host,
            reason: message,
        });
    }
    fn config_error(&self, error: Option<String>) {
        let s = self.state();
        if *s.config_error.borrow() != error {
            if let Some(text) = &error {
                eprintln!("{text}");
            }
            s.config_error.replace(error);
            self.draw();
            self.settings_config_notice();
        }
    }
    fn error(&self, message: String) {
        eprintln!("{message}");
        self.state().status.replace(Some(message));
        self.draw();
    }
    fn update_icon(&self, working: bool, attention: usize) {
        let state = self.state();
        if let Some(button) = state.item.button(self.mtm()) {
            let attention = if preferences::flag("hideBadge") {
                0
            } else {
                attention
            };
            state.icon.update(&button, working, attention);
            button.setToolTip(Some(&NSString::from_str(t("Remote Come Troll"))));
            let label = status_icon::label(working, attention);
            button.setAccessibilityLabel(Some(&NSString::from_str(&label)));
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
            .join(".local/state/rc-troll")
            .canonicalize()
            .unwrap_or_default()
    {
        let apps = NSRunningApplication::runningApplicationsWithBundleIdentifier(
            &NSString::from_str("io.github.cjhwong.remotecometroll"),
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

/// The main menu gives the Settings window its Cmd+W and Cmd+Q keys. AppKit shows the first
/// item as the application menu, and it routes each key to the key window or the application.
fn main_menu(mtm: MainThreadMarker) -> Retained<NSMenu> {
    let bar = NSMenu::new(mtm);
    let app_menu = NSMenu::new(mtm);
    let edit_menu = NSMenu::new(mtm);
    let window_menu = NSMenu::new(mtm);
    // SAFETY: NSApplication implements terminate:, and NSWindow implements performClose:.
    unsafe {
        app_menu.addItemWithTitle_action_keyEquivalent(
            &NSString::from_str(t("Quit Remote Come Troll")),
            Some(sel!(terminate:)),
            &NSString::from_str("q"),
        );
        for (title, action, key) in [
            (t("Undo"), sel!(undo:), "z"),
            (t("Redo"), sel!(redo:), "Z"),
            (t("Cut"), sel!(cut:), "x"),
            (t("Copy"), sel!(copy:), "c"),
            (t("Paste"), sel!(paste:), "v"),
            (t("Select All"), sel!(selectAll:), "a"),
        ] {
            edit_menu.addItemWithTitle_action_keyEquivalent(
                &NSString::from_str(title),
                Some(action),
                &NSString::from_str(key),
            );
        }
        window_menu.addItemWithTitle_action_keyEquivalent(
            &NSString::from_str(t("Close")),
            Some(sel!(performClose:)),
            &NSString::from_str("w"),
        );
    }
    for (title, menu) in [
        (t("Remote Come Troll"), app_menu),
        (t("Edit"), edit_menu),
        (t("Window"), window_menu),
    ] {
        let item = NSMenuItem::new(mtm);
        item.setTitle(&NSString::from_str(title));
        item.setSubmenu(Some(&menu));
        bar.addItem(&item);
    }
    bar
}

pub fn run(options: MenuOptions) -> Result<(), String> {
    i18n::init();
    let mtm = MainThreadMarker::new().ok_or("The menu bar requires the macOS main thread.")?;
    let app = NSApplication::sharedApplication(mtm);
    app.setActivationPolicy(NSApplicationActivationPolicy::Accessory);
    app.setMainMenu(Some(&main_menu(mtm)));
    let start_settings = settings().ok_or("Missing menu configuration")?;
    let first_run = !options.check
        && !preferences::flag("onboarded")
        && !start_settings.events.join("hosts").is_dir();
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
    // SAFETY: The receiver is a fresh Controller with initialized ivars; init returns a retained instance.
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
    // SAFETY: The button is live on the main thread and the controller outlives the run loop.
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
    let worker = worker::start(writer, options, server.desktop.clone())?;
    if check.is_none() {
        widget::start(&server.desktop);
    }
    let screen = status_icon::ScreenNotifications::watch(mtm, worker.clone());
    let jumps = worker::navigation_queue(worker.clone());
    controller
        .ivars()
        .set(State {
            prefs: Default::default(),
            console: Default::default(),
            item,
            server: RefCell::new(Some(server)),
            server_view: Default::default(),
            config,
            check_mode: check.is_some(),
            icon,
            _screen: screen,
            panel,
            snapshot: RefCell::new(Some(Snapshot {
                empty_hint: Some(t("Loading sessions…").into()),
                ..Snapshot::default()
            })),
            anchor: Default::default(),
            status: Default::default(),
            config_error: Default::default(),
            picker: Default::default(),
            monitors: Default::default(),
            worker,
            jumps,
            generation: Default::default(),
        })
        .ok()
        .expect("new controller");
    UI.with(|ui| assert!(ui.set(controller).is_ok()));
    if let Some(options) = check {
        check::run(options);
    } else if first_run {
        on_main(|c| c.present(preferences::Page::Welcome));
    }
    UI.with(|ui| {
        app.setDelegate(Some(objc2::runtime::ProtocolObject::from_ref(
            &**ui.get().unwrap(),
        )))
    });
    app.run();
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_press_on_the_icon_counts_on_every_display() {
        let rect = |x, y, w, h| NSRect::new(NSPoint::new(x, y), NSSize::new(w, h));
        // The second display stands left of the first one and is taller.
        let screens = [rect(0., 0., 1512., 982.), rect(-1920., 0., 1920., 1080.)];
        let icon = rect(1077., 949., 34., 33.);
        let hit = |x, y| icon_covers(icon, &screens, NSPoint::new(x, y));
        assert!(hit(1090., 960.));
        assert!(hit(1090., 982.), "the pointer rests on the top edge");
        assert!(!hit(1076., 960.), "the icon of another app");
        assert!(!hit(1112., 960.), "the icon of another app");
        assert!(!hit(1090., 940.), "the panel or a window below the icon");
        // 435 points left of the right edge, as on the first display.
        assert!(hit(-430., 1070.));
        assert!(!hit(-440., 1070.));
        assert!(!hit(-430., 1040.));
    }
}
