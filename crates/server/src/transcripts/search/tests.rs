use super::*;
use crate::{
    Discovery,
    config::{Config, RemoteConfig},
    web::{router, tests::test_app},
};
use axum::{body::Body, http::Request};
use std::{path::Path, sync::Arc, time::Instant};
use tower::util::ServiceExt;

fn claude(role: &str, content: Value) -> Value {
    json!({"type":role,"timestamp":"2099-01-01T10:00:00Z","message":{"role":role,"content":content}})
}
fn text(text: &str) -> Value {
    json!([{"type":"text","text":text}])
}
fn lines(records: &[Value]) -> String {
    records.iter().map(|record| format!("{record}\n")).collect()
}
fn session(path: &Path, runtime: &str) -> Session {
    Session {
        session_id: "find".into(),
        host: "Local".into(),
        runtime: runtime.into(),
        transcript_path: path.to_string_lossy().into_owned(),
        ..Session::default()
    }
}
async fn open(store: &Store, session: &Session) -> Value {
    let quiet = Duration::ZERO;
    store
        .snapshot(session, 0, 0, false, quiet, true)
        .await
        .unwrap()
}
fn list(value: &Value) -> &[Value] {
    value.as_array().unwrap()
}
fn found(text: &str, query: &str) -> Option<String> {
    let query = Query::new(query).unwrap();
    query.find(text).map(|place| text[place].to_owned())
}

#[test]
fn a_match_ignores_case_and_line_breaks_and_names_the_original_text() {
    for (text, query, expected) in [
        ("Keep the OLD name", "old NAME", Some("OLD name")),
        ("one\n\n  two", "one two", Some("one\n\n  two")),
        ("我們決定保留舊的資料表", "保留舊的", Some("保留舊的")),
        ("ÉCOLE", "école", Some("ÉCOLE")),
        // The lower case of this letter has more bytes than the letter.
        ("İİ then Bob", "bob", Some("Bob")),
        ("a.b", "a*b", None),
        ("nothing", "other", None),
    ] {
        assert_eq!(found(text, query).as_deref(), expected, "{text} {query}");
    }
}

#[test]
fn a_query_has_a_length_limit_and_needs_text() {
    for bad in ["", "  \n ", &"x".repeat(QUERY_CHARS + 1)] {
        let error = Query::new(bad).err().unwrap();
        assert_eq!((error.status, error.code.as_str()), (400, "query"));
    }
    assert!(Query::new(&"決".repeat(QUERY_CHARS)).is_ok());
}

#[test]
fn a_snippet_cuts_long_text_on_characters_and_keeps_markup_as_text() {
    let long = format!("{}<b>needle</b>\n{}", "前".repeat(300), "後".repeat(300));
    let place = Query::new("NEEDLE").unwrap().find(&long).unwrap();
    let shown = snippet(&long, &place);
    assert_eq!(shown["match"], "needle");
    let before = shown["before"].as_str().unwrap();
    assert!(
        before.starts_with('…') && before.ends_with("前<b>"),
        "{before}"
    );
    assert_eq!(before.chars().count(), SNIPPET_BEFORE + 1);
    let after = shown["after"].as_str().unwrap();
    assert!(
        after.starts_with("</b> 後") && after.ends_with('…'),
        "{after}"
    );
}

#[tokio::test]
async fn only_the_words_of_the_user_and_the_agent_are_searched_newest_first() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("t.jsonl");
    let call =
        json!([{"type":"tool_use","id":"1","name":"Bash","input":{"command":"grep needle"}}]);
    let output = json!([{"type":"tool_result","tool_use_id":"1","content":"needle in output"}]);
    let records = [
        claude("user", text("First needle")),
        claude("assistant", call),
        claude("user", output),
        claude(
            "user",
            text("Hello<system-reminder>needle</system-reminder>"),
        ),
        claude(
            "user",
            text("<teammate-message teammate_id=\"a\">needle</teammate-message>"),
        ),
        claude("assistant", text("The Needle again")),
    ];
    std::fs::write(&path, lines(&records)).unwrap();
    let found = Store::default()
        .search(&session(&path, "claude"), "needle", "")
        .await
        .unwrap();
    assert_eq!(
        (&found["total"], &found["complete"]),
        (&json!(2), &json!(true))
    );
    let results = list(&found["results"]);
    assert_eq!(
        (&results[0]["role"], &results[1]["role"]),
        (&json!("assistant"), &json!("user"))
    );
    assert_eq!(results[0]["match"], "Needle");
    assert_eq!(results[1]["before"], "First ");
    assert_eq!(results[1]["ts"], "2099-01-01T10:00:00Z");
}

#[tokio::test]
async fn a_compaction_summary_is_found_and_says_what_it_is() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("t.jsonl");
    let mut summary = claude("user", json!("It quotes <teammate-message> and the needle"));
    summary["isCompactSummary"] = true.into();
    std::fs::write(&path, lines(&[summary, claude("user", text("needle"))])).unwrap();
    let found = Store::default()
        .search(&session(&path, "claude"), "needle", "")
        .await
        .unwrap();
    let kinds = [&found["results"][0]["kind"], &found["results"][1]["kind"]];
    assert_eq!(kinds, [&json!("text"), &json!("compact")]);
}

/// A tool near the end of the window gets its state from the live timeline, like an earlier page.
#[tokio::test]
async fn a_jump_does_not_show_a_lost_tool_as_running() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("t.jsonl");
    let call = |id: &str| {
        claude(
            "assistant",
            json!([{"type":"tool_use","id":id,"name":"Bash","input":{"command":"ls"}}]),
        )
    };
    let result = claude(
        "user",
        json!([{"type":"tool_result","tool_use_id":"late","content":"ok"}]),
    );
    let mut records = vec![claude("user", text("needle")), call("late")];
    records.extend((0..1_000).map(|index| record("claude", index)));
    records.push(result);
    std::fs::write(&path, lines(&records)).unwrap();
    let (store, session) = (Store::default(), session(&path, "claude"));
    let near = store.around(&session, 1).await.unwrap();
    assert_eq!(near["messages"][1]["tool"]["status"], "unknown");
}

#[tokio::test]
async fn the_result_list_is_capped_at_the_newest_and_counts_the_rest() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("t.jsonl");
    let records: Vec<_> = (0..900)
        .map(|index| claude("user", text(&format!("needle {index}"))))
        .collect();
    std::fs::write(&path, lines(&records)).unwrap();
    let store = Store::default();
    let found = store
        .search(&session(&path, "claude"), "needle", "")
        .await
        .unwrap();
    assert_eq!(found["total"], 900);
    let results = list(&found["results"]);
    assert_eq!(results.len(), RESULTS);
    assert_eq!(results[0]["after"], " 899");
    assert_eq!(results[RESULTS - 1]["after"], " 850");
}

fn record(runtime: &str, index: usize) -> Value {
    let text = if index == 30 {
        "The decision: keep it".into()
    } else {
        format!("m{index}")
    };
    let time = "2099-01-01T10:00:00Z";
    match runtime {
        "claude" => claude("user", json!(text)),
        "codex" => {
            json!({"type":"response_item","timestamp":time,"payload":{"type":"message","role":"user","content":[{"type":"input_text","text":text}]}})
        }
        _ => {
            json!({"type":"message","timestamp":time,"message":{"role":"user","content":[{"type":"text","text":text}]}})
        }
    }
}

#[tokio::test]
async fn a_jump_loads_the_messages_around_a_far_result_for_every_agent() {
    for runtime in ["claude", "codex", "pi"] {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("t.jsonl");
        let records: Vec<_> = (0..1_200).map(|index| record(runtime, index)).collect();
        std::fs::write(&path, lines(&records)).unwrap();
        let (store, session) = (Store::default(), session(&path, runtime));
        let live = open(&store, &session).await;
        assert_eq!(live["nextSeq"], 1_200, "{runtime}");
        let found = store.search(&session, "DECISION", "").await.unwrap();
        let seq = found["results"][0]["seq"].as_i64().unwrap();
        assert_eq!(seq, 31, "{runtime}");
        assert!(seq < live["earliestSeq"].as_i64().unwrap());

        let near = store.around(&session, seq).await.unwrap();
        let messages = list(&near["messages"]);
        assert_eq!(messages.len(), AROUND_BEFORE + 1 + AROUND_AFTER);
        for message in messages {
            let seq = message["seq"].as_i64().unwrap();
            let expected = record(runtime, seq as usize - 1).to_string();
            assert!(
                expected.contains(message["text"].as_str().unwrap()),
                "{message}"
            );
        }
        assert_eq!(
            (&near["earliestSeq"], &near["hasEarlier"]),
            (&json!(11), &json!(true))
        );

        // The normal paging goes on from the top of the jump.
        let page = store.earlier(&session, 11, 50).await.unwrap();
        assert_eq!(list(&page["messages"]).len(), 10);
        assert_eq!(
            (&page["earliestSeq"], &page["hasEarlier"]),
            (&json!(1), &json!(false))
        );

        // The next window starts inside the last one, and the last one stops at the end.
        let next = store.around(&session, 71).await.unwrap();
        assert_eq!(next["messages"][60]["text"], "m110");
        let end = store.around(&session, 1_190).await.unwrap();
        let end = list(&end["messages"]);
        assert_eq!(end.last().unwrap()["seq"], 1_200);
    }
}

#[tokio::test]
async fn a_jump_shows_the_result_of_a_tool_call_after_the_message() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("t.jsonl");
    let mut records = vec![claude("user", text("needle"))];
    records.push(claude("assistant", json!([{"type":"text","text":"Look"},{"type":"tool_use","id":"1","name":"Bash","input":{"command":"ls"}}])));
    records.push(claude(
        "user",
        json!([{"type":"tool_result","tool_use_id":"1","content":"done"}]),
    ));
    std::fs::write(&path, lines(&records)).unwrap();
    let (store, session) = (Store::default(), session(&path, "claude"));
    let near = store.around(&session, 1).await;
    assert_eq!(near.unwrap()["messages"][2]["tool"]["status"], "ok");
    // The second message of one record is a place of its own.
    let near = store.around(&session, 3).await.unwrap();
    assert_eq!(near["messages"][2]["seq"], 3);
    let error = store.around(&session, 99).await.unwrap_err();
    assert_eq!((error.status, error.code.as_str()), (409, "moved"));
}

/// A remote timeline starts near the end of the file, with numbers of its own.
#[tokio::test]
async fn a_result_before_the_start_of_the_live_timeline_gets_a_number_below_it() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("t.jsonl");
    let records: Vec<_> = (0..500).map(|index| record("claude", index)).collect();
    let body = lines(&records);
    std::fs::write(&path, &body).unwrap();
    let (store, session) = (Store::default(), session(&path, "claude"));
    open(&store, &session).await;
    {
        let (entry, _) = store.tailer(&session).unwrap();
        let mut tailer = entry.lock().await;
        tailer.reset();
        let start = lines(&records[..400]).len() - 3;
        tailer.timeline.next = 5_000_000;
        tailer.timeline.skipping = true;
        tailer
            .timeline
            .feed(&body.as_bytes()[start..], start as u64);
        tailer.offset = body.len() as u64;
    }
    let live = store.search(&session, "m450", "").await.unwrap();
    assert_eq!(live["results"][0]["seq"], 5_000_050);
    let far = store.search(&session, "decision", "").await.unwrap();
    let seq = far["results"][0]["seq"].as_i64().unwrap();
    assert_eq!(seq, 5_000_000 - 370);
    let near = store.around(&session, seq).await.unwrap();
    assert_eq!(near["messages"][AROUND_BEFORE]["seq"], seq);
    assert_eq!(
        near["messages"][AROUND_BEFORE]["text"],
        "The decision: keep it"
    );
}

#[tokio::test]
async fn a_newer_search_of_the_same_page_ends_the_older_and_the_live_view_goes_on() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("t.jsonl");
    std::fs::write(&path, lines(&[claude("user", text("needle"))])).unwrap();
    let (store, session) = (Arc::new(Store::default()), session(&path, "claude"));
    let search = |reader: &'static str| {
        let (store, session) = (store.clone(), session.clone());
        tokio::spawn(async move { store.search(&session, "needle", reader).await })
    };
    let waiting = async |count: usize| {
        while store.searches.started.load(Ordering::Relaxed) < count as u64 {
            tokio::task::yield_now().await;
        }
    };
    let slots = store
        .searches
        .slots
        .acquire_many(SCANS as u32)
        .await
        .unwrap();
    let old = search("page");
    waiting(1).await;
    let phone = search("phone");
    waiting(2).await;
    let new = search("page");
    waiting(3).await;
    assert_eq!(open(&store, &session).await["nextSeq"], 1);
    drop(slots);
    assert_eq!(old.await.unwrap().unwrap_err().code, "superseded");
    assert_eq!(new.await.unwrap().unwrap()["total"], 1);
    assert_eq!(phone.await.unwrap().unwrap()["total"], 1);
    assert!(store.searches.newest.lock().unwrap().is_empty());

    // A dropped request leaves nothing behind.
    let slots = store
        .searches
        .slots
        .acquire_many(SCANS as u32)
        .await
        .unwrap();
    let gone = search("page");
    waiting(4).await;
    gone.abort();
    assert!(gone.await.unwrap_err().is_cancelled());
    drop(slots);
    assert!(store.searches.newest.lock().unwrap().is_empty());
}

#[tokio::test]
async fn an_offline_host_is_not_asked() {
    let dir = tempfile::tempdir().unwrap();
    let away = Session {
        connection: "offline".into(),
        ..session(&dir.path().join("t.jsonl"), "claude")
    };
    let store = Store::default();
    let search = store.search(&away, "needle", "").await.unwrap_err();
    let jump = store.around(&away, 1).await.unwrap_err();
    assert_eq!(
        (search.code.as_str(), jump.code.as_str()),
        ("offline", "offline")
    );
}

#[tokio::test]
async fn the_route_has_the_rules_of_the_other_reads() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("t.jsonl");
    std::fs::write(&path, lines(&[claude("user", text("needle"))])).unwrap();
    let mut config = Config::default();
    config.agents.state_dir = dir.path().into();
    for name in ["office", "lab"] {
        config.remote.push(RemoteConfig {
            name: name.into(),
            ssh: "unused".into(),
            ..Default::default()
        });
    }
    let row = |host: &str| Session {
        session_id: "dup".into(),
        host: host.into(),
        pane_id: "%1".into(),
        agent_pid: 4242,
        ..session(&path, "claude")
    };
    let discovery = Discovery::open(config.clone(), true);
    let local = vec![row("Local")];
    let office = vec![row("office")];
    discovery.seed(local, &[("office", office)]).await;
    let trust = Arc::new(crate::auth::Trust::open(dir.path()).unwrap());
    let owner = trust.owner_fragment().to_owned();
    let mut next = trust.snapshot();
    let phone = next.grant(&"d".repeat(64));
    trust.commit(next).unwrap();
    let app = test_app(&config, discovery, trust.clone());
    let call = async |token: &str, query: &str| {
        let request = Request::builder()
            .uri(format!("/api/sessions/{query}"))
            .header("host", "127.0.0.1:8788")
            .header("authorization", format!("Bearer {token}"))
            .body(Body::empty())
            .unwrap();
        let reply = router(app.clone()).oneshot(request).await.unwrap();
        let status = reply.status().as_u16();
        let bytes = axum::body::to_bytes(reply.into_body(), 1 << 20).await;
        let value: Value = serde_json::from_slice(&bytes.unwrap()).unwrap_or_default();
        (status, value)
    };
    for token in [&owner, &phone] {
        let (status, found) = call(token, "dup/search?host=Local&q=needle").await;
        assert_eq!((status, &found["total"]), (200, &json!(1)), "{found}");
        let (status, near) = call(token, "dup/search/around?host=Local&seq=1").await;
        assert_eq!((status, &near["seq"]), (200, &json!(1)), "{near}");
    }
    for (token, query, status, code) in [
        ("wrong", "dup/search?host=Local&q=needle", 401, None),
        (
            trust.agent_token(),
            "dup/search?host=Local&q=needle",
            401,
            None,
        ),
        (&owner, "dup/search?q=needle", 409, Some("host")),
        (&owner, "dup/search/around?seq=1", 409, Some("host")),
        (&owner, "dup/search?host=lab&q=needle", 409, Some("stale")),
        (&owner, "dup/search?host=Local&q=%20", 400, Some("query")),
    ] {
        let (got, error) = call(token, query).await;
        assert_eq!(got, status, "{query} {error}");
        if code.is_some() {
            assert_eq!(error["code"].as_str(), code, "{query}");
        }
    }
}

/// Run by hand for the numbers:
/// `cargo test --release -p rc-troll-server -- --ignored --nocapture a_search_of_50_mb`
#[tokio::test]
#[ignore = "a measurement, not a check"]
async fn a_search_of_50_mb() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("t.jsonl");
    let (said, output) = (
        "Some words of an answer. ".repeat(40),
        "a line of output\n".repeat(700),
    );
    let mut body = String::new();
    let mut index = 0;
    while body.len() < 50_000_000 {
        let id = index.to_string();
        let call = json!([{"type":"text","text":said},{"type":"tool_use","id":id,"name":"Bash","input":{"command":"ls"}}]);
        let result = json!([{"type":"tool_result","tool_use_id":id,"content":output}]);
        let question = if index == 5 {
            "The decision 決定".into()
        } else {
            format!("Question {index}")
        };
        body += &lines(&[
            claude("user", text(&question)),
            claude("assistant", call),
            claude("user", result),
        ]);
        index += 1;
    }
    std::fs::write(&path, &body).unwrap();
    let size = body.len();
    drop(body);
    let (store, session) = (Store::default(), session(&path, "claude"));
    let peak = || {
        // SAFETY: getrusage fills the whole struct that it gets.
        let usage = unsafe {
            let mut usage: libc::rusage = std::mem::zeroed();
            libc::getrusage(libc::RUSAGE_SELF, &mut usage);
            usage
        };
        usage.ru_maxrss as usize
            / if cfg!(target_os = "macos") {
                1 << 20
            } else {
                1 << 10
            }
    };
    let started = Instant::now();
    open(&store, &session).await;
    println!(
        "{size} bytes, {} messages. First view {:?}, peak {} MB",
        index * 3,
        started.elapsed(),
        peak()
    );
    for query in ["decision", "決定", "words", "absent"] {
        let started = Instant::now();
        let found = store.search(&session, query, "").await.unwrap();
        println!(
            "{query}: {} in {:?}, peak {} MB",
            found["total"],
            started.elapsed(),
            peak()
        );
    }
    let seq = store.search(&session, "決定", "").await.unwrap()["results"][0]["seq"].as_i64();
    let started = Instant::now();
    store.around(&session, seq.unwrap()).await.unwrap();
    println!("jump in {:?}", started.elapsed());
}
