//! Pi: how it writes a conversation to its session file.
use crate::{Agent, file_name, timeline::Timeline};
use rc_troll_core::{
    l1_entities::{
        dialog::Dialog,
        failure::Failure,
        input_box::{Draft, View},
        rights::Rights,
    },
    l2_use_cases::boundaries::{AgentGateway, Answering, Readiness},
};
use serde_json::Value;

pub(crate) struct Pi;
impl Agent for Pi {
    fn runtime(&self) -> &'static str {
        "pi"
    }
    fn runs_as(&self, command: &str) -> bool {
        file_name(command) == "pi"
    }
    /// `pi --session-id` takes any name.
    fn takes_id(&self, id: &str) -> bool {
        !id.is_empty()
    }
    fn is_activity(&self, _record: &Value) -> bool {
        false
    }
    fn record(&self, _timeline: &mut Timeline, _record: &Value, _stop: i64) {}
}
impl AgentGateway for Pi {
    fn name(&self) -> &'static str {
        "Pi"
    }
    fn dialog(&self, _screen: &str) -> Option<Dialog> {
        None
    }
    fn answering(&self) -> Answering {
        Answering::OwnRow
    }
    fn refuses(&self, _text: &str) -> Option<Failure> {
        None
    }
    fn refuses_paste(&self, _text: &str) -> Option<Failure> {
        None
    }
    fn opens_files(&self, _text: &str) -> bool {
        false
    }
    fn readiness(&self) -> Readiness {
        Readiness::ConfirmedThread
    }
    fn draft(&self, _view: &View) -> Draft {
        Draft::Unreadable
    }
    fn shown_rights(&self, _view: &View) -> Option<Rights> {
        None
    }
}
