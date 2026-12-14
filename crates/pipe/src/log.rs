//! One timestamped line per connection event, on both ends of the pipe.
//!
//! Each line names a connection, a path, a close reason or a failed forward. None carries a
//! ticket, a key, a request or a reply, so a private run leaves nothing of itself here.
//!
//! On Android the line goes to the system log under the tag `rc_troll_pipe`, which `adb
//! logcat -s rc_troll_pipe` reads. Elsewhere it goes to the file `RC_TROLL_PIPE_LOG`
//! names, or to stderr when the variable is unset.

use std::sync::Mutex;
use std::time::{SystemTime, UNIX_EPOCH};

use iroh::endpoint::Connection;

/// The parent server reads stdout as a control channel. Enrollment requests carry
/// the pairing code to the server once; neither the code nor a token is logged.
static CONTROL: Mutex<()> = Mutex::new(());

// The control lines are consumed by the `rc-troll-pipe` binary. The library
// build shares this module but has no server to report to.
#[allow(dead_code)]
fn control(value: serde_json::Value) {
    use std::io::Write;
    let _guard = CONTROL.lock().unwrap_or_else(|p| p.into_inner());
    let mut out = std::io::stdout().lock();
    let _ = writeln!(out, "{value}");
}

#[allow(dead_code)]
pub fn device(id: &str, state: &str) {
    let at = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|elapsed| elapsed.as_secs())
        .unwrap_or(0);
    control(serde_json::json!({"kind":"device","id":id,"state":state,"at":at}));
}

/// Ask the studio to decide one enrollment. The code goes to the studio on
/// stdout and is never written to the log file.
#[allow(dead_code)]
pub fn enroll_request(request: u64, peer: &str, code: &str) {
    control(serde_json::json!({"kind":"enroll","request":request,"peer":peer,"code":code}));
}

pub fn line(message: &str) {
    let now = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default();
    write(&format!(
        "{}.{:03} {message}",
        now.as_secs(),
        now.subsec_millis()
    ));
}

/// Log the connection's selected path each time it changes, until the connection closes.
///
/// iroh moves a connection between the direct path and the relay without telling anyone, and
/// the stalls this pipe has had were all a question of which path a request was waiting on.
pub async fn watch_paths(connection: Connection, name: String) {
    let mut ticker = tokio::time::interval(std::time::Duration::from_millis(500));
    let mut last = String::new();
    loop {
        tokio::select! {
            reason = connection.closed() => {
                line(&format!("{name} closed: {reason}"));
                return;
            }
            _ = ticker.tick() => {}
        }
        let paths = connection.paths();
        let selected = paths
            .iter()
            .find(|path| path.is_selected())
            .map(|path| {
                let kind = if path.is_relay() { "relay" } else { "direct" };
                format!("{kind} {:?}", path.remote_addr())
            })
            .unwrap_or_else(|| "none".to_string());
        if selected != last {
            line(&format!(
                "{name} path: {selected} (open paths {})",
                paths.len()
            ));
            last = selected;
        }
    }
}

#[cfg(target_os = "android")]
fn write(text: &str) {
    use std::ffi::{CString, c_char, c_int};

    #[link(name = "log")]
    unsafe extern "C" {
        fn __android_log_write(priority: c_int, tag: *const c_char, text: *const c_char) -> c_int;
    }
    const INFO: c_int = 4;
    let Ok(text) = CString::new(text) else {
        return;
    };
    unsafe {
        __android_log_write(INFO, c"rc_troll_pipe".as_ptr(), text.as_ptr());
    }
}

#[cfg(not(target_os = "android"))]
fn write(text: &str) {
    use std::io::Write;

    let Some(path) = std::env::var_os("RC_TROLL_PIPE_LOG") else {
        eprintln!("{text}");
        return;
    };
    let opened = std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(path);
    if let Ok(mut file) = opened {
        let _ = writeln!(file, "{text}");
    }
}
