use axum::{
    Json,
    http::StatusCode,
    response::{IntoResponse, Response},
};
use rc_troll_core::l1_entities::failure::{Failure, Kind};
use serde_json::json;
#[derive(Debug)]
pub struct ApiError {
    pub status: u16,
    pub code: String,
    pub message: String,
    pub detail: String,
}
impl ApiError {
    pub fn new(status: u16, code: &str, message: impl Into<String>) -> Self {
        Self {
            status,
            code: code.into(),
            message: message.into(),
            detail: String::new(),
        }
    }
    pub fn with_detail(mut self, detail: impl Into<String>) -> Self {
        self.detail = detail.into();
        self
    }
}
impl From<Failure> for ApiError {
    fn from(failure: Failure) -> Self {
        let status = match failure.kind {
            Kind::Invalid => 400,
            Kind::Missing => 404,
            Kind::Conflict => 409,
            Kind::TooLarge => 413,
            Kind::Full => 429,
            Kind::Broken => 502,
            Kind::Busy => 503,
            Kind::Late => 504,
        };
        Self {
            detail: failure.detail,
            ..Self::new(status, failure.code, failure.message)
        }
    }
}
impl IntoResponse for ApiError {
    fn into_response(self) -> Response {
        (
            StatusCode::from_u16(self.status).unwrap_or(StatusCode::INTERNAL_SERVER_ERROR),
            Json(json!({"error":self.message,"code":self.code,"detail":self.detail})),
        )
            .into_response()
    }
}
pub type Result<T> = std::result::Result<T, ApiError>;

#[cfg(test)]
mod tests {
    use super::*;

    /// The web page and the phone choose what to show from the status and the code.
    #[test]
    fn a_failure_keeps_its_words_and_gets_the_status_of_its_kind() {
        for (kind, status) in [
            (Kind::Invalid, 400),
            (Kind::Missing, 404),
            (Kind::Conflict, 409),
            (Kind::TooLarge, 413),
            (Kind::Full, 429),
            (Kind::Broken, 502),
            (Kind::Busy, 503),
            (Kind::Late, 504),
        ] {
            let error = ApiError::from(Failure::new(kind, "code", "text").with_detail("why"));
            assert_eq!(error.status, status, "{kind:?}");
            assert_eq!(
                [&error.code, &error.message, &error.detail],
                ["code", "text", "why"]
            );
        }
    }
}
