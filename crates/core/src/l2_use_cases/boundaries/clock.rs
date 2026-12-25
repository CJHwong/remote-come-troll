use std::time::{Duration, Instant};

/// Time, which only the runtime can wait for.
pub trait ClockGateway: Sync {
    fn now(&self) -> Instant;
    fn sleep(&self, time: Duration) -> impl Future<Output = ()> + Send;
    /// The result of `work`, or `None` when it takes longer. The work then stops.
    fn within<Work>(
        &self,
        limit: Duration,
        work: Work,
    ) -> impl Future<Output = Option<Work::Output>> + Send
    where
        Work: Future + Send,
        Work::Output: Send;
}
