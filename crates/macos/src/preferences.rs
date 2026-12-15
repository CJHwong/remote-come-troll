//! Main-thread settings controller. Agent CLIs and SSH run in an isolated
//! child process. A result always belongs to the machine that requested it.
use super::*;
use objc2_foundation::{NSNotification, NSNotificationCenter, NSUserDefaults};
use rc_troll_config::{Edit, Editor};
use rc_troll_server::PhoneAction;
use serde_json::Value;
use std::{
    collections::HashMap,
    ptr::NonNull,
    sync::atomic::{AtomicU64, Ordering},
    time::{Duration, Instant},
};
use view::rect;
mod diagnosis;
mod layout;
mod state;
use layout::Layout;

#[derive(Clone, Copy, PartialEq)]
pub(super) enum Page {
    General,
    Machines,
    Integrations,
    Phone,
    Advanced,
    Diagnostics,
    Welcome,
    Details(&'static str),
}
use Page::*;
/// The sidebar. Integrations live under Machines, so they are not a tab.
const TABS: [(Page, &str, &str); 5] = [
    (General, "General", "slider.horizontal.3"),
    (Machines, "Machines", "desktopcomputer"),
    (Phone, "Web & Phone", "iphone"),
    (Advanced, "Advanced", "terminal"),
    (Diagnostics, "Diagnostics", "stethoscope"),
];
#[derive(Clone)]
enum Action {
    Show(Page),
    Login,
    Flag(&'static str),
    Add,
    Remove(String),
    Test(String),
    Select,
    Inspect,
    Install(&'static str, bool),
    SavePort,
    SaveAdvanced,
    RestoreAdvancedDefaults,
    Protect,
    ShareAtLaunch,
    Server(server::Action),
    Logs,
    File,
    Finish,
}

fn ns(s: &str) -> Retained<NSString> {
    NSString::from_str(s)
}
pub(super) fn flag(key: &str) -> bool {
    NSUserDefaults::standardUserDefaults().boolForKey(&ns(key))
}
fn set_flag(key: &str, value: bool) {
    NSUserDefaults::standardUserDefaults().setBool_forKey(value, &ns(key));
}
/// A check run has no person at its dialogs, so the check could never finish.
/// Only Revoke skips its confirm there. Rotate keeps its confirm.
fn waives_confirm(check_mode: bool, action: &crate::server::Action) -> bool {
    check_mode && matches!(action, crate::server::Action::Revoke(_))
}
fn confirm(m: MainThreadMarker, title: &str, body: &str, verb: &str) -> bool {
    let alert = NSAlert::new(m);
    alert.setMessageText(&ns(title));
    alert.setInformativeText(&ns(body));
    alert.addButtonWithTitle(&ns(verb));
    alert.addButtonWithTitle(&ns("Cancel"));
    alert.runModal() == NSAlertFirstButtonReturn
}

impl Page {
    fn uses_report(self) -> bool {
        matches!(self, Welcome | Diagnostics | Integrations | Details(_))
    }
}
#[derive(Clone, Copy, PartialEq)]
enum Job {
    Checking,
    Installing,
}

/// Keyed by the configured machine name. Each check gets a token, so a late
/// result from an earlier check cannot overwrite the current one.
#[derive(Default, Clone)]
struct MachineReport {
    data: Value,
    job: Option<Job>,
    token: u64,
    last_success: Option<Instant>,
    message: String,
    failed: bool,
}
static NEXT_TOKEN: AtomicU64 = AtomicU64::new(1);
/// Run a child process and capture its stdout in a private file. A limit kills
/// the child when it expires. No limit waits for the child to finish.
fn run_with_deadline(
    cmd: &mut std::process::Command,
    limit: Option<Duration>,
) -> Result<(std::process::ExitStatus, String), String> {
    use std::io::{Read, Seek, SeekFrom};
    let mut captured = tempfile::tempfile().map_err(|e| e.to_string())?;
    let stdout = captured.try_clone().map_err(|e| e.to_string())?;
    let mut child = cmd
        .stdin(std::process::Stdio::null())
        .stdout(stdout)
        .stderr(std::process::Stdio::null())
        .spawn()
        .map_err(|e| e.to_string())?;
    let until = limit.map(|limit| Instant::now() + limit);
    let status = loop {
        if let Some(status) = child.try_wait().map_err(|e| e.to_string())? {
            break status;
        }
        if until.is_some_and(|until| Instant::now() >= until) {
            let _ = child.kill();
            let _ = child.wait();
            return Err(format!(
                "The check timed out after {} seconds. Choose Check Again to retry.",
                state::CHECK_LIMIT_SECS
            ));
        }
        std::thread::sleep(Duration::from_millis(40));
    };
    captured
        .seek(SeekFrom::Start(0))
        .map_err(|e| e.to_string())?;
    let mut text = String::new();
    captured
        .take(8 * 1024 * 1024)
        .read_to_string(&mut text)
        .map_err(|e| e.to_string())?;
    Ok((status, text))
}
fn now() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs() as i64
}
impl MachineReport {
    fn start(&mut self, job: Job, force: bool) -> Option<u64> {
        if self.job.is_some()
            || (!force
                && !self.failed
                && self
                    .last_success
                    .is_some_and(|t| t.elapsed() < Duration::from_secs(30)))
        {
            return None;
        }
        self.job = Some(job);
        self.token = NEXT_TOKEN.fetch_add(1, Ordering::Relaxed);
        Some(self.token)
    }
    /// Apply a result only when its check is still the current one.
    fn finish(
        &mut self,
        token: u64,
        result: Result<Value, String>,
        component: Option<&str>,
    ) -> bool {
        if self.job.is_none() || token != self.token {
            return false;
        }
        self.job = None;
        self.failed = result.is_err();
        self.message = match result {
            Ok(mut data) => {
                data["checkedAt"] = Value::from(now());
                self.data = data;
                self.last_success = Some(Instant::now());
                match component {
                    Some("codex") if self.data["codex"]["profiles"].as_array().is_some_and(|rows|rows.iter().any(|r|r["migration"].is_string()))=>{
                        "Previous plugin retained. Review the new plugin in Codex /hooks, then choose Finish Migration."
                    }
                    Some("codex") => {
                        "Installed. Review the plugin in /hooks in each Codex profile."
                    }
                    Some("claude") => {
                        "Installed. Run /reload-plugins in Claude Code or open a new session."
                    }
                    Some(_) => "Installation verified.",
                    None => "",
                }
                .to_owned()
            }
            Err(reason) if self.last_success.is_some() => {
                format!("Showing previous results. {reason}")
            }
            Err(reason) => reason,
        };
        true
    }
    fn can_install(&self) -> bool {
        self.job.is_none() && !self.failed && !self.data.is_null()
    }
    fn footer(&self, host: &str) -> String {
        let host = if host.is_empty() { "this Mac" } else { host };
        match self.job {
            Some(Job::Checking) => format!("Checking {host} in the background…"),
            Some(Job::Installing) => format!("Updating {host}…"),
            None if !self.message.is_empty() => self.message.clone(),
            None => self.data["checkedAt"]
                .as_i64()
                .map(|ts| format!("Checked at {}.", layout::clock(ts)))
                .unwrap_or_default(),
        }
    }
}

pub(super) struct Window {
    pub(super) window: Retained<NSWindow>,
    page: Cell<Page>,
    actions: RefCell<Vec<Action>>,
    fields: RefCell<HashMap<&'static str, Retained<NSTextField>>>,
    editor: RefCell<Option<Editor>>,
    message: RefCell<String>,
    machine: RefCell<String>,
    reports: RefCell<HashMap<String, MachineReport>>,
    phone: RefCell<Value>,
    refuse: Cell<bool>,
    /// When the port was last saved in this app run. `None` until the first save.
    port_save: Cell<Option<Instant>>,
    /// True while a refresh chain for Web & Phone is scheduled.
    live: Cell<bool>,
}
impl Window {
    fn new(m: MainThreadMarker) -> Self {
        // SAFETY: The new window is retained by Window and closed only on the main thread.
        let window = unsafe {
            NSWindow::initWithContentRect_styleMask_backing_defer(
                NSWindow::alloc(m),
                rect(0., 0., 784., 572.),
                NSWindowStyleMask::Titled
                    | NSWindowStyleMask::Closable
                    | NSWindowStyleMask::Miniaturizable
                    | NSWindowStyleMask::FullSizeContentView,
                NSBackingStoreType::Buffered,
                false,
            )
        };
        // SAFETY: The retained window lives with the controller across close/reopen.
        unsafe {
            window.setReleasedWhenClosed(false);
        }
        window.setTitle(&ns("Remote Come Troll Settings"));
        window.setTitleVisibility(NSWindowTitleVisibility::Hidden);
        window.setTitlebarAppearsTransparent(true);
        window.setMovableByWindowBackground(true);
        window.center();
        // Closing Settings returns the app to accessory mode: no Dock icon and no Cmd+Tab entry.
        // SAFETY: AppKit defines this notification name for the life of the process.
        let closed = unsafe { NSWindowWillCloseNotification };
        let back_to_accessory = RcBlock::new(move |_: NonNull<NSNotification>| {
            if let Some(mtm) = MainThreadMarker::new() {
                NSApplication::sharedApplication(mtm)
                    .setActivationPolicy(NSApplicationActivationPolicy::Accessory);
            }
        });
        // The notification center keeps the observer. The window lives as long as the app.
        // SAFETY: The observer runs on the main thread, where the block reads no shared state.
        let _observer = unsafe {
            NSNotificationCenter::defaultCenter().addObserverForName_object_queue_usingBlock(
                Some(closed),
                Some(&*window),
                None,
                &back_to_accessory,
            )
        };
        Self {
            window,
            page: Cell::new(General),
            actions: Default::default(),
            fields: Default::default(),
            editor: Default::default(),
            message: Default::default(),
            machine: Default::default(),
            reports: Default::default(),
            phone: Default::default(),
            refuse: Cell::new(true),
            port_save: Cell::new(None),
            live: Cell::new(false),
        }
    }
    fn current(&self) -> MachineReport {
        self.reports
            .borrow()
            .get(&*self.machine.borrow())
            .cloned()
            .unwrap_or_default()
    }
    fn text(&self, key: &str) -> String {
        self.fields
            .borrow()
            .get(key)
            .map(|f| f.stringValue().to_string().trim().to_owned())
            .unwrap_or_default()
    }
    fn save(&self, edit: Edit<'_>) -> Result<(), String> {
        self.editor
            .borrow_mut()
            .as_mut()
            .ok_or("Fix the configuration file before editing.")?
            .save(edit)?;
        self.message.replace("Saved.".into());
        Ok(())
    }
    fn machines(&self) -> Vec<(String, String)> {
        self.editor
            .borrow()
            .as_ref()
            .map(|e| {
                e.config
                    .remote
                    .iter()
                    .map(|r| (r.name.clone(), r.ssh.clone()))
                    .collect()
            })
            .unwrap_or_default()
    }
    fn tag(&self, action: Action) -> isize {
        let mut list = self.actions.borrow_mut();
        list.push(action);
        list.len() as isize - 1
    }
}
impl Controller {
    fn prefs(&self) -> &Window {
        self.state().prefs.get_or_init(|| Window::new(self.mtm()))
    }
    pub(super) fn settings_error(&self, error: &str) -> bool {
        if let Some(w) = self.state().prefs.get()
            && w.window.isVisible()
        {
            w.message.replace(error.into());
            self.redraw_keeping_edits();
            true
        } else {
            false
        }
    }
    pub(super) fn server_updated(&self, snapshot: server::Snapshot, phone: Option<Value>) {
        let changed = self.state().server_view.borrow().as_ref() != Some(&snapshot);
        let owned = snapshot.status == server::Status::Owned;
        self.state().server_view.replace(Some(snapshot));
        let Some(w) = self.state().prefs.get() else {
            return;
        };
        let phone_changed = if !owned || !w.window.isVisible() {
            !w.phone.take().is_null()
        } else if let Some(phone) = phone {
            let different = *w.phone.borrow() != phone;
            w.phone.replace(phone);
            different
        } else {
            false
        };
        if w.window.isVisible() && (changed || (w.page.get() == Phone && phone_changed)) {
            // AppKit may focus the first text field as soon as the window opens.
            // Never suppress a live server update on account of keyboard focus.
            self.redraw_keeping_edits();
        }
    }
    /// Redraw Settings. Typed text, focus and the selection survive the redraw.
    pub(super) fn redraw_keeping_edits(&self) {
        let w = self.prefs();
        let edits = w
            .fields
            .borrow()
            .iter()
            .map(|(&key, field)| {
                let editor = field.currentEditor();
                let value = editor
                    .as_ref()
                    .map_or_else(|| field.stringValue(), |e| e.string());
                // The shared field editor mutates its backing string on focus changes.
                (key, value.to_string(), editor.map(|e| e.selectedRange()))
            })
            .collect::<Vec<_>>();
        self.draw_settings();
        for (key, value, selection) in edits {
            let Some(field) = w.fields.borrow().get(key).cloned() else {
                continue;
            };
            let value = ns(&value);
            field.setStringValue(&value);
            if let Some(range) = selection
                && w.window.makeFirstResponder(Some(&field))
                && let Some(editor) = field.currentEditor()
            {
                editor.setString(&value);
                editor.setSelectedRange(range);
            }
        }
    }
    /// Read the listener every few seconds while Web & Phone is open. The chain stops
    /// when Settings closes or shows another page, so nothing polls in the background.
    fn keep_phone_live(&self) {
        if !self.prefs().live.replace(true) {
            Self::refresh_phone_later();
        }
    }
    fn refresh_phone_later() {
        std::thread::spawn(|| {
            std::thread::sleep(Duration::from_secs(5));
            on_main(|c| {
                let w = c.prefs();
                if !w.window.isVisible() || w.page.get() != Phone {
                    w.live.set(false);
                    return;
                }
                c.server_action(server::Action::Inspect);
                Self::refresh_phone_later();
            });
        });
    }
    /// After a port save, read the listener again and redraw. The second call
    /// evaluates the apply deadline even when the listener never answers.
    fn recheck_port_later(&self) {
        for (delay, inspect) in [
            (Duration::from_secs(1), true),
            (state::PORT_CONFIRM + Duration::from_millis(500), false),
        ] {
            std::thread::spawn(move || {
                std::thread::sleep(delay);
                on_main(move |c| {
                    if !c.prefs().window.isVisible() {
                        return;
                    }
                    if inspect {
                        c.server_action(server::Action::Inspect);
                    }
                    c.redraw_keeping_edits();
                });
            });
        }
    }
    /// The check opens Settings, expects regular mode, then closes it and expects accessory mode.
    pub(super) fn check_policy_on_close(&self) {
        let app = NSApplication::sharedApplication(self.mtm());
        self.present(General);
        assert!(
            app.activationPolicy() == NSApplicationActivationPolicy::Regular,
            "Settings is not a regular app while open"
        );
        self.prefs().window.close();
        assert!(
            app.activationPolicy() == NSApplicationActivationPolicy::Accessory,
            "closing Settings left the Dock icon"
        );
    }
    pub(super) fn present(&self, page: Page) {
        self.close();
        let w = self.prefs();
        w.message.borrow_mut().clear();
        match Editor::open(self.state().config.as_deref()) {
            Ok(editor) => {
                w.refuse.set(editor.config.safety.refuse_on_prompt);
                w.editor.replace(Some(editor));
            }
            Err(error) => {
                w.editor.take();
                w.message.replace(error);
            }
        }
        if !w.machine.borrow().is_empty()
            && !w
                .machines()
                .iter()
                .any(|(name, _)| name == &*w.machine.borrow())
        {
            w.machine.take();
        }
        // Opening Guided Setup does not complete it. Only Done records completion.
        if page == Welcome {
            w.machine.take();
        }
        if !w.window.isVisible() {
            w.phone.take();
        }
        w.page.set(page);
        self.draw_settings();
        // Open Settings is a regular app, so Cmd+Tab lists it and the Dock shows it.
        let app = NSApplication::sharedApplication(self.mtm());
        app.setActivationPolicy(NSApplicationActivationPolicy::Regular);
        app.activate();
        w.window.makeKeyAndOrderFront(None);
        self.server_action(server::Action::Inspect);
        if page == Phone {
            self.keep_phone_live();
        }
        if matches!(page, Integrations | Diagnostics | Welcome) {
            self.inspect(None, false);
        }
    }
    fn draw_settings(&self) {
        let w = self.prefs();
        w.actions.borrow_mut().clear();
        w.fields.borrow_mut().clear();
        Layout::render(self, w);
    }
    fn inspect(&self, install: Option<(&'static str, bool)>, force: bool) {
        let w = self.prefs();
        let key = w.machine.borrow().clone();
        // The key is the configured name. The SSH target is only the transport.
        let target = if key.is_empty() {
            String::new()
        } else {
            match w.machines().into_iter().find(|(name, _)| *name == key) {
                Some((_, ssh)) => ssh,
                None => return,
            }
        };
        let job = if install.is_some() {
            Job::Installing
        } else {
            Job::Checking
        };
        let Some(token) = w
            .reports
            .borrow_mut()
            .entry(key.clone())
            .or_default()
            .start(job, force)
        else {
            return;
        };
        self.draw_settings();
        std::thread::spawn(move || {
            let result = (|| -> Result<Value, String> {
                let mut cmd =
                    std::process::Command::new(std::env::current_exe().map_err(|e| e.to_string())?);
                cmd.args(["setup", "--json"]);
                if !target.is_empty() {
                    cmd.args(["--remote", &target]);
                }
                if let Some((name, migrate)) = install {
                    cmd.args(["--apply", "--component", name]);
                    if migrate {
                        cmd.arg("--migrate");
                    }
                }
                // Only a check has a deadline. An install runs to its end, so it is never cut off.
                let limit = install
                    .is_none()
                    .then(|| Duration::from_secs(state::CHECK_LIMIT_SECS));
                let (status, text) = run_with_deadline(&mut cmd, limit)?;
                let data = state::report_from_output(status.success(), &status.to_string(), &text)?;
                Ok(data)
            })();
            on_main(move |c| {
                let w = c.prefs();
                {
                    let mut reports = w.reports.borrow_mut();
                    let Some(report) = reports.get_mut(&key) else {
                        return;
                    };
                    if !report.finish(token, result, install.map(|v| v.0)) {
                        return;
                    }
                }
                if key == *w.machine.borrow() && w.page.get().uses_report() && w.window.isVisible()
                {
                    c.draw_settings();
                }
            })
        });
    }
    pub(super) fn handle_setting(&self, sender: &NSControl) {
        let w = self.prefs();
        let action = w.actions.borrow().get(sender.tag() as usize).cloned();
        if let Some(action) = action {
            w.message.borrow_mut().clear();
            if let Action::Show(page) = action {
                self.present(page);
                return;
            }
            if let Err(message) = self.perform_setting(action, sender) {
                w.message.replace(message);
            }
            self.redraw_keeping_edits();
        }
    }
    fn perform_setting(&self, action: Action, sender: &NSControl) -> Result<(), String> {
        let w = self.prefs();
        match action {
            Action::Show(page) => self.present(page),
            Action::Finish => {
                set_flag("onboarded", true);
                w.window.close();
            }
            Action::Login => login::toggle()?,
            Action::Protect => {
                // Weakening the guard needs confirmation. The change saves at once, not with Apply Changes.
                let next = !w.refuse.get();
                if !next
                    && !confirm(
                        self.mtm(),
                        "Allow remote input during confirmations?",
                        "A remote device could answer a pending permission or confirmation prompt. Keep protection on unless you need this.",
                        "Allow Input",
                    )
                {
                    return Ok(());
                }
                w.save(Edit::RefuseOnPrompt(next))?;
                w.refuse.set(next);
            }

            Action::Flag(key) => {
                set_flag(key, !flag(key));
                if key == "hideBadge"
                    && let Some(snapshot) = self.state().snapshot.borrow().as_ref()
                {
                    self.update_icon(0, snapshot.attention);
                }
            }
            Action::Add => {
                let alias = w.text("alias");
                w.save(Edit::Add(&alias))?;
            }
            Action::Remove(name) => {
                if confirm(
                    self.mtm(),
                    &format!("Remove {name}?"),
                    "This removes the machine and its remote overrides from this Mac’s configuration. Files on the other machine stay in place.",
                    "Remove",
                ) {
                    w.save(Edit::Remove(&name))?;
                    // Drop the report, so a check still running for this name cannot apply here.
                    w.reports.borrow_mut().remove(&name);
                    w.machine.take();
                }
            }
            Action::Test(name) => {
                w.machine.replace(name);
                w.page.set(Integrations);
                self.inspect(None, true);
            }
            Action::Select => {
                let index = if let Some(segments) = sender.downcast_ref::<NSSegmentedControl>() {
                    segments.selectedSegment()
                } else if let Some(picker) = sender.downcast_ref::<NSPopUpButton>() {
                    picker.indexOfSelectedItem()
                } else {
                    return Err("Choose a machine.".into());
                };
                let key = w
                    .machines()
                    .get(index.wrapping_sub(1) as usize)
                    .map(|v| v.0.clone())
                    .unwrap_or_default();
                w.machine.replace(key);
                self.inspect(None, false);
            }
            Action::Inspect => self.inspect(None, true),
            Action::Install(name, migrate) => {
                if !w.current().can_install() {
                    return Ok(());
                }
                if name == "update" {
                    self.inspect(Some((name, false)), true);
                    return Ok(());
                }
                let host = w.machine.borrow().clone();
                let target = if host.is_empty() { "This Mac" } else { &host };
                let body = match name {
                    "tmux" => {
                        "Back up the tmux configuration, install the shared sidebar and restart its renderer. Regular panes stay open."
                    }
                    "repair" => {
                        "Restore the recorder, marketplace and verified missing compatibility files. Restart an installed sidebar. Agent settings and hook trust stay unchanged."
                    }
                    "runtime" => {
                        "Update the private recorder, stream helper and marketplace on this machine."
                    }
                    "codex" if migrate => {
                        "Keep the previous plugin until Codex trusts all replacement hooks. After reviewing /hooks, choose Finish Migration. Existing clients keep their cached plugin."
                    }
                    _ if migrate => {
                        "Install the shared plugin in the listed profiles and retire the previous plugin registration. Managed Claude settings hooks will be backed up and removed. Exclude the old Remote Come Troll plugin from any --plugin-dir launcher."
                    }
                    _ => {
                        "Install the native recorder and shared marketplace plugin for the listed profiles. Codex requires a separate hook review."
                    }
                };
                if confirm(
                    self.mtm(),
                    &format!("Update {name} on {target}?"),
                    body,
                    "Continue",
                ) {
                    self.inspect(Some((name, migrate)), true);
                }
            }
            Action::SavePort => {
                let port = w
                    .text("port")
                    .parse::<u16>()
                    .ok()
                    .filter(|p| *p > 0)
                    .ok_or("Enter a port between 1 and 65535.")?;
                w.save(Edit::Port(port))?;
                // The listener reports the port later. The stage shows that wait, not a success message.
                w.message.borrow_mut().clear();
                w.port_save.set(Some(Instant::now()));
                self.recheck_port_later();
            }
            Action::SaveAdvanced => w.save(Edit::Advanced {
                discovery: w
                    .text("discovery")
                    .parse()
                    .map_err(|_| "Enter discovery seconds, at least 0.1.")?,
                idle: w
                    .text("idle")
                    .parse()
                    .map_err(|_| "Enter idle seconds, at least 0.5.")?,
                refuse: w.refuse.get(),
            })?,
            Action::RestoreAdvancedDefaults => {
                let defaults = rc_troll_config::Config::default().agents;
                w.save(Edit::Advanced {
                    discovery: defaults.discovery_ttl,
                    idle: defaults.transcript_idle_interval,
                    refuse: w.refuse.get(),
                })?;
                // The fields keep typed text across redraws, so the defaults go into them here.
                if let Some(field) = w.fields.borrow().get("discovery") {
                    field.setStringValue(&ns(&defaults.discovery_ttl.to_string()));
                }
                if let Some(field) = w.fields.borrow().get("idle") {
                    field.setStringValue(&ns(&defaults.transcript_idle_interval.to_string()));
                }
            }
            Action::ShareAtLaunch => {
                let on = w
                    .editor
                    .borrow()
                    .as_ref()
                    .is_some_and(|e| e.config.connect.enabled);
                w.save(Edit::ShareOnStart(!on))?;
            }
            Action::Server(action) => {
                if let Some(prompt) = state::prompt_for(&action)
                    && !waives_confirm(self.state().check_mode, &action)
                    && !confirm(self.mtm(), prompt.title, prompt.body, prompt.button)
                {
                    return Ok(());
                }
                self.server_action(action);
            }
            Action::File => open_config_file(self.state().config.as_deref())?,
            Action::Logs => self.open_logs(sel!(openLogs:), self),
        }
        Ok(())
    }
}

/// Write the content view as a TIFF when the harness has an output folder.
fn write_check_image(view: &NSView, filename: &str) {
    let Some(output) = std::env::var_os("RC_TROLL_CHECK_IMAGES") else {
        return;
    };
    let path = std::path::Path::new(&output).join(format!("{filename}.tiff"));
    let bitmap = view
        .bitmapImageRepForCachingDisplayInRect(view.bounds())
        .unwrap();
    view.cacheDisplayInRect_toBitmapImageRep(view.bounds(), &bitmap);
    assert!(
        bitmap
            .TIFFRepresentation()
            .unwrap()
            .writeToFile_atomically(&ns(&path.to_string_lossy()), true)
    );
}

/// Invoked by the isolated AppKit harness. Use fixture data only, including
/// when an optional rendered snapshot is requested.
pub(super) fn check(c: &Controller) {
    let w = c.prefs();
    assert!(w.window.isVisible());
    assert!(w.page.get() == General);
    let data = serde_json::json!({
        "claude":{"available":true,"profiles":[{"profile":".claude","current":true,"enabled":true},{"profile":".claude-lab","enabled":true,"direct":true}]},
        "codex":{"available":true,"profiles":[{"profile":".codex","current":true,"enabled":true,"reviewed":10,"version":"0.2.0"}],"possibleMiss":true,"sessions":[{"pane":"%1","profile":".codex","session":"71af6e90","health":"recent","lastEvent":now()-4},{"pane":"%3","profile":".codex","session":"42bc50af","health":"gap","lastEvent":now()-720}]},
        "events":{"claude":now()-6,"codex":now()-4},
        "installedBuild":{"version":"0.1.0","sha256":"359a43956240"},
        "availableBuild":{"version":"0.1.0","sha256":"9afa4f394204"},
        "updateAvailable":true,"marketplace":true, "compatibility":{"terminalClients":1},

        "tmux":{"available":true,"renderers":1,"windows":4},"runtime":true,"version":"0.2.0"
    });
    let update = |status| {
        c.server_updated(
            server::Snapshot {
                status,
                address: "127.0.0.1:8787".into(),
            },
            Some(Value::Null),
        )
    };
    update(server::Status::Off);
    let token = w
        .reports
        .borrow_mut()
        .entry(String::new())
        .or_default()
        .start(Job::Checking, true)
        .expect("fixture check");
    assert!(
        w.reports
            .borrow_mut()
            .entry(String::new())
            .or_default()
            .finish(token, Ok(data), None)
    );
    for (page, filename) in [
        (General, "General"),
        (Advanced, "Advanced"),
        (Machines, "Machines"),
        (Phone, "Phone"),
        (Integrations, "Integrations"),
        (Details("codex"), "Codex"),
        (Diagnostics, "Diagnostics"),
        (Welcome, "Setup"),
    ] {
        if matches!(page, Details(_)) {
            c.present(page);
            assert_eq!(w.current().data["codex"]["profiles"][0]["enabled"], true);
            assert!(
                w.actions
                    .borrow()
                    .iter()
                    .any(|a| matches!(a, Action::Install("codex", false)))
            );
        } else {
            w.page.set(page);
            c.draw_settings();
        }
        if matches!(page, Integrations | Diagnostics) {
            assert!(
                w.actions
                    .borrow()
                    .iter()
                    .any(|a| matches!(a, Action::Install("update", false)))
            );
        }
        if page == Diagnostics {
            assert!(
                w.actions
                    .borrow()
                    .iter()
                    .any(|a| matches!(a, Action::Install("repair", false)))
            );
        }
        if page == Phone {
            let field = w.fields.borrow()["port"].clone();
            assert!(w.window.makeFirstResponder(Some(&field)));
            let editor = field.currentEditor().expect("port editor");
            editor.setString(&ns("9191"));
            let selection = objc2_foundation::NSRange::new(1, 2);
            editor.setSelectedRange(selection);
            update(server::Status::Owned);
            let editor = w.fields.borrow()["port"]
                .currentEditor()
                .expect("retained focus");
            assert_eq!(editor.string().to_string(), "9191");
            assert_eq!(editor.selectedRange(), selection);
            assert!(
                w.actions
                    .borrow()
                    .iter()
                    .any(|a| matches!(a, Action::Server(server::Action::Stop)))
            );
            assert!(
                !w.actions
                    .borrow()
                    .iter()
                    .any(|a| matches!(a, Action::Server(server::Action::Start)))
            );
            update(server::Status::External);
            assert!(!w.actions.borrow().iter().any(|a| matches!(
                a,
                Action::Server(server::Action::Stop | server::Action::Start)
            )));
            update(server::Status::Owned);
            w.window.makeFirstResponder(None);
            w.fields.borrow()["port"].setStringValue(&ns("99999"));
            let tag = w
                .actions
                .borrow()
                .iter()
                .position(|a| matches!(a, Action::SavePort))
                .unwrap();
            let sender = NSButton::new(c.mtm());
            sender.setTag(tag as isize);
            c.handle_setting(&sender);
            assert!(w.message.borrow().contains("65535"));
            w.message.take();
            c.draw_settings();
        }
        let view = w.window.contentView().expect("settings content");
        view.layoutSubtreeIfNeeded();
        assert!(w.actions.borrow().len() > 5);
        write_check_image(&view, filename);
    }
    // Web & Phone with a live code, without one, and with remote access off.
    // The server state is fixture data.
    for (filename, running, pair_state) in [
        ("PhoneLive", true, "live"),
        ("PhoneNoCode", true, "none"),
        ("PhoneStopped", false, "none"),
    ] {
        let uri = if pair_state == "live" {
            "remote-come-troll://pair?v=3&ticket=127.0.0.1:8787&port=8787&code=FIXTURE&expires=0"
        } else {
            ""
        };
        let expires_ms = (now() as u64 + 540) * 1000;
        let devices = if running {
            serde_json::json!([
                {"id":"a1b2c3d4e5f60718a1b2c3d4e5f60718a1b2c3d4e5f60718a1b2c3d4e5f60718","state":"connected","active":true,"seen":0,"enrolled":true},
                {"id":"0f1e2d3c4b5a69788796a5b4c3d2e1f00f1e2d3c4b5a69788796a5b4c3d2e1f0","state":"paired","active":false,"seen":3600,"enrolled":true},
                {"id":"9999888877776666555544443333222211110000aaaabbbbccccddddeeeeffff","state":"revoked","active":false,"seen":0,"enrolled":false}
            ])
        } else {
            serde_json::json!([
                {"id":"0f1e2d3c4b5a69788796a5b4c3d2e1f00f1e2d3c4b5a69788796a5b4c3d2e1f0","state":"paired","active":false,"seen":3600,"enrolled":true},
                {"id":"5566778899aabbccddeeff00112233445566778899aabbccddeeff0011223344","state":"seen","active":false,"seen":45,"enrolled":false}
            ])
        };
        *w.phone.borrow_mut() = serde_json::json!({
            "running": running,
            "pairState": pair_state,
            "pairUri": uri,
            "pairExpires": if pair_state == "live" { expires_ms } else { 0 },
            "pairTtlSeconds": 600,
            "devices": devices
        });
        w.page.set(Phone);
        c.draw_settings();
        let view = w.window.contentView().expect("settings content");
        view.layoutSubtreeIfNeeded();
        write_check_image(&view, filename);
    }
    // Simulate two checks in flight. Switching hosts and opening details
    // must remain possible, without contacting real machines from the harness.
    w.editor
        .borrow_mut()
        .as_mut()
        .unwrap()
        .config
        .remote
        .push(rc_troll_config::RemoteConfig {
            name: "office".into(),
            ssh: "office".into(),
            ..Default::default()
        });
    w.page.set(Integrations);
    for machine in ["", "office"] {
        assert!(
            w.reports
                .borrow_mut()
                .entry(machine.into())
                .or_default()
                .start(Job::Checking, true)
                .is_some()
        );
    }
    c.draw_settings();
    let root = w.window.contentView().unwrap();
    fn picker(root: &NSView) -> Option<Retained<NSSegmentedControl>> {
        use objc2::Message;
        for v in root.subviews().iter() {
            if let Some(b) = v.downcast_ref::<NSSegmentedControl>() {
                return Some(b.retain());
            }
            if let Some(b) = picker(&v) {
                return Some(b);
            }
        }
        None
    }
    let host = picker(&root).unwrap();
    assert!(host.isEnabled());
    host.setSelectedSegment(1);
    c.handle_setting(&host);
    assert_eq!(*w.machine.borrow(), "office");
    assert!(w.current().data.is_null());
    let host = picker(&w.window.contentView().unwrap()).unwrap();
    host.setSelectedSegment(0);
    c.handle_setting(&host);
    assert_eq!(w.current().data["tmux"]["windows"], 4);
    assert!(
        w.actions
            .borrow()
            .iter()
            .any(|a| matches!(a, Action::Show(Details("claude"))))
    );
    w.window.close();
    println!(
        "Verified focused port edits, live listener updates and navigation during simultaneous checks."
    );
    println!(
        "Verified Settings sidebar, setup, integration details, server controls and diagnostics."
    );
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn only_revoke_skips_its_confirm_in_a_check() {
        let revoke = crate::server::Action::Revoke(None);
        let rotate = crate::server::Action::Phone(PhoneAction::Rotate);
        assert!(waives_confirm(true, &revoke));
        assert!(!waives_confirm(false, &revoke));
        assert!(!waives_confirm(true, &rotate));
        assert!(!waives_confirm(false, &rotate));
    }
    #[test]
    fn checking_keeps_last_report_and_coalesces_navigation() {
        let mut report = MachineReport::default();
        let first = report.start(Job::Checking, false).unwrap();
        assert!(report.start(Job::Checking, true).is_none());
        assert!(report.finish(first, Ok(serde_json::json!({"runtime":true})), None));
        assert!(report.start(Job::Checking, false).is_none());
        let second = report.start(Job::Checking, true).unwrap();
        assert_eq!(report.data["runtime"], true);
        assert!(!report.can_install());
        assert!(report.finish(second, Err("SSH timed out".into()), None));
        assert_eq!(report.data["runtime"], true);
        assert!(!report.can_install());
        assert!(report.footer("office").contains("previous results"));
        assert!(report.start(Job::Checking, false).is_some());
    }
    #[test]
    fn an_obsolete_result_cannot_overwrite_a_newer_check() {
        let mut report = MachineReport::default();
        let old = report.start(Job::Checking, true).unwrap();
        assert!(report.finish(old, Ok(serde_json::json!({"runtime":true})), None));
        let newer = report.start(Job::Checking, true).unwrap();
        assert!(!report.finish(old, Ok(serde_json::json!({"runtime":false})), None));
        assert_eq!(report.data["runtime"], true);
        assert!(report.job.is_some());
        assert!(report.finish(newer, Ok(serde_json::json!({"runtime":false})), None));
        assert_eq!(report.data["runtime"], false);
    }
}
