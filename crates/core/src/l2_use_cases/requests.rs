//! A bounded memory of recent send requests. It stops a double click or a replayed
//! request from pasting twice. A terminal cannot give exactly-once delivery, and this
//! does not claim it: a request without an id, or one older than the memory, runs again.
use crate::l1_entities::failure::{Failure, Kind};
use std::{
    collections::HashMap,
    sync::{Mutex, MutexGuard, PoisonError},
    time::{Duration, Instant},
};

const CAPACITY: usize = 256;
pub(super) const MAX_ID: usize = 128;
const MEMORY: Duration = Duration::from_secs(600);

enum Outcome {
    Running,
    Done(Result<(), Failure>),
}
type Table = HashMap<String, (Instant, Outcome)>;

#[derive(Default)]
pub struct Requests(Mutex<Table>);

/// Ends a running entry as uncertain if its send never finished.
struct Pending<'a> {
    requests: &'a Requests,
    key: &'a str,
}
impl Drop for Pending<'_> {
    fn drop(&mut self) {
        let mut table = self.requests.table();
        if let Some((at, outcome @ Outcome::Running)) = table.get_mut(self.key) {
            *at = Instant::now();
            *outcome = Outcome::Done(Err(Failure::unconfirmed(
                "the request ended before the send finished",
            )));
        }
    }
}

impl Requests {
    fn table(&self) -> MutexGuard<'_, Table> {
        self.0.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Run `work` at most once for this key. A repeat of a finished key gets its first
    /// outcome. A repeat while the first runs gets `in_progress`.
    pub(super) async fn once(
        &self,
        key: &str,
        work: impl Future<Output = Result<(), Failure>>,
    ) -> Result<(), Failure> {
        if let Some(earlier) = self.begin(key) {
            return earlier;
        }
        // A client that disconnects drops this future mid-send. The guard then records the
        // send as uncertain, so a repeat never pastes twice and never waits ten minutes.
        let _pending = Pending {
            requests: self,
            key,
        };
        let result = work.await;
        self.finish(key, &result);
        result
    }

    /// Record `key` as running, or return what an earlier request with it got.
    fn begin(&self, key: &str) -> Option<Result<(), Failure>> {
        let mut table = self.table();
        table.retain(|_, (at, _)| at.elapsed() < MEMORY);
        if let Some((_, outcome)) = table.get(key) {
            return Some(match outcome {
                Outcome::Running => Err(Failure::new(
                    Kind::Conflict,
                    "in_progress",
                    "This message is still being sent. Wait for the result.",
                )),
                Outcome::Done(result) => result.clone(),
            });
        }
        if table.len() >= CAPACITY {
            // Only a finished entry may go. Forgetting a running one would let a repeat
            // paste the same text twice.
            let oldest = table
                .iter()
                .filter(|(_, (_, outcome))| matches!(outcome, Outcome::Done(_)))
                .min_by_key(|(_, (at, _))| *at)
                .map(|(key, _)| key.clone());
            let Some(oldest) = oldest else {
                return Some(Err(Failure::new(
                    Kind::Busy,
                    "busy",
                    "Not sent. Too many messages are being sent. Try again shortly.",
                )));
            };
            table.remove(&oldest);
        }
        table.insert(key.to_owned(), (Instant::now(), Outcome::Running));
        None
    }

    fn finish(&self, key: &str, result: &Result<(), Failure>) {
        let done = (Instant::now(), Outcome::Done(result.clone()));
        self.table().insert(key.to_owned(), done);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::l2_use_cases::stand_ins::{poll_once, run};
    use std::{future::pending, pin::pin};

    /// A browser that disconnects drops its send in the middle.
    #[test]
    fn a_dropped_send_ends_as_uncertain() {
        let requests = Requests::default();
        {
            let mut send = pin!(requests.once("k", pending()));
            assert!(poll_once(send.as_mut()).is_none());
            let repeat = run(requests.once("k", async { Ok(()) })).unwrap_err();
            assert_eq!(repeat.code, "in_progress");
        }
        let repeat = run(requests.once("k", async { Ok(()) })).unwrap_err();
        assert_eq!(repeat.code, "unconfirmed");
    }

    /// A repeat of a running id is told to wait. After it finishes, a repeat gets the
    /// first outcome.
    #[test]
    fn a_repeated_request_id_returns_the_first_outcome() {
        let requests = Requests::default();
        let begin = |key: &str| requests.begin(key);
        assert!(begin("sent").is_none());
        assert_eq!(begin("sent").unwrap().unwrap_err().code, "in_progress");
        requests.finish("sent", &Err(Failure::unconfirmed("timeout")));
        let repeat = begin("sent").unwrap().unwrap_err();
        assert_eq!(repeat.code, "unconfirmed");
        assert_eq!(repeat.detail, "timeout");
        // A send dropped mid-flight, such as by a client disconnect, ends as uncertain.
        assert!(begin("dropped").is_none());
        drop(Pending {
            requests: &requests,
            key: "dropped",
        });
        assert_eq!(begin("dropped").unwrap().unwrap_err().code, "unconfirmed");
        assert!(begin("other").is_none());
        requests.finish("other", &Ok(()));
        assert_eq!(begin("other"), Some(Ok(())));
    }
}
