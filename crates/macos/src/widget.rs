//! The desktop widget. The app writes the plan usage snapshot into the App
//! Group folder that the sandboxed widget can read, then asks WidgetKit to
//! redraw. WidgetKit has no C or Objective-C interface and accepts a reload
//! only from the app's main executable, so a small Swift library in the bundle
//! makes the call inside this process.
use objc2_foundation::{NSBundle, NSFileManager, NSString};
use rc_troll_server::Machine;
use serde::Serialize;
use std::{
    ffi::{CString, c_void},
    io,
    path::{Path, PathBuf},
    sync::OnceLock,
    time::{Duration, SystemTime, UNIX_EPOCH},
};

/// The bundle key that names the App Group. The bundle script writes it only
/// when it signs with a team identity, because an App Group needs a team.
const GROUP_KEY: &str = "RCTrollAppGroup";
const SNAPSHOT: &str = "usage.json";
const RELOADER: &str = "Contents/Frameworks/libRcTrollWidgets.dylib";
/// An idle machine is read every 30 minutes, and a remote read can take 90
/// seconds. Older numbers mean the app stopped reading.
const STALE_AFTER: Duration = Duration::from_secs(40 * 60);

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct Snapshot<'a> {
    /// Milliseconds since the epoch.
    written_at: i64,
    /// After this the widget says the numbers are old.
    stale_at: i64,
    machines: &'a [Machine],
}

/// Start the reader and publish to the widget. Does nothing when the bundle
/// has no App Group, as in a `cargo run` or an ad hoc signed build.
pub fn start(desktop: &rc_troll_server::Desktop) {
    let Some(folder) = group_folder() else {
        tracing::info!("no App Group in this bundle, so the widget gets no data");
        desktop.read_usage(|_| {});
        return;
    };
    desktop.read_usage(move |machines| {
        if let Err(e) = write(&folder, &machines, SystemTime::now()) {
            tracing::warn!(error = %e, "the widget snapshot was not written");
            return;
        }
        reload();
    });
}

/// macOS creates the group folder and lets this app write it only when the
/// folder comes from this call. A path built by hand gets EPERM once the app
/// runs on its own, not under a terminal.
fn group_folder() -> Option<PathBuf> {
    let bundle = NSBundle::mainBundle();
    let value = bundle.objectForInfoDictionaryKey(&NSString::from_str(GROUP_KEY))?;
    let group = value.downcast::<NSString>().ok()?;
    let url = NSFileManager::defaultManager()
        .containerURLForSecurityApplicationGroupIdentifier(&group)?;
    Some(PathBuf::from(url.path()?.to_string()))
}

/// Write to a temporary file and rename it, so the widget never reads half a file.
fn write(folder: &Path, machines: &[Machine], now: SystemTime) -> io::Result<()> {
    std::fs::create_dir_all(folder)?;
    let written_at = millis(now);
    let snapshot = Snapshot {
        written_at,
        stale_at: written_at + STALE_AFTER.as_millis() as i64,
        machines,
    };
    let mut file = tempfile::NamedTempFile::new_in(folder)?;
    serde_json::to_writer(&mut file, &snapshot)?;
    file.persist(folder.join(SNAPSHOT))?;
    Ok(())
}

fn millis(time: SystemTime) -> i64 {
    time.duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_millis() as i64
}

type ReloadFn = unsafe extern "C" fn();

/// Load the Swift library once. A bundle without it gets no reloads, and the
/// widget still redraws when WidgetKit next asks.
fn reload() {
    static RELOAD: OnceLock<Option<ReloadFn>> = OnceLock::new();
    let function = RELOAD.get_or_init(|| {
        let path = NSBundle::mainBundle().bundlePath().to_string();
        let library = CString::new(format!("{path}/{RELOADER}")).ok()?;
        // SAFETY: The path is a NUL-terminated string. The library stays loaded
        // for the life of the process, so the function pointer stays valid.
        let handle = unsafe { libc::dlopen(library.as_ptr(), libc::RTLD_NOW) };
        if handle.is_null() {
            tracing::warn!("the widget reload library did not load");
            return None;
        }
        // SAFETY: The handle is live and the symbol name is NUL-terminated.
        let symbol: *mut c_void =
            unsafe { libc::dlsym(handle, c"rc_troll_reload_widgets".as_ptr()) };
        // SAFETY: The Swift library exports this symbol as a C function with no
        // arguments and no result.
        (!symbol.is_null()).then(|| unsafe { std::mem::transmute::<*mut c_void, ReloadFn>(symbol) })
    });
    if let Some(function) = function {
        // SAFETY: See above. The Swift function only sends a request to WidgetKit.
        unsafe { function() };
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use rc_troll_usage::{Probe, Provider, Reading, Span, Window};
    use serde_json::Value;

    fn keys(value: &Value) -> Vec<String> {
        let mut names: Vec<String> = value.as_object().unwrap().keys().cloned().collect();
        names.sort();
        names
    }

    /// The Swift widget decodes the fixture its preview draws. The app must
    /// write the same field names, or the widget shows nothing.
    #[test]
    fn the_snapshot_matches_the_widget_fixture() {
        let fixture: Value =
            serde_json::from_str(include_str!("../widget/preview/sample.json")).unwrap();
        let mut machine = Machine::default();
        machine.readings = vec![Reading {
            provider: Provider::Codex,
            read_at: 1,
            probe: Probe::Working {
                windows: vec![Window {
                    span: Span::Session,
                    model: None,
                    used_percent: 1.0,
                    resets_at: Some(2),
                }],
            },
        }];
        let folder = tempfile::tempdir().unwrap();
        write(folder.path(), &[machine], UNIX_EPOCH).unwrap();
        let written: Value =
            serde_json::from_str(&std::fs::read_to_string(folder.path().join(SNAPSHOT)).unwrap())
                .unwrap();
        assert_eq!(keys(&written), keys(&fixture));
        let (ours, theirs) = (&written["machines"][0], &fixture["machines"][0]);
        assert_eq!(keys(ours), keys(theirs));
        assert_eq!(keys(&ours["readings"][0]), keys(&theirs["readings"][1]));
        assert_eq!(
            keys(&ours["readings"][0]["windows"][0]),
            keys(&theirs["readings"][1]["windows"][0])
        );
    }

    #[test]
    fn the_snapshot_carries_the_machines_and_when_it_goes_stale() {
        let folder = tempfile::tempdir().unwrap();
        let group = folder.path().join("TEAM.group");
        let machines = vec![Machine::default()];
        let now = UNIX_EPOCH + Duration::from_secs(1_000);
        write(&group, &machines, now).unwrap();
        let text = std::fs::read_to_string(group.join(SNAPSHOT)).unwrap();
        let value: serde_json::Value = serde_json::from_str(&text).unwrap();
        assert_eq!(value["writtenAt"], 1_000_000);
        assert_eq!(value["staleAt"], 1_000_000 + 40 * 60 * 1000);
        assert_eq!(
            value["machines"][0]["readAt"], 0,
            "a machine keeps the web field names"
        );
        let names: Vec<_> = std::fs::read_dir(&group)
            .unwrap()
            .map(|e| e.unwrap().file_name())
            .collect();
        assert_eq!(
            names,
            [SNAPSHOT],
            "the temporary file is renamed, not left behind"
        );
    }
}
