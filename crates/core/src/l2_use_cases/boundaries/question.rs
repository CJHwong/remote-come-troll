use super::Session;
use crate::l1_entities::{failure::Failure, question::Open};

pub trait QuestionGateway<Row>: Sync {
    /// The question that the transcript has open now.
    fn question(
        &self,
        session: &Session<Row>,
    ) -> impl Future<Output = Result<Option<Open>, Failure>> + Send;
}
