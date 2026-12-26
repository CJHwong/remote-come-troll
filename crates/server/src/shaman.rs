//! Owner-only previews. A run lives only in this server. Its report survives a restart.
//! No terminal, notification or agent messaging handle is passed to the model.
mod model;

use crate::{
    auth::{Context, Role},
    discovery::{Lookup, Scope, Session, select_row},
    error::{ApiError, Result},
    web::App,
};
use axum::{Extension, Json, extract::State};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::{
    io,
    path::{Path, PathBuf},
    sync::Arc,
    time::{Duration, SystemTime, UNIX_EPOCH},
};
use tokio::task::AbortHandle;

const MINUTE: i64 = 60_000;
const DAY: i64 = 1440 * MINUTE;
const REPORT: &str = "shaman-report.json";
fn now() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_millis() as i64
}

#[derive(Clone, Deserialize, Serialize, Debug, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub(crate) struct Target {
    host: String,
    runtime: String,
    id: String,
}
impl Target {
    fn find<'a>(&self, rows: &'a [Session]) -> Option<&'a Session> {
        select_row(rows, &self.id, Some(&self.host)).filter(|s| {
            s.host == self.host
                && s.runtime == self.runtime
                && s.connection == "connected"
                && !s.transcript_path.is_empty()
        })
    }
    async fn still_idle(&self, rt: &crate::web::Runtime, at: i64) -> bool {
        let Ok(Lookup::Found(row)) = rt
            .discovery
            .look_now(&self.id, &self.host, Scope::Tmux)
            .await
        else {
            return false;
        };
        self.incident(std::slice::from_ref(row.as_ref()), now()) == Some(at)
    }
    fn incident(&self, rows: &[Session], time: i64) -> Option<i64> {
        let row = self.find(rows)?;
        let at = row.activity_ms()?;
        (row.status == "idle" && !row.needs_input && at > 0 && at <= time - 20 * MINUTE)
            .then_some(at)
    }
}

#[derive(Serialize, Deserialize)]
struct Entry {
    target: Target,
    activity: i64,
    at: i64,
    decision: String,
    question: String,
    evidence: String,
    resumed: Option<i64>,
    feedback: Option<String>,
}

#[derive(Clone, Serialize)]
struct Run {
    #[serde(skip)]
    id: u64,
    until: i64,
    targets: Vec<Target>,
}

#[derive(Default)]
pub(crate) struct Preview {
    folder: PathBuf,
    run: Option<Run>,
    worker: Option<AbortHandle>,
    entries: Vec<Entry>,
    warning: Option<&'static str>,
}
impl Preview {
    fn stop(&mut self) {
        if let Some(worker) = self.worker.take() {
            worker.abort();
        }
        self.run = None;
    }
    fn current(&self, id: u64, time: i64) -> bool {
        self.run
            .as_ref()
            .is_some_and(|r| r.id == id && time < r.until)
    }
    fn open(&mut self, folder: &Path, time: i64) -> Result<()> {
        if self.folder != folder {
            self.stop();
            let entries: Vec<Entry> = match crate::private_file(&folder.join(REPORT)) {
                Ok(text) => serde_json::from_str(&text).map_err(|_| storage())?,
                Err(e) if e.kind() == io::ErrorKind::NotFound => vec![],
                Err(_) => return Err(storage()),
            };
            self.folder = folder.to_owned();
            self.entries = entries;
            self.warning = None;
        }
        if self.run.as_ref().is_some_and(|r| time >= r.until)
            || self.worker.as_ref().is_some_and(|w| w.is_finished())
        {
            self.stop();
        }
        self.entries.retain(|e| e.at >= time - 7 * DAY);
        Ok(())
    }
    fn save(&self) -> Result<()> {
        let file = tempfile::NamedTempFile::new_in(&self.folder).map_err(|_| storage())?;
        serde_json::to_writer(&file, &self.entries).map_err(|_| storage())?;
        file.persist(self.folder.join(REPORT))
            .map_err(|_| storage())?;
        Ok(())
    }
    fn view(&self) -> Json<Value> {
        Json(json!({"run":self.run, "entries":self.entries,"warning":self.warning}))
    }
    fn eligible(&self, target: &Target, at: i64, time: i64) -> bool {
        let mut count = 0;
        for e in self.entries.iter().filter(|e| &e.target == target) {
            if e.activity == at {
                return false;
            }
            if e.at > time - DAY {
                count += 1;
            }
        }
        count < 3
    }
    fn progress(&mut self, rows: &[Session], time: i64) -> Result<()> {
        let mut changed = false;
        for e in &mut self.entries {
            if e.resumed.is_none()
                && let Some(at) = e.target.find(rows).and_then(Session::activity_ms)
                && at > e.at
                && at <= time
            {
                e.resumed = Some(at);
                changed = true;
            }
        }
        if changed {
            self.save()?;
        }
        Ok(())
    }
}

fn owner(ctx: Context) -> Result<()> {
    if ctx.role != Role::Owner {
        return Err(ApiError::new(
            403,
            "owner",
            "Only the owner can use Shaman preview.",
        ));
    }
    Ok(())
}
fn storage() -> ApiError {
    ApiError::new(
        500,
        "report",
        "Cannot read or save the private Shaman report.",
    )
}
fn invalid() -> ApiError {
    ApiError::new(
        400,
        "shaman",
        "Check the sessions, stop time or feedback and try again.",
    )
}

pub(crate) async fn status(
    State(app): State<Arc<App>>,
    Extension(ctx): Extension<Context>,
) -> Result<Json<Value>> {
    owner(ctx)?;
    let rt = app.runtime.borrow().clone();
    let rows = rt.discovery.console_view().await;
    let mut preview = app.shaman.lock().await;
    preview.open(&rt.config.agents.state_dir, now())?;
    preview.progress(&rows, now())?;
    let Json(mut body) = preview.view();
    body["available"] = Value::Array(
        rows.iter()
            .filter(|s| s.connection == "connected" && !s.transcript_path.is_empty())
            .map(|s| json!({"host":s.host,"runtime":s.runtime,"id":s.session_id,"title":s.title}))
            .collect(),
    );
    Ok(Json(body))
}

#[derive(Deserialize)]
#[serde(tag = "action", rename_all = "lowercase", deny_unknown_fields)]
pub(crate) enum Change {
    Start {
        until: i64,
        targets: Vec<Target>,
    },
    Stop,
    Rate {
        at: i64,
        target: Target,
        feedback: String,
    },
}

pub(crate) async fn change(
    State(app): State<Arc<App>>,
    Extension(ctx): Extension<Context>,
    Json(change): Json<Change>,
) -> Result<Json<Value>> {
    owner(ctx)?;
    let rt = app.runtime.borrow().clone();
    let rows = if matches!(change, Change::Start { .. }) {
        rt.discovery.console_view().await
    } else {
        vec![]
    };
    let mut preview = app.shaman.lock().await;
    let time = now();
    preview.open(&rt.config.agents.state_dir, time)?;
    match change {
        Change::Stop => preview.stop(),
        Change::Rate {
            at,
            target,
            feedback,
        } => {
            if !matches!(feedback.as_str(), "useful" | "redundant" | "unsafe") {
                return Err(invalid());
            }
            let e = preview
                .entries
                .iter_mut()
                .find(|e| e.at == at && e.target == target && !e.question.is_empty())
                .ok_or_else(invalid)?;
            let old = e.feedback.replace(feedback);
            if let Err(err) = preview.save() {
                if let Some(e) = preview
                    .entries
                    .iter_mut()
                    .find(|e| e.at == at && e.target == target)
                {
                    e.feedback = old;
                }
                return Err(err);
            }
        }
        Change::Start { until, targets } => {
            if preview.run.is_some() {
                return Err(ApiError::new(
                    409,
                    "running",
                    "Stop the current preview first.",
                ));
            }
            if until <= time
                || until > time + DAY
                || targets.is_empty()
                || targets.len() > 32
                || targets
                    .iter()
                    .enumerate()
                    .any(|(i, t)| targets[..i].contains(t) || t.find(&rows).is_none())
            {
                return Err(invalid());
            }
            if crate::local_program("claude").is_none() {
                return Err(ApiError::new(
                    503,
                    "model",
                    "Install Claude Code to use Shaman preview.",
                ));
            }
            preview.save()?;
            let run = Run {
                id: rand::random(),
                until,
                targets,
            };
            preview.warning = None;
            preview.run = Some(run.clone());
            preview.worker = Some(tokio::spawn(watch(app.clone(), run)).abort_handle());
        }
    }
    Ok(preview.view())
}

async fn watch(app: Arc<App>, run: Run) {
    let mut stop = app.stop.clone();
    let mut runtime = app.runtime.subscribe();
    if *stop.borrow() {
        return;
    }
    // One marker per selected session also suppresses repeat reads of skipped
    // turns, especially when the transcript lives on another machine.
    let mut inspected = vec![None; run.targets.len()];
    let deadline = Duration::from_millis((run.until - now()).max(0) as u64);
    let work = async {
        while now() < run.until {
            if let Err(error) = scan(&app, &run, &mut inspected).await {
                let mut preview = app.shaman.lock().await;
                if preview.current(run.id, now()) {
                    preview.warning = Some(error);
                }
                break;
            }
            tokio::time::sleep(Duration::from_secs(30)).await;
        }
    };
    tokio::select! {
        biased;
        _ = stop.changed() => {},
        _ = runtime.changed() => {},
        _ = tokio::time::sleep(deadline) => {},
        _ = work => {}
    }
    let mut preview = app.shaman.lock().await;
    if preview.run.as_ref().is_some_and(|r| r.id == run.id) {
        preview.run = None;
    }
}

async fn scan(
    app: &App,
    run: &Run,
    inspected: &mut [Option<i64>],
) -> std::result::Result<(), &'static str> {
    let rt = app.runtime.borrow().clone();
    let rows = rt.discovery.console_view().await;
    {
        let mut p = app.shaman.lock().await;
        if !p.current(run.id, now()) {
            return Ok(());
        }
        p.progress(&rows, now())
            .map_err(|_| "Could not save progress")?;
    }
    for (t, last) in run.targets.iter().zip(inspected) {
        let time = now();
        let Some(at) = t.incident(&rows, time) else {
            continue;
        };
        if *last == Some(at) {
            continue;
        }
        let earlier = {
            let p = app.shaman.lock().await;
            if !p.current(run.id, time) {
                return Ok(());
            }
            if !p.eligible(t, at, time) {
                continue;
            }
            p.entries
                .iter()
                .rev()
                .filter(|e| &e.target == t && !e.question.is_empty())
                .take(3)
                .map(|e| e.question.clone())
                .collect::<Vec<_>>()
        };
        let Some(row) = t.find(&rows) else {
            continue;
        };
        let Ok(Some(page)) = app
            .transcripts
            .read(row, |timeline| model::page(timeline, &earlier))
            .await
        else {
            continue;
        };
        *last = Some(at);
        let Some(page) = page else {
            continue;
        };
        if !t.still_idle(&rt, at).await {
            continue;
        }
        let mut p = app.shaman.lock().await;
        let time = now();
        if !p.current(run.id, time) {
            return Ok(());
        }
        if !p.eligible(t, at, time) {
            continue;
        }
        // Reserve before spawning so that a restart or a toggle cannot bill the same incident twice.
        p.entries.push(Entry {
            target: t.clone(),
            activity: at,
            at: time,
            decision: "checked".into(),
            question: String::new(),
            evidence: String::new(),
            resumed: None,
            feedback: None,
        });
        p.save().map_err(|_| "Could not reserve an incident")?;
        drop(p);
        let proposal = model::review(page).await?;
        if !t.still_idle(&rt, at).await {
            continue;
        }
        let mut p = app.shaman.lock().await;
        if !p.current(run.id, now()) {
            return Ok(());
        }

        if let Some(answer) = proposal
            && let Some(e) = p
                .entries
                .iter_mut()
                .find(|e| &e.target == t && e.activity == at)
        {
            e.question = answer.question;
            e.evidence = answer.why;
            e.decision = answer.decision;
            p.save().map_err(|_| "Could not save the report")?;
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests;
