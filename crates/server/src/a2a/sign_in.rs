//! Who may use the entry for agents. Its clients are commands, not pages, so the rules
//! differ from those of the console: one token of its own, and never a browser.
use super::wire::Refusal;
use crate::{auth, error::ApiError, web::App};
use axum::{
    extract::Request,
    http::{HeaderMap, header},
    middleware::Next,
    response::{IntoResponse, Response},
};

const BRANCH: &str = "/api/a2a/";

pub fn covers(path: &str) -> bool {
    path.starts_with(BRANCH)
}

fn direct(headers: &HeaderMap) -> Result<(), &'static str> {
    auth::direct_request(headers)?;
    if headers.contains_key(header::ORIGIN) {
        return Err("a page asked for an agent path");
    }
    Ok(())
}

fn admit(app: &App, path: &str, headers: &HeaderMap) -> Result<(), ApiError> {
    if let Err(reason) = direct(headers) {
        app.trust.audit("unknown", "request.policy", "deny", reason);
        return Err(ApiError::new(403, "refused", "The request is not allowed."));
    }
    if !auth::bearer(headers).is_some_and(|token| app.trust.holds_agent(token)) {
        app.trust.audit("unknown", "request.auth", "deny", path);
        return Err(ApiError::new(
            401,
            "unauthorized",
            "Send the token from agent.token in the state folder.",
        ));
    }
    app.agent_messages()
}

pub async fn guard(app: &App, request: Request, next: Next) -> Response {
    match admit(app, request.uri().path(), request.headers()) {
        Ok(()) => next.run(request).await,
        Err(error) => Refusal::from(error).into_response(),
    }
}
