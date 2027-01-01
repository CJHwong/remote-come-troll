//! Exercise the actual controls against the private tmux server created by Try.command.
use super::*;
use objc2::runtime::Sel;
use std::{thread, time::Duration};

fn button(root: &NSView, action: Sel) -> Option<Retained<NSButton>> {
    for child in root.subviews().iter() {
        if let Some(button) = child.downcast_ref::<NSButton>()
            && button.action() == Some(action)
        {
            return Some(button.retain());
        }
        if let Some(found) = button(&child, action) {
            return Some(found);
        }
    }
    None
}
fn click(c: &Controller, action: Sel) {
    let root = c.state().panel.contentView().expect("content view");
    // SAFETY: Check clicks run on the main thread; the button is in the panel and implements this action.
    unsafe {
        button(&root, action)
            .expect("panel action")
            .performClick(None);
    }
}
fn check_icon(c: &Controller) {
    let state = c.state();
    let button = state.item.button(c.mtm()).expect("status bar button");
    assert_eq!(button.title().to_string(), " 1");
    let mut frames = Vec::new();
    for working in [true, false] {
        state.icon.update(&button, working, 1);
        let image = button.image().expect("status icon");
        assert!(image.isTemplate());
        assert_eq!(image.size(), NSSize::new(18., 16.));
        assert_eq!(button.imagePosition(), NSCellImagePosition::ImageLeading);
        assert_eq!(
            NSAccessibility::accessibilityLabel(&*button).as_deref(),
            Some(&*NSString::from_str(&status_icon::label(false, 1)))
        );
        let raster = image.TIFFRepresentation().expect("rendered status icon");
        assert!(raster.length() > 0 && !frames.contains(&raster));
        frames.push(raster);
    }

    let (tx, rx) = mpsc::channel();
    let _observer = status_icon::ScreenNotifications::watch(c.mtm(), tx);
    let center = NSWorkspace::sharedWorkspace().notificationCenter();
    // SAFETY: AppKit exports these notification names as immutable framework constants.
    // Posted to this process-local center, they only exercise this check.
    for (name, expected) in unsafe {
        [
            (NSWorkspaceScreensDidSleepNotification, false),
            (NSWorkspaceScreensDidWakeNotification, true),
        ]
    } {
        // SAFETY: The name is a live AppKit constant and the object may be nil.
        unsafe {
            center.postNotificationName_object(name, None);
        }
        assert!(matches!(rx.try_recv(), Ok(worker::Request::Awake(value)) if value == expected));
    }
}
pub(super) fn isolated_options() -> Result<MenuOptions, String> {
    let dir = std::env::var("RC_TROLL_CHECK_DIR").map_err(|_| "use Try.command --check")?;
    let root = std::path::Path::new(&dir);
    let config_path = root.join("config.toml");
    let config = rc_troll_config::Config::load(Some(&config_path))?;
    // A check must never reach the owner's state or pipe identity. Both paths stay under the check folder.
    if !config.agents.state_dir.starts_with(root) || !config.connect.pipe_identity.starts_with(root)
    {
        return Err(
            "The check config must keep its state folder and pipe identity inside RC_TROLL_CHECK_DIR."
                .into(),
        );
    }
    println!("Check paths: state folder and pipe identity are inside the check folder.");
    let listener = std::net::TcpListener::bind("127.0.0.1:0").map_err(|e| e.to_string())?;
    Ok(MenuOptions {
        host: "127.0.0.1".into(),
        port: listener.local_addr().map_err(|e| e.to_string())?.port(),
        port_override: Some(listener.local_addr().map_err(|e| e.to_string())?.port()),
        config: Some(config_path),
        check: true,
    })
}

fn click_menu(state: server::Status, label: &'static str) {
    on_main(move |c| {
        let menu = c.build_menu(state);
        let index = menu.indexOfItemWithTitle(&NSString::from_str(label));
        assert!(index >= 0, "missing menu item {label}");
        menu.performActionForItemAtIndex(index);
    });
}

fn wait_server(observer: &mut server::Server, wanted: server::Status) -> Result<(), String> {
    let deadline = std::time::Instant::now() + Duration::from_secs(8);
    while observer.status()? != wanted {
        if std::time::Instant::now() >= deadline {
            return Err(format!("menu did not reach {wanted:?}"));
        }
        thread::sleep(Duration::from_millis(80));
    }
    Ok(())
}
fn main_call<T: Send + 'static>(f: impl FnOnce(&Controller) -> T + Send + 'static) -> Option<T> {
    let (tx, rx) = mpsc::channel();
    on_main(move |c| {
        let _ = tx.send(f(c));
    });
    rx.recv_timeout(Duration::from_secs(2)).ok()
}

fn console_window() -> Option<(usize, u64, bool)> {
    main_call(|c| {
        c.state().console.get().map(|w| {
            (
                Retained::as_ptr(&w.window) as usize,
                w.loads(),
                w.page_loaded(),
            )
        })
    })
    .flatten()
}

/// The owner can click in another app while this check runs. That must not close the panel.
fn ignore_other_apps(c: &Controller) {
    let mut monitors = c.state().monitors.borrow_mut();
    assert_eq!(monitors.len(), 2, "one monitor per place");
    let others = monitors.remove(0);
    // SAFETY: The monitor came from open(), and nothing else holds it now.
    unsafe { NSEvent::removeMonitor(&others) };
}

fn panel_open() -> bool {
    main_call(|c| c.state().panel.isVisible()).unwrap_or(false)
}

/// Queue one click for a window of this app. The pointer of the owner stays where it is.
fn post_click(c: &Controller, window: &NSWindow, point: NSPoint) {
    for kind in [NSEventType::LeftMouseDown, NSEventType::LeftMouseUp] {
        let event = NSEvent::mouseEventWithType_location_modifierFlags_timestamp_windowNumber_context_eventNumber_clickCount_pressure(
            kind,
            point,
            NSEventModifierFlags::empty(),
            0.,
            window.windowNumber(),
            None,
            0,
            1,
            1.,
        )
        .expect("mouse event");
        NSApplication::sharedApplication(c.mtm()).postEvent_atStart(&event, false);
    }
}

/// A press in the console closes the open panel. A press in the panel does not.
fn check_console_press() -> Result<(), String> {
    main_call(|c| {
        c.open();
        c.open();
        ignore_other_apps(c);
    })
    .ok_or("the panel did not open once")?;
    until(panel_open, "the panel over the console")?;
    // The middle of the panel header has no control.
    main_call(|c| {
        let panel = &c.state().panel;
        let top = panel.frame().size.height;
        post_click(c, panel, NSPoint::new(WIDTH / 2., top - 20.));
    });
    thread::sleep(Duration::from_millis(300));
    assert!(panel_open(), "a press in the panel closed it");
    main_call(|c| {
        let window = &c.state().console.get().expect("console").window;
        let middle = window.frame().size.height / 2.;
        post_click(c, window, NSPoint::new(8., middle));
    });
    until(
        || !panel_open(),
        "a press in the console to close the panel",
    )?;
    let left = main_call(|c| c.state().monitors.borrow().len());
    assert_eq!(left, Some(0), "a monitor outlived the panel");
    println!("Verified that a press in the console closes the panel.");
    Ok(())
}

/// Press and release the icon as macOS reports it: first a press in another process, which
/// owns the menu bar, then the action of the button. A real press would move the pointer of
/// the owner, so this check calls the two entry points itself.
fn check_icon_press() -> Result<(), String> {
    let icon = |c: &Controller| {
        let button = c.state().item.button(c.mtm()).expect("status bar button");
        let window = button.window().expect("status bar window");
        (button, window.frame())
    };
    main_call(|c| {
        c.open();
        ignore_other_apps(c);
    });
    until(panel_open, "the panel before the icon press")?;
    main_call(move |c| {
        let (_, frame) = icon(c);
        c.press(None, NSPoint::new(frame.mid().x, frame.mid().y));
    });
    main_call(move |c| {
        // SAFETY: The button is live and its action takes any sender.
        unsafe { icon(c).0.performClick(None) };
    });
    thread::sleep(Duration::from_millis(600));
    assert!(
        !panel_open(),
        "a second press of the icon left the panel open"
    );
    main_call(|c| {
        c.open();
        ignore_other_apps(c);
    });
    until(panel_open, "the panel before a press beside the icon")?;
    main_call(move |c| {
        let (_, frame) = icon(c);
        c.press(None, NSPoint::new(frame.origin.x - 4., frame.mid().y));
    });
    until(
        || !panel_open(),
        "a press beside the icon to close the panel",
    )?;
    println!("Verified that a second press of the icon closes the panel.");
    Ok(())
}

/// A jump finds no tab while the web server is off. The panel must keep the reason of the
/// jump beside the reason of the server, and a later look must not show either again.
fn check_failed_jump() -> Result<(), String> {
    const REASON: &str = "no tab for the check";
    let status = || main_call(|c| c.state().status.borrow().clone()).flatten();
    until(
        || {
            main_call(|c| {
                let row = {
                    let snapshot = c.state().snapshot.borrow();
                    snapshot.as_ref()?.groups.first()?.rows.first()?.clone()
                };
                c.open();
                ignore_other_apps(c);
                c.jump_failed(row, REASON.into());
                Some(())
            })
            .flatten()
            .is_some()
        },
        "a session row",
    )?;
    let stopped =
        crate::i18n::t("The web server is stopped. Right-click the menu bar icon to start it.");
    until(
        || status().is_some_and(|text| text.contains(REASON) && text.contains(stopped)),
        "both reasons of the failed jump",
    )?;
    main_call(|c| c.close());
    assert_eq!(status(), None, "the next look shows an old failure");
    println!("Verified the message of a failed jump without a web server.");
    Ok(())
}

/// Open the console twice and verify that WebKit loads one reused window.
fn check_console_window() -> Result<(), String> {
    on_main(|c| c.server_action(server::Action::Open));
    until(
        || console_window().is_some_and(|(_, loads, _)| loads >= 1),
        "console window to open",
    )?;
    let (first, _, _) = console_window().ok_or("console window did not open")?;
    until(
        || console_window().is_some_and(|(_, _, loaded)| loaded),
        "console page to load",
    )?;
    on_main(|c| {
        c.server_action(server::Action::OpenSession {
            session: "panel-check".into(),
            host: "Local".into(),
            reason: String::new(),
        })
    });
    until(
        || console_window().is_some_and(|(_, loads, _)| loads >= 2),
        "console window to reuse",
    )?;
    let (second, _, _) = console_window().ok_or("console window vanished")?;
    assert_eq!(first, second, "the console opened a second window");
    check_console_press()?;
    main_call(|c| {
        if let Some(w) = c.state().console.get() {
            w.window.close();
        }
    });
    until(
        || {
            main_call(|c| {
                !c.state()
                    .console
                    .get()
                    .is_some_and(|w| w.window.isVisible())
            })
            .unwrap_or(false)
        },
        "console window to close",
    )?;
    let policy = main_call(|c| NSApplication::sharedApplication(c.mtm()).activationPolicy());
    assert_eq!(
        policy,
        Some(NSApplicationActivationPolicy::Accessory),
        "closing the console left the Dock icon"
    );
    println!("Verified the console window loads and reuses the same window.");
    Ok(())
}

fn check_server_ownership(options: MenuOptions) -> Result<(), String> {
    use crate::server::{Server, Status};
    let mut owner = Server::new(options.clone())?;
    let mut observer = Server::new(options.clone())?;
    owner.restore()?;
    assert_eq!(owner.status()?, Status::Off);
    owner.start_and_remember()?;
    owner.shutdown();
    let mut reopened = Server::new(options.clone())?;
    reopened.restore()?;
    assert_eq!(reopened.status()?, Status::Owned);
    observer.restore()?;
    assert_eq!(observer.status()?, Status::External);
    observer.shutdown();
    reopened.stop_and_remember()?;
    owner.restore()?;
    assert_eq!(owner.status()?, Status::Off);
    assert_eq!(owner.status()?, Status::Off);
    owner.start()?;
    assert_eq!(owner.status()?, Status::Owned);
    assert_eq!(observer.status()?, Status::External);
    observer.start()?;
    assert_eq!(observer.status()?, Status::External);
    assert!(observer.stop().is_err());
    observer.shutdown();
    assert_eq!(observer.status()?, Status::External);
    owner.stop()?;
    assert_eq!(owner.status()?, Status::Off);
    owner.start()?;
    owner.shutdown();
    assert_eq!(observer.status()?, Status::Off);
    click_menu(Status::Off, crate::i18n::t("Start Server"));
    wait_server(&mut observer, Status::External)?;
    check_console_window()?;
    click_menu(Status::Owned, crate::i18n::t("Stop Server"));
    wait_server(&mut observer, Status::Off)?;
    check_icon_press()?;
    check_failed_jump()?;
    on_main(|c| {
        let external = c.build_menu(Status::External);
        let edit = external
            .itemWithTitle(&NSString::from_str(crate::i18n::t("Settings…")))
            .expect("config menu item");
        assert_eq!(edit.action(), Some(sel!(openSettings:)));
        assert!(external.indexOfItemWithTitle(&NSString::from_str("Open config file")) < 0);
        external.performActionForItemAtIndex(
            external.indexOfItemWithTitle(&NSString::from_str(crate::i18n::t("Settings…"))),
        );
        preferences::check(c);
        c.check_policy_on_close();
        assert!(
            external.indexOfItemWithTitle(&NSString::from_str(crate::i18n::t("Open Web Console")))
                >= 0
        );
        assert_eq!(
            external.indexOfItemWithTitle(&NSString::from_str(crate::i18n::t("Stop Server"))),
            -1
        );
    });
    println!("Verified server start, readiness, stop, quit, and independent ownership.");
    Ok(())
}
fn until(mut observed: impl FnMut() -> bool, description: &str) -> Result<(), String> {
    let deadline = std::time::Instant::now() + Duration::from_secs(8);
    while !observed() {
        if std::time::Instant::now() >= deadline {
            return Err(format!("Timed out checking {description}"));
        }
        thread::sleep(Duration::from_millis(60));
    }
    Ok(())
}

fn check_reload(options: &MenuOptions) -> Result<(), String> {
    use std::{fs, path::Path};
    let path = options.config.as_deref().ok_or("missing check config")?;
    let root =
        Path::new(&std::env::var("RC_TROLL_CHECK_DIR").map_err(|e| e.to_string())?).to_owned();
    if path.parent() != Some(root.as_path()) {
        return Err("using a non-fixture config during check".into());
    }
    let source = fs::read_to_string(path).map_err(|e| e.to_string())?;
    let pidfile = root.join("stream-pid");
    let command = serde_json::json!([
        "/bin/sh",
        "-c",
        r#"echo $$ > "$1"; exec /bin/sleep 60"#,
        "fixture",
        pidfile
    ]);
    let config = format!("{source}\n[routes.reload-test]\nevents = {command}\ntab = \"first\"\n");
    let save = |text: &str| -> Result<(), String> {
        let temp = root.join("edit.toml");
        fs::write(&temp, text)
            .and_then(|_| fs::rename(temp, path))
            .map_err(|e| e.to_string())
    };
    let tab = || {
        crate::settings().and_then(|s| {
            s.peers
                .routes(None)
                .get("reload-test")
                .map(|r| r.tab.clone())
        })
    };
    save(&config)?;
    until(
        || tab().as_deref() == Some("first") && pidfile.exists(),
        "first config edit",
    )?;
    let pid: i32 = fs::read_to_string(&pidfile)
        .map_err(|e| e.to_string())?
        .trim()
        .parse()
        .map_err(|_| "invalid helper PID")?;
    save(&config.replace("first", "second"))?;
    until(|| tab().as_deref() == Some("second"), "changed tab route")?;
    let expected = pid.to_string();
    if fs::read_to_string(&pidfile)
        .map_err(|e| e.to_string())?
        .trim()
        != expected
    {
        return Err("Unchanged remote stream was restarted".into());
    }
    save("version = ?")?;
    until(
        || {
            let (tx, rx) = mpsc::channel();
            on_main(move |c| {
                let _ = tx.send(c.state().config_error.borrow().is_some());
            });
            rx.recv_timeout(Duration::from_secs(1)).unwrap_or(false)
        },
        "bad config notice",
    )?;
    if tab().as_deref() != Some("second") {
        return Err("Invalid config dropped previous settings".into());
    }
    save(&source)?;
    until(
        || {
            tab().is_none() && {
                // SAFETY: The PID belongs to the event stream this check started; signal 0 only probes it.
                (unsafe { libc::kill(pid, 0) }) < 0
            }
        },
        "removed event stream",
    )?;
    fs::remove_file(pidfile).map_err(|e| e.to_string())?;
    for directory in ["remote/reload-test/hosts", "remote/reload-test", "remote"] {
        fs::remove_dir(root.join(directory)).map_err(|e| e.to_string())?;
    }
    let other = root.join("next-event-root");
    let change_root = source.replace(
        &format!("state_dir = \"{}\"", root.display()),
        &format!("state_dir = \"{}\"", other.display()),
    );
    save(&change_root)?;
    until(
        || crate::settings().is_some_and(|settings| settings.events == other),
        "event directory change",
    )?;
    save(&source)?;
    until(
        || crate::settings().is_some_and(|settings| settings.events == root),
        "event directory restoration",
    )?;
    until(
        || {
            !other.join(".state.lock").exists()
                || std::fs::File::open(other.join(".state.lock"))
                    .is_ok_and(|f| f.try_lock().is_ok())
        },
        "checkpoint unlock",
    )?;
    if other.join(".state.lock").exists() {
        fs::remove_file(other.join(".state.lock")).map_err(|e| e.to_string())?;
    }
    fs::remove_dir(other).map_err(|e| e.to_string())?;
    println!("Verified atomic config saves, invalid-edit recovery and retained stream PID.");
    Ok(())
}
/// Read the owner's connect status from the check server, over loopback with the owner token.
fn connect_status(port: u16, folder: &std::path::Path) -> Result<serde_json::Value, String> {
    use std::io::{Read, Write};
    let token = std::fs::read_to_string(folder.join("owner.token")).map_err(|e| e.to_string())?;
    let mut stream =
        std::net::TcpStream::connect(("127.0.0.1", port)).map_err(|e| e.to_string())?;
    stream
        .set_read_timeout(Some(Duration::from_secs(5)))
        .map_err(|e| e.to_string())?;
    write!(
        stream,
        "GET /api/connect/status HTTP/1.1\r\nHost: 127.0.0.1\r\nAuthorization: Bearer {}\r\nConnection: close\r\n\r\n",
        token.trim()
    )
    .map_err(|e| e.to_string())?;
    let mut response = String::new();
    stream
        .read_to_string(&mut response)
        .map_err(|e| e.to_string())?;
    let (head, body) = response
        .split_once("\r\n\r\n")
        .ok_or("the status reply has no body")?;
    if !head.starts_with("HTTP/1.1 200") {
        return Err(head.lines().next().unwrap_or_default().to_owned());
    }
    serde_json::from_str(body).map_err(|e| e.to_string())
}

fn wait_status(
    port: u16,
    folder: &std::path::Path,
    description: &str,
    ready: impl Fn(&serde_json::Value) -> bool,
) -> Result<(), String> {
    let deadline = std::time::Instant::now() + Duration::from_secs(45);
    loop {
        if connect_status(port, folder).is_ok_and(|status| ready(&status)) {
            return Ok(());
        }
        if std::time::Instant::now() >= deadline {
            return Err(format!("Timed out waiting for {description}"));
        }
        thread::sleep(Duration::from_millis(200));
    }
}

/// Start remote access, issue a pairing code, revoke, and stop. Each step goes
/// through the menu server, which is the path its buttons use.
fn check_phone(options: MenuOptions) -> Result<(), String> {
    use crate::server::{Action, Control};
    use rc_troll_server::PhoneAction;
    let folder =
        std::path::PathBuf::from(std::env::var("RC_TROLL_CHECK_DIR").map_err(|e| e.to_string())?);
    let port = options.port;
    let has_code = |s: &serde_json::Value| s["pairUri"].as_str().is_some_and(|uri| !uri.is_empty());
    let control = Control::new(options)?;
    control.send(Action::Start)?;
    wait_status(port, &folder, "the menu server to answer", |_| true)?;
    control.send(Action::Phone(PhoneAction::Start))?;
    wait_status(port, &folder, "remote access to run", |s| {
        s["running"] == true
    })?;
    control.send(Action::Phone(PhoneAction::Pair))?;
    wait_status(port, &folder, "a pairing code", has_code)?;
    control.send(Action::Revoke(None))?;
    wait_status(port, &folder, "revoke-all to clear the code", |s| {
        !has_code(s)
    })?;
    // Rotate replaces the identity file. The check config points that file inside the check folder.
    let identity = folder.join("dumbpipe.identity");
    let before = std::fs::read(&identity).map_err(|e| e.to_string())?;
    control.send(Action::Phone(PhoneAction::Rotate))?;
    wait_status(
        port,
        &folder,
        "rotate to write a new identity and run again",
        |s| s["running"] == true && std::fs::read(&identity).is_ok_and(|now| now != before),
    )?;
    control.send(Action::Phone(PhoneAction::Stop))?;
    wait_status(port, &folder, "remote access to stop", |s| {
        s["running"] == false
    })?;
    control.send(Action::Stop)?;
    control.shutdown();
    println!(
        "Verified remote access start, pairing code, revoke-all, rotate, and stop through the menu server."
    );
    Ok(())
}

pub fn run(options: MenuOptions) {
    let dir = std::env::var("RC_TROLL_CHECK_DIR").expect("use Try.command --check");
    assert_eq!(std::env::var("RC_TROLL_DIR").as_deref(), Ok(dir.as_str()));
    assert_eq!(
        std::env::var("RC_TROLL_MEMORY").unwrap(),
        format!("{dir}/memory.json")
    );
    thread::spawn(move || {
        let phone = options.clone();
        if let Err(err) = check_reload(&options)
            .and_then(|()| server::check_address_reload())
            .and_then(|()| check_server_ownership(options))
            .and_then(|()| check_phone(phone))
        {
            eprintln!("Menu check failed: {err}");
            std::process::exit(1);
        }
        for step in 0..160 {
            on_main(move |c| advance(c, step));
            thread::sleep(Duration::from_millis(125));
        }
        eprintln!("Timed out waiting for the panel check");
        std::process::exit(1);
    });
}
/// The last seen place that the tmux sidebar reads. `TMUX` names the private server.
fn sidebar_marker() -> String {
    let output = std::process::Command::new("tmux")
        .args(["show-options", "-pqv", "-t", "check:Target"])
        .arg("@window_sidebar_seen")
        .output()
        .expect("tmux of the harness");
    assert!(output.status.success(), "{output:?}");
    String::from_utf8_lossy(&output.stdout).trim().into()
}

/// The end of the one reply that Try.command wrote.
fn reply_position() -> String {
    let folder = std::env::var("RC_TROLL_CHECK_DIR").expect("use Try.command --check");
    let name = "check-host-2000-01-01.jsonl";
    let reply = std::path::Path::new(&folder).join("hosts").join(name);
    let size = std::fs::metadata(reply).expect("the reply").len();
    format!("{name}:{size}")
}

thread_local! { static PHASE: Cell<u8> = const { Cell::new(0) }; }
fn advance(c: &Controller, _: usize) {
    let s = c.state();
    let Some((count, attention)) = s.snapshot.borrow().as_ref().map(|snap| {
        assert!(
            snap.groups
                .iter()
                .flat_map(|g| &g.rows)
                .all(|r| r.id == "panel-check")
        );
        (
            snap.groups.iter().map(|g| g.rows.len()).sum::<usize>(),
            snap.attention,
        )
    }) else {
        return;
    };
    PHASE.with(|phase| match phase.get() {
        0 if count == 1 && attention == 1 => {
            c.open();ignore_other_apps(c);phase.set(3);
        }
        3 if s.panel.isVisible()=>{
            check_icon(c);
            assert!(s.panel.isVisible() && !s.panel.isKeyWindow());
            assert_eq!(s.panel.frame().size.width,WIDTH);
            let root = s.panel.contentView().expect("content view");
            let row = button(&root, sel!(jump:)).expect("a row");
            let label = NSAccessibility::accessibilityLabel(&*row);
            let label = label.expect("a row label").to_string();
            assert!(label.ends_with(crate::i18n::t("Unread reply")), "{label}");
            view::check_row_text(c.mtm(), c, &s.snapshot.borrow().as_ref().unwrap().groups[0].rows[0]);
            assert_eq!(sidebar_marker(), "", "nobody cleared the reply");
            click(c,sel!(jump:));
            phase.set(1);
        }
        1 if attention == 0 && s.picker.borrow().is_some() && sidebar_marker() == reply_position() => {
            assert_eq!(s.item.button(c.mtm()).unwrap().title().to_string(), "");
            click(c,sel!(cancel:));
            assert!(s.picker.borrow().is_none());
            click(c,sel!(dismiss:));
            phase.set(2);
        }
        2 if count == 0 => {
            println!("Verified both icon states, attention digits, sleep and wake notifications, panel size, focus, row click, attach picker, acknowledgement, the same clear in the tmux sidebar, cancel, and dismissal.");
            NSApplication::sharedApplication(c.mtm()).terminate(None);
        }
        _ => (),
    });
}
