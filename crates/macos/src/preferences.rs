//! Main-thread settings controller. Agent CLIs and SSH run in an isolated
//! child process. A result always belongs to the machine that requested it.
//! The window, sidebar and scroll view stay in place while the page is shown.
//! A redraw replaces the page body, or only the phone card.
use super::*;
use crate::i18n::{t, tf};
use objc2_app_kit::{NSPasteboard, NSPasteboardTypeString};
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

#[derive(Clone, Copy, PartialEq, Debug)]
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
/// The fixed content width and the smallest height. Every page is laid out for this width.
const MIN_SIZE: (f64, f64) = (784., 572.);
#[derive(Clone)]
enum Action {
    Show(Page),
    /// Open the details of one integration on this Mac. Guided Setup covers this Mac only.
    SetUp(&'static str),
    Login,
    LoginSettings,
    /// Open the list where macOS keeps the permission to control other apps.
    Automation,
    Flag(&'static str),
    Add,
    PickAlias,
    Remove(String),
    Edit(String),
    /// Check one machine in place. The page stays where it is.
    Test(String),
    /// Select one machine and show its integrations.
    Manage(String),
    Select,
    Inspect,
    Install(&'static str, bool),
    /// Run one installer component on a named machine from the Machines page.
    MachineInstall(String, &'static str),
    SavePort,
    SaveAdvanced,
    RestoreAdvancedDefaults,
    /// Replace an edited field with the value the file holds now.
    Revert(&'static str),
    Protect,
    /// Let agents send messages to each other, or stop them.
    AgentMessages,
    ShareAtLaunch,
    /// Turn one plan meter of this Mac on or off.
    Track(rc_troll_usage::Provider),
    Language,
    Server(server::Action),
    CopyReport,
    Logs,
    File,
    Finish,
}

/// Which part of the window owns a control. A part is rebuilt alone, and only
/// its own actions are dropped, so tags of the other parts stay valid.
#[derive(Clone, Copy, PartialEq, Debug)]
enum Region {
    Chrome,
    Body,
    Live,
}

fn open_automation() -> Result<(), String> {
    const PANE: &str = "x-apple.systempreferences:com.apple.preference.security?Privacy_Automation";
    let status = std::process::Command::new("/usr/bin/open")
        .arg(PANE)
        .status()
        .map_err(|error| error.to_string())?;
    if status.success() {
        return Ok(());
    }
    Err(format!("open exited with {status}."))
}

fn ns(s: &str) -> Retained<NSString> {
    NSString::from_str(s)
}
pub(super) fn language_preference() -> String {
    NSUserDefaults::standardUserDefaults()
        .stringForKey(&ns("language"))
        .map(|value| value.to_string())
        .unwrap_or_else(|| "system".into())
}
pub(super) fn set_language_preference(value: &str) {
    // SAFETY: The key and value are live Foundation strings on the main thread.
    unsafe {
        NSUserDefaults::standardUserDefaults().setObject_forKey(Some(&ns(value)), &ns("language"));
    }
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
    alert.addButtonWithTitle(&ns(t("Cancel")));
    alert.runModal() == NSAlertFirstButtonReturn
}
/// Ask for one line of text. `None` when the person cancels.
fn ask(m: MainThreadMarker, title: &str, body: &str, value: &str) -> Option<String> {
    let alert = NSAlert::new(m);
    alert.setMessageText(&ns(title));
    alert.setInformativeText(&ns(body));
    alert.addButtonWithTitle(&ns(t("Save")));
    alert.addButtonWithTitle(&ns(t("Cancel")));
    let field = NSTextField::textFieldWithString(&ns(value), m);
    field.setFrame(rect(0., 0., 300., 24.));
    alert.setAccessoryView(Some(&field));
    (alert.runModal() == NSAlertFirstButtonReturn)
        .then(|| field.stringValue().to_string().trim().to_owned())
}

impl Page {
    fn uses_report(self) -> bool {
        matches!(
            self,
            Welcome | Diagnostics | Integrations | Details(_) | Machines
        )
    }
    /// Pages that draw the listener snapshot in their body, not only in the sidebar.
    fn uses_server(self) -> bool {
        matches!(self, Phone | Advanced | Diagnostics)
    }
}
#[derive(Clone, Copy, PartialEq, Debug)]
enum Job {
    Checking,
    Installing,
}

/// Keyed by the configured machine name. Each check gets a token, and the report
/// remembers the SSH target it was made for, so a late result from an earlier
/// check, or for an earlier target, cannot overwrite the current one.
#[derive(Default, Clone)]
struct MachineReport {
    data: Value,
    job: Option<Job>,
    token: u64,
    target: String,
    last_success: Option<Instant>,
    message: String,
    failed: bool,
}
static NEXT_TOKEN: AtomicU64 = AtomicU64::new(1);

/// The plan meters of this Mac from the last `rc-troll usage` run. Settings
/// reads every provider, tracked or not, so it can show which tools work.
#[derive(Default, Clone)]
struct UsageReport {
    readings: Vec<rc_troll_usage::Reading>,
    checking: bool,
    finished: Option<Instant>,
    error: String,
}
impl UsageReport {
    /// Claim the next run. A fresh result is reused unless the owner asked again.
    fn start(&mut self, force: bool) -> bool {
        let fresh = self
            .finished
            .is_some_and(|t| t.elapsed() < Duration::from_secs(30));
        if self.checking || (fresh && !force) {
            return false;
        }
        self.checking = true;
        true
    }
    /// A failed run keeps the previous readings and says why beside them.
    fn finish(&mut self, result: Result<Vec<rc_troll_usage::Reading>, String>) {
        self.checking = false;
        self.finished = Some(Instant::now());
        match result {
            Ok(readings) => {
                self.readings = readings;
                self.error.clear();
            }
            Err(reason) => self.error = reason,
        }
    }
    fn note(&self) -> String {
        if self.checking {
            return t("Reading…").into();
        }
        if !self.error.is_empty() {
            return self.error.clone();
        }
        self.readings
            .first()
            .map(|r| tf("Read at {time}", &[("time", &layout::clock(r.read_at))]))
            .unwrap_or_default()
    }
}
/// `rc-troll usage --json` for this Mac. The child reads the default profile,
/// even when an agent shell started the app with its own.
fn usage_command(program: std::path::PathBuf) -> std::process::Command {
    let mut cmd = std::process::Command::new(program);
    cmd.args(["usage", "--json"]);
    for name in rc_troll_usage::SESSION_VARIABLES {
        cmd.env_remove(name);
    }
    cmd
}

/// Run `rc-troll usage --json` for this Mac in a child process.
fn run_usage() -> Result<Vec<rc_troll_usage::Reading>, String> {
    let mut cmd = usage_command(std::env::current_exe().map_err(|e| e.to_string())?);
    let limit = Duration::from_secs(state::CHECK_LIMIT_SECS);
    let (status, text) = run_with_deadline(&mut cmd, Some(limit))?;
    if !status.success() {
        return Err(tf(
            "Reading plan usage failed ({status}).",
            &[("status", &status.to_string())],
        ));
    }
    serde_json::from_str(&text).map_err(|e| {
        tf(
            "Unreadable plan usage: {error}",
            &[("error", &e.to_string())],
        )
    })
}
/// Start a job for one machine. A report made for another SSH target is dropped first.
fn start_report(
    reports: &mut HashMap<String, MachineReport>,
    key: &str,
    target: &str,
    job: Job,
    force: bool,
) -> Option<u64> {
    let report = reports.entry(key.to_owned()).or_default();
    if report.target != target {
        *report = MachineReport {
            target: target.to_owned(),
            ..Default::default()
        };
    }
    report.start(job, force)
}
/// Apply a finished job. It lands only on the machine and target that started it,
/// and only while its token is current. An edit or removal drops the report, so
/// a result for the old machine finds nothing to change.
fn apply_report(
    reports: &mut HashMap<String, MachineReport>,
    key: &str,
    target: &str,
    token: u64,
    result: Result<Value, String>,
    component: Option<&str>,
) -> bool {
    match reports.get_mut(key) {
        Some(report) if report.target == target => report.finish(token, result, component),
        _ => false,
    }
}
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
            return Err(tf(
                "The check timed out after {seconds} seconds. Choose Check Again to retry.",
                &[("seconds", &state::CHECK_LIMIT_SECS.to_string())],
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
                        t("Previous plugin retained. Review the new plugin in Codex /hooks, then choose Finish Migration.")
                    }
                    Some("codex") => {
                        t("Installed. Review the plugin in /hooks in each Codex profile.")
                    }
                    Some("claude") => {
                        t("Installed. Run /reload-plugins in Claude Code or open a new session.")
                    }
                    Some("pi") => pi_reload(),
                    Some(_) => t("Installation verified."),
                    None => "",
                }
                .to_owned()
            }
            Err(reason) if self.last_success.is_some() => {
                tf("Showing previous results. {reason}", &[("reason", &reason)])
            }
            Err(reason) => reason,
        };
        true
    }
    fn can_install(&self) -> bool {
        self.job.is_none() && !self.failed && !self.data.is_null()
    }
    fn footer(&self, host: &str) -> String {
        let host = if host.is_empty() { t("this Mac") } else { host };
        match self.job {
            Some(Job::Checking) => tf("Checking {host} in the background…", &[("host", host)]),
            Some(Job::Installing) => tf("Updating {host}…", &[("host", host)]),
            None if !self.message.is_empty() => self.message.clone(),
            None => self.data["checkedAt"]
                .as_i64()
                .map(|ts| tf("Checked at {time}.", &[("time", &layout::clock(ts))]))
                .unwrap_or_default(),
        }
    }
}

/// A text field and the value it was drawn with. The field is edited only when
/// its text differs from that value.
pub(super) struct Field {
    control: Retained<NSTextField>,
    baseline: String,
}

/// The parts of the window that survive a redraw of the page body.
struct Chrome {
    page: Page,
    scroll: Retained<NSScrollView>,
    title: Retained<NSTextField>,
    footer: Retained<NSTextField>,
    status: Retained<view::ListView>,
}

/// The phone card. A poll updates its texts in place and rebuilds it only
/// when the drawn content changes.
#[derive(Default)]
struct Live {
    view: Option<Retained<view::ListView>>,
    /// The page body that holds the card.
    parent: Option<Retained<view::ListView>>,
    top: f64,
    /// The phone state the card was drawn from, without device ages.
    digest: Value,
    note: Option<Retained<NSTextField>>,
    rows: HashMap<String, Retained<NSTextField>>,
}

/// The configured value a field shows, as text. The same text is the field's baseline.
fn field_value(config: &rc_troll_config::Config, key: &str) -> Option<String> {
    match key {
        "port" => Some(config.server.port.to_string()),
        "discovery" => Some(config.agents.discovery_ttl.to_string()),
        "idle" => Some(config.agents.transcript_idle_interval.to_string()),
        _ => None,
    }
}

/// Host aliases from an SSH config file. Patterns and negations are not hosts.
fn ssh_aliases(text: &str) -> Vec<String> {
    let mut aliases = Vec::new();
    for line in text.lines() {
        let mut words = line.split_whitespace();
        if !words
            .next()
            .is_some_and(|word| word.eq_ignore_ascii_case("host"))
        {
            continue;
        }
        for alias in words {
            let pattern = alias.contains(['*', '?', '!']);
            if !pattern
                && rc_troll_config::valid_alias(alias)
                && !aliases.iter().any(|a| a == alias)
            {
                aliases.push(alias.to_owned());
            }
        }
    }
    aliases
}

pub(super) struct Window {
    pub(super) window: Retained<NSWindow>,
    page: Cell<Page>,
    actions: RefCell<HashMap<isize, (Region, Action)>>,
    next_tag: Cell<isize>,
    fields: RefCell<HashMap<&'static str, Field>>,
    /// Edited fields whose file value changed while they were edited.
    conflicts: RefCell<HashMap<&'static str, String>>,
    /// Validation messages shown next to their field.
    field_errors: RefCell<HashMap<&'static str, String>>,
    chrome: RefCell<Option<Chrome>>,
    live: RefCell<Live>,
    editor: RefCell<Option<Editor>>,
    message: RefCell<String>,
    /// The server action that runs now, as a sentence for the footer.
    pending: RefCell<Option<String>>,
    machine: RefCell<String>,
    reports: RefCell<HashMap<String, MachineReport>>,
    usage: RefCell<UsageReport>,
    phone: RefCell<Value>,
    refuse: Cell<bool>,
    /// When the port was last saved in this app run. `None` until the first save.
    port_save: Cell<Option<Instant>>,
    /// True while a refresh chain for Web & Phone is scheduled.
    polling: Cell<bool>,
    /// True while the pairing countdown timer runs.
    ticking: Cell<bool>,
    /// Where SSH aliases are read. The harness points it at a fixture.
    ssh_config: RefCell<Option<std::path::PathBuf>>,
    /// Setup records in check mode. A check never writes the user's defaults.
    check_flags: RefCell<HashMap<&'static str, bool>>,
    /// The last diagnostic report. A check reads it here instead of the pasteboard.
    copied: RefCell<String>,
    /// How often the page body and the phone card were built. The harness reads them.
    body_builds: Cell<u32>,
    live_builds: Cell<u32>,
}
impl Window {
    fn new(m: MainThreadMarker) -> Self {
        // SAFETY: The new window is retained by Window and closed only on the main thread.
        let window = unsafe {
            NSWindow::initWithContentRect_styleMask_backing_defer(
                NSWindow::alloc(m),
                rect(0., 0., MIN_SIZE.0, MIN_SIZE.1),
                NSWindowStyleMask::Titled
                    | NSWindowStyleMask::Closable
                    | NSWindowStyleMask::Miniaturizable
                    | NSWindowStyleMask::Resizable
                    | NSWindowStyleMask::FullSizeContentView,
                NSBackingStoreType::Buffered,
                false,
            )
        };
        // SAFETY: The retained window lives with the controller across close/reopen.
        unsafe {
            window.setReleasedWhenClosed(false);
        }
        // The width is fixed: the pages are laid out for it. Only the height grows.
        window.setContentMinSize(NSSize::new(MIN_SIZE.0, MIN_SIZE.1));
        window.setContentMaxSize(NSSize::new(MIN_SIZE.0, f64::MAX));
        window.setTitle(&ns(t("Remote Come Troll Settings")));
        window.setTitleVisibility(NSWindowTitleVisibility::Hidden);
        window.setTitlebarAppearsTransparent(true);
        window.setMovableByWindowBackground(true);
        window.center();
        observe(Some(&window), Notice::Closed);
        observe(None, Notice::Active);
        Self {
            window,
            page: Cell::new(General),
            actions: Default::default(),
            next_tag: Cell::new(1),
            fields: Default::default(),
            conflicts: Default::default(),
            field_errors: Default::default(),
            chrome: Default::default(),
            live: Default::default(),
            editor: Default::default(),
            message: Default::default(),
            pending: Default::default(),
            machine: Default::default(),
            reports: Default::default(),
            usage: Default::default(),
            phone: Default::default(),
            refuse: Cell::new(true),
            port_save: Cell::new(None),
            polling: Cell::new(false),
            ticking: Cell::new(false),
            ssh_config: Default::default(),
            check_flags: Default::default(),
            copied: Default::default(),
            body_builds: Cell::new(0),
            live_builds: Cell::new(0),
        }
    }
    fn current(&self) -> MachineReport {
        self.report(&self.machine.borrow())
    }
    fn report(&self, key: &str) -> MachineReport {
        self.reports.borrow().get(key).cloned().unwrap_or_default()
    }
    fn text(&self, key: &str) -> String {
        self.fields
            .borrow()
            .get(key)
            .map(|f| f.control.stringValue().to_string().trim().to_owned())
            .unwrap_or_default()
    }
    fn save(&self, edit: Edit<'_>) -> Result<(), String> {
        self.editor
            .borrow_mut()
            .as_mut()
            .ok_or_else(|| t("Fix the configuration file before editing.").to_owned())?
            .save(edit)?;
        self.message.replace(t("Saved.").into());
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
    /// The SSH target of a configured machine. Empty for this Mac. `None` when unknown.
    fn target_of(&self, key: &str) -> Option<String> {
        if key.is_empty() {
            return Some(String::new());
        }
        self.machines()
            .into_iter()
            .find(|(name, _)| name == key)
            .map(|(_, ssh)| ssh)
    }
    fn tag(&self, region: Region, action: Action) -> isize {
        let tag = self.next_tag.get();
        self.next_tag.set(tag + 1);
        self.actions.borrow_mut().insert(tag, (region, action));
        tag
    }
    /// Drop the actions of the given parts before they are rebuilt.
    fn forget(&self, regions: &[Region]) {
        self.actions
            .borrow_mut()
            .retain(|_, (region, _)| !regions.contains(region));
    }
    fn has_action(&self, test: impl Fn(&Action) -> bool) -> bool {
        self.actions.borrow().values().any(|(_, a)| test(a))
    }
    fn tag_of(&self, test: impl Fn(&Action) -> bool) -> Option<isize> {
        self.actions
            .borrow()
            .iter()
            .find(|(_, (_, a))| test(a))
            .map(|(tag, _)| *tag)
    }
    fn ssh_aliases(&self) -> Vec<String> {
        let path = self.ssh_config.borrow().clone().or_else(|| {
            std::env::var_os("HOME").map(|home| std::path::Path::new(&home).join(".ssh/config"))
        });
        let text = path
            .and_then(|p| std::fs::read_to_string(p).ok())
            .unwrap_or_default();
        let configured = self.machines();
        ssh_aliases(&text)
            .into_iter()
            .filter(|alias| {
                !configured
                    .iter()
                    .any(|(name, ssh)| name == alias || ssh == alias)
            })
            .collect()
    }
    /// The configured file value of every field, keyed like the fields.
    fn file_values(&self) -> HashMap<&'static str, String> {
        let editor = self.editor.borrow();
        let Some(editor) = editor.as_ref() else {
            return HashMap::new();
        };
        ["port", "discovery", "idle"]
            .into_iter()
            .filter_map(|key| field_value(&editor.config, key).map(|v| (key, v)))
            .collect()
    }
}

#[derive(Clone, Copy)]
enum Notice {
    Closed,
    Active,
}
/// Register a window or application notification. The notification center keeps
/// the observer for the life of the app, as the Settings window lives that long.
fn observe(window: Option<&NSWindow>, notice: Notice) {
    // SAFETY: AppKit defines these notification names for the life of the process.
    let name = unsafe {
        match notice {
            Notice::Closed => NSWindowWillCloseNotification,
            Notice::Active => objc2_app_kit::NSApplicationDidBecomeActiveNotification,
        }
    };
    let block = RcBlock::new(move |_: NonNull<NSNotification>| match notice {
        Notice::Closed => {
            // Closing Settings returns the app to accessory mode at once, unless the
            // console window is still open.
            if let Some(mtm) = MainThreadMarker::new() {
                let policy = if crate::console_window_visible() {
                    NSApplicationActivationPolicy::Regular
                } else {
                    NSApplicationActivationPolicy::Accessory
                };
                NSApplication::sharedApplication(mtm).setActivationPolicy(policy);
            }
            on_main(|c| c.settings_closed());
        }
        Notice::Active => on_main(|c| c.app_activated()),
    });
    let object = window.map(|w| -> &objc2::runtime::AnyObject { w.as_ref() });
    // SAFETY: The observer runs on the main thread, where the block reads no shared state.
    let _observer = unsafe {
        NSNotificationCenter::defaultCenter().addObserverForName_object_queue_usingBlock(
            Some(name),
            object,
            None,
            &block,
        )
    };
}
impl Controller {
    fn prefs(&self) -> &Window {
        self.state().prefs.get_or_init(|| Window::new(self.mtm()))
    }
    fn visible_prefs(&self) -> Option<&Window> {
        self.state().prefs.get().filter(|w| w.window.isVisible())
    }
    pub(super) fn settings_error(&self, error: &str) -> bool {
        let Some(w) = self.visible_prefs() else {
            return false;
        };
        w.pending.take();
        w.message.replace(error.into());
        self.redraw_keeping_edits();
        true
    }
    /// A server action ended. Its progress text goes away; a failure arrives next as an error.
    pub(super) fn server_action_done(&self, _failed: bool) {
        let Some(w) = self.visible_prefs() else {
            return;
        };
        if w.pending.take().is_some() {
            self.redraw_live_or_body();
        }
    }
    pub(super) fn server_updated(&self, snapshot: server::Snapshot, phone: Option<Value>) {
        let previous = self.state().server_view.replace(Some(snapshot.clone()));
        let changed = previous.as_ref() != Some(&snapshot);
        let owned = snapshot.status == server::Status::Owned;
        let Some(w) = self.state().prefs.get() else {
            return;
        };
        let visible = w.window.isVisible();
        if !owned || !visible {
            w.phone.take();
        } else if let Some(phone) = phone {
            w.phone.replace(phone);
        }
        if !visible {
            return;
        }
        let page = w.page.get();
        // AppKit may focus the first text field as soon as the window opens.
        // Never suppress a live server update on account of keyboard focus.
        if changed && page.uses_server() {
            self.redraw_keeping_edits();
        } else if page == Phone {
            self.update_live();
        } else {
            self.refresh_status();
        }
    }
    /// Redraw the page body. Edited text, focus, selection and the scroll offset survive.
    /// An untouched field shows the configured value.
    pub(super) fn redraw_keeping_edits(&self) {
        let w = self.prefs();
        let same_page = w.chrome.borrow().as_ref().map(|c| c.page) == Some(w.page.get());
        if !same_page {
            self.draw_page();
            return;
        }
        let edits = w
            .fields
            .borrow()
            .iter()
            .filter_map(|(&key, field)| {
                let editor = field.control.currentEditor();
                let value = editor
                    .as_ref()
                    .map_or_else(|| field.control.stringValue(), |e| e.string())
                    .to_string();
                // The shared field editor mutates its backing string on focus changes.
                let selection = editor.map(|e| e.selectedRange());
                (value != field.baseline || selection.is_some()).then_some((key, value, selection))
            })
            .collect::<Vec<_>>();
        let origin = w
            .chrome
            .borrow()
            .as_ref()
            .map(|c| c.scroll.contentView().bounds().origin);
        Layout::body(self, w);
        for (key, value, selection) in edits {
            let Some(field) = w.fields.borrow().get(key).map(|f| f.control.clone()) else {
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
        if let Some(origin) = origin {
            self.scroll_to(origin);
        }
        self.refresh_status();
    }
    /// Restore a scroll offset, clamped to the new document height.
    fn scroll_to(&self, origin: NSPoint) {
        let w = self.prefs();
        let chrome = w.chrome.borrow();
        let Some(chrome) = chrome.as_ref() else {
            return;
        };
        let clip = chrome.scroll.contentView();
        let document = chrome
            .scroll
            .documentView()
            .map_or(0., |d| d.frame().size.height);
        let limit = (document - clip.bounds().size.height).max(0.);
        clip.scrollToPoint(NSPoint::new(0., origin.y.clamp(0., limit)));
        chrome.scroll.reflectScrolledClipView(&clip);
    }
    /// Draw a new page: sidebar selection, title and body. The scroll offset starts at the top.
    fn draw_page(&self) {
        let w = self.prefs();
        w.forget(&[Region::Chrome, Region::Body, Region::Live]);
        w.fields.borrow_mut().clear();
        Layout::chrome(self, w);
        Layout::body(self, w);
        self.refresh_status();
    }
    /// Kept for the harness and older callers: redraw what the current page needs.
    fn draw_settings(&self) {
        self.redraw_keeping_edits();
    }
    /// The sidebar status and the footer, set in place.
    fn refresh_status(&self) {
        Layout::status(self, self.prefs());
    }
    /// Rebuild the phone card when what it draws changed. Otherwise set its texts in place.
    fn update_live(&self) {
        let w = self.prefs();
        let digest = state::phone_digest(&w.phone.borrow());
        let drawn = w.live.borrow().view.is_some();
        if drawn && Layout::live_digest(self, w) == digest {
            Layout::live_texts(self, w);
        } else {
            self.redraw_live_or_body();
        }
        self.refresh_status();
        self.keep_countdown();
    }
    fn redraw_live_or_body(&self) {
        let w = self.prefs();
        if w.page.get() == Phone && w.live.borrow().view.is_some() {
            Layout::live(self, w);
            self.refresh_status();
        } else {
            self.redraw_keeping_edits();
        }
    }
    /// Read the listener every few seconds while Web & Phone is open. The chain stops
    /// when Settings closes or shows another page, so nothing polls in the background.
    fn keep_phone_live(&self) {
        if !self.prefs().polling.replace(true) {
            Self::refresh_phone_later();
        }
    }
    fn refresh_phone_later() {
        std::thread::spawn(|| {
            std::thread::sleep(Duration::from_secs(5));
            on_main(|c| {
                let w = c.prefs();
                if !w.window.isVisible() || w.page.get() != Phone {
                    w.polling.set(false);
                    return;
                }
                c.server_action(server::Action::Inspect);
                Self::refresh_phone_later();
            });
        });
    }
    /// Count down a live pairing code each second. The QR code goes away when the
    /// code expires, so a stale code is never shown.
    fn keep_countdown(&self) {
        let w = self.prefs();
        let live = state::live_uri(&w.phone.borrow(), now() as u64).is_some();
        if live && !w.ticking.replace(true) {
            Self::tick_later();
        }
    }
    fn tick_later() {
        std::thread::spawn(|| {
            std::thread::sleep(Duration::from_secs(1));
            on_main(|c| {
                let w = c.prefs();
                let live = state::live_uri(&w.phone.borrow(), now() as u64).is_some();
                if !w.window.isVisible() || w.page.get() != Phone {
                    w.ticking.set(false);
                    return;
                }
                if !live {
                    w.ticking.set(false);
                    c.redraw_live_or_body();
                    return;
                }
                Layout::live_texts(c, w);
                Self::tick_later();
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
                    if c.visible_prefs().is_none() {
                        return;
                    }
                    if inspect {
                        c.server_action(server::Action::Inspect);
                    }
                    c.refresh_status();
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
    fn open_editor(&self) {
        let w = self.prefs();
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
    }
    pub(super) fn present(&self, page: Page) {
        self.close();
        let w = self.prefs();
        w.message.borrow_mut().clear();
        w.conflicts.borrow_mut().clear();
        w.field_errors.borrow_mut().clear();
        self.open_editor();
        if w.target_of(&w.machine.borrow()).is_none() {
            w.machine.take();
        }
        if !w.window.isVisible() {
            w.phone.take();
        }
        w.page.set(page);
        self.draw_page();
        // Open Settings is a regular app, so Cmd+Tab lists it and the Dock shows it.
        let app = NSApplication::sharedApplication(self.mtm());
        app.setActivationPolicy(NSApplicationActivationPolicy::Regular);
        app.activate();
        w.window.makeKeyAndOrderFront(None);
        self.server_action(server::Action::Inspect);
        if page == Phone {
            self.keep_phone_live();
        }
        // Guided Setup always reads this Mac. The machine chosen elsewhere stays chosen.
        if page == Welcome {
            self.inspect(String::new(), None, false);
        } else if matches!(page, Integrations | Diagnostics) {
            self.inspect(w.machine.borrow().clone(), None, false);
        }
    }
    /// The file changed outside Settings. Reopen the editor, merge every field by
    /// its baseline, and redraw. A save of this window is ignored here.
    pub(super) fn config_changed(&self) {
        let Some(w) = self.visible_prefs() else {
            return;
        };
        let stale = w
            .editor
            .borrow()
            .as_ref()
            .is_none_or(Editor::changed_on_disk);
        if !stale {
            return;
        }
        let editor = match Editor::open(self.state().config.as_deref()) {
            Ok(editor) => editor,
            Err(error) => {
                w.message.replace(error);
                self.refresh_status();
                return;
            }
        };
        w.refuse.set(editor.config.safety.refuse_on_prompt);
        let values = editor.config.clone();
        w.editor.replace(Some(editor));
        self.merge_fields(&values);
        if w.target_of(&w.machine.borrow()).is_none() {
            w.machine.take();
        }
        self.redraw_keeping_edits();
    }
    fn merge_fields(&self, config: &rc_troll_config::Config) {
        let w = self.prefs();
        let mut fields = w.fields.borrow_mut();
        let mut conflicts = w.conflicts.borrow_mut();
        for (key, field) in fields.iter_mut() {
            let Some(file) = field_value(config, key) else {
                continue;
            };
            let current = field.control.stringValue().to_string();
            let merge = state::merge_field(&field.baseline, &current, &file);
            if merge.text != current {
                field.control.setStringValue(&ns(&merge.text));
            }
            field.baseline = merge.baseline;
            match merge.conflict {
                Some(value) => conflicts.insert(key, value),
                None if merge.text == file => conflicts.remove(key),
                None => None,
            };
        }
    }
    /// The worker's configuration notice changed. The footer shows it at once.
    pub(super) fn settings_config_notice(&self) {
        if self.visible_prefs().is_some() {
            self.refresh_status();
        }
    }
    /// A system change, such as a login item approval, shows when the app comes back.
    fn app_activated(&self) {
        if let Some(w) = self.visible_prefs()
            && w.page.get() == General
        {
            self.redraw_keeping_edits();
        }
    }
    /// Closing Guided Setup before Done records a dismissal, not a completion.
    fn settings_closed(&self) {
        let w = self.prefs();
        if w.page.get() == Welcome && !self.setup_flag("onboarded") {
            self.record_setup("setupDismissed", true);
        }
    }
    fn setup_flag(&self, key: &'static str) -> bool {
        if self.state().check_mode {
            return self.prefs().check_flags.borrow().get(key) == Some(&true);
        }
        flag(key)
    }
    fn record_setup(&self, key: &'static str, value: bool) {
        if self.state().check_mode {
            self.prefs().check_flags.borrow_mut().insert(key, value);
        } else {
            set_flag(key, value);
        }
    }
    /// Check or install on one machine. The key is the configured name, and the
    /// SSH target is read now, so the result is tied to both.
    fn inspect(&self, key: String, install: Option<(&'static str, bool)>, force: bool) {
        let w = self.prefs();
        // The key is the configured name. The SSH target is only the transport.
        let Some(target) = w.target_of(&key) else {
            return;
        };
        if key.is_empty() && install.is_none() && w.page.get() == Integrations {
            self.check_usage(force);
        }
        let job = if install.is_some() {
            Job::Installing
        } else {
            Job::Checking
        };
        let Some(token) = start_report(&mut w.reports.borrow_mut(), &key, &target, job, force)
        else {
            return;
        };
        self.report_changed(&key);
        std::thread::spawn(move || {
            let result = run_setup(&target, install);
            on_main(move |c| {
                let applied = apply_report(
                    &mut c.prefs().reports.borrow_mut(),
                    &key,
                    &target,
                    token,
                    result,
                    install.map(|v| v.0),
                );
                if applied {
                    c.report_changed(&key);
                }
            })
        });
    }
    /// Read this Mac's plan meters in the background. A check run never starts
    /// the tools: it draws fixture readings only.
    fn check_usage(&self, force: bool) {
        if self.state().check_mode || !self.prefs().usage.borrow_mut().start(force) {
            return;
        }
        self.report_changed("");
        std::thread::spawn(move || {
            let result = run_usage();
            on_main(move |c| {
                c.prefs().usage.borrow_mut().finish(result);
                c.report_changed("");
            })
        });
    }
    /// Redraw when the page shows this machine's report.
    fn report_changed(&self, key: &str) {
        let Some(w) = self.visible_prefs() else {
            return;
        };
        let page = w.page.get();
        let shown = match page {
            Machines => true,
            Welcome => key.is_empty(),
            _ => page.uses_report() && key == *w.machine.borrow(),
        };
        if shown {
            self.redraw_keeping_edits();
        }
    }
    pub(super) fn handle_setting(&self, sender: &NSControl) {
        let w = self.prefs();
        let action = w
            .actions
            .borrow()
            .get(&sender.tag())
            .map(|(_, a)| a.clone());
        let Some(action) = action else {
            return;
        };
        w.message.borrow_mut().clear();
        if let Action::Show(page) = action {
            self.present(page);
            return;
        }
        if let Action::SetUp(name) = action {
            w.machine.take();
            self.present(Details(name));
            return;
        }
        let language = matches!(action, Action::Language);
        if let Err(message) = self.perform_setting(action, sender) {
            w.message.replace(message);
            // A save refused because the file changed on disk reloads the editor at once.
            self.config_changed();
        }
        if language {
            NSApplication::sharedApplication(self.mtm())
                .setMainMenu(Some(&crate::main_menu(self.mtm())));
            self.draw_page();
            if let Some(snapshot) = self.state().snapshot.borrow().as_ref() {
                self.update_icon(snapshot.working(), snapshot.attention);
            }
            self.draw();
        } else if w.window.isVisible() {
            self.redraw_keeping_edits();
        }
    }
    fn perform_setting(&self, action: Action, sender: &NSControl) -> Result<(), String> {
        let w = self.prefs();
        match action {
            Action::Show(page) => self.present(page),
            Action::SetUp(name) => {
                w.machine.take();
                self.present(Details(name));
            }
            Action::Finish => {
                self.record_setup("onboarded", true);
                self.record_setup("setupDismissed", false);
                w.window.close();
            }
            Action::Login => login::toggle()?,
            Action::LoginSettings => login::open_settings(),
            Action::Automation => open_automation()?,
            Action::Protect => self.toggle_protection()?,
            Action::Flag(key) => {
                set_flag(key, !flag(key));
                if key == "hideBadge"
                    && let Some(snapshot) = self.state().snapshot.borrow().as_ref()
                {
                    self.update_icon(snapshot.working(), snapshot.attention);
                }
            }
            Action::Language => {
                let index = sender
                    .downcast_ref::<NSSegmentedControl>()
                    .map(|control| control.selectedSegment())
                    .unwrap_or(0);
                let preference = match index {
                    1 => "en",
                    2 => "zh-TW",
                    _ => "system",
                };
                crate::i18n::set_preference(preference);
            }
            Action::Add => {
                let alias = w.text("alias");
                w.save(Edit::Add(&alias))?;
                if let Some(field) = w.fields.borrow_mut().get_mut("alias") {
                    field.control.setStringValue(&ns(""));
                }
            }
            Action::PickAlias => {
                let picker = sender
                    .downcast_ref::<NSPopUpButton>()
                    .ok_or_else(|| t("Choose an SSH alias.").to_owned())?;
                if picker.indexOfSelectedItem() > 0
                    && let Some(title) = picker.titleOfSelectedItem()
                    && let Some(field) = w.fields.borrow().get("alias")
                {
                    field.control.setStringValue(&title);
                }
            }
            Action::Remove(name) => self.remove_machine(&name)?,
            Action::Edit(name) => self.edit_machine(&name)?,
            Action::Test(name) => self.inspect(name, None, true),
            Action::Manage(name) => {
                w.machine.replace(name.clone());
                w.page.set(Integrations);
                self.inspect(name, None, false);
            }
            Action::Select => {
                let index = if let Some(segments) = sender.downcast_ref::<NSSegmentedControl>() {
                    segments.selectedSegment()
                } else if let Some(picker) = sender.downcast_ref::<NSPopUpButton>() {
                    picker.indexOfSelectedItem()
                } else {
                    return Err(t("Choose a machine.").into());
                };
                let key = w
                    .machines()
                    .get(index.wrapping_sub(1) as usize)
                    .map(|v| v.0.clone())
                    .unwrap_or_default();
                w.machine.replace(key.clone());
                self.inspect(key, None, false);
            }
            Action::Inspect => self.inspect(w.machine.borrow().clone(), None, true),
            Action::Install(name, migrate) => {
                let key = w.machine.borrow().clone();
                self.install(key, name, migrate);
            }
            Action::MachineInstall(key, name) => self.install(key, name, false),
            Action::SavePort => self.save_port()?,
            Action::SaveAdvanced => self.save_advanced()?,
            Action::RestoreAdvancedDefaults => {
                let defaults = rc_troll_config::Config::default().agents;
                w.save(Edit::Advanced {
                    discovery: defaults.discovery_ttl,
                    idle: defaults.transcript_idle_interval,
                    refuse: w.refuse.get(),
                })?;
                // Saved values become the baselines, so the fields show the defaults.
                self.discard_edits(&["discovery", "idle"]);
            }
            Action::Revert(key) => self.discard_edits(&[key]),
            Action::Track(provider) => {
                let on = w
                    .editor
                    .borrow()
                    .as_ref()
                    .is_some_and(|e| e.config.usage.providers.contains(&provider));
                w.save(Edit::Track { provider, on: !on })?;
            }
            Action::AgentMessages => {
                let on = w
                    .editor
                    .borrow()
                    .as_ref()
                    .is_some_and(|e| e.config.agent_messages.enabled);
                w.save(Edit::AgentMessages(!on))?;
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
                if let Some(progress) = state::progress_for(&action) {
                    w.pending.replace(Some(progress.into()));
                }
                self.server_action(action);
            }
            Action::CopyReport => self.copy_report(),
            Action::File => open_config_file(self.state().config.as_deref())?,
            Action::Logs => self.open_logs(sel!(openLogs:), self),
        }
        Ok(())
    }
    /// Weakening the guard needs confirmation. The change saves at once, not with Apply Changes.
    fn toggle_protection(&self) -> Result<(), String> {
        let w = self.prefs();
        let next = !w.refuse.get();
        if !next
            && !confirm(
                self.mtm(),
                t("Allow remote input during confirmations?"),
                t(
                    "A remote device could answer a pending permission or confirmation prompt. Keep protection on unless you need this.",
                ),
                t("Allow Input"),
            )
        {
            return Ok(());
        }
        w.save(Edit::RefuseOnPrompt(next))?;
        w.refuse.set(next);
        Ok(())
    }
    /// Set fields back to the file values and forget their conflicts.
    fn discard_edits(&self, keys: &[&'static str]) {
        let w = self.prefs();
        let values = w.file_values();
        for key in keys {
            w.conflicts.borrow_mut().remove(key);
            w.field_errors.borrow_mut().remove(key);
            if let (Some(field), Some(value)) =
                (w.fields.borrow_mut().get_mut(key), values.get(key))
            {
                field.control.setStringValue(&ns(value));
                field.baseline = value.clone();
            }
        }
    }
    fn save_port(&self) -> Result<(), String> {
        let w = self.prefs();
        w.field_errors.borrow_mut().remove("port");
        let Some(port) = w.text("port").parse::<u16>().ok().filter(|p| *p > 0) else {
            let error = t("Enter a port between 1 and 65535.");
            w.field_errors.borrow_mut().insert("port", error.into());
            return Err(error.into());
        };
        w.save(Edit::Port(port))?;
        w.conflicts.borrow_mut().remove("port");
        // The listener reports the port later. The stage shows that wait, not a success message.
        w.message.borrow_mut().clear();
        w.port_save.set(Some(Instant::now()));
        self.recheck_port_later();
        Ok(())
    }
    fn save_advanced(&self) -> Result<(), String> {
        let w = self.prefs();
        let discovery = state::seconds(&w.text("discovery"), 0.1, t("discovery"));
        let idle = state::seconds(&w.text("idle"), 0.5, t("idle"));
        let mut errors = w.field_errors.borrow_mut();
        errors.remove("discovery");
        errors.remove("idle");
        for (key, result) in [("discovery", &discovery), ("idle", &idle)] {
            if let Err(error) = result {
                errors.insert(key, error.clone());
            }
        }
        drop(errors);
        let (discovery, idle) = (discovery?, idle?);
        w.save(Edit::Advanced {
            discovery,
            idle,
            refuse: w.refuse.get(),
        })?;
        w.conflicts
            .borrow_mut()
            .retain(|k, _| !matches!(*k, "discovery" | "idle"));
        Ok(())
    }
    fn install(&self, key: String, name: &'static str, migrate: bool) {
        let w = self.prefs();
        if !w.report(&key).can_install() {
            return;
        }
        if name == "update" {
            self.inspect(key, Some((name, false)), true);
            return;
        }
        let target = if key.is_empty() { t("this Mac") } else { &key };
        let body = install_scope(name, migrate);
        if confirm(
            self.mtm(),
            &tf(
                "Update {name} on {target}?",
                &[("name", name), ("target", target)],
            ),
            body,
            t("Continue"),
        ) {
            self.inspect(key, Some((name, migrate)), true);
        }
    }
    fn remove_machine(&self, name: &str) -> Result<(), String> {
        let w = self.prefs();
        if !confirm(
            self.mtm(),
            &tf("Remove {name}?", &[("name", name)]),
            t(
                "This removes the machine and its remote overrides from this Mac’s configuration. Files, plugins and the recorder on the other machine stay in place.",
            ),
            t("Remove"),
        ) {
            return Ok(());
        }
        w.save(Edit::Remove(name))?;
        self.forget_machine(name);
        Ok(())
    }
    /// Drop the report, so a check still running for this name cannot apply here.
    fn forget_machine(&self, name: &str) {
        let w = self.prefs();
        w.reports.borrow_mut().remove(name);
        if *w.machine.borrow() == name {
            w.machine.take();
        }
    }
    fn edit_machine(&self, name: &str) -> Result<(), String> {
        let w = self.prefs();
        let current = w
            .target_of(name)
            .ok_or_else(|| t("This machine is no longer configured.").to_owned())?;
        let Some(ssh) = ask(
            self.mtm(),
            &tf("Edit {name}", &[("name", name)]),
            t(
                "Enter the SSH alias or host. The name stays the same. A custom route in the configuration file keeps its own command.",
            ),
            &current,
        ) else {
            return Ok(());
        };
        if ssh == current {
            return Ok(());
        }
        w.save(Edit::Ssh { name, ssh: &ssh })?;
        // The old report describes the old target. A new check starts from nothing.
        w.reports.borrow_mut().remove(name);
        self.inspect(name.to_owned(), None, true);
        Ok(())
    }
    /// Copy a redacted diagnostic report. A check keeps it in memory and leaves
    /// the user's pasteboard alone.
    fn copy_report(&self) {
        let w = self.prefs();
        let text = diagnosis::redact(&Layout::report_text(self, w));
        if !self.state().check_mode {
            let board = NSPasteboard::generalPasteboard();
            board.clearContents();
            // SAFETY: The string type constant is immutable for the life of AppKit.
            board.setString_forType(&ns(&text), unsafe { NSPasteboardTypeString });
        }
        w.copied.replace(text);
        w.message.replace(
            t("Copied a diagnostic report. Tokens, keys, pairing codes and transcript text are left out.")
                .into(),
        );
    }
}

/// A running Pi session loads the recorder only after one of these.
pub(super) fn pi_reload() -> &'static str {
    t("Start a new session, or run /reload in Pi.")
}

/// What an installer component changes, for its confirmation.
fn install_scope(name: &str, migrate: bool) -> &'static str {
    match name {
        "tmux" => t(
            "Back up the tmux configuration, install the shared sidebar and restart its renderer. Regular panes stay open.",
        ),
        "repair" => t(
            "Repair works on the whole machine: it restores the recorder, marketplace and verified missing compatibility files, and restarts an installed sidebar. Agent settings and hook trust stay unchanged.",
        ),
        "runtime" => {
            t("Update the private recorder, stream helper and marketplace on this machine.")
        }
        "codex" if migrate => t(
            "Keep the previous plugin until Codex trusts all replacement hooks. After reviewing /hooks, choose Finish Migration. Existing clients keep their cached plugin.",
        ),
        "pi" => t(
            "Install the native recorder, and add its folder to the packages of Pi. If you turned the recorder off in pi config, this turns it on again. Other packages stay unchanged.",
        ),
        _ if migrate => t(
            "Install the shared plugin in the listed profiles and retire the previous plugin registration. Managed Claude settings hooks will be backed up and removed. Exclude the old Remote Come Troll plugin from any --plugin-dir launcher.",
        ),
        _ => t(
            "Install the native recorder and shared marketplace plugin for the listed profiles. Codex requires a separate hook review.",
        ),
    }
}

/// Run `setup --json` for one machine in a child process.
fn run_setup(target: &str, install: Option<(&'static str, bool)>) -> Result<Value, String> {
    let mut cmd = std::process::Command::new(std::env::current_exe().map_err(|e| e.to_string())?);
    cmd.args(["setup", "--json"]);
    if !target.is_empty() {
        cmd.args(["--remote", target]);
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
    state::report_from_output(status.success(), &status.to_string(), &text)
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

/// Write the whole scroll document, so rows below the fold are seen too.
fn write_document_image(w: &Window, filename: &str) {
    let document = w
        .chrome
        .borrow()
        .as_ref()
        .and_then(|c| c.scroll.documentView());
    if let Some(document) = document {
        write_check_image(&document, filename);
    }
}

/// True when a label or field in the view tree shows the text.
fn shows_text(view: &NSView, needle: &str) -> bool {
    if let Some(field) = view.downcast_ref::<NSTextField>()
        && field.stringValue().to_string().contains(needle)
    {
        return true;
    }
    view.subviews()
        .iter()
        .any(|child| shows_text(&child, needle))
}

fn scroll_offset(w: &Window) -> f64 {
    w.chrome
        .borrow()
        .as_ref()
        .map_or(0., |c| c.scroll.contentView().bounds().origin.y)
}

/// The fixture report of a healthy machine.
fn fixture_report() -> Value {
    serde_json::json!({
        "claude":{"available":true,"profiles":[{"profile":".claude","current":true,"enabled":true},{"profile":".claude-lab","enabled":true,"direct":true}]},
        "codex":{"available":true,"profiles":[{"profile":".codex","current":true,"enabled":true,"reviewed":10,"version":"0.2.0"}],"possibleMiss":true,"sessions":[{"pane":"%1","profile":".codex","session":"71af6e90","health":"recent","lastEvent":now()-4},{"pane":"%3","profile":".codex","session":"42bc50af","health":"gap","lastEvent":now()-720}]},
        "pi":{"available":true,"profiles":[{"profile":".pi","current":true,"enabled":true,"version":"0.2.0","direct":false,"legacy":null}],"possibleMiss":false,"sessions":[]},
        "events":{"claude":now()-6,"codex":now()-4,"pi":now()-5},
        "installedBuild":{"version":"0.1.0","sha256":"359a43956240"},
        "availableBuild":{"version":"0.1.0","sha256":"9afa4f394204"},
        "updateAvailable":true,"marketplace":true, "compatibility":{"terminalClients":1},
        "tmux":{"available":true,"renderers":1,"windows":4},"runtime":true,"version":"0.2.0"
    })
}

/// Give one machine a finished report through the same path a real check uses.
fn fixture_result(w: &Window, key: &str, target: &str, result: Result<Value, String>) {
    let mut reports = w.reports.borrow_mut();
    let token =
        start_report(&mut reports, key, target, Job::Checking, true).expect("fixture check");
    assert!(apply_report(&mut reports, key, target, token, result, None));
}

/// A device row as the server sends it. `lastSeen` is wall time, `seen` an age.
fn fixture_device(index: usize, state: &str, seen: Option<u64>) -> Value {
    let id = format!("{index:02x}").repeat(32);
    let last = seen.map(|s| (now() as u64 - s) * 1000);
    serde_json::json!({"id":id,"state":state,"active":state=="connected","seen":seen,"lastSeen":last,"enrolled":matches!(state,"connected"|"paired")})
}

fn fixture_phone(devices: Vec<Value>, live: bool) -> Value {
    serde_json::json!({
        "running": true,
        "pairState": if live { "live" } else { "none" },
        "pairUri": if live { "remote-come-troll://pair?v=3&ticket=127.0.0.1:8787&port=8787&code=FIXTURE&expires=0" } else { "" },
        "pairExpires": if live { (now() as u64 + 540) * 1000 } else { 0 },
        "pairTtlSeconds": 600,
        "devices": devices
    })
}

fn click(c: &Controller, test: impl Fn(&Action) -> bool) {
    let w = c.prefs();
    let tag = w.tag_of(test).expect("a control for the action");
    let sender = NSButton::new(c.mtm());
    sender.setTag(tag);
    c.handle_setting(&sender);
}

/// Focus a field and type into it through its field editor, as a person would.
fn type_into(w: &Window, key: &str, text: &str, selection: objc2_foundation::NSRange) {
    let field = w.fields.borrow()[key].control.clone();
    assert!(w.window.makeFirstResponder(Some(&field)));
    let editor = field.currentEditor().expect("field editor");
    editor.setString(&ns(text));
    editor.setSelectedRange(selection);
}

fn field_text(w: &Window, key: &str) -> String {
    let field = w.fields.borrow()[key].control.clone();
    field
        .currentEditor()
        .map_or_else(|| field.stringValue(), |e| e.string())
        .to_string()
}

/// Every page of a pass, drawn and captured under one appearance and window size.
fn capture_pages(c: &Controller, suffix: &str) {
    let w = c.prefs();
    for (page, filename) in [
        (General, "General"),
        (Advanced, "Advanced"),
        (Machines, "Machines"),
        (Phone, "Phone"),
        (Integrations, "Integrations"),
        (Details("codex"), "Codex"),
        (Details("pi"), "Pi"),
        (Diagnostics, "Diagnostics"),
        (Welcome, "Setup"),
    ] {
        w.page.set(page);
        c.draw_settings();
        let view = w.window.contentView().expect("settings content");
        view.layoutSubtreeIfNeeded();
        write_check_image(&view, &format!("{filename}{suffix}"));
        write_document_image(w, &format!("{filename}{suffix}-full"));
    }
}

/// Invoked by the isolated AppKit harness. Use fixture data only, including
/// when an optional rendered snapshot is requested. It never runs ssh, an
/// installer, System Settings or `open`, and it writes only the temporary config.
pub(super) fn check(c: &Controller) {
    let w = c.prefs();
    assert!(w.window.isVisible());
    assert!(w.page.get() == General);
    let check_dir = std::path::PathBuf::from(
        std::env::var_os("RC_TROLL_CHECK_DIR").expect("the harness sets RC_TROLL_CHECK_DIR"),
    );
    let config_path = c.state().config.clone().expect("a check config");
    assert!(
        config_path.starts_with(&check_dir),
        "the check would write a real configuration"
    );
    let ssh_fixture = check_dir.join("ssh_config");
    std::fs::write(
        &ssh_fixture,
        "Host office lab-*\n  HostName 10.0.0.2\nHost build-server !blocked\nMatch all\n",
    )
    .unwrap();
    w.ssh_config.replace(Some(ssh_fixture));
    assert_eq!(w.ssh_aliases(), ["office", "build-server"]);
    let update = |status| {
        c.server_updated(
            server::Snapshot::new(status, "127.0.0.1:8787"),
            Some(Value::Null),
        )
    };
    update(server::Status::Off);
    fixture_result(w, "", "", Ok(fixture_report()));
    capture_pages(c, "");
    check_actions(c);
    check_port_focus(c);
    check_external_edit(c, &config_path);
    check_live_card(c);
    check_report(c);
    check_machines(c);
    check_fixtures(c);
    check_usage_rows(c);
    check_agent_messages(c);
    check_appearances(c);
    w.window.close();
    println!(
        "Verified focused port edits, live listener updates and navigation during simultaneous checks."
    );
    println!(
        "Verified edited fields, conflicts and untouched fields after an external file change."
    );
    println!(
        "Verified the phone card updates device ages in place and rebuilds only on real changes."
    );
    println!(
        "Verified Settings sidebar, setup, machines, server controls, diagnostics and the redacted report."
    );
}

fn check_actions(c: &Controller) {
    let w = c.prefs();
    c.present(Details("codex"));
    assert_eq!(w.current().data["codex"]["profiles"][0]["enabled"], true);
    assert!(w.has_action(|a| matches!(a, Action::Install("codex", false))));
    c.present(Details("pi"));
    assert!(w.has_action(|a| matches!(a, Action::Install("pi", false))));
    let root = w.window.contentView().expect("settings content");
    assert!(shows_text(&root, pi_reload()));
    for page in [Integrations, Diagnostics] {
        w.page.set(page);
        c.draw_settings();
        assert!(w.has_action(|a| matches!(a, Action::Install("update", false))));
    }
    assert!(w.has_action(|a| matches!(a, Action::Install("repair", false))));
    assert!(w.has_action(|a| matches!(a, Action::Install("runtime", false))));
    assert!(w.has_action(|a| matches!(a, Action::CopyReport)));
    // Remember Server State moved to Web & Phone.
    w.page.set(General);
    c.draw_settings();
    assert!(!w.has_action(|a| matches!(a, Action::Flag("forgetServer"))));
    w.page.set(Phone);
    c.draw_settings();
    assert!(w.has_action(|a| matches!(a, Action::Flag("forgetServer"))));
    // An idle agent is not reported as needing attention.
    let mut quiet = fixture_report();
    quiet["events"] = serde_json::json!({});
    quiet["codex"]["possibleMiss"] = Value::Bool(false);
    assert_eq!(
        summary_for_check(&quiet, "claude"),
        (t("No events yet"), true)
    );
}

/// The switch is off until the user turns it on, and only then does the file get its section.
fn check_agent_messages(c: &Controller) {
    let w = c.prefs();
    let path = c.state().config.clone().expect("a check config");
    let file = || std::fs::read_to_string(&path).expect("the check config");
    let press = || click(c, |a| matches!(a, Action::AgentMessages));
    w.page.set(Advanced);
    c.draw_settings();
    let root = w.window.contentView().expect("settings content");
    assert!(shows_text(
        &root,
        t("Let agents send messages to each other")
    ));
    assert!(shows_text(
        &root,
        t("They can ask any session and read its reply. Saves now.")
    ));
    assert!(!file().contains("agent_messages"));
    press();
    assert!(file().contains("[agent_messages]\nenabled = true"));
    press();
    assert!(file().contains("[agent_messages]\nenabled = false"));
}

/// This Mac shows one switch per provider. A switch saves the config file at
/// once, and a remote machine shows no usage rows yet.
fn check_usage_rows(c: &Controller) {
    use rc_troll_usage::{Probe, Provider, Reading};
    let w = c.prefs();
    let reading = |provider, probe| Reading {
        provider,
        read_at: 0,
        probe,
    };
    w.usage.replace(UsageReport {
        readings: vec![
            reading(Provider::Ollama, Probe::Working { windows: vec![] }),
            reading(
                Provider::Codex,
                Probe::Failing {
                    reason: "fixture".into(),
                },
            ),
            reading(
                Provider::Claude,
                Probe::Missing {
                    reason: "fixture".into(),
                },
            ),
        ],
        finished: Some(Instant::now()),
        ..Default::default()
    });
    w.machine.replace(String::new());
    w.page.set(Integrations);
    c.draw_settings();
    for provider in Provider::ALL {
        assert!(w.has_action(|a| matches!(a, Action::Track(p) if *p == provider)));
    }
    let root = w.window.contentView().expect("settings content");
    for text in [
        t("Plan usage"),
        t("Working"),
        t("Not working"),
        t("Not installed"),
    ] {
        assert!(shows_text(&root, text), "{text}");
    }
    root.layoutSubtreeIfNeeded();
    write_document_image(w, "IntegrationsUsage");
    let tracked = || {
        w.editor
            .borrow()
            .as_ref()
            .map(|e| e.config.usage.providers.clone())
            .unwrap_or_default()
    };
    click(c, |a| matches!(a, Action::Track(Provider::Codex)));
    assert_eq!(tracked(), [Provider::Codex]);
    let path = c.state().config.clone().expect("a check config");
    let saved = rc_troll_config::Config::load(Some(&path)).expect("saved config");
    assert_eq!(saved.usage.providers, [Provider::Codex]);
    click(c, |a| matches!(a, Action::Track(Provider::Codex)));
    assert!(tracked().is_empty());
    if let Some((name, _)) = w.machines().into_iter().next() {
        w.machine.replace(name);
        c.draw_settings();
        assert!(!w.has_action(|a| matches!(a, Action::Track(_))));
    }
    w.machine.replace(String::new());
}

fn summary_for_check(data: &Value, name: &str) -> (&'static str, bool) {
    layout::summary_of(data, name)
}

/// A server update keeps a focused edit, its selection and the right buttons.
fn check_port_focus(c: &Controller) {
    let w = c.prefs();
    let update = |status| {
        c.server_updated(
            server::Snapshot::new(status, "127.0.0.1:8787"),
            Some(Value::Null),
        )
    };
    w.page.set(Phone);
    c.draw_settings();
    let selection = objc2_foundation::NSRange::new(1, 2);
    type_into(w, "port", "9191", selection);
    update(server::Status::Owned);
    let editor = w.fields.borrow()["port"]
        .control
        .currentEditor()
        .expect("retained focus");
    assert_eq!(editor.string().to_string(), "9191");
    assert_eq!(editor.selectedRange(), selection);
    assert!(w.has_action(|a| matches!(a, Action::Server(server::Action::Stop))));
    assert!(!w.has_action(|a| matches!(a, Action::Server(server::Action::Start))));
    update(server::Status::External);
    assert_eq!(field_text(w, "port"), "9191");
    assert!(!w.has_action(|a| matches!(
        a,
        Action::Server(server::Action::Stop | server::Action::Start)
    )));
    update(server::Status::Owned);
    w.window.makeFirstResponder(None);
    w.fields.borrow()["port"]
        .control
        .setStringValue(&ns("99999"));
    click(c, |a| matches!(a, Action::SavePort));
    assert!(w.message.borrow().contains("65535"));
    assert!(w.field_errors.borrow().contains_key("port"));
    w.message.take();
    c.discard_edits(&["port"]);
    c.draw_settings();
}

/// An external edit updates untouched fields, keeps an edited one with its focus,
/// and shows a conflict when the edited value also changed in the file.
fn check_external_edit(c: &Controller, path: &std::path::Path) {
    let w = c.prefs();
    let original = std::fs::read_to_string(path).unwrap();
    w.page.set(Advanced);
    c.draw_settings();
    let builds = w.body_builds.get();
    let selection = objc2_foundation::NSRange::new(0, 1);
    type_into(w, "discovery", "3.5", selection);
    let with = |line: &str| original.replacen("[agents]\n", &format!("[agents]\n{line}\n"), 1);
    std::fs::write(path, with("transcript_idle_interval = 7.0")).unwrap();
    c.config_changed();
    assert_eq!(
        field_text(w, "idle"),
        "7",
        "an untouched field takes the new value"
    );
    let editor = w.fields.borrow()["discovery"]
        .control
        .currentEditor()
        .expect("the edited field keeps focus");
    assert_eq!(editor.string().to_string(), "3.5");
    assert_eq!(editor.selectedRange(), selection);
    assert!(w.conflicts.borrow().is_empty());
    assert!(w.body_builds.get() > builds);
    std::fs::write(
        path,
        with("transcript_idle_interval = 7.0\ndiscovery_ttl = 4.0"),
    )
    .unwrap();
    c.config_changed();
    assert_eq!(field_text(w, "discovery"), "3.5");
    assert_eq!(
        w.conflicts.borrow().get("discovery").map(String::as_str),
        Some("4")
    );
    assert!(w.has_action(|a| matches!(a, Action::Revert("discovery"))));
    let view = w.window.contentView().expect("settings content");
    view.layoutSubtreeIfNeeded();
    write_check_image(&view, "AdvancedConflict");
    w.window.makeFirstResponder(None);
    click(c, |a| matches!(a, Action::Revert("discovery")));
    assert_eq!(field_text(w, "discovery"), "4");
    assert!(w.conflicts.borrow().is_empty());
    std::fs::write(path, &original).unwrap();
    c.config_changed();
    assert_eq!(field_text(w, "idle"), field_text_default("idle"));
}

fn field_text_default(key: &str) -> String {
    field_value(&rc_troll_config::Config::default(), key).unwrap()
}

/// A poll that only ages the devices sets texts in place. A new report rebuilds
/// the card alone, never the page body.
fn check_live_card(c: &Controller) {
    let w = c.prefs();
    let owned = server::Snapshot::new(server::Status::Owned, "127.0.0.1:8787");
    w.page.set(Phone);
    c.draw_settings();
    let devices = |age: u64| {
        vec![
            fixture_device(1, "connected", Some(0)),
            fixture_device(2, "paired", Some(age)),
            fixture_device(3, "paired", None),
        ]
    };
    c.server_updated(owned.clone(), Some(fixture_phone(devices(90), false)));
    let body = w.body_builds.get();
    let cards = w.live_builds.get();
    let id = fixture_device(2, "paired", None)["id"]
        .as_str()
        .unwrap()
        .to_owned();
    let row = w.live.borrow().rows[&id].clone();
    let document = w
        .chrome
        .borrow()
        .as_ref()
        .unwrap()
        .scroll
        .documentView()
        .unwrap();
    let seen = |seconds: u64| {
        tf(
            "{label}, last seen {age} ago",
            &[
                ("label", t("Paired, not connected")),
                ("age", &state::last_seen_text(seconds)),
            ],
        )
    };
    assert!(row.stringValue().to_string().contains(&seen(90)));
    let unknown = fixture_device(3, "paired", None)["id"]
        .as_str()
        .unwrap()
        .to_owned();
    let unknown_text = tf(
        "{label}, last seen unknown",
        &[("label", t("Paired, not connected"))],
    );
    assert!(
        w.live.borrow().rows[&unknown]
            .stringValue()
            .to_string()
            .contains(&unknown_text)
    );
    // Only `seen` changes: the same row label shows the new age.
    let mut aged = fixture_phone(devices(90), false);
    for device in aged["devices"].as_array_mut().unwrap() {
        if device["seen"].is_u64() {
            device["seen"] = Value::from(device["seen"].as_u64().unwrap() + 120);
        }
    }
    c.server_updated(owned.clone(), Some(aged));
    assert_eq!(w.body_builds.get(), body, "an age tick rebuilt the page");
    assert_eq!(w.live_builds.get(), cards, "an age tick rebuilt the card");
    assert!(Retained::as_ptr(&row) == Retained::as_ptr(&w.live.borrow().rows[&id]));
    assert!(row.stringValue().to_string().contains(&seen(210)));
    let same = w
        .chrome
        .borrow()
        .as_ref()
        .unwrap()
        .scroll
        .documentView()
        .unwrap();
    assert!(Retained::as_ptr(&document) == Retained::as_ptr(&same));
    // A new report changes `lastSeen`: the card is rebuilt, the body is not.
    c.server_updated(owned.clone(), Some(fixture_phone(devices(5), true)));
    assert_eq!(w.body_builds.get(), body);
    assert_eq!(w.live_builds.get(), cards + 1);
    assert!(
        w.live
            .borrow()
            .note
            .as_ref()
            .unwrap()
            .stringValue()
            .to_string()
            .contains(':')
    );
    // Progress shows while an action runs and the buttons wait for it.
    w.pending.replace(Some(t("Making a pairing code…").into()));
    c.redraw_live_or_body();
    assert!(Layout::footer_for_check(c, w).contains(t("Making a pairing code…")));
    c.server_action_done(false);
    assert!(w.pending.borrow().is_none());
}

/// The diagnostic report holds status, never a key, code or pairing link.
fn check_report(c: &Controller) {
    let w = c.prefs();
    w.page.set(Diagnostics);
    c.draw_settings();
    click(c, |a| matches!(a, Action::CopyReport));
    let report = w.copied.borrow().clone();
    assert!(report.contains(t("Web server")), "{report}");
    assert!(report.contains(t("This Mac")), "{report}");
    for secret in ["FIXTURE", "remote-come-troll://", &"02".repeat(16)] {
        assert!(!report.contains(secret), "{secret} in {report}");
    }
    w.message.take();
}

/// Overlapping checks land on the right machine after an edit, a removal and a re-creation.
fn check_machines(c: &Controller) {
    let w = c.prefs();
    let remote = |name: &str, ssh: &str| rc_troll_config::RemoteConfig {
        name: name.into(),
        ssh: ssh.into(),
        ..Default::default()
    };
    {
        let mut editor = w.editor.borrow_mut();
        let config = &mut editor.as_mut().unwrap().config;
        config.remote.push(remote("office", "office"));
        config.remote.push(remote("lab", "lab"));
    }
    let start = |key: &str, target: &str| {
        start_report(
            &mut w.reports.borrow_mut(),
            key,
            target,
            Job::Checking,
            true,
        )
        .unwrap()
    };
    let apply = |key: &str, target: &str, token, runtime: bool| {
        apply_report(
            &mut w.reports.borrow_mut(),
            key,
            target,
            token,
            Ok(serde_json::json!({"runtime": runtime})),
            None,
        )
    };
    let office_old = start("office", "office");
    let lab = start("lab", "lab");
    // Edit office to a new SSH target, then check it again.
    w.editor.borrow_mut().as_mut().unwrap().config.remote[0].ssh = "office-vpn".into();
    w.reports.borrow_mut().remove("office");
    let office_new = start("office", "office-vpn");
    assert!(!apply("office", "office", office_old, false));
    assert!(apply("lab", "lab", lab, true));
    assert!(w.report("office").data.is_null());
    assert!(apply("office", "office-vpn", office_new, true));
    // Remove lab while a check runs, then create it again.
    let lab_old = start("lab", "lab");
    c.forget_machine("lab");
    assert!(!apply("lab", "lab", lab_old, false));
    let lab_new = start("lab", "lab");
    assert!(!apply("lab", "lab", lab_old, false));
    assert!(w.report("lab").job.is_some());
    assert!(apply("lab", "lab", lab_new, true));
    // Switching machines on Integrations while both checks run starts no new check.
    w.page.set(Integrations);
    start("", "");
    start("office", "office-vpn");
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
    let host = picker(&w.window.contentView().unwrap()).unwrap();
    host.setSelectedSegment(0);
    c.handle_setting(&host);
    assert_eq!(w.current().data["tmux"]["windows"], 4);
    w.reports.borrow_mut().clear();
    fixture_result(w, "", "", Ok(fixture_report()));
    c.draw_settings();
    assert!(w.has_action(|a| matches!(a, Action::Show(Details("claude")))));
}

/// Pages under fixture states that the default pass does not reach.
fn check_fixtures(c: &Controller) {
    let w = c.prefs();
    let shoot = |name: &str| {
        c.draw_settings();
        let view = w.window.contentView().expect("settings content");
        view.layoutSubtreeIfNeeded();
        write_check_image(&view, name);
    };
    // Machines: a long name, a failed first check, a failed recheck, a fresh report.
    {
        let mut editor = w.editor.borrow_mut();
        let config = &mut editor.as_mut().unwrap().config;
        config.remote.clear();
        for (name, ssh) in [
            ("office", "office"),
            (
                "build-server-with-a-rather-long-name",
                "build-server.internal.example.com",
            ),
            ("lab", "lab"),
        ] {
            config.remote.push(rc_troll_config::RemoteConfig {
                name: name.into(),
                ssh: ssh.into(),
                ..Default::default()
            });
        }
    }
    fixture_result(w, "office", "office", Ok(fixture_report()));
    fixture_result(
        w,
        "build-server-with-a-rather-long-name",
        "build-server.internal.example.com",
        Err(
            "ssh: connect to host build-server.internal.example.com port 22: Operation timed out"
                .into(),
        ),
    );
    fixture_result(w, "lab", "lab", Ok(fixture_report()));
    fixture_result(w, "lab", "lab", Err("SSH timed out".into()));
    w.page.set(Machines);
    shoot("MachinesMany");
    write_document_image(w, "MachinesMany-full");
    assert!(w.has_action(|a| matches!(a, Action::Edit(name) if name == "lab")));
    assert!(w.has_action(|a| matches!(a, Action::Test(name) if name == "office")));
    // Guided Setup works on this Mac, even when another machine was chosen before.
    w.machine.replace("office".into());
    w.page.set(Welcome);
    c.draw_settings();
    click(c, |a| matches!(a, Action::SetUp("claude")));
    assert!(w.machine.borrow().is_empty());
    assert!(w.page.get() == Details("claude"));
    w.machine
        .replace("build-server-with-a-rather-long-name".into());
    w.page.set(Diagnostics);
    shoot("DiagnosticsFailed");
    w.machine.take();
    // Web & Phone: many devices with a live code, sharing stopped, an external
    // server whose console cannot open, and a failed status read.
    let owned = server::Snapshot::new(server::Status::Owned, "127.0.0.1:8787");
    w.page.set(Phone);
    let many = (1..=12)
        .map(|i| {
            fixture_device(
                i,
                ["connected", "paired", "seen", "revoked"][i % 4],
                Some(i as u64 * 50),
            )
        })
        .collect();
    let many_phone = fixture_phone(many, true);
    c.server_updated(owned.clone(), Some(many_phone.clone()));
    shoot("PhoneMany");
    write_document_image(w, "PhoneMany-full");
    // The scroll offset survives a body rebuild and a card rebuild.
    c.scroll_to(NSPoint::new(0., 200.));
    assert_eq!(scroll_offset(w), 200.);
    let mut reloaded = owned.clone();
    reloaded.config_error = "fixture reload error".into();
    let body = w.body_builds.get();
    c.server_updated(reloaded, Some(many_phone.clone()));
    assert!(w.body_builds.get() > body);
    assert_eq!(
        scroll_offset(w),
        200.,
        "a body rebuild moved the scroll offset"
    );
    let mut reported = many_phone.clone();
    reported["devices"][0]["lastSeen"] = Value::from(now() as u64 * 1000);
    let cards = w.live_builds.get();
    c.server_updated(owned.clone(), Some(reported));
    assert!(w.live_builds.get() > cards);
    assert_eq!(
        scroll_offset(w),
        200.,
        "a card rebuild moved the scroll offset"
    );
    // Saved and running values differ: Advanced and Diagnostics say so.
    let mut running = owned.clone();
    running.running = Some(server::Running {
        port: 9191,
        discovery: 2.5,
        idle: 3.,
        refuse: true,
        ..Default::default()
    });
    c.server_updated(running, Some(many_phone));
    w.page.set(Advanced);
    shoot("AdvancedRunning");
    let root = w.window.contentView().unwrap();
    assert!(shows_text(
        &root,
        &tf(" The server runs {value}.", &[("value", "2.5")])
    ));
    w.page.set(Diagnostics);
    shoot("DiagnosticsRunning");
    assert!(!w.has_action(|a| matches!(a, Action::Automation)));
    crate::navigation::refuse_control(true);
    c.draw_settings();
    assert!(w.has_action(|a| matches!(a, Action::Automation)));
    shoot("DiagnosticsAutomation");
    crate::navigation::refuse_control(false);
    c.draw_settings();
    assert!(shows_text(
        &w.window.contentView().unwrap(),
        &tf(
            "Saved, not running yet: {items}.",
            &[(
                "items",
                &format!("{}, {}", t("port"), t("discovery interval")),
            )],
        )
    ));
    write_document_image(w, "DiagnosticsRunning-full");
    w.page.set(Phone);
    let mut stopped = fixture_phone(vec![fixture_device(4, "paired", Some(3600))], false);
    stopped["running"] = Value::Bool(false);
    c.server_updated(owned.clone(), Some(stopped));
    shoot("PhoneStopped");
    let mut restarting = fixture_phone(vec![fixture_device(4, "paired", Some(3600))], false);
    restarting["running"] = Value::Bool(false);
    restarting["restarting"] = Value::Bool(true);
    c.server_updated(owned.clone(), Some(restarting));
    let phone = |wanted: fn(&PhoneAction) -> bool| {
        w.has_action(|a| matches!(a, Action::Server(server::Action::Phone(a)) if wanted(a)))
    };
    assert!(phone(|a| matches!(a, PhoneAction::Stop)));
    assert!(!phone(|a| matches!(a, PhoneAction::Start)));
    shoot("PhoneRestarting");
    let mut external = server::Snapshot::new(server::Status::External, "127.0.0.1:8787");
    external.console = Some(format!(
        "The process listening on the server port (pid 4242) is not an rc-troll binary. {}",
        server::external_guidance()
    ));
    c.server_updated(external, Some(Value::Null));
    assert!(!w.has_action(|a| matches!(a, Action::Server(server::Action::Open))));
    shoot("PhoneExternal");
    c.server_updated(
        server::Snapshot::new(server::Status::Unavailable, "127.0.0.1:8787"),
        Some(Value::Null),
    );
    assert!(w.has_action(|a| matches!(a, Action::Server(server::Action::Inspect))));
    shoot("PhoneUnavailable");
    let mut failed_reload = owned.clone();
    failed_reload.config_error = "cannot listen on 127.0.0.1:9191".into();
    c.server_updated(failed_reload, Some(Value::Null));
    assert!(Layout::footer_for_check(c, w).contains("cannot listen"));
    shoot("PhoneReloadFailed");
    c.server_updated(owned, Some(Value::Null));
    // Guided Setup after a dismissal.
    c.record_setup("setupDismissed", true);
    w.page.set(Welcome);
    shoot("SetupDismissed");
    assert!(c.setup_flag("setupDismissed") && !c.setup_flag("onboarded"));
}

/// Light and dark, at the smallest and a larger window size.
fn check_appearances(c: &Controller) {
    let w = c.prefs();
    let app = NSApplication::sharedApplication(c.mtm());
    let devices = (1..=6)
        .map(|i| {
            fixture_device(
                i,
                ["connected", "paired", "seen", "revoked"][i % 4],
                Some(i as u64 * 70),
            )
        })
        .collect();
    c.server_updated(
        server::Snapshot::new(server::Status::Owned, "127.0.0.1:8787"),
        Some(fixture_phone(devices, true)),
    );
    // SAFETY: AppKit defines the appearance names for the life of the process.
    let names = unsafe {
        [
            (objc2_app_kit::NSAppearanceNameAqua, "Light"),
            (objc2_app_kit::NSAppearanceNameDarkAqua, "Dark"),
        ]
    };
    for (name, suffix) in names {
        app.setAppearance(objc2_app_kit::NSAppearance::appearanceNamed(name).as_deref());
        w.window.setContentSize(NSSize::new(MIN_SIZE.0, MIN_SIZE.1));
        capture_pages(c, &format!("-{suffix}-min"));
        let (least, most) = (w.window.contentMinSize(), w.window.contentMaxSize());
        assert_eq!(
            (least.width, most.width),
            (MIN_SIZE.0, MIN_SIZE.0),
            "the width is fixed"
        );
        w.window.setContentSize(NSSize::new(MIN_SIZE.0, 760.));
        let footer = w.chrome.borrow().as_ref().unwrap().footer.frame();
        assert!(
            footer.origin.y > 700.,
            "the footer stays on the bottom edge"
        );
        capture_pages(c, &format!("-{suffix}-large"));
    }
    app.setAppearance(None);
    w.window.setContentSize(NSSize::new(MIN_SIZE.0, MIN_SIZE.1));
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn the_usage_check_reads_the_default_profile() {
        let command = usage_command(std::path::PathBuf::from("/bin/rc-troll"));
        let args: Vec<_> = command.get_args().collect();
        assert_eq!(args, ["usage", "--json"]);
        let mut removed: Vec<String> = command
            .get_envs()
            .filter(|(_, value)| value.is_none())
            .map(|(name, _)| name.to_string_lossy().into_owned())
            .collect();
        removed.sort();
        assert_eq!(
            removed,
            [
                "CLAUDECODE",
                "CLAUDE_CODE_PROVIDER_MANAGED_BY_HOST",
                "CLAUDE_CONFIG_DIR",
                "CODEX_HOME",
            ]
        );
    }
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

    #[test]
    fn overlapping_checks_apply_only_to_the_machine_and_target_that_started_them() {
        let mut reports = HashMap::new();
        let ok = |runtime: bool| Ok(serde_json::json!({ "runtime": runtime }));
        let office_old =
            start_report(&mut reports, "office", "office", Job::Checking, true).unwrap();
        let lab = start_report(&mut reports, "lab", "lab", Job::Checking, true).unwrap();
        // An edit drops the report. The next check is for the new target.
        reports.remove("office");
        let office_new =
            start_report(&mut reports, "office", "office-vpn", Job::Checking, true).unwrap();
        assert!(!apply_report(
            &mut reports,
            "office",
            "office",
            office_old,
            ok(false),
            None
        ));
        assert!(apply_report(
            &mut reports,
            "lab",
            "lab",
            lab,
            ok(true),
            None
        ));
        assert!(reports["office"].data.is_null());
        assert!(apply_report(
            &mut reports,
            "office",
            "office-vpn",
            office_new,
            ok(true),
            None
        ));
        // A check for a removed machine finds nothing. A re-created machine starts fresh.
        let lab_old = start_report(&mut reports, "lab", "lab", Job::Checking, true).unwrap();
        reports.remove("lab");
        assert!(!apply_report(
            &mut reports,
            "lab",
            "lab",
            lab_old,
            ok(false),
            None
        ));
        let lab_new = start_report(&mut reports, "lab", "lab", Job::Checking, true).unwrap();
        assert!(!apply_report(
            &mut reports,
            "lab",
            "lab",
            lab_old,
            ok(false),
            None
        ));
        assert!(apply_report(
            &mut reports,
            "lab",
            "lab",
            lab_new,
            ok(true),
            None
        ));
        assert_eq!(reports["lab"].data["runtime"], true);
        // A report made for another target is not reused for a new one.
        assert!(start_report(&mut reports, "lab", "lab.example", Job::Checking, false).is_some());
        assert!(reports["lab"].data.is_null());
    }

    #[test]
    fn ssh_aliases_skip_patterns_negations_and_duplicates() {
        let text = "Host office lab-*\n  HostName 10.0.0.2\nhost build !blocked office\nMatch all\nHost *\n";
        assert_eq!(ssh_aliases(text), ["office", "build"]);
    }
}
