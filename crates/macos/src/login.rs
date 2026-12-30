//! The login item belongs to the signed application bundle that calls this API.
use crate::i18n::t;
use objc2_service_management::{SMAppService, SMAppServiceStatus as Status};

pub fn state() -> Status {
    // SAFETY: The main app service belongs to this signed bundle and takes no pointers.
    unsafe { SMAppService::mainAppService().status() }
}

pub fn enabled(status: Status) -> bool {
    status == Status::Enabled
}

/// What General shows for the login item. Waiting for approval is its own state,
/// so it never looks the same as Off.
#[derive(Debug, PartialEq, Eq)]
pub struct LoginView {
    pub on: bool,
    pub note: &'static str,
    pub needs_approval: bool,
}

pub fn view(status: Status) -> LoginView {
    let (on, note, needs_approval) = match status {
        Status::Enabled => (true, t("Starts when you log in."), false),
        Status::RequiresApproval => (
            false,
            t("Registered, waiting for your approval in System Settings."),
            true,
        ),
        Status::NotFound => (
            false,
            t("Off. The registered app copy is missing. Turn on to register this one."),
            false,
        ),
        Status::NotRegistered => (false, t("Off. Turn on to start when you log in."), false),
        _ => (false, t("The login item state is unknown."), false),
    };
    LoginView {
        on,
        note,
        needs_approval,
    }
}

/// Open the login items pane of System Settings.
pub fn open_settings() {
    // SAFETY: The call opens the login items pane and takes no pointers.
    unsafe { SMAppService::openSystemSettingsLoginItems() };
}

fn description(status: Status) -> &'static str {
    match status {
        Status::Enabled => "starts at login",
        Status::NotRegistered => "does not start at login",
        Status::RequiresApproval => "waiting for approval in System Settings",
        Status::NotFound => "the bundle cannot be found where it was registered",
        _ => "unknown",
    }
}

fn set(enabled: bool) -> Result<(), String> {
    // SAFETY: The main app service belongs to this signed bundle and reports failures.
    unsafe {
        let service = SMAppService::mainAppService();
        if enabled {
            service.registerAndReturnError()
        } else {
            service.unregisterAndReturnError()
        }
    }
    .map_err(|error| error.localizedDescription().to_string())
}

pub fn toggle() -> Result<(), String> {
    let status = state();
    if status == Status::RequiresApproval {
        open_settings();
        Ok(())
    } else {
        set(!enabled(status))
    }
}

pub fn cli(action: Option<&str>) -> Result<(), String> {
    match action.unwrap_or("state") {
        "state" => {}
        "on" => set(true)?,
        "off" => set(false)?,
        _ => return Err("Usage: --login-item [state|on|off]".into()),
    }
    println!("{}", description(state()));
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn approval_opens_settings_and_registered_state_shows_a_checkmark() {
        assert!(!enabled(Status::RequiresApproval));
        assert!(
            view(Status::RequiresApproval)
                .note
                .contains("System Settings")
        );
        assert!(enabled(Status::Enabled));
        assert_eq!(
            description(Status::NotRegistered),
            "does not start at login"
        );
    }

    #[test]
    fn approval_pending_is_neither_on_nor_plain_off() {
        let pending = view(Status::RequiresApproval);
        assert!(!pending.on && pending.needs_approval);
        assert!(pending.note.contains("approval"));
        let on = view(Status::Enabled);
        assert!(on.on && !on.needs_approval);
        let off = view(Status::NotRegistered);
        assert!(!off.on && !off.needs_approval);
        assert_ne!(off.note, pending.note);
        assert!(view(Status::NotFound).note.contains("missing"));
    }
}
