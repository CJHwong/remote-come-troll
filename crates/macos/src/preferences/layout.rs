//! Native AppKit controls in a fixed sidebar and a scrolling detail area.
use super::*;
use crate::i18n::{t, tf};
use objc2::{AnyThread, runtime::Bool};
use objc2_foundation::{NSData, NSDate, NSDateFormatter};
use rc_troll_usage::{Probe, Provider, Reading, Span};
pub(super) struct Layout<'a> {
    c: &'a Controller,
    w: &'a Window,
    v: Retained<view::ListView>,
    m: MainThreadMarker,
    region: Region,
}
const WIDTH: f64 = 530.;
/// The top edge of the phone card, just below the Web Server card.
const PHONE_CARD_TOP: f64 = 274.;
/// The QR code sits this far below the top of the phone card and is 184 pt tall.
const QR_TOP: f64 = 43.;
const QR_SIZE: f64 = 184.;
/// The sidebar is fixed. The detail area grows with the window.
const SIDEBAR: f64 = 194.;
fn title(page: Page) -> &'static str {
    match page {
        General => t("General"),
        Machines => t("Machines"),
        Integrations => t("Integrations"),
        Phone => t("Web & Phone"),
        Advanced => t("Advanced"),
        Diagnostics => t("Diagnostics"),
        Welcome => t("Welcome to Remote Come Troll"),
        Details("claude") => "Claude Code",
        Details("codex") => "Codex",
        Details("pi") => "Pi",
        Details(_) => t("tmux sidebar"),
    }
}
pub(super) fn clock(ts: i64) -> String {
    let formatter = NSDateFormatter::new();
    formatter.setDateFormat(Some(&ns("HH:mm:ss")));
    formatter
        .stringFromDate(&NSDate::dateWithTimeIntervalSince1970(ts as f64))
        .to_string()
}

fn age(data: &Value, ts: i64) -> i64 {
    data["checkedAt"]
        .as_i64()
        .unwrap_or_else(super::now)
        .saturating_sub(ts)
        .max(0)
}

fn profiles<'a>(data: &'a Value, name: &str) -> &'a [Value] {
    data[name]["profiles"].as_array().map_or(&[], Vec::as_slice)
}
fn build_label(build: &Value) -> String {
    let Some(hash) = build["sha256"].as_str() else {
        return t("Not installed").into();
    };
    let short = hash.chars().take(8).collect::<String>();
    match build["version"].as_str() {
        Some(version) => tf(
            "v{version} ({short})",
            &[("version", version), ("short", &short)],
        ),
        None => tf("Build {build}", &[("build", &short)]),
    }
}
fn summary(data: &Value, name: &str) -> (&'static str, bool) {
    if data[name]["available"] != true {
        return (t("Not found"), false);
    }
    if name == "tmux" {
        if data[name]["installed"] == true && data[name]["current"] == false {
            return (t("Update available"), false);
        }
        return if data[name]["renderers"].as_u64().unwrap_or_default() > 0 {
            (t("Renderer active"), true)
        } else if data[name]["windows"].is_null() {
            (t("No server"), false)
        } else {
            (t("No renderer"), false)
        };
    }
    let p = profiles(data, name);
    if name == "codex"
        && matches!(
            data["compatibility"]["cache"].as_str(),
            Some("missing" | "modified")
        )
    {
        return (t("Check cache"), false);
    }
    if p.iter().any(|r| r["cacheMissing"] == true) {
        return (t("Missing plugin"), false);
    }
    if p.iter().any(|r| r["error"].is_string()) {
        return (t("Check failed"), false);
    }

    if p.iter()
        .any(|r| r["enabled"] != true && r["direct"] != true)
    {
        return (t("Setup needed"), false);
    }
    if p.iter().any(diagnosis::untrusted_hooks) {
        return (t("Review hooks"), false);
    }
    if name == "codex" && p.iter().any(|r| r["reviewed"].is_null()) {
        return (t("Trust unknown"), false);
    }
    if p.iter().any(|r| r["migration"] == "ready") {
        return (t("Finish migration"), false);
    }
    if p.iter()
        .any(|r| r["current"] == false && r["enabled"] == true)
    {
        return (t("Check plugin"), false);
    }
    if data["sessionCheckFailed"] == true {
        return (t("Scan failed"), false);
    }
    if data[name]["possibleMiss"] == true {
        return (t("Possible gap"), false);
    }
    if p.iter().all(|r| r["current"] == true) && data["runtime"] != true {
        return (t("Update recorder"), false);
    }
    if let Some(ts) = data["events"][name].as_i64() {
        return if age(data, ts) < 60 {
            (t("Recent events"), true)
        } else {
            (t("Quiet"), true)
        };
    }
    // An agent that has not run yet is idle, not unhealthy.
    (t("No events yet"), true)
}
/// The reachability of one machine from its last check. `None` before any check.
fn reachability(report: &MachineReport) -> Option<(&'static str, bool)> {
    let checking = report.job.is_some();
    Some(
        match state::inspection(checking, report.failed, !report.data.is_null()) {
            state::Inspection::Checking if report.job == Some(Job::Installing) => {
                (t("Updating…"), true)
            }
            state::Inspection::Checking => (t("Checking…"), true),
            state::Inspection::Fresh => (t("Reachable"), true),
            state::Inspection::Cached => (t("Last check failed"), false),
            state::Inspection::Failed => (t("Not reachable"), false),
            state::Inspection::Unchecked => return None,
        },
    )
}
/// The overview lines of one machine card.
fn machine_lines(report: &MachineReport) -> Vec<String> {
    let data = &report.data;
    if data.is_null() {
        let line = if report.failed {
            report.message.clone()
        } else if report.job.is_some() {
            t("Reading agent profiles and tmux status…").to_owned()
        } else {
            t("Not checked yet. Test Connection reads its status.").to_owned()
        };
        return vec![line];
    }
    let agent = |name| {
        if data[name]["available"] == true {
            summary(data, name).0
        } else {
            t("Not found")
        }
    };
    let recorder = if data["runtime"] == true {
        t("current")
    } else {
        t("needs update")
    };
    let build = if data["updateAvailable"] == true {
        tf(
            "update to {build} available",
            &[("build", &build_label(&data["availableBuild"]))],
        )
    } else {
        build_label(&data["installedBuild"])
    };
    let mut checked = data["checkedAt"]
        .as_i64()
        .map(|ts| tf("Last successful check at {time}.", &[("time", &clock(ts))]))
        .unwrap_or_default();
    if report.failed && !report.message.is_empty() {
        checked = format!("{checked} {}", report.message);
    }
    let warnings = diagnosis::machine_findings(data).len() + diagnosis::direct_findings(data).len();
    if warnings > 0 {
        let warnings = warnings.to_string();
        checked = if warnings == "1" {
            tf(
                "{checked} {warnings} warning in Diagnostics.",
                &[("checked", &checked), ("warnings", &warnings)],
            )
        } else {
            tf(
                "{checked} {warnings} warnings in Diagnostics.",
                &[("checked", &checked), ("warnings", &warnings)],
            )
        };
    }
    vec![
        tf(
            "Claude Code: {claude}. Codex: {codex}. Pi: {pi}.",
            &[
                ("claude", agent("claude")),
                ("codex", agent("codex")),
                ("pi", agent("pi")),
            ],
        ),
        tf(
            "tmux sidebar: {sidebar}. Recorder and stream helper: {recorder}.",
            &[("sidebar", agent("tmux")), ("recorder", recorder)],
        ),
        tf("Build: {build}.", &[("build", &build)]),
        checked.trim().to_owned(),
    ]
}
/// The agent summary, for the harness.
pub(super) fn summary_of(data: &Value, name: &str) -> (&'static str, bool) {
    summary(data, name)
}
/// The text under the pairing area, from the server's state and expiry.
fn pair_note(phone: &Value) -> String {
    if phone["running"] != true {
        return state::sharing_error(phone).unwrap_or_else(|| {
            t("Start sharing to show a private pairing code. Anyone with the code can connect. Keep it private.").into()
        });
    }
    let remaining = state::remaining_seconds(
        phone["pairExpires"].as_u64().unwrap_or_default(),
        super::now() as u64,
    );
    let ttl = phone["pairTtlSeconds"].as_u64().unwrap_or_default();
    state::pair_message(state::pair_state(phone), remaining, ttl)
}

/// One line of the health list in Diagnostics, with the action that repairs it.
#[derive(Clone)]
pub(super) struct Health {
    name: &'static str,
    detail: String,
    ok: bool,
    action: Option<(&'static str, Action)>,
}
impl Health {
    fn new(
        name: &'static str,
        detail: impl Into<String>,
        ok: bool,
        action: Option<(&'static str, Action)>,
    ) -> Self {
        Self {
            name,
            detail: detail.into(),
            ok,
            action,
        }
    }
}
fn server_health(server: Option<&server::Snapshot>) -> Health {
    use server::{Action as S, Status};
    let Some(server) = server else {
        return Health::new(t("Web server"), t("Not read yet."), true, None);
    };
    let address = &server.address;
    let (detail, ok, action) = match server.status {
        Status::Owned if !server.config_error.is_empty() => (
            tf(
                "Running at {address}. The last reload failed: {error}",
                &[("address", address), ("error", &server.config_error)],
            ),
            false,
            Some((t("Open TOML"), Action::File)),
        ),
        Status::Owned => (
            tf("Running at {address}.", &[("address", address)]),
            true,
            None,
        ),
        Status::External => (
            tf(
                "An independent server runs at {address}.",
                &[("address", address)],
            ),
            true,
            None,
        ),
        Status::Off => (
            t("Stopped. Start it for the web console and phones.").to_owned(),
            true,
            Some((t("Start Server"), Action::Server(S::Start))),
        ),
        Status::Occupied => (
            tf("Another program uses {address}.", &[("address", address)]),
            false,
            Some((t("Web & Phone"), Action::Show(Phone))),
        ),
        Status::Unavailable => (
            t("Did not answer. Its state is unknown.").to_owned(),
            false,
            Some((t("Check Again"), Action::Server(S::Inspect))),
        ),
    };
    Health::new(t("Web server"), detail, ok, action)
}
fn forwarding_health(server: Option<&server::Snapshot>, phone: &Value) -> Health {
    let open = Some((t("Web & Phone"), Action::Show(Phone)));
    if server.map(|s| s.status) != Some(server::Status::Owned) {
        return Health::new(
            t("Phone forwarding"),
            t("Phone access needs this app’s server."),
            true,
            None,
        );
    }
    if let Some(error) = state::sharing_error(phone) {
        return Health::new(t("Phone forwarding"), error, false, open);
    }
    let detail = if phone["running"] == true {
        t("Sharing is on.")
    } else {
        t("Sharing is off.")
    };
    Health::new(t("Phone forwarding"), detail, true, open)
}
fn auth_health(server: Option<&server::Snapshot>, devices: &[Value]) -> Health {
    if server.map(|s| s.status) != Some(server::Status::Owned) {
        return Health::new(
            t("Authentication"),
            t("Device trust is read while this app’s server runs."),
            true,
            None,
        );
    }
    Health::new(
        t("Authentication"),
        tf(
            "{enrolled} enrolled, {connected} connected. Every API call needs a session.",
            &[
                ("enrolled", &state::enrolled_count(devices).to_string()),
                ("connected", &state::connected_count(devices).to_string()),
            ],
        ),
        true,
        None,
    )
}
fn config_health(
    worker_error: Option<&str>,
    server: Option<&server::Snapshot>,
    editor_ok: bool,
    differs: Vec<&'static str>,
) -> Health {
    let open = Some((t("Open TOML"), Action::File));
    let server_error = server
        .map(|s| s.config_error.as_str())
        .filter(|e| !e.is_empty());
    if let Some(error) = worker_error.or(server_error) {
        return Health::new(t("Configuration"), error, false, open);
    }
    if !editor_ok {
        return Health::new(
            t("Configuration"),
            t("The file cannot be read."),
            false,
            open,
        );
    }
    if !differs.is_empty() {
        return Health::new(
            t("Configuration"),
            tf(
                "Saved, not running yet: {items}.",
                &[("items", &differs.join(", "))],
            ),
            false,
            None,
        );
    }
    Health::new(
        t("Configuration"),
        t("The saved file loads without errors."),
        true,
        open,
    )
}
/// One usage row: the detail line, the indicator text and whether it is healthy.
fn usage_status(reading: Option<&Reading>, checking: bool) -> (String, &'static str, bool) {
    let Some(reading) = reading else {
        if checking {
            return (t("Reading the meter…").into(), t("Checking…"), false);
        }
        return (t("Not read yet.").into(), t("Not checked"), false);
    };
    match &reading.probe {
        Probe::Missing { reason } => (reason.clone(), t("Not installed"), false),
        Probe::Failing { reason } => (reason.clone(), t("Not working"), false),
        Probe::Working { windows } => (meters(windows), t("Working"), true),
    }
}
/// `5h 33%, 7d 88%, 7d Fable 0%`. The windows are peers, so commas separate them.
fn meters(windows: &[rc_troll_usage::Window]) -> String {
    let meter = |w: &rc_troll_usage::Window| {
        let span = match w.span {
            Span::Session => t("5h"),
            Span::Weekly => t("7d"),
        };
        match &w.model {
            Some(model) => format!("{span} {model} {:.0}%", w.used_percent),
            None => format!("{span} {:.0}%", w.used_percent),
        }
    };
    windows.iter().map(meter).collect::<Vec<_>>().join(", ")
}
/// The logos are the web page's own symbols; a test keeps the two copies equal.
const CLAUDE_LOGO: &[u8] = include_bytes!("../../assets/logos/claude.svg");
const OPENAI_LOGO: &[u8] = include_bytes!("../../assets/logos/openai.svg");
const OLLAMA_LOGO: &[u8] = include_bytes!("../../assets/logos/ollama.svg");
/// The Greek letter, drawn for this app. It is not the logo of the Pi project.
const PI_MARK: &[u8] = include_bytes!("../../assets/logos/pi.svg");
/// The agents with a recorder, in the order that every page shows them.
pub(super) const AGENTS: [&str; 3] = ["claude", "codex", "pi"];
const ROW: f64 = 66.;
fn usage_look(provider: Provider) -> (&'static str, &'static [u8], Retained<NSColor>) {
    match provider {
        Provider::Ollama => ("Ollama", OLLAMA_LOGO, NSColor::systemGrayColor()),
        Provider::Codex => ("Codex", OPENAI_LOGO, NSColor::systemIndigoColor()),
        Provider::Claude => ("Claude", CLAUDE_LOGO, NSColor::systemOrangeColor()),
    }
}
fn integration_health(data: &Value) -> Health {
    let open = Some((t("Integrations"), Action::Show(Integrations)));
    if data.is_null() {
        return Health::new(
            t("Integrations"),
            t("This Mac is not checked yet."),
            true,
            open,
        );
    }
    let mut agents = AGENTS
        .iter()
        .filter(|name| data[**name]["available"] == true)
        .map(|name| (title(Details(name)), summary(data, name)))
        .collect::<Vec<_>>();
    // The line can be longer than its row, so a problem comes first.
    agents.sort_by_key(|(_, (_, ok))| *ok);
    if agents.is_empty() {
        return Health::new(
            t("Integrations"),
            t("No agent found on this Mac."),
            false,
            open,
        );
    }
    let detail = agents
        .iter()
        .map(|(name, (status, _))| tf("{name}: {status}", &[("name", name), ("status", status)]))
        .collect::<Vec<_>>()
        .join(". ");
    let ok = agents.iter().all(|(_, (_, ok))| *ok);
    Health::new(t("Integrations"), format!("{detail}."), ok, open)
}
/// The steps Guided Setup still needs. Done never marks them complete; only a
/// check of this Mac does. Other machines and the phone stay optional.
fn required_steps(data: &Value) -> Vec<String> {
    if data.is_null() {
        return vec![t("Check this Mac. Open Diagnostics and choose Check Again.").into()];
    }
    let agents = AGENTS
        .into_iter()
        .filter(|name| data[*name]["available"] == true)
        .collect::<Vec<_>>();
    if agents.is_empty() {
        return vec![t("Install Claude Code, Codex or Pi on this Mac.").into()];
    }
    let mut steps = agents
        .into_iter()
        .filter_map(|name| {
            let (status, ok) = summary(data, name);
            (!ok).then(|| {
                tf(
                    "{name}: {status}. Choose Set Up…",
                    &[("name", title(Details(name))), ("status", status)],
                )
            })
        })
        .collect::<Vec<_>>();
    if data["runtime"] != true {
        steps.push(t("Update the recorder. Open Diagnostics.").into());
    }
    steps
}
impl<'a> Layout<'a> {
    fn on(c: &'a Controller, w: &'a Window, v: Retained<view::ListView>, region: Region) -> Self {
        Self {
            c,
            w,
            v,
            m: c.mtm(),
            region,
        }
    }
    /// Build the parts that stay while one page is shown: sidebar, title, scroll view
    /// and footer. They follow the window size, so the window can grow.
    pub(super) fn chrome(c: &'a Controller, w: &'a Window) {
        let m = c.mtm();
        let size = w
            .window
            .contentView()
            .map(|v| v.frame().size)
            .filter(|s| s.width >= MIN_SIZE.0 && s.height >= MIN_SIZE.1)
            .unwrap_or(NSSize::new(MIN_SIZE.0, MIN_SIZE.1));
        let (width, height) = (size.width, size.height);
        let l = Self::on(c, w, view::ListView::make(m), Region::Chrome);
        l.v.setFrame(rect(0., 0., width, height));
        let grow = NSAutoresizingMaskOptions::ViewWidthSizable
            | NSAutoresizingMaskOptions::ViewHeightSizable;
        // The root is flipped, so a flexible minimum Y margin keeps a view on the bottom edge.
        let bottom = NSAutoresizingMaskOptions::ViewMinYMargin;
        l.v.setAutoresizingMask(grow);
        l.box_at(
            rect(SIDEBAR, 0., width - SIDEBAR, height),
            &NSColor::windowBackgroundColor(),
            0.,
        )
        .setAutoresizingMask(grow);
        l.sidebar(height);
        let page = w.page.get();
        let title = l.label(title(page), 220., 23., 492., 20., true);
        title.setAutoresizingMask(NSAutoresizingMaskOptions::ViewWidthSizable);
        let scroll = NSScrollView::initWithFrame(
            NSScrollView::alloc(m),
            rect(220., 68., width - 232., height - 121.),
        );
        scroll.setHasVerticalScroller(true);
        // A legacy scroller stays drawn, so a user can see that more rows follow below the fold.
        scroll.setScrollerStyle(NSScrollerStyle::Legacy);
        scroll.setAutohidesScrollers(false);
        scroll.setDrawsBackground(false);
        scroll.setAutoresizingMask(grow);
        l.v.addSubview(&scroll);
        let footer = l.note("", 220., height - 50., width - 250., 46.);
        footer.setAutoresizingMask(NSAutoresizingMaskOptions::ViewWidthSizable | bottom);
        let status = view::ListView::make(m);
        status.setFrame(rect(16., height - 51., 170., 40.));
        status.setAutoresizingMask(bottom);
        l.v.addSubview(&status);
        w.window.setContentView(Some(&l.v));
        w.chrome.replace(Some(Chrome {
            page,
            scroll,
            title,
            footer,
            status,
        }));
    }
    /// Build a new page body inside the kept scroll view.
    pub(super) fn body(c: &'a Controller, w: &'a Window) {
        w.forget(&[Region::Body, Region::Live]);
        w.fields.borrow_mut().clear();
        w.live.replace(Live::default());
        let body = Self::on(c, w, view::ListView::make(c.mtm()), Region::Body);
        let page = w.page.get();
        let height = match page {
            General => body.general(),
            Machines => body.machines(),
            Integrations => body.integrations(),
            Phone => body.phone(),
            Advanced => body.advanced(),
            Diagnostics => body.diagnostics(),
            Welcome => body.welcome(),
            Details(name) => body.details(name),
        };
        let chrome = w.chrome.borrow();
        let Some(chrome) = chrome.as_ref() else {
            return;
        };
        let visible = chrome.scroll.contentSize().height;
        body.v.setFrame(rect(0., 0., WIDTH, height.max(visible)));
        chrome.scroll.setDocumentView(Some(&body.v));
        chrome.title.setStringValue(&ns(title(page)));
        w.body_builds.set(w.body_builds.get() + 1);
    }
    /// The server state in the sidebar and the footer note, set in place.
    pub(super) fn status(c: &'a Controller, w: &'a Window) {
        let chrome = w.chrome.borrow();
        let Some(chrome) = chrome.as_ref() else {
            return;
        };
        let footer = Self::footer_text(c, w);
        chrome.footer.setStringValue(&ns(&footer));
        chrome.footer.setToolTip(Some(&ns(&footer)));
        for old in chrome.status.subviews().iter() {
            old.removeFromSuperview();
        }
        let l = Self::on(c, w, chrome.status.clone(), Region::Chrome);
        let server = c.state().server_view.borrow();
        let Some(server) = server.as_ref() else {
            l.label(t("Checking server…"), 0., 0., 165., 12., false);
            return;
        };
        let (label, ok) = match server.status {
            server::Status::Owned => (t("Server running"), true),
            server::Status::External => (t("External server"), true),
            server::Status::Occupied => (t("Port in use"), false),
            server::Status::Off => (t("Server stopped"), false),
            server::Status::Unavailable => (t("Server not responding"), false),
        };
        l.indicator(label, ok, 0., 0., 165.);
        l.label(&server.address, 0., 20., 166., 12., false);
    }
    pub(super) fn footer_for_check(c: &Controller, w: &Window) -> String {
        Self::footer_text(c, w)
    }
    fn footer_text(c: &Controller, w: &Window) -> String {
        if let Some(error) = c.state().config_error.borrow().as_ref() {
            return error.clone();
        }
        let message = w.message.borrow();
        if !message.is_empty() {
            return message.clone();
        }
        if let Some(pending) = w.pending.borrow().as_ref() {
            return pending.clone();
        }
        let page = w.page.get();
        if page == Phone {
            return Self::port_note(c, w).unwrap_or_default();
        }
        if page == Welcome {
            return w.report("").footer("");
        }
        if page.uses_report() && page != Machines {
            return w.current().footer(&w.machine.borrow());
        }
        String::new()
    }
    fn label(
        &self,
        s: &str,
        x: f64,
        y: f64,
        width: f64,
        size: f64,
        strong: bool,
    ) -> Retained<NSTextField> {
        let f = NSTextField::labelWithString(&ns(s), self.m);
        let font = if strong {
            NSFont::boldSystemFontOfSize(size)
        } else {
            NSFont::systemFontOfSize(size)
        };
        f.setFont(Some(&font));
        if size <= 12. {
            f.setTextColor(Some(&NSColor::secondaryLabelColor()));
        }
        f.setUsesSingleLineMode(true);
        f.setLineBreakMode(NSLineBreakMode::ByTruncatingTail);
        f.setFrame(rect(x, y, width, size + 8.));
        f.setToolTip(Some(&ns(s)));
        self.v.addSubview(&f);
        f
    }
    fn note(&self, s: &str, x: f64, y: f64, width: f64, h: f64) -> Retained<NSTextField> {
        let f = NSTextField::wrappingLabelWithString(&ns(s), self.m);
        f.setFont(Some(&NSFont::systemFontOfSize(12.)));
        f.setTextColor(Some(&NSColor::secondaryLabelColor()));
        f.setToolTip(Some(&ns(s)));
        f.setFrame(rect(x, y, width, h));
        self.v.addSubview(&f);
        f
    }
    /// A short orange note for a validation message or a conflict.
    fn warning(&self, s: &str, x: f64, y: f64, width: f64) {
        self.label(s, x, y, width, 11., false)
            .setTextColor(Some(&NSColor::systemOrangeColor()));
    }
    fn box_at(&self, frame: NSRect, color: &NSColor, radius: f64) -> Retained<NSBox> {
        let b = NSBox::initWithFrame(NSBox::alloc(self.m), frame);
        b.setBoxType(NSBoxType::Custom);
        b.setTitlePosition(NSTitlePosition::NoTitle);
        b.setFillColor(color);
        b.setBorderColor(&NSColor::separatorColor());
        b.setBorderWidth(0.5);
        b.setCornerRadius(radius);
        self.v.addSubview(&b);
        b
    }
    fn group(&self, y: f64, rows: usize) {
        self.group_rows(y, rows, 66.);
    }
    fn group_rows(&self, y: f64, rows: usize, row_height: f64) {
        self.box_at(
            rect(0., y, WIDTH, row_height * rows as f64),
            &NSColor::controlBackgroundColor(),
            12.,
        );
        for i in 1..rows {
            let b = NSBox::initWithFrame(
                NSBox::alloc(self.m),
                rect(13., y + i as f64 * row_height, WIDTH - 26., 1.),
            );
            b.setBoxType(NSBoxType::Separator);
            self.v.addSubview(&b);
        }
    }
    /// An SVG drawn as a template, so it takes the tint like an SF Symbol.
    fn logo(&self, svg: &[u8], frame: NSRect, color: &NSColor) {
        let img = NSImage::initWithData(NSImage::alloc(), &NSData::with_bytes(svg));
        if let Some(img) = &img {
            img.setTemplate(true);
        }
        let v = NSImageView::initWithFrame(NSImageView::alloc(self.m), frame);
        v.setImage(img.as_deref());
        v.setImageScaling(NSImageScaling::ScaleProportionallyUpOrDown);
        v.setContentTintColor(Some(color));
        self.v.addSubview(&v);
    }
    fn symbol(&self, name: &str, frame: NSRect, color: &NSColor) {
        let img = NSImage::imageWithSystemSymbolName_accessibilityDescription(&ns(name), None);
        let v = NSImageView::initWithFrame(NSImageView::alloc(self.m), frame);
        v.setImage(img.as_deref());
        v.setImageScaling(NSImageScaling::ScaleProportionallyUpOrDown);
        v.setContentTintColor(Some(color));
        self.v.addSubview(&v);
    }
    fn wire(&self, b: &NSControl, action: Action) {
        b.setTag(self.w.tag(self.region, action));
        // SAFETY: The controller owns this window and implements settingAction: for NSControl.
        unsafe {
            b.setTarget(Some(self.c));
            b.setAction(Some(sel!(settingAction:)));
        }
    }
    fn button(&self, s: &str, x: f64, y: f64, width: f64, a: Action) -> Retained<NSButton> {
        self.button_sized(s, x, y, width, 32., a)
    }
    /// A push button of any height. Device rows use a shorter one to fit the list.
    fn button_sized(
        &self,
        s: &str,
        x: f64,
        y: f64,
        width: f64,
        height: f64,
        a: Action,
    ) -> Retained<NSButton> {
        let b = NSButton::initWithFrame(NSButton::alloc(self.m), rect(x, y, width, height));
        b.setTitle(&ns(s));
        b.setFont(Some(&NSFont::systemFontOfSize(12.)));
        b.setBezelStyle(NSBezelStyle::Push);
        b.setToolTip(Some(&ns(s)));
        self.wire(&b, a);
        self.v.addSubview(&b);
        b
    }
    /// A text field. Its baseline is the text it is drawn with.
    fn field(&self, key: &'static str, text: &str, label: &str, x: f64, y: f64, width: f64) {
        let f = NSTextField::textFieldWithString(&ns(text), self.m);
        f.setPlaceholderString(Some(&ns(label)));
        f.setAccessibilityLabel(Some(&ns(label)));
        f.setFrame(rect(x, y, width, 25.));
        self.v.addSubview(&f);
        self.w.fields.borrow_mut().insert(
            key,
            Field {
                control: f,
                baseline: text.to_owned(),
            },
        );
    }
    fn row(&self, y: f64, s: &str, note: &str) {
        self.label(s, 14., y + 13., 360., 13., true);
        self.label(note, 14., y + 34., 398., 12., false);
    }
    fn toggle(&self, y: f64, s: &str, note: &str, enabled: bool, a: Action) {
        self.row(y, s, note);
        self.switch(y, s, enabled, a);
    }
    /// The switch at the right edge of a 66 pt row.
    fn switch(&self, y: f64, s: &str, on: bool, a: Action) -> Retained<NSSwitch> {
        let b = NSSwitch::initWithFrame(NSSwitch::alloc(self.m), rect(468., y + 20., 48., 26.));
        b.setAccessibilityLabel(Some(&ns(s)));
        b.setState(if on {
            NSControlStateValueOn
        } else {
            NSControlStateValueOff
        });
        self.wire(&b, a);
        self.v.addSubview(&b);
        b
    }
    /// The plan meters of this Mac, one row per provider with its switch. A
    /// missing tool cannot be turned on, but a tracked one can always be turned off.
    fn usage_rows(&self, y: f64) -> f64 {
        let usage = self.w.usage.borrow().clone();
        let tracked = self
            .w
            .editor
            .borrow()
            .as_ref()
            .map(|e| e.config.usage.providers.clone())
            .unwrap_or_default();
        self.label(t("Plan usage"), 1., y, 255., 14., true);
        self.label(&usage.note(), 312., y + 1., 214., 12., false);
        let top = y + 25.;
        self.group(top, Provider::ALL.len());
        for (i, provider) in Provider::ALL.into_iter().enumerate() {
            let row = top + 66. * i as f64;
            let (name, logo, color) = usage_look(provider);
            self.box_at(rect(14., row + 16., 34., 34.), &color, 9.);
            self.logo(logo, rect(21., row + 23., 20., 20.), &NSColor::whiteColor());
            self.label(name, 58., row + 13., 240., 14., true);
            let reading = usage.readings.iter().find(|r| r.provider == provider);
            let (detail, status, ok) = usage_status(reading, usage.checking);
            self.label(&detail, 58., row + 35., 250., 12., false);
            self.indicator(status, ok, 315., row + 25., 145.);
            let on = tracked.contains(&provider);
            let missing = reading.is_some_and(|r| matches!(r.probe, Probe::Missing { .. }));
            self.switch(row, name, on, Action::Track(provider))
                .setEnabled(on || !missing);
        }
        top + 66. * Provider::ALL.len() as f64 + 10.
    }
    fn sidebar(&self, height: f64) {
        let effect = NSVisualEffectView::initWithFrame(
            NSVisualEffectView::alloc(self.m),
            rect(0., 0., SIDEBAR, height),
        );
        effect.setMaterial(NSVisualEffectMaterial::Sidebar);
        effect.setBlendingMode(NSVisualEffectBlendingMode::BehindWindow);
        effect.setAutoresizingMask(NSAutoresizingMaskOptions::ViewHeightSizable);
        self.v.addSubview(&effect);
        let icon = NSImageView::initWithFrame(NSImageView::alloc(self.m), rect(12., 64., 36., 36.));
        let image = NSImage::initWithData(
            NSImage::alloc(),
            &NSData::with_bytes(include_bytes!("../../../../apps/phone/assets/logo.png")),
        );
        icon.setImage(image.as_deref());
        icon.setImageScaling(NSImageScaling::ScaleProportionallyUpOrDown);
        self.v.addSubview(&icon);
        self.label(t("Remote Come Troll"), 53., 64., 138., 13., true);
        self.label(t("Settings"), 53., 84., 132., 11., false);
        for (i, (page, label, symbol)) in TABS.iter().enumerate() {
            let label = t(label);
            let selected = self.w.page.get() == *page
                || matches!(
                    (self.w.page.get(), page),
                    (Details(_) | Integrations, Machines) | (Welcome, General)
                );
            let y = 136. + i as f64 * 43.;
            if selected {
                self.box_at(rect(10., y, 174., 38.), &NSColor::controlAccentColor(), 9.);
            }
            let color = if selected {
                NSColor::whiteColor()
            } else {
                NSColor::labelColor()
            };
            self.symbol(symbol, rect(21., y + 10., 18., 18.), &color);
            self.label(label, 46., y + 10., 132., 14., selected)
                .setTextColor(Some(&color));
            let button = self.button(label, 10., y, 174., Action::Show(*page));
            button.setFrame(rect(10., y, 174., 38.));
            button.setBordered(false);
            button.setTransparent(true);
        }
    }
    fn indicator(&self, label: &str, ok: bool, x: f64, y: f64, width: f64) {
        let color = if ok {
            NSColor::systemGreenColor()
        } else {
            NSColor::systemOrangeColor()
        };
        self.symbol("circle.fill", rect(x, y + 5., 8., 8.), &color);
        self.label(label, x + 12., y, width - 12., 12., false)
            .setTextColor(Some(&color));
    }
    fn general(&self) -> f64 {
        let login = login::view(login::state());
        let rows = if login.needs_approval { 3 } else { 2 };
        self.group(4., rows);
        self.toggle(4., t("Open at Login"), login.note, login.on, Action::Login);
        let mut y = 70.;
        if login.needs_approval {
            self.row(
                y,
                t("Approval Needed"),
                t("macOS asks you to allow the login item."),
            );
            self.button(
                t("Open System Settings…"),
                311.,
                y + 17.,
                210.,
                Action::LoginSettings,
            );
            y += 66.;
        }
        self.toggle(
            y,
            t("Show Attention Badge"),
            t("Count sessions that need you in the menu bar."),
            !flag("hideBadge"),
            Action::Flag("hideBadge"),
        );
        y += 66. + 29.;
        self.group(y, 2);
        let setup = if self.c.setup_flag("onboarded") {
            t("Completed. Open it again to review this Mac.")
        } else if self.c.setup_flag("setupDismissed") {
            t("Closed before Done. Open it to see the remaining steps.")
        } else {
            t("Detect agents and configure this Mac.")
        };
        self.row(y, t("Guided Setup"), setup);
        self.button(t("Open Setup"), 411., y + 17., 110., Action::Show(Welcome));
        let language_row = y + 66.;
        self.label(t("Language"), 14., language_row + 13., 280., 13., true);
        self.note(
            t("Follow this Mac’s language, or choose one for this app."),
            14.,
            language_row + 31.,
            285.,
            32.,
        );
        let language = NSSegmentedControl::initWithFrame(
            NSSegmentedControl::alloc(self.m),
            rect(311., language_row + 19., 210., 28.),
        );
        language.setSegmentCount(3);
        for (i, label) in ["System", "English", "繁體中文"].iter().enumerate() {
            language.setWidth_forSegment(70., i as isize);
            language.setLabel_forSegment(
                &ns(if *label == "System" {
                    t("System")
                } else {
                    label
                }),
                i as isize,
            );
        }
        language.setSelectedSegment(match language_preference().as_str() {
            "en" => 1,
            "zh-TW" => 2,
            _ => 0,
        });
        self.wire(&language, Action::Language);
        self.v.addSubview(&language);
        self.label(
            &tf(
                "Remote Come Troll version {version}",
                &[("version", env!("CARGO_PKG_VERSION"))],
            ),
            1.,
            y + 66. + 81.,
            520.,
            12.,
            false,
        );
        y + 66. + 110.
    }
    fn machines(&self) -> f64 {
        self.note(t("Choose a host alias from ~/.ssh/config, or type one. Test Connection checks SSH and reads status without changing the other machine."),2.,3.,520.,34.);
        self.field("alias", "", t("SSH alias"), 4., 46., 250.);
        let aliases = self.w.ssh_aliases();
        let picker = NSPopUpButton::initWithFrame_pullsDown(
            NSPopUpButton::alloc(self.m),
            rect(259., 44., 136., 28.),
            false,
        );
        picker.addItemWithTitle(&ns(if aliases.is_empty() {
            t("No SSH aliases")
        } else {
            t("SSH aliases…")
        }));
        for alias in &aliases {
            picker.addItemWithTitle(&ns(alias));
        }
        picker.setEnabled(!aliases.is_empty());
        self.wire(&picker, Action::PickAlias);
        self.v.addSubview(&picker);
        self.button(t("Add Machine"), 399., 42., 128., Action::Add);
        let mut y = self.machine_card("", t("This Mac"), "", 88.);
        for (name, ssh) in self.w.machines() {
            y = self.machine_card(&name, &name, &ssh, y + 10.);
        }
        y + 12.
    }
    /// One machine: identity, reachability, agents, sidebar, recorder, build and warnings,
    /// all from the last report, with actions that stay on this page.
    fn machine_card(&self, key: &str, name: &str, ssh: &str, y: f64) -> f64 {
        const HEIGHT: f64 = 168.;
        let buttons = y + HEIGHT - 38.;
        let report = self.w.report(key);
        let data = &report.data;
        self.box_at(
            rect(0., y, WIDTH, HEIGHT),
            &NSColor::controlBackgroundColor(),
            12.,
        );
        self.label(name, 14., y + 12., 300., 13., true);
        let route = if key.is_empty() {
            t("Local sessions").to_owned()
        } else {
            tf("SSH: {ssh}", &[("ssh", ssh)])
        };
        self.label(&route, 14., y + 32., 300., 12., false);
        if let Some((text, ok)) = reachability(&report) {
            self.indicator(text, ok, 330., y + 14., 186.);
        }
        for (i, line) in machine_lines(&report).iter().enumerate() {
            self.label(line, 14., y + 54. + 18. * i as f64, 502., 12., false);
        }
        let idle = report.job.is_none();
        // A check can be outrun: its token makes a late result harmless. An install cannot.
        let editable = report.job != Some(Job::Installing);
        let ready = report.can_install();
        let key = key.to_owned();
        self.button_sized(
            t("Test Connection"),
            12.,
            buttons,
            124.,
            28.,
            Action::Test(key.clone()),
        )
        .setEnabled(idle);
        self.button_sized(
            t("Integrations…"),
            138.,
            buttons,
            104.,
            28.,
            Action::Manage(key.clone()),
        );
        // Buttons run left to right, so an optional one never covers its neighbor.
        let mut x = 244.;
        let mut next = |width: f64| {
            let at = x;
            x += width + 2.;
            at
        };
        if !key.is_empty() {
            self.button_sized(
                t("Edit…"),
                next(64.),
                buttons,
                64.,
                28.,
                Action::Edit(key.clone()),
            )
            .setEnabled(idle);
        }
        self.button_sized(
            t("Repair…"),
            next(74.),
            buttons,
            74.,
            28.,
            Action::MachineInstall(key.clone(), "repair"),
        )
        .setEnabled(ready);
        if data["updateAvailable"] == true {
            self.button_sized(
                t("Update"),
                next(66.),
                buttons,
                66.,
                28.,
                Action::MachineInstall(key.clone(), "update"),
            )
            .setEnabled(ready);
        }
        if !key.is_empty() {
            self.button_sized(
                t("Remove"),
                next(66.),
                buttons,
                66.,
                28.,
                Action::Remove(key),
            )
            .setEnabled(editable);
        }
        y + HEIGHT
    }
    fn picker(&self) {
        self.picker_at(1.);
    }
    fn picker_at(&self, y: f64) {
        // Each choice carries the configured name, the identity of the machine.
        let mut machines = vec![(t("This Mac").to_owned(), String::new())];
        machines.extend(
            self.w
                .machines()
                .into_iter()
                .map(|(name, _)| (name.clone(), name)),
        );
        let active = machines
            .iter()
            .position(|p| p.1 == *self.w.machine.borrow())
            .unwrap_or_default() as isize;
        if machines.len() <= 3 {
            let b = NSSegmentedControl::initWithFrame(
                NSSegmentedControl::alloc(self.m),
                rect(1., y, 527., 32.),
            );
            b.setSegmentCount(machines.len() as isize);
            for (i, (name, _)) in machines.iter().enumerate() {
                b.setWidth_forSegment(505. / machines.len() as f64, i as isize);
                b.setLabel_forSegment(&ns(name), i as isize);
                b.setImage_forSegment(
                    NSImage::imageWithSystemSymbolName_accessibilityDescription(
                        &ns(if i == 0 {
                            "desktopcomputer"
                        } else {
                            "terminal"
                        }),
                        None,
                    )
                    .as_deref(),
                    i as isize,
                );
            }
            b.setSelectedSegment(active);
            self.wire(&b, Action::Select);
            self.v.addSubview(&b);
        } else {
            let b = NSPopUpButton::initWithFrame_pullsDown(
                NSPopUpButton::alloc(self.m),
                rect(1., y, 527., 32.),
                false,
            );
            for (name, _) in machines {
                b.addItemWithTitle(&ns(&name));
            }
            b.selectItemAtIndex(active);
            self.wire(&b, Action::Select);
            self.v.addSubview(&b);
        }
    }
    fn refresh_button(&self, report: &MachineReport, y: f64) {
        let label = match report.job {
            Some(Job::Checking) => t("Checking…"),
            Some(Job::Installing) => t("Updating…"),
            None => t("Check Again"),
        };
        self.button(label, 407., y, 120., Action::Inspect)
            .setEnabled(report.job.is_none());
    }
    fn build_row(&self, report: &MachineReport, y: f64) {
        let data = &report.data;
        let installed = build_label(&data["installedBuild"]);
        let available = build_label(&data["availableBuild"]);
        let update = data["updateAvailable"] == true;
        let (status, ok) = diagnosis::build_status(data);
        self.label(
            &tf("Installed: {build}", &[("build", &installed)]),
            3.,
            y,
            372.,
            13.,
            true,
        );
        let note = if update {
            tf("Available: {build}", &[("build", &available)])
        } else if ok {
            t("Matches this app").into()
        } else {
            t("Build information is missing. Choose Check Again.").into()
        };
        self.label(&note, 3., y + 20., 370., 12., false);
        if update {
            self.button(
                t("Update Machine"),
                371.,
                y + 2.,
                155.,
                Action::Install("update", false),
            )
            .setEnabled(report.can_install());
        } else {
            self.indicator(status, ok, 407., y + 10., 118.);
        }
    }
    fn integrations(&self) -> f64 {
        /// The terminal group follows the agents and its own heading.
        const TERMINAL: f64 = 82. + ROW * AGENTS.len() as f64 + 46.;
        self.picker();
        let report = self.w.current();
        let data = &report.data;
        if !data.is_null() {
            self.label(t("Agent plugins"), 1., 57., 255., 14., true);
            self.label(t("At last check"), 312., 58., 187., 12., false);
            self.group(82., AGENTS.len());
            self.label(t("Terminal"), 1., TERMINAL - 24., 450., 14., true);
            self.group(TERMINAL, 1);
            for (name, y, color) in [
                ("claude", 82., NSColor::systemOrangeColor()),
                ("codex", 82. + ROW, NSColor::systemIndigoColor()),
                ("pi", 82. + 2. * ROW, NSColor::systemPinkColor()),
                ("tmux", TERMINAL, NSColor::systemTealColor()),
            ] {
                self.box_at(rect(14., y + 16., 34., 34.), &color, 9.);
                let white = NSColor::whiteColor();
                match name {
                    "claude" => self.logo(CLAUDE_LOGO, rect(21., y + 23., 20., 20.), &white),
                    "codex" => self.logo(OPENAI_LOGO, rect(21., y + 23., 20., 20.), &white),
                    "pi" => self.logo(PI_MARK, rect(21., y + 23., 20., 20.), &white),
                    _ => self.symbol("terminal", rect(20., y + 22., 22., 22.), &white),
                }
                self.label(title(Details(name)), 58., y + 13., 240., 14., true);
                let detail = if name == "tmux" {
                    let renderers = data[name]["renderers"].to_string();
                    let windows = data[name]["windows"]
                        .as_u64()
                        .unwrap_or_default()
                        .to_string();
                    let template = if data[name]["renderers"] == 1 {
                        "{renderers} shared renderer, {windows} windows"
                    } else {
                        "{renderers} shared renderers, {windows} windows"
                    };
                    tf(
                        template,
                        &[("renderers", &renderers), ("windows", &windows)],
                    )
                } else {
                    let last = data["events"][name]
                        .as_i64()
                        .map(|t| match age(data, t) {
                            d if d >= 86400 => tf(
                                "Last event {days}d earlier",
                                &[("days", &(d / 86400).to_string())],
                            ),
                            _ => tf("Last event {time}", &[("time", &clock(t))]),
                        })
                        .unwrap_or_else(|| t("No recent event").into());
                    let count = profiles(data, name).len().to_string();
                    let template = if count == "1" {
                        "{last}, {profiles} profile"
                    } else {
                        "{last}, {profiles} profiles"
                    };
                    tf(template, &[("last", &last), ("profiles", &count)])
                };
                self.label(&detail, 58., y + 35., 240., 12., false);
                let (text, ok) = summary(data, name);
                self.indicator(text, ok, 315., y + 25., 127.);
                self.button(
                    t("Details"),
                    442.,
                    y + 17.,
                    80.,
                    Action::Show(Details(name)),
                );
            }
            self.build_row(&report, TERMINAL + 71.);
        }
        // Remote machines get plan usage when their streams carry it.
        let mut top = TERMINAL + 113.;
        if !data.is_null() && self.w.machine.borrow().is_empty() {
            // The same gap as above the Terminal heading.
            top = self.usage_rows(top + 22.);
        }
        // Every duplicate registration gets its own warning, not only the first one.
        for finding in diagnosis::direct_findings(data) {
            self.symbol(
                "exclamationmark.triangle.fill",
                rect(2., top + 2., 15., 15.),
                &NSColor::systemOrangeColor(),
            );
            self.note(&finding.text(), 22., top, 504., 40.);
            top += 38.;
        }
        let footer = top.max(TERMINAL + 123.);
        if data.is_null() && report.job.is_some() {
            self.note(t("Reading agent profiles and tmux status… You can switch machines or keep using Settings."),2.,64.,503.,60.);
        }
        self.button(
            t("Diagnostics"),
            0.,
            footer,
            118.,
            Action::Show(Diagnostics),
        );
        self.refresh_button(&report, footer);
        footer + 40.
    }
    fn details(&self, name: &'static str) -> f64 {
        let report = self.w.current();
        let d = &report.data;
        let p = profiles(d, name);
        self.button(
            t("‹ Integrations"),
            0.,
            0.,
            126.,
            Action::Show(Integrations),
        );
        let machine = self.w.machine.borrow();
        self.label(
            if machine.is_empty() {
                t("This Mac")
            } else {
                &machine
            },
            142.,
            6.,
            350.,
            14.,
            true,
        );
        let mut y = 53.;
        let migrate = p
            .iter()
            .any(|r| r["legacy"].is_string() || r["direct"] == true);
        let staged = p.iter().any(|r| r["migration"].is_string());
        let verb = if name == "tmux" {
            self.group(y, 2);
            self.row(
                y,
                t("Shared renderer"),
                &tf(
                    "{renderers} active, {windows} windows",
                    &[
                        ("renderers", &d[name]["renderers"].to_string()),
                        (
                            "windows",
                            &d[name]["windows"].as_u64().unwrap_or_default().to_string(),
                        ),
                    ],
                ),
            );
            self.row(
                y + 66.,
                t("Installed binary"),
                if d[name]["current"] == true {
                    t("Matches this app")
                } else {
                    t("The installed binary differs or is missing")
                },
            );
            y += 148.;
            self.note(t("Restart reloads the shared sidebar configuration and relaunches sidebar renderers. Regular terminal panes stay open."),2.,y,520.,48.);
            y += 55.;
            if d[name]["installed"] != true {
                t("Install Sidebar")
            } else if d[name]["current"] != true {
                t("Update & Restart")
            } else {
                t("Restart Renderer")
            }
        } else {
            if !p.is_empty() {
                self.group(y, p.len());
            }
            for row in p {
                let version = row["version"]
                    .as_str()
                    .filter(|s| !s.is_empty())
                    .unwrap_or("–");
                let enabled = if row["enabled"] == true {
                    t("Enabled")
                } else {
                    t("Disabled or missing")
                };
                let source = if row["cacheMissing"] == true {
                    t("Cache missing")
                } else if row["direct"] == true && row["enabled"] == true {
                    t("Direct hooks + plugin")
                } else if row["direct"] == true {
                    t("Direct hooks")
                } else if row["migration"].is_string() {
                    t("Both plugins")
                } else if row["legacy"].is_string() {
                    t("Previous plugin")
                } else if row["current"] == true {
                    t("Current")
                } else {
                    t("Check installation")
                };
                let review = diagnosis::trust_label(row)
                    .map(|label| tf(" ({label})", &[("label", &label)]))
                    .unwrap_or_default();
                let detail = tf(
                    "{enabled}, version {version}, {source}{review}",
                    &[
                        ("enabled", enabled),
                        ("version", version),
                        ("source", source),
                        ("review", &review),
                    ],
                );
                self.row(
                    y,
                    row["profile"].as_str().unwrap_or(t("Profile")),
                    row["error"].as_str().unwrap_or(&detail),
                );
                y += 66.;
            }
            y += 17.;
            // Every problem gets its own paragraph. The default hint shows only when none exists.
            let findings = diagnosis::profile_findings(d, name);
            if findings.is_empty() {
                let hint = match name {
                    "codex" => t(
                        "Codex reports how many hooks are enabled and trusted in each profile. Review pending hooks in /hooks.",
                    ),
                    "pi" => super::pi_reload(),
                    _ => t(
                        "Open a new Claude Code session or run /reload-plugins. Remove any manual --plugin-dir override after migration.",
                    ),
                };
                self.note(hint, 1., y, 522., 51.);
                y += 56.;
            }
            for finding in &findings {
                self.note(&finding.text(), 1., y, 522., 51.);
                y += 56.;
            }
            if p.iter().any(|r| r["cacheMissing"] == true) && !migrate {
                t("Repair Plugin")
            } else if staged {
                t("Finish Migration")
            } else if migrate {
                t("Migrate Plugin")
            } else if p.iter().all(|r| r["version"].is_null()) {
                t("Install Plugin")
            } else if p.iter().any(|r| r["version"] != d["version"]) {
                t("Update Plugin")
            } else {
                t("Repair Plugin")
            }
        };
        let available = d[name]["available"] == true;
        self.label(
            if available {
                t("Applies to the machine shown above.")
            } else {
                t("Install this command-line tool first.")
            },
            1.,
            y + 6.,
            319.,
            12.,
            false,
        );
        self.button(verb, 360., y, 168., Action::Install(name, migrate))
            .setEnabled(
                available
                    && report.can_install()
                    && !(name == "codex" && p.iter().any(|r| r["direct"] == true)),
            );
        y += 53.;
        if let Some(sessions) = d[name]["sessions"].as_array().filter(|s| !s.is_empty()) {
            self.label(t("Session hooks"), 1., y, 340., 14., true);
            y += 27.;
            self.group(y, sessions.len());
            for session in sessions {
                let pane = session["pane"]
                    .as_str()
                    .filter(|s| !s.is_empty())
                    .unwrap_or(t("Terminal"));
                let profile = session["profile"].as_str().unwrap_or("");
                let id = session["session"]
                    .as_str()
                    .unwrap_or("")
                    .chars()
                    .rev()
                    .take(8)
                    .collect::<String>()
                    .chars()
                    .rev()
                    .collect::<String>();
                self.label(
                    &tf(
                        "{pane} ({profile}, session {id})",
                        &[("pane", pane), ("profile", profile), ("id", &id)],
                    ),
                    14.,
                    y + 12.,
                    348.,
                    13.,
                    true,
                );
                let last = session["lastEvent"]
                    .as_i64()
                    .map(|v| tf("Last event {time}", &[("time", &clock(v))]))
                    .unwrap_or_else(|| t("No matching hook recorded").into());
                self.label(&last, 14., y + 34., 340., 12., false);
                let (label, ok) = match session["health"].as_str() {
                    Some("recent") => (t("Recent events"), true),
                    Some("quiet") => (t("Quiet"), true),
                    Some("gap") => (t("Possible gap"), false),
                    _ => (t("No events yet"), false),
                };
                self.indicator(label, ok, 369., y + 24., 145.);
                y += 66.;
            }
            y += 15.;
        }
        y
    }
    /// One line per part of the system, from data the app already holds.
    fn health(c: &Controller, w: &Window) -> Vec<Health> {
        let server = c.state().server_view.borrow().clone();
        let phone = w.phone.borrow().clone();
        let devices = phone["devices"].as_array().cloned().unwrap_or_default();
        let mut rows = vec![server_health(server.as_ref())];
        rows.push(forwarding_health(server.as_ref(), &phone));
        rows.push(auth_health(server.as_ref(), &devices));
        let worker_error = c.state().config_error.borrow().clone();
        let editor_ok = w.editor.borrow().is_some();
        rows.push(config_health(
            worker_error.as_deref(),
            server.as_ref(),
            editor_ok,
            Self::saved_differs(w, server.as_ref()),
        ));
        let machines = w.machines();
        let failed = machines
            .iter()
            .filter(|(name, _)| w.report(name).failed)
            .count();
        rows.push(Health::new(
            t("Machines"),
            tf(
                "{configured} configured, {failed} failed the last check.",
                &[
                    ("configured", &machines.len().to_string()),
                    ("failed", &failed.to_string()),
                ],
            ),
            failed == 0,
            Some((t("Machines"), Action::Show(Machines))),
        ));
        rows.push(integration_health(&w.report("").data));
        if crate::navigation::control_refused() {
            rows.push(Health::new(
                t("Ghostty tabs"),
                t("macOS blocks control of Ghostty, so a jump finds no tab."),
                false,
                Some((t("Allow…"), Action::Automation)),
            ));
        }
        let (sessions, attention) = c.state().snapshot.borrow().as_ref().map_or((0, 0), |s| {
            (s.groups.iter().map(|g| g.rows.len()).sum(), s.attention)
        });
        rows.push(Health::new(
            t("Sessions"),
            tf(
                "{sessions} sessions listed, {attention} need you.",
                &[
                    ("sessions", &sessions.to_string()),
                    ("attention", &attention.to_string()),
                ],
            ),
            true,
            None,
        ));
        rows
    }
    /// The saved fields that the running listener does not use yet.
    fn saved_differs(w: &Window, server: Option<&server::Snapshot>) -> Vec<&'static str> {
        let editor = w.editor.borrow();
        let (Some(editor), Some(running)) =
            (editor.as_ref(), server.and_then(|s| s.running.as_ref()))
        else {
            return Vec::new();
        };
        let saved = &editor.config;
        let mut names = Vec::new();
        if saved.server.port != running.port {
            names.push(t("port"));
        }
        if saved.agents.discovery_ttl != running.discovery {
            names.push(t("discovery interval"));
        }
        if saved.agents.transcript_idle_interval != running.idle {
            names.push(t("idle interval"));
        }
        if saved.safety.refuse_on_prompt != running.refuse {
            names.push(t("prompt protection"));
        }
        if saved.agent_messages.enabled != running.agent_messages {
            names.push(t("agent messages"));
        }
        if saved.safety.extra_roots != running.extra_roots {
            names.push(t("file preview folders"));
        }
        names
    }
    /// The text that Copy Diagnostic Report puts on the pasteboard, before redaction.
    /// It holds status only, never transcript text.
    pub(super) fn report_text(c: &Controller, w: &Window) -> String {
        let mut lines = vec![tf(
            "Remote Come Troll {version} diagnostic report",
            &[("version", env!("CARGO_PKG_VERSION"))],
        )];
        for row in Self::health(c, w) {
            let mark = if row.ok { t("ok") } else { t("attention") };
            lines.push(tf(
                "{name}: {detail} ({mark})",
                &[("name", row.name), ("detail", &row.detail), ("mark", mark)],
            ));
        }
        if let Some(running) = c
            .state()
            .server_view
            .borrow()
            .as_ref()
            .and_then(|s| s.running.clone())
        {
            lines.push(tf(
                "Running settings: port {port}, discovery {discovery}s, idle {idle}s, prompt protection {protection}.",
                &[
                    ("port", &running.port.to_string()),
                    ("discovery", &running.discovery.to_string()),
                    ("idle", &running.idle.to_string()),
                    ("protection", if running.refuse { t("on") } else { t("off") }),
                ],
            ));
        }
        let mut machines = vec![(String::new(), t("This Mac").to_owned())];
        machines.extend(
            w.machines()
                .into_iter()
                .map(|(name, _)| (name.clone(), name)),
        );
        for (key, name) in machines {
            let report = w.report(&key);
            let state = reachability(&report).map_or(t("Not checked"), |(text, _)| text);
            lines.push(tf(
                "Machine {name}: {state}.",
                &[("name", &name), ("state", state)],
            ));
            for line in machine_lines(&report) {
                lines.push(format!("  {line}"));
            }
            for finding in diagnosis::machine_findings(&report.data) {
                lines.push(format!("  {}", finding.text()));
            }
        }
        let home = std::env::var("HOME").unwrap_or_default();
        let text = lines.join("\n");
        if home.len() > 1 {
            text.replace(&home, "~")
        } else {
            text
        }
    }
    fn diagnostics(&self) -> f64 {
        let rows = Self::health(self.c, self.w);
        self.label(t("This Mac and its server"), 1., 0., 300., 14., true);
        self.group_rows(24., rows.len(), 48.);
        for (i, row) in rows.iter().enumerate() {
            let y = 24. + 48. * i as f64;
            self.label(row.name, 14., y + 7., 130., 13., true);
            self.label(&row.detail, 14., y + 26., 300., 11., false);
            self.indicator(
                if row.ok { t("OK") } else { t("Attention") },
                row.ok,
                330.,
                y + 15.,
                92.,
            );
            if let Some((label, action)) = row.action.clone() {
                self.button_sized(label, 424., y + 10., 96., 28., action);
            }
        }
        let mut y = 24. + 48. * rows.len() as f64 + 10.;
        self.button(t("Copy Diagnostic Report"), 0., y, 196., Action::CopyReport);
        self.note(
            t("Copies status only. Tokens, keys, pairing codes and transcript text are left out."),
            204.,
            y + 2.,
            320.,
            30.,
        );
        y += 52.;
        self.label(t("Machine components"), 1., y, 300., 14., true);
        y += 24.;
        self.machine_diagnostics(y)
    }
    fn machine_diagnostics(&self, o: f64) -> f64 {
        self.picker_at(o);
        let report = self.w.current();
        let d = &report.data;
        if d.is_null() {
            // A failed check shows its reason. It never keeps the Checking text.
            let text = match state::inspection(report.job.is_some(), report.failed, false) {
                state::Inspection::Checking => t("Checking the selected machine…").to_owned(),
                state::Inspection::Failed => report.message.clone(),
                _ => t("Not checked yet. Choose Check Again.").to_owned(),
            };
            self.note(&text, 2., o + 45., 520., 48.);
            self.refresh_button(&report, o + 100.);
            return o + 160.;
        }
        self.build_row(&report, o + 45.);
        self.group(o + 96., 3);
        for (i, (key, label, hint, component, verb)) in [
            (
                "runtime",
                "Recorder and SSH stream",
                "Collects events for this machine",
                "runtime",
                "Update",
            ),
            (
                "marketplace",
                "Plugin marketplace",
                "Hooks for Claude Code, Codex and Pi",
                "repair",
                "Repair…",
            ),
            (
                "tmux",
                "Shared tmux sidebar",
                "Keeps existing terminal panes open",
                "tmux",
                "Restart…",
            ),
        ]
        .iter()
        .enumerate()
        {
            let y = o + 96. + i as f64 * 66.;
            let absent = *key == "tmux" && d["tmux"]["installed"] != true;
            let ok = if *key == "tmux" {
                d["tmux"]["current"] == true
            } else {
                d[*key] == true
            };
            self.row(y, t(label), t(hint));
            self.indicator(
                if absent {
                    t("Optional")
                } else if ok {
                    t("Current")
                } else {
                    t("Needs update")
                },
                ok || absent,
                300.,
                y + 24.,
                110.,
            );
            if !absent {
                self.button_sized(
                    t(verb),
                    420.,
                    y + 19.,
                    98.,
                    28.,
                    Action::Install(component, false),
                )
                .setEnabled(report.can_install());
            }
        }
        let y = o + 307.;
        self.button(t("Agents"), 0., y, 87., Action::Show(Integrations));
        self.button(t("Local Logs"), 90., y, 112., Action::Logs);
        self.refresh_button(&report, y);
        self.button(
            t("Repair Machine…"),
            207.,
            y,
            194.,
            Action::Install("repair", false),
        )
        .setEnabled(report.can_install());
        let mut y = y + 45.;
        let mut findings = diagnosis::machine_findings(d);
        for agent in AGENTS {
            let (status, ok) = summary(d, agent);
            if !ok && d[agent]["available"] == true {
                findings.push(diagnosis::Finding::new(
                    tf(
                        "{name} needs attention.",
                        &[("name", title(Details(agent)))],
                    ),
                    &tf("Status: {status}.", &[("status", status)]),
                    t("Choose Integrations for this machine in Machines to see each profile."),
                ));
            }
        }
        if findings.is_empty() {
            self.note(t("No compatibility issues detected. Repair Machine works on the whole machine and keeps agent approvals and personal settings."), 2., y, 521., 48.);
            y += 49.;
        }
        for finding in &findings {
            self.note(&finding.text(), 2., y, 521., 48.);
            y += 49.;
        }
        y + 8.
    }
    fn welcome(&self) -> f64 {
        self.note(t("Choose the agents you use on this Mac. You can return to Guided Setup in General at any time."),2.,1.,515.,32.);
        let report = self.w.report("");
        let d = &report.data;
        let rows = AGENTS.iter().chain(&["tmux"]);
        self.group(40., AGENTS.len() + 1);
        for (i, name) in rows.enumerate() {
            let y = 40. + ROW * i as f64;
            let available = d[name]["available"] == true;
            let note = if report.job.is_some() && d.is_null() {
                t("Checking this Mac…").to_owned()
            } else if available {
                if *name == "tmux" {
                    tf("{status}. Optional.", &[("status", summary(d, name).0)])
                } else {
                    tf("{status}.", &[("status", summary(d, name).0)])
                }
            } else if *name == "tmux" {
                t("Command-line tool not detected. Optional.").to_owned()
            } else {
                t("Command-line tool not detected.").to_owned()
            };
            self.row(y, title(Details(name)), &note);
            self.button(t("Set Up…"), 429., y + 17., 92., Action::SetUp(name))
                .setEnabled(available);
        }
        let mut y = 50. + ROW * (AGENTS.len() + 1) as f64;
        let steps = if report.job.is_some() && d.is_null() {
            vec![t("Checking this Mac…").to_owned()]
        } else {
            required_steps(d)
        };
        let heading = if steps.is_empty() {
            t("Every required step is done.")
        } else {
            t("Remaining required steps")
        };
        self.label(heading, 1., y, 400., 13., true);
        y += 22.;
        for step in &steps {
            self.label(&format!("• {step}"), 8., y, 512., 12., false);
            y += 20.;
        }
        y += 8.;
        self.note(t("Optional: add another machine in Machines, and turn on web and phone access in Web & Phone."),1.,y,510.,32.);
        y += 42.;
        self.button(t("Add a Machine…"), 1., y, 150., Action::Show(Machines));
        self.button(t("Web & Phone…"), 158., y, 144., Action::Show(Phone));
        self.button(t("Done"), 435., y, 90., Action::Finish);
        y + 50.
    }
    fn advanced(&self) -> f64 {
        let ed = self.w.editor.borrow();
        let Some(ed) = ed.as_ref() else {
            self.button(t("Open Configuration File"), 0., 12., 210., Action::File);
            return 200.;
        };
        let running = self
            .c
            .state()
            .server_view
            .borrow()
            .as_ref()
            .and_then(|s| s.running.clone());
        self.group(3., 4);
        let defaults = rc_troll_config::Config::default().agents;
        let config = &ed.config;
        for (key, y, name, label, default, minimum, saved, live) in [
            (
                "discovery",
                3.,
                "Agent Discovery",
                "Discovery interval",
                defaults.discovery_ttl,
                0.1,
                config.agents.discovery_ttl,
                running.as_ref().map(|r| r.discovery),
            ),
            (
                "idle",
                69.,
                "Idle Transcript Check",
                "Idle interval",
                defaults.transcript_idle_interval,
                0.5,
                config.agents.transcript_idle_interval,
                running.as_ref().map(|r| r.idle),
            ),
        ] {
            let effective = live
                .filter(|value| *value != saved)
                .map(|value| {
                    tf(
                        " The server runs {value}.",
                        &[("value", &value.to_string())],
                    )
                })
                .unwrap_or_default();
            self.label(t(name), 14., y + 13., 300., 13., true);
            self.field(
                key,
                &field_value(config, key).unwrap_or_default(),
                t(label),
                415.,
                y + 20.,
                96.,
            );
            let error = self.w.field_errors.borrow().get(key).cloned();
            let conflict = self.w.conflicts.borrow().get(key).cloned();
            if let Some(error) = error {
                self.warning(&error, 14., y + 35., 300.);
            } else if let Some(file) = conflict {
                self.warning(
                    &tf(
                        "The file now says {file}. Apply keeps yours.",
                        &[("file", &file)],
                    ),
                    14.,
                    y + 35.,
                    300.,
                );
                self.button_sized(t("Revert"), 330., y + 19., 80., 28., Action::Revert(key));
            } else {
                self.label(
                    &tf(
                        "Seconds. Default {default}. Minimum {minimum}.{effective}",
                        &[
                            ("default", &default.to_string()),
                            ("minimum", &minimum.to_string()),
                            ("effective", &effective),
                        ],
                    ),
                    14.,
                    y + 34.,
                    398.,
                    12.,
                    false,
                );
            }
        }
        let protection = match running.as_ref().map(|r| r.refuse) {
            Some(live) if live != self.w.refuse.get() => t(
                "Refuse remote input during a pending prompt. Saves now. The server has not applied it yet.",
            ),
            _ => t("Refuse remote input during a pending prompt. Saves now."),
        };
        self.toggle(
            135.,
            t("Protect Confirmation Prompts"),
            protection,
            self.w.refuse.get(),
            Action::Protect,
        );
        let messages = config.agent_messages.enabled;
        let allows = match running.as_ref().map(|r| r.agent_messages) {
            Some(live) if live != messages => {
                t("They can ask any session. The server has not applied this yet.")
            }
            _ => t("They can ask any session and read its reply. Saves now."),
        };
        self.toggle(
            201.,
            t("Let agents send messages to each other"),
            allows,
            messages,
            Action::AgentMessages,
        );
        self.button(
            t("Restore Defaults"),
            236.,
            280.,
            140.,
            Action::RestoreAdvancedDefaults,
        );
        self.button(t("Apply Changes"), 388., 280., 140., Action::SaveAdvanced);
        self.group_rows(328., 1, 86.);
        self.label(t("File Previews"), 14., 341., 300., 13., true);
        let mut previews = state::preview_text(&config.safety);
        if running
            .as_ref()
            .is_some_and(|r| r.extra_roots != config.safety.extra_roots)
        {
            previews.push_str(t(" The server still uses the previous folders."));
        }
        self.note(&previews, 14., 362., 500., 48.);
        self.group(426., 2);
        self.row(
            426.,
            t("Configuration File"),
            &ed.path().display().to_string(),
        );
        self.button(t("Open TOML"), 403., 443., 118., Action::File);
        self.row(492., t("Logs"), t("Recorder and server logs on this Mac."));
        self.button(t("Open Logs"), 403., 509., 118., Action::Logs);
        // Rotating removes the pipe identity file, so the address changes. Phones need a new code.
        self.group(558., 1);
        self.label(t("Endpoint Identity"), 14., 571., 360., 13., true);
        self.note(
            t("Changes the address and disconnects clients. Phones scan a new code. Use only if a key may be exposed."),
            14.,
            592.,
            360.,
            30.,
        );
        let owned = self
            .c
            .state()
            .server_view
            .borrow()
            .as_ref()
            .is_some_and(|snapshot| snapshot.status == server::Status::Owned);
        self.button(
            t("Rotate Address…"),
            380.,
            575.,
            140.,
            Action::Server(server::Action::Phone(PhoneAction::Rotate)),
        )
        .setEnabled(owned);
        642.
    }
    fn phone(&self) -> f64 {
        use server::{Action as S, Status};
        let ed = self.w.editor.borrow();
        let Some(ed) = ed.as_ref() else { return 0. };
        let server = self.c.state().server_view.borrow().clone();
        let Some(server) = server else {
            self.note(t("Checking the web server…"), 2., 8., 514., 36.);
            return 50.;
        };
        let state = server.status;
        if state == Status::Unavailable {
            // A failed read is not the same as a stopped server, so it has its own text and action.
            self.note(
                t("The web server did not answer. Its state is unknown, so it is not shown as stopped."),
                2.,
                8.,
                514.,
                48.,
            );
            self.button(
                t("Check Again"),
                398.,
                64.,
                122.,
                Action::Server(S::Inspect),
            );
            return 110.;
        }
        let owned = state == Status::Owned;
        let idle = self.w.pending.borrow().is_none();
        self.group(3., 4);
        let address = match state {
            Status::External => tf(
                "Independent server at {address}",
                &[("address", &server.address)],
            ),
            Status::Occupied => tf(
                "Another program uses {address}",
                &[("address", &server.address)],
            ),
            _ => server.address.clone(),
        };
        self.row(3., t("Web Server"), &address);
        if owned || (state == Status::External && server.console.is_none()) {
            let x = if owned { 263. } else { 390. };
            self.button(t("Open Console"), x, 20., 130., Action::Server(S::Open))
                .setEnabled(idle);
        }
        if owned || state == Status::Off {
            self.button(
                if owned {
                    t("Stop Server")
                } else {
                    t("Start Server")
                },
                398.,
                20.,
                122.,
                Action::Server(if owned { S::Stop } else { S::Start }),
            )
            .setEnabled(idle);
        }
        self.label(t("Local Port"), 14., 82., 300., 13., true);
        let error = self.w.field_errors.borrow().get("port").cloned();
        let conflict = self.w.conflicts.borrow().get("port").cloned();
        if let Some(error) = error {
            self.warning(&error, 14., 104., 300.);
        } else if let Some(file) = conflict {
            self.warning(
                &tf(
                    "The file now says {file}. Apply keeps yours.",
                    &[("file", &file)],
                ),
                14.,
                104.,
                230.,
            );
            self.button_sized(t("Revert"), 244., 88., 76., 28., Action::Revert("port"));
        } else {
            self.label(
                t("Listen on this Mac’s loopback interface."),
                14.,
                103.,
                300.,
                12.,
                false,
            );
        }
        self.field(
            "port",
            &field_value(&ed.config, "port").unwrap_or_default(),
            t("Port"),
            324.,
            90.,
            101.,
        );
        self.button(t("Apply"), 430., 86., 90., Action::SavePort)
            .setEnabled(state != Status::External);
        self.toggle(
            135.,
            t("Share When Server Starts"),
            t("A startup preference. Start Sharing below works now."),
            ed.config.connect.enabled,
            Action::ShareAtLaunch,
        );
        self.toggle(
            201.,
            t("Remember Server State"),
            t("Restore this app’s server on or off at launch."),
            !flag("forgetServer"),
            Action::Flag("forgetServer"),
        );
        let (card, height) = Self::build_live(self.c, self.w, PHONE_CARD_TOP);
        self.v.addSubview(&card);
        self.w.live.borrow_mut().parent = Some(self.v.clone());
        PHONE_CARD_TOP + height
    }
    /// Build the phone card at `top` and record its parts for in-place updates.
    fn build_live(c: &'a Controller, w: &'a Window, top: f64) -> (Retained<view::ListView>, f64) {
        w.forget(&[Region::Live]);
        w.live.replace(Live {
            top,
            digest: state::phone_digest(&w.phone.borrow()),
            ..Live::default()
        });
        let l = Self::on(c, w, view::ListView::make(c.mtm()), Region::Live);
        let card = l.box_at(
            rect(0., 0., WIDTH, 0.),
            &NSColor::controlBackgroundColor(),
            12.,
        );
        let height = l.phone_card();
        card.setFrame(rect(0., 0., WIDTH, height));
        l.v.setFrame(rect(0., top, WIDTH, height));
        w.live.borrow_mut().view = Some(l.v.clone());
        w.live_builds.set(w.live_builds.get() + 1);
        (l.v.clone(), height)
    }
    /// Replace the phone card alone. The fields above it and the scroll offset stay.
    pub(super) fn live(c: &'a Controller, w: &'a Window) {
        let (old, parent, top) = {
            let live = w.live.borrow();
            (live.view.clone(), live.parent.clone(), live.top)
        };
        let (Some(old), Some(parent)) = (old, parent) else {
            return;
        };
        let (card, height) = Self::build_live(c, w, top);
        old.removeFromSuperview();
        parent.addSubview(&card);
        w.live.borrow_mut().parent = Some(parent.clone());
        let visible = w
            .chrome
            .borrow()
            .as_ref()
            .map_or(0., |chrome| chrome.scroll.contentSize().height);
        let mut frame = parent.frame();
        frame.size.height = (top + height).max(visible);
        parent.setFrame(frame);
    }
    /// The phone state that the drawn card shows, without device ages.
    pub(super) fn live_digest(_: &Controller, w: &Window) -> Value {
        w.live.borrow().digest.clone()
    }
    /// Set the countdown and the device ages in place. Nothing is rebuilt.
    pub(super) fn live_texts(_: &Controller, w: &Window) {
        let phone = w.phone.borrow();
        let live = w.live.borrow();
        if let Some(note) = &live.note {
            let text = pair_note(&phone);
            note.setStringValue(&ns(&text));
            note.setToolTip(Some(&ns(&text)));
        }
        for device in phone["devices"].as_array().into_iter().flatten() {
            let Some(label) = state::device_id(device).and_then(|id| live.rows.get(id)) else {
                continue;
            };
            label.setStringValue(&ns(&state::device_row_text(device)));
        }
    }
    /// The phone card in its own coordinates. Returns its height.
    fn phone_card(&self) -> f64 {
        use server::{Action as S, Status};
        self.label(t("Phone access"), 14., 17., 250., 14., true);
        let server = self.c.state().server_view.borrow().clone();
        let status = server.as_ref().map(|s| s.status);
        if status != Some(Status::Owned) {
            let text = match status {
                Some(Status::External) => server
                    .as_ref()
                    .and_then(|s| s.console.clone())
                    .map(|guidance| tf("An independent server is running. Manage its devices in its web console. {guidance}", &[("guidance", &guidance)]))
                    .unwrap_or_else(|| t("An independent server is running. Manage its devices in its web console.").into()),
                Some(Status::Occupied) => t("Another program uses this port. Choose another port above, then start the server.").into(),
                _ => t("Start this app’s server to pair your phone.").into(),
            };
            self.note(&text, 14., 48., 502., 64.);
            return 122.;
        }
        let phone = self.w.phone.borrow();
        let active = phone["running"] == true;
        let idle = self.w.pending.borrow().is_none();
        // Stop also ends the tries of the server to start remote access again.
        let wanted = state::sharing_wanted(&phone);
        let a = if wanted {
            PhoneAction::Stop
        } else {
            PhoneAction::Start
        };
        self.button(
            if wanted {
                t("Stop Sharing")
            } else {
                t("Start Sharing")
            },
            380.,
            12.,
            140.,
            Action::Server(S::Phone(a)),
        )
        .setEnabled(idle);
        // A QR code exists only for a live code. The server sends an empty link until then.
        let live = state::live_uri(&phone, super::now() as u64);
        if let Some(uri) = live {
            self.qr(uri, QR_TOP);
        }
        // The device list shows whenever the web server runs, even with remote access off.
        let devices = phone["devices"].as_array().map_or(&[][..], Vec::as_slice);
        self.label(
            &state::count_line(
                state::connected_count(devices),
                state::enrolled_count(devices),
            ),
            212.,
            44.,
            176.,
            13.,
            true,
        );
        let note = self.note(&pair_note(&phone), 212., 84., 308., 40.);
        self.w.live.borrow_mut().note = Some(note);
        let mut y: f64 = if active {
            // Only the owner's explicit action issues a code. The label names the replacement.
            self.button(
                state::pair_button_label(live.is_some()),
                212.,
                132.,
                150.,
                Action::Server(S::Phone(PhoneAction::Pair)),
            )
            .setEnabled(idle);
            self.button(t("Refresh"), 396., 132., 124., Action::Server(S::Inspect));
            176.
        } else {
            132.
        };
        // A live code draws its QR code down the left column, so the device list starts below it.
        if live.is_some() {
            y = y.max(QR_TOP + QR_SIZE + 12.);
        }
        for device in devices {
            self.device_row(device, y, idle);
            y += 26.;
        }
        // Revoke all comes last, below the list it affects.
        if state::any_enrolled(devices) {
            self.button(
                t("Revoke all devices"),
                376.,
                y + 6.,
                144.,
                Action::Server(S::Revoke(None)),
            )
            .setEnabled(idle);
            y += 38.;
        }
        y + 8.
    }
    /// One device row: the label and fingerprint, its state, then Revoke for an enrolled device.
    fn device_row(&self, device: &Value, y: f64, idle: bool) {
        use server::Action as S;
        let revoke = state::device_id(device).filter(|_| state::can_revoke(device));
        // The text stops before Revoke when there is one, and runs to the card edge when not.
        let width = if revoke.is_some() { 420. } else { 506. };
        let label = self.label(
            &state::device_row_text(device),
            14.,
            y + 6.,
            width,
            12.,
            false,
        );
        if let Some(id) = state::device_id(device) {
            label.setToolTip(Some(&ns(id)));
            self.w.live.borrow_mut().rows.insert(id.to_owned(), label);
        }
        if let Some(id) = revoke {
            self.button_sized(
                t("Revoke"),
                444.,
                y,
                76.,
                24.,
                Action::Server(S::Revoke(Some(id.to_owned()))),
            )
            .setEnabled(idle);
        }
    }
    /// The apply stage of the port, shown in the footer of Web & Phone. The worker's
    /// parse error comes first, then the reload error of the running server.
    fn port_note(c: &Controller, w: &Window) -> Option<String> {
        let saved = w.editor.borrow().as_ref()?.config.server.port;
        let server = c.state().server_view.borrow().clone()?;
        let config_error = c
            .state()
            .config_error
            .borrow()
            .clone()
            .or_else(|| Some(server.config_error.clone()).filter(|e| !e.is_empty()));
        let view = state::PortView {
            saved,
            edited: w.text("port").parse::<u16>().ok(),
            runtime: Some(&server),
            config_error: config_error.as_deref(),
            waiting: w.port_save.get().map(|at| at.elapsed()),
        };
        Some(state::port_message(state::port_stage(&view), &view))
    }
    fn qr(&self, uri: &str, top: f64) {
        let Ok(code) = qrcode::QrCode::new(uri) else {
            return;
        };
        let n = code.width();
        let step = (QR_SIZE / (n + 8) as f64).floor().max(1.);
        let width = (n + 8) as f64 * step;
        let draw = RcBlock::new(move |_: NSRect| {
            NSColor::whiteColor().setFill();
            NSBezierPath::bezierPathWithRect(rect(0., 0., width, width)).fill();
            NSColor::blackColor().setFill();
            for y in 0..n {
                for x in 0..n {
                    if code[(x, y)] == qrcode::Color::Dark {
                        NSBezierPath::bezierPathWithRect(rect(
                            (x + 4) as f64 * step,
                            (n + 3 - y) as f64 * step,
                            step,
                            step,
                        ))
                        .fill();
                    }
                }
            }
            Bool::YES
        });
        let img =
            NSImage::imageWithSize_flipped_drawingHandler(NSSize::new(width, width), false, &draw);
        let v = NSImageView::initWithFrame(
            NSImageView::alloc(self.m),
            rect(14., top, QR_SIZE, QR_SIZE),
        );
        v.setImage(Some(&img));
        self.v.addSubview(&v);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    /// Settings and the web page draw the same Claude and OpenAI logos.
    #[test]
    fn logos_match_the_web_page_symbols() {
        let page = include_str!("../../../server/web/page.html");
        for (id, svg) in [
            ("i-claude", CLAUDE_LOGO),
            ("i-openai", OPENAI_LOGO),
            ("i-ollama", OLLAMA_LOGO),
            ("i-pi", PI_MARK),
        ] {
            let svg = std::str::from_utf8(svg).unwrap();
            let path = |text: &str| {
                text.split(" d=\"")
                    .nth(1)
                    .and_then(|t| t.split('"').next())
                    .map(str::to_owned)
            };
            let symbol = page.split(&format!("<symbol id=\"{id}\"")).nth(1).unwrap();
            assert_eq!(path(svg), path(symbol), "{id}");
            assert!(path(svg).is_some_and(|d| d.len() > 100), "{id}");
        }
        for svg in [CLAUDE_LOGO, OPENAI_LOGO, OLLAMA_LOGO, PI_MARK] {
            let image = NSImage::initWithData(NSImage::alloc(), &NSData::with_bytes(svg));
            assert!(image.is_some_and(|i| i.size().width > 0.));
        }
    }
    #[test]
    fn usage_rows_name_the_state_and_the_meters() {
        use rc_troll_usage::{Probe, Provider, Reading, Span, Window};
        let reading = |probe| Reading {
            provider: Provider::Claude,
            read_at: 0,
            probe,
        };
        let meter = |span, model: Option<&str>, used| Window {
            span,
            model: model.map(str::to_owned),
            used_percent: used,
            resets_at: None,
        };
        let working = reading(Probe::Working {
            windows: vec![
                meter(Span::Session, None, 33.4),
                meter(Span::Weekly, None, 88.),
                meter(Span::Weekly, Some("Fable"), 0.),
            ],
        });
        assert_eq!(
            usage_status(Some(&working), false),
            ("5h 33%, 7d 88%, 7d Fable 0%".into(), "Working", true)
        );
        let missing = reading(Probe::Missing {
            reason: "claude is not installed".into(),
        });
        assert_eq!(
            usage_status(Some(&missing), false),
            ("claude is not installed".into(), "Not installed", false)
        );
        let failing = reading(Probe::Failing {
            reason: "timed out".into(),
        });
        assert_eq!(usage_status(Some(&failing), true).1, "Not working");
        assert_eq!(usage_status(None, true).1, "Checking…");
        assert_eq!(usage_status(None, false).1, "Not checked");
    }
    #[test]
    fn activity_and_duplicate_registration_are_independent() {
        let mut data = json!({"checkedAt":300,"events":{"claude":294},"claude":{"available":true,"profiles":[{"profile":".claude-lab","enabled":true,"direct":true}]}});
        assert_eq!(summary(&data, "claude"), ("Recent events", true));
        let warnings = diagnosis::direct_findings(&data);
        assert!(warnings[0].what.contains(".claude-lab"));
        data["checkedAt"] = json!(354);
        assert_eq!(summary(&data, "claude"), ("Quiet", true));
        data["claude"]["possibleMiss"] = json!(true);
        assert_eq!(summary(&data, "claude"), ("Possible gap", false));
    }

    #[test]
    fn an_idle_agent_is_not_unhealthy() {
        let data = json!({"runtime":true,"claude":{"available":true,"profiles":[{"profile":".claude","current":true,"enabled":true}]}});
        assert_eq!(summary(&data, "claude"), ("No events yet", true));
        assert!(required_steps(&data).is_empty());
    }

    #[test]
    fn setup_lists_what_a_check_found_and_keeps_others_optional() {
        assert_eq!(required_steps(&Value::Null).len(), 1);
        assert!(required_steps(&json!({"runtime":true}))[0].contains("Install"));
        let pending = json!({"runtime":false,"codex":{"available":true,"profiles":[{"profile":".codex","enabled":false}]}});
        let steps = required_steps(&pending);
        assert!(
            steps.iter().any(|s| s.starts_with("Codex: Setup needed")),
            "{steps:?}"
        );
        assert!(steps.iter().any(|s| s.contains("recorder")), "{steps:?}");
        assert!(
            !steps
                .iter()
                .any(|s| s.contains("tmux") || s.contains("phone"))
        );
    }

    #[test]
    fn pi_needs_a_setup_step_only_where_it_is_installed() {
        let mut data = json!({"runtime":true,"pi":{"available":true,"profiles":[{"profile":".pi","enabled":false}]}});
        assert_eq!(required_steps(&data), ["Pi: Setup needed. Choose Set Up…"]);
        assert!(!integration_health(&data).ok);
        data["pi"]["profiles"][0] = json!({"profile":".pi","enabled":true,"current":true});
        assert!(required_steps(&data).is_empty());
        data["pi"] = json!({"available":false,"profiles":[]});
        assert!(required_steps(&data)[0].contains("Install Claude Code, Codex or Pi"));
    }

    #[test]
    fn every_line_of_a_machine_card_fits_its_row() {
        let migrate = json!([{"enabled":true,"current":true,"reviewed":1,"migration":"ready"}]);
        let report = MachineReport {
            data: json!({
                "checkedAt":1,"runtime":false,"updateAvailable":true,
                "availableBuild":{"version":"10.10.10","sha256":"9afa4f394204"},
                "claude":{"available":true,"profiles":migrate},
                "codex":{"available":true,"profiles":migrate},
                "pi":{"available":true,"profiles":[{"enabled":true,"current":true}]},
                "tmux":{"available":true,"installed":true,"current":false},
            }),
            ..Default::default()
        };
        let lines = machine_lines(&report);
        assert!(lines[0].contains("Pi: Update recorder."), "{lines:?}");
        assert!(
            lines[1].contains("tmux sidebar: Update available."),
            "{lines:?}"
        );
        // 502 points hold about 86 characters of the system font at 12 points.
        for line in lines {
            assert!(line.chars().count() <= 80, "{line}");
        }
    }

    #[test]
    fn a_build_label_uses_parentheses() {
        assert_eq!(
            build_label(&json!({"version":"0.2.1","sha256":"9afa4f394204"})),
            "v0.2.1 (9afa4f39)"
        );
    }
}
