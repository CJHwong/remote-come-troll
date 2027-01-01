//! Typed Settings state. Four kinds of value stay apart: configured (the saved
//! TOML), runtime (the live listener), observed (the last machine inspection)
//! and editing (text that is not saved yet). Pure functions only, so the rules
//! can be tested without AppKit.
use crate::i18n::{t, tf};
use crate::server::{Snapshot, Status};
use std::time::Duration;

/// How long Settings waits for the listener to report a saved port.
pub(super) const PORT_CONFIRM: Duration = Duration::from_secs(10);

/// Where a saved configuration value stands. `Saved` alone does not mean applied.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Stage {
    /// The field holds a value that the file does not contain.
    Unsaved,
    /// The file holds the value, and this app does not run the listener.
    Saved,
    /// The file holds the value, and the running listener has not reported it yet.
    Applying,
    /// The running listener reports the saved value.
    Applied,
    /// The runtime kept its previous state. The reason is in the config error or the listener state.
    ApplyFailed,
    /// The file holds the value, and a start or restart is needed to use it.
    RestartRequired,
    /// The listener state could not be read.
    Unknown,
}

/// Inputs for the port stage. Each field comes from one owner: the editor,
/// the text field, the listener snapshot, the worker and the save timer.
pub(super) struct PortView<'a> {
    pub saved: u16,
    /// The parsed field text. `None` when the text is not a port.
    pub edited: Option<u16>,
    pub runtime: Option<&'a Snapshot>,
    pub config_error: Option<&'a str>,
    /// Time since the last successful save of the port, if one is waiting.
    pub waiting: Option<Duration>,
}

/// The port in an authority such as `127.0.0.1:8787` or `[::1]:8787`.
pub(super) fn port_of(address: &str) -> Option<u16> {
    address.rsplit(':').next()?.parse().ok()
}

pub(super) fn port_stage(view: &PortView<'_>) -> Stage {
    if view.edited.is_some_and(|port| port != view.saved) {
        return Stage::Unsaved;
    }
    if view.config_error.is_some() {
        return Stage::ApplyFailed;
    }
    let Some(runtime) = view.runtime else {
        return Stage::Unknown;
    };
    match runtime.status {
        Status::Unavailable => Stage::Unknown,
        Status::Off => Stage::RestartRequired,
        Status::Occupied => Stage::ApplyFailed,
        Status::External => Stage::Saved,
        Status::Owned if port_of(&runtime.address) == Some(view.saved) => Stage::Applied,
        Status::Owned => match view.waiting {
            Some(elapsed) if elapsed < PORT_CONFIRM => Stage::Applying,
            Some(_) => Stage::ApplyFailed,
            None => Stage::RestartRequired,
        },
    }
}

/// The sentence under the port field. It names the port that matters for the stage.
pub(super) fn port_message(stage: Stage, view: &PortView<'_>) -> String {
    let saved = view.saved;
    match stage {
        Stage::Unsaved => match view.edited {
            Some(port) => tf(
                "Not saved. Choose Apply to use port {port}.",
                &[("port", &port.to_string())],
            ),
            None => t("Not saved. Enter a port between 1 and 65535.").into(),
        },
        Stage::Saved => {
            t("Saved. Another server is running, so this app does not change its port.").into()
        }
        Stage::Applying => tf(
            "Applying port {port} to the running server.",
            &[("port", &saved.to_string())],
        ),
        Stage::Applied => match view.runtime {
            Some(runtime) => tf(
                "The server listens on {address}.",
                &[("address", &runtime.address)],
            ),
            None => tf(
                "The server listens on port {port}.",
                &[("port", &saved.to_string())],
            ),
        },
        Stage::ApplyFailed => match view.config_error {
            Some(error) => tf(
                "Port {port} was not applied. {error}",
                &[("port", &saved.to_string()), ("error", error)],
            ),
            None => tf(
                "Port {port} was not applied. The server did not confirm it.",
                &[("port", &saved.to_string())],
            ),
        },
        Stage::RestartRequired => match view.runtime {
            Some(runtime) if runtime.status == Status::Owned => tf(
                "Saved. Restart the server to use port {port}.",
                &[("port", &saved.to_string())],
            ),
            _ => tf(
                "Saved. Start the server to use port {port}.",
                &[("port", &saved.to_string())],
            ),
        },
        Stage::Unknown => t("The server state is unknown. Refresh to check again.").into(),
    }
}

/// The longest a read-only machine check may run. `setup` stops its own SSH step at 150 seconds.
pub(super) const CHECK_LIMIT_SECS: u64 = 170;

/// Read the output of `setup --json`. The exit status and the report must agree.
pub(super) fn report_from_output(
    success: bool,
    exit: &str,
    text: &str,
) -> Result<serde_json::Value, String> {
    let report = text
        .lines()
        .last()
        .and_then(|line| serde_json::from_str::<serde_json::Value>(line).ok());
    match report {
        Some(data) => match data["error"].as_str() {
            Some(error) => Err(error.to_owned()),
            None if success => Ok(data),
            None => Err(tf(
                "The check exited with {exit} without an error.",
                &[("exit", exit)],
            )),
        },
        None if success => Err(t("The check returned no report.").into()),
        None => Err(tf(
            "The check exited with {exit} and returned no report.",
            &[("exit", exit)],
        )),
    }
}

/// The state of one machine inspection. A failed check keeps its old data, and the state says so.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Inspection {
    Unchecked,
    Checking,
    /// The last check succeeded.
    Fresh,
    /// The last check failed. Earlier results remain on screen.
    Cached,
    /// The last check failed, and no result exists.
    Failed,
}

pub(super) fn inspection(checking: bool, last_failed: bool, has_result: bool) -> Inspection {
    match (checking, last_failed, has_result) {
        (true, _, _) => Inspection::Checking,
        (false, true, true) => Inspection::Cached,
        (false, true, false) => Inspection::Failed,
        (false, false, true) => Inspection::Fresh,
        (false, false, false) => Inspection::Unchecked,
    }
}

/// The pairing state the server reports. The server issues and expires codes.
/// This app only shows them.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum PairState {
    None,
    Live,
    Expired,
}

pub(super) fn pair_state(phone: &serde_json::Value) -> PairState {
    match phone["pairState"].as_str() {
        Some("live") => PairState::Live,
        Some("expired") => PairState::Expired,
        _ => PairState::None,
    }
}

/// Seconds until a code expires, from its expiry in milliseconds since the epoch.
/// `None` when the code has already expired.
pub(super) fn remaining_seconds(expires_ms: u64, now_secs: u64) -> Option<u64> {
    (expires_ms / 1000)
        .checked_sub(now_secs)
        .filter(|seconds| *seconds > 0)
}

/// The enrollment link to show. It exists only while the server reports a live code.
/// A stale or empty link never reaches the QR code.
pub(super) fn live_uri(phone: &serde_json::Value, now_secs: u64) -> Option<&str> {
    if pair_state(phone) != PairState::Live {
        return None;
    }
    let uri = phone["pairUri"].as_str().filter(|uri| !uri.is_empty())?;
    remaining_seconds(phone["pairExpires"].as_u64()?, now_secs)?;
    Some(uri)
}

/// The text under the pairing area. It uses the server's expiry and lifetime.
/// The wording matches the web console.
pub(super) fn pair_message(state: PairState, remaining: Option<u64>, ttl_seconds: u64) -> String {
    match (state, remaining) {
        (PairState::Live, Some(seconds)) => tf(
            "Scan this code with the phone. The code works once. Expires in {minutes}:{seconds}.",
            &[
                ("minutes", &(seconds / 60).to_string()),
                ("seconds", &format!("{:02}", seconds % 60)),
            ],
        ),
        (PairState::Expired, _) | (PairState::Live, None) => {
            t("The pairing code expired. Pair New Device makes a new one.").into()
        }
        (PairState::None, _) => tf(
            "No pairing code is live. Pair New Device makes a code that works once and expires after {minutes} minutes.",
            &[("minutes", &(ttl_seconds / 60).max(1).to_string())],
        ),
    }
}

/// The label for the button that issues a code. A live code is replaced, not paired.
pub(super) fn pair_button_label(live: bool) -> &'static str {
    if live {
        t("Make a new code")
    } else {
        t("Pair New Device")
    }
}

/// The label for one device state. The wording matches `DEVICE_STATE_LABELS` in the web console.
pub(super) fn device_label(device: &serde_json::Value) -> &'static str {
    match device["state"].as_str() {
        Some("connected") => t("Connected"),
        Some("paired") => t("Paired, not connected"),
        Some("seen") => t("Seen, not paired"),
        Some("revoked") => t("Revoked"),
        _ => t("Unknown"),
    }
}

/// The age of the last contact. Seconds below a minute, otherwise whole minutes.
pub(super) fn last_seen_text(seconds: u64) -> String {
    if seconds < 60 {
        tf("{seconds}s", &[("seconds", &seconds.to_string())])
    } else {
        tf(
            "{minutes}m",
            &[("minutes", &((seconds + 30) / 60).to_string())],
        )
    }
}

/// The wall-clock time of the last report, or `None` when the server has not seen
/// the device since it started. The log starts a device at 0 before its first report.
pub(super) fn last_seen_ms(device: &serde_json::Value) -> Option<u64> {
    device["lastSeen"].as_u64().filter(|ms| *ms > 0)
}

fn device_state_text(device: &serde_json::Value) -> String {
    let label = device_label(device);
    if device["state"] == "connected" {
        return label.to_owned();
    }
    // A null age means the server has no record. That is unknown, not "just now".
    match device["seen"].as_u64() {
        Some(seen) if last_seen_ms(device).is_some() => tf(
            "{label}, last seen {age} ago",
            &[("label", label), ("age", &last_seen_text(seen))],
        ),
        _ => tf("{label}, last seen unknown", &[("label", label)]),
    }
}

/// A key fingerprint long enough to tell two phones apart: 16 hex digits in groups of 4.
pub(super) fn fingerprint(id: &str) -> String {
    let head = id.chars().take(16).collect::<Vec<_>>();
    let groups = head
        .chunks(4)
        .map(|group| group.iter().collect::<String>())
        .collect::<Vec<_>>()
        .join(" ");
    if id.chars().count() > 16 {
        format!("{groups}…")
    } else {
        groups
    }
}

/// One row of the device list: a label when the server sends one, the key
/// fingerprint, then the state in parentheses. The full key stays in the tooltip.
pub(super) fn device_row_text(device: &serde_json::Value) -> String {
    let id = device["id"].as_str().unwrap_or_default();
    let key = if id.is_empty() {
        t("unknown").to_owned()
    } else {
        fingerprint(id)
    };
    let name = ["label", "name"]
        .iter()
        .find_map(|field| device[*field].as_str().filter(|s| !s.trim().is_empty()));
    let state = device_state_text(device);
    match name {
        Some(name) => tf(
            "{name}: {key} ({state})",
            &[("name", name), ("key", &key), ("state", &state)],
        ),
        None => tf("{key} ({state})", &[("key", &key), ("state", &state)]),
    }
}

/// The parts of the phone status that change what Settings draws. `seen` is an age
/// and changes on every read, so it is left out. Rows are compared in key order.
pub(super) fn phone_digest(phone: &serde_json::Value) -> serde_json::Value {
    let mut digest = phone.clone();
    if let Some(devices) = digest["devices"].as_array_mut() {
        for device in devices.iter_mut() {
            if let Some(fields) = device.as_object_mut() {
                fields.remove("seen");
            }
        }
        devices.sort_by(|a, b| a["id"].as_str().cmp(&b["id"].as_str()));
    }
    digest
}

/// The result of merging a reloaded file value into a text field.
#[derive(Debug, PartialEq, Eq)]
pub(super) struct Merge {
    /// The text the field shows after the merge.
    pub text: String,
    /// The value the field is now compared against.
    pub baseline: String,
    /// The file value that conflicts with an unsaved edit.
    pub conflict: Option<String>,
}

/// A field is edited only when its text differs from the value it was drawn with.
/// An untouched field takes the new file value. An edit stays. When the file
/// changed the same value, the edit stays and the new file value is a conflict.
pub(super) fn merge_field(baseline: &str, current: &str, file: &str) -> Merge {
    let edited = current != baseline;
    let conflict = (edited && file != baseline && file != current).then(|| file.to_owned());
    Merge {
        text: if edited { current } else { file }.to_owned(),
        baseline: file.to_owned(),
        conflict,
    }
}

/// The full device key that a revoke request names. Empty keys never reach the server.
pub(super) fn device_id(device: &serde_json::Value) -> Option<&str> {
    device["id"].as_str().filter(|id| !id.is_empty())
}

/// The web console offers Revoke only for an enrolled device.
pub(super) fn can_revoke(device: &serde_json::Value) -> bool {
    device["enrolled"] == true
}

pub(super) fn any_enrolled(devices: &[serde_json::Value]) -> bool {
    devices.iter().any(can_revoke)
}

pub(super) fn connected_count(devices: &[serde_json::Value]) -> usize {
    devices
        .iter()
        .filter(|device| device["state"] == "connected")
        .count()
}

/// The devices that hold access. A revoked row stays listed, but it is not counted.
pub(super) fn enrolled_count(devices: &[serde_json::Value]) -> usize {
    devices.iter().filter(|device| can_revoke(device)).count()
}

/// The heading above the device list. One device uses the singular noun.
pub(super) fn count_line(connected: usize, enrolled: usize) -> String {
    let template = if enrolled == 1 {
        "{connected} connected of {enrolled} device"
    } else {
        "{connected} connected of {enrolled} devices"
    };
    tf(
        template,
        &[
            ("connected", &connected.to_string()),
            ("enrolled", &enrolled.to_string()),
        ],
    )
}

/// The question asked before an action that removes access or replaces a key.
/// The text matches the web console's confirm dialogs.
pub(super) struct Prompt {
    pub(super) title: &'static str,
    pub(super) body: &'static str,
    pub(super) button: &'static str,
}

pub(super) fn prompt_for(action: &crate::server::Action) -> Option<Prompt> {
    use crate::server::Action as S;
    use rc_troll_server::PhoneAction;
    match action {
        S::Revoke(Some(_)) => Some(Prompt {
            title: t("Revoke this device?"),
            body: t("It loses access until it pairs again with a new code."),
            button: t("Revoke"),
        }),
        S::Revoke(None) => Some(Prompt {
            title: t("Revoke every device?"),
            body: t("All of them lose access until each pairs again with a new code."),
            button: t("Revoke all devices"),
        }),
        S::Phone(PhoneAction::Rotate) => Some(Prompt {
            title: t("Rotate the address?"),
            body: t(
                "Every client using the old address is disconnected. Each paired phone needs a new code from Pair New Device.",
            ),
            button: t("Rotate Address"),
        }),
        _ => None,
    }
}

/// Whether the owner has remote access on. It can be down for a moment while the server
/// starts it again. An older server does not send that field.
pub(super) fn sharing_wanted(phone: &serde_json::Value) -> bool {
    phone["running"] == true || phone["restarting"] == true
}

/// What is wrong with remote access, in the language of the app.
pub(super) fn sharing_error(phone: &serde_json::Value) -> Option<String> {
    const STOPPED: &str = "Remote access stopped unexpectedly. The server is starting it again.";
    const NO_IDENTITY: &str = "Remote access stopped because its identity file is missing. Turn it on again to make a new address, then pair each phone again.";
    let error = phone["error"].as_str().unwrap_or_default();
    match error {
        NO_IDENTITY => return Some(t(NO_IDENTITY).into()),
        "" | STOPPED => (),
        // A failed new start has its own reason. The server still tries again.
        reason if phone["restarting"] == true => return Some(format!("{}\n{reason}", t(STOPPED))),
        reason => return Some(reason.into()),
    }
    (error == STOPPED || phone["restarting"] == true).then(|| t(STOPPED).into())
}

/// The sentence shown while a server action runs. Inspect is a silent read.
pub(super) fn progress_for(action: &crate::server::Action) -> Option<&'static str> {
    use crate::server::Action as S;
    use rc_troll_server::PhoneAction as P;
    Some(match action {
        S::Start => t("Starting the web server…"),
        S::Stop => t("Stopping the web server…"),
        S::Open => t("Opening the web console…"),
        S::Phone(P::Start) => t("Starting phone sharing…"),
        S::Phone(P::Stop) => t("Stopping phone sharing…"),
        S::Phone(P::Pair) => t("Making a pairing code…"),
        S::Phone(P::Rotate) => t("Rotating the address…"),
        S::Revoke(_) => t("Revoking access…"),
        _ => return None,
    })
}

/// What file previews may open, as the Advanced page states it.
pub(super) fn preview_text(safety: &rc_troll_config::SafetyConfig) -> String {
    let roots = if safety.extra_roots.is_empty() {
        t("none").to_owned()
    } else {
        safety.extra_roots.join(", ")
    };
    tf(
        "Session folders and the attachment store are always allowed. Extra folders: {roots}. Files up to {kb} KB, images up to {mb} MB. Edit [safety] extra_roots in the file.",
        &[
            ("roots", &roots),
            ("kb", &(safety.max_file_bytes / 1024).to_string()),
            (
                "mb",
                &format!("{:.1}", safety.max_image_bytes as f64 / 1_000_000.),
            ),
        ],
    )
}

/// Read a seconds field. The message names the field and its minimum.
pub(super) fn seconds(text: &str, minimum: f64, name: &str) -> Result<f64, String> {
    text.parse::<f64>()
        .ok()
        .filter(|value| value.is_finite() && *value >= minimum)
        .ok_or_else(|| {
            tf(
                "Enter {name} seconds, at least {minimum}.",
                &[("name", name), ("minimum", &minimum.to_string())],
            )
        })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn device_rows_use_the_server_state_and_never_count_a_revoked_stream() {
        let devices = vec![
            serde_json::json!({"id":"a","state":"connected","active":true}),
            serde_json::json!({"id":"b","state":"paired","active":false}),
            serde_json::json!({"id":"c","state":"revoked","active":true}),
            serde_json::json!({"id":"d","state":"seen","active":false}),
        ];
        assert_eq!(device_label(&devices[1]), "Paired, not connected");
        assert_eq!(device_label(&devices[2]), "Revoked");
        assert_eq!(connected_count(&devices), 1);
        assert_eq!(
            device_label(&serde_json::json!({"id":"old","active":true})),
            "Unknown"
        );
    }

    /// One device uses the singular noun. Zero and more than one use the plural.
    #[test]
    fn the_count_line_uses_the_singular_for_one_device() {
        assert_eq!(count_line(0, 0), "0 connected of 0 devices");
        assert_eq!(count_line(0, 1), "0 connected of 1 device");
        assert_eq!(count_line(1, 1), "1 connected of 1 device");
        assert_eq!(count_line(1, 2), "1 connected of 2 devices");
    }

    /// The count names enrolled devices. A revoked row stays listed as history, not counted.
    #[test]
    fn the_device_count_names_enrolled_devices_only() {
        let devices = vec![
            serde_json::json!({"id":"a","state":"connected","enrolled":true}),
            serde_json::json!({"id":"b","state":"revoked","enrolled":false}),
            serde_json::json!({"id":"c","state":"seen","enrolled":false}),
        ];
        assert_eq!(enrolled_count(&devices), 1);
        assert_eq!(enrolled_count(&devices[1..]), 0);
    }

    #[test]
    fn device_rows_show_a_fingerprint_and_the_web_wording() {
        let key = "a".repeat(64);
        let paired = serde_json::json!({"id":key,"state":"paired","seen":90,"lastSeen":1_700_000_000_000u64,"enrolled":true});
        assert_eq!(
            device_row_text(&paired),
            "aaaa aaaa aaaa aaaa… (Paired, not connected, last seen 2m ago)"
        );
        let connected = serde_json::json!({"id":"abc","state":"connected","seen":0,"lastSeen":5});
        assert_eq!(device_row_text(&connected), "abc (Connected)");
        let seen = serde_json::json!({"id":"abc","state":"seen","seen":30,"lastSeen":5});
        assert_eq!(
            device_row_text(&seen),
            "abc (Seen, not paired, last seen 30s ago)"
        );
        assert_eq!(
            device_row_text(&serde_json::json!({"state":"revoked"})),
            "unknown (Revoked, last seen unknown)"
        );
        let named = serde_json::json!({"id":"abcd1234","label":"Pixel","state":"connected"});
        assert_eq!(device_row_text(&named), "Pixel: abcd 1234 (Connected)");
    }

    /// The server sends null for a device it has not seen since it started.
    /// A zero age or a zero wall time must not read as "just now".
    #[test]
    fn an_unknown_last_contact_is_shown_as_unknown() {
        for device in [
            serde_json::json!({"id":"ab","state":"paired","seen":null,"lastSeen":null}),
            serde_json::json!({"id":"ab","state":"paired","seen":0,"lastSeen":0}),
            serde_json::json!({"id":"ab","state":"paired"}),
        ] {
            assert_eq!(
                device_row_text(&device),
                "ab (Paired, not connected, last seen unknown)"
            );
        }
    }

    #[test]
    fn an_age_tick_alone_does_not_change_the_phone_digest() {
        let first = serde_json::json!({"running":true,"devices":[
            {"id":"b","state":"paired","seen":10,"lastSeen":1000},
            {"id":"a","state":"connected","seen":0,"lastSeen":2000}]});
        let aged = serde_json::json!({"running":true,"devices":[
            {"id":"a","state":"connected","seen":5,"lastSeen":2000},
            {"id":"b","state":"paired","seen":15,"lastSeen":1000}]});
        assert_eq!(phone_digest(&first), phone_digest(&aged));
        let reported = serde_json::json!({"running":true,"devices":[
            {"id":"a","state":"connected","seen":0,"lastSeen":2000},
            {"id":"b","state":"paired","seen":0,"lastSeen":9000}]});
        assert_ne!(phone_digest(&first), phone_digest(&reported));
        let moved = serde_json::json!({"running":true,"devices":[
            {"id":"a","state":"paired","seen":0,"lastSeen":2000},
            {"id":"b","state":"paired","seen":10,"lastSeen":1000}]});
        assert_ne!(phone_digest(&first), phone_digest(&moved));
    }

    #[test]
    fn seconds_fields_name_their_minimum() {
        assert_eq!(seconds("2.5", 0.1, "discovery"), Ok(2.5));
        assert!(
            seconds("0.05", 0.1, "discovery")
                .unwrap_err()
                .contains("at least 0.1")
        );
        assert!(seconds("fast", 0.5, "idle").unwrap_err().contains("idle"));
        assert!(seconds("NaN", 0.5, "idle").is_err());
    }

    #[test]
    fn a_restart_of_remote_access_shows_as_on_with_its_reason() {
        let off = serde_json::json!({"running": false, "error": ""});
        assert!(!sharing_wanted(&off), "an older server sends no field");
        assert_eq!(sharing_error(&off), None);
        let stopped = "Remote access stopped unexpectedly. The server is starting it again.";
        for (error, shown) in [
            ("", stopped.to_owned()),
            (stopped, stopped.to_owned()),
            ("no relay", format!("{stopped}\nno relay")),
        ] {
            let phone = serde_json::json!({"running": false, "restarting": true, "error": error});
            assert!(sharing_wanted(&phone));
            assert_eq!(sharing_error(&phone), Some(shown));
        }
        let failed = serde_json::json!({"running": false, "error": "no relay"});
        assert_eq!(sharing_error(&failed).as_deref(), Some("no relay"));
    }

    #[test]
    fn a_running_action_names_its_progress_and_a_read_does_not() {
        use crate::server::Action as S;
        assert_eq!(
            progress_for(&S::Phone(rc_troll_server::PhoneAction::Pair)),
            Some("Making a pairing code…")
        );
        assert_eq!(progress_for(&S::Inspect), None);
    }

    #[test]
    fn an_untouched_field_follows_the_file_and_an_edit_stays() {
        let untouched = merge_field("8787", "8787", "9191");
        assert_eq!(untouched.text, "9191");
        assert_eq!(untouched.conflict, None);
        let edited = merge_field("2.0", "3.5", "2.0");
        assert_eq!(edited.text, "3.5");
        assert_eq!(edited.baseline, "2.0");
        assert_eq!(edited.conflict, None);
        let conflict = merge_field("8787", "9191", "9292");
        assert_eq!(conflict.text, "9191");
        assert_eq!(conflict.baseline, "9292");
        assert_eq!(conflict.conflict.as_deref(), Some("9292"));
        let same = merge_field("8787", "9191", "9191");
        assert_eq!(same.text, "9191");
        assert_eq!(same.conflict, None);
    }

    #[test]
    fn only_an_enrolled_device_offers_revoke_and_a_full_key_is_required() {
        let enrolled = serde_json::json!({"id":"abc","state":"paired","enrolled":true});
        let seen = serde_json::json!({"id":"def","state":"seen","enrolled":false});
        assert!(can_revoke(&enrolled));
        assert!(!can_revoke(&seen));
        assert!(any_enrolled(&[seen.clone(), enrolled.clone()]));
        assert!(!any_enrolled(&[seen]));
        assert_eq!(device_id(&enrolled), Some("abc"));
        assert_eq!(device_id(&serde_json::json!({"id":""})), None);
    }

    #[test]
    fn a_connected_row_counts_only_its_connected_state() {
        let devices = vec![
            serde_json::json!({"id":"a","state":"connected","enrolled":true}),
            serde_json::json!({"id":"b","state":"revoked","active":true}),
        ];
        assert_eq!(connected_count(&devices), 1);
    }

    #[test]
    fn destructive_actions_name_their_confirmation() {
        use crate::server::Action as S;
        use rc_troll_server::PhoneAction;
        let revoke_one = prompt_for(&S::Revoke(Some("abc".into()))).expect("revoke one");
        assert_eq!(revoke_one.title, "Revoke this device?");
        let revoke_all = prompt_for(&S::Revoke(None)).expect("revoke all");
        assert_eq!(revoke_all.title, "Revoke every device?");
        assert_eq!(revoke_all.button, "Revoke all devices");
        assert!(prompt_for(&S::Phone(PhoneAction::Rotate)).is_some());
        assert!(prompt_for(&S::Phone(PhoneAction::Stop)).is_none());
        assert!(prompt_for(&S::Phone(PhoneAction::Pair)).is_none());
    }

    #[test]
    fn the_pairing_button_names_a_replacement_only_when_a_code_is_live() {
        assert_eq!(pair_button_label(true), "Make a new code");
        assert_eq!(pair_button_label(false), "Pair New Device");
    }

    #[test]
    fn last_seen_rounds_minutes_as_the_web_console_does() {
        assert_eq!(last_seen_text(59), "59s");
        assert_eq!(last_seen_text(60), "1m");
        assert_eq!(last_seen_text(90), "2m");
    }

    #[test]
    fn a_link_is_shown_only_while_the_server_reports_a_live_code() {
        let live = serde_json::json!({
            "pairState": "live",
            "pairUri": "remote-come-troll://pair?v=3&code=abc",
            "pairExpires": 1_000_600_000u64
        });
        assert_eq!(
            live_uri(&live, 1_000_000),
            Some("remote-come-troll://pair?v=3&code=abc")
        );
        let expired = serde_json::json!({"pairState":"expired","pairUri":"remote-come-troll://pair","pairExpires":1_000_000u64});
        assert_eq!(live_uri(&expired, 1_000_000), None);
        let none = serde_json::json!({"pairState":"none","pairUri":"","pairExpires":0});
        assert_eq!(live_uri(&none, 1_000_000), None);
        let empty_link =
            serde_json::json!({"pairState":"live","pairUri":"","pairExpires":1_000_600_000u64});
        assert_eq!(live_uri(&empty_link, 1_000_000), None);
    }

    #[test]
    fn remaining_time_is_read_from_the_millisecond_expiry() {
        // 1_000_600_000 ms is 1_000_600 seconds since the epoch.
        assert_eq!(remaining_seconds(1_000_600_000, 1_000_000), Some(600));
        assert_eq!(remaining_seconds(1_000_600_000, 1_000_600), None);
        assert_eq!(remaining_seconds(1_000_600_000, 1_000_599), Some(1));
    }

    #[test]
    fn pairing_text_states_validity_and_the_configured_lifetime() {
        assert_eq!(
            pair_message(PairState::Live, Some(590), 600),
            "Scan this code with the phone. The code works once. Expires in 9:50."
        );
        assert!(pair_message(PairState::None, None, 900).contains("15 minutes"));
        assert!(pair_message(PairState::Expired, None, 600).contains("expired"));
        assert!(pair_message(PairState::Live, None, 600).contains("expired"));
    }

    #[test]
    fn a_missing_pair_state_is_treated_as_none() {
        assert_eq!(pair_state(&serde_json::json!({})), PairState::None);
        assert_eq!(
            pair_state(&serde_json::json!({"pairState":"live"})),
            PairState::Live
        );
    }

    fn snapshot(status: Status, address: &str) -> Snapshot {
        Snapshot::new(status, address)
    }

    fn view<'a>(
        saved: u16,
        edited: Option<u16>,
        runtime: Option<&'a Snapshot>,
        waiting: Option<Duration>,
    ) -> PortView<'a> {
        PortView {
            saved,
            edited,
            runtime,
            config_error: None,
            waiting,
        }
    }

    #[test]
    fn port_is_read_from_ipv4_and_ipv6_authorities() {
        assert_eq!(port_of("127.0.0.1:8787"), Some(8787));
        assert_eq!(port_of("[::1]:9191"), Some(9191));
        assert_eq!(port_of("no-port"), None);
    }

    #[test]
    fn unsaved_text_wins_over_every_runtime_state() {
        let owned = snapshot(Status::Owned, "127.0.0.1:8787");
        let stage = port_stage(&view(8787, Some(9191), Some(&owned), None));
        assert_eq!(stage, Stage::Unsaved);
    }

    #[test]
    fn a_saved_port_is_applied_only_after_the_listener_reports_it() {
        let owned = snapshot(Status::Owned, "127.0.0.1:9191");
        assert_eq!(
            port_stage(&view(9191, Some(9191), Some(&owned), Some(Duration::ZERO))),
            Stage::Applied
        );
        let ipv6 = snapshot(Status::Owned, "[::1]:9191");
        assert_eq!(
            port_stage(&view(9191, None, Some(&ipv6), None)),
            Stage::Applied
        );
    }

    #[test]
    fn a_pending_save_stays_applying_until_the_deadline() {
        let old = snapshot(Status::Owned, "127.0.0.1:8787");
        let early = view(9191, None, Some(&old), Some(Duration::from_secs(2)));
        assert_eq!(port_stage(&early), Stage::Applying);
        let late = view(9191, None, Some(&old), Some(PORT_CONFIRM));
        assert_eq!(port_stage(&late), Stage::ApplyFailed);
    }

    #[test]
    fn a_mismatch_without_a_save_needs_a_restart() {
        let old = snapshot(Status::Owned, "127.0.0.1:8787");
        assert_eq!(
            port_stage(&view(9191, None, Some(&old), None)),
            Stage::RestartRequired
        );
    }

    #[test]
    fn a_stopped_server_saves_the_port_for_its_next_start() {
        let off = snapshot(Status::Off, "127.0.0.1:8787");
        assert_eq!(
            port_stage(&view(9191, None, Some(&off), None)),
            Stage::RestartRequired
        );
        assert!(
            port_message(Stage::RestartRequired, &view(9191, None, Some(&off), None))
                .contains("Start the server to use port 9191")
        );
    }

    #[test]
    fn an_occupied_port_and_a_config_error_fail_the_apply() {
        let occupied = snapshot(Status::Occupied, "127.0.0.1:9191");
        assert_eq!(
            port_stage(&view(9191, None, Some(&occupied), Some(Duration::ZERO))),
            Stage::ApplyFailed
        );
        let mut failed = view(9191, None, None, None);
        failed.config_error = Some("cannot listen on 127.0.0.1:9191");
        assert_eq!(port_stage(&failed), Stage::ApplyFailed);
        assert!(port_message(Stage::ApplyFailed, &failed).contains("cannot listen"));
    }

    #[test]
    fn a_failed_status_read_is_unknown_and_not_off() {
        let unavailable = snapshot(Status::Unavailable, "127.0.0.1:8787");
        assert_eq!(
            port_stage(&view(8787, None, Some(&unavailable), None)),
            Stage::Unknown
        );
        assert_eq!(port_stage(&view(8787, None, None, None)), Stage::Unknown);
    }

    #[test]
    fn an_independent_server_leaves_the_port_as_saved() {
        let external = snapshot(Status::External, "127.0.0.1:8787");
        assert_eq!(
            port_stage(&view(8787, None, Some(&external), None)),
            Stage::Saved
        );
    }

    #[test]
    fn a_report_must_agree_with_the_exit_status() {
        let line = r#"{"runtime":true}"#;
        assert_eq!(
            report_from_output(true, "exit status: 0", line).unwrap()["runtime"],
            true
        );
        let failed = report_from_output(false, "exit status: 1", line).unwrap_err();
        assert!(failed.contains("exit status: 1"), "{failed}");
        let reported = r#"{"error":"Check SSH access."}"#;
        assert_eq!(
            report_from_output(false, "exit status: 1", reported).unwrap_err(),
            "Check SSH access."
        );
        assert!(report_from_output(true, "exit status: 0", "not json").is_err());
        assert!(
            report_from_output(false, "exit status: 2", "")
                .unwrap_err()
                .contains("exit status: 2")
        );
    }

    #[test]
    fn inspection_separates_fresh_cached_and_failed_results() {
        assert_eq!(inspection(false, false, false), Inspection::Unchecked);
        assert_eq!(inspection(true, false, true), Inspection::Checking);
        assert_eq!(inspection(false, false, true), Inspection::Fresh);
        assert_eq!(inspection(false, true, true), Inspection::Cached);
        assert_eq!(inspection(false, true, false), Inspection::Failed);
    }
}
