//! The login item belongs to the signed application bundle that calls this API.
use objc2_service_management::{SMAppService, SMAppServiceStatus as Status};

pub fn state() -> Status {
    // SAFETY: The main app service belongs to this signed bundle and takes no pointers.
    unsafe { SMAppService::mainAppService().status() }
}

pub fn enabled(status: Status) -> bool {
    status == Status::Enabled
}

pub fn menu_title(status: Status) -> &'static str {
    if status == Status::RequiresApproval {
        "Start at login (approve in System Settings)"
    } else {
        "Start at login"
    }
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
        // SAFETY: The call opens the login items pane and takes no pointers.
        unsafe { SMAppService::openSystemSettingsLoginItems() };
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
        assert!(menu_title(Status::RequiresApproval).contains("System Settings"));
        assert!(enabled(Status::Enabled));
        assert_eq!(menu_title(Status::Enabled), "Start at login");
        assert_eq!(
            description(Status::NotRegistered),
            "does not start at login"
        );
    }
}
