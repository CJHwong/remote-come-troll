use super::*;
use std::os::unix::fs::PermissionsExt;

fn target() -> Target {
    Target {
        host: "Local".into(),
        runtime: "claude".into(),
        id: "test".into(),
    }
}
fn row() -> Session {
    Session {
        host: "Local".into(),
        runtime: "claude".into(),
        session_id: "test".into(),
        transcript_path: "test.jsonl".into(),
        status: "idle".into(),
        updated_at: Some(DAY),
        connection: "connected".into(),
        ..Session::default()
    }
}
#[test]
fn waits_for_idle_and_a_unique_matching_identity() {
    let time = DAY + 20 * MINUTE;
    let t = target();
    assert_eq!(t.incident(&[row()], time - 1), None);
    assert_eq!(t.incident(&[row()], time), Some(DAY));
    for other in [
        Session {
            host: "lab".into(),
            ..row()
        },
        Session {
            runtime: "codex".into(),
            ..row()
        },
        Session {
            status: "busy".into(),
            ..row()
        },
        Session {
            connection: "offline".into(),
            ..row()
        },
        Session {
            needs_input: true,
            ..row()
        },
        Session {
            updated_at: None,
            ..row()
        },
    ] {
        assert_eq!(t.incident(&[other], time), None);
    }
    assert_eq!(t.incident(&[row(), row()], time), None);
}

#[test]
fn stale_results_cannot_cross_a_stop_restart_or_deadline() {
    let mut preview = Preview::default();
    assert!(preview.run.is_none());
    preview.run = Some(Run {
        id: 1,
        until: DAY,
        targets: vec![target()],
    });
    assert!(preview.current(1, DAY - 1));
    assert!(!preview.current(1, DAY));
    preview.stop();
    assert!(!preview.current(1, DAY - 1));
    preview.run = Some(Run {
        id: 2,
        until: DAY,
        targets: vec![target()],
    });
    assert!(!preview.current(1, DAY - 1));
}

#[test]
fn report_is_private_and_limits_survive_restarts() {
    let root = tempfile::tempdir().unwrap();
    let mut p = Preview::default();
    p.open(root.path(), DAY).unwrap();
    assert!(p.eligible(&target(), 1, DAY));
    for i in 1..=3 {
        p.entries.push(Entry {
            target: target(),
            activity: i,
            at: DAY + i,
            decision: "checked".into(),
            question: String::new(),
            evidence: String::new(),
            resumed: None,
            feedback: None,
        });
    }
    p.save().unwrap();
    assert_eq!(
        root.path()
            .join(REPORT)
            .metadata()
            .unwrap()
            .permissions()
            .mode()
            & 0o077,
        0
    );
    let mut p = Preview::default();
    p.open(root.path(), DAY + 4).unwrap();
    assert!(p.run.is_none());
    assert!(!p.eligible(&target(), 4, DAY + 4));
    assert!(p.eligible(&target(), 4, 2 * DAY + 4));
    assert!(!p.eligible(&target(), 3, 2 * DAY + 4));
    p.progress(
        &[Session {
            updated_at: Some(DAY + 7),
            ..row()
        }],
        DAY + 8,
    )
    .unwrap();
    assert_eq!(p.entries[0].resumed, Some(DAY + 7));
    p.open(root.path(), 9 * DAY).unwrap();
    assert!(p.entries.is_empty());
}

#[test]
fn rejects_device_access_and_delivery_actions() {
    let ctx = Context {
        role: Role::Device,
        request_id: 1,
        device: None,
    };
    assert_eq!(owner(ctx).unwrap_err().status, 403);
    assert!(
        owner(Context {
            role: Role::Owner,
            ..ctx
        })
        .is_ok()
    );
    assert!(serde_json::from_value::<Change>(json!({"action":"send"})).is_err());
    assert!(
        serde_json::from_value::<Change>(
            json!({"action":"start","targets":[],"until":100,"deliver":true})
        )
        .is_err()
    );
}
