//! Findings for Integrations and Diagnostics. Each finding says what is wrong,
//! why it matters, and what the user can do. Pure functions over the setup
//! report, so the wording rules can be tested without AppKit.
use crate::i18n::{Lang, current, t, tf};
use serde_json::Value;

#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct Finding {
    pub what: String,
    pub why: String,
    pub action: String,
}

impl Finding {
    pub(super) fn new(what: impl Into<String>, why: &str, action: &str) -> Self {
        Self {
            what: what.into(),
            why: why.into(),
            action: action.into(),
        }
    }
    /// The three parts as one paragraph.
    pub(super) fn text(&self) -> String {
        let sep = if current() == Lang::ZhTw { "" } else { " " };
        format!("{}{sep}{}{sep}{}", self.what, self.why, self.action)
    }
}

/// Hooks that the agent has not trusted yet. The total comes from the report,
/// never from a fixed number. Without a total, no hook is reported as untrusted.
pub(super) fn untrusted_hooks(row: &Value) -> bool {
    match (row["reviewed"].as_u64(), row["hookCount"].as_u64()) {
        (Some(trusted), Some(total)) => trusted < total,
        _ => false,
    }
}

/// The trust count as shown to the user, for example `9 of 11 hooks trusted`.
pub(super) fn trust_label(row: &Value) -> Option<String> {
    let trusted = row["reviewed"].as_u64()?;
    Some(match row["hookCount"].as_u64() {
        Some(total) => tf(
            "{trusted} of {total} hooks trusted",
            &[
                ("trusted", &trusted.to_string()),
                ("total", &total.to_string()),
            ],
        ),
        None => tf(
            "{trusted} hooks trusted",
            &[("trusted", &trusted.to_string())],
        ),
    })
}

/// The label and health of the build on one machine. A missing build is never "up to date".
pub(super) fn build_status(data: &Value) -> (&'static str, bool) {
    if data["installedBuild"]["sha256"].as_str().is_none()
        || data["availableBuild"]["sha256"].as_str().is_none()
    {
        return (t("Build unknown"), false);
    }
    if data["updateAvailable"] == true {
        return (t("Update available"), false);
    }
    (t("Up to date"), true)
}

/// Duplicate registration. Direct hooks and the plugin record the same event twice.
pub(super) fn direct_findings(data: &Value) -> Vec<Finding> {
    super::layout::AGENTS
        .into_iter()
        .flat_map(|name| profile_rows(data, name).iter().map(move |row| (name, row)))
        .filter(|(_, row)| row["direct"] == true)
        .map(|(name, row)| direct_finding(name, row))
        .collect()
}

fn direct_finding(name: &str, row: &Value) -> Finding {
    let profile = profile_name(row);
    if row["enabled"] == true {
        let action = if name == "claude" {
            t("Migrate Plugin in Details. Managed Claude settings hooks are backed up and removed.")
        } else {
            t("Remove the old direct Codex registrations in /hooks, then migrate in Details.")
        };
        return Finding::new(
            tf("{profile} records events twice.", &[("profile", &profile)]),
            t("Direct hooks and the plugin are both enabled."),
            action,
        );
    }
    Finding::new(
        tf("{profile} uses direct hooks.", &[("profile", &profile)]),
        t("The rc-troll plugin is not enabled for this profile."),
        t("Review the profile in Details before enabling the plugin."),
    )
}

/// Every finding for one agent's profiles, including those that only show in Details.
pub(super) fn profile_findings(data: &Value, name: &str) -> Vec<Finding> {
    let mut findings: Vec<Finding> = profile_rows(data, name)
        .iter()
        .flat_map(|row| row_findings(data, name, row))
        .collect();
    if data[name]["possibleMiss"] == true {
        findings.push(Finding::new(
            t("A transcript changed without a matching hook."),
            t("The plugin may not load in that session."),
            if name == "pi" {
                super::pi_reload()
            } else {
                t("Check that the plugin loads in that session, then run /reload-plugins there.")
            },
        ));
    }
    findings
}

fn row_findings(data: &Value, name: &str, row: &Value) -> Vec<Finding> {
    let profile = profile_name(row);
    if let Some(error) = row["error"].as_str() {
        return vec![Finding::new(
            tf("{profile} could not be read.", &[("profile", &profile)]),
            error,
            t("Check the profile folder and the agent command on this machine."),
        )];
    }
    if row["cacheMissing"] == true {
        return vec![Finding::new(
            tf(
                "The plugin files for {profile} are missing.",
                &[("profile", &profile)],
            ),
            t("The registered plugin cache is gone, so hooks cannot load."),
            t("Repair Plugin installs them again. Review any new hook request in the agent."),
        )];
    }
    if row["direct"] == true {
        return vec![direct_finding(name, row)];
    }
    let mut findings = Vec::new();
    if row["enabled"] != true {
        findings.push(Finding::new(
            tf(
                "The plugin is not enabled in {profile}.",
                &[("profile", &profile)],
            ),
            t("Hooks from rc-troll do not record events in this profile."),
            t("Open the profile in Details and choose the install action."),
        ));
    }
    if untrusted_hooks(row) {
        findings.push(Finding::new(
            tf(
                "{trust} in {profile}.",
                &[
                    ("trust", &trust_label(row).unwrap_or_default()),
                    ("profile", &profile),
                ],
            ),
            t("The agent runs only trusted hooks."),
            t("Open /hooks in that profile and review the pending hooks."),
        ));
    }
    if name == "codex" && row["reviewed"].is_null() && row["enabled"] == true {
        findings.push(Finding::new(
            tf(
                "Hook trust is unknown in {profile}.",
                &[("profile", &profile)],
            ),
            t("rc-troll could not read the hook review state."),
            t("Open /hooks in that profile to check the review state."),
        ));
    }
    findings.extend(migration_findings(data, name, &profile, row));
    findings
}

fn migration_findings(data: &Value, name: &str, profile: &str, row: &Value) -> Vec<Finding> {
    let mut findings = Vec::new();
    match row["migration"].as_str() {
        Some("ready") => findings.push(Finding::new(
            tf(
                "The replacement plugin is trusted in {profile}.",
                &[("profile", profile)],
            ),
            t("The previous plugin is still enabled."),
            t("Choose Finish Migration in Details after you review /hooks."),
        )),
        Some("awaiting-review") => findings.push(Finding::new(
            tf(
                "The replacement plugin is not trusted in {profile}.",
                &[("profile", profile)],
            ),
            t("Codex has not reviewed every new hook yet."),
            t("Review the new rc-troll hooks in /hooks, then check again."),
        )),
        _ => {}
    }
    if row["enabled"] == true && row["current"] == false && row["migration"].is_null() {
        let installed = row["version"].as_str().unwrap_or("unknown");
        let bundled = data["version"].as_str().unwrap_or("unknown");
        findings.push(Finding::new(
            tf(
                "The plugin in {profile} is not the bundled version.",
                &[("profile", profile)],
            ),
            &tf(
                "It is version {installed}. This app bundles version {bundled}.",
                &[("installed", installed), ("bundled", bundled)],
            ),
            if name == "pi" {
                t("Choose Repair in Diagnostics. Then start a new session, or run /reload in Pi.")
            } else {
                t("Update Plugin in Details, then run /reload-plugins or open a new session.")
            },
        ));
    }
    findings
}

/// Findings for the machine: components and compatibility files.
pub(super) fn machine_findings(data: &Value) -> Vec<Finding> {
    let mut findings = Vec::new();
    if data["sessionCheckFailed"] == true {
        findings.push(Finding::new(
            t("Session discovery failed on this machine."),
            t("rc-troll could not read tmux panes or transcripts."),
            t("Check tmux access and the machine configuration, then choose Check Again."),
        ));
    }
    if data["runtime"] != true {
        findings.push(Finding::new(
            t("The recorder is not current."),
            t("The private recorder is missing or differs from this app build."),
            t("Choose Repair Components."),
        ));
    }
    if data["marketplace"] != true {
        findings.push(Finding::new(
            t("The plugin marketplace files differ from this app."),
            t("The bundled plugin files are missing or changed."),
            t("Choose Repair Components."),
        ));
    }
    findings.extend(compatibility_findings(&data["compatibility"]));
    findings
}

fn compatibility_findings(compat: &Value) -> Vec<Finding> {
    let mut findings = Vec::new();
    if compat["processCheck"] == false {
        findings.push(Finding::new(
            t("The process check is unavailable."),
            t("rc-troll cannot tell whether older Codex clients still run."),
            t("Compatibility files stay in place. Check again later."),
        ));
    }
    match compat["cache"].as_str() {
        Some("missing") => findings.push(Finding::new(
            t("Earlier Codex files are missing."),
            t("Running Codex sessions may still need them."),
            t("Choose Repair Components to restore the verified copy."),
        )),
        Some("modified") => findings.push(Finding::new(
            t("The earlier Codex cache differs from the original."),
            t("Someone or something changed the retired files."),
            t("Check /hooks. Repair leaves modified files alone."),
        )),
        Some("retained") => findings.push(Finding::new(
            t("Earlier Codex files are kept for open clients."),
            t("Those clients still load them."),
            t("They can be archived after those clients exit."),
        )),
        _ => {}
    }
    if compat["terminalClients"].as_u64().unwrap_or_default() > 0 {
        findings.push(Finding::new(
            t("An older Mosh client is open."),
            t("It uses the previous paste handler."),
            t("Reconnect when convenient. Your tmux session stays open."),
        ));
    }
    findings
}

fn profile_rows<'a>(data: &'a Value, name: &str) -> &'a [Value] {
    data[name]["profiles"].as_array().map_or(&[], Vec::as_slice)
}

fn profile_name(row: &Value) -> String {
    row["profile"].as_str().unwrap_or(t("A profile")).to_owned()
}

/// Remove secrets from a diagnostic report before it leaves the app. The report is
/// built from status data and never holds transcript text. This pass is a second
/// line: it hides pairing links, tokens, codes, keys and sensitive variables.
pub(super) fn redact(text: &str) -> String {
    text.lines().map(redact_line).collect::<Vec<_>>().join("\n")
}

fn redact_line(line: &str) -> String {
    let mut words = Vec::new();
    let mut hide_next = false;
    for word in line.split(' ') {
        if hide_next && !word.is_empty() {
            words.push("[redacted]".to_owned());
            hide_next = false;
            continue;
        }
        hide_next = word.eq_ignore_ascii_case("bearer");
        words.push(redact_word(word));
    }
    words.join(" ")
}

const SECRET_NAMES: [&str; 6] = ["TOKEN", "SECRET", "KEY", "PASS", "AUTH", "COOKIE"];
const SECRET_PARAMETERS: [&str; 5] = ["token=", "code=", "ticket=", "secret=", "key="];

fn redact_word(word: &str) -> String {
    if word.contains("://pair") || word.starts_with("remote-come-troll:") {
        return "[pairing link]".into();
    }
    if let Some(at) = SECRET_PARAMETERS
        .iter()
        .filter_map(|p| word.to_ascii_lowercase().find(p).map(|i| i + p.len()))
        .min()
    {
        return format!("{}[redacted]", &word[..at]);
    }
    if let Some((name, _)) = word.split_once('=')
        && SECRET_NAMES
            .iter()
            .any(|secret| name.to_ascii_uppercase().contains(secret))
    {
        return format!("{name}=[redacted]");
    }
    if long_secret_run(word) {
        return "[redacted]".into();
    }
    word.to_owned()
}

/// A key, token or digest: 16 or more hex digits, or 32 or more URL-safe characters.
fn long_secret_run(word: &str) -> bool {
    let run = |accept: fn(u8) -> bool, length: usize| {
        word.as_bytes()
            .split(|b| !accept(*b))
            .any(|part| part.len() >= length)
    };
    run(|b| b.is_ascii_hexdigit(), 16)
        || run(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_', 32)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn hook_trust_uses_the_reported_total_and_never_a_fixed_ten() {
        assert!(untrusted_hooks(&json!({"reviewed":9,"hookCount":11})));
        assert!(!untrusted_hooks(&json!({"reviewed":11,"hookCount":11})));
        assert!(!untrusted_hooks(&json!({"reviewed":9})));
        assert_eq!(
            trust_label(&json!({"reviewed":9,"hookCount":11})).as_deref(),
            Some("9 of 11 hooks trusted")
        );
        assert_eq!(
            trust_label(&json!({"reviewed":3})).as_deref(),
            Some("3 hooks trusted")
        );
    }

    #[test]
    fn a_missing_build_is_never_reported_as_up_to_date() {
        let installed_unknown = json!({"availableBuild":{"sha256":"abc"},"updateAvailable":false});
        assert_eq!(build_status(&installed_unknown), ("Build unknown", false));
        let available_unknown = json!({"installedBuild":{"sha256":"abc"}});
        assert_eq!(build_status(&available_unknown), ("Build unknown", false));
        let known = json!({"installedBuild":{"sha256":"abc"},"availableBuild":{"sha256":"abc"},"updateAvailable":false});
        assert_eq!(build_status(&known), ("Up to date", true));
    }

    #[test]
    fn every_finding_names_what_why_and_action() {
        let data = json!({
            "claude": {"available": true, "profiles": [
                {"profile": ".claude", "enabled": true, "direct": true},
                {"profile": ".claude-lab", "enabled": false, "cacheMissing": true}
            ]},
            "version": "0.2.0"
        });
        let findings = profile_findings(&data, "claude");
        assert_eq!(findings.len(), 2, "{findings:?}");
        for finding in &findings {
            assert!(
                !finding.what.is_empty() && !finding.why.is_empty() && !finding.action.is_empty()
            );
        }
    }

    #[test]
    fn a_profile_with_several_problems_shows_each_of_them() {
        let data = json!({"codex": {"profiles": [
            {"profile": ".codex", "enabled": true, "reviewed": 9, "hookCount": 11, "current": false, "version": "0.1.0"}
        ]}, "version": "0.2.0"});
        let findings = profile_findings(&data, "codex");
        assert_eq!(findings.len(), 2, "{findings:?}");
        assert!(findings[0].what.contains("9 of 11"));
        assert!(findings[1].why.contains("0.1.0"));
    }

    #[test]
    fn an_idle_agent_produces_no_finding() {
        let data = json!({"claude": {"available": true, "profiles": [
            {"profile": ".claude", "enabled": true, "current": true, "reviewed": null}
        ]}, "events": {}, "runtime": true, "marketplace": true});
        assert!(profile_findings(&data, "claude").is_empty());
        assert!(machine_findings(&data).is_empty());
    }

    #[test]
    fn direct_findings_cover_every_duplicate_not_only_the_first() {
        let data = json!({
            "claude": {"profiles": [{"profile": ".claude-lab", "enabled": true, "direct": true}]},
            "codex": {"profiles": [{"profile": ".codex", "enabled": false, "direct": true}]}
        });
        let findings = direct_findings(&data);
        assert_eq!(findings.len(), 2);
        assert!(findings[0].what.contains(".claude-lab"));
        assert!(findings[1].what.contains(".codex"));
    }

    #[test]
    fn machine_findings_list_each_problem() {
        let data = json!({
            "sessionCheckFailed": true,
            "runtime": false,
            "marketplace": true,
            "compatibility": {"cache": "missing", "terminalClients": 1}
        });
        assert_eq!(machine_findings(&data).len(), 4);
    }

    #[test]
    fn a_diagnostic_report_hides_secrets_and_keeps_status() {
        let key = "a1b2c3d4e5f60718a1b2c3d4e5f60718a1b2c3d4e5f60718a1b2c3d4e5f60718";
        let report = format!(
            "Server: running at 127.0.0.1:8787\nDevice {key} connected\nLink remote-come-troll://pair?v=3&code=XYZ\nOpen http://127.0.0.1:8787/#token=abc123\nRC_TROLL_TOKEN=s3cr3t HOME=/Users/me\nAuthorization: Bearer tok3n\nCode code=4711 expires\nBuild v0.2.1 (9afa4f39)"
        );
        let clean = redact(&report);
        for secret in [key, "XYZ", "abc123", "s3cr3t", "tok3n", "4711"] {
            assert!(!clean.contains(secret), "{secret} leaked: {clean}");
        }
        for kept in [
            "Server: running at 127.0.0.1:8787",
            "HOME=/Users/me",
            "Build v0.2.1 (9afa4f39)",
            "[pairing link]",
        ] {
            assert!(clean.contains(kept), "{kept} missing: {clean}");
        }
    }
}
