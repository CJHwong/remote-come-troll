//! Native AppKit controls in a fixed sidebar and a scrolling detail area.
use super::*;
use objc2::{AnyThread, runtime::Bool};
use objc2_foundation::{NSData, NSDate, NSDateFormatter};
pub(super) struct Layout<'a> {
    c: &'a Controller,
    w: &'a Window,
    v: Retained<view::ListView>,
    m: MainThreadMarker,
}
const WIDTH: f64 = 530.;
/// The top edge of the phone card, just below the Web Server card.
const PHONE_CARD_TOP: f64 = 208.;
/// The bottom edge of the QR code, which sits at y 251 and is 184 pt tall.
const PHONE_QR_BOTTOM: f64 = 435.;
/// Sets the phone card to run from its top edge down to `end`, with a small margin.
fn size_phone_card(card: &NSBox, end: f64) {
    card.setFrame(rect(0., PHONE_CARD_TOP, WIDTH, end - PHONE_CARD_TOP + 8.));
}
fn title(page: Page) -> &'static str {
    match page {
        General => "General",
        Machines => "Machines",
        Integrations => "Integrations",
        Phone => "Web & Phone",
        Advanced => "Advanced",
        Diagnostics => "Diagnostics",
        Welcome => "Welcome to Remote Come Troll",
        Details("claude") => "Claude Code",
        Details("codex") => "Codex",
        Details(_) => "tmux sidebar",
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
        return "Not installed".into();
    };
    let short = hash.chars().take(8).collect::<String>();
    match build["version"].as_str() {
        Some(version) => format!("v{version} · {short}"),
        None => format!("Build {short}"),
    }
}
fn summary(data: &Value, name: &str) -> (&'static str, bool) {
    if data[name]["available"] != true {
        return ("Not found", false);
    }
    if name == "tmux" {
        if data[name]["installed"] == true && data[name]["current"] == false {
            return ("Update available", false);
        }
        return if data[name]["renderers"].as_u64().unwrap_or_default() > 0 {
            ("Renderer active", true)
        } else if data[name]["windows"].is_null() {
            ("No server", false)
        } else {
            ("No renderer", false)
        };
    }
    let p = profiles(data, name);
    if name == "codex"
        && matches!(
            data["compatibility"]["cache"].as_str(),
            Some("missing" | "modified")
        )
    {
        return ("Check cache", false);
    }
    if p.iter().any(|r| r["cacheMissing"] == true) {
        return ("Missing plugin", false);
    }
    if p.iter().any(|r| r["error"].is_string()) {
        return ("Check failed", false);
    }

    if p.iter()
        .any(|r| r["enabled"] != true && r["direct"] != true)
    {
        return ("Setup needed", false);
    }
    if p.iter().any(diagnosis::untrusted_hooks) {
        return ("Review hooks", false);
    }
    if name == "codex" && p.iter().any(|r| r["reviewed"].is_null()) {
        return ("Trust unknown", false);
    }
    if p.iter().any(|r| r["migration"] == "ready") {
        return ("Finish migration", false);
    }
    if p.iter()
        .any(|r| r["current"] == false && r["enabled"] == true)
    {
        return ("Check plugin", false);
    }
    if data["sessionCheckFailed"] == true {
        return ("Scan failed", false);
    }
    if data[name]["possibleMiss"] == true {
        return ("Possible gap", false);
    }
    if p.iter().all(|r| r["current"] == true) && data["runtime"] != true {
        return ("Update recorder", false);
    }
    if let Some(ts) = data["events"][name].as_i64() {
        return if age(data, ts) < 60 {
            ("Recent events", true)
        } else {
            ("Quiet", true)
        };
    }
    ("No events yet", false)
}
impl<'a> Layout<'a> {
    pub(super) fn render(c: &'a Controller, w: &'a Window) {
        let m = c.mtm();
        let v = view::ListView::make(m);
        v.setFrame(rect(0., 0., 784., 572.));
        let l = Self { c, w, v, m };
        l.box_at(
            rect(194., 0., 590., 572.),
            &NSColor::windowBackgroundColor(),
            0.,
        );
        l.sidebar();
        let page = w.page.get();
        l.label(title(page), 220., 23., 492., 20., true);
        let body = Self {
            c,
            w,
            v: view::ListView::make(m),
            m,
        };
        let scroll =
            NSScrollView::initWithFrame(NSScrollView::alloc(m), rect(220., 68., 552., 451.));
        scroll.setHasVerticalScroller(true);
        // A legacy scroller stays drawn, so a user can see that more rows follow below the fold.
        scroll.setScrollerStyle(NSScrollerStyle::Legacy);
        scroll.setAutohidesScrollers(false);
        scroll.setDrawsBackground(false);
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
        body.v.setFrame(rect(0., 0., WIDTH, height.max(451.)));
        scroll.setDocumentView(Some(&body.v));
        l.v.addSubview(&scroll);
        let message = w.message.borrow();
        let status = if !message.is_empty() {
            message.clone()
        } else if page == Phone {
            l.port_note().unwrap_or_default()
        } else if page.uses_report() {
            w.current().footer(&w.machine.borrow())
        } else {
            String::new()
        };
        let config_error = c.state().config_error.borrow();
        l.note(
            config_error.as_deref().unwrap_or(&status),
            220.,
            522.,
            534.,
            46.,
        );
        w.window.setContentView(Some(&l.v));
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
    fn note(&self, s: &str, x: f64, y: f64, width: f64, h: f64) {
        let f = NSTextField::wrappingLabelWithString(&ns(s), self.m);
        f.setFont(Some(&NSFont::systemFontOfSize(12.)));
        f.setTextColor(Some(&NSColor::secondaryLabelColor()));
        f.setToolTip(Some(&ns(s)));
        f.setFrame(rect(x, y, width, h));
        self.v.addSubview(&f);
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
        self.box_at(
            rect(0., y, WIDTH, 66. * rows as f64),
            &NSColor::controlBackgroundColor(),
            12.,
        );
        for i in 1..rows {
            let b = NSBox::initWithFrame(
                NSBox::alloc(self.m),
                rect(13., y + i as f64 * 66., WIDTH - 26., 1.),
            );
            b.setBoxType(NSBoxType::Separator);
            self.v.addSubview(&b);
        }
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
        b.setTag(self.w.tag(action));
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
        self.wire(&b, a);
        self.v.addSubview(&b);
        b
    }
    fn field(&self, key: &'static str, text: &str, label: &str, x: f64, y: f64, width: f64) {
        let f = NSTextField::textFieldWithString(&ns(text), self.m);
        f.setPlaceholderString(Some(&ns(label)));
        f.setAccessibilityLabel(Some(&ns(label)));
        f.setFrame(rect(x, y, width, 25.));
        self.v.addSubview(&f);
        self.w.fields.borrow_mut().insert(key, f);
    }
    fn row(&self, y: f64, s: &str, note: &str) {
        self.label(s, 14., y + 13., 360., 13., true);
        self.label(note, 14., y + 34., 398., 12., false);
    }
    fn toggle(&self, y: f64, s: &str, note: &str, enabled: bool, a: Action) {
        self.row(y, s, note);
        let b = NSSwitch::initWithFrame(NSSwitch::alloc(self.m), rect(468., y + 20., 48., 26.));
        b.setAccessibilityLabel(Some(&ns(s)));
        b.setState(if enabled {
            NSControlStateValueOn
        } else {
            NSControlStateValueOff
        });
        self.wire(&b, a);
        self.v.addSubview(&b);
    }
    fn sidebar(&self) {
        let effect = NSVisualEffectView::initWithFrame(
            NSVisualEffectView::alloc(self.m),
            rect(0., 0., 194., 572.),
        );
        effect.setMaterial(NSVisualEffectMaterial::Sidebar);
        effect.setBlendingMode(NSVisualEffectBlendingMode::BehindWindow);
        self.v.addSubview(&effect);
        let icon = NSImageView::initWithFrame(NSImageView::alloc(self.m), rect(12., 64., 36., 36.));
        let image = NSImage::initWithData(
            NSImage::alloc(),
            &NSData::with_bytes(include_bytes!("../../../../apps/phone/assets/logo.png")),
        );
        icon.setImage(image.as_deref());
        icon.setImageScaling(NSImageScaling::ScaleProportionallyUpOrDown);
        self.v.addSubview(&icon);
        self.label("Remote Come Troll", 53., 64., 138., 13., true);
        self.label("Settings", 53., 84., 132., 11., false);
        for (i, (page, label, symbol)) in TABS.iter().enumerate() {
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
        let server = self.c.state().server_view.borrow();
        let Some(server) = server.as_ref() else {
            self.label("Checking server…", 16., 521., 165., 12., false);
            return;
        };
        let (label, ok) = match server.status {
            server::Status::Owned => ("Server running", true),
            server::Status::External => ("External server", true),
            server::Status::Occupied => ("Port in use", false),
            server::Status::Off => ("Server stopped", false),
            server::Status::Unavailable => ("Server not responding", false),
        };
        self.indicator(label, ok, 16., 521., 165.);
        self.label(&server.address, 16., 541., 166., 12., false);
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
        let login = login::state();
        self.group(4., 3);
        self.toggle(
            4.,
            "Open at Login",
            login::menu_title(login),
            login::enabled(login),
            Action::Login,
        );
        self.toggle(
            70.,
            "Remember Server State",
            "Restore the previous on or off state at launch.",
            !flag("forgetServer"),
            Action::Flag("forgetServer"),
        );
        self.toggle(
            136.,
            "Show Attention Badge",
            "Count sessions that need you in the menu bar.",
            !flag("hideBadge"),
            Action::Flag("hideBadge"),
        );
        self.group(231., 1);
        self.row(
            231.,
            "Guided Setup",
            "Detect agents and configure this Mac.",
        );
        self.button("Open Setup", 411., 248., 110., Action::Show(Welcome));
        self.label(
            &format!("Remote Come Troll version {}", env!("CARGO_PKG_VERSION")),
            1.,
            312.,
            520.,
            12.,
            false,
        );
        340.
    }
    fn machines(&self) -> f64 {
        self.note("Use a host alias from ~/.ssh/config. Test checks the SSH connection and reads integration status without changing the other machine.",2.,3.,520.,50.);
        self.field("alias", "", "SSH alias", 4., 58., 390.);
        self.button("Add Machine", 399., 54., 128., Action::Add);
        let machines = self.w.machines();
        self.group(105., machines.len() + 1);
        self.row(105., "This Mac", "Local sessions");
        self.button("Manage", 431., 122., 90., Action::Test(String::new()));
        let mut y = 171.;
        for (name, host) in machines {
            self.row(y, &name, &format!("SSH · {host}"));
            self.button(
                "Test & Manage",
                298.,
                y + 17.,
                127.,
                Action::Test(name.clone()),
            );
            let installing = self
                .w
                .reports
                .borrow()
                .get(&name)
                .is_some_and(|r| r.job == Some(Job::Installing));
            self.button("Remove", 427., y + 17., 94., Action::Remove(name))
                .setEnabled(!installing);
            y += 66.;
        }
        y + 12.
    }
    fn picker(&self) {
        // Each choice carries the configured name, the identity of the machine.
        let mut machines = vec![("This Mac".to_owned(), String::new())];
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
                rect(1., 1., 527., 32.),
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
                rect(1., 1., 527., 32.),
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
            Some(Job::Checking) => "Checking…",
            Some(Job::Installing) => "Updating…",
            None => "Check Again",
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
        self.label(&format!("Installed · {installed}"), 3., y, 372., 13., true);
        let note = if update {
            format!("Available · {available}")
        } else if ok {
            "Matches this app".into()
        } else {
            "Build information is missing. Choose Check Again.".into()
        };
        self.label(&note, 3., y + 20., 370., 12., false);
        if update {
            self.button(
                "Update Machine",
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
        self.picker();
        let report = self.w.current();
        let data = &report.data;
        if !data.is_null() {
            self.label("Agent plugins", 1., 57., 255., 14., true);
            self.label("At last check", 312., 58., 187., 12., false);
            self.group(82., 2);
            self.label("Terminal", 1., 236., 450., 14., true);
            self.group(260., 1);
            for (name, y, icon, color) in [
                ("claude", 82., "asterisk", NSColor::systemOrangeColor()),
                (
                    "codex",
                    148.,
                    "chevron.left.forwardslash.chevron.right",
                    NSColor::systemIndigoColor(),
                ),
                ("tmux", 260., "terminal", NSColor::systemTealColor()),
            ] {
                self.box_at(rect(14., y + 16., 34., 34.), &color, 9.);
                self.symbol(icon, rect(20., y + 22., 22., 22.), &NSColor::whiteColor());
                self.label(title(Details(name)), 58., y + 13., 240., 14., true);
                let detail = if name == "tmux" {
                    format!(
                        "{} shared renderer{} · {} windows",
                        data[name]["renderers"],
                        if data[name]["renderers"] == 1 {
                            ""
                        } else {
                            "s"
                        },
                        data[name]["windows"].as_u64().unwrap_or_default()
                    )
                } else {
                    let last = data["events"][name]
                        .as_i64()
                        .map(|t| match age(data, t) {
                            d if d >= 86400 => format!("Last event {}d earlier", d / 86400),
                            _ => format!("Last event {}", clock(t)),
                        })
                        .unwrap_or_else(|| "No recent event".into());
                    format!(
                        "{last} · {} profile{}",
                        profiles(data, name).len(),
                        if profiles(data, name).len() == 1 {
                            ""
                        } else {
                            "s"
                        }
                    )
                };
                self.label(&detail, 58., y + 35., 240., 12., false);
                let (text, ok) = summary(data, name);
                self.indicator(text, ok, 315., y + 25., 127.);
                self.button("Details", 442., y + 17., 80., Action::Show(Details(name)));
            }
            self.build_row(&report, 331.);
        }
        // Every duplicate registration gets its own warning, not only the first one.
        let mut top = 373.;
        for finding in diagnosis::direct_findings(data) {
            self.symbol(
                "exclamationmark.triangle.fill",
                rect(2., top + 2., 15., 15.),
                &NSColor::systemOrangeColor(),
            );
            self.note(&finding.text(), 22., top, 504., 40.);
            top += 38.;
        }
        let footer = top.max(383.);
        if data.is_null() && report.job.is_some() {
            self.note("Reading agent profiles and tmux status… You can switch machines or keep using Settings.",2.,64.,503.,60.);
        }
        self.button("Diagnostics", 0., footer, 118., Action::Show(Diagnostics));
        self.refresh_button(&report, footer);
        footer + 40.
    }
    fn details(&self, name: &'static str) -> f64 {
        let report = self.w.current();
        let d = &report.data;
        let p = profiles(d, name);
        self.button("‹ Integrations", 0., 0., 126., Action::Show(Integrations));
        let machine = self.w.machine.borrow();
        self.label(
            if machine.is_empty() {
                "This Mac"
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
                "Shared renderer",
                &format!(
                    "{} active · {} windows",
                    d[name]["renderers"],
                    d[name]["windows"].as_u64().unwrap_or_default()
                ),
            );
            self.row(
                y + 66.,
                "Installed binary",
                if d[name]["current"] == true {
                    "Matches this app"
                } else {
                    "The installed binary differs or is missing"
                },
            );
            y += 148.;
            self.note("Restart reloads the shared sidebar configuration and relaunches sidebar renderers. Regular terminal panes stay open.",2.,y,520.,48.);
            y += 55.;
            if d[name]["installed"] != true {
                "Install Sidebar"
            } else if d[name]["current"] != true {
                "Update & Restart"
            } else {
                "Restart Renderer"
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
                    "Enabled"
                } else {
                    "Disabled or missing"
                };
                let source = if row["cacheMissing"] == true {
                    "Cache missing"
                } else if row["direct"] == true && row["enabled"] == true {
                    "Direct hooks + plugin"
                } else if row["direct"] == true {
                    "Direct hooks"
                } else if row["migration"].is_string() {
                    "Both plugins"
                } else if row["legacy"].is_string() {
                    "Previous plugin"
                } else if row["current"] == true {
                    "Current"
                } else {
                    "Check installation"
                };
                let review = diagnosis::trust_label(row)
                    .map(|label| format!(" ({label})"))
                    .unwrap_or_default();
                self.row(
                    y,
                    row["profile"].as_str().unwrap_or("Profile"),
                    row["error"]
                        .as_str()
                        .unwrap_or(&format!("{enabled} · {version} · {source}{review}")),
                );
                y += 66.;
            }
            y += 17.;
            // Every problem gets its own paragraph. The default hint shows only when none exists.
            let findings = diagnosis::profile_findings(d, name);
            if findings.is_empty() {
                let hint = if name == "codex" {
                    "Codex reports how many hooks are enabled and trusted in each profile. Review pending hooks in /hooks."
                } else {
                    "Open a new Claude Code session or run /reload-plugins. Remove any manual --plugin-dir override after migration."
                };
                self.note(hint, 1., y, 522., 51.);
                y += 56.;
            }
            for finding in &findings {
                self.note(&finding.text(), 1., y, 522., 51.);
                y += 56.;
            }
            if p.iter().any(|r| r["cacheMissing"] == true) && !migrate {
                "Repair Plugin"
            } else if staged {
                "Finish Migration"
            } else if migrate {
                "Migrate Plugin"
            } else if p.iter().all(|r| r["version"].is_null()) {
                "Install Plugin"
            } else if p.iter().any(|r| r["version"] != d["version"]) {
                "Update Plugin"
            } else {
                "Repair Plugin"
            }
        };
        let available = d[name]["available"] == true;
        self.label(
            if available {
                "Applies to the machine shown above."
            } else {
                "Install this command-line tool first."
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
            self.label("Session hooks", 1., y, 340., 14., true);
            y += 27.;
            self.group(y, sessions.len());
            for session in sessions {
                let pane = session["pane"]
                    .as_str()
                    .filter(|s| !s.is_empty())
                    .unwrap_or("Terminal");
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
                    &format!("{pane} · {profile} · {id}"),
                    14.,
                    y + 12.,
                    348.,
                    13.,
                    true,
                );
                let last = session["lastEvent"]
                    .as_i64()
                    .map(|v| format!("Last event {}", clock(v)))
                    .unwrap_or_else(|| "No matching hook recorded".into());
                self.label(&last, 14., y + 34., 340., 12., false);
                let (label, ok) = match session["health"].as_str() {
                    Some("recent") => ("Recent events", true),
                    Some("quiet") => ("Quiet", true),
                    Some("gap") => ("Possible gap", false),
                    _ => ("No events yet", false),
                };
                self.indicator(label, ok, 369., y + 24., 145.);
                y += 66.;
            }
            y += 15.;
        }
        y
    }
    fn diagnostics(&self) -> f64 {
        self.picker();
        let report = self.w.current();
        let d = &report.data;
        if d.is_null() {
            // A failed check shows its reason. It never keeps the Checking text.
            let text = match state::inspection(report.job.is_some(), report.failed, false) {
                state::Inspection::Checking => "Checking the selected machine…".to_owned(),
                state::Inspection::Failed => report.message.clone(),
                _ => "Not checked yet. Choose Check Again.".to_owned(),
            };
            self.note(&text, 2., 65., 520., 48.);
            self.refresh_button(&report, 120.);
            return 180.;
        }
        self.build_row(&report, 57.);
        self.group(108., 3);
        for (i, (key, label, hint)) in [
            (
                "runtime",
                "Recorder and SSH stream",
                "Collects events for this machine",
            ),
            (
                "marketplace",
                "Plugin marketplace",
                "Bundled Claude Code and Codex hooks",
            ),
            (
                "tmux",
                "Shared tmux sidebar",
                "Keeps existing terminal panes open",
            ),
        ]
        .iter()
        .enumerate()
        {
            let y = 108. + i as f64 * 66.;
            let absent = *key == "tmux" && d["tmux"]["installed"] != true;
            let ok = if *key == "tmux" {
                d["tmux"]["current"] == true
            } else {
                d[*key] == true
            };
            self.row(y, label, hint);
            self.indicator(
                if absent {
                    "Optional"
                } else if ok {
                    "Current"
                } else {
                    "Needs update"
                },
                ok || absent,
                389.,
                y + 24.,
                137.,
            );
        }
        self.button("Agents", 0., 319., 87., Action::Show(Integrations));
        self.button("Local Logs", 90., 319., 112., Action::Logs);
        self.refresh_button(&report, 319.);
        self.button(
            "Repair Components",
            207.,
            319.,
            194.,
            Action::Install("repair", false),
        )
        .setEnabled(report.can_install());
        let mut y = 364.;
        let mut findings = diagnosis::machine_findings(d);
        for agent in ["codex", "claude"] {
            let (status, ok) = summary(d, agent);
            if !ok && d[agent]["available"] == true {
                findings.push(diagnosis::Finding::new(
                    format!("{} needs attention.", title(Details(agent))),
                    &format!("Status: {status}."),
                    "Choose Manage for this machine in Machines to see each profile.",
                ));
            }
        }
        if findings.is_empty() {
            self.note("No compatibility issues detected. Repair preserves agent approvals and personal settings.", 2., y, 521., 48.);
            y += 49.;
        }
        for finding in &findings {
            self.note(&finding.text(), 2., y, 521., 48.);
            y += 49.;
        }
        y + 8.
    }
    fn welcome(&self) -> f64 {
        self.note("Choose the agents you use on this Mac. You can return to Guided Setup in General at any time.",2.,1.,515.,48.);
        let report = self.w.current();
        let d = &report.data;
        self.group(59., 3);
        for (i, name) in ["claude", "codex", "tmux"].iter().enumerate() {
            let y = 59. + 66. * i as f64;
            let available = d[name]["available"] == true;
            self.row(
                y,
                title(Details(name)),
                if report.job.is_some() && d.is_null() {
                    "Checking this Mac…"
                } else if available {
                    summary(d, name).0
                } else {
                    "Command-line tool not detected"
                },
            );
            self.button("Set Up…", 429., y + 17., 92., Action::Show(Details(name)))
                .setEnabled(available);
        }
        self.note("To include another machine, add its SSH alias in Machines. Web and phone access are optional.",1.,276.,510.,44.);
        self.button("Add a Machine…", 1., 342., 150., Action::Show(Machines));
        self.button("Web & Phone…", 158., 342., 144., Action::Show(Phone));
        self.button("Done", 435., 342., 90., Action::Finish);
        400.
    }
    fn advanced(&self) -> f64 {
        let ed = self.w.editor.borrow();
        let Some(ed) = ed.as_ref() else {
            self.button("Open Configuration File", 0., 12., 210., Action::File);
            return 200.;
        };
        self.group(3., 3);
        let defaults = rc_troll_config::Config::default().agents;
        self.row(
            3.,
            "Agent Discovery",
            &format!(
                "Seconds between discovery checks. Default {}. Minimum 0.1.",
                defaults.discovery_ttl
            ),
        );
        self.field(
            "discovery",
            &ed.config.agents.discovery_ttl.to_string(),
            "Discovery interval",
            415.,
            23.,
            96.,
        );
        self.row(
            69.,
            "Idle Transcript Check",
            &format!(
                "Seconds between idle checks. Default {}. Minimum 0.5.",
                defaults.transcript_idle_interval
            ),
        );
        self.field(
            "idle",
            &ed.config.agents.transcript_idle_interval.to_string(),
            "Idle interval",
            415.,
            89.,
            96.,
        );
        self.toggle(
            135.,
            "Protect Confirmation Prompts",
            "Refuse remote input during a pending prompt. Saves now.",
            self.w.refuse.get(),
            Action::Protect,
        );
        self.button(
            "Restore Defaults",
            236.,
            214.,
            140.,
            Action::RestoreAdvancedDefaults,
        );
        self.button("Apply Changes", 388., 214., 140., Action::SaveAdvanced);
        self.group(274., 2);
        self.row(274., "Configuration File", &ed.path().display().to_string());
        self.button("Open TOML", 403., 291., 118., Action::File);
        self.row(340., "Logs", "Recorder and server logs on this Mac.");
        self.button("Open Logs", 403., 357., 118., Action::Logs);
        // Rotating removes the pipe identity file, so the address changes. Phones need a new code.
        self.group(406., 1);
        self.label("Endpoint Identity", 14., 419., 360., 13., true);
        self.note(
            "Changes the address and disconnects clients. Phones scan a new code. Use only if a key may be exposed.",
            14.,
            440.,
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
            "Rotate Address…",
            380.,
            423.,
            140.,
            Action::Server(server::Action::Phone(PhoneAction::Rotate)),
        )
        .setEnabled(owned);
        490.
    }
    fn phone(&self) -> f64 {
        use server::{Action as S, Status};
        let ed = self.w.editor.borrow();
        let Some(ed) = ed.as_ref() else { return 0. };
        let server = self.c.state().server_view.borrow();
        let Some(server) = server.as_ref() else {
            self.note("Checking the web server…", 2., 8., 514., 36.);
            return 50.;
        };
        let state = server.status;
        if state == Status::Unavailable {
            // A failed read is not the same as a stopped server, so it has its own text and action.
            self.note(
                "The web server did not answer. Its state is unknown, so it is not shown as stopped.",
                2.,
                8.,
                514.,
                48.,
            );
            self.button("Check Again", 398., 64., 122., Action::Server(S::Inspect));
            return 110.;
        }
        let owned = state == Status::Owned;
        self.group(3., 3);
        self.row(3., "Web Server", &server.address);
        if owned {
            self.button("Open Console", 263., 20., 130., Action::Server(S::Open));
        }
        if owned || state == Status::Off {
            self.button(
                if owned { "Stop Server" } else { "Start Server" },
                398.,
                20.,
                122.,
                Action::Server(if owned { S::Stop } else { S::Start }),
            );
        } else if state == Status::External {
            self.button("Open Console", 392., 20., 130., Action::Server(S::Open));
        }
        self.row(
            69.,
            "Local Port",
            "Listen on this Mac’s loopback interface.",
        );
        self.field(
            "port",
            &ed.config.server.port.to_string(),
            "Port",
            324.,
            90.,
            101.,
        );
        self.button("Apply", 430., 86., 90., Action::SavePort)
            .setEnabled(state != Status::External);
        self.toggle(
            135.,
            "Share When Server Starts",
            "Turn on phone access automatically.",
            ed.config.connect.enabled,
            Action::ShareAtLaunch,
        );
        let card = self.box_at(
            rect(0., PHONE_CARD_TOP, WIDTH, 0.),
            &NSColor::controlBackgroundColor(),
            12.,
        );
        self.label("Phone access", 14., 225., 250., 14., true);
        let phone = self.w.phone.borrow();
        let active = phone["running"] == true;
        if !owned {
            self.note(
                if state == Status::External {
                    "An independent server is running. Manage its devices in the web console."
                } else {
                    "Start this app’s server to pair your phone."
                },
                14.,
                256.,
                502.,
                55.,
            );
            size_phone_card(&card, 330.);
            return 330.;
        }
        let a = if active {
            PhoneAction::Stop
        } else {
            PhoneAction::Start
        };
        self.button(
            if active {
                "Stop Sharing"
            } else {
                "Start Sharing"
            },
            380.,
            220.,
            140.,
            Action::Server(S::Phone(a)),
        );
        // A QR code exists only for a live code. The server sends an empty link until then.
        let now_secs = super::now() as u64;
        let pair = state::pair_state(&phone);
        let remaining =
            state::remaining_seconds(phone["pairExpires"].as_u64().unwrap_or_default(), now_secs);
        let live = pair == state::PairState::Live && remaining.is_some();
        if let Some(uri) = state::live_uri(&phone, now_secs) {
            self.qr(uri);
        }
        // The device list shows whenever the web server runs, even with remote access off.
        let devices = phone["devices"].as_array().map_or(&[][..], Vec::as_slice);
        self.label(
            &state::count_line(
                state::connected_count(devices),
                state::enrolled_count(devices),
            ),
            212.,
            252.,
            176.,
            13.,
            true,
        );
        let note = if active {
            let ttl = phone["pairTtlSeconds"].as_u64().unwrap_or_default();
            state::pair_message(pair, remaining, ttl)
        } else {
            phone["error"]
                .as_str()
                .filter(|s| !s.is_empty())
                .unwrap_or("Start sharing to show a private pairing code. Anyone with the code can connect. Keep it private.")
                .to_owned()
        };
        self.note(&note, 212., 292., 308., 40.);
        let mut y: f64 = if active {
            // Only the owner's explicit action issues a code. The label names the replacement.
            self.button(
                state::pair_button_label(live),
                212.,
                340.,
                150.,
                Action::Server(S::Phone(PhoneAction::Pair)),
            );
            self.button("Refresh", 396., 340., 124., Action::Server(S::Inspect));
            384.
        } else {
            340.
        };
        // A live code draws its QR code down the left column, so the device list starts below it.
        if live {
            y = y.max(PHONE_QR_BOTTOM + 12.);
        }
        for device in devices {
            self.device_row(device, y);
            y += 26.;
        }
        // Revoke all comes last, below the list it affects.
        if state::any_enrolled(devices) {
            self.button(
                "Revoke all devices",
                396.,
                y + 6.,
                124.,
                Action::Server(S::Revoke(None)),
            );
            y += 38.;
        }
        size_phone_card(&card, y);
        y
    }
    /// One device row: the key and its state, then Revoke for an enrolled device.
    fn device_row(&self, device: &serde_json::Value, y: f64) {
        use server::Action as S;
        let revoke = state::device_id(device).filter(|_| state::can_revoke(device));
        // The text stops before Revoke when there is one, and runs to the card edge when not.
        let width = if revoke.is_some() { 406. } else { 506. };
        self.label(
            &state::device_row_text(device),
            14.,
            y + 6.,
            width,
            12.,
            false,
        );
        if let Some(id) = revoke {
            self.button_sized(
                "Revoke",
                444.,
                y,
                76.,
                24.,
                Action::Server(S::Revoke(Some(id.to_owned()))),
            );
        }
    }
    /// The apply stage of the port, shown in the footer of Web & Phone.
    fn port_note(&self) -> Option<String> {
        let saved = self.w.editor.borrow().as_ref()?.config.server.port;
        let server = self.c.state().server_view.borrow().clone()?;
        let config_error = self.c.state().config_error.borrow().clone();
        let view = state::PortView {
            saved,
            edited: self.w.text("port").parse::<u16>().ok(),
            runtime: Some(&server),
            config_error: config_error.as_deref(),
            waiting: self.w.port_save.get().map(|at| at.elapsed()),
        };
        Some(state::port_message(state::port_stage(&view), &view))
    }
    fn qr(&self, uri: &str) {
        let Ok(code) = qrcode::QrCode::new(uri) else {
            return;
        };
        let n = code.width();
        let step = (184. / (n + 8) as f64).floor().max(1.);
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
        let v = NSImageView::initWithFrame(NSImageView::alloc(self.m), rect(14., 251., 184., 184.));
        v.setImage(Some(&img));
        self.v.addSubview(&v);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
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
}
