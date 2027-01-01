//! Start the pipe again after it dies on its own. Only the owner turns remote access off,
//! so a crash must not do it silently while the phones are away.
use std::time::{Duration, Instant};

use super::Connect;
use crate::web::App;

/// How often the server looks at the pipe.
const CHECK: Duration = Duration::from_secs(1);
const FIRST_DELAY: Duration = Duration::from_secs(2);
const LONGEST_DELAY: Duration = Duration::from_secs(300);
/// A pipe that ran this long was healthy, so its end is not one more failure in a row.
const HEALTHY: Duration = Duration::from_secs(60);
const STOPPED: &str = "Remote access stopped unexpectedly. The server is starting it again.";
const NO_IDENTITY: &str = "Remote access stopped because its identity file is missing. \
     Turn it on again to make a new address, then pair each phone again.";

/// Whether the owner wants the pipe, and when to try it again.
#[derive(Default)]
pub(super) struct Upkeep {
    wanted: bool,
    started: Option<Instant>,
    failures: u32,
    retry: Option<Instant>,
}

fn delay(failures: u32) -> Duration {
    let factor = 2u32.saturating_pow(failures.saturating_sub(1));
    FIRST_DELAY.saturating_mul(factor).min(LONGEST_DELAY)
}

impl Upkeep {
    pub(super) fn wanted(&self) -> bool {
        self.wanted
    }
    /// Keep the count of failures: a pipe can die again right after its start.
    pub(super) fn started(&mut self, now: Instant) {
        self.wanted = true;
        self.started = Some(now);
        self.retry = None;
    }
    pub(super) fn forget(&mut self) {
        *self = Self::default();
    }
    /// The pipe died, or a new start failed. Plan the next try.
    pub(super) fn failed(&mut self, now: Instant) {
        let healthy = |started: Instant| now.duration_since(started) >= HEALTHY;
        if self.started.take().is_some_and(healthy) {
            self.failures = 0;
        }
        self.failures = self.failures.saturating_add(1);
        self.retry = Some(now + delay(self.failures));
    }
    /// A restart for new settings stopped the pipe and could not bring it back.
    pub(super) fn keep_trying(&mut self, now: Instant) {
        self.wanted = true;
        self.failed(now);
    }
    fn is_due(&self, now: Instant) -> bool {
        self.wanted && self.retry.is_some_and(|retry| now >= retry)
    }
}

impl Connect {
    /// The pipe ended without the owner. A code lives only while remote access runs.
    pub(super) fn pipe_died(&mut self, status: std::process::ExitStatus) {
        if !self.upkeep.wanted() {
            return;
        }
        tracing::warn!(%status, "the remote access pipe stopped unexpectedly");
        self.error = STOPPED.into();
        self.upkeep.failed(Instant::now());
        self.devices
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .pairing = None;
    }

    /// Start a pipe that died, when its next try is due. It never runs beside another one:
    /// `child` is empty only after the old process is gone.
    async fn revive(&mut self) {
        if self.running() || self.child.is_some() || !self.upkeep.is_due(Instant::now()) {
            return;
        }
        // A start makes a new identity when the file is gone. Each phone would then need a new
        // pairing, so that stays a choice of the owner.
        if !self.pipe_identity.exists() {
            tracing::warn!("remote access stays off: the identity file is missing");
            self.upkeep.forget();
            self.error = NO_IDENTITY.into();
            return;
        }
        match self.start().await {
            Ok(_) => tracing::info!("remote access runs again"),
            Err(error) => {
                tracing::warn!(error = %error.message, "remote access did not start again");
                self.upkeep.failed(Instant::now());
            }
        }
    }
}

/// Runs until the server ends it. A start that is cut kills its new pipe.
pub(crate) async fn keep_running(app: std::sync::Arc<App>) {
    let mut check = tokio::time::interval(CHECK);
    loop {
        check.tick().await;
        app.sharing.lock().await.connect.revive().await;
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{auth::Trust, config::Config};
    use std::sync::Arc;

    #[test]
    fn each_failure_in_a_row_waits_longer_up_to_a_limit() {
        let seconds: Vec<u64> = [1, 2, 3, 8, 9, 40].map(|n| delay(n).as_secs()).into();
        assert_eq!(seconds, [2, 4, 8, 256, 300, 300]);
        let mut upkeep = Upkeep::default();
        let now = Instant::now();
        upkeep.started(now);
        upkeep.failed(now + Duration::from_secs(1));
        upkeep.started(now + Duration::from_secs(3));
        upkeep.failed(now + Duration::from_secs(4));
        assert_eq!(upkeep.failures, 2, "a crash loop starts over");
        upkeep.started(now);
        upkeep.failed(now + HEALTHY);
        assert_eq!(
            upkeep.failures, 1,
            "an old failure counts against a good run"
        );
        assert!(!upkeep.is_due(now + HEALTHY));
        assert!(upkeep.is_due(now + HEALTHY + FIRST_DELAY));
        upkeep.forget();
        assert!(!upkeep.is_due(now + HEALTHY + FIRST_DELAY));
    }

    #[tokio::test]
    async fn a_missing_identity_keeps_remote_access_off() {
        let folder = tempfile::tempdir().unwrap();
        let mut config = Config::default();
        config.agents.state_dir = folder.path().into();
        config.connect.pipe_identity = folder.path().join("identity");
        let trust = Arc::new(Trust::open(folder.path()).unwrap());
        let mut connect = Connect::new(&config, true, trust);
        connect.upkeep.wanted = true;
        connect.upkeep.retry = Some(Instant::now());
        connect.revive().await;
        assert_eq!(connect.error, NO_IDENTITY);
        assert!(!connect.upkeep.wanted());
        assert!(!config.connect.pipe_identity.exists());
    }
}
