use std::{
    fs,
    path::{Path, PathBuf},
    process::{Command, Output},
    time::{Duration, SystemTime, UNIX_EPOCH},
};

/// How long a check waits for something it expects. A passing check returns as soon
/// as it sees it, so this only bounds a failure. Under load from other work, a
/// shorter bound failed checks that were only slow.
const SETTLE: Duration = Duration::from_secs(15);

/// Two suites at once measure each other: the latency checks then time the other
/// suite. The first suite holds this lock and a second one waits for it.
fn hold_suite_lock() {
    static LOCK: std::sync::OnceLock<fs::File> = std::sync::OnceLock::new();
    LOCK.get_or_init(|| {
        use std::os::fd::AsRawFd;
        let file =
            fs::File::create(std::env::temp_dir().join("rc-troll-native-tests.lock")).unwrap();
        assert_eq!(unsafe { libc::flock(file.as_raw_fd(), libc::LOCK_EX) }, 0);
        file
    });
}

/// What tmux and the sidebar looked like when a wait gave up. A hosted runner
/// fails these checks a few times in twenty runs, and the label alone could not
/// tell a lost key from a slow redraw.
fn failure_state(socket: &Path) -> String {
    let root = socket.parent().unwrap_or(Path::new("."));
    let query = |args: &[&str]| {
        Command::new("tmux")
            .arg("-S")
            .arg(socket)
            .args(args)
            .output()
            .map(|output| {
                String::from_utf8_lossy(&output.stdout)
                    .trim_end()
                    .to_owned()
            })
            .unwrap_or_else(|error| format!("tmux failed: {error}"))
    };
    let clients = query(&[
        "list-clients",
        "-F",
        "#{client_name} table=#{client_key_table} prefix=#{client_prefix} session=#{client_session}",
    ]);
    let panes = query(&[
        "list-panes",
        "-a",
        "-F",
        "#{pane_id} #{window_id} active=#{pane_active} zoomed=#{window_zoomed_flag} sidebar=#{@window_sidebar} shared=#{@shared_sidebar} cmd=#{pane_current_command}",
    ]);
    let service = query(&["show-option", "-sqv", "@window_sidebar_service_pid"]);
    let log = fs::read_to_string(root.join("state/sidebar.log")).unwrap_or_default();
    let tail: Vec<&str> = log.lines().rev().take(15).collect();
    format!(
        "clients:\n{clients}\npanes:\n{panes}\nservice pid: {service}\nsidebar log, newest first:\n{}",
        tail.join("\n")
    )
}

fn binary() -> &'static str {
    env!("CARGO_BIN_EXE_rc-troll-tmux")
}
fn success(output: Output) -> String {
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    String::from_utf8(output.stdout)
        .expect("UTF-8 output")
        .trim_end_matches('\n')
        .to_owned()
}

/// Measure the same action three times and keep the best sample. A loaded
/// machine delays the sidebar and the test process by an arbitrary amount, so
/// one sample can be much slower than the action. A regression slows every
/// sample, so the best sample still catches it.
fn best_latency(mut attempt: impl FnMut() -> Duration) -> Duration {
    let mut best = Duration::MAX;
    for _ in 0..3 {
        best = best.min(attempt());
    }
    best
}

fn assert_latency(label: &str, limit: Duration, latency: Duration) {
    println!("{label}: {latency:?}");
    assert!(
        latency < limit,
        "{label} took {latency:?}; the best of three attempts must stay under {limit:?}"
    );
}

fn process_running(sandbox: &Sandbox, marker: &str) -> bool {
    let output = success(
        Command::new("/bin/ps")
            .args(["-axo", "command="])
            .output()
            .unwrap(),
    );
    let socket = sandbox.socket.to_str().unwrap();
    output
        .lines()
        .any(|line| line.contains(socket) && line.contains(marker))
}
struct Sandbox {
    root: PathBuf,
    socket: PathBuf,
}
impl Sandbox {
    fn geometry(&self, target: &str) -> String {
        self.tmux(&[
            "list-panes",
            "-t",
            target,
            "-F",
            "#{pane_id}:#{pane_left}:#{pane_top}:#{pane_width}:#{pane_height}",
        ])
    }
    fn new() -> Self {
        hold_suite_lock();
        let stamp = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        static NEXT: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
        let sequence = NEXT.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        let root = std::env::temp_dir().join(format!(
            "native-tmux-{}-{stamp}-{sequence}",
            std::process::id()
        ));
        fs::create_dir(&root).unwrap();
        let socket = root.join("socket");
        Self { root, socket }
    }
    fn tmux(&self, args: &[&str]) -> String {
        let output = Command::new("tmux")
            .arg("-S")
            .arg(&self.socket)
            .current_dir(&self.root)
            .env("HOME", &self.root)
            .env("RC_TROLL_DIR", self.root.join("events"))
            .env("RC_TROLL_TMUX_STATE_DIR", self.root.join("state"))
            .args(args)
            .output()
            .unwrap();
        // A rare failure under load must name its call and what the sidebar logged.
        if !output.status.success() {
            let log = fs::read_to_string(self.root.join("state/sidebar.log")).unwrap_or_default();
            let tail = log.lines().rev().take(5).collect::<Vec<_>>();
            panic!(
                "tmux {args:?}: {}\nsidebar log, newest first: {tail:#?}",
                String::from_utf8_lossy(&output.stderr).trim_end()
            );
        }
        success(output)
    }
    fn command(&self, session: &str, action: &str) -> Command {
        let mut command = Command::new(binary());
        command.args([
            "--socket",
            self.socket.to_str().unwrap(),
            "--session",
            session,
            action,
        ]);
        command
            .env("HOME", &self.root)
            .env("RC_TROLL_DIR", self.root.join("events"))
            .env("RC_TROLL_TMUX_STATE_DIR", self.root.join("state"));
        command
    }
    fn start(&self, session: &str, command: &str) {
        self.tmux(&[
            "-f",
            "/dev/null",
            "new-session",
            "-d",
            "-s",
            session,
            "-x",
            "120",
            "-y",
            "40",
            command,
        ]);
        self.tmux(&["set-option", "-g", "default-shell", "/bin/sh"]);
    }
}
impl Drop for Sandbox {
    fn drop(&mut self) {
        let _ = Command::new("tmux")
            .arg("-S")
            .arg(&self.socket)
            .arg("kill-server")
            .output();
        if let Ok(files) = fs::read_dir(self.root.join("state")) {
            for file in files
                .flatten()
                .filter(|file| file.file_name().to_string_lossy().ends_with(".monitor.pid"))
            {
                let Ok(pid) = fs::read_to_string(file.path())
                    .unwrap_or_default()
                    .parse::<i32>()
                else {
                    continue;
                };
                // One suite spends about 100000 process ids in 40 seconds, so the
                // ids wrap. A monitor that already left can have handed its id to
                // a tmux server of a test running beside this one.
                let command = Command::new("ps")
                    .args(["-o", "command=", "-p", &pid.to_string()])
                    .output()
                    .map(|output| String::from_utf8_lossy(&output.stdout).into_owned())
                    .unwrap_or_default();
                if command.contains(&*self.socket.to_string_lossy()) {
                    unsafe { libc::kill(pid, libc::SIGTERM) };
                }
            }
        }
        std::thread::sleep(Duration::from_millis(150));
        if let Err(error) = fs::remove_dir_all(&self.root)
            && error.kind() != std::io::ErrorKind::NotFound
        {
            eprintln!("Remove isolated files: {error}");
        }
    }
}

#[test]
fn auto_zoom_dims_only_inactive_content_and_restores_brightness() {
    let sandbox = Sandbox::new();
    success(
        Command::new(binary())
            .args([
                "install",
                "--home",
                sandbox.root.to_str().unwrap(),
                "--apply",
            ])
            .output()
            .unwrap(),
    );
    sandbox.start("dim", r"printf '\033[38;2;200;100;50mFIRST'; sleep 3600");
    if sandbox.tmux(&["display-message", "-p", "#{>=:#{version},3.8}"]) != "1" {
        eprintln!("SKIP: pane color dimming requires tmux 3.8");
        return;
    }
    sandbox.tmux(&[
        "source-file",
        sandbox
            .root
            .join(".config/tmux/window-sidebar.conf")
            .to_str()
            .unwrap(),
    ]);
    sandbox.tmux(&["set-option", "-as", "terminal-features", ",xterm*:RGB"]);
    success(sandbox.command("dim", "enable").output().unwrap());
    let first = sandbox.tmux(&["display-message", "-p", "-t", "dim:", "#{pane_id}"]);
    let second = sandbox.tmux(&[
        "split-window",
        "-d",
        "-h",
        "-t",
        &first,
        "-P",
        "-F",
        "#{pane_id}",
        r"printf '\033[38;2;200;100;50mSECOND'; sleep 3600",
    ]);
    let sidebar = sandbox.tmux(&[
        "display-message",
        "-p",
        "-t",
        &first,
        "#{@window_sidebar_pane}",
    ]);
    let mut client = Client::attach(&sandbox, "dim");
    client.expect("SECOND");
    assert_eq!(
        sandbox.tmux(&[
            "display-message",
            "-p",
            "-t",
            &second,
            "#{?pane_active,#{E:window-active-style},#{E:window-style}}"
        ]),
        "dim=50"
    );
    for pane in [&first, &sidebar] {
        assert_eq!(
            sandbox.tmux(&[
                "display-message",
                "-p",
                "-t",
                pane,
                "#{?pane_active,#{E:window-active-style},#{E:window-style}}"
            ]),
            "default"
        );
    }
    client.drain(Duration::from_millis(30));
    sandbox.tmux(&["refresh-client"]);
    let rendered = String::from_utf8_lossy(&client.drain(Duration::from_millis(100))).into_owned();
    assert!(
        regex::Regex::new(r"38;2;100;50;25m(?:\x1b\[[0-9;]*[A-Za-z])*SECOND")
            .unwrap()
            .is_match(&rendered),
        "Inactive text must use dimmed colors"
    );
    assert!(
        regex::Regex::new(r"38;2;200;100;50m(?:\x1b\[[0-9;]*[A-Za-z])*FIRST")
            .unwrap()
            .is_match(&rendered),
        "Active text must use normal colors"
    );
    sandbox.tmux(&["select-pane", "-t", &second]);
    assert_eq!(
        sandbox.tmux(&[
            "display-message",
            "-p",
            "-t",
            &first,
            "#{?pane_active,#{E:window-active-style},#{E:window-style}}"
        ]),
        "dim=50"
    );
    assert_eq!(
        sandbox.tmux(&[
            "display-message",
            "-p",
            "-t",
            &second,
            "#{?pane_active,#{E:window-active-style},#{E:window-style}}"
        ]),
        "default"
    );
    client.drain(Duration::from_millis(30));
    sandbox.tmux(&["refresh-client"]);
    let rendered = String::from_utf8_lossy(&client.drain(Duration::from_millis(100))).into_owned();
    assert!(
        regex::Regex::new(r"38;2;100;50;25m(?:\x1b\[[0-9;]*[A-Za-z])*FIRST")
            .unwrap()
            .is_match(&rendered),
        "The previous pane must dim after selection changes"
    );
    assert!(
        regex::Regex::new(r"38;2;200;100;50m(?:\x1b\[[0-9;]*[A-Za-z])*SECOND")
            .unwrap()
            .is_match(&rendered),
        "The selected pane must use normal colors"
    );
    success(
        sandbox
            .command("dim", "focus-toggle")
            .args(["--pane", &second])
            .output()
            .unwrap(),
    );
    for pane in [&first, &second, &sidebar] {
        assert_eq!(
            sandbox.tmux(&[
                "display-message",
                "-p",
                "-t",
                pane,
                "#{?pane_active,#{E:window-active-style},#{E:window-style}}"
            ]),
            "default"
        );
    }
    client.drain(Duration::from_millis(30));
    sandbox.tmux(&["refresh-client"]);
    let rendered = String::from_utf8_lossy(&client.drain(Duration::from_millis(100))).into_owned();
    assert!(!rendered.contains("38;2;100;50;25m"), "{rendered:?}");
    assert!(
        regex::Regex::new(r"38;2;200;100;50m(?:\x1b\[[0-9;]*[A-Za-z])*FIRST")
            .unwrap()
            .is_match(&rendered),
        "Active text must use normal colors"
    );
    sandbox.tmux(&[
        "set-option",
        "-w",
        "-t",
        &first,
        "@window_sidebar_focus_zoom",
        "1",
    ]);
    success(sandbox.command("dim", "toggle").output().unwrap());
    assert_eq!(
        sandbox.tmux(&[
            "display-message",
            "-p",
            "-t",
            &first,
            "#{?pane_active,#{E:window-active-style},#{E:window-style}}"
        ]),
        "default"
    );
}

#[test]
fn focus_zoom_preserves_each_window_layout_and_sidebar_width() {
    let sandbox = Sandbox::new();
    sandbox.start("focus", "sleep 3600");
    let first = sandbox.tmux(&["display-message", "-p", "-t", "focus:", "#{pane_id}"]);
    success(sandbox.command("focus", "enable").output().unwrap());
    let sidebar = sandbox.tmux(&[
        "display-message",
        "-p",
        "-t",
        &first,
        "#{@window_sidebar_pane}",
    ]);
    let second = sandbox.tmux(&[
        "split-window",
        "-d",
        "-h",
        "-t",
        &first,
        "-P",
        "-F",
        "#{pane_id}",
        "sleep 3600",
    ]);
    let original = sandbox.tmux(&["display-message", "-p", "-t", &first, "#{window_layout}"]);
    let original_geometry = sandbox.geometry(&first);
    success(
        sandbox
            .command("focus", "focus")
            .args(["--pane", &first])
            .output()
            .unwrap(),
    );
    assert_eq!(
        sandbox.tmux(&["display-message", "-p", "-t", &sidebar, "#{pane_width}"]),
        "28"
    );
    let width = |pane: &str| {
        sandbox
            .tmux(&["display-message", "-p", "-t", pane, "#{pane_width}"])
            .parse::<u16>()
            .unwrap()
    };
    assert_eq!(width(&first), 77);
    assert!(width(&second) > 0);
    sandbox.tmux(&["select-pane", "-t", &second]);
    success(
        sandbox
            .command("focus", "focus")
            .args(["--pane", &second])
            .output()
            .unwrap(),
    );
    assert_eq!(width(&second), 77);
    assert!(width(&first) > 0);
    let enlarged_snapshot: serde_json::Value = serde_json::from_str(&success(
        sandbox.command("focus", "snapshot").output().unwrap(),
    ))
    .unwrap();
    assert_eq!(enlarged_snapshot["windows"][0]["layout"], original);
    success(
        sandbox
            .command("focus", "focus-toggle")
            .args(["--pane", &second])
            .output()
            .unwrap(),
    );
    assert_eq!(sandbox.geometry(&first), original_geometry);
    assert_eq!(
        sandbox.tmux(&[
            "display-message",
            "-p",
            "-t",
            &first,
            "#{@window_sidebar_focus_zoom}"
        ]),
        "0"
    );
    success(sandbox.command("focus", "new").output().unwrap());
    let fresh = sandbox.tmux(&[
        "display-message",
        "-p",
        "-t",
        "focus:",
        "#{@window_sidebar_focus_zoom}",
    ]);
    assert_ne!(fresh, "0");
    let snapshot: serde_json::Value = serde_json::from_str(&success(
        sandbox.command("focus", "snapshot").output().unwrap(),
    ))
    .unwrap();
    assert_eq!(snapshot["windows"][0]["focus_zoom"], false);
    assert_eq!(snapshot["windows"][1]["focus_zoom"], true);
    sandbox.tmux(&["new-session", "-d", "-s", "keeper", "sleep 3600"]);
    sandbox.tmux(&["kill-session", "-t", "focus"]);
    success(
        sandbox
            .command("focus", "restore")
            .args(["--rerun", &first])
            .output()
            .unwrap(),
    );
    assert_eq!(
        sandbox.tmux(&[
            "display-message",
            "-p",
            "-t",
            "recovered-focus:0",
            "#{@window_sidebar_focus_zoom}"
        ]),
        "0"
    );
    assert_eq!(
        sandbox.tmux(&[
            "display-message",
            "-p",
            "-t",
            "recovered-focus:1",
            "#{@window_sidebar_focus_zoom}"
        ]),
        "1"
    );
}

#[test]
fn focus_zoom_handles_stacked_and_nested_layouts_without_touching_the_sidebar() {
    for nested in [false, true] {
        let sandbox = Sandbox::new();
        sandbox.start("focus", "sleep 3600");
        success(sandbox.command("focus", "enable").output().unwrap());
        let first = sandbox.tmux(&["display-message", "-p", "-t", "focus:", "#{pane_id}"]);
        let sidebar = sandbox.tmux(&[
            "display-message",
            "-p",
            "-t",
            &first,
            "#{@window_sidebar_pane}",
        ]);
        sandbox.tmux(&[
            "split-window",
            "-d",
            if nested { "-h" } else { "-v" },
            "-t",
            &first,
            "sleep 3600",
        ]);
        if nested {
            sandbox.tmux(&["split-window", "-d", "-v", "-t", &first, "sleep 3600"]);
        }
        let original_geometry = sandbox.geometry(&first);
        success(
            sandbox
                .command("focus", "focus")
                .args(["--pane", &first])
                .output()
                .unwrap(),
        );
        assert_eq!(
            sandbox.tmux(&["display-message", "-p", "-t", &sidebar, "#{pane_width}"]),
            "28"
        );
        assert!(
            sandbox
                .tmux(&["display-message", "-p", "-t", &first, "#{pane_height}"])
                .parse::<u16>()
                .unwrap()
                >= 33
        );
        sandbox.tmux(&["resize-pane", "-Z", "-t", &first]);
        success(
            sandbox
                .command("focus", "focus-toggle")
                .args(["--pane", &first])
                .output()
                .unwrap(),
        );
        assert_eq!(
            sandbox.tmux(&[
                "display-message",
                "-p",
                "-t",
                &first,
                "#{window_zoomed_flag}"
            ]),
            "1"
        );
        sandbox.tmux(&["resize-pane", "-Z", "-t", &first]);
        success(
            sandbox
                .command("focus", "focus")
                .args(["--pane", &first])
                .output()
                .unwrap(),
        );
        assert_eq!(sandbox.geometry(&first), original_geometry);
        success(
            sandbox
                .command("focus", "focus-toggle")
                .args(["--pane", &first])
                .output()
                .unwrap(),
        );
        sandbox.tmux(&["resize-window", "-t", &first, "-x", "160"]);
        success(sandbox.command("focus", "ensure").output().unwrap());
        success(
            sandbox
                .command("focus", "focus-toggle")
                .args(["--pane", &first])
                .output()
                .unwrap(),
        );
        assert_eq!(
            sandbox.tmux(&["display-message", "-p", "-t", &sidebar, "#{pane_width}"]),
            "28"
        );
        assert_eq!(
            sandbox.tmux(&["display-message", "-p", "-t", &first, "#{window_width}"]),
            "160"
        );
    }
}

#[test]
fn focus_toggle_is_clickable_and_native_selection_enlarges_content() {
    let sandbox = Sandbox::new();
    success(
        Command::new(binary())
            .args([
                "install",
                "--home",
                sandbox.root.to_str().unwrap(),
                "--apply",
            ])
            .output()
            .unwrap(),
    );
    sandbox.start("focus", "sleep 3600");
    sandbox.tmux(&[
        "source-file",
        sandbox
            .root
            .join(".config/tmux/window-sidebar.conf")
            .to_str()
            .unwrap(),
    ]);
    sandbox.tmux(&[
        "set-option",
        "-w",
        "-t",
        "focus:",
        "@window_sidebar_focus_zoom",
        "0",
    ]);
    success(sandbox.command("focus", "enable").output().unwrap());
    let first = sandbox.tmux(&["display-message", "-p", "-t", "focus:", "#{pane_id}"]);
    let second = sandbox.tmux(&[
        "split-window",
        "-d",
        "-h",
        "-t",
        &first,
        "-P",
        "-F",
        "#{pane_id}",
        "sleep 3600",
    ]);
    let original_geometry = sandbox.geometry(&first);
    let mut client = Client::attach(&sandbox, "focus");
    client.expect("Auto zoom: off");
    client.send(b"\x1b[<0;113;1M\x1b[<0;113;1m");
    client.wait("click enables focus zoom", || {
        sandbox.tmux(&[
            "display-message",
            "-p",
            "-t",
            &first,
            "#{@window_sidebar_focus_zoom}",
        ]) == "1"
    });
    sandbox.tmux(&["select-pane", "-t", &first]);
    client.wait("left pane receives auto zoom", || {
        sandbox.tmux(&["display-message", "-p", "-t", &first, "#{pane_width}"]) == "77"
    });
    let clients = sandbox.tmux(&[
        "list-clients",
        "-t",
        "focus",
        "-F",
        "#{client_name}\t#{client_control_mode}",
    ]);
    let terminal = clients
        .lines()
        .find_map(|row| row.strip_suffix("\t0"))
        .unwrap();
    sandbox.tmux(&["refresh-client", "-t", terminal]);
    client.expect("Zoom:on");
    let width = |pane: &str| {
        sandbox
            .tmux(&["display-message", "-p", "-t", pane, "#{pane_width}"])
            .parse::<u16>()
            .unwrap()
    };
    let mouse_latency = best_latency(|| {
        // Return the first pane to focus before every sample.
        sandbox.tmux(&["select-pane", "-t", &first]);
        client.wait("first pane enlarged before the click", || {
            width(&first) >= 75
        });
        client.drain(Duration::from_millis(20));
        let started = std::time::Instant::now();
        client.click(&sandbox, &second, 5, 2, false);
        client.wait("mouse focus enlarges pane", || width(&second) >= 75);
        started.elapsed()
    });
    assert_latency(
        "Mouse focus latency",
        Duration::from_millis(300),
        mouse_latency,
    );
    let native_latency = best_latency(|| {
        sandbox.tmux(&["select-pane", "-t", &second]);
        client.wait("second pane enlarged before the selection", || {
            width(&second) >= 75
        });
        client.drain(Duration::from_millis(20));
        let started = std::time::Instant::now();
        sandbox.tmux(&["select-pane", "-t", &first]);
        client.wait("native focus enlarges pane", || width(&first) >= 75);
        started.elapsed()
    });
    assert_latency(
        "Focus zoom latency",
        Duration::from_millis(300),
        native_latency,
    );
    client.drain(Duration::from_millis(40));
    client.send(b"\x1b[<0;113;1M\x1b[<0;113;1m");
    client.wait("click restores baseline", || {
        sandbox.geometry(&first) == original_geometry
    });
    client.send(b"\x1b[<0;75;10M\x1b[<32;80;10M\x1b[<0;80;10m");
    client.wait("native border drag resizes panes", || {
        sandbox.tmux(&["display-message", "-p", "-t", &first, "#{pane_width}"]) != "45"
    });
    assert_eq!(
        sandbox.tmux(&[
            "display-message",
            "-p",
            "-t",
            &first,
            "#{@window_sidebar_focus_zoom}"
        ]),
        "0"
    );
    client.drain(Duration::from_millis(40));
    client.send(b"\x1bOP");
    client.expect("Explain status colors");
    client.send(b"a");
    client.wait("menu toggles focus zoom", || {
        sandbox.tmux(&[
            "display-message",
            "-p",
            "-t",
            &first,
            "#{@window_sidebar_focus_zoom}",
        ]) == "1"
    });
    println!("Mouse focus: {mouse_latency:?}; native selection: {native_latency:?}");
}

#[test]
fn installer_has_one_native_runtime_and_preserves_existing_configuration() {
    let sandbox = Sandbox::new();
    fs::write(
        sandbox.root.join(".tmux.conf"),
        "# Existing configuration\n",
    )
    .unwrap();
    for _ in 0..2 {
        success(
            Command::new(binary())
                .args([
                    "install",
                    "--home",
                    sandbox.root.to_str().unwrap(),
                    "--apply",
                ])
                .output()
                .unwrap(),
        );
    }
    let config = fs::read_to_string(sandbox.root.join(".config/tmux/window-sidebar.conf")).unwrap();
    assert!(!config.contains("python"));
    assert!(config.contains("rc-troll-tmux"));
    assert!(sandbox.root.join(".agents/tmux/rc-troll-tmux").is_file());
    let main = fs::read_to_string(sandbox.root.join(".tmux.conf")).unwrap();
    assert!(main.starts_with("# Existing configuration\n"));
    assert_eq!(main.matches("source-file").count(), 1);
}

#[test]
fn installer_writes_through_a_linked_configuration_and_keeps_modes() {
    use std::os::unix::fs::{PermissionsExt, symlink};
    let mode = |path: &Path| fs::metadata(path).unwrap().permissions().mode() & 0o777;
    let share = |path: &Path| fs::set_permissions(path, fs::Permissions::from_mode(0o755));
    let sandbox = Sandbox::new();
    let home = &sandbox.root;
    let dotfiles = home.join("dotfiles");
    let settings = home.join(".config/tmux");
    fs::create_dir_all(&settings).unwrap();
    fs::create_dir(&dotfiles).unwrap();
    for folder in [home, &settings, &dotfiles] {
        share(folder).unwrap();
    }
    let target = dotfiles.join("tmux.conf");
    fs::write(&target, "# Shared configuration\n").unwrap();
    fs::set_permissions(&target, fs::Permissions::from_mode(0o644)).unwrap();
    let link = home.join(".tmux.conf");
    symlink("dotfiles/tmux.conf", &link).unwrap();
    let install = || {
        success(
            Command::new(binary())
                .args(["install", "--home", home.to_str().unwrap(), "--apply"])
                .output()
                .unwrap(),
        )
    };
    install();
    assert_eq!(
        fs::read_link(&link).unwrap(),
        Path::new("dotfiles/tmux.conf")
    );
    let written = fs::read_to_string(&target).unwrap();
    assert!(written.starts_with("# Shared configuration\n"));
    assert_eq!(written.matches("source-file").count(), 1);
    assert_eq!(mode(&target), 0o644);
    for folder in [home, &settings, &dotfiles] {
        assert_eq!(mode(folder), 0o755, "{}", folder.display());
    }
    // A link can come before the file it names.
    fs::remove_file(&target).unwrap();
    install();
    assert!(fs::symlink_metadata(&link).unwrap().is_symlink());
    assert!(fs::read_to_string(&target).unwrap().contains("source-file"));
}

#[test]
fn native_commands_keep_numeric_session_targets_and_content_processes() {
    let sandbox = Sandbox::new();
    sandbox.start("0", "sleep 3600");
    let pane = sandbox.tmux(&["display-message", "-p", "-t", "0", "#{pane_id}"]);
    let pid = sandbox.tmux(&["display-message", "-p", "-t", &pane, "#{pane_pid}"]);
    success(sandbox.command("0", "enable").output().unwrap());
    for expected in [2, 3] {
        success(sandbox.command("0", "new").output().unwrap());
        assert_eq!(
            sandbox.tmux(&["list-windows", "-t", "0"]).lines().count(),
            expected
        );
        assert!(
            !sandbox
                .tmux(&[
                    "display-message",
                    "-p",
                    "-t",
                    "0",
                    "#{@window_sidebar_pane}"
                ])
                .is_empty()
        );
    }
    assert_eq!(
        sandbox.tmux(&["display-message", "-p", "-t", &pane, "#{pane_pid}"]),
        pid
    );
}

#[test]
fn exited_shell_does_not_leave_a_sidebar_window() {
    let sandbox = Sandbox::new();
    success(
        Command::new(binary())
            .args([
                "install",
                "--home",
                sandbox.root.to_str().unwrap(),
                "--apply",
            ])
            .output()
            .unwrap(),
    );
    sandbox.start("0", "sleep 3600");
    sandbox.tmux(&[
        "source-file",
        sandbox
            .root
            .join(".config/tmux/window-sidebar.conf")
            .to_str()
            .unwrap(),
    ]);
    success(sandbox.command("0", "enable").output().unwrap());
    let original = sandbox.tmux(&["display-message", "-p", "-t", "0", "#{window_id}"]);
    let original_content = sandbox.tmux(&["display-message", "-p", "-t", "0:", "#{pane_id}"]);
    let original_sidebar = sandbox.tmux(&[
        "display-message",
        "-p",
        "-t",
        "0",
        "#{@window_sidebar_pane}",
    ]);
    sandbox.tmux(&["select-pane", "-t", &original_sidebar]);
    let shell = sandbox.tmux(&[
        "new-window",
        "-P",
        "-F",
        "#{pane_id}",
        "-t",
        "0:",
        "-c",
        sandbox.root.to_str().unwrap(),
    ]);
    let window = sandbox.tmux(&["display-message", "-p", "-t", &shell, "#{window_id}"]);
    success(sandbox.command("0", "ensure").output().unwrap());
    sandbox.tmux(&["send-keys", "-t", &shell, "exit", "Enter"]);
    for _ in 0..100 {
        let remaining = sandbox.tmux(&["list-windows", "-t", "0", "-F", "#{window_id}"]);
        if !remaining.lines().any(|current| current == window) {
            assert_eq!(remaining, original);
            assert_eq!(
                sandbox.tmux(&["display-message", "-p", "-t", "0", "#{window_id}"]),
                original
            );
            assert_eq!(
                sandbox.tmux(&["display-message", "-p", "-t", "0:", "#{pane_id}"]),
                original_content
            );
            return;
        }
        std::thread::sleep(Duration::from_millis(20));
    }
    panic!("The sidebar kept an exited shell's window alive");
}

#[test]
fn new_shell_starts_with_its_final_content_size() {
    let sandbox = Sandbox::new();
    sandbox.start("0", "sleep 3600");
    success(sandbox.command("0", "enable").output().unwrap());
    let marker = sandbox.root.join("initial-shell-size");
    sandbox.tmux(&[
        "set-option",
        "-g",
        "default-command",
        &format!(
            "stty size > {}; exec /bin/sh",
            quote(marker.to_str().unwrap())
        ),
    ]);
    success(sandbox.command("0", "new").output().unwrap());
    wait_for_file(&marker);
    let actual = sandbox.tmux(&[
        "display-message",
        "-p",
        "-t",
        "0:",
        "#{pane_height} #{pane_width}",
    ]);
    assert_eq!(fs::read_to_string(marker).unwrap().trim(), actual);
}

fn worker(root: &Path) -> PathBuf {
    let output = root.join("worker");
    success(
        Command::new("rustc")
            .args([
                "--edition=2024",
                concat!(env!("CARGO_MANIFEST_DIR"), "/tests/fixtures/worker.rs"),
                "-o",
                output.to_str().unwrap(),
            ])
            .output()
            .unwrap(),
    );
    output
}
/// A shell creates a file first and fills it a moment later, so an empty one is not ready.
fn wait_for_file(path: &Path) {
    let end = std::time::Instant::now() + SETTLE;
    while std::time::Instant::now() < end {
        if fs::metadata(path).is_ok_and(|file| file.len() > 0) {
            return;
        }
        std::thread::sleep(Duration::from_millis(30));
    }
    panic!("Missing worker output: {}", path.display());
}
fn quote(text: &str) -> String {
    format!("'{}'", text.replace('\'', "'\\''"))
}

#[test]
fn exact_arguments_require_opt_in_and_legacy_snapshots_still_restore() {
    let sandbox = Sandbox::new();
    let worker = worker(&sandbox.root);
    let marker = sandbox.root.join("worker-output");
    let arguments = vec![
        worker.to_string_lossy().into_owned(),
        marker.to_string_lossy().into_owned(),
        "two words".into(),
        "; touch nope".into(),
        String::new(),
    ];
    sandbox.start(
        "source",
        &arguments
            .iter()
            .map(|arg| quote(arg))
            .collect::<Vec<_>>()
            .join(" "),
    );
    sandbox.tmux(&["new-session", "-d", "-s", "keep", "sleep 3600"]);
    wait_for_file(&marker);
    let snapshot: serde_json::Value = serde_json::from_str(&success(
        sandbox.command("source", "snapshot").output().unwrap(),
    ))
    .unwrap();
    let pane = &snapshot["windows"][0]["panes"][0];
    assert_eq!(pane["command_argv"], serde_json::json!(arguments));
    let plan: serde_json::Value = serde_json::from_str(&success(
        sandbox.command("source", "plan").output().unwrap(),
    ))
    .unwrap();
    assert_eq!(plan["commands"], serde_json::json!([]));
    sandbox.tmux(&["kill-session", "-t", "source"]);
    fs::remove_file(&marker).unwrap();
    success(sandbox.command("source", "restore").output().unwrap());
    assert!(!marker.exists());
    let mut restore = sandbox.command("source", "restore");
    restore.args(["--rerun", pane["pane_id"].as_str().unwrap()]);
    assert!(success(restore.output().unwrap()).contains("recovered-source"));
    wait_for_file(&marker);
    let restored = fs::read(&marker).unwrap();
    assert!(
        restored
            .windows(b"two words\0; touch nope\0\0".len())
            .any(|part| part == b"two words\0; touch nope\0\0")
    );
    assert!(!sandbox.root.join("nope").exists());
    assert_eq!(snapshot["version"], 1);
}

#[test]
fn shared_recovery_restores_sidebars_without_separate_renderers() {
    let sandbox = Sandbox::new();
    success(
        Command::new(binary())
            .args([
                "install",
                "--home",
                sandbox.root.to_str().unwrap(),
                "--apply",
                "--shared",
            ])
            .output()
            .unwrap(),
    );
    sandbox.start("source", "sleep 3600");
    sandbox.tmux(&[
        "source-file",
        sandbox
            .root
            .join(".config/tmux/window-sidebar.conf")
            .to_str()
            .unwrap(),
    ]);
    sandbox.tmux(&["new-window", "-d", "-t", "source:", "sleep 3600"]);
    sandbox.tmux(&["new-session", "-d", "-s", "keep", "sleep 3600"]);
    let content = sandbox.tmux(&["display-message", "-p", "-t", "source:", "#{pane_id}"]);
    success(sandbox.command("source", "enable").output().unwrap());
    success(sandbox.command("source", "snapshot").output().unwrap());
    sandbox.tmux(&["kill-session", "-t", "source"]);
    let mut restore = sandbox.command("source", "restore");
    restore.args(["--rerun", &content]);
    assert!(success(restore.output().unwrap()).contains("recovered-source"));
    let sidebars = sandbox.tmux(&[
        "list-panes",
        "-s",
        "-t",
        "recovered-source",
        "-F",
        "#{window_id}\t#{@window_sidebar}\t#{@shared_sidebar}\t#{pane_start_command}",
    ]);
    let sidebars = sidebars
        .lines()
        .filter(|row| row.split('\t').nth(1) == Some("1"))
        .collect::<Vec<_>>();
    assert_eq!(sidebars.len(), 2, "one sidebar per window: {sidebars:?}");
    for row in sidebars {
        let fields = row.split('\t').collect::<Vec<_>>();
        assert_eq!(
            fields[2], "1",
            "a restored sidebar joins the shared renderer: {row}"
        );
        assert!(!fields[3].contains("render"), "no separate renderer: {row}");
    }
    let mut client = Client::attach(&sandbox, "recovered-source");
    client.wait("recovered shared sidebar draws", || {
        let sidebar = sandbox.tmux(&[
            "display-message",
            "-p",
            "-t",
            "recovered-source:",
            "#{@window_sidebar_pane}",
        ]);
        !sidebar.is_empty()
            && sandbox
                .tmux(&["capture-pane", "-p", "-t", &sidebar])
                .contains("+ New")
    });
}

fn event_file(sandbox: &Sandbox) -> PathBuf {
    let host = success(Command::new("uname").arg("-n").output().unwrap())
        .trim()
        .trim_end_matches(".local")
        .to_owned();
    let directory = sandbox.root.join("events/hosts");
    fs::create_dir_all(&directory).unwrap();
    directory.join(format!("{host}-2026-11-04.jsonl"))
}
fn append_event(path: &Path, record: serde_json::Value) {
    use std::io::Write;
    writeln!(
        fs::OpenOptions::new()
            .create(true)
            .append(true)
            .open(path)
            .unwrap(),
        "{record}"
    )
    .unwrap();
}
#[test]
fn shared_events_keep_unread_markers_and_unknown_rows_have_no_status() {
    let sandbox = Sandbox::new();
    sandbox.start("source", "sleep 3600");
    let pane = sandbox.tmux(&["display-message", "-p", "-t", "source", "#{pane_id}"]);
    let window = sandbox.tmux(&["display-message", "-p", "-t", "source", "#{window_id}"]);
    let pid: u32 = sandbox
        .tmux(&["display-message", "-p", "-t", &pane, "#{pane_pid}"])
        .parse()
        .unwrap();
    sandbox.tmux(&["new-window", "-t", "source:", "sleep 3600"]);
    let path = event_file(&sandbox);
    append_event(
        &path,
        serde_json::json!({"event":"Stop","session":"first","agent":"claude","agent_pid":pid,"tmux":pane,"ts":1}),
    );
    let dump = || {
        serde_json::from_str::<serde_json::Value>(&success(
            sandbox.command("source", "dump").output().unwrap(),
        ))
        .unwrap()
    };
    let initial = dump();
    assert_eq!(initial[0]["state"], "done");
    assert_eq!(initial[0]["unread"], true);
    assert_eq!(initial[1]["state"], "");
    sandbox.tmux(&["select-window", "-t", &window]);
    let viewed = dump();
    assert_eq!(viewed[0]["state"], "idle");
    assert_eq!(viewed[0]["unread"], false);
    let (file, offset) = viewed[0]["attention"]
        .as_str()
        .unwrap()
        .rsplit_once(':')
        .unwrap();
    let shared = fs::read_dir(path.parent().unwrap())
        .unwrap()
        .flat_map(|entry| {
            fs::read_to_string(entry.unwrap().path())
                .unwrap()
                .lines()
                .filter_map(|line| serde_json::from_str::<serde_json::Value>(line).ok())
                .filter(|record| record["event"] == "Acknowledged")
                .collect::<Vec<_>>()
        })
        .collect::<Vec<_>>();
    assert_eq!(
        shared.len(),
        1,
        "Viewing the pane shares one acknowledgement"
    );
    assert_eq!(shared[0]["session"], "first");
    assert_eq!(shared[0]["file"], file);
    assert_eq!(shared[0]["offset"].as_u64(), offset.parse().ok());
    sandbox.tmux(&["next-window", "-t", "source"]);
    append_event(
        &path,
        serde_json::json!({"event":"Stop","session":"first","agent":"claude","agent_pid":pid,"tmux":pane,"ts":1}),
    );
    assert_eq!(
        dump()[0]["unread"],
        true,
        "A new record at the same timestamp is a new completion"
    );
    append_event(
        &path,
        serde_json::json!({"event":"PermissionRequest","session":"first","agent_pid":pid,"tmux":pane,"ts":2}),
    );
    assert_eq!(dump()[0]["state"], "waiting");
    assert_eq!(dump()[0]["unread"], true);
    sandbox.tmux(&["select-window", "-t", &window]);
    let viewed = dump();
    assert_eq!(
        viewed[0]["state"], "waiting",
        "Viewing a request does not approve it"
    );
    assert_eq!(viewed[0]["unread"], false);
    sandbox.tmux(&["next-window", "-t", "source"]);
    assert_eq!(dump()[0]["unread"], false);
    append_event(
        &path,
        serde_json::json!({"event":"Notification","session":"first","agent_pid":pid,"tmux":pane,"ts":2}),
    );
    assert_eq!(
        dump()[0]["unread"],
        true,
        "A new notification needs attention again"
    );
}

/// macOS can take another name from the network. The sidebar reads the log of the saved name.
#[test]
fn the_sidebar_reads_the_log_of_the_saved_host_name() {
    let sandbox = Sandbox::new();
    sandbox.start("source", "sleep 3600");
    let pane = sandbox.tmux(&["display-message", "-p", "-t", "source", "#{pane_id}"]);
    let pid = sandbox.tmux(&["display-message", "-p", "-t", &pane, "#{pane_pid}"]);
    let pid: u32 = pid.parse().unwrap();
    let root = sandbox.root.join("events");
    rc_troll_hooks::host::fix(&root).unwrap();
    let saved = fs::read_dir(root.join("host-names"))
        .unwrap()
        .next()
        .expect("this machine has an identity")
        .unwrap();
    fs::write(saved.path(), "first-name\n").unwrap();
    fs::create_dir_all(root.join("hosts")).unwrap();
    append_event(
        &root.join("hosts/first-name-2026-11-04.jsonl"),
        serde_json::json!({"event":"UserPromptSubmit","session":"first","agent":"claude","agent_pid":pid,"tmux":pane,"ts":1}),
    );
    let dump = success(sandbox.command("source", "dump").output().unwrap());
    let rows: serde_json::Value = serde_json::from_str(&dump).unwrap();
    assert_eq!(rows[0]["state"], "working");
}

/// The hook records the start time in the C locale. A launcher in another locale
/// must read the same words, or every agent loses its status.
#[test]
fn status_survives_a_launcher_in_another_language() {
    let sandbox = Sandbox::new();
    sandbox.start("source", "sleep 3600");
    let pane = sandbox.tmux(&["display-message", "-p", "-t", "source", "#{pane_id}"]);
    let pid = sandbox.tmux(&["display-message", "-p", "-t", &pane, "#{pane_pid}"]);
    let started = success(
        Command::new("/bin/ps")
            .env("LC_ALL", "C")
            .args(["-p", &pid, "-o", "lstart="])
            .output()
            .unwrap(),
    );
    append_event(
        &event_file(&sandbox),
        serde_json::json!({
            "event": "UserPromptSubmit",
            "session": "first",
            "agent": "codex",
            "agent_pid": pid.parse::<u32>().unwrap(),
            "agent_start": started.trim(),
            "tmux": pane,
            "ts": 1,
        }),
    );
    for variable in ["LC_ALL", "LC_TIME", "LANG"] {
        let output = sandbox
            .command("source", "dump")
            .env_remove("LC_ALL")
            .env(variable, "zh_TW.UTF-8")
            .output()
            .unwrap();
        let rows: serde_json::Value = serde_json::from_str(&success(output)).unwrap();
        assert_eq!(rows[0]["state"], "working", "{variable}");
    }
}

#[test]
fn wrapped_agent_recovery_preserves_launcher_model_and_profile() {
    let sandbox = Sandbox::new();
    let worker = worker(&sandbox.root);
    let bin = sandbox.root.join("bin");
    fs::create_dir(&bin).unwrap();
    fs::copy(worker, bin.join("claude")).unwrap();
    success(
        Command::new("rustc")
            .args(["--edition=2024", "tests/fixtures/launcher.rs", "-o"])
            .arg(bin.join("relay"))
            .current_dir(env!("CARGO_MANIFEST_DIR"))
            .output()
            .unwrap(),
    );
    let marker = sandbox.root.join("resumed-wrapper");
    let child_pid = sandbox.root.join("child-pid");
    let profile = sandbox.root.join("wrapped profile");
    fs::create_dir(&profile).unwrap();
    sandbox.start("source", &format!("env CLAUDE_CONFIG_DIR={} TEST_WORKER_OUTPUT={} TEST_CHILD_PID={} {} launch claude --model test-model -- --resume original-session --effort high", quote(profile.to_str().unwrap()), quote(marker.to_str().unwrap()), quote(child_pid.to_str().unwrap()), quote(bin.join("relay").to_str().unwrap())));
    sandbox.tmux(&["new-session", "-d", "-s", "keep", "sleep 3600"]);
    wait_for_file(&marker);
    let pane = sandbox.tmux(&["display-message", "-p", "-t", "source", "#{pane_id}"]);
    wait_for_file(&child_pid);
    let pid: u32 = fs::read_to_string(&child_pid).unwrap().parse().unwrap();
    append_event(
        &event_file(&sandbox),
        serde_json::json!({"event":"Stop","session":"saved-wrapper","agent":"claude","agent_pid":pid,"tmux":pane,"ts":1}),
    );
    let snapshot: serde_json::Value = serde_json::from_str(&success(
        sandbox.command("source", "snapshot").output().unwrap(),
    ))
    .unwrap();
    let agent = &snapshot["windows"][0]["panes"][0]["agent"];
    assert_eq!(
        agent["launch"]["launcher"][0],
        bin.join("relay").to_str().unwrap()
    );
    assert_eq!(agent["launch"]["model"], "test-model");
    assert_eq!(agent["profile"], profile.to_str().unwrap());
    sandbox.tmux(&[
        "set-environment",
        "-g",
        "PATH",
        &format!("{}:{}", bin.display(), std::env::var("PATH").unwrap()),
    ]);
    sandbox.tmux(&[
        "set-environment",
        "-g",
        "TEST_WORKER_OUTPUT",
        marker.to_str().unwrap(),
    ]);
    sandbox.tmux(&[
        "set-environment",
        "-g",
        "TEST_CHILD_PID",
        child_pid.to_str().unwrap(),
    ]);
    let snapshot_path = fs::read_dir(sandbox.root.join("state/snapshots"))
        .unwrap()
        .next()
        .unwrap()
        .unwrap()
        .path();
    let mut legacy = snapshot;
    legacy["windows"][0]["panes"][0]["agent"]["launch"]
        .as_object_mut()
        .unwrap()
        .remove("launcher");
    fs::write(snapshot_path, serde_json::to_vec(&legacy).unwrap()).unwrap();
    sandbox.tmux(&["kill-session", "-t", "source"]);
    fs::remove_file(&marker).unwrap();
    let mut restore = sandbox.command("source", "restore");
    restore.env(
        "PATH",
        format!("{}:{}", bin.display(), std::env::var("PATH").unwrap()),
    );
    assert_eq!(success(restore.output().unwrap()), "recovered-source");
    wait_for_file(&marker);
    let launched = fs::read_to_string(marker).unwrap();
    assert!(launched.contains("--model\0test-model\0--resume\0saved-wrapper\0--effort\0high\0"));
    assert!(launched.ends_with(profile.to_str().unwrap()));
    assert!(!launched.contains("original-session"));
    assert_eq!(
        launched
            .split('\0')
            .filter(|argument| *argument == "--resume")
            .count(),
        1
    );
}

#[test]
fn ollama_launch_without_separator_restores_both_agents() {
    for agent_name in ["claude", "codex"] {
        ollama_launch_recovery(agent_name);
    }
}
fn ollama_launch_recovery(agent_name: &str) {
    let sandbox = Sandbox::new();
    let bin = sandbox.root.join("bin");
    fs::create_dir(&bin).unwrap();
    fs::copy(worker(&sandbox.root), bin.join(agent_name)).unwrap();
    success(
        Command::new("rustc")
            .args(["--edition=2024", "tests/fixtures/launcher.rs", "-o"])
            .arg(bin.join("ollama"))
            .current_dir(env!("CARGO_MANIFEST_DIR"))
            .output()
            .unwrap(),
    );
    let profile = sandbox.root.join("profile");
    fs::create_dir(&profile).unwrap();
    let variable = if agent_name == "claude" {
        "CLAUDE_CONFIG_DIR"
    } else {
        "CODEX_HOME"
    };
    let marker = sandbox.root.join("restored-arguments");
    let child_pid = sandbox.root.join("child-pid");
    sandbox.start("source", &format!("env {variable}={} TEST_WORKER_OUTPUT={} TEST_CHILD_PID={} {} launch {agent_name} --model test-model --yes",quote(profile.to_str().unwrap()),quote(marker.to_str().unwrap()),quote(child_pid.to_str().unwrap()),quote(bin.join("ollama").to_str().unwrap())));
    sandbox.tmux(&["new-session", "-d", "-s", "keep", "sleep 3600"]);
    wait_for_file(&marker);
    wait_for_file(&child_pid);
    let pid: u32 = fs::read_to_string(&child_pid).unwrap().parse().unwrap();
    let pane = sandbox.tmux(&["display-message", "-p", "-t", "source:", "#{pane_id}"]);
    append_event(
        &event_file(&sandbox),
        serde_json::json!({"event":"Stop","session":"saved-current","agent":agent_name,"agent_pid":pid,"tmux":pane,"ts":1}),
    );
    let mut snapshot: serde_json::Value = serde_json::from_str(&success(
        sandbox.command("source", "snapshot").output().unwrap(),
    ))
    .unwrap();
    let expected = serde_json::json!([
        bin.join("ollama").to_str().unwrap(),
        "launch",
        agent_name,
        "--model",
        "test-model",
        "--yes",
        "--"
    ]);
    assert_eq!(
        snapshot["windows"][0]["panes"][0]["agent"]["launch"]["launcher"],
        expected
    );
    // Older snapshots retain wrapper arguments but omit launcher options from the prefix.
    snapshot["windows"][0]["panes"][0]["agent"]["launch"]["launcher"] =
        serde_json::json!([bin.join("ollama").to_str().unwrap(), "launch", agent_name]);
    let path = fs::read_dir(sandbox.root.join("state/snapshots"))
        .unwrap()
        .next()
        .unwrap()
        .unwrap()
        .path();
    fs::write(path, serde_json::to_vec(&snapshot).unwrap()).unwrap();
    let plan: serde_json::Value = serde_json::from_str(&success(
        sandbox.command("source", "plan").output().unwrap(),
    ))
    .unwrap();
    assert_eq!(
        plan["snapshot"]["windows"][0]["panes"][0]["agent"]["launch"]["launcher"],
        expected
    );
    for (name, value) in [
        ("TEST_WORKER_OUTPUT", marker.to_str().unwrap()),
        ("TEST_CHILD_PID", child_pid.to_str().unwrap()),
    ] {
        sandbox.tmux(&["set-environment", "-g", name, value]);
    }
    sandbox.tmux(&["kill-session", "-t", "source"]);
    fs::remove_file(&marker).unwrap();
    fs::remove_file(&child_pid).unwrap();
    success(sandbox.command("source", "restore").output().unwrap());
    wait_for_file(&marker);
    wait_for_file(&child_pid);
    let restored = fs::read_to_string(marker).unwrap();
    let resume = if agent_name == "claude" {
        "--resume"
    } else {
        "resume"
    };
    assert!(restored.contains(&format!("{resume}\0saved-current\0")));
    assert!(restored.contains("--model\0test-model\0"));
    assert_eq!(
        restored
            .split('\0')
            .filter(|argument| *argument == resume)
            .count(),
        1
    );
}

#[test]
fn wrapped_codex_without_hooks_recovers_the_current_conversation() {
    let sandbox = Sandbox::new();
    let bin = sandbox.root.join("bin");
    fs::create_dir(&bin).unwrap();
    fs::copy(worker(&sandbox.root), bin.join("codex")).unwrap();
    success(
        Command::new("rustc")
            .args(["--edition=2024", "tests/fixtures/launcher.rs", "-o"])
            .arg(bin.join("relay"))
            .current_dir(env!("CARGO_MANIFEST_DIR"))
            .output()
            .unwrap(),
    );
    let profile = sandbox.root.join("codex profile");
    fs::create_dir_all(profile.join("sessions")).unwrap();
    let current = "00000000-0000-7000-8000-000000000002";
    let original = "00000000-0000-7000-8000-000000000001";
    fs::write(
        profile.join("session_index.jsonl"),
        serde_json::to_vec(&serde_json::json!({"id":current,"thread_name":"Wrapped current"}))
            .unwrap(),
    )
    .unwrap();
    fs::write(
        profile
            .join("sessions")
            .join(format!("rollout-{current}.jsonl")),
        serde_json::to_vec(&serde_json::json!({"type":"session_meta","payload":{"id":current}}))
            .unwrap(),
    )
    .unwrap();
    let marker = sandbox.root.join("codex-arguments");
    let child_pid = sandbox.root.join("codex-pid");
    sandbox.start("source", &format!("env CODEX_HOME={} TEST_WORKER_OUTPUT={} TEST_CHILD_PID={} {} launch codex --model test-model -- resume {original}",quote(profile.to_str().unwrap()),quote(marker.to_str().unwrap()),quote(child_pid.to_str().unwrap()),quote(bin.join("relay").to_str().unwrap())));
    sandbox.tmux(&["new-session", "-d", "-s", "keep", "sleep 3600"]);
    wait_for_file(&marker);
    sandbox.tmux(&[
        "select-pane",
        "-t",
        "source:",
        "-T",
        "Wrapped current | work",
    ]);
    let snapshot: serde_json::Value = serde_json::from_str(&success(
        sandbox.command("source", "snapshot").output().unwrap(),
    ))
    .unwrap();
    let agent = &snapshot["windows"][0]["panes"][0]["agent"];
    assert_eq!(agent["session_id"], current);
    assert_eq!(agent["profile"], profile.to_str().unwrap());
    assert_eq!(
        agent["launch"]["launcher"],
        serde_json::json!([
            bin.join("relay").to_str().unwrap(),
            "launch",
            "codex",
            "--model",
            "test-model",
            "--"
        ])
    );
    for (name, value) in [
        ("TEST_WORKER_OUTPUT", marker.to_str().unwrap()),
        ("TEST_CHILD_PID", child_pid.to_str().unwrap()),
    ] {
        sandbox.tmux(&["set-environment", "-g", name, value]);
    }
    sandbox.tmux(&["kill-session", "-t", "source"]);
    fs::remove_file(&marker).unwrap();
    fs::remove_file(&child_pid).unwrap();
    success(sandbox.command("source", "restore").output().unwrap());
    wait_for_file(&marker);
    wait_for_file(&child_pid);
    let restored = fs::read_to_string(&marker).unwrap();
    assert!(restored.contains(&format!("resume\0{current}\0")));
    assert!(restored.contains("--model\0test-model\0"));
    assert!(!restored.contains(original));
    assert!(!restored.contains("--no-daemon"));
    assert_eq!(
        restored
            .split('\0')
            .filter(|argument| *argument == "resume")
            .count(),
        1
    );
}

#[test]
fn codex_switched_title_without_hooks_restores_the_current_conversation() {
    let sandbox = Sandbox::new();
    let worker = worker(&sandbox.root);
    let bin = sandbox.root.join("bin");
    fs::create_dir(&bin).unwrap();
    fs::copy(worker, bin.join("codex")).unwrap();
    let profile = sandbox.root.join(".codex");
    let sessions = profile.join("sessions/2026/11/06");
    fs::create_dir_all(&sessions).unwrap();
    let launch_identity = "00000000-0000-7000-8000-000000000001";
    let identity = "00000000-0000-7000-8000-000000000002";
    fs::write(
        sessions.join(format!("rollout-{identity}.jsonl")),
        serde_json::to_vec(&serde_json::json!({"type":"session_meta","payload":{"id":identity}}))
            .unwrap(),
    )
    .unwrap();
    fs::write(
        profile.join("session_index.jsonl"),
        serde_json::to_vec(
            &serde_json::json!({"id":identity,"thread_name":"Current conversation"}),
        )
        .unwrap(),
    )
    .unwrap();
    let marker = sandbox.root.join("resumed-codex-without-hooks");
    sandbox.start(
        "source",
        &format!(
            "env CODEX_HOME={} TEST_WORKER_OUTPUT={} {} resume {launch_identity}",
            quote(profile.to_str().unwrap()),
            quote(marker.to_str().unwrap()),
            quote(bin.join("codex").to_str().unwrap())
        ),
    );
    sandbox.tmux(&["new-session", "-d", "-s", "keep", "sleep 3600"]);
    wait_for_file(&marker);
    sandbox.tmux(&[
        "select-pane",
        "-t",
        "source:",
        "-T",
        "Current conversation | work",
    ]);
    let snapshot: serde_json::Value = serde_json::from_str(&success(
        sandbox.command("source", "snapshot").output().unwrap(),
    ))
    .unwrap();
    assert_eq!(
        snapshot["windows"][0]["panes"][0]["agent"]["session_id"],
        identity
    );
    let path = fs::read_dir(sandbox.root.join("state/snapshots"))
        .unwrap()
        .next()
        .unwrap()
        .unwrap()
        .path();
    let mut old = snapshot;
    old["windows"][0]["panes"][0]["agent"] = serde_json::json!({});
    old["windows"][0]["panes"][0]["command_argv"] = serde_json::json!([]);
    fs::write(path, serde_json::to_vec(&old).unwrap()).unwrap();
    sandbox.tmux(&[
        "set-environment",
        "-g",
        "PATH",
        &format!("{}:{}", bin.display(), std::env::var("PATH").unwrap()),
    ]);
    sandbox.tmux(&[
        "set-environment",
        "-g",
        "TEST_WORKER_OUTPUT",
        marker.to_str().unwrap(),
    ]);
    sandbox.tmux(&["kill-session", "-t", "source"]);
    fs::remove_file(&marker).unwrap();
    sandbox.tmux(&["new-session", "-d", "-s", "recovered-source", "sleep 3600"]);
    let original = sandbox.tmux(&[
        "display-message",
        "-p",
        "-t",
        "recovered-source",
        "#{pane_pid}",
    ]);
    let mut restore = sandbox.command("source", "restore");
    restore.env(
        "PATH",
        format!("{}:{}", bin.display(), std::env::var("PATH").unwrap()),
    );
    assert_eq!(success(restore.output().unwrap()), "recovered-source-2");
    wait_for_file(&marker);
    let launched = fs::read_to_string(marker).unwrap();
    assert!(launched.contains(&format!("resume\0{identity}\0")));
    assert!(!launched.contains("--no-daemon"));
    assert_eq!(
        sandbox.tmux(&[
            "display-message",
            "-p",
            "-t",
            "recovered-source",
            "#{pane_pid}"
        ]),
        original
    );
}

#[test]
fn codex_recovery_preserves_no_daemon() {
    let sandbox = Sandbox::new();
    let worker = worker(&sandbox.root);
    let bin = sandbox.root.join("bin");
    fs::create_dir(&bin).unwrap();
    fs::copy(worker, bin.join("codex")).unwrap();
    let marker = sandbox.root.join("resumed-codex");
    sandbox.start(
        "source",
        &format!(
            "env TEST_WORKER_OUTPUT={} {} --no-daemon resume saved-codex",
            quote(marker.to_str().unwrap()),
            quote(bin.join("codex").to_str().unwrap())
        ),
    );
    sandbox.tmux(&["new-session", "-d", "-s", "keep", "sleep 3600"]);
    wait_for_file(&marker);
    let pane = sandbox.tmux(&["display-message", "-p", "-t", "source", "#{pane_id}"]);
    let pid: u32 = sandbox
        .tmux(&["display-message", "-p", "-t", &pane, "#{pane_pid}"])
        .parse()
        .unwrap();
    append_event(
        &event_file(&sandbox),
        serde_json::json!({"event":"Stop","session":"saved-codex","agent":"codex","agent_pid":pid,"tmux":pane,"ts":1}),
    );
    let snapshot: serde_json::Value = serde_json::from_str(&success(
        sandbox.command("source", "snapshot").output().unwrap(),
    ))
    .unwrap();
    assert_eq!(
        snapshot["windows"][0]["panes"][0]["agent"]["launch"]["no_daemon"],
        true
    );
    sandbox.tmux(&[
        "set-environment",
        "-g",
        "PATH",
        &format!("{}:{}", bin.display(), std::env::var("PATH").unwrap()),
    ]);
    sandbox.tmux(&[
        "set-environment",
        "-g",
        "TEST_WORKER_OUTPUT",
        marker.to_str().unwrap(),
    ]);
    sandbox.tmux(&["kill-session", "-t", "source"]);
    fs::remove_file(&marker).unwrap();
    let mut restore = sandbox.command("source", "restore");
    restore.env(
        "PATH",
        format!("{}:{}", bin.display(), std::env::var("PATH").unwrap()),
    );
    assert_eq!(success(restore.output().unwrap()), "recovered-source");
    wait_for_file(&marker);
    let launched = fs::read_to_string(marker).unwrap();
    assert!(launched.contains("--no-daemon\0resume\0saved-codex\0"));
}

#[test]
fn agent_recovery_preserves_profile_labels_and_split_proportions() {
    let sandbox = Sandbox::new();
    let worker = worker(&sandbox.root);
    let bin = sandbox.root.join("bin");
    fs::create_dir(&bin).unwrap();
    fs::copy(worker, bin.join("claude")).unwrap();
    let marker = sandbox.root.join("resumed");
    let profile = sandbox.root.join("profile with spaces");
    fs::create_dir(&profile).unwrap();
    let command = format!(
        "env CLAUDE_CONFIG_DIR={} TEST_WORKER_OUTPUT={} {} --resume conversation-123 --model test-model --effort high",
        quote(profile.to_str().unwrap()),
        quote(marker.to_str().unwrap()),
        quote(bin.join("claude").to_str().unwrap())
    );
    sandbox.start("source", &command);
    sandbox.tmux(&["new-session", "-d", "-s", "keep", "sleep 3600"]);
    wait_for_file(&marker);
    sandbox.tmux(&[
        "set-environment",
        "-g",
        "PATH",
        &format!("{}:{}", bin.display(), std::env::var("PATH").unwrap()),
    ]);
    sandbox.tmux(&[
        "set-environment",
        "-g",
        "TEST_WORKER_OUTPUT",
        marker.to_str().unwrap(),
    ]);
    let pane = sandbox.tmux(&["display-message", "-p", "-t", "source", "#{pane_id}"]);
    let pid: u32 = sandbox
        .tmux(&["display-message", "-p", "-t", &pane, "#{pane_pid}"])
        .parse()
        .unwrap();
    sandbox.tmux(&[
        "split-window",
        "-d",
        "-h",
        "-l",
        "30",
        "-t",
        &pane,
        "sleep 3600",
    ]);
    sandbox.tmux(&[
        "set-option",
        "-p",
        "-t",
        &pane,
        "@window_sidebar_label",
        "Saved agent",
    ]);
    append_event(
        &event_file(&sandbox),
        serde_json::json!({"event":"Stop","session":"conversation-123","agent":"claude","agent_pid":pid,"tmux":pane,"cwd":sandbox.root,"ts":1}),
    );
    let snapshot: serde_json::Value = serde_json::from_str(&success(
        sandbox.command("source", "snapshot").output().unwrap(),
    ))
    .unwrap();
    assert_eq!(
        snapshot["windows"][0]["panes"][0]["agent"]["profile"],
        profile.to_str().unwrap()
    );
    assert_eq!(
        snapshot["windows"][0]["panes"][0]["agent"]["launch"]["model"],
        "test-model"
    );
    assert!(
        success(sandbox.command("source", "restore").output().unwrap())
            .contains("Nothing to restore")
    );
    let path = fs::read_dir(sandbox.root.join("state/snapshots"))
        .unwrap()
        .next()
        .unwrap()
        .unwrap()
        .path();
    // A V1 snapshot from the retired implementation has no window label field.
    let mut legacy = snapshot;
    legacy["windows"][0]
        .as_object_mut()
        .unwrap()
        .remove("label");
    fs::write(&path, serde_json::to_vec(&legacy).unwrap()).unwrap();
    sandbox.tmux(&["kill-session", "-t", "source"]);
    fs::remove_file(&marker).unwrap();
    let mut restore = sandbox.command("source", "restore");
    restore.env(
        "PATH",
        format!("{}:{}", bin.display(), std::env::var("PATH").unwrap()),
    );
    let restored = success(restore.output().unwrap());
    assert!(restored.contains("recovered-source"), "{restored}");
    wait_for_file(&marker);
    let launched = String::from_utf8(fs::read(&marker).unwrap()).unwrap();
    assert!(launched.contains("--resume\0conversation-123\0--model\0test-model\0--effort\0high\0"));
    assert!(launched.ends_with(profile.to_str().unwrap()));
    let panes = sandbox.tmux(&[
        "list-panes",
        "-t",
        "recovered-source",
        "-F",
        "#{@window_sidebar}\t#{pane_width}\t#{pane_height}\t#{@window_sidebar_label}",
    ]);
    let contents = panes
        .lines()
        .map(|line| line.split('\t').collect::<Vec<_>>())
        .filter(|fields| fields[0].is_empty())
        .collect::<Vec<_>>();
    assert_eq!(contents.len(), 2);
    assert!(contents[0][1].parse::<u16>().unwrap() > contents[1][1].parse::<u16>().unwrap());
    assert_eq!(contents[0][2], contents[1][2]);
    assert_eq!(contents[0][3], "Saved agent");
}

struct Client {
    child: std::process::Child,
    master: fs::File,
    slave: fs::File,
    socket: PathBuf,
    width: u16,
}

#[test]
fn shared_wheel_selects_one_adjacent_entry() {
    check_wheel_selection(true);
}

#[test]
fn separate_wheel_selects_one_adjacent_entry() {
    check_wheel_selection(false);
}

#[test]
fn shared_wheel_repeats_without_a_pause() {
    let (sandbox, mut client, contents) = wheel_session(true);
    client.drain(Duration::from_millis(200));
    let started = std::time::Instant::now();
    while started.elapsed() < Duration::from_millis(400) {
        client.send(b"\x1b[<65;6;8M");
        client.drain(Duration::from_millis(20));
    }
    client.send(b"\x1b[23~");
    client.wait("tmux drains continuous scrolling", || {
        sandbox.tmux(&["show-option", "-qv", "-t", "wheel", "@wheel_test_drained"]) == "1"
    });
    client.wait(
        "continuous scrolling advances beyond the first entry",
        || {
            let active = sandbox.tmux(&["display-message", "-p", "-t", "wheel:", "#{pane_id}"]);
            contents[2..].contains(&active)
        },
    );
}

/// The service lost its tmux server first, so its next read failed and it left
/// without removing the socket. Every test run added more dead files.
#[test]
fn a_dead_tmux_server_leaves_no_shared_socket() {
    let (sandbox, _client, _contents) = wheel_session(true);
    let endpoint = fs::read_dir(sandbox.root.join("state"))
        .unwrap()
        .flatten()
        .map(|file| file.file_name().into_string().unwrap())
        .find_map(|name| {
            let stem = name.strip_suffix(".pid")?;
            stem.starts_with("shared-").then(|| format!("{stem}.sock"))
        })
        .expect("the service records its pid");
    // SAFETY: geteuid takes no arguments and has no preconditions.
    let uid = unsafe { libc::geteuid() };
    let endpoint = PathBuf::from(format!("/tmp/rc-troll-tmux-{uid}")).join(endpoint);
    assert!(endpoint.exists());
    sandbox.tmux(&["kill-server"]);
    let started = std::time::Instant::now();
    while endpoint.exists() && started.elapsed() < Duration::from_secs(10) {
        std::thread::sleep(Duration::from_millis(50));
    }
    assert!(!endpoint.exists(), "{}", endpoint.display());
}

/// A trackpad flick sends hundreds of ticks. Each foreground helper held the
/// client queue for about 14 ms, so 300 ticks froze keys for seconds after the
/// last tick.
#[test]
fn shared_wheel_burst_does_not_block_keys() {
    let (sandbox, mut client, _contents) = wheel_session(true);
    client.drain(Duration::from_millis(200));
    let tick = wheel_tick(&sandbox, &client, WHEEL_UP);
    flick(&mut client, &tick, 300);
    client.send(b"\x1b[23~");
    let sent = std::time::Instant::now();
    client.wait("a key after a wheel burst runs at once", || {
        sandbox.tmux(&["show-option", "-qv", "-t", "wheel", "@wheel_test_drained"]) == "1"
    });
    let lag = sent.elapsed();
    println!("key after a wheel burst: {lag:?}");
    assert!(lag < Duration::from_millis(1000), "the key waited {lag:?}");
}

/// Each helper costs the tmux server a fork, so tmux must drop most ticks itself.
/// The scroll lasts three seconds, because a limit can wear off: a pause that ends
/// with the clock second adds one timer per second, and more ticks pass each time.
#[test]
fn a_long_wheel_scroll_starts_few_helpers_and_reverses_at_once() {
    let (sandbox, mut client, _contents) = wheel_session(true);
    let log = log_helper_starts(&sandbox, &["WheelUpPane", "WheelDownPane"]);
    let starts = |input: &str| fs::read_to_string(&log).unwrap().matches(input).count();
    let up = wheel_tick(&sandbox, &client, WHEEL_UP);
    let down = wheel_tick(&sandbox, &client, WHEEL_DOWN);
    let started = std::time::Instant::now();
    flick(&mut client, &up, 750);
    client.send(&down);
    client.wait("one tick in the other direction starts a helper", || {
        starts("wheel-down:") == 1
    });
    // tmux pauses for 50 ms after each tick that passes.
    let limit = started.elapsed().as_millis() as usize / 50 + 2;
    let helpers = starts("wheel-up:");
    println!("helpers for 750 wheel ticks: {helpers} (limit {limit})");
    assert!(
        (1..=limit).contains(&helpers),
        "{helpers} helpers for 750 ticks, the limit is {limit}"
    );
}

/// The timer that ends a wheel pause runs in the queue of the client that
/// scrolled, and tmux drops that queue when the client leaves. The pause must
/// still end for the next client.
#[test]
fn the_wheel_works_after_a_client_left_in_the_middle_of_a_burst() {
    let (sandbox, mut client, contents) = wheel_session(true);
    let tick = wheel_tick(&sandbox, &client, WHEEL_DOWN);
    let mut bursts = 0;
    // Only a client that leaves during a pause proves something.
    while !sandbox
        .tmux(&["show-environment", "-h", "-t", "wheel"])
        .contains("RC_TROLL_WHEEL_DOWN=")
    {
        assert!(bursts < 20, "no client left during a wheel pause");
        bursts += 1;
        flick(&mut client, &tick, 30);
        drop(client);
        std::thread::sleep(Duration::from_millis(200));
        client = Client::attach(&sandbox, "wheel");
    }
    sandbox.tmux(&["select-window", "-t", &contents[0]]);
    let started = std::time::Instant::now();
    while sandbox.tmux(&["display-message", "-p", "-t", "wheel:", "#{pane_id}"]) == contents[0] {
        assert!(
            started.elapsed() < SETTLE,
            "the wheel stays dead\n{}",
            failure_state(&sandbox.socket)
        );
        client.send(&tick);
        client.drain(Duration::from_millis(150));
    }
    println!(
        "the wheel works again after {:?} (bursts: {bursts})",
        started.elapsed()
    );
}

/// tmux resizes the rail with the terminal and back between two renderer polls.
/// The renderer then sees no size change and kept a clipped or scrolled frame.
#[test]
fn shared_sidebar_repaints_after_a_resize_burst() {
    let (sandbox, mut client, _contents) = wheel_session(true);
    let sidebar = sandbox.tmux(&[
        "display-message",
        "-p",
        "-t",
        "wheel:",
        "#{@window_sidebar_pane}",
    ]);
    client.drain(Duration::from_millis(300));
    let settled = sandbox.tmux(&["capture-pane", "-p", "-t", &sidebar]);
    for (step, width) in [100, 150, 110, 130, 160, 120]
        .iter()
        .cycle()
        .take(40)
        .enumerate()
    {
        client.resize_now(*width, if step % 2 == 0 { 30 } else { 40 });
        assert_no_tmux_error(&client.drain(Duration::from_millis(25)));
        // A stale frame may be clipped. Every drawn row is blank or starts with
        // the padding, so a row that starts with text is the tail of a reflowed
        // row. A scroll moves the header off the top row.
        let capture = sandbox.tmux(&["capture-pane", "-p", "-t", &sidebar]);
        for row in capture.lines().filter(|row| !row.trim().is_empty()) {
            assert!(
                row.starts_with("  "),
                "step {step}: {row:?} is the tail of a reflowed row\n{capture}"
            );
        }
        assert!(
            capture
                .lines()
                .next()
                .unwrap_or_default()
                .starts_with("  +"),
            "step {step}: the header left the top row\n{capture}"
        );
    }
    client.resize(120);
    let resized = std::time::Instant::now();
    client.wait("the rail shows its settled frame again", || {
        sandbox.tmux(&["capture-pane", "-p", "-t", &sidebar]) == settled
    });
    assert!(
        resized.elapsed() < Duration::from_millis(1000),
        "the rail repainted after {:?}",
        resized.elapsed()
    );
    client.drain(Duration::from_millis(500));
    assert_eq!(
        sandbox.tmux(&["capture-pane", "-p", "-t", &sidebar]),
        settled
    );
    assert_eq!(
        sandbox.tmux(&["display-message", "-p", "-t", &sidebar, "#{pane_width}"]),
        "28"
    );
}

/// A resize drag fires the resize hook dozens of times per second. Each event
/// started a run that waited on the layout lock: about 240 queued in a 12 s
/// drag, and tmux ran out of descriptors ("failed to run command"). A run that
/// already waits reads tmux after every later event, so later runs must exit.
#[test]
fn queued_layout_runs_collapse_into_one_per_action() {
    let sandbox = Sandbox::new();
    sandbox.start("queue", "sleep 3600");
    sandbox.tmux(&["set-option", "-t", "queue", "@window_sidebar_enabled", "1"]);
    use std::os::fd::AsRawFd;
    fs::create_dir_all(sandbox.root.join("state")).unwrap();
    let lock = fs::File::create(sandbox.root.join("state/layout.lock")).unwrap();
    assert_eq!(unsafe { libc::flock(lock.as_raw_fd(), libc::LOCK_EX) }, 0);
    let mut started = Vec::new();
    for action in ["ensure", "resized"] {
        let mut runs = (0..20)
            .map(|_| {
                sandbox
                    .command("queue", action)
                    .stdout(std::process::Stdio::null())
                    .stderr(std::process::Stdio::null())
                    .spawn()
                    .unwrap()
            })
            .collect::<Vec<_>>();
        let end = std::time::Instant::now() + SETTLE;
        loop {
            let waiting = runs
                .iter_mut()
                .map(|run| run.try_wait().unwrap())
                .filter(Option::is_none)
                .count();
            if waiting <= 1 {
                break;
            }
            assert!(
                std::time::Instant::now() < end,
                "{waiting} {action} runs still wait for the layout lock"
            );
            std::thread::sleep(Duration::from_millis(20));
        }
        started.extend(runs);
    }
    // The slot belongs to one session. A run for another session still queues.
    sandbox.tmux(&["new-session", "-d", "-s", "other", "sleep 3600"]);
    sandbox.tmux(&["set-option", "-t", "other", "@window_sidebar_enabled", "1"]);
    let mut other = sandbox
        .command("other", "ensure")
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .spawn()
        .unwrap();
    std::thread::sleep(Duration::from_millis(500));
    assert!(
        other.try_wait().unwrap().is_none(),
        "a queued run for one session swallowed a run for another"
    );
    started.push(other);
    // The waiting runs still do their work once the lock is free.
    drop(lock);
    for mut run in started {
        assert!(run.wait().unwrap().success());
    }
}

/// Resize like a window drag. tmux shows a failed hook command in the status
/// line, so the client output must never carry an error.
fn resize_burst(client: &mut Client, widths: &[u16]) {
    let mut output = Vec::new();
    for (step, width) in widths.iter().cycle().take(40).enumerate() {
        client.resize_now(*width, if step % 2 == 0 { 30 } else { 40 });
        output.extend(client.drain(Duration::from_millis(25)));
    }
    assert_no_tmux_error(&output);
}

fn assert_no_tmux_error(output: &[u8]) {
    let text = String::from_utf8_lossy(output);
    for error in ["failed to run", "can't find", "unknown command", "no such"] {
        assert!(
            !text.contains(error),
            "tmux printed {error:?} during a resize"
        );
    }
}

fn rail(sandbox: &Sandbox) -> (String, String) {
    let sidebar = sandbox.tmux(&[
        "display-message",
        "-p",
        "-t",
        "wheel:",
        "#{@window_sidebar_pane}",
    ]);
    let width = sandbox.tmux(&["display-message", "-p", "-t", &sidebar, "#{pane_width}"]);
    (sidebar, width)
}

#[test]
fn shared_rail_follows_the_100_column_rule_through_resizes() {
    let (sandbox, mut client, _contents) = wheel_session(true);
    client.drain(Duration::from_millis(300));
    let (sidebar, _) = rail(&sandbox);
    let settled = sandbox.tmux(&["capture-pane", "-p", "-t", &sidebar]);
    resize_burst(&mut client, &[80, 130, 70, 160, 90, 110]);
    client.resize(80);
    client.wait("a narrow terminal narrows the rail", || {
        rail(&sandbox).1 == "3"
    });
    client.resize(120);
    client.wait("a wide terminal restores the rail and its frame", || {
        rail(&sandbox).1 == "28" && sandbox.tmux(&["capture-pane", "-p", "-t", &sidebar]) == settled
    });
}

#[test]
fn a_zoomed_window_stays_zoomed_through_resizes() {
    let (sandbox, mut client, contents) = wheel_session(true);
    client.drain(Duration::from_millis(300));
    let (sidebar, _) = rail(&sandbox);
    let settled = sandbox.tmux(&["capture-pane", "-p", "-t", &sidebar]);
    sandbox.tmux(&["resize-pane", "-Z", "-t", &contents[0]]);
    // Read the zoomed window itself. "wheel:" names whichever window is current.
    let window = sandbox.tmux(&["display-message", "-p", "-t", &contents[0], "#{window_id}"]);
    let zoomed = || {
        let state = sandbox.tmux(&[
            "display-message",
            "-p",
            "-t",
            &window,
            "#{window_zoomed_flag} current=#{window_active} active_pane=#{pane_id}",
        ]);
        eprintln!("zoom state of {window}: {state}");
        state.split(' ').next().unwrap_or_default().to_owned()
    };
    assert_eq!(zoomed(), "1");
    resize_burst(&mut client, &[100, 150, 110, 130, 160, 120]);
    client.resize(120);
    assert_no_tmux_error(&client.drain(Duration::from_millis(800)));
    assert_eq!(zoomed(), "1", "a resize unzoomed the window");
    sandbox.tmux(&["resize-pane", "-Z", "-t", &contents[0]]);
    client.wait("unzooming shows the settled rail", || {
        rail(&sandbox).1 == "28" && sandbox.tmux(&["capture-pane", "-p", "-t", &sidebar]) == settled
    });
}

/// Each client fires the resize hook, and the window follows the latest one.
#[test]
fn two_clients_of_different_sizes_keep_the_rail_rule() {
    let (sandbox, mut first, _contents) = wheel_session(true);
    let mut second = Client::attach(&sandbox, "wheel");
    second.drain(Duration::from_millis(300));
    for (width, expected) in [(90, "3"), (140, "28"), (80, "3"), (120, "28")] {
        resize_burst(&mut first, &[100, 150, 110]);
        first.resize(130);
        second.resize(width);
        assert_no_tmux_error(&first.drain(Duration::from_millis(100)));
        assert_no_tmux_error(&second.drain(Duration::from_millis(100)));
        second.wait("the rail follows the latest client", || {
            let window =
                sandbox.tmux(&["display-message", "-p", "-t", "wheel:", "#{window_width}"]);
            let rule = if window.parse::<u16>().unwrap() >= 100 {
                "28"
            } else {
                "3"
            };
            rule == expected && rail(&sandbox).1 == expected
        });
    }
}

#[test]
fn resizes_with_the_sidebar_off_create_no_rail() {
    let (sandbox, mut client, _contents) = wheel_session(true);
    success(sandbox.command("wheel", "toggle").output().unwrap());
    let rails = || {
        sandbox
            .tmux(&[
                "list-panes",
                "-s",
                "-t",
                "wheel",
                "-F",
                "#{@window_sidebar}",
            ])
            .lines()
            .filter(|role| *role == "1")
            .count()
    };
    client.wait("toggling off removes every rail", || rails() == 0);
    resize_burst(&mut client, &[100, 150, 80, 130, 160, 120]);
    client.resize(120);
    assert_no_tmux_error(&client.drain(Duration::from_millis(800)));
    assert_eq!(
        rails(),
        0,
        "a resize created a rail while the sidebar is off"
    );
}

#[test]
fn separate_rail_keeps_its_width_through_resizes() {
    let (sandbox, mut client, _contents) = wheel_session(false);
    client.drain(Duration::from_millis(300));
    resize_burst(&mut client, &[100, 150, 110, 130, 160, 120]);
    client.resize(120);
    client.wait("the separate rail returns to 28 columns", || {
        rail(&sandbox).1 == "28"
    });
}

const WHEEL_UP: u8 = 64;
const WHEEL_DOWN: u8 = 65;

/// One wheel tick over the current sidebar, as a terminal reports it.
fn wheel_tick(sandbox: &Sandbox, client: &Client, button: u8) -> Vec<u8> {
    let sidebar = sandbox.tmux(&[
        "display-message",
        "-p",
        "-t",
        "wheel:",
        "#{@window_sidebar_pane}",
    ]);
    let (left, top) = client.origin(sandbox, &sidebar);
    format!("\x1b[<{button};{};{}M", left + 6, top + 7).into_bytes()
}

/// Send ticks as fast as a trackpad flick does.
fn flick(client: &mut Client, tick: &[u8], ticks: usize) {
    for _ in 0..ticks {
        client.send(tick);
        std::thread::sleep(Duration::from_millis(4));
    }
}

/// Put a script in front of the helper of these bindings. The script writes the
/// arguments of each start as one line of the returned file.
fn log_helper_starts(sandbox: &Sandbox, keys: &[&str]) -> PathBuf {
    use std::os::unix::fs::PermissionsExt;
    let log = sandbox.root.join("helper-starts");
    fs::write(&log, "").unwrap();
    let script = sandbox.root.join("logged-helper");
    let body = format!(
        "#!/bin/sh\necho \"$*\" >> {}\nexec {} \"$@\"\n",
        quote(log.to_str().unwrap()),
        quote(binary())
    );
    fs::write(&script, body).unwrap();
    fs::set_permissions(&script, fs::Permissions::from_mode(0o700)).unwrap();
    // tmux 3.7c prints nothing when list-keys gets a key name.
    let bindings: String = sandbox
        .tmux(&["list-keys", "-T", "root"])
        .lines()
        .filter(|line| {
            let key = line.split_whitespace().nth(3);
            key.is_some_and(|key| keys.contains(&key))
        })
        .map(|line| format!("{line}\n"))
        .collect();
    assert_eq!(bindings.matches(binary()).count(), keys.len(), "{bindings}");
    let config = sandbox.root.join("logged-bindings.conf");
    fs::write(
        &config,
        bindings.replace(binary(), script.to_str().unwrap()),
    )
    .unwrap();
    sandbox.tmux(&["source-file", config.to_str().unwrap()]);
    log
}

fn wheel_session(shared: bool) -> (Sandbox, Client, Vec<String>) {
    let sandbox = Sandbox::new();
    let mut installer = Command::new(binary());
    installer.args([
        "install",
        "--home",
        sandbox.root.to_str().unwrap(),
        "--apply",
    ]);
    if shared {
        installer.arg("--shared");
    }
    success(installer.output().unwrap());
    sandbox.start("wheel", "sleep 3600");
    sandbox.tmux(&[
        "source-file",
        sandbox
            .root
            .join(".config/tmux/window-sidebar.conf")
            .to_str()
            .unwrap(),
    ]);
    let first = sandbox.tmux(&["display-message", "-p", "-t", "wheel:", "#{pane_id}"]);
    let mut contents = vec![first];
    for _ in 0..3 {
        contents.push(sandbox.tmux(&[
            "new-window",
            "-d",
            "-t",
            "wheel:",
            "-P",
            "-F",
            "#{pane_id}",
            "sleep 3600",
        ]));
    }
    success(sandbox.command("wheel", "enable").output().unwrap());
    sandbox.tmux(&[
        "bind-key",
        "-n",
        "F11",
        "set-option",
        "-t",
        "wheel",
        "@wheel_test_drained",
        "1",
    ]);
    let mut client = Client::attach(&sandbox, "wheel");
    client.wait("sidebar is ready for scrolling", || {
        let sidebar = sandbox.tmux(&[
            "display-message",
            "-p",
            "-t",
            "wheel:",
            "#{@window_sidebar_pane}",
        ]);
        !sidebar.is_empty()
            && sandbox
                .tmux(&["capture-pane", "-p", "-t", &sidebar])
                .contains("+ New")
    });
    (sandbox, client, contents)
}

fn check_wheel_selection(shared: bool) {
    let (sandbox, mut client, contents) = wheel_session(shared);
    for (button, expected) in [
        (65, 1),
        (65, 2),
        (65, 3),
        (65, 3),
        (64, 2),
        (64, 1),
        (64, 0),
        (64, 0),
    ] {
        let mut sidebar = String::new();
        client.wait("current sidebar is ready for the wheel", || {
            sidebar = sandbox.tmux(&[
                "display-message",
                "-p",
                "-t",
                "wheel:",
                "#{@window_sidebar_pane}",
            ]);
            !sidebar.is_empty()
                && sandbox
                    .tmux(&["capture-pane", "-p", "-t", &sidebar])
                    .contains("+ New")
        });
        client.drain(Duration::from_millis(180));
        let top: u16 = sandbox
            .tmux(&["display-message", "-p", "-t", &sidebar, "#{pane_top}"])
            .parse()
            .unwrap();
        let left: u16 = sandbox
            .tmux(&["display-message", "-p", "-t", &sidebar, "#{pane_left}"])
            .parse()
            .unwrap();
        client.send(&format!("\x1b[<{button};{};{}M", left + 6, top + 7).into_bytes());
        client.wait("one wheel event selects the adjacent content", || {
            sandbox.tmux(&["display-message", "-p", "-t", "wheel:", "#{pane_id}"])
                == contents[expected]
        });
        client.drain(Duration::from_millis(180));
        assert_eq!(
            sandbox.tmux(&["display-message", "-p", "-t", "wheel:", "#{pane_id}"]),
            contents[expected]
        );
    }
}

#[test]
fn shared_sidebars_keep_mouse_keyboard_new_windows_and_service_recovery() {
    let sandbox = Sandbox::new();
    success(
        Command::new(binary())
            .args([
                "install",
                "--shared",
                "--home",
                sandbox.root.to_str().unwrap(),
                "--apply",
            ])
            .output()
            .unwrap(),
    );
    sandbox.start("shared", "sleep 3600");
    sandbox.tmux(&[
        "source-file",
        sandbox
            .root
            .join(".config/tmux/window-sidebar.conf")
            .to_str()
            .unwrap(),
    ]);
    let first = sandbox.tmux(&["display-message", "-p", "-t", "shared:", "#{pane_id}"]);
    sandbox.tmux(&[
        "set-option",
        "-p",
        "-t",
        &first,
        "@window_sidebar_label",
        "First content",
    ]);
    success(sandbox.command("shared", "enable").output().unwrap());
    let second = sandbox.tmux(&[
        "new-window",
        "-d",
        "-t",
        "shared:",
        "-P",
        "-F",
        "#{pane_id}",
        "sleep 3600",
    ]);
    sandbox.tmux(&[
        "set-option",
        "-p",
        "-t",
        &second,
        "@window_sidebar_label",
        "Second content",
    ]);
    let mut client = Client::attach(&sandbox, "shared");
    client.drain(Duration::from_millis(200));
    let sidebar = sandbox.tmux(&[
        "display-message",
        "-p",
        "-t",
        &first,
        "#{@window_sidebar_pane}",
    ]);
    // The second window's sidebar shows as a content pane until it is registered,
    // so a first draw can list that window with two panes. Its rows then move,
    // and a click on the row read from that draw lands on another one.
    client.wait("shared renderer draws both windows", || {
        let capture = sandbox.tmux(&["capture-pane", "-p", "-t", &sidebar]);
        capture.contains("Second content") && !capture.contains("2 panes:")
    });
    let capture = sandbox.tmux(&["capture-pane", "-p", "-t", &sidebar]);
    let row = capture
        .lines()
        .position(|line| line.contains("Second content"))
        .unwrap() as u16;
    client.click(&sandbox, &sidebar, 5, row, false);
    client.wait("shared sidebar click selects another window", || {
        sandbox.tmux(&["display-message", "-p", "-t", "shared:", "#{pane_id}"]) == second
    });
    let mut next_sidebar = String::new();
    client.wait("new window receives a shared sidebar", || {
        next_sidebar = sandbox.tmux(&[
            "display-message",
            "-p",
            "-t",
            &second,
            "#{@window_sidebar_pane}",
        ]);
        !next_sidebar.is_empty()
            && sandbox.tmux(&[
                "display-message",
                "-p",
                "-t",
                &next_sidebar,
                "#{@shared_sidebar}",
            ]) == "1"
    });
    assert_eq!(
        sandbox.tmux(&[
            "display-message",
            "-p",
            "-t",
            &next_sidebar,
            "#{@shared_sidebar}"
        ]),
        "1"
    );
    assert!(matches!(
        sandbox
            .tmux(&["display-message", "-p", "-t", &next_sidebar, "#{pane_pid}"])
            .as_str(),
        "" | "0"
    ));
    // Up moves from the highlighted row. The new sidebar can first draw rows read
    // before the click, with the old window highlighted, and a later read moves
    // the highlight to the active window. Send keys only once it has.
    client.wait("new shared sidebar highlights the active window", || {
        sandbox
            .tmux(&["capture-pane", "-p", "-e", "-t", &next_sidebar])
            .lines()
            .any(|line| line.contains("Second content") && line.contains("\x1b[7m"))
    });
    sandbox.tmux(&["select-pane", "-t", &next_sidebar]);
    client.send(b"\x1b[A\r");
    client.wait("shared sidebar keyboard selects first content", || {
        sandbox.tmux(&["display-message", "-p", "-t", "shared:", "#{pane_id}"]) == first
    });
    sandbox.tmux(&["select-pane", "-t", &sidebar]);
    client.click(&sandbox, &first, 5, 10, false);
    client.wait("ordinary content clicks keep their binding", || {
        sandbox.tmux(&["display-message", "-p", "-t", "shared:", "#{pane_id}"]) == first
    });
    let pid = sandbox.tmux(&["show-option", "-sqv", "@window_sidebar_service_pid"]);
    assert!(!pid.is_empty());
    unsafe {
        libc::kill(pid.parse().unwrap(), libc::SIGTERM);
    }
    std::thread::sleep(Duration::from_millis(100));
    success(sandbox.command("shared", "ensure").output().unwrap());
    client.wait("shared service restarts", || {
        let current = sandbox.tmux(&["show-option", "-sqv", "@window_sidebar_service_pid"]);
        !current.is_empty() && current != pid
    });
    client.wait("shared sidebar redraws after service restart", || {
        sandbox
            .tmux(&["capture-pane", "-p", "-t", &sidebar])
            .contains("Second content")
    });
    let service = sandbox.tmux(&["show-option", "-sqv", "@window_sidebar_service_pid"]);
    sandbox.tmux(&["new-session", "-d", "-s", "other", "sleep 3600"]);
    success(sandbox.command("other", "enable").output().unwrap());
    let mut other = Client::attach(&sandbox, "other");
    let other_sidebar = sandbox.tmux(&[
        "display-message",
        "-p",
        "-t",
        "other:",
        "#{@window_sidebar_pane}",
    ]);
    other.wait("another session shares the service", || {
        sandbox
            .tmux(&["capture-pane", "-p", "-t", &other_sidebar])
            .contains("+ New")
    });
    assert_eq!(
        service,
        sandbox.tmux(&["show-option", "-sqv", "@window_sidebar_service_pid"])
    );
    assert!(
        !sandbox
            .tmux(&["capture-pane", "-p", "-t", &other_sidebar])
            .contains("First content")
    );
    for shared in [true, false] {
        let before = sandbox
            .tmux(&[
                "list-panes",
                "-a",
                "-F",
                "#{pane_id} #{pane_pid} #{@window_sidebar}",
            ])
            .lines()
            .filter(|line| line.ends_with(' '))
            .map(str::to_owned)
            .collect::<Vec<_>>();
        let mut installer = Command::new(binary());
        installer.args([
            "install",
            "--home",
            sandbox.root.to_str().unwrap(),
            "--apply",
            "--restart",
            "--socket",
            sandbox.socket.to_str().unwrap(),
        ]);
        installer
            .env("HOME", &sandbox.root)
            .env("RC_TROLL_TMUX_STATE_DIR", sandbox.root.join("state"))
            .env("RC_TROLL_DIR", sandbox.root.join("events"));
        if shared {
            installer.arg("--shared");
        }
        success(installer.output().unwrap());
        // A report read right after the install must see the new renderer.
        // Setup counted renderers at once and found none on a slow runner.
        assert_eq!(
            recorded_services(&sandbox).len(),
            usize::from(shared),
            "renderers right after install --restart"
        );
        let after = sandbox
            .tmux(&[
                "list-panes",
                "-a",
                "-F",
                "#{pane_id} #{pane_pid} #{@window_sidebar}",
            ])
            .lines()
            .filter(|line| line.ends_with(' '))
            .map(str::to_owned)
            .collect::<Vec<_>>();
        assert_eq!(before, after);
        assert_eq!(
            sandbox.tmux(&["show-option", "-gqv", "@window_sidebar_shared"]),
            if shared { "1" } else { "0" }
        );
    }
}
fn expect_overlay_text(sandbox: &Sandbox, client: &mut Client, window: &str) {
    let mut output = Vec::new();
    let deadline = SystemTime::now() + SETTLE;
    while SystemTime::now() < deadline {
        output.extend(client.drain(Duration::from_millis(50)));
        if output
            .windows(b"Esc: Close overlay".len())
            .any(|part| part == b"Esc: Close overlay")
        {
            return;
        }
    }
    for line in sandbox
        .tmux(&[
            "list-panes",
            "-t",
            window,
            "-F",
            "#{pane_id}:#{@window_sidebar}:#{pane_width}:#{pane_height}",
        ])
        .lines()
    {
        let pane = line.split(':').next().unwrap();
        eprintln!(
            "PANE {line} => {:?}",
            sandbox.tmux(&["capture-pane", "-p", "-t", pane])
        );
    }
    if let Ok(log) = fs::read_to_string(sandbox.root.join("state/sidebar.log")) {
        eprintln!("SIDEBAR LOG\n{log}");
    }
    eprintln!("MESSAGES\n{}", sandbox.tmux(&["show-messages"]));
    panic!("overlay text missing");
}

#[test]
fn shared_sidebar_drag_reorders_windows_and_keeps_native_drag() {
    let sandbox = Sandbox::new();
    success(
        Command::new(binary())
            .args([
                "install",
                "--shared",
                "--home",
                sandbox.root.to_str().unwrap(),
                "--apply",
            ])
            .output()
            .unwrap(),
    );
    sandbox.start("drag", "sleep 3600");
    sandbox.tmux(&[
        "source-file",
        sandbox
            .root
            .join(".config/tmux/window-sidebar.conf")
            .to_str()
            .unwrap(),
    ]);
    let first = sandbox.tmux(&["display-message", "-p", "-t", "drag:", "#{pane_id}"]);
    sandbox.tmux(&[
        "set-option",
        "-p",
        "-t",
        &first,
        "@window_sidebar_label",
        "First window",
    ]);
    success(sandbox.command("drag", "enable").output().unwrap());
    let first_window = sandbox.tmux(&["display-message", "-p", "-t", &first, "#{window_id}"]);
    let second = sandbox.tmux(&[
        "new-window",
        "-d",
        "-t",
        "drag:",
        "-P",
        "-F",
        "#{pane_id}",
        "sleep 3600",
    ]);
    let second_window = sandbox.tmux(&["display-message", "-p", "-t", &second, "#{window_id}"]);
    sandbox.tmux(&[
        "set-option",
        "-p",
        "-t",
        &second,
        "@window_sidebar_label",
        "Second window",
    ]);
    let third = sandbox.tmux(&[
        "new-window",
        "-d",
        "-t",
        "drag:",
        "-P",
        "-F",
        "#{pane_id}",
        "sleep 3600",
    ]);
    let third_window = sandbox.tmux(&["display-message", "-p", "-t", &third, "#{window_id}"]);
    sandbox.tmux(&[
        "set-option",
        "-p",
        "-t",
        &third,
        "@window_sidebar_label",
        "Third window",
    ]);
    let mut client = Client::attach(&sandbox, "drag");
    client.wait_for_rails(&sandbox, "drag", 3);
    let sidebar = sandbox.tmux(&[
        "display-message",
        "-p",
        "-t",
        &first,
        "#{@window_sidebar_pane}",
    ]);
    client.wait("shared sidebar lists every window", || {
        let capture = sandbox.tmux(&["capture-pane", "-p", "-t", &sidebar]);
        capture.contains("First window")
            && capture.contains("Second window")
            && capture.contains("Third window")
    });
    // A drag inside a content pane still reaches tmux's own copy mode. The
    // copy-mode table handles the release and leaves the mode.
    client.press_motion(&sandbox, &first, (10, 5), (12, 5));
    client.wait("content pane enters native copy mode", || {
        sandbox.tmux(&["display-message", "-p", "-t", &first, "#{pane_in_mode}"]) == "1"
    });
    client.release(&sandbox, &first, (12, 5));
    client.wait("content pane leaves copy mode on release", || {
        sandbox.tmux(&["display-message", "-p", "-t", &first, "#{pane_in_mode}"]) == "0"
    });
    // tmux tracks drag and multi-click state per client, even after the
    // pane exits copy mode. Measure the sidebar with a fresh mouse stream.
    drop(client);
    let mut client = Client::attach(&sandbox, "drag");
    client.expect("Third window");
    client.wait("sidebar stops listing the new rails", || {
        !lists_a_rail(&sandbox.tmux(&["capture-pane", "-p", "-t", &sidebar]))
    });
    let capture = sandbox.tmux(&["capture-pane", "-p", "-t", &sidebar]);
    let target = capture
        .lines()
        .position(|line| line.contains("Third window"))
        .unwrap() as u16;
    // The drop row for the binding assertion comes from the pre-drag layout.
    let original_order = format!("{first_window}:0\n{second_window}:1\n{third_window}:2");
    let moved_order = format!("{second_window}:0\n{third_window}:1\n{first_window}:2");
    let painted_order = || {
        let capture = sandbox.tmux(&["capture-pane", "-p", "-t", &sidebar]);
        capture
            .lines()
            .filter_map(|line| {
                ["First window", "Second window", "Third window"]
                    .into_iter()
                    .find(|label| line.contains(label))
            })
            .collect::<Vec<_>>()
    };
    let drag_first_to = |client: &mut Client, label: &str, expected: &str| {
        // Query the geometry before timing: the user-visible interval starts
        // when the mouse events reach the terminal.
        let capture = sandbox.tmux(&["capture-pane", "-p", "-t", &sidebar]);
        let from = capture
            .lines()
            .position(|line| line.contains("First window"))
            .unwrap() as u16;
        let to = capture
            .lines()
            .position(|line| line.contains(label))
            .unwrap() as u16;
        let bytes = client.drag_bytes(&sandbox, &sidebar, from, to, 30);
        let started = std::time::Instant::now();
        client.send(bytes.as_bytes());
        client.wait("window drag inserts the row and shifts the rest", || {
            sandbox.tmux(&[
                "list-windows",
                "-t",
                "drag",
                "-F",
                "#{window_id}:#{window_index}",
            ]) == expected
        });
        let latency = started.elapsed();
        // The next drag reads its rows from the screen, and tmux reports the
        // new order before the sidebar paints it.
        let labels = if expected == original_order {
            ["First window", "Second window", "Third window"]
        } else {
            ["Second window", "Third window", "First window"]
        };
        client.wait("sidebar paints the new window order", || {
            painted_order() == labels
        });
        latency
    };
    let mut drag_latency = drag_first_to(&mut client, "Third window", &moved_order);
    for _ in 0..2 {
        if drag_latency < Duration::from_millis(300) {
            break;
        }
        // Restore the original order, then measure the same drag again.
        drag_first_to(&mut client, "Second window", &original_order);
        drag_latency = drag_latency.min(drag_first_to(&mut client, "Third window", &moved_order));
    }
    assert_latency("Window drag", Duration::from_millis(300), drag_latency);
    assert_eq!(
        sandbox.tmux(&["show-option", "-pqv", "-t", &sidebar, "@sidebar_drag_row"]),
        target.to_string(),
        "the binding must cache the last drag row on the sidebar pane"
    );
}

#[test]
fn shared_sidebar_right_click_keeps_the_menu_after_the_release() {
    let sandbox = Sandbox::new();
    success(
        Command::new(binary())
            .args([
                "install",
                "--shared",
                "--home",
                sandbox.root.to_str().unwrap(),
                "--apply",
            ])
            .output()
            .unwrap(),
    );
    sandbox.start("right", "sleep 3600");
    sandbox.tmux(&[
        "source-file",
        sandbox
            .root
            .join(".config/tmux/window-sidebar.conf")
            .to_str()
            .unwrap(),
    ]);
    let first = sandbox.tmux(&["display-message", "-p", "-t", "right:", "#{pane_id}"]);
    sandbox.tmux(&[
        "set-option",
        "-p",
        "-t",
        &first,
        "@window_sidebar_label",
        "First window",
    ]);
    success(sandbox.command("right", "enable").output().unwrap());
    let mut client = Client::attach(&sandbox, "right");
    client.drain(Duration::from_millis(200));
    let sidebar = sandbox.tmux(&[
        "display-message",
        "-p",
        "-t",
        &first,
        "#{@window_sidebar_pane}",
    ]);
    client.wait("shared sidebar lists the window", || {
        sandbox
            .tmux(&["capture-pane", "-p", "-t", &sidebar])
            .contains("First window")
    });
    let capture = sandbox.tmux(&["capture-pane", "-p", "-t", &sidebar]);
    let row = capture
        .lines()
        .position(|line| line.contains("First window"))
        .unwrap() as u16;
    client.click(&sandbox, &sidebar, 1, row, true);
    client.expect("View full command");
    client.motion(&sandbox, &sidebar, (1, row + 1));
    client.send(b"c");
    client.wait("the menu survives the release and runs New window", || {
        sandbox
            .tmux(&["list-windows", "-t", "right", "-F", "#{window_id}"])
            .lines()
            .count()
            == 2
    });
}

#[test]
fn shared_sidebar_drag_reorders_panes_inside_a_window() {
    let sandbox = Sandbox::new();
    success(
        Command::new(binary())
            .args([
                "install",
                "--shared",
                "--home",
                sandbox.root.to_str().unwrap(),
                "--apply",
            ])
            .output()
            .unwrap(),
    );
    sandbox.start("panes", "sleep 3600");
    sandbox.tmux(&[
        "source-file",
        sandbox
            .root
            .join(".config/tmux/window-sidebar.conf")
            .to_str()
            .unwrap(),
    ]);
    let first = sandbox.tmux(&["display-message", "-p", "-t", "panes:", "#{pane_id}"]);
    sandbox.tmux(&[
        "set-option",
        "-p",
        "-t",
        &first,
        "@window_sidebar_label",
        "Pane A",
    ]);
    success(sandbox.command("panes", "enable").output().unwrap());
    let second = sandbox.tmux(&[
        "split-window",
        "-h",
        "-t",
        &first,
        "-P",
        "-F",
        "#{pane_id}",
        "sleep 3600",
    ]);
    sandbox.tmux(&[
        "set-option",
        "-p",
        "-t",
        &second,
        "@window_sidebar_label",
        "Pane B",
    ]);
    let mut client = Client::attach(&sandbox, "panes");
    client.drain(Duration::from_millis(200));
    let sidebar = sandbox.tmux(&[
        "display-message",
        "-p",
        "-t",
        &first,
        "#{@window_sidebar_pane}",
    ]);
    client.wait("shared sidebar lists both panes", || {
        let capture = sandbox.tmux(&["capture-pane", "-p", "-t", &sidebar]);
        capture.contains("Pane A") && capture.contains("Pane B")
    });
    let capture = sandbox.tmux(&["capture-pane", "-p", "-t", &sidebar]);
    let first_row = capture
        .lines()
        .position(|line| line.contains("Pane A"))
        .unwrap() as u16;
    let second_row = capture
        .lines()
        .position(|line| line.contains("Pane B"))
        .unwrap() as u16;
    let before = sandbox.tmux(&[
        "list-panes",
        "-t",
        "panes",
        "-F",
        "#{pane_id}:#{pane_index}",
    ]);
    let pane_index = |rows: &str, pane: &str| {
        rows.lines()
            .find_map(|line| {
                line.strip_prefix(pane)?
                    .strip_prefix(':')?
                    .parse::<u32>()
                    .ok()
            })
            .unwrap_or_else(|| panic!("missing pane {pane} in {rows}"))
    };
    let first_before = pane_index(&before, &first);
    let second_before = pane_index(&before, &second);
    assert_ne!(first_before, second_before);
    client.drag(&sandbox, &sidebar, (5, second_row), (5, first_row));
    client.wait("pane drag swaps the rows", || {
        let after = sandbox.tmux(&[
            "list-panes",
            "-t",
            "panes",
            "-F",
            "#{pane_id}:#{pane_index}",
        ]);
        pane_index(&after, &first) == second_before && pane_index(&after, &second) == first_before
    });
    client.wait("sidebar paints the swapped pane order", || {
        let capture = sandbox.tmux(&["capture-pane", "-p", "-t", &sidebar]);
        let first_row = capture.lines().position(|line| line.contains("Pane A"));
        let second_row = capture.lines().position(|line| line.contains("Pane B"));
        matches!(
            (first_row, second_row),
            (Some(first_row), Some(second_row)) if second_row < first_row
        )
    });
}

#[test]
fn shared_sidebar_folds_and_unfolds_a_window_group() {
    let sandbox = Sandbox::new();
    success(
        Command::new(binary())
            .args([
                "install",
                "--shared",
                "--home",
                sandbox.root.to_str().unwrap(),
                "--apply",
            ])
            .output()
            .unwrap(),
    );
    sandbox.start("fold", "sleep 3600");
    sandbox.tmux(&[
        "source-file",
        sandbox
            .root
            .join(".config/tmux/window-sidebar.conf")
            .to_str()
            .unwrap(),
    ]);
    let first = sandbox.tmux(&["display-message", "-p", "-t", "fold:", "#{pane_id}"]);
    sandbox.tmux(&[
        "set-option",
        "-p",
        "-t",
        &first,
        "@window_sidebar_label",
        "Pane A",
    ]);
    success(sandbox.command("fold", "enable").output().unwrap());
    let second = sandbox.tmux(&[
        "split-window",
        "-h",
        "-t",
        &first,
        "-P",
        "-F",
        "#{pane_id}",
        "sleep 3600",
    ]);
    sandbox.tmux(&[
        "set-option",
        "-p",
        "-t",
        &second,
        "@window_sidebar_label",
        "Pane B",
    ]);
    let mut client = Client::attach(&sandbox, "fold");
    client.drain(Duration::from_millis(200));
    let sidebar = sandbox.tmux(&[
        "display-message",
        "-p",
        "-t",
        &first,
        "#{@window_sidebar_pane}",
    ]);
    client.wait("shared sidebar lists both panes", || {
        let capture = sandbox.tmux(&["capture-pane", "-p", "-t", &sidebar]);
        capture.contains("Pane A") && capture.contains("Pane B") && capture.contains("2 panes")
    });
    let capture = sandbox.tmux(&["capture-pane", "-p", "-t", &sidebar]);
    let header = capture
        .lines()
        .position(|line| line.contains("2 panes"))
        .unwrap() as u16;
    assert!(capture.lines().nth(header as usize).unwrap().contains('▾'));
    client.click(&sandbox, &sidebar, 0, header, false);
    client.wait("fold hides the pane rows", || {
        let capture = sandbox.tmux(&["capture-pane", "-p", "-t", &sidebar]);
        capture.contains("2 panes")
            && capture.contains('▸')
            && !capture.contains("Pane A")
            && !capture.contains("Pane B")
    });
    // Two clicks in the same cell inside the double-click window send only one press.
    client.drain(Duration::from_millis(500));
    client.click(&sandbox, &sidebar, 0, header, false);
    client.wait("unfold restores the pane rows", || {
        let capture = sandbox.tmux(&["capture-pane", "-p", "-t", &sidebar]);
        capture.contains("Pane A") && capture.contains("Pane B") && capture.contains('▾')
    });
}

#[test]
fn shared_sidebar_dot_acknowledges_without_switching() {
    let sandbox = Sandbox::new();
    success(
        Command::new(binary())
            .args([
                "install",
                "--shared",
                "--home",
                sandbox.root.to_str().unwrap(),
                "--apply",
            ])
            .output()
            .unwrap(),
    );
    sandbox.start("ack", "sleep 3600");
    sandbox.tmux(&[
        "source-file",
        sandbox
            .root
            .join(".config/tmux/window-sidebar.conf")
            .to_str()
            .unwrap(),
    ]);
    let first = sandbox.tmux(&["display-message", "-p", "-t", "ack:", "#{pane_id}"]);
    let first_pid: u32 = sandbox
        .tmux(&["display-message", "-p", "-t", &first, "#{pane_pid}"])
        .parse()
        .unwrap();
    sandbox.tmux(&[
        "set-option",
        "-p",
        "-t",
        &first,
        "@window_sidebar_label",
        "A pane",
    ]);
    let path = event_file(&sandbox);
    append_event(
        &path,
        serde_json::json!({"event":"Stop","session":"first","agent":"claude","agent_pid":first_pid,"tmux":first,"ts":1}),
    );
    let second = sandbox.tmux(&[
        "new-window",
        "-t",
        "ack:",
        "-P",
        "-F",
        "#{pane_id}",
        "sleep 3600",
    ]);
    sandbox.tmux(&[
        "set-option",
        "-p",
        "-t",
        &second,
        "@window_sidebar_label",
        "B pane",
    ]);
    success(sandbox.command("ack", "enable").output().unwrap());
    let mut client = Client::attach(&sandbox, "ack");
    client.drain(Duration::from_millis(200));
    let sidebar = sandbox.tmux(&[
        "display-message",
        "-p",
        "-t",
        "ack:",
        "#{@window_sidebar_pane}",
    ]);
    client.wait("sidebar shows the unread marker", || {
        sandbox
            .tmux(&["capture-pane", "-p", "-t", &sidebar])
            .lines()
            .any(|line| line.contains("A pane") && line.contains('●') && line.contains('*'))
    });
    let attention = {
        let dump: serde_json::Value =
            serde_json::from_str(&success(sandbox.command("ack", "dump").output().unwrap()))
                .unwrap();
        dump.as_array()
            .unwrap()
            .iter()
            .find(|entry| entry["pane"].as_str() == Some(first.as_str()))
            .unwrap()["attention"]
            .as_str()
            .unwrap()
            .to_owned()
    };
    assert!(!attention.is_empty());
    let capture = sandbox.tmux(&["capture-pane", "-p", "-t", &sidebar]);
    let row = capture
        .lines()
        .position(|line| line.contains("A pane"))
        .unwrap() as u16;
    let dot = capture
        .lines()
        .nth(row as usize)
        .unwrap()
        .chars()
        .position(|letter| letter == '●')
        .unwrap() as u16;
    client.click(&sandbox, &sidebar, dot, row, false);
    client.wait("dot click marks the row seen", || {
        sandbox.tmux(&[
            "display-message",
            "-p",
            "-t",
            &first,
            "#{@window_sidebar_seen}",
        ]) == attention
    });
    let (file, offset) = attention.rsplit_once(':').unwrap();
    client.wait(
        "dot click shares the acknowledgement with the panel",
        || {
            fs::read_dir(sandbox.root.join("events/hosts"))
                .unwrap()
                .filter_map(|entry| fs::read_to_string(entry.unwrap().path()).ok())
                .flat_map(|text| {
                    text.lines()
                        .filter_map(|line| serde_json::from_str::<serde_json::Value>(line).ok())
                        .collect::<Vec<_>>()
                })
                .any(|record| {
                    record["event"] == "Acknowledged"
                        && record["session"] == "first"
                        && record["file"] == file
                        && record["offset"].as_u64() == offset.parse().ok()
                })
        },
    );
    assert_eq!(
        sandbox.tmux(&["display-message", "-p", "-t", "ack:", "#{pane_id}"]),
        second,
        "acknowledging must not switch panes"
    );
    client.wait("sidebar clears the unread marker", || {
        sandbox
            .tmux(&["capture-pane", "-p", "-t", &sidebar])
            .lines()
            .any(|line| line.contains("A pane") && !line.contains('*'))
    });
}

#[test]
fn shared_sidebar_drag_moves_a_pane_between_windows() {
    let sandbox = Sandbox::new();
    success(
        Command::new(binary())
            .args([
                "install",
                "--shared",
                "--home",
                sandbox.root.to_str().unwrap(),
                "--apply",
            ])
            .output()
            .unwrap(),
    );
    sandbox.start("move", "sleep 3600");
    sandbox.tmux(&[
        "source-file",
        sandbox
            .root
            .join(".config/tmux/window-sidebar.conf")
            .to_str()
            .unwrap(),
    ]);
    let first = sandbox.tmux(&["display-message", "-p", "-t", "move:", "#{pane_id}"]);
    let first_window = sandbox.tmux(&["display-message", "-p", "-t", &first, "#{window_id}"]);
    sandbox.tmux(&[
        "set-option",
        "-p",
        "-t",
        &first,
        "@window_sidebar_label",
        "A one",
    ]);
    success(sandbox.command("move", "enable").output().unwrap());
    let second = sandbox.tmux(&[
        "split-window",
        "-h",
        "-t",
        &first,
        "-P",
        "-F",
        "#{pane_id}",
        "sleep 3600",
    ]);
    sandbox.tmux(&[
        "set-option",
        "-p",
        "-t",
        &second,
        "@window_sidebar_label",
        "A two",
    ]);
    let other = sandbox.tmux(&[
        "new-window",
        "-d",
        "-t",
        "move:",
        "-P",
        "-F",
        "#{pane_id}",
        "sleep 3600",
    ]);
    let other_window = sandbox.tmux(&["display-message", "-p", "-t", &other, "#{window_id}"]);
    sandbox.tmux(&[
        "set-option",
        "-p",
        "-t",
        &other,
        "@window_sidebar_label",
        "B pane",
    ]);
    let mut client = Client::attach(&sandbox, "move");
    client.drain(Duration::from_millis(200));
    let sidebar = sandbox.tmux(&[
        "display-message",
        "-p",
        "-t",
        &first,
        "#{@window_sidebar_pane}",
    ]);
    client.wait("shared sidebar lists both windows", || {
        let capture = sandbox.tmux(&["capture-pane", "-p", "-t", &sidebar]);
        capture.contains("A one") && capture.contains("A two") && capture.contains("B pane")
    });
    let capture = sandbox.tmux(&["capture-pane", "-p", "-t", &sidebar]);
    let source_row = capture
        .lines()
        .position(|line| line.contains("A two"))
        .unwrap() as u16;
    let target_row = capture
        .lines()
        .position(|line| line.contains("B pane"))
        .unwrap() as u16;
    client.drag(&sandbox, &sidebar, (5, source_row), (5, target_row));
    client.wait("pane drag joins another window", || {
        let panes = sandbox.tmux(&[
            "list-panes",
            "-s",
            "-t",
            "move",
            "-F",
            "#{pane_id}:#{window_id}",
        ]);
        let window_of = |pane: &str| {
            panes.lines().find_map(|line| {
                line.strip_prefix(pane)?
                    .strip_prefix(':')
                    .map(str::to_owned)
            })
        };
        window_of(&second) == Some(other_window.clone())
            && window_of(&first) == Some(first_window.clone())
    });
    client.wait("sidebar paints the moved pane under its new window", || {
        let capture = sandbox.tmux(&["capture-pane", "-p", "-t", &sidebar]);
        let moved = capture.lines().position(|line| line.contains("A two"));
        let target = capture.lines().position(|line| line.contains("B pane"));
        matches!((moved, target), (Some(moved), Some(target)) if target < moved)
    });
    let capture = sandbox.tmux(&["capture-pane", "-p", "-t", &sidebar]);
    let moved_row = capture
        .lines()
        .position(|line| line.contains("A two"))
        .unwrap() as u16;
    // The previous release was in this cell. A quick second press is a double click.
    client.drain(Duration::from_millis(500));
    client.drag(&sandbox, &sidebar, (5, moved_row), (4, 0));
    client.wait("pane drop on + New gives it a window", || {
        sandbox
            .tmux(&["list-windows", "-t", "move", "-F", "#{window_id}"])
            .lines()
            .count()
            == 3
    });
    let panes = sandbox.tmux(&[
        "list-panes",
        "-s",
        "-t",
        "move",
        "-F",
        "#{pane_id}:#{window_id}",
    ]);
    let moved_window = panes
        .lines()
        .find_map(|line| {
            line.strip_prefix(&second)?
                .strip_prefix(':')
                .map(str::to_owned)
        })
        .unwrap();
    assert_ne!(moved_window, first_window);
    assert_ne!(moved_window, other_window);
    // A hook adds the sidebar to the new window in the background, so count the other panes.
    assert_eq!(
        sandbox
            .tmux(&[
                "list-panes",
                "-t",
                &moved_window,
                "-F",
                "#{pane_id}:#{@window_sidebar}"
            ])
            .lines()
            .filter(|pane| !pane.ends_with(":1"))
            .count(),
        1
    );
    client.wait("sidebar shows the broken out pane", || {
        sandbox
            .tmux(&["capture-pane", "-p", "-t", &sidebar])
            .contains("A two")
    });
}

/// The renderer can read a new rail before `ensure` marks it. For one poll the
/// rail is then a content pane with an empty command, and every row below it
/// moves. A test that measures rows must wait for that frame to pass.
fn lists_a_rail(capture: &str) -> bool {
    capture.lines().any(|line| line.trim() == "''")
}

struct MoveSetup {
    sandbox: Sandbox,
    client: Client,
    sidebar: String,
    first: String,
    second: String,
    other: String,
    other_window: String,
}

fn move_setup() -> MoveSetup {
    let sandbox = Sandbox::new();
    success(
        Command::new(binary())
            .args([
                "install",
                "--shared",
                "--home",
                sandbox.root.to_str().unwrap(),
                "--apply",
            ])
            .output()
            .unwrap(),
    );
    sandbox.start("move", "sleep 3600");
    sandbox.tmux(&[
        "source-file",
        sandbox
            .root
            .join(".config/tmux/window-sidebar.conf")
            .to_str()
            .unwrap(),
    ]);
    let first = sandbox.tmux(&["display-message", "-p", "-t", "move:", "#{pane_id}"]);
    sandbox.tmux(&[
        "set-option",
        "-p",
        "-t",
        &first,
        "@window_sidebar_label",
        "A one",
    ]);
    success(sandbox.command("move", "enable").output().unwrap());
    let second = sandbox.tmux(&[
        "split-window",
        "-h",
        "-t",
        &first,
        "-P",
        "-F",
        "#{pane_id}",
        "sleep 3600",
    ]);
    sandbox.tmux(&[
        "set-option",
        "-p",
        "-t",
        &second,
        "@window_sidebar_label",
        "A two",
    ]);
    let other = sandbox.tmux(&[
        "new-window",
        "-d",
        "-t",
        "move:",
        "-P",
        "-F",
        "#{pane_id}",
        "sleep 3600",
    ]);
    let other_window = sandbox.tmux(&["display-message", "-p", "-t", &other, "#{window_id}"]);
    sandbox.tmux(&[
        "set-option",
        "-p",
        "-t",
        &other,
        "@window_sidebar_label",
        "B pane",
    ]);
    let mut client = Client::attach(&sandbox, "move");
    client.wait_for_rails(&sandbox, "move", 2);
    let sidebar = sandbox.tmux(&[
        "display-message",
        "-p",
        "-t",
        &first,
        "#{@window_sidebar_pane}",
    ]);
    client.wait("lists the group and the other window", || {
        let capture = sandbox.tmux(&["capture-pane", "-p", "-t", &sidebar]);
        capture.contains("A one")
            && capture.contains("A two")
            && capture.contains("B pane")
            && capture.contains("2 panes")
            && !lists_a_rail(&capture)
    });
    MoveSetup {
        sandbox,
        client,
        sidebar,
        first,
        second,
        other,
        other_window,
    }
}

/// A click leaves tmux's double-click window open. The next press carries no
/// MouseDown1Pane, so only SecondClick1Pane can start the drag.
#[test]
fn shared_sidebar_join_after_a_click_keeps_every_pane() {
    let mut setup = move_setup();
    let sandbox = &setup.sandbox;
    let sidebar = setup.sidebar.clone();
    let first = setup.first.clone();
    let second = setup.second.clone();
    let other = setup.other.clone();
    let other_window = setup.other_window.clone();
    let capture = || sandbox.tmux(&["capture-pane", "-p", "-t", &sidebar]);
    let header = capture()
        .lines()
        .position(|line| line.contains("2 panes"))
        .unwrap() as u16;
    setup.client.click(sandbox, &sidebar, 0, header, false);
    setup.client.wait("fold hides the pane rows", || {
        let current = capture();
        current.contains('▸') && !current.contains("A two")
    });
    setup.client.drain(Duration::from_millis(500));
    setup.client.click(sandbox, &sidebar, 0, header, false);
    setup.client.wait("unfold restores the pane rows", || {
        let current = capture();
        current.contains('▾') && current.contains("A two")
    });
    let source_row = capture()
        .lines()
        .position(|line| line.contains("A two"))
        .unwrap() as u16;
    let target_row = capture()
        .lines()
        .position(|line| line.contains("B pane"))
        .unwrap() as u16;
    setup
        .client
        .drag(sandbox, &sidebar, (5, source_row), (5, target_row));
    setup.client.wait("join moves the pane after a click", || {
        sandbox
            .tmux(&[
                "list-panes",
                "-s",
                "-t",
                "move",
                "-F",
                "#{pane_id}:#{window_id}",
            ])
            .lines()
            .any(|line| line == format!("{second}:{other_window}"))
    });
    // A quick second press in the same cell is a double click.
    setup.client.drain(Duration::from_millis(500));
    let moved_row = capture()
        .lines()
        .position(|line| line.contains("A two"))
        .unwrap() as u16;
    setup.client.drag(sandbox, &sidebar, (5, moved_row), (4, 0));
    setup
        .client
        .wait("break gives the pane its own window", || {
            sandbox
                .tmux(&["list-windows", "-t", "move", "-F", "#{window_id}"])
                .lines()
                .count()
                == 3
        });
    setup.client.drain(Duration::from_millis(500));
    let broken_row = capture()
        .lines()
        .position(|line| line.contains("A two"))
        .unwrap() as u16;
    let other_row = capture()
        .lines()
        .position(|line| line.contains("B pane"))
        .unwrap() as u16;
    setup
        .client
        .drag(sandbox, &sidebar, (5, broken_row), (5, other_row));
    setup
        .client
        .wait("window drag keeps the sidebar and every row", || {
            let current = capture();
            current.contains("A one") && current.contains("A two") && current.contains("B pane")
        });
    let panes = sandbox.tmux(&["list-panes", "-s", "-t", "move", "-F", "#{pane_id}"]);
    for pane in [&first, &second, &other] {
        assert!(
            panes.lines().any(|line| line == pane),
            "pane {pane} exited: {panes}"
        );
    }
    let log = fs::read_to_string(sandbox.root.join("state/sidebar.log")).unwrap_or_default();
    assert!(!log.contains("panicked"), "sidebar panicked: {log}");
}

/// Escape must cancel a drag while the focused pane is the content pane.
#[test]
fn shared_sidebar_escape_cancels_a_drag() {
    let mut setup = move_setup();
    let sandbox = &setup.sandbox;
    let sidebar = setup.sidebar.clone();
    let first = setup.first.clone();
    let second = setup.second.clone();
    let capture = || sandbox.tmux(&["capture-pane", "-p", "-t", &sidebar]);
    let source_row = capture()
        .lines()
        .position(|line| line.contains("A two"))
        .unwrap() as u16;
    let target_row = capture()
        .lines()
        .position(|line| line.contains("B pane"))
        .unwrap() as u16;
    let (left, top) = setup.client.origin(sandbox, &sidebar);
    let x = left + 6;
    let source_y = top + source_row + 1;
    let target_y = top + target_row + 1;
    setup
        .client
        .send(format!("\x1b[<0;{x};{source_y}M").as_bytes());
    setup.client.drain(Duration::from_millis(200));
    setup
        .client
        .send(format!("\x1b[<32;{x};{target_y}M").as_bytes());
    let dragging = || sandbox.tmux(&["display-message", "-p", "#{@sidebar_dragging}"]);
    setup
        .client
        .wait("the drag sets the drag flag", || dragging() == "1");
    setup.client.send(b"\x1b");
    // The service clears the flag through a helper and a tmux call, after
    // escape-time, so a fixed delay is too short on a busy machine.
    setup
        .client
        .wait("escape clears the drag flag", || dragging() == "0");
    setup
        .client
        .send(format!("\x1b[<0;{x};{target_y}m").as_bytes());
    setup.client.drain(Duration::from_millis(500));
    let first_window = sandbox.tmux(&["display-message", "-p", "-t", &first, "#{window_id}"]);
    let panes = sandbox.tmux(&[
        "list-panes",
        "-s",
        "-t",
        "move",
        "-F",
        "#{pane_id}:#{window_id}",
    ]);
    assert!(
        panes
            .lines()
            .any(|line| line == format!("{second}:{first_window}")),
        "escape did not cancel the join: {panes}"
    );
}

fn shared_services(sandbox: &Sandbox) -> Vec<u32> {
    let socket = sandbox.socket.to_string_lossy();
    let output = Command::new("ps")
        .args(["-axo", "pid=,args="])
        .output()
        .unwrap();
    String::from_utf8_lossy(&output.stdout)
        .lines()
        .filter(|line| line.contains(&*socket) && line.trim_end().ends_with("shared-serve"))
        .filter_map(|line| line.split_whitespace().next()?.parse().ok())
        .collect()
}

/// Live renderers as `rc-troll setup` counts them: the pid in each shared pid
/// file, kept only when that process is a running renderer.
fn recorded_services(sandbox: &Sandbox) -> Vec<u32> {
    let running = shared_services(sandbox);
    fs::read_dir(sandbox.root.join("state"))
        .into_iter()
        .flatten()
        .flatten()
        .filter(|entry| {
            let name = entry.file_name().to_string_lossy().into_owned();
            name.starts_with("shared-") && name.ends_with(".pid")
        })
        .filter_map(|entry| fs::read_to_string(entry.path()).ok()?.trim().parse().ok())
        .filter(|pid| running.contains(pid))
        .collect()
}

fn wait_for_shared_services(sandbox: &Sandbox, count: usize) -> Vec<u32> {
    let deadline = SystemTime::now() + SETTLE;
    loop {
        let pids = shared_services(sandbox);
        if pids.len() == count {
            return pids;
        }
        if SystemTime::now() >= deadline {
            panic!("expected {count} shared services, found {pids:?}");
        }
        std::thread::sleep(Duration::from_millis(50));
    }
}

fn open_files(pid: u32) -> Vec<String> {
    let listing = Command::new("lsof")
        .args(["-p", &pid.to_string(), "-Fn"])
        .output()
        .unwrap();
    String::from_utf8_lossy(&listing.stdout)
        .lines()
        .filter_map(|line| line.strip_prefix('n'))
        .map(str::to_owned)
        .collect()
}

/// The service shows in ps before it records its pid and binds its socket. A test
/// that acts earlier sees no socket, and a second service sees no live owner.
fn wait_for_bound_service(sandbox: &Sandbox) -> (u32, Vec<String>) {
    let service = wait_for_shared_services(sandbox, 1)[0];
    let deadline = SystemTime::now() + SETTLE;
    loop {
        let files = open_files(service);
        if files.iter().any(|path| path.ends_with(".sock")) {
            return (service, files);
        }
        if SystemTime::now() >= deadline {
            panic!("service {service} bound no socket: {files:?}");
        }
        std::thread::sleep(Duration::from_millis(50));
    }
}

/// A tmux hook can run `ensure` while a restart stops the renderer. The new
/// renderer takes the lock the moment the old one exits, so a stop that waited
/// for a free lock timed out although the old renderer was gone.
#[test]
fn a_renderer_started_during_stop_does_not_fail_the_restart() {
    let sandbox = Sandbox::new();
    let install = |extra: &[&str]| {
        let mut installer = Command::new(binary());
        installer
            .args([
                "install",
                "--shared",
                "--home",
                sandbox.root.to_str().unwrap(),
                "--apply",
            ])
            .args(extra)
            .env("HOME", &sandbox.root)
            .env("RC_TROLL_TMUX_STATE_DIR", sandbox.root.join("state"))
            .env("RC_TROLL_DIR", sandbox.root.join("events"));
        installer.output().unwrap()
    };
    success(install(&[]));
    sandbox.start("successor", "sleep 3600");
    sandbox.tmux(&[
        "source-file",
        sandbox
            .root
            .join(".config/tmux/window-sidebar.conf")
            .to_str()
            .unwrap(),
    ]);
    success(sandbox.command("successor", "enable").output().unwrap());
    let (service, files) = wait_for_bound_service(&sandbox);
    let lock = files
        .iter()
        .find(|path| path.ends_with(".lock") && !path.ends_with(".bindings.lock"))
        .unwrap_or_else(|| panic!("no service lock for {service}: {files:?}"))
        .to_owned();
    let pid_file = format!("{}.pid", lock.trim_end_matches(".lock"));
    // Stands in for a hook-started renderer: it waits for the lock, records its
    // pid as a renderer does, and carries the arguments a renderer carries.
    let successor_code = "import fcntl, os, sys, time\n\
        lock = open(sys.argv[1], 'a')\n\
        fcntl.flock(lock, fcntl.LOCK_EX)\n\
        open(sys.argv[2], 'w').write(str(os.getpid()))\n\
        time.sleep(60)\n";
    let mut successor = Command::new("python3")
        .args(["-c", successor_code, &lock, &pid_file, "--socket"])
        .arg(&sandbox.socket)
        .arg("shared-serve")
        .spawn()
        .unwrap();
    let output = install(&["--restart", "--socket", sandbox.socket.to_str().unwrap()]);
    let _ = successor.kill();
    let _ = successor.wait();
    assert!(
        output.status.success(),
        "restart failed: {}",
        String::from_utf8_lossy(&output.stderr)
    );
}

/// The system deletes old regular files in /tmp at midnight. The service lock
/// used to live there, and flock on a replaced inode let a second renderer run.
#[test]
fn a_deleted_service_lock_does_not_start_a_second_renderer() {
    let sandbox = Sandbox::new();
    success(
        Command::new(binary())
            .args([
                "install",
                "--shared",
                "--home",
                sandbox.root.to_str().unwrap(),
                "--apply",
            ])
            .output()
            .unwrap(),
    );
    sandbox.start("lock", "sleep 3600");
    sandbox.tmux(&[
        "source-file",
        sandbox
            .root
            .join(".config/tmux/window-sidebar.conf")
            .to_str()
            .unwrap(),
    ]);
    success(sandbox.command("lock", "enable").output().unwrap());
    let (service, files) = wait_for_bound_service(&sandbox);
    let locks = files
        .into_iter()
        .filter(|path| path.ends_with(".lock"))
        .collect::<Vec<_>>();
    assert!(!locks.is_empty(), "no service lock listed for {service}");
    for lock in &locks {
        fs::remove_file(lock).unwrap();
    }
    let mut second = sandbox
        .command("lock", "shared-serve")
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::piped())
        .spawn()
        .unwrap();
    let deadline = SystemTime::now() + SETTLE;
    while SystemTime::now() < deadline && second.try_wait().unwrap().is_none() {
        std::thread::sleep(Duration::from_millis(50));
    }
    let status = second.try_wait().unwrap();
    if status.is_none() {
        let _ = second.kill();
        let _ = second.wait();
        panic!("a second renderer started after the lock was deleted");
    }
    let mut stderr = String::new();
    if let Some(mut pipe) = second.stderr.take() {
        std::io::Read::read_to_string(&mut pipe, &mut stderr).unwrap();
    }
    assert!(
        status.unwrap().success(),
        "second service failed: {stderr}\nstate: {:?}",
        fs::read_dir(sandbox.root.join("state"))
            .map(|entries| entries
                .flatten()
                .map(|entry| entry.file_name())
                .collect::<Vec<_>>())
            .unwrap_or_default()
    );
    settle_to_one_service(&sandbox, service);
}

/// A background starter that finds the live renderer and exits is correct, but
/// `ps` can list it for a moment. Wait for extras to exit; a renderer that stays
/// fails with its parent, age and arguments, so the log names who started it.
fn settle_to_one_service(sandbox: &Sandbox, service: u32) {
    let deadline = SystemTime::now() + SETTLE;
    let mut seen = Vec::new();
    loop {
        let services = shared_services(sandbox);
        if services == [service] {
            return;
        }
        for pid in services.iter().filter(|pid| **pid != service) {
            let detail = process_detail(*pid);
            match seen.iter_mut().find(|(known, _)| known == pid) {
                Some((_, latest)) => *latest = detail,
                None => seen.push((*pid, detail)),
            }
        }
        if SystemTime::now() >= deadline {
            let lines = seen
                .into_iter()
                .map(|(_, detail)| detail)
                .collect::<Vec<_>>();
            panic!(
                "expected only renderer {service}, found {services:?}\nextras seen:\n{}",
                lines.join("\n")
            );
        }
        std::thread::sleep(Duration::from_millis(100));
    }
}

fn process_detail(pid: u32) -> String {
    let output = Command::new("ps")
        .args(["-o", "pid=,ppid=,etime=,args=", "-p", &pid.to_string()])
        .output();
    match output {
        Ok(output) if output.status.success() => {
            String::from_utf8_lossy(&output.stdout).trim().to_owned()
        }
        _ => format!("{pid} exited"),
    }
}

/// Another state root once swept a live service's socket. The service kept its
/// orphaned descriptor and answered no client, so it must bind the path again.
#[test]
fn a_removed_service_socket_is_bound_again() {
    let sandbox = Sandbox::new();
    success(
        Command::new(binary())
            .args([
                "install",
                "--shared",
                "--home",
                sandbox.root.to_str().unwrap(),
                "--apply",
            ])
            .output()
            .unwrap(),
    );
    sandbox.start("socket", "sleep 3600");
    sandbox.tmux(&[
        "source-file",
        sandbox
            .root
            .join(".config/tmux/window-sidebar.conf")
            .to_str()
            .unwrap(),
    ]);
    success(sandbox.command("socket", "enable").output().unwrap());
    let (_, files) = wait_for_bound_service(&sandbox);
    let socket = files
        .into_iter()
        .find(|path| path.ends_with(".sock"))
        .expect("service socket");
    fs::remove_file(&socket).unwrap();
    let deadline = SystemTime::now() + SETTLE;
    while SystemTime::now() < deadline && !Path::new(&socket).exists() {
        std::thread::sleep(Duration::from_millis(100));
    }
    assert!(
        Path::new(&socket).exists(),
        "service did not bind {socket} again"
    );
}

impl Client {
    fn attach(sandbox: &Sandbox, session: &str) -> Self {
        Self::open(sandbox, &["attach-session", "-t", session])
    }
    fn open(sandbox: &Sandbox, arguments: &[&str]) -> Self {
        use std::os::{
            fd::{AsRawFd, FromRawFd},
            unix::process::CommandExt,
        };
        let mut master = -1;
        let mut slave = -1;
        let mut dimensions = libc::winsize {
            ws_row: 40,
            ws_col: 120,
            ws_xpixel: 0,
            ws_ypixel: 0,
        };
        assert_eq!(
            unsafe {
                libc::openpty(
                    &mut master,
                    &mut slave,
                    std::ptr::null_mut(),
                    std::ptr::null_mut(),
                    &mut dimensions,
                )
            },
            0
        );
        let master = unsafe { fs::File::from_raw_fd(master) };
        let slave = unsafe { fs::File::from_raw_fd(slave) };
        assert!(unsafe { libc::fcntl(master.as_raw_fd(), libc::F_SETFL, libc::O_NONBLOCK) } >= 0);
        let mut command = Command::new("tmux");
        command
            .arg("-S")
            .arg(&sandbox.socket)
            .args(arguments)
            .env("TERM", "xterm-256color")
            .env("HOME", &sandbox.root)
            .env("RC_TROLL_DIR", sandbox.root.join("events"))
            .env("RC_TROLL_TMUX_STATE_DIR", sandbox.root.join("state"))
            .current_dir(&sandbox.root)
            .env_remove("TMUX")
            .stdin(slave.try_clone().unwrap())
            .stdout(slave.try_clone().unwrap())
            .stderr(slave.try_clone().unwrap());
        unsafe {
            command.pre_exec(|| {
                if libc::setsid() < 0 {
                    Err(std::io::Error::last_os_error())
                } else {
                    Ok(())
                }
            });
        }
        let child = command.spawn().unwrap();
        Self {
            child,
            master,
            slave,
            socket: sandbox.socket.clone(),
            width: 120,
        }
    }
    fn send(&mut self, bytes: &[u8]) {
        use std::io::Write;
        let mut remaining = bytes;
        let started = std::time::Instant::now();
        while !remaining.is_empty() {
            match self.master.write(remaining) {
                Ok(0) => panic!("The terminal accepted no input"),
                Ok(count) => remaining = &remaining[count..],
                Err(error) if error.kind() == std::io::ErrorKind::WouldBlock => {
                    assert!(started.elapsed() < SETTLE, "Terminal input stayed blocked");
                    std::thread::sleep(Duration::from_millis(2));
                }
                Err(error) => panic!("Terminal input: {error}"),
            }
        }
    }
    fn drain(&mut self, duration: Duration) -> Vec<u8> {
        use std::io::Read;
        let mut output = Vec::new();
        let end = std::time::Instant::now() + duration;
        while std::time::Instant::now() < end {
            let mut buffer = [0u8; 65536];
            match self.master.read(&mut buffer) {
                Ok(0) => break,
                Ok(count) => output.extend_from_slice(&buffer[..count]),
                Err(error) if error.kind() == std::io::ErrorKind::WouldBlock => {
                    std::thread::sleep(Duration::from_millis(2))
                }
                Err(error) if error.raw_os_error() == Some(libc::EIO) => break,
                Err(error) => panic!("PTY read: {error}"),
            }
        }
        // Polling a terminal is part of the timing harness. Compile the
        // query matcher only once, outside repeated reads of the PTY.
        static QUERIES: std::sync::LazyLock<regex::Regex> = std::sync::LazyLock::new(|| {
            regex::Regex::new(
                r"\x1b(?:\][^\x1b\x07]*(?:\x1b\\|\x07)|P[^\x1b]*\x1b\\|\[[0-?]*[ -/]*[@-~])",
            )
            .unwrap()
        });
        // Answer terminal queries so tmux does not extend Escape while waiting for replies.
        for query in QUERIES.find_iter(std::str::from_utf8(&output).unwrap_or_default()) {
            if query.as_str() == "\x1b[18t" {
                self.send(format!("\x1b[8;40;{}t", self.width).as_bytes());
                continue;
            }
            if query.as_str() == "\x1b[14t" {
                self.send(format!("\x1b[4;640;{}t", self.width as u32 * 8).as_bytes());
                continue;
            }
            if let Some(capabilities) = query
                .as_str()
                .strip_prefix("\x1bP+q")
                .and_then(|text| text.strip_suffix("\x1b\\"))
            {
                for capability in capabilities.split(';') {
                    self.send(format!("\x1bP0+r{capability}\x1b\\").as_bytes());
                }
            }
            if let Some(mode) = query
                .as_str()
                .strip_prefix("\x1b[")
                .and_then(|text| text.strip_suffix("$p"))
            {
                self.send(format!("\x1b[{mode};0$y").as_bytes());
            }
            let response = match query.as_str() {
                "\x1b[?u" => "\x1b[?0u",
                "\x1b[c" => "\x1b[?1;2c",
                "\x1b[>c" => "\x1b[>0;10;1c",
                "\x1b[>q" => "\x1bP>|native-test(1)\x1b\\",
                "\x1b[?996n" => "\x1b[?997;1n",
                "\x1b]10;?\x1b\\" => "\x1b]10;rgb:cccc/cccc/cccc\x1b\\",
                "\x1b]11;?\x1b\\" => "\x1b]11;rgb:0000/0000/0000\x1b\\",
                "\x1b[18t" => "\x1b[8;40;120t",
                "\x1b[14t" => "\x1b[4;640;960t",
                _ => "",
            };
            if !response.is_empty() {
                self.send(response.as_bytes());
            }
        }
        output
    }
    // A visible row on the current sidebar can precede installation of the
    // rail in a background window. Join and reorder gestures need both.
    fn wait_for_rails(&mut self, sandbox: &Sandbox, session: &str, expected: usize) {
        self.wait("all shared rails are installed", || {
            sandbox
                .tmux(&[
                    "list-panes",
                    "-s",
                    "-t",
                    session,
                    "-F",
                    "#{pane_id}:#{@window_sidebar_pane}:#{@shared_sidebar}",
                ])
                .lines()
                .filter(|row| {
                    let mut fields = row.split(':');
                    fields.next() == fields.next() && fields.next() == Some("1")
                })
                .count()
                == expected
        });
    }
    fn wait(&mut self, description: &str, mut predicate: impl FnMut() -> bool) {
        let end = std::time::Instant::now() + SETTLE;
        while std::time::Instant::now() < end {
            if predicate() {
                return;
            }
            self.drain(Duration::from_millis(10));
        }
        panic!("Timed out: {description}\n{}", failure_state(&self.socket));
    }
    /// Read until the terminal goes quiet. A prompt redraws its own text on every
    /// key, so text from the last prompt can still be unread when the next one
    /// opens, and `expect` would match the old prompt.
    fn settle(&mut self) {
        while !self.drain(Duration::from_millis(150)).is_empty() {}
    }
    fn expect(&mut self, text: &str) -> Duration {
        self.expect_all(&[text])
    }
    fn expect_all(&mut self, texts: &[&str]) -> Duration {
        let started = std::time::Instant::now();
        let mut output = Vec::new();
        while started.elapsed() < SETTLE {
            output.extend(self.drain(Duration::from_millis(5)));
            if texts.iter().all(|text| {
                output
                    .windows(text.len())
                    .any(|part| part == text.as_bytes())
            }) {
                return started.elapsed();
            }
        }
        panic!("Missing terminal text: {texts:?}");
    }
    fn origin(&self, sandbox: &Sandbox, pane: &str) -> (u16, u16) {
        let top: u16 = sandbox
            .tmux(&["display-message", "-p", "-t", pane, "#{pane_top}"])
            .parse()
            .unwrap();
        let left: u16 = sandbox
            .tmux(&["display-message", "-p", "-t", pane, "#{pane_left}"])
            .parse()
            .unwrap();
        (left, top)
    }
    fn click(&mut self, sandbox: &Sandbox, pane: &str, column: u16, row: u16, right: bool) {
        let (left, top) = self.origin(sandbox, pane);
        let button = if right { 2 } else { 0 };
        self.send(
            format!(
                "\x1b[<{button};{};{}M\x1b[<{button};{};{}m",
                left + column + 1,
                top + row + 1,
                left + column + 1,
                top + row + 1
            )
            .as_bytes(),
        );
    }
    /// A pointer move with no button held. tmux reports motion with the
    /// release bit, and a menu must only highlight on it, never close.
    fn motion(&mut self, sandbox: &Sandbox, pane: &str, at: (u16, u16)) {
        let (left, top) = self.origin(sandbox, pane);
        self.send(format!("\x1b[<35;{};{}M", left + at.0 + 1, top + at.1 + 1).as_bytes());
    }
    fn press_motion(&mut self, sandbox: &Sandbox, pane: &str, from: (u16, u16), to: (u16, u16)) {
        let (left, top) = self.origin(sandbox, pane);
        self.send(
            format!(
                "\x1b[<0;{};{}M\x1b[<32;{};{}M",
                left + from.0 + 1,
                top + from.1 + 1,
                left + to.0 + 1,
                top + to.1 + 1
            )
            .as_bytes(),
        );
    }
    fn release(&mut self, sandbox: &Sandbox, pane: &str, at: (u16, u16)) {
        let (left, top) = self.origin(sandbox, pane);
        self.send(format!("\x1b[<0;{};{}m", left + at.0 + 1, top + at.1 + 1).as_bytes());
    }
    fn drag(&mut self, sandbox: &Sandbox, pane: &str, from: (u16, u16), to: (u16, u16)) {
        let (left, top) = self.origin(sandbox, pane);
        let x = |column: u16| left + column + 1;
        let y = |row: u16| top + row + 1;
        self.send(
            format!(
                "\x1b[<0;{};{}M\x1b[<32;{};{}M\x1b[<0;{};{}m",
                x(from.0),
                y(from.1),
                x(to.0),
                y(to.1),
                x(to.0),
                y(to.1)
            )
            .as_bytes(),
        );
    }
    /// Repeated motion inside one row must not run a helper per event.
    fn drag_bytes(
        &self,
        sandbox: &Sandbox,
        pane: &str,
        from_row: u16,
        to_row: u16,
        repetitions: usize,
    ) -> String {
        let (left, top) = self.origin(sandbox, pane);
        let column = 1;
        let x = left + column + 1;
        let mut bytes = format!("\x1b[<0;{};{}M", x, top + from_row + 1);
        for _ in 0..repetitions {
            bytes.push_str(&format!("\x1b[<32;{};{}M", x, top + from_row + 1));
        }
        bytes.push_str(&format!("\x1b[<32;{};{}M", x, top + to_row + 1));
        bytes.push_str(&format!("\x1b[<0;{};{}m", x, top + to_row + 1));
        bytes
    }
    /// Set the size without waiting for tmux, the way a window drag does.
    fn resize_now(&mut self, width: u16, height: u16) {
        use std::os::fd::AsRawFd;
        let size = libc::winsize {
            ws_row: height,
            ws_col: width,
            ws_xpixel: 0,
            ws_ypixel: 0,
        };
        assert_eq!(
            unsafe { libc::ioctl(self.slave.as_raw_fd(), libc::TIOCSWINSZ, &size) },
            0
        );
        unsafe { libc::kill(self.child.id() as i32, libc::SIGWINCH) };
    }
    fn resize(&mut self, width: u16) {
        self.width = width;
        use std::os::fd::AsRawFd;
        let size = libc::winsize {
            ws_row: 40,
            ws_col: width,
            ws_xpixel: 0,
            ws_ypixel: 0,
        };
        assert_eq!(
            unsafe { libc::ioctl(self.slave.as_raw_fd(), libc::TIOCSWINSZ, &size) },
            0
        );
        // A loaded client can miss SIGWINCH before it installs its handler, and it
        // keeps the old size forever. Repeat the signal until tmux reports the width.
        let tty = unsafe { std::ffi::CStr::from_ptr(libc::ttyname(self.slave.as_raw_fd())) }
            .to_string_lossy()
            .into_owned();
        let expected = format!("{tty} {width}");
        let end = std::time::Instant::now() + SETTLE;
        let mut signalled = std::time::Instant::now() - Duration::from_secs(1);
        loop {
            if signalled.elapsed() >= Duration::from_millis(500) {
                unsafe { libc::kill(self.child.id() as i32, libc::SIGWINCH) };
                signalled = std::time::Instant::now();
            }
            let clients = Command::new("tmux")
                .arg("-S")
                .arg(&self.socket)
                .args(["list-clients", "-F", "#{client_tty} #{client_width}"])
                .output()
                .unwrap();
            if String::from_utf8_lossy(&clients.stdout)
                .lines()
                .any(|line| line == expected)
            {
                return;
            }
            assert!(
                std::time::Instant::now() < end,
                "tmux never reported {expected}"
            );
            self.drain(Duration::from_millis(50));
        }
    }
}
impl Drop for Client {
    fn drop(&mut self) {
        if let Err(error) = self.child.kill()
            && error.kind() != std::io::ErrorKind::InvalidInput
        {
            eprintln!("Stop test client: {error}");
        }
        self.child.wait().expect("reap test client");
    }
}

#[test]
fn inactive_windows_resize_before_selection_with_fixed_sidebars() {
    let sandbox = Sandbox::new();
    success(
        Command::new(binary())
            .args([
                "install",
                "--home",
                sandbox.root.to_str().unwrap(),
                "--apply",
            ])
            .output()
            .unwrap(),
    );
    sandbox.start("static", "sleep 3600");
    sandbox.tmux(&[
        "source-file",
        sandbox
            .root
            .join(".config/tmux/window-sidebar.conf")
            .to_str()
            .unwrap(),
    ]);
    let second = sandbox.tmux(&[
        "new-window",
        "-d",
        "-t",
        "static:",
        "-P",
        "-F",
        "#{window_id}",
        "sleep 3600",
    ]);
    success(sandbox.command("static", "enable").output().unwrap());
    let original = sandbox.tmux(&[
        "list-panes",
        "-s",
        "-t",
        "static",
        "-F",
        "#{pane_id}:#{pane_pid}",
    ]);
    let mut client = Client::attach(&sandbox, "static");
    client.drain(Duration::from_millis(150));
    client.resize(160);
    client.wait("inactive windows already match the attached client", || {
        sandbox
            .tmux(&["list-windows", "-t", "static", "-F", "#{window_width}"])
            .lines()
            .all(|width| width == "160")
    });
    client.wait("all sidebar widths settle before selection", || {
        sandbox
            .tmux(&[
                "list-panes",
                "-s",
                "-t",
                "static",
                "-F",
                "#{@window_sidebar}:#{pane_width}",
            ])
            .lines()
            .filter(|line| line.starts_with("1:"))
            .all(|line| line == "1:28")
    });
    let before = sandbox.tmux(&[
        "list-panes",
        "-t",
        &second,
        "-F",
        "#{pane_id}:#{pane_width}:#{pane_height}",
    ]);
    sandbox.tmux(&["select-window", "-t", &second]);
    assert_eq!(
        sandbox.tmux(&[
            "list-panes",
            "-t",
            &second,
            "-F",
            "#{pane_id}:#{pane_width}:#{pane_height}"
        ]),
        before
    );
    assert_eq!(
        sandbox.tmux(&[
            "list-panes",
            "-s",
            "-t",
            "static",
            "-F",
            "#{pane_id}:#{pane_pid}"
        ]),
        original
    );
}

#[test]
fn default_shell_starts_after_the_sidebar_layout_is_ready() {
    use std::os::unix::fs::PermissionsExt;
    let sandbox = Sandbox::new();
    success(
        Command::new(binary())
            .args([
                "install",
                "--home",
                sandbox.root.to_str().unwrap(),
                "--apply",
            ])
            .output()
            .unwrap(),
    );
    let marker = sandbox.root.join("shell-size");
    let shell = sandbox.root.join("shell");
    fs::write(&shell, format!("#!/bin/sh\nif [ \"$1\" = -c ]; then exec /bin/sh \"$@\"; fi\nstty size > {}\nprintf 'ONE_PROMPT\\n'\nexec /bin/sh\n", quote(marker.to_str().unwrap()))).unwrap();
    fs::set_permissions(&shell, fs::Permissions::from_mode(0o700)).unwrap();
    let config = sandbox.root.join(".tmux.conf");
    let previous = fs::read_to_string(&config).unwrap();
    fs::write(
        &config,
        format!(
            "set-option -g default-shell {}\n{previous}",
            quote(shell.to_str().unwrap())
        ),
    )
    .unwrap();
    let mut client = Client::open(&sandbox, &["-f", config.to_str().unwrap()]);
    client.expect("ONE_PROMPT");
    wait_for_file(&marker);
    client.wait("sidebar startup layout", || {
        let output = Command::new("tmux")
            .arg("-S")
            .arg(&sandbox.socket)
            .args(["list-panes", "-t", "0:", "-F", "#{@window_sidebar}"])
            .output()
            .unwrap();
        String::from_utf8_lossy(&output.stdout)
            .lines()
            .any(|role| role == "1")
    });
    assert_eq!(
        fs::read_to_string(&marker).unwrap().trim(),
        sandbox.tmux(&[
            "display-message",
            "-p",
            "-t",
            "0:",
            "#{pane_height} #{pane_width}"
        ])
    );
    fs::remove_file(&marker).unwrap();
    sandbox.tmux(&["new-window", "-t", "0:"]);
    client.wait("new shell records its initial size", || {
        fs::metadata(&marker).is_ok_and(|file| file.len() > 0)
    });
    assert_eq!(
        fs::read_to_string(&marker).unwrap().trim(),
        sandbox.tmux(&[
            "display-message",
            "-p",
            "-t",
            "0:",
            "#{pane_height} #{pane_width}"
        ])
    );
    fs::remove_file(&marker).unwrap();
    let split = sandbox.tmux(&["split-window", "-h", "-t", "0:", "-P", "-F", "#{pane_id}"]);
    client.wait("split shell records its initial size", || {
        fs::metadata(&marker).is_ok_and(|file| file.len() > 0)
    });
    client.drain(Duration::from_millis(120));
    assert_eq!(
        fs::read_to_string(&marker).unwrap().trim(),
        sandbox.tmux(&[
            "display-message",
            "-p",
            "-t",
            &split,
            "#{pane_height} #{pane_width}"
        ])
    );
}

#[test]
fn reload_migrates_only_the_retired_default_shell_launcher() {
    let sandbox = Sandbox::new();
    sandbox.start("upgrade", "sleep 3600");
    let home = sandbox.root.to_str().unwrap();
    let install = || {
        success(
            Command::new(binary())
                .args([
                    "install",
                    "--home",
                    home,
                    "--socket",
                    sandbox.socket.to_str().unwrap(),
                    "--apply",
                    "--reload",
                ])
                .output()
                .unwrap(),
        );
    };
    let old = format!("'{home}/.agents/tmux/agent-stat-tmux' shell");
    sandbox.tmux(&["set-option", "-g", "default-command", &old]);
    install();
    let default_command = || sandbox.tmux(&["show-options", "-gqv", "default-command"]);
    assert_eq!(
        default_command(),
        format!("'{home}/.agents/tmux/rc-troll-tmux' shell")
    );
    sandbox.tmux(&["new-window", "-t", "upgrade:"]);
    sandbox.tmux(&["split-window", "-h", "-t", "upgrade:"]);
    sandbox.tmux(&["split-window", "-v", "-t", "upgrade:"]);
    std::thread::sleep(Duration::from_millis(250));
    assert_eq!(
        sandbox.tmux(&["list-panes", "-t", "upgrade:", "-F", "#{pane_dead}"]),
        "0\n0\n0"
    );
    let custom = "exec /bin/zsh -l";
    sandbox.tmux(&["set-option", "-g", "default-command", custom]);
    install();
    assert_eq!(default_command(), custom);
}

#[test]
fn custom_default_command_survives_sidebar_configuration() {
    let sandbox = Sandbox::new();
    success(
        Command::new(binary())
            .args([
                "install",
                "--home",
                sandbox.root.to_str().unwrap(),
                "--apply",
            ])
            .output()
            .unwrap(),
    );
    sandbox.start("custom", "sleep 3600");
    let command = "printf 'CUSTOM_COMMAND\\n'; sleep 3600";
    sandbox.tmux(&["set-option", "-g", "default-command", command]);
    sandbox.tmux(&[
        "source-file",
        sandbox
            .root
            .join(".config/tmux/window-sidebar.conf")
            .to_str()
            .unwrap(),
    ]);
    assert_eq!(
        sandbox.tmux(&["show-option", "-gqv", "default-command"]),
        command
    );
    let pane = sandbox.tmux(&["new-window", "-t", "custom:", "-P", "-F", "#{pane_id}"]);
    let mut client = Client::attach(&sandbox, "custom");
    client.wait("custom default command runs", || {
        sandbox
            .tmux(&["capture-pane", "-p", "-t", &pane])
            .contains("CUSTOM_COMMAND")
    });
}

#[test]
fn border_titles_hide_the_local_host_name() {
    let sandbox = Sandbox::new();
    success(
        Command::new(binary())
            .args([
                "install",
                "--home",
                sandbox.root.to_str().unwrap(),
                "--apply",
            ])
            .output()
            .unwrap(),
    );
    sandbox.start("titles", "sleep 3600");
    sandbox.tmux(&[
        "source-file",
        sandbox
            .root
            .join(".config/tmux/window-sidebar.conf")
            .to_str()
            .unwrap(),
    ]);
    let pane = sandbox.tmux(&["list-panes", "-t", "titles:", "-F", "#{pane_id}"]);
    let format = sandbox.tmux(&["show-option", "-gqv", "pane-border-format"]);
    let host = success(Command::new("uname").arg("-n").output().unwrap());
    for title in [host.as_str(), host.split('.').next().unwrap()] {
        sandbox.tmux(&["select-pane", "-t", &pane, "-T", title]);
        let label = sandbox.tmux(&["display-message", "-p", "-t", &pane, &format]);
        assert!(
            !label.contains(title),
            "the border shows the local host name: {label}"
        );
        assert!(
            label.contains("sleep"),
            "the border lost the running command: {label}"
        );
    }
    sandbox.tmux(&[
        "select-pane",
        "-t",
        &pane,
        "-T",
        "Switched conversation | image-gen",
    ]);
    let label = sandbox.tmux(&["display-message", "-p", "-t", &pane, &format]);
    assert!(
        label.contains("Switched conversation"),
        "the border lost a real pane title: {label}"
    );
}

#[test]
fn border_titles_render_in_the_sidebar_layout() {
    let sandbox = Sandbox::new();
    success(
        Command::new(binary())
            .args([
                "install",
                "--home",
                sandbox.root.to_str().unwrap(),
                "--apply",
            ])
            .output()
            .unwrap(),
    );
    sandbox.start("titles", "sleep 3600");
    sandbox.tmux(&[
        "source-file",
        sandbox
            .root
            .join(".config/tmux/window-sidebar.conf")
            .to_str()
            .unwrap(),
    ]);
    sandbox.tmux(&["set-option", "-g", "@window_sidebar_enabled", "1"]);
    let pane = sandbox.tmux(&["list-panes", "-t", "titles:", "-F", "#{pane_id}"]);
    let format = sandbox.tmux(&["show-option", "-gqv", "pane-border-format"]);
    sandbox.tmux(&[
        "select-pane",
        "-t",
        &pane,
        "-T",
        "Switched conversation | image-gen",
    ]);
    let label = sandbox.tmux(&["display-message", "-p", "-t", &pane, &format]);
    assert!(
        label.contains("Switched conversation"),
        "the sidebar layout lost a real pane title: {label}"
    );
    assert!(
        label.contains("[Auto zoom: on]"),
        "the sidebar layout lost the auto zoom label: {label}"
    );
    let host = success(Command::new("uname").arg("-n").output().unwrap());
    for title in [host.as_str(), host.split('.').next().unwrap(), ""] {
        sandbox.tmux(&["select-pane", "-t", &pane, "-T", title]);
        let label = sandbox.tmux(&["display-message", "-p", "-t", &pane, &format]);
        if !title.is_empty() {
            assert!(
                !label.contains(title),
                "the sidebar layout shows the local host name: {label}"
            );
        }
        assert!(
            label.contains("sleep"),
            "the sidebar layout lost the running command: {label}"
        );
    }
    let folder = sandbox.tmux(&[
        "display-message",
        "-p",
        "-t",
        &pane,
        "#{b:pane_current_path}",
    ]);
    sandbox.tmux(&["select-pane", "-t", &pane, "-T", &folder]);
    let label = sandbox.tmux(&["display-message", "-p", "-t", &pane, &format]);
    assert!(
        label.contains("sleep"),
        "the sidebar layout lost the running command for a folder title: {label}"
    );
}

#[test]
fn plain_tmux_and_new_attached_sessions_open_one_sidebar() {
    let sandbox = Sandbox::new();
    success(
        Command::new(binary())
            .args([
                "install",
                "--home",
                sandbox.root.to_str().unwrap(),
                "--apply",
            ])
            .output()
            .unwrap(),
    );
    let config = sandbox.root.join(".tmux.conf");
    let previous = fs::read_to_string(&config).unwrap();
    fs::write(
        &config,
        format!("set-option -g default-shell /bin/sh\n{previous}"),
    )
    .unwrap();
    let has_sidebar = |session: &str| {
        let output = Command::new("tmux")
            .arg("-S")
            .arg(&sandbox.socket)
            .args(["list-panes", "-t", session, "-F", "#{@window_sidebar}"])
            .output()
            .unwrap();
        output.status.success()
            && String::from_utf8_lossy(&output.stdout)
                .lines()
                .filter(|role| *role == "1")
                .count()
                == 1
    };
    let mut first = Client::open(&sandbox, &["-f", config.to_str().unwrap()]);
    first.wait("sidebar after plain tmux starts its first server", || {
        has_sidebar("0:")
    });
    assert_eq!(
        sandbox.tmux(&["display-message", "-p", "-t", "0:", "#{@window_sidebar}"]),
        ""
    );
    drop(first);
    let mut next = Client::open(&sandbox, &["new-session", "-s", "fresh", "sleep 3600"]);
    next.wait("sidebar after an attached new-session", || {
        has_sidebar("fresh:")
    });
    success(sandbox.command("fresh", "toggle").output().unwrap());
    drop(next);
    let mut reattached = Client::attach(&sandbox, "fresh");
    reattached.drain(Duration::from_millis(150));
    assert_eq!(
        sandbox.tmux(&["list-panes", "-t", "fresh:", "-F", "#{@window_sidebar}"]),
        ""
    );
    assert_eq!(
        sandbox.tmux(&[
            "show-option",
            "-v",
            "-t",
            "fresh",
            "@window_sidebar_enabled"
        ]),
        "0"
    );
}

#[test]
fn monitor_uses_requested_session_instead_of_inherited_pane() {
    let sandbox = Sandbox::new();
    sandbox.start("requested", "sleep 3600");
    let foreign = sandbox.tmux(&[
        "new-session",
        "-d",
        "-s",
        "foreign",
        "-P",
        "-F",
        "#{pane_id}",
        "sleep 3600",
    ]);
    success(
        sandbox
            .command("requested", "enable")
            .env("TMUX_PANE", foreign)
            .output()
            .unwrap(),
    );
    let end = std::time::Instant::now() + SETTLE;
    let mut monitors = Vec::new();
    while std::time::Instant::now() < end {
        monitors = fs::read_dir(sandbox.root.join("state"))
            .unwrap()
            .map(|entry| entry.unwrap().path())
            .filter(|path| path.to_string_lossy().ends_with(".monitor.pid"))
            .collect();
        if !monitors.is_empty() {
            break;
        }
        std::thread::sleep(Duration::from_millis(10));
    }
    assert_eq!(monitors.len(), 1);
    assert!(
        monitors[0]
            .to_string_lossy()
            .ends_with("-session0.monitor.pid")
    );
}

#[test]
fn rename_prompts_keep_names_literal() {
    let sandbox = Sandbox::new();
    sandbox.start("rename", "sleep 3600");
    sandbox.tmux(&["set-option", "-s", "escape-time", "20"]);
    sandbox.tmux(&["set-option", "-g", "status-keys", "emacs"]);
    let pane = sandbox.tmux(&["display-message", "-p", "-t", "rename:", "#{pane_id}"]);
    let window = sandbox.tmux(&["display-message", "-p", "-t", &pane, "#{window_id}"]);
    let mut client = Client::attach(&sandbox, "rename");
    client.drain(Duration::from_millis(150));
    for route in ["rename", "pane-menu", "window-menu"] {
        for name in [
            "Matt's api",
            "Matt's api'; set-option -g @rename_injected yes; #",
            "quotes \"double\" \\ slash $HOME #{session_name}",
        ] {
            // Keep tmux's own window-name normalization separate from prompt quoting.
            sandbox.tmux(&["rename-window", "-t", &window, name]);
            let expected_window =
                sandbox.tmux(&["display-message", "-p", "-t", &window, "#{window_name}"]);
            sandbox.tmux(&["rename-window", "-t", &window, "Before rename"]);
            client.settle();
            let action = if route == "rename" { "rename" } else { "menu" };
            let action = sandbox
                .command("rename", action)
                .arg("--pane")
                .arg(&pane)
                .spawn()
                .unwrap();
            if route != "rename" {
                client.expect("Rename window");
                client.send(if route == "pane-menu" { b"p" } else { b"w" });
            }
            client.expect(if route == "window-menu" {
                "Window name:"
            } else {
                "Pane name:"
            });
            client.send(b"\x15");
            client.send(name.as_bytes());
            client.send(b"\r");
            success(action.wait_with_output().unwrap());
            let format = if route == "window-menu" {
                "#{@window_sidebar_window_label}"
            } else {
                "#{@window_sidebar_label}"
            };
            client.wait(&format!("literal rename via {route}: {name:?}"), || {
                sandbox.tmux(&["display-message", "-p", "-t", &pane, format]) == name
            });
            if route == "window-menu" {
                assert_eq!(
                    sandbox.tmux(&["display-message", "-p", "-t", &window, "#{window_name}"]),
                    expected_window
                );
            }
            assert!(
                sandbox
                    .tmux(&["show-option", "-gqv", "@rename_injected"])
                    .is_empty()
            );
        }
    }
}

#[test]
fn native_terminal_checks_prefix_latency_new_windows_grouping_and_overlays() {
    terminal_controls(false);
}

#[test]
fn shared_terminal_keeps_menus_search_repeated_clicks_and_overlays() {
    terminal_controls(true);
}

fn terminal_controls(shared: bool) {
    let sandbox = Sandbox::new();
    let mut installer = Command::new(binary());
    installer.args([
        "install",
        "--home",
        sandbox.root.to_str().unwrap(),
        "--apply",
    ]);
    if shared {
        installer.arg("--shared");
    }
    success(installer.output().unwrap());
    sandbox.start("0", "sleep 3600");
    sandbox.tmux(&[
        "source-file",
        sandbox
            .root
            .join(".config/tmux/window-sidebar.conf")
            .to_str()
            .unwrap(),
    ]);
    let content = sandbox.tmux(&["display-message", "-p", "-t", "0", "#{pane_id}"]);
    let pid = sandbox.tmux(&["display-message", "-p", "-t", &content, "#{pane_pid}"]);
    let window = sandbox.tmux(&["display-message", "-p", "-t", "0", "#{window_id}"]);
    sandbox.tmux(&[
        "set-option",
        "-p",
        "-t",
        &content,
        "@window_sidebar_label",
        "Native controls",
    ]);
    let mut enable = sandbox.command("0", "enable");
    if shared {
        enable.env("TMUX", format!("{},1,0", sandbox.socket.display()));
        enable.env("TMUX_PANE", &content);
    }
    success(enable.output().unwrap());
    let sidebar = sandbox.tmux(&[
        "display-message",
        "-p",
        "-t",
        "0",
        "#{@window_sidebar_pane}",
    ]);
    let mut client = Client::attach(&sandbox, "0");
    client.wait("sidebar first frame", || {
        sandbox
            .tmux(&["capture-pane", "-p", "-t", &sidebar])
            .contains("Native controls")
    });
    client.drain(Duration::from_millis(50));
    let mut timings = Vec::new();
    // The first round warms the shortcut sheet and its process. Measure the
    // next three rounds from a fully closed sheet.
    for trial in 0..4 {
        client.send(b"\x02");
        let opened = client.expect("NEXT KEY");
        if trial > 0 {
            timings.push(opened);
        }
        if shared && trial == 2 {
            // A release and a new prefix can both happen between observer
            // polls. Reproduce the resulting state without racing the poll:
            // the client is still armed but its old sheet has gone away.
            let sheets = || {
                sandbox.tmux(&[
                    "list-panes",
                    "-t",
                    &window,
                    "-f",
                    "#{==:#{@window_sidebar},3}",
                    "-F",
                    "#{pane_id}",
                ])
            };
            let old = sheets();
            assert_eq!(old.lines().count(), 1);
            sandbox.tmux(&["kill-pane", "-t", &old]);
            client.wait("replace missing sheet for an armed prefix", || {
                let new = sheets();
                new.lines().count() == 1
                    && new != old
                    && sandbox
                        .tmux(&["capture-pane", "-p", "-t", &new])
                        .contains("NEXT KEY")
            });
        }
        client.send(b"\x02");
        client.wait("prefix release", || {
            sandbox
                .tmux(&["list-clients", "-t", "0", "-F", "#{client_prefix}"])
                .lines()
                .all(|line| line == "0")
        });
        // The prefix flag clears before the previous help pane exits.
        // Time each new sheet from a fully closed state.
        client.wait("shortcut sheet closes before the next prefix", || {
            !sandbox
                .tmux(&["list-panes", "-t", &window, "-F", "#{@window_sidebar}"])
                .lines()
                .any(|role| role == "3")
        });
        // Discard any last redraw queued by the sheet that just closed.
        client.drain(Duration::from_millis(15));
    }
    println!("Native prefix latency: {timings:?}");
    assert_latency(
        "Prefix latency",
        Duration::from_millis(300),
        timings.iter().min().copied().unwrap(),
    );
    for trigger in [b"/".as_slice(), b"\x02/".as_slice()] {
        sandbox.tmux(&["select-pane", "-t", &sidebar]);
        client.drain(Duration::from_millis(80));
        client.send(trigger);
        client.expect("Arrows: Select a pane");
        client.send(b"Native");
        client.expect("Native controls");
        client.send(b"\x1b");
        client.wait("search closes", || {
            let processes = success(
                Command::new("/bin/ps")
                    .args(["-axo", "command="])
                    .output()
                    .unwrap(),
            );
            !processes.lines().any(|line| {
                line.contains(sandbox.socket.to_str().unwrap()) && line.contains("search-ui")
            })
        });
        client.drain(Duration::from_millis(80));
    }
    for expected in [2, 3] {
        client.wait("new window sidebar", || {
            !sandbox
                .tmux(&[
                    "display-message",
                    "-p",
                    "-t",
                    "0",
                    "#{@window_sidebar_pane}",
                ])
                .is_empty()
        });
        let current = sandbox.tmux(&[
            "display-message",
            "-p",
            "-t",
            "0",
            "#{@window_sidebar_pane}",
        ]);
        client.wait("new window first frame", || {
            sandbox
                .tmux(&["capture-pane", "-p", "-t", &current])
                .contains("+ New")
        });
        client.click(&sandbox, &current, 4, 0, false);
        client.wait("New window", || {
            sandbox.tmux(&["list-windows", "-t", "0"]).lines().count() == expected
        });
        client.wait("prepared window is selected", || {
            sandbox.tmux(&["display-message", "-p", "-t", "0", "#{window_index}"])
                == (expected - 1).to_string()
        });
        // The window can be selected before its layout hook records the rail. An
        // empty target captures the content pane, which never shows the rail.
        let mut new_sidebar = String::new();
        client.wait("new window records its sidebar", || {
            new_sidebar = sandbox.tmux(&[
                "display-message",
                "-p",
                "-t",
                "0:",
                "#{@window_sidebar_pane}",
            ]);
            !new_sidebar.is_empty()
        });
        client.wait("new sidebar first frame", || {
            sandbox
                .tmux(&["capture-pane", "-p", "-t", &new_sidebar])
                .contains("+ New")
        });
        client.click(&sandbox, &new_sidebar, 9, 2, false);
        client.wait("new sidebar accepts its first row click", || {
            sandbox.tmux(&["display-message", "-p", "-t", "0:", "#{window_id}"]) == window
        });
    }
    sandbox.tmux(&["select-window", "-t", &window]);
    sandbox.tmux(&["select-pane", "-t", &sidebar]);
    for zoom in ["1", "0"] {
        client.send(b"\x02");
        client.drain(Duration::from_millis(80));
        client.send(b"z");
        client.wait("content zoom", || {
            sandbox.tmux(&[
                "display-message",
                "-p",
                "-t",
                &content,
                "#{window_zoomed_flag}",
            ]) == zoom
        });
        client.drain(Duration::from_millis(150));
        assert_eq!(
            sandbox.tmux(&[
                "display-message",
                "-p",
                "-t",
                &content,
                "#{window_zoomed_flag}"
            ]),
            zoom
        );
    }
    let keys_ui_running = || process_running(&sandbox, "keys-ui");
    let mut close_latency = Duration::MAX;
    for _ in 0..3 {
        client.send(b"\x02?");
        // The tmux border can show the title before the pager opens its
        // terminal. Wait for its footer before sending the wheel burst.
        client.expect_all(&["TMUX SHORTCUTS", "Arrows/wheel: Scroll"]);
        for _ in 0..100 {
            client.send(b"\x1b[<65;10;10M");
        }
        client.send(b"\x1b");
        let closing = std::time::Instant::now();
        client.wait("help closes after queued scrolling", || !keys_ui_running());
        close_latency = close_latency.min(closing.elapsed());
        client.drain(Duration::from_millis(80));
        if close_latency < Duration::from_millis(250) {
            break;
        }
    }
    assert_latency(
        "Queued help scroll delayed Escape",
        Duration::from_millis(250),
        close_latency,
    );
    client.drain(Duration::from_millis(80));
    client.click(&sandbox, &sidebar, 9, 3, true);
    client.expect("View full command");
    client.send(b"\x1b");
    client.drain(Duration::from_millis(80));
    client.resize(80);
    client.wait("rail", || {
        sandbox.tmux(&["display-message", "-p", "-t", &sidebar, "#{pane_width}"]) == "3"
    });
    client.wait("Unicode rail", || {
        sandbox
            .tmux(&["capture-pane", "-p", "-t", &sidebar])
            .contains('▶')
    });
    let rail = sandbox.tmux(&["capture-pane", "-p", "-t", &sidebar]);
    let height: usize = sandbox
        .tmux(&["display-message", "-p", "-t", &sidebar, "#{pane_height}"])
        .parse()
        .unwrap();
    let (row, arrow) = rail
        .lines()
        .enumerate()
        .find(|(_, line)| line.contains('▶'))
        .unwrap();
    assert_eq!(row, (height - 1) / 2);
    assert_eq!(arrow.chars().position(|letter| letter == '▶'), Some(1));
    let width = sandbox.tmux(&["display-message", "-p", "-t", &content, "#{pane_width}"]);
    client.click(&sandbox, &sidebar, 1, row as u16, false);
    client.wait("rail click opens an overlay pane", || {
        sandbox
            .tmux(&["list-panes", "-t", &window, "-F", "#{@window_sidebar}"])
            .lines()
            .any(|role| role == "2")
    });
    expect_overlay_text(&sandbox, &mut client, &window);
    assert_eq!(
        sandbox.tmux(&["display-message", "-p", "-t", &content, "#{pane_width}"]),
        width
    );
    client.send(b"\x1b");
    client.wait("overlay closes", || {
        !sandbox
            .tmux(&["list-panes", "-t", &window, "-F", "#{@window_sidebar}"])
            .lines()
            .any(|role| role == "2")
    });
    client.click(&sandbox, &sidebar, 1, row as u16, false);
    expect_overlay_text(&sandbox, &mut client, &window);
    client.resize(120);
    client.wait("overlay docks", || {
        !sandbox
            .tmux(&["list-panes", "-t", &window, "-F", "#{@window_sidebar}"])
            .lines()
            .any(|role| role == "2")
    });
    client.wait("fixed width", || {
        sandbox.tmux(&["display-message", "-p", "-t", &sidebar, "#{pane_width}"]) == "28"
    });
    sandbox.tmux(&["split-window", "-d", "-h", "-t", &content, "sleep 3600"]);
    client.wait("grouped panes", || {
        sandbox
            .tmux(&["capture-pane", "-p", "-t", &sidebar])
            .contains("2 panes")
    });
    sandbox.tmux(&["select-pane", "-t", &content]);
    client.drain(Duration::from_millis(80));
    client.send(b"\x1bOP");
    client.expect("Reset pane name");
    client.send(b"\x1b[H");
    for _ in 0..7 {
        client.send(b"\x1b[B");
    }
    client.send(b"\r");
    client.wait("manual pane label resets", || {
        sandbox
            .tmux(&[
                "display-message",
                "-p",
                "-t",
                &content,
                "#{@window_sidebar_label}",
            ])
            .is_empty()
    });
    assert_eq!(
        sandbox.tmux(&["display-message", "-p", "-t", &content, "#{pane_pid}"]),
        pid
    );
}

#[test]
fn recovery_preview_saves_and_refreshes_all_windows() {
    let sandbox = Sandbox::new();
    success(
        Command::new(binary())
            .args([
                "install",
                "--home",
                sandbox.root.to_str().unwrap(),
                "--apply",
            ])
            .output()
            .unwrap(),
    );
    sandbox.start("source", "/bin/sh");
    sandbox.tmux(&["rename-window", "-t", "source:0", "first-saved-window"]);
    sandbox.tmux(&["set-option", "-g", "allow-rename", "off"]);
    sandbox.tmux(&["set-option", "-g", "automatic-rename", "off"]);
    sandbox.tmux(&[
        "source-file",
        sandbox
            .root
            .join(".config/tmux/window-sidebar.conf")
            .to_str()
            .unwrap(),
    ]);
    success(sandbox.command("source", "enable").output().unwrap());
    let mut client = Client::attach(&sandbox, "source");
    client.drain(Duration::from_millis(800));
    client.send(b"\x02r");
    client.expect("No saved recovery snapshot");
    client.send(b"\0");
    client.expect("Five are kept.");
    client.send(b"s");
    client.expect("Snapshot saved.");
    client.send(b"\0");
    client.expect("Source session: source");
    client.send(b"\0");
    client.expect("Restore into: recovered-source");
    client.send(b"\0");
    client.expect("Window 0: first-saved-window");
    sandbox.tmux(&[
        "new-window",
        "-d",
        "-t",
        "source:1",
        "-n",
        "second-saved-window",
        "/bin/sh",
    ]);
    client.send(b"s");
    client.expect("Window 1: second-saved-window");
    let snapshot = fs::read_dir(sandbox.root.join("state/snapshots"))
        .unwrap()
        .next()
        .unwrap()
        .unwrap()
        .path();
    let saved: serde_json::Value = serde_json::from_slice(&fs::read(snapshot).unwrap()).unwrap();
    assert_eq!(saved["windows"].as_array().unwrap().len(), 2);
    assert_eq!(saved["windows"][1]["name"], "second-saved-window");
    client.send(b"\0");
    client.expect("Snapshot 1 of 2");
    client.send(b"2");
    client.expect("Snapshot 2 of 2");
    client.send(b"\0");
    client.expect("1 window to restore");
    let history = fs::read_dir(sandbox.root.join("state/snapshot-history"))
        .unwrap()
        .next()
        .unwrap()
        .unwrap()
        .path();
    let older: serde_json::Value =
        serde_json::from_slice(&fs::read(history.join("1.json")).unwrap()).unwrap();
    assert_eq!(older["windows"].as_array().unwrap().len(), 1);
    let plan = success(
        sandbox
            .command("source", "plan")
            .args(["--snapshot", "2"])
            .output()
            .unwrap(),
    );
    let plan: serde_json::Value = serde_json::from_str(&plan).unwrap();
    assert_eq!(plan["snapshot"]["windows"].as_array().unwrap().len(), 1);
    assert_eq!(plan["slot"], 1);
    assert_eq!(plan["slots"], 2);
    assert_eq!(
        sandbox.tmux(&["list-sessions", "-F", "#{session_name}"]),
        "source"
    );
    client.send(b"\x1b");
}

#[test]
fn recovery_preview_restores_an_older_snapshot() {
    let sandbox = Sandbox::new();
    let worker = worker(&sandbox.root);
    let marker = sandbox.root.join("replayed");
    success(
        Command::new(binary())
            .args([
                "install",
                "--home",
                sandbox.root.to_str().unwrap(),
                "--apply",
            ])
            .output()
            .unwrap(),
    );
    sandbox.start(
        "source",
        &format!(
            "{} {} 'older state'",
            quote(worker.to_str().unwrap()),
            quote(marker.to_str().unwrap())
        ),
    );
    wait_for_file(&marker);
    sandbox.tmux(&[
        "source-file",
        sandbox
            .root
            .join(".config/tmux/window-sidebar.conf")
            .to_str()
            .unwrap(),
    ]);
    let content = sandbox.tmux(&["display-message", "-p", "-t", "source", "#{pane_id}"]);
    success(sandbox.command("source", "enable").output().unwrap());
    success(sandbox.command("source", "snapshot").output().unwrap());
    sandbox.tmux(&["new-window", "-d", "-t", "source:1", "/bin/sh"]);
    success(sandbox.command("source", "snapshot").output().unwrap());
    sandbox.tmux(&["respawn-pane", "-k", "-t", &content, "sleep 3600"]);
    fs::remove_file(&marker).unwrap();
    let mut client = Client::attach(&sandbox, "source");
    client.drain(Duration::from_millis(800));
    client.send(b"\x02r");
    // The monitor saves on its own every 10 seconds, and the respawn above is a
    // change it records. A slow run can hold three snapshots, so take the oldest.
    let heading = regex::Regex::new(r"Snapshot 1 of (\d)").unwrap();
    let started = std::time::Instant::now();
    let mut output = Vec::new();
    let total = loop {
        assert!(
            started.elapsed() < SETTLE,
            "Missing terminal text: Snapshot 1 of"
        );
        output.extend(client.drain(Duration::from_millis(5)));
        if let Some(found) = heading.captures(&String::from_utf8_lossy(&output)) {
            break found[1].to_owned();
        }
    };
    client.send(total.as_bytes());
    client.expect(&format!("Snapshot {total} of {total}"));
    client.send(b"r");
    wait_for_file(&marker);
    client.wait("recovered session", || {
        sandbox
            .tmux(&["list-sessions", "-F", "#{session_name}"])
            .contains("recovered-source")
    });
    assert_eq!(
        sandbox
            .tmux(&[
                "list-windows",
                "-t",
                "recovered-source",
                "-F",
                "#{window_id}"
            ])
            .lines()
            .count(),
        1,
        "The older snapshot holds one window; the newest holds two"
    );
}

#[test]
fn native_recovery_preview_cancels_fast_and_restores_all_commands() {
    let sandbox = Sandbox::new();
    let worker = worker(&sandbox.root);
    let marker = sandbox.root.join("replayed");
    let second_marker = sandbox.root.join("replayed-second");
    success(
        Command::new(binary())
            .args([
                "install",
                "--home",
                sandbox.root.to_str().unwrap(),
                "--apply",
            ])
            .output()
            .unwrap(),
    );
    sandbox.start(
        "source",
        &format!(
            "{} {} 'two words'",
            quote(worker.to_str().unwrap()),
            quote(marker.to_str().unwrap())
        ),
    );
    wait_for_file(&marker);
    sandbox.tmux(&[
        "source-file",
        sandbox
            .root
            .join(".config/tmux/window-sidebar.conf")
            .to_str()
            .unwrap(),
    ]);
    let content = sandbox.tmux(&["display-message", "-p", "-t", "source", "#{pane_id}"]);
    success(sandbox.command("source", "enable").output().unwrap());
    let sidebar = sandbox.tmux(&[
        "display-message",
        "-p",
        "-t",
        "source",
        "#{@window_sidebar_pane}",
    ]);
    let second = sandbox.tmux(&[
        "split-window",
        "-d",
        "-h",
        "-t",
        &content,
        "-P",
        "-F",
        "#{pane_id}",
        &format!(
            "{} {} 'second command'",
            quote(worker.to_str().unwrap()),
            quote(second_marker.to_str().unwrap())
        ),
    ]);
    wait_for_file(&second_marker);
    success(sandbox.command("source", "snapshot").output().unwrap());
    sandbox.tmux(&["respawn-pane", "-k", "-t", &content, "sleep 3600"]);
    fs::remove_file(&marker).unwrap();
    sandbox.tmux(&["respawn-pane", "-k", "-t", &second, "sleep 3600"]);
    fs::remove_file(&second_marker).unwrap();
    let mut client = Client::attach(&sandbox, "source");
    client.wait("sidebar frame", || {
        sandbox
            .tmux(&["capture-pane", "-p", "-t", &sidebar])
            .contains("+ New")
    });
    // This PTY has no terminal emulator to answer tmux's startup capability queries.
    client.drain(Duration::from_millis(800));
    client.send(b"\x1bOP");
    client.expect("Recover saved work");
    client.send(b"r");
    client.expect("RECOVERY PREVIEW");
    assert!(!marker.exists());
    let recovery_running = || process_running(&sandbox, "recovery-ui");
    let close_preview = |client: &mut Client| {
        for _ in 0..100 {
            client.send(b"\x1b[<65;10;10M");
        }
        client.drain(Duration::from_millis(50));
        client.send(b"\x1b");
        let closing = std::time::Instant::now();
        client.wait("recovery closes", || !recovery_running());
        client.drain(Duration::from_millis(40));
        closing.elapsed()
    };
    let mut escaped = close_preview(&mut client);
    for _ in 0..2 {
        if escaped < Duration::from_millis(250) {
            break;
        }
        sandbox.tmux(&["select-pane", "-t", &sidebar]);
        client.drain(Duration::from_millis(80));
        client.send(b"\x02r");
        client.expect("RECOVERY PREVIEW");
        escaped = escaped.min(close_preview(&mut client));
    }
    assert_latency("Recovery Escape", Duration::from_millis(250), escaped);
    assert!(!marker.exists());
    client.send(b"r");
    client.drain(Duration::from_millis(80));
    assert!(!recovery_running());
    sandbox.tmux(&["select-pane", "-t", &sidebar]);
    client.drain(Duration::from_millis(80));
    client.send(b"\x02r");
    client.expect("RECOVERY PREVIEW");
    client.send(b"\x1b");
    client.wait("recovery shortcut closes", || !recovery_running());
    client.drain(Duration::from_millis(80));
    assert!(!marker.exists());
    client.send(b"\x02r");
    client.wait("recovery process starts", recovery_running);
    client.expect("[r] Restore all");
    assert!(!second_marker.exists());
    client.send(b"r");
    client.wait("all saved commands rerun", || {
        marker.exists() && second_marker.exists()
    });
    assert!(
        fs::read_to_string(&second_marker)
            .unwrap()
            .contains("second command\0")
    );
    let result = String::from_utf8(fs::read(&marker).unwrap()).unwrap();
    assert!(result.contains("two words\0"));
    assert_eq!(
        sandbox.tmux(&[
            "display-message",
            "-p",
            "-t",
            &content,
            "#{pane_current_command}"
        ]),
        "sleep"
    );
}

#[test]
fn installed_upgrade_removes_legacy_files_and_restarts_only_the_sidebar() {
    let sandbox = Sandbox::new();
    let install = || {
        let mut command = Command::new(binary());
        command.args([
            "install",
            "--home",
            sandbox.root.to_str().unwrap(),
            "--apply",
        ]);
        command
    };
    success(install().output().unwrap());
    sandbox.start("0", "sleep 3600");
    let installed = sandbox.root.join(".agents/tmux/rc-troll-tmux");
    let mut enable = Command::new(&installed);
    enable
        .args([
            "--socket",
            sandbox.socket.to_str().unwrap(),
            "--session",
            "0",
            "enable",
        ])
        .env("HOME", &sandbox.root)
        .env("RC_TROLL_DIR", sandbox.root.join("events"))
        .env("RC_TROLL_TMUX_STATE_DIR", sandbox.root.join("state"));
    success(enable.output().unwrap());
    let content = sandbox
        .tmux(&[
            "list-panes",
            "-t",
            "0",
            "-F",
            "#{pane_id}\t#{pane_pid}\t#{@window_sidebar}",
        ])
        .lines()
        .find(|line| line.ends_with('\t'))
        .unwrap()
        .to_owned();
    fs::write(
        sandbox.root.join(".agents/tmux/window-sidebar.py"),
        "# Retired runtime\n",
    )
    .unwrap();
    let mut upgrade = install();
    upgrade.args(["--socket", sandbox.socket.to_str().unwrap(), "--restart"]);
    let output = success(upgrade.output().unwrap());
    assert!(output.contains("Preserved 1 content processes"));
    assert!(!sandbox.root.join(".agents/tmux/window-sidebar.py").exists());
    assert!(
        sandbox
            .tmux(&[
                "list-panes",
                "-t",
                "0",
                "-F",
                "#{pane_id}\t#{pane_pid}\t#{@window_sidebar}"
            ])
            .lines()
            .any(|line| line == content)
    );
    let hooks = sandbox.tmux(&["show-hooks", "-g"]);
    assert!(!hooks.contains("python"));
    assert!(!hooks.contains("prototype"));
}

#[test]
fn cached_hook_guards_are_empty_and_disappear_after_the_old_caller_exits() {
    let sandbox = Sandbox::new();
    sandbox.start("source", "sleep 3600");
    let pane = sandbox.tmux(&["display-message", "-p", "-t", "source", "#{pane_id}"]);
    let pid: u32 = sandbox
        .tmux(&["display-message", "-p", "-t", &pane, "#{pane_pid}"])
        .parse()
        .unwrap();
    for directory in [".agents/tmux", ".config/tmux", ".claude/sessions"] {
        fs::create_dir_all(sandbox.root.join(directory)).unwrap();
    }
    for directory in [".agents/tmux", ".config/tmux"] {
        fs::write(
            sandbox.root.join(directory).join("sidebar_agents.py"),
            "# Retired cached hook\n",
        )
        .unwrap();
    }
    fs::write(
        sandbox.root.join(".claude/sessions/old.json"),
        serde_json::to_vec(&serde_json::json!({"pid":pid})).unwrap(),
    )
    .unwrap();
    success(
        Command::new(binary())
            .args([
                "install",
                "--home",
                sandbox.root.to_str().unwrap(),
                "--socket",
                sandbox.socket.to_str().unwrap(),
                "--apply",
                "--restart",
            ])
            .output()
            .unwrap(),
    );
    for directory in [".agents/tmux", ".config/tmux"] {
        assert_eq!(
            fs::metadata(sandbox.root.join(directory).join("sidebar_agents.py"))
                .unwrap()
                .len(),
            0
        );
    }
    sandbox.tmux(&["respawn-pane", "-k", "-t", &pane, "sleep 3600"]);
    success(sandbox.command("source", "snapshot").output().unwrap());
    for directory in [".agents/tmux", ".config/tmux"] {
        assert!(
            !sandbox
                .root
                .join(directory)
                .join("sidebar_agents.py")
                .exists()
        );
    }
}

/// A monitor this test stopped. A panic before it continues would leave it
/// stopped for good, and a stopped process ignores the SIGTERM a cleanup sends.
struct StoppedMonitor(std::process::Child);
impl Drop for StoppedMonitor {
    fn drop(&mut self) {
        if matches!(self.0.try_wait(), Ok(None)) {
            unsafe { libc::kill(self.0.id() as i32, libc::SIGCONT) };
            let _ = self.0.kill();
            let _ = self.0.wait();
        }
    }
}

#[test]
fn old_monitor_exits_when_the_socket_and_session_name_are_reused() {
    let sandbox = Sandbox::new();
    let worker = worker(&sandbox.root);
    let marker = sandbox.root.join("work-before-restart");
    sandbox.start(
        "source",
        &format!(
            "{} {}",
            quote(worker.to_str().unwrap()),
            quote(marker.to_str().unwrap())
        ),
    );
    wait_for_file(&marker);
    let mut monitor = StoppedMonitor(
        sandbox
            .command("source", "monitor")
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null())
            .spawn()
            .unwrap(),
    );
    use sha2::Digest;
    let hash = sha2::Sha256::digest(sandbox.socket.to_str().unwrap().as_bytes())
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect::<String>();
    let snapshot = sandbox
        .root
        .join("state/snapshots")
        .join(format!("{}-source.json", &hash[..12]));
    wait_for_file(&snapshot);
    let saved = fs::read(&snapshot).unwrap();
    std::thread::sleep(Duration::from_millis(150));
    assert_eq!(
        unsafe { libc::kill(monitor.0.id() as i32, libc::SIGSTOP) },
        0
    );
    sandbox.tmux(&["kill-server"]);
    sandbox.start("source", "/bin/sh");
    assert_eq!(
        unsafe { libc::kill(monitor.0.id() as i32, libc::SIGCONT) },
        0
    );
    let until = std::time::Instant::now() + SETTLE;
    while monitor.0.try_wait().unwrap().is_none() && std::time::Instant::now() < until {
        std::thread::sleep(Duration::from_millis(20));
    }
    let exited = monitor.0.try_wait().unwrap().is_some();
    if !exited {
        monitor.0.kill().unwrap();
        monitor.0.wait().unwrap();
    }
    assert!(exited, "The old monitor adopted the restarted server");
    assert!(
        fs::read(snapshot).unwrap() == saved,
        "The old monitor replaced the saved work"
    );
}

#[test]
fn server_restart_keeps_recovery_while_the_startup_helper_runs() {
    use std::os::fd::AsRawFd;
    let sandbox = Sandbox::new();
    let worker = worker(&sandbox.root);
    let marker = sandbox.root.join("worker-output");
    sandbox.start(
        "restart",
        &format!(
            "{} {}",
            quote(worker.to_str().unwrap()),
            quote(marker.to_str().unwrap())
        ),
    );
    wait_for_file(&marker);
    success(sandbox.command("restart", "snapshot").output().unwrap());
    let snapshot = fs::read_dir(sandbox.root.join("state/snapshots"))
        .unwrap()
        .next()
        .unwrap()
        .unwrap()
        .path();
    let saved = fs::read(&snapshot).unwrap();
    sandbox.tmux(&["kill-server"]);
    sandbox.start("restart", "/bin/sh");
    sandbox.tmux(&["set-option", "-g", "@window_sidebar_enabled", "1"]);
    let lock = fs::File::create(sandbox.root.join("state/layout.lock")).unwrap();
    assert_eq!(unsafe { libc::flock(lock.as_raw_fd(), libc::LOCK_EX) }, 0);
    let pane = sandbox.tmux(&["display-message", "-p", "-t", "restart:", "#{pane_id}"]);
    let helper = format!(
        "{} --socket {} --session restart --pane {} shell",
        quote(binary()),
        quote(sandbox.socket.to_str().unwrap()),
        pane
    );
    sandbox.tmux(&["respawn-pane", "-k", "-t", &pane, &helper]);
    let mut monitor = sandbox
        .command("restart", "monitor")
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .spawn()
        .unwrap();
    let deadline = std::time::Instant::now() + SETTLE;
    let mut available = String::new();
    while available.is_empty() && std::time::Instant::now() < deadline {
        available = sandbox.tmux(&[
            "display-message",
            "-p",
            "-t",
            "restart:",
            "#{@window_sidebar_recovery}",
        ]);
        std::thread::sleep(Duration::from_millis(20));
    }
    unsafe { libc::kill(monitor.id() as i32, libc::SIGTERM) };
    monitor.wait().unwrap();
    assert_eq!(
        fs::read(&snapshot).unwrap(),
        saved,
        "The startup helper must not replace saved work"
    );
    assert_eq!(available, "1");
    assert_eq!(unsafe { libc::flock(lock.as_raw_fd(), libc::LOCK_UN) }, 0);
}

#[test]
fn monitor_preserves_reboot_snapshots_and_records_deliberate_closures() {
    let sandbox = Sandbox::new();
    let worker = worker(&sandbox.root);
    let marker = sandbox.root.join("worker-output");
    sandbox.start(
        "source",
        &format!(
            "{} {}",
            quote(worker.to_str().unwrap()),
            quote(marker.to_str().unwrap())
        ),
    );
    wait_for_file(&marker);
    success(sandbox.command("source", "snapshot").output().unwrap());
    let path = fs::read_dir(sandbox.root.join("state/snapshots"))
        .unwrap()
        .next()
        .unwrap()
        .unwrap()
        .path();
    let saved = fs::read(&path).unwrap();
    let mut monitor = sandbox
        .command("source", "monitor")
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .spawn()
        .unwrap();
    let ready_deadline = std::time::Instant::now() + SETTLE;
    while fs::read(&path).unwrap() == saved && std::time::Instant::now() < ready_deadline {
        std::thread::sleep(Duration::from_millis(20));
    }
    assert_ne!(
        fs::read(&path).unwrap(),
        saved,
        "The monitor must capture the running pane before the test closes it"
    );
    sandbox.tmux(&["respawn-pane", "-k", "-t", "source", "/bin/sh"]);
    let deadline = std::time::Instant::now() + Duration::from_secs(15);
    let mut empty = false;
    while std::time::Instant::now() < deadline {
        let snapshot: serde_json::Value =
            serde_json::from_slice(&fs::read(&path).unwrap()).unwrap();
        if snapshot["windows"][0]["panes"][0]["command_argv"] == serde_json::json!([]) {
            empty = true;
            break;
        }
        std::thread::sleep(Duration::from_millis(50));
    }
    assert!(empty, "A running monitor records deliberate closures");
    unsafe { libc::kill(monitor.id() as i32, libc::SIGTERM) };
    monitor.wait().unwrap();
    fs::write(&path, &saved).unwrap();
    let mut fresh = sandbox
        .command("source", "monitor")
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .spawn()
        .unwrap();
    for _ in 0..100 {
        if sandbox.tmux(&[
            "display-message",
            "-p",
            "-t",
            "source",
            "#{@window_sidebar_recovery}",
        ]) == "1"
        {
            break;
        }
        std::thread::sleep(Duration::from_millis(20));
    }
    assert_eq!(
        sandbox.tmux(&[
            "display-message",
            "-p",
            "-t",
            "source",
            "#{@window_sidebar_recovery}"
        ]),
        "1"
    );
    assert_eq!(
        fs::read(&path).unwrap(),
        saved,
        "A fresh empty shell must not erase the prior recovery snapshot"
    );
    unsafe { libc::kill(fresh.id() as i32, libc::SIGTERM) };
    fresh.wait().unwrap();
}

#[test]
fn monitor_uses_control_connection_instead_of_idle_process_polls() {
    monitor_polling(true);
}

#[test]
fn monitor_retains_polling_if_the_control_observer_fails() {
    monitor_polling(false);
}

/// Nobody can press the prefix key in a session without a terminal, so the
/// shortcut observer must leave the tmux server alone there.
#[test]
fn shortcut_observer_rests_until_a_terminal_attaches() {
    use std::os::unix::fs::PermissionsExt;
    let sandbox = Sandbox::new();
    sandbox.start("quiet", "sleep 3600");
    let real_tmux = success(Command::new("which").arg("tmux").output().unwrap());
    let bin = sandbox.root.join("bin");
    fs::create_dir(&bin).unwrap();
    let log = sandbox.root.join("control-input");
    fs::write(&log, "").unwrap();
    let wrapper = bin.join("tmux");
    // Only tmux may hold the output. A shell that keeps it open while it waits
    // for tee hides the end of tmux, and the observer then waits forever.
    let (input, real) = (quote(log.to_str().unwrap()), quote(&real_tmux));
    fs::write(
        &wrapper,
        format!("#!/bin/sh\n[ \"$3\" = -C ] || exec {real} \"$@\"\nexec 3<&0\ntee -a {input} <&3 | {real} \"$@\" &\nexec >&-\nwait\n"),
    )
    .unwrap();
    fs::set_permissions(&wrapper, fs::Permissions::from_mode(0o700)).unwrap();
    let path = format!("{}:{}", bin.display(), std::env::var("PATH").unwrap());
    let mut monitor = sandbox
        .command("quiet", "monitor")
        .env("PATH", path)
        .spawn()
        .unwrap();
    let polls = || fs::read_to_string(&log).unwrap().lines().count();
    let deadline = std::time::Instant::now() + SETTLE;
    while polls() == 0 {
        assert!(std::time::Instant::now() < deadline, "No observer");
        std::thread::sleep(Duration::from_millis(20));
    }
    let in_one_second = || {
        let before = polls();
        std::thread::sleep(Duration::from_secs(1));
        polls() - before
    };
    let detached = in_one_second();
    assert!(detached <= 6, "Polls without a terminal: {detached}");
    let mut client = Client::attach(&sandbox, "quiet");
    client.drain(Duration::from_millis(500));
    // A busy machine slows the fast poll, so only its difference counts.
    let attached = in_one_second();
    assert!(attached > 12, "Polls with a terminal: {attached}");
    sandbox.tmux(&["detach-client", "-s", "quiet"]);
    drop(client);
    std::thread::sleep(Duration::from_millis(300));
    let detached = in_one_second();
    assert!(detached <= 6, "Polls after the detach: {detached}");
    sandbox.tmux(&["kill-session", "-t", "quiet"]);
    let deadline = std::time::Instant::now() + SETTLE;
    while monitor.try_wait().unwrap().is_none() {
        if std::time::Instant::now() >= deadline {
            monitor.kill().unwrap();
            monitor.wait().unwrap();
            panic!("The monitor outlived its session");
        }
        std::thread::sleep(Duration::from_millis(20));
    }
}

fn monitor_polling(control: bool) {
    use std::os::unix::fs::PermissionsExt;
    let sandbox = Sandbox::new();
    sandbox.start("monitor", "sleep 3600");
    let real_tmux = success(Command::new("which").arg("tmux").output().unwrap());
    let bin = sandbox.root.join("bin");
    fs::create_dir(&bin).unwrap();
    let log = sandbox.root.join("polls");
    fs::write(&log, "").unwrap();
    let wrapper = bin.join("tmux");
    let fail_control = if control {
        ""
    } else {
        "if [ \"$3\" = -C ]; then exit 1; fi\n"
    };
    fs::write(&wrapper, format!("#!/bin/sh\n{fail_control}if [ \"$3\" = has-session ] || [ \"${{7-}}\" = '#{{pid}}:#{{session_id}}:#{{session_created}}' ]; then printf 'poll\\n' >> {}; fi\nexec {} \"$@\"\n", quote(log.to_str().unwrap()), quote(&real_tmux))).unwrap();
    fs::set_permissions(&wrapper, fs::Permissions::from_mode(0o700)).unwrap();
    let mut monitor = sandbox
        .command("monitor", "monitor")
        .env(
            "PATH",
            format!("{}:{}", bin.display(), std::env::var("PATH").unwrap()),
        )
        .spawn()
        .unwrap();
    let polls = || fs::read_to_string(&log).unwrap().lines().count();
    if control {
        // The start makes a few polls of its own, and a slow one must not count as idle.
        let deadline = std::time::Instant::now() + SETTLE;
        let mut seen = 0;
        while seen == 0 || polls() != seen {
            assert!(
                std::time::Instant::now() < deadline,
                "Polling never rested: {}",
                polls()
            );
            seen = polls();
            std::thread::sleep(Duration::from_millis(500));
        }
        fs::write(&log, "").unwrap();
        // Load only slows polling, so a fixed window bounds the idle rate.
        std::thread::sleep(Duration::from_millis(1200));
        assert!(polls() <= 3, "Idle process polls: {}", polls());
    } else {
        // Each poll starts a shell and tmux. A busy machine fits fewer of
        // them in a fixed window, so wait for them instead.
        let deadline = std::time::Instant::now() + SETTLE;
        while polls() < 3 {
            assert!(
                std::time::Instant::now() < deadline,
                "Missing fallback polls: {}",
                polls()
            );
            std::thread::sleep(Duration::from_millis(50));
        }
    }
    sandbox.tmux(&["kill-session", "-t", "monitor"]);
    let deadline = std::time::Instant::now() + Duration::from_secs(1);
    while monitor.try_wait().unwrap().is_none() {
        assert!(
            std::time::Instant::now() < deadline,
            "Monitor did not exit after session closure"
        );
        std::thread::sleep(Duration::from_millis(20));
    }
}

#[test]
fn shared_dot_colors_follow_the_tmux_server_instead_of_the_launcher() {
    for monochrome in [false, true] {
        let sandbox = Sandbox::new();
        sandbox.start("colors", "sleep 3600");
        sandbox.tmux(&["set-option", "-g", "@window_sidebar_shared", "1"]);
        if monochrome {
            sandbox.tmux(&["set-environment", "-g", "NO_COLOR", "1"]);
        } else {
            sandbox.tmux(&["set-environment", "-gu", "NO_COLOR"]);
        }
        let pane = sandbox.tmux(&["display-message", "-p", "-t", "colors:", "#{pane_id}"]);
        let pid: u32 = sandbox
            .tmux(&["display-message", "-p", "-t", &pane, "#{pane_pid}"])
            .parse()
            .unwrap();
        let start = success(
            Command::new("/bin/ps")
                .args(["-p", &pid.to_string(), "-o", "lstart="])
                .output()
                .unwrap(),
        );
        append_event(
            &event_file(&sandbox),
            serde_json::json!({"event":"SessionStart","session":"colors","agent":"claude","agent_pid":pid,"agent_start":start,"tmux":pane,"ts":1}),
        );
        let mut enable = sandbox.command("colors", "enable");
        if monochrome {
            enable.env_remove("NO_COLOR");
        } else {
            enable.env("NO_COLOR", "1");
        }
        success(enable.output().unwrap());
        let sidebar = sandbox.tmux(&[
            "display-message",
            "-p",
            "-t",
            &pane,
            "#{@window_sidebar_pane}",
        ]);
        let mut client = Client::attach(&sandbox, "colors");
        let capture = || sandbox.tmux(&["capture-pane", "-e", "-p", "-t", &sidebar]);
        client.wait("status dot is visible", || capture().contains('●'));
        let output = capture();
        let row = output.lines().find(|l| l.contains('●')).unwrap();
        assert_eq!(
            row.contains("38;5;") || row.contains("48;5;"),
            !monochrome,
            "dot colors for server NO_COLOR={monochrome}: {row:?}"
        );
    }
}

#[test]
fn targeted_shared_scans_keep_status_identity_and_refresh_attention() {
    let sandbox = Sandbox::new();
    sandbox.start("status", "sleep 3600");
    sandbox.tmux(&["set-option", "-g", "@window_sidebar_shared", "1"]);
    let pane = sandbox.tmux(&["display-message", "-p", "-t", "status:", "#{pane_id}"]);
    let pid: u32 = sandbox
        .tmux(&["display-message", "-p", "-t", &pane, "#{pane_pid}"])
        .parse()
        .unwrap();
    let started = success(
        Command::new("/bin/ps")
            .args(["-p", &pid.to_string(), "-o", "lstart="])
            .output()
            .unwrap(),
    );
    let path = event_file(&sandbox);
    append_event(
        &path,
        serde_json::json!({"event":"SessionStart","session":"identity","agent":"claude","agent_pid":pid,"agent_start":started,"tmux":pane,"ts":1}),
    );
    success(sandbox.command("status", "enable").output().unwrap());
    let sidebar = sandbox.tmux(&[
        "display-message",
        "-p",
        "-t",
        &pane,
        "#{@window_sidebar_pane}",
    ]);
    let mut client = Client::attach(&sandbox, "status");
    client.wait("targeted scan decorates the real process", || {
        sandbox
            .tmux(&["capture-pane", "-p", "-t", &sidebar])
            .contains('●')
    });
    append_event(
        &path,
        serde_json::json!({"event":"SessionStart","session":"identity","agent_pid":pid,"agent_start":"wrong identity","tmux":pane,"ts":2}),
    );
    client.wait("a stale process identity loses its status", || {
        !sandbox
            .tmux(&["capture-pane", "-p", "-t", &sidebar])
            .contains('●')
    });
    sandbox.tmux(&["new-window", "-t", "status:", "sleep 3600"]);
    append_event(
        &path,
        serde_json::json!({"event":"PermissionRequest","session":"identity","agent_pid":pid,"agent_start":started,"tmux":pane,"ts":3}),
    );
    client.wait("changed attention redraws an existing shared frame", || {
        sandbox
            .tmux(&["capture-pane", "-p", "-t", &sidebar])
            .contains('*')
    });
    sandbox.tmux(&["respawn-pane", "-k", "-t", &pane, "sleep 3600"]);
    client.wait("an exited process loses its status", || {
        !sandbox
            .tmux(&["capture-pane", "-p", "-t", &sidebar])
            .contains('●')
    });
}

/// Two clicks select the row before the drag. The third press is a triple
/// click, which tmux also suppresses, so it must still start the drag.
#[test]
fn shared_sidebar_join_after_selecting_the_row_twice() {
    let mut setup = move_setup();
    let sandbox = &setup.sandbox;
    let sidebar = setup.sidebar.clone();
    let second = setup.second.clone();
    let other_window = setup.other_window.clone();
    let capture = || sandbox.tmux(&["capture-pane", "-p", "-t", &sidebar]);
    let source_row = capture()
        .lines()
        .position(|line| line.contains("A two"))
        .unwrap() as u16;
    let target_row = capture()
        .lines()
        .position(|line| line.contains("B pane"))
        .unwrap() as u16;
    setup.client.click(sandbox, &sidebar, 0, source_row, false);
    setup.client.click(sandbox, &sidebar, 0, source_row, false);
    setup
        .client
        .drag(sandbox, &sidebar, (5, source_row), (5, target_row));
    setup
        .client
        .wait("a triple click still starts the join drag", || {
            sandbox
                .tmux(&[
                    "list-panes",
                    "-s",
                    "-t",
                    "move",
                    "-F",
                    "#{pane_id}:#{window_id}",
                ])
                .lines()
                .any(|line| line == format!("{second}:{other_window}"))
        });
}

/// The click selects on release. By then the destination window is already on
/// screen, so the rail there must carry the coming selection before tmux
/// switches. The press is sent alone and the destination rail is checked while
/// the source window is still current.
#[test]
fn shared_sidebar_press_paints_the_target_rail_before_the_switch() {
    let mut setup = move_setup();
    let sandbox = &setup.sandbox;
    let first = setup.first.clone();
    let other = setup.other.clone();
    let other_window = setup.other_window.clone();
    let first_window = sandbox.tmux(&["display-message", "-p", "-t", &first, "#{window_id}"]);
    sandbox.tmux(&["select-window", "-t", &other_window]);
    setup.client.drain(Duration::from_millis(300));
    let client = sandbox.tmux(&["list-clients", "-t", "move", "-F", "#{client_name}"]);
    let source = sandbox.tmux(&[
        "display-message",
        "-p",
        "-t",
        &other,
        "#{@window_sidebar_pane}",
    ]);
    let destination = sandbox.tmux(&[
        "display-message",
        "-p",
        "-t",
        &first,
        "#{@window_sidebar_pane}",
    ]);
    let capture = sandbox.tmux(&["capture-pane", "-p", "-t", &source]);
    let row = capture
        .lines()
        .position(|line| line.contains("A one"))
        .unwrap() as u16;
    let (left, top) = setup.client.origin(sandbox, &source);
    let x = left + 5 + 1;
    let y = top + row + 1;
    setup.client.send(format!("\x1b[<0;{x};{y}M").as_bytes());
    setup.client.wait(
        "the target rail takes the coming selection on the press",
        || {
            sandbox
                .tmux(&["capture-pane", "-p", "-e", "-t", &destination])
                .lines()
                .any(|line| line.contains("\u{1b}[7m") && line.contains("A one"))
        },
    );
    setup.client.send(format!("\x1b[<0;{x};{y}m").as_bytes());
    setup
        .client
        .wait("the release selects the pressed pane", || {
            sandbox.tmux(&[
                "display-message",
                "-p",
                "-c",
                &client,
                "#{window_id}:#{pane_id}",
            ]) == format!("{first_window}:{first}")
        });
}

/// A pane dropped on + New gets its own window. The window needs its rail
/// before it becomes visible, and the dragged pane becomes the focus. A stale
/// break that leaves the window current without a rail has nowhere to draw.
#[test]
fn shared_sidebar_drop_on_new_focuses_the_broken_pane_with_a_rail() {
    let mut setup = move_setup();
    let sandbox = &setup.sandbox;
    let sidebar = setup.sidebar.clone();
    let second = setup.second.clone();
    let capture = || sandbox.tmux(&["capture-pane", "-p", "-t", &sidebar]);
    let source_row = capture()
        .lines()
        .position(|line| line.contains("A two"))
        .unwrap() as u16;
    let first_window = sandbox.tmux(&["display-message", "-p", "-t", &setup.first, "#{window_id}"]);
    setup
        .client
        .drag(sandbox, &sidebar, (5, source_row), (4, 0));
    let client = sandbox.tmux(&["list-clients", "-t", "move", "-F", "#{client_name}"]);
    setup.client.wait("focus follows the broken pane", || {
        let window = sandbox.tmux(&["display-message", "-p", "-t", &second, "#{window_id}"]);
        window != first_window
            && sandbox.tmux(&[
                "display-message",
                "-p",
                "-c",
                &client,
                "#{window_id}:#{pane_id}",
            ]) == format!("{window}:{second}")
    });
    let window = sandbox.tmux(&["display-message", "-p", "-t", &second, "#{window_id}"]);
    let panes = sandbox.tmux(&[
        "list-panes",
        "-t",
        &window,
        "-F",
        "#{pane_id}:#{@window_sidebar}:#{pane_active}",
    ]);
    assert!(
        panes.lines().any(|line| line == format!("{second}::1")),
        "{panes}"
    );
    let rail = sandbox.tmux(&[
        "display-message",
        "-p",
        "-t",
        &second,
        "#{@window_sidebar_pane}",
    ]);
    assert!(!rail.is_empty(), "the broken window has no sidebar");
    setup.client.wait("the new rail lists the broken pane", || {
        sandbox
            .tmux(&["capture-pane", "-p", "-t", &rail])
            .contains("A two")
    });
    let log = fs::read_to_string(sandbox.root.join("state/sidebar.log")).unwrap_or_default();
    assert!(!log.contains("Closing empty window"), "{log}");
}

/// A layout run that already waits makes a hook skip its own run. A drop on
/// + New must not skip: it shows the window next, and the window needs its rail.
#[test]
fn shared_sidebar_drop_on_new_waits_for_its_rail_while_a_layout_run_is_queued() {
    use std::os::fd::AsRawFd;
    let mut setup = move_setup();
    let sandbox = &setup.sandbox;
    let sidebar = setup.sidebar.clone();
    let second = setup.second.clone();
    let source_row = sandbox
        .tmux(&["capture-pane", "-p", "-t", &sidebar])
        .lines()
        .position(|line| line.contains("A two"))
        .unwrap() as u16;
    let first_window = sandbox.tmux(&["display-message", "-p", "-t", &setup.first, "#{window_id}"]);
    let slots = fs::read_dir(sandbox.root.join("state"))
        .unwrap()
        .map(|entry| entry.unwrap().path())
        .filter(|path| path.to_string_lossy().contains("layout-queue-"))
        .map(|path| fs::File::open(path).unwrap())
        .collect::<Vec<_>>();
    assert!(!slots.is_empty(), "no layout run used a queue slot");
    for slot in &slots {
        assert_eq!(unsafe { libc::flock(slot.as_raw_fd(), libc::LOCK_EX) }, 0);
    }
    setup
        .client
        .drag(sandbox, &sidebar, (5, source_row), (4, 0));
    let shown = [
        "display-message",
        "-p",
        "-t",
        "move:",
        "#{window_id}\t#{@window_sidebar_pane}",
    ];
    let mut state = String::new();
    setup.client.wait("the broken window is shown", || {
        state = sandbox.tmux(&shown);
        !state.starts_with(&format!("{first_window}\t"))
    });
    let (_, rail) = state.split_once('\t').unwrap_or((&state, ""));
    assert!(!rail.is_empty(), "{second} is shown without a sidebar");
}

/// Reordering after a break must not empty a window. The sidebar can act on a
/// row from an older frame, so the drop re-checks the live pane count before a
/// join removes the last content pane.
#[test]
fn shared_sidebar_reorder_after_a_break_keeps_every_window_populated() {
    let mut setup = move_setup();
    let sandbox = &setup.sandbox;
    let sidebar = setup.sidebar.clone();
    let second = setup.second.clone();
    let capture = || sandbox.tmux(&["capture-pane", "-p", "-t", &sidebar]);
    let source_row = capture()
        .lines()
        .position(|line| line.contains("A two"))
        .unwrap() as u16;
    let first_window = sandbox.tmux(&["display-message", "-p", "-t", &setup.first, "#{window_id}"]);
    setup
        .client
        .drag(sandbox, &sidebar, (5, source_row), (4, 0));
    let client = sandbox.tmux(&["list-clients", "-t", "move", "-F", "#{client_name}"]);
    setup.client.wait("focus follows the broken pane", || {
        let window = sandbox.tmux(&["display-message", "-p", "-t", &second, "#{window_id}"]);
        window != first_window
            && sandbox.tmux(&[
                "display-message",
                "-p",
                "-c",
                &client,
                "#{window_id}:#{pane_id}",
            ]) == format!("{window}:{second}")
    });
    let broken_window = sandbox.tmux(&["display-message", "-p", "-t", &second, "#{window_id}"]);
    let rail = sandbox.tmux(&[
        "display-message",
        "-p",
        "-t",
        &second,
        "#{@window_sidebar_pane}",
    ]);
    setup.client.wait("the broken rail lists every row", || {
        let capture = sandbox.tmux(&["capture-pane", "-p", "-t", &rail]);
        capture.contains("A two") && capture.contains("B pane")
    });
    let capture = sandbox.tmux(&["capture-pane", "-p", "-t", &rail]);
    let source_row = capture
        .lines()
        .position(|line| line.contains("A two"))
        .unwrap() as u16;
    let target_row = capture
        .lines()
        .position(|line| line.contains("B pane"))
        .unwrap() as u16;
    let target_index = sandbox.tmux(&[
        "display-message",
        "-p",
        "-t",
        &setup.other,
        "#{window_index}",
    ]);
    setup
        .client
        .drag(sandbox, &rail, (1, source_row), (1, target_row));
    setup.client.wait("the reorder swaps the window order", || {
        sandbox.tmux(&[
            "display-message",
            "-p",
            "-t",
            &broken_window,
            "#{window_index}",
        ]) == target_index
    });
    let panes = sandbox.tmux(&[
        "list-panes",
        "-s",
        "-t",
        "move",
        "-F",
        "#{window_id}:#{@window_sidebar}",
    ]);
    let mut windows = std::collections::HashMap::<String, bool>::new();
    for line in panes.lines() {
        let (window, role) = line.split_once(':').unwrap();
        let content = windows.entry(window.to_owned()).or_insert(false);
        *content |= role.is_empty();
    }
    assert!(windows.values().all(|content| *content), "{panes}");
    let log = fs::read_to_string(sandbox.root.join("state/sidebar.log")).unwrap_or_default();
    assert!(!log.contains("Closing empty window"), "{log}");
}

/// A window with one content pane has no child row. Its body must still move
/// that pane into another window, not swap the windows. The source window has
/// no content left afterwards, so the normal ensure pass closes it.
#[test]
fn shared_sidebar_single_pane_row_joins_another_window() {
    let mut setup = move_setup();
    let sandbox = &setup.sandbox;
    let sidebar = setup.sidebar.clone();
    let second = setup.second.clone();
    let other_window = setup.other_window.clone();
    let capture = || sandbox.tmux(&["capture-pane", "-p", "-t", &sidebar]);
    let source_row = capture()
        .lines()
        .position(|line| line.contains("A two"))
        .unwrap() as u16;
    let first_window = sandbox.tmux(&["display-message", "-p", "-t", &setup.first, "#{window_id}"]);
    setup
        .client
        .drag(sandbox, &sidebar, (5, source_row), (4, 0));
    let client = sandbox.tmux(&["list-clients", "-t", "move", "-F", "#{client_name}"]);
    setup.client.wait("focus follows the broken pane", || {
        let window = sandbox.tmux(&["display-message", "-p", "-t", &second, "#{window_id}"]);
        window != first_window
            && sandbox.tmux(&[
                "display-message",
                "-p",
                "-c",
                &client,
                "#{window_id}:#{pane_id}",
            ]) == format!("{window}:{second}")
    });
    let broken_window = sandbox.tmux(&["display-message", "-p", "-t", &second, "#{window_id}"]);
    let rail = sandbox.tmux(&[
        "display-message",
        "-p",
        "-t",
        &second,
        "#{@window_sidebar_pane}",
    ]);
    assert!(!rail.is_empty(), "the broken window has no sidebar");
    setup.client.wait("the broken rail lists every row", || {
        let capture = sandbox.tmux(&["capture-pane", "-p", "-t", &rail]);
        capture.contains("A two") && capture.contains("B pane")
    });
    let capture = sandbox.tmux(&["capture-pane", "-p", "-t", &rail]);
    let source_row = capture
        .lines()
        .position(|line| line.contains("A two"))
        .unwrap() as u16;
    let target_row = capture
        .lines()
        .position(|line| line.contains("B pane"))
        .unwrap() as u16;
    setup
        .client
        .drag(sandbox, &rail, (5, source_row), (5, target_row));
    setup
        .client
        .wait("the single pane joins the target window", || {
            sandbox.tmux(&["display-message", "-p", "-t", &second, "#{window_id}"]) == other_window
        });
    setup.client.wait("the emptied source window closes", || {
        !sandbox
            .tmux(&["list-windows", "-t", "move", "-F", "#{window_id}"])
            .lines()
            .any(|line| line == broken_window)
    });
    assert!(
        sandbox
            .tmux(&["list-panes", "-t", &other_window, "-F", "#{pane_id}",])
            .lines()
            .any(|line| line == second),
        "the joined pane is gone"
    );
}

/// A window target resolves to the window's active pane, and the sidebar is a
/// pane. With the target rail active, a join on the window splits the rail and
/// the moved pane lands under it. The join must target a content pane instead.
#[test]
fn shared_sidebar_join_keeps_the_columns_when_the_target_rail_is_active() {
    let mut setup = move_setup();
    let sandbox = &setup.sandbox;
    let sidebar = setup.sidebar.clone();
    let second = setup.second.clone();
    let other_window = setup.other_window.clone();
    let target_rail = sandbox.tmux(&[
        "display-message",
        "-p",
        "-t",
        &setup.other,
        "#{@window_sidebar_pane}",
    ]);
    assert!(!target_rail.is_empty(), "the target window has no rail");
    sandbox.tmux(&["select-pane", "-t", &target_rail]);
    assert_eq!(
        sandbox.tmux(&[
            "display-message",
            "-p",
            "-t",
            &target_rail,
            "#{pane_active}",
        ]),
        "1"
    );
    let capture = || sandbox.tmux(&["capture-pane", "-p", "-t", &sidebar]);
    let source_row = capture()
        .lines()
        .position(|line| line.contains("A two"))
        .unwrap() as u16;
    let target_row = capture()
        .lines()
        .position(|line| line.contains("B pane"))
        .unwrap() as u16;
    setup
        .client
        .drag(sandbox, &sidebar, (5, source_row), (5, target_row));
    setup.client.wait("the pane joins the target window", || {
        sandbox
            .tmux(&["list-panes", "-t", &other_window, "-F", "#{pane_id}"])
            .lines()
            .any(|line| line == second)
    });
    let panes = sandbox.tmux(&[
        "list-panes",
        "-t",
        &other_window,
        "-F",
        "#{pane_id}:#{pane_left}:#{pane_top}:#{pane_width}:#{pane_height}:#{@window_sidebar}",
    ]);
    let rows = panes
        .lines()
        .map(|line| line.split(':').collect::<Vec<_>>())
        .collect::<Vec<_>>();
    let rail = rows
        .iter()
        .find(|fields| fields[5] == "1")
        .expect("the target window has no rail");
    let joined = rows
        .iter()
        .find(|fields| fields[0] == second)
        .expect("the joined pane is gone");
    let rail_left = rail[1].parse::<u16>().unwrap();
    let rail_width = rail[3].parse::<u16>().unwrap();
    assert!(
        joined[1].parse::<u16>().unwrap() >= rail_left + rail_width,
        "the join split the rail: {panes}"
    );
    let tallest = rows
        .iter()
        .map(|fields| fields[4].parse::<u16>().unwrap())
        .max()
        .unwrap();
    assert_eq!(
        rail[4].parse::<u16>().unwrap(),
        tallest,
        "the join shortened the rail: {panes}"
    );
}

/// A join into a window whose content panes form one column should tile them:
/// two in the first row and the last one spanning below.
#[test]
fn shared_sidebar_join_tiles_the_content() {
    let mut setup = move_setup();
    let sandbox = &setup.sandbox;
    let sidebar = setup.sidebar.clone();
    let second = setup.second.clone();
    let other_window = setup.other_window.clone();
    sandbox.tmux(&["split-window", "-d", "-v", "-t", &setup.other, "sleep 3600"]);
    let target_rail = sandbox.tmux(&[
        "display-message",
        "-p",
        "-t",
        &setup.other,
        "#{@window_sidebar_pane}",
    ]);
    assert!(!target_rail.is_empty(), "the target window has no rail");
    let rail_width = sandbox.tmux(&["display-message", "-p", "-t", &target_rail, "#{pane_width}"]);
    sandbox.tmux(&["select-pane", "-t", &target_rail]);
    let capture = || sandbox.tmux(&["capture-pane", "-p", "-t", &sidebar]);
    let source_row = capture()
        .lines()
        .position(|line| line.contains("A two"))
        .unwrap() as u16;
    let target_row = capture()
        .lines()
        .position(|line| line.contains("B pane"))
        .unwrap() as u16;
    setup
        .client
        .drag(sandbox, &sidebar, (5, source_row), (5, target_row));
    setup.client.wait("the pane joins the target window", || {
        sandbox
            .tmux(&["list-panes", "-t", &other_window, "-F", "#{pane_id}"])
            .lines()
            .any(|line| line == second)
    });
    let content = || {
        sandbox
            .tmux(&[
                "list-panes",
                "-t",
                &other_window,
                "-F",
                "#{pane_id}\t#{pane_left}\t#{pane_top}\t#{pane_width}\t#{pane_height}\t#{@window_sidebar}",
            ])
            .lines()
            .filter_map(|line| {
                let fields = line.split('\t').collect::<Vec<_>>();
                if fields.len() != 6 || !fields[5].is_empty() {
                    return None;
                }
                Some((
                    fields[0].to_owned(),
                    fields[1].parse::<u16>().unwrap(),
                    fields[2].parse::<u16>().unwrap(),
                    fields[3].parse::<u16>().unwrap(),
                    fields[4].parse::<u16>().unwrap(),
                ))
            })
            .collect::<Vec<_>>()
    };
    setup.client.wait("the content panes tile", || {
        let content = content();
        if content.len() != 3 {
            return false;
        }
        let mut tops = content.iter().map(|pane| pane.2).collect::<Vec<_>>();
        tops.sort_unstable();
        tops.dedup();
        let mut widths = content.iter().map(|pane| pane.3).collect::<Vec<_>>();
        widths.sort_unstable();
        widths.dedup();
        tops.len() == 2 && widths.len() == 2
    });
    let content = content();
    assert_eq!(content.len(), 3);
    let rail = sandbox.tmux(&[
        "display-message",
        "-p",
        "-t",
        &target_rail,
        "#{pane_left}\t#{pane_top}\t#{pane_width}\t#{pane_height}",
    ]);
    let rail = rail
        .split('\t')
        .map(|value| value.parse::<u16>().unwrap())
        .collect::<Vec<_>>();
    assert_eq!(
        rail[2].to_string(),
        rail_width,
        "the join changed the rail width"
    );
    let window_width = sandbox
        .tmux(&[
            "display-message",
            "-p",
            "-t",
            &other_window,
            "#{window_width}",
        ])
        .parse::<u16>()
        .unwrap();
    let content_left = rail[0] + rail[2] + 1;
    let content_width = window_width - content_left;
    let wide = content
        .iter()
        .find(|pane| pane.3 == content_width)
        .unwrap_or_else(|| panic!("no spanning pane: {content:?}"));
    assert_eq!(wide.1, content_left, "{content:?}");
    let top = content
        .iter()
        .filter(|pane| pane.3 != content_width)
        .collect::<Vec<_>>();
    assert_eq!(top.len(), 2, "{content:?}");
    assert_eq!(
        top[0].2, top[1].2,
        "the first row is not level: {content:?}"
    );
    assert!(
        wide.2 > top[0].2,
        "the spanning pane is not below: {content:?}"
    );
    let narrow = top[0].3.max(top[1].3) - top[0].3.min(top[1].3);
    assert!(narrow <= 1, "the first row is uneven: {content:?}");
    assert!(rail[3] > wide.4, "the rail does not span both rows");
}

/// A window holds four content panes. A fifth join is refused, and the footer
/// names the limit while the pointer is over the row.
#[test]
fn shared_sidebar_join_refuses_a_full_window() {
    let mut setup = move_setup();
    let sandbox = &setup.sandbox;
    let sidebar = setup.sidebar.clone();
    let second = setup.second.clone();
    let other_window = setup.other_window.clone();
    for _ in 0..3 {
        sandbox.tmux(&["split-window", "-d", "-t", &setup.other, "sleep 3600"]);
    }
    let capture = || sandbox.tmux(&["capture-pane", "-p", "-t", &sidebar]);
    setup.client.wait("the rail counts four target panes", || {
        capture().contains("4 panes")
    });
    let target_rail = sandbox.tmux(&[
        "display-message",
        "-p",
        "-t",
        &setup.other,
        "#{@window_sidebar_pane}",
    ]);
    assert!(!target_rail.is_empty(), "the target window has no rail");
    let count = sandbox
        .tmux(&[
            "display-message",
            "-p",
            "-t",
            &other_window,
            "#{window_panes}",
        ])
        .parse::<usize>()
        .unwrap()
        - 1;
    assert_eq!(count, 4);
    let source_row = capture()
        .lines()
        .position(|line| line.contains("A two"))
        .unwrap() as u16;
    let target_row = capture()
        .lines()
        .position(|line| line.contains("B pane"))
        .unwrap() as u16;
    let (left, top) = setup.client.origin(sandbox, &sidebar);
    setup.client.send(
        format!(
            "\x1b[<0;{};{}M\x1b[<32;{};{}M",
            left + 5 + 1,
            top + source_row + 1,
            left + 5 + 1,
            top + target_row + 1
        )
        .as_bytes(),
    );
    setup.client.wait("the footer names the full window", || {
        capture().contains("Four panes max")
    });
    setup.client.release(sandbox, &sidebar, (5, target_row));
    let first_window = sandbox.tmux(&["display-message", "-p", "-t", &setup.first, "#{window_id}"]);
    assert_eq!(
        sandbox.tmux(&["display-message", "-p", "-t", &second, "#{window_id}"]),
        first_window,
        "the full window took the pane"
    );
    let count = sandbox
        .tmux(&[
            "display-message",
            "-p",
            "-t",
            &other_window,
            "#{window_panes}",
        ])
        .parse::<usize>()
        .unwrap()
        - 1;
    assert_eq!(count, 4);
}

/// The Split action follows the same limit. A full window shows the reason in
/// the split menu instead of the two split entries.
#[test]
fn shared_sidebar_split_menu_stops_at_four_panes() {
    let mut setup = move_setup();
    let sandbox = &setup.sandbox;
    let other_window = setup.other_window.clone();
    for _ in 0..3 {
        sandbox.tmux(&["split-window", "-d", "-t", &setup.other, "sleep 3600"]);
    }
    sandbox.tmux(&["select-window", "-t", &other_window]);
    let rail = sandbox.tmux(&[
        "display-message",
        "-p",
        "-t",
        &setup.other,
        "#{@window_sidebar_pane}",
    ]);
    setup.client.drain(Duration::from_millis(300));
    setup.client.click(sandbox, &rail, 10, 0, false);
    setup.client.expect("Four panes max");
    setup.client.send(b"\x1b");
    assert_eq!(
        sandbox.tmux(&[
            "display-message",
            "-p",
            "-t",
            &other_window,
            "#{window_panes}",
        ]),
        "5"
    );
}

/// The drag hint appears while the button is still down, so the pending move
/// is visible before the release.
#[test]
fn shared_sidebar_drag_hint_names_the_move_before_the_release() {
    let mut setup = move_setup();
    let sandbox = &setup.sandbox;
    let sidebar = setup.sidebar.clone();
    let capture = || sandbox.tmux(&["capture-pane", "-p", "-t", &sidebar]);
    let source_row = capture()
        .lines()
        .position(|line| line.contains("A two"))
        .unwrap() as u16;
    let target_row = capture()
        .lines()
        .position(|line| line.contains("B pane"))
        .unwrap() as u16;
    let index = sandbox.tmux(&[
        "display-message",
        "-p",
        "-t",
        &setup.other,
        "#{window_index}",
    ]);
    let (left, top) = setup.client.origin(sandbox, &sidebar);
    setup.client.send(
        format!(
            "\x1b[<0;{};{}M\x1b[<32;{};{}M",
            left + 5 + 1,
            top + source_row + 1,
            left + 5 + 1,
            top + target_row + 1
        )
        .as_bytes(),
    );
    setup.client.wait("the hint names the join", || {
        capture().contains(&format!("Join to {index}"))
    });
    setup.client.release(sandbox, &sidebar, (5, target_row));
}
