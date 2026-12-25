//! Reads transcripts and screens of the real clients and prints what the adapters see.
//!
//!     RC_TROLL_CAPTURED=FOLDER cargo test -p rc-troll-agents --test captured -- --ignored --nocapture
//!
//! `claude*.jsonl` and `codex*.jsonl` are transcripts. `views.jsonl` has one screen per line:
//! `case`, `agent`, `holds` (the truth), `x`, `y`, `scrolled` and `rows`.
use rc_troll_agents::{find, timeline::Timeline};
use rc_troll_core::l1_entities::{
    envelope::TaskId,
    input_box::{Draft, View},
};
use serde_json::Value;
use std::{path::Path, time::Instant};

const CHUNK: usize = 128 * 1024;

fn transcript(path: &Path, agent: &str) {
    let data = std::fs::read(path).unwrap();
    let mut timeline = Timeline::new(find(agent).unwrap(), String::new());
    let start = Instant::now();
    for (number, chunk) in data.chunks(CHUNK).enumerate() {
        timeline.feed(chunk, (number * CHUNK) as u64);
    }
    let time = start.elapsed();
    let turns = &timeline.turns;
    println!(
        "{}: {} bytes in {time:?}, running {}, step {}, rights {:?}, title {:?}",
        path.file_name().unwrap().display(),
        data.len(),
        turns.is_running(),
        turns.step(),
        turns.rights,
        timeline.title,
    );
    for course in (1..10).filter_map(|number| turns.find(&TaskId::from_number(number))) {
        println!("    {course:?}");
    }
    for message in timeline.messages.iter().filter(|m| m["role"] == "user") {
        let text: String = message["text"].to_string().chars().take(60).collect();
        println!("    user {text} from {}", message["from"]);
    }
}

fn view(record: &Value) -> bool {
    let number = |key: &str| record[key].as_u64().unwrap() as usize;
    let rows = record["rows"].as_array().unwrap();
    let view = View {
        rows: rows.iter().map(|r| r.as_str().unwrap().into()).collect(),
        cursor: (number("x"), number("y")),
        scrolled: record["scrolled"] == true,
    };
    let agent = find(record["agent"].as_str().unwrap()).unwrap();
    let draft = agent.draft(&view);
    let wrong = draft == Draft::Empty && record["holds"] != "nothing";
    println!(
        "{} {:?} holds {} for {}, rights {:?}",
        if wrong { "WRONG" } else { "ok" },
        draft,
        record["holds"],
        record["case"],
        agent.shown_rights(&view),
    );
    wrong
}

#[test]
#[ignore = "needs a folder with transcripts and screens of the real clients"]
fn captured_files_are_read() {
    let folder = std::env::var("RC_TROLL_CAPTURED").expect("RC_TROLL_CAPTURED names a folder");
    let entries = std::fs::read_dir(&folder).unwrap();
    let mut paths: Vec<_> = entries.map(|entry| entry.unwrap().path()).collect();
    paths.sort();
    for path in &paths {
        let name = path.file_name().unwrap().to_string_lossy();
        if let Some(agent) = ["claude", "codex"]
            .into_iter()
            .find(|a| name.starts_with(a))
        {
            transcript(path, agent);
        }
    }
    let views = std::fs::read_to_string(Path::new(&folder).join("views.jsonl")).unwrap_or_default();
    let wrong = views
        .lines()
        .filter(|line| view(&serde_json::from_str(line).unwrap()))
        .count();
    println!("{} screens, {wrong} wrong", views.lines().count());
}
