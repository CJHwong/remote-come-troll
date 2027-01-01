//! Plan usage for every machine the panel shows. One loop decides every 15
//! seconds which machines are due. A machine with a working session is read
//! often, an idle one rarely, because a Claude read starts `claude` and takes
//! about ten seconds.
use crate::{
    transport::{Host, local_path},
    web::Runtime,
};
use rc_troll_config::Config;
use rc_troll_usage::{Probe, Reading};
use serde::Serialize;
use std::{
    collections::{BTreeMap, HashSet},
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, AtomicUsize, Ordering},
    },
    time::{Duration, SystemTime, UNIX_EPOCH},
};
use tokio::sync::{Notify, watch};

/// The host name the session rows use for this machine.
pub const LOCAL: &str = "Local";
const CHECK: Duration = Duration::from_secs(15);
/// A tap refreshes a reading only when it is older than this.
const FRESH: Duration = Duration::from_secs(60);
const FLOOR: Duration = Duration::from_secs(120);
/// A window at or above this share of its limit halves the interval.
const HOT_PERCENT: f64 = 80.0;
const REMOTE_SECONDS: u64 = 90;

/// What the loop knows about one machine when it plans the next read.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Activity {
    /// A session on this machine is working.
    pub working: bool,
    /// A page that shows the meters has a live connection to the server.
    pub watched: bool,
}

/// Working 3 min, watched 10 min, idle 30 min. Near a limit, half of
/// that, but never under 2 min.
pub fn interval(activity: Activity, hot: bool) -> Duration {
    let base = if activity.working {
        Duration::from_secs(3 * 60)
    } else if activity.watched {
        Duration::from_secs(10 * 60)
    } else {
        Duration::from_secs(30 * 60)
    };
    if hot { (base / 2).max(FLOOR) } else { base }
}

#[derive(Clone, Debug, Default, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Machine {
    pub host: String,
    /// The last successful reading. A failed read keeps it.
    pub readings: Vec<Reading>,
    /// Milliseconds since the epoch of the last successful read. 0 means never.
    pub read_at: i64,
    /// Why the last read failed. Empty after a success.
    pub error: String,
    /// A read is running now.
    pub reading: bool,
    /// Wall clock, because a monotonic clock stops while the Mac sleeps and
    /// the first read after a night would wait for the rest of its interval.
    #[serde(skip)]
    started: Option<SystemTime>,
    #[serde(skip)]
    asked: bool,
}

impl Machine {
    fn hot(&self) -> bool {
        self.readings.iter().any(|reading| match &reading.probe {
            Probe::Working { windows } => windows.iter().any(|w| w.used_percent >= HOT_PERCENT),
            _ => false,
        })
    }

    fn due(&self, now: SystemTime, activity: Activity) -> bool {
        if self.reading {
            return false;
        }
        if self.asked {
            return true;
        }
        // A clock set back makes the age an error. Read again in that case.
        self.started.is_none_or(|started| {
            now.duration_since(started)
                .map_or(true, |age| age >= interval(activity, self.hot()))
        })
    }

    fn finish(&mut self, result: Result<Vec<Reading>, String>, read_at: i64) {
        self.reading = false;
        match result {
            Ok(readings) => {
                self.readings = readings;
                self.read_at = read_at;
                self.error.clear();
            }
            Err(error) => self.error = error,
        }
    }
}

pub struct Usage {
    machines: Mutex<BTreeMap<String, Machine>>,
    wake: Notify,
    /// Counts changes a watcher must see: a finished read, failed or not, and
    /// a machine that stopped being tracked.
    changed: watch::Sender<u64>,
    /// Set by the first plan. An app that starts with nothing tracked must
    /// still clear the numbers an earlier run left for the widget.
    planned: AtomicBool,
    /// The live pages that show the meters.
    pages: AtomicUsize,
}

/// One live page. Its drop ends the watch, also when the connection just goes away.
pub(crate) struct Page(Arc<Usage>);
impl Drop for Page {
    fn drop(&mut self) {
        self.0.pages.fetch_sub(1, Ordering::Relaxed);
    }
}

impl Default for Usage {
    fn default() -> Self {
        Self {
            machines: Mutex::default(),
            wake: Notify::new(),
            changed: watch::Sender::new(0),
            planned: AtomicBool::new(false),
            pages: AtomicUsize::new(0),
        }
    }
}

impl Usage {
    pub fn changes(&self) -> watch::Receiver<u64> {
        self.changed.subscribe()
    }

    pub(crate) fn open_page(self: &Arc<Self>) -> Page {
        self.pages.fetch_add(1, Ordering::Relaxed);
        Page(self.clone())
    }

    pub(crate) fn is_watched(&self) -> bool {
        self.pages.load(Ordering::Relaxed) > 0
    }

    fn announce(&self) {
        self.changed
            .send_modify(|count| *count = count.wrapping_add(1));
    }

    pub fn snapshot(&self) -> Vec<Machine> {
        self.lock().values().cloned().collect()
    }

    /// A tap on a meter. Returns whether a read will run.
    pub fn ask(&self, host: &str) -> bool {
        let mut machines = self.lock();
        let Some(machine) = machines.get_mut(host) else {
            return false;
        };
        if machine.reading {
            return true;
        }
        let fresh = machine
            .started
            .is_some_and(|started| started.elapsed().is_ok_and(|age| age < FRESH));
        if fresh && machine.error.is_empty() {
            return false;
        }
        machine.asked = true;
        drop(machines);
        self.wake.notify_one();
        true
    }

    /// Track exactly `hosts`, and mark the machines that are due as reading.
    fn plan(
        &self,
        hosts: &[String],
        working: &HashSet<String>,
        watched: bool,
        now: SystemTime,
    ) -> Vec<String> {
        let mut machines = self.lock();
        let before = machines.len();
        machines.retain(|host, _| hosts.contains(host));
        let first = !self.planned.swap(true, Ordering::Relaxed);
        if machines.len() < before || (first && hosts.is_empty()) {
            self.announce();
        }
        let mut due = Vec::new();
        for host in hosts {
            let machine = machines.entry(host.clone()).or_insert_with(|| Machine {
                host: host.clone(),
                ..Machine::default()
            });
            let activity = Activity {
                working: working.contains(host),
                watched,
            };
            if machine.due(now, activity) {
                machine.reading = true;
                machine.asked = false;
                machine.started = Some(now);
                due.push(host.clone());
            }
        }
        due
    }

    fn finish(&self, host: &str, result: Result<Vec<Reading>, String>) {
        if let Some(machine) = self.lock().get_mut(host) {
            machine.finish(result, millis());
        }
        self.announce();
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, BTreeMap<String, Machine>> {
        self.machines
            .lock()
            .unwrap_or_else(|poison| poison.into_inner())
    }
}

fn millis() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_millis() as i64
}

/// This machine counts only when Settings tracks a tool on it. An ssh machine
/// counts only when `usage.machines` names it, because two machines often share
/// one account. Its reading hides the tools it does not have.
fn hosts(config: &Config) -> Vec<String> {
    let local = (!config.usage.providers.is_empty()).then(|| LOCAL.to_owned());
    let remotes = config
        .remote
        .iter()
        .filter(|remote| config.usage.machines.contains(&remote.name))
        .map(|remote| remote.name.clone());
    local.into_iter().chain(remotes).collect()
}

/// What the read loop needs. The app keeps one for its whole life, so the
/// widget gets numbers while the web server is stopped.
pub struct Reader {
    pub runtime: watch::Receiver<Arc<Runtime>>,
    pub usage: Arc<Usage>,
    /// The loop ends when this turns true or its sender goes away.
    pub stop: watch::Receiver<bool>,
}

/// Spawn this on a tokio runtime.
pub async fn run(mut reader: Reader) {
    let mut check = tokio::time::interval(CHECK);
    loop {
        tokio::select! {
            _ = check.tick() => {}
            _ = reader.usage.wake.notified() => {}
            changed = reader.stop.changed() => if changed.is_err() { break },
        }
        if *reader.stop.borrow() {
            break;
        }
        schedule(&reader).await;
    }
}

async fn schedule(reader: &Reader) {
    let runtime = reader.runtime.borrow().clone();
    let config = &runtime.config;
    let rows = runtime.discovery.view(false).await;
    let working: HashSet<String> = rows
        .iter()
        .filter(|row| row.dot() == "working")
        .map(|row| row.host.clone())
        .collect();
    let watched = reader.usage.is_watched();
    for host in reader
        .usage
        .plan(&hosts(config), &working, watched, SystemTime::now())
    {
        let usage = reader.usage.clone();
        let config = config.clone();
        tokio::spawn(async move {
            let result = read(&config, &host).await;
            if let Err(error) = &result {
                tracing::warn!(%host, %error, "plan usage read failed");
            }
            usage.finish(&host, result);
        });
    }
}

async fn read(config: &Config, host: &str) -> Result<Vec<Reading>, String> {
    if host == LOCAL {
        let providers = config.usage.providers.clone();
        return tokio::task::spawn_blocking(move || {
            rc_troll_usage::probe_all(&providers, &local_path(), rc_troll_usage::Profile::Default)
        })
        .await
        .map_err(|_| "the usage read stopped unexpectedly".to_owned());
    }
    let remote = config
        .remote
        .iter()
        .find(|remote| remote.name == host)
        .ok_or("this machine is no longer configured")?;
    let helper = format!("{}/bin/rc-troll", remote.state_dir.trim_end_matches('/'));
    let output = Host::remote(&remote.name, &remote.ssh)
        .run(&[&helper, "usage", "--json"], None, REMOTE_SECONDS)
        .await
        .map_err(|_| format!("{host} did not answer"))?;
    if !output.status.success() {
        return Err(remote_failure(host, output.status.code(), &output.stderr));
    }
    remote_readings(host, &output.stdout)
}

/// ssh exits 255 when it cannot reach the machine. An rc-troll from before
/// plan usage rejects the subcommand.
fn remote_failure(host: &str, code: Option<i32>, stderr: &[u8]) -> String {
    if code == Some(255) {
        return format!("{host} did not answer");
    }
    if String::from_utf8_lossy(stderr).contains("unrecognized subcommand") {
        return format!(
            "rc-troll on {host} has no usage command. Update it in Settings, Integrations."
        );
    }
    format!("rc-troll usage failed on {host}")
}

fn remote_readings(host: &str, stdout: &[u8]) -> Result<Vec<Reading>, String> {
    let readings: Vec<Reading> = serde_json::from_slice(stdout)
        .map_err(|_| format!("{host} returned usage data this version cannot read"))?;
    Ok(readings
        .into_iter()
        .filter(|reading| !matches!(reading.probe, Probe::Missing { .. }))
        .collect())
}

#[cfg(test)]
mod tests {
    use super::*;
    use rc_troll_usage::{Provider, Span, Window};

    fn minutes(n: u64) -> Duration {
        Duration::from_secs(n * 60)
    }

    fn working(percent: f64) -> Vec<Reading> {
        vec![Reading {
            provider: Provider::Claude,
            read_at: 1,
            probe: Probe::Working {
                windows: vec![Window {
                    span: Span::Weekly,
                    model: None,
                    used_percent: percent,
                    resets_at: None,
                }],
            },
        }]
    }

    fn hosts(names: &[&str]) -> Vec<String> {
        names.iter().map(|name| (*name).to_owned()).collect()
    }

    #[test]
    fn the_interval_follows_activity_and_halves_near_a_limit() {
        let idle = Activity::default();
        let watched = Activity {
            watched: true,
            ..idle
        };
        let busy = Activity {
            working: true,
            watched: true,
        };
        assert_eq!(interval(idle, false), minutes(30));
        assert_eq!(interval(watched, false), minutes(10));
        assert_eq!(interval(busy, false), minutes(3));
        assert_eq!(interval(idle, true), minutes(15));
        assert_eq!(interval(watched, true), minutes(5));
        assert_eq!(interval(busy, true), minutes(2), "never under the floor");
    }

    #[test]
    fn a_session_that_starts_working_makes_an_old_reading_due_at_once() {
        let usage = Usage::default();
        let start = SystemTime::now();
        let none = HashSet::new();
        assert_eq!(
            usage.plan(&hosts(&["avery"]), &none, false, start),
            ["avery"]
        );
        usage.finish("avery", Ok(working(40.0)));
        let later = start + minutes(5);
        assert!(
            usage
                .plan(&hosts(&["avery"]), &none, false, later)
                .is_empty()
        );
        let busy = HashSet::from(["avery".to_owned()]);
        assert_eq!(
            usage.plan(&hosts(&["avery"]), &busy, false, later),
            ["avery"]
        );
    }

    /// An app that starts with nothing tracked clears what an earlier run wrote.
    #[test]
    fn a_first_plan_with_nothing_tracked_is_announced() {
        let usage = Usage::default();
        let changes = usage.changes();
        usage.plan(&[], &HashSet::new(), false, SystemTime::now());
        assert!(changes.has_changed().unwrap());
    }

    /// A clock set back must not stop reads until it catches up.
    #[test]
    fn a_clock_set_back_makes_the_reading_due() {
        let usage = Usage::default();
        let now = SystemTime::now();
        usage.plan(&hosts(&["avery"]), &HashSet::new(), false, now);
        usage.finish("avery", Ok(working(1.0)));
        let earlier = now - minutes(60);
        assert_eq!(
            usage.plan(&hosts(&["avery"]), &HashSet::new(), false, earlier),
            ["avery"]
        );
    }

    #[test]
    fn a_running_read_is_never_started_twice() {
        let usage = Usage::default();
        let start = SystemTime::now();
        let busy = HashSet::from(["avery".to_owned()]);
        assert_eq!(usage.plan(&hosts(&["avery"]), &busy, true, start).len(), 1);
        let much_later = start + minutes(60);
        assert!(
            usage
                .plan(&hosts(&["avery"]), &busy, true, much_later)
                .is_empty()
        );
    }

    #[test]
    fn a_failed_read_keeps_the_last_good_numbers() {
        let usage = Usage::default();
        usage.plan(
            &hosts(&["maoao"]),
            &HashSet::new(),
            false,
            SystemTime::now(),
        );
        usage.finish("maoao", Ok(working(89.0)));
        let read_at = usage.snapshot()[0].read_at;
        usage.plan(
            &hosts(&["maoao"]),
            &HashSet::new(),
            false,
            SystemTime::now() + minutes(60),
        );
        usage.finish("maoao", Err("maoao did not answer".into()));
        let machine = &usage.snapshot()[0];
        assert_eq!(machine.readings, working(89.0));
        assert_eq!(machine.read_at, read_at);
        assert_eq!(machine.error, "maoao did not answer");
        assert!(!machine.reading);
    }

    #[test]
    fn a_tap_refreshes_only_an_old_or_failed_reading() {
        let usage = Usage::default();
        let start = SystemTime::now();
        assert!(!usage.ask("avery"), "an unknown machine");
        usage.plan(&hosts(&["avery"]), &HashSet::new(), false, start);
        assert!(usage.ask("avery"), "a running read answers");
        usage.finish("avery", Ok(working(40.0)));
        assert!(!usage.ask("avery"), "a reading under a minute old");
        usage.finish("avery", Err("avery did not answer".into()));
        assert!(usage.ask("avery"), "a failed reading");
        let due = usage.plan(&hosts(&["avery"]), &HashSet::new(), false, start);
        assert_eq!(due, ["avery"], "the tap makes it due before its interval");
    }

    #[test]
    fn only_listed_ssh_machines_are_read() {
        let mut config = Config::default();
        for name in ["avery", "office"] {
            config.remote.push(rc_troll_config::RemoteConfig {
                name: name.into(),
                ssh: name.into(),
                ..Default::default()
            });
        }
        assert!(super::hosts(&config).is_empty(), "no machine is listed");
        config.usage.machines = vec!["avery".into(), "gone".into()];
        assert_eq!(super::hosts(&config), ["avery"], "office stays unread");
    }

    #[test]
    fn removed_machines_leave_and_this_mac_needs_a_tracked_tool() {
        let usage = Usage::default();
        let changes = usage.changes();
        let now = SystemTime::now();
        usage.plan(&hosts(&["avery", "maoao"]), &HashSet::new(), false, now);
        assert!(
            !changes.has_changed().unwrap(),
            "a new machine has no numbers yet"
        );
        usage.plan(&hosts(&["maoao"]), &HashSet::new(), false, now);
        let left: Vec<_> = usage.snapshot().into_iter().map(|m| m.host).collect();
        assert_eq!(left, ["maoao"]);
        assert!(changes.has_changed().unwrap(), "the widget must drop avery");

        let mut config = Config::default();
        assert!(super::hosts(&config).is_empty());
        config.usage.providers = vec![Provider::Ollama];
        assert_eq!(super::hosts(&config), [LOCAL]);
    }

    #[test]
    fn an_old_remote_binary_says_how_to_fix_it() {
        let stderr = b"error: unrecognized subcommand 'usage'\n";
        assert_eq!(
            remote_failure("avery", Some(2), stderr),
            "rc-troll on avery has no usage command. Update it in Settings, Integrations."
        );
        assert_eq!(
            remote_failure("avery", Some(1), b"boom"),
            "rc-troll usage failed on avery"
        );
        assert_eq!(
            remote_failure("avery", Some(255), b"Connection closed"),
            "avery did not answer"
        );
    }

    #[test]
    fn remote_readings_hide_missing_tools() {
        // The shape `rc-troll usage --json` prints on a machine without Ollama.
        let stdout = br#"[
            {"provider":"ollama","read_at":1,"state":"missing","reason":"ollama is not installed"},
            {"provider":"codex","read_at":1,"state":"working","windows":[
                {"span":"weekly","used_percent":42.0,"resets_at":1766361840}]},
            {"provider":"claude","read_at":1,"state":"failing","reason":"claude /usage showed no plan limits"}
        ]"#;
        let readings = remote_readings("avery", stdout).unwrap();
        let providers: Vec<_> = readings.iter().map(|r| r.provider).collect();
        assert_eq!(providers, [Provider::Codex, Provider::Claude]);
        assert!(remote_readings("avery", b"not json").is_err());
    }
}
