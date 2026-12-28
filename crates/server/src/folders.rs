//! List folders for the new session dialog. Only the desktop owner may browse folders.
use crate::{
    auth::{Context, Role},
    config::Config,
    error::ApiError,
    transport::{Host, quote},
    web::App,
};
use axum::{
    Extension, Json,
    extract::{Query, State},
    response::{IntoResponse, Response},
};
use serde::Deserialize;
use serde_json::{Value, json};
use std::{path::Path as FsPath, sync::Arc};

const LIST_TIMEOUT: u64 = 15;
const MAX_FOLDERS: usize = 500;

#[derive(Debug, Deserialize)]
pub struct Request {
    host: String,
    #[serde(default)]
    path: String,
}

fn host(config: &Config, name: &str) -> Result<Host, ApiError> {
    if name == "Local" {
        return Ok(Host::local());
    }
    config
        .remote
        .iter()
        .find(|remote| remote.name == name)
        .map(|remote| Host::remote(&remote.name, &remote.ssh))
        .ok_or_else(|| ApiError::new(400, "host", format!("Unknown machine: {name}.")))
}

fn valid_path(path: &str) -> bool {
    !path.contains(['\n', '\r', '\0']) && (path.is_empty() || path.starts_with('/'))
}

/// The first record is the resolved folder. The rest are its direct subfolders.
fn list_script(path: &str) -> String {
    let cd = if path.is_empty() {
        "cd \"$HOME\"".to_owned()
    } else {
        format!("cd {}", quote(path))
    };
    let limit = MAX_FOLDERS + 1;
    format!(
        "{cd} || exit 1; printf '%s\\000' \"$(pwd -P)\"; count=0; for entry in */; do [ -d \"$entry\" ] || continue; printf './%s\\000' \"${{entry%/}}\"; count=$((count + 1)); [ \"$count\" -ge {limit} ] && break; done; exit 0"
    )
}

fn parse_listing(bytes: &[u8]) -> Result<(String, Vec<String>), String> {
    let mut parts = bytes.split(|byte| *byte == 0);
    let head = parts
        .next()
        .filter(|part| !part.is_empty())
        .ok_or("no folder path")?;
    let path = std::str::from_utf8(head)
        .map_err(|_| "the folder path is not UTF-8")?
        .to_owned();
    if !path.starts_with('/') || path.contains(['\n', '\r']) {
        return Err("the folder path is not valid".into());
    }
    let mut names = Vec::new();
    for raw in parts {
        if raw.is_empty() {
            continue;
        }
        let Ok(text) = std::str::from_utf8(raw) else {
            continue;
        };
        let Some(name) = text.strip_prefix("./") else {
            continue;
        };
        if name.is_empty() || name.starts_with('.') || name.contains(['/', '\n', '\r']) {
            continue;
        }
        names.push(name.to_owned());
    }
    names.sort_by(|a, b| {
        a.to_lowercase()
            .cmp(&b.to_lowercase())
            .then_with(|| a.cmp(b))
    });
    Ok((path, names))
}

fn join(path: &str, name: &str) -> String {
    if path == "/" {
        format!("/{name}")
    } else {
        format!("{path}/{name}")
    }
}

async fn run(config: &Config, context: Context, request: &Request) -> Result<Value, ApiError> {
    if context.role != Role::Owner {
        return Err(ApiError::new(
            403,
            "forbidden",
            "Only the desktop owner can browse folders.",
        ));
    }
    let name = request.host.trim();
    if name.is_empty() {
        return Err(ApiError::new(
            400,
            "host",
            "The machine must be Local or a configured remote.",
        ));
    }
    let path = request.path.as_str();
    if !valid_path(path) {
        return Err(ApiError::new(
            400,
            "cwd",
            "The folder must be an absolute path.",
        ));
    }
    let host = host(config, name)?;
    let output = host
        .raw(&list_script(path), None, LIST_TIMEOUT)
        .await
        .map_err(|error| {
            ApiError::new(502, "host", format!("Could not look at {name}. Try again."))
                .with_detail(error)
        })?;
    if !output.status.success() {
        if matches!(host, Host::Remote { .. }) && output.status.code() == Some(255) {
            let detail = String::from_utf8_lossy(&output.stderr).trim().to_owned();
            return Err(
                ApiError::new(502, "host", format!("{name} did not answer.")).with_detail(detail),
            );
        }
        return Err(ApiError::new(
            400,
            "cwd",
            "The folder does not exist or cannot be opened.",
        ));
    }
    let (resolved, mut names) = parse_listing(&output.stdout).map_err(|error| {
        ApiError::new(502, "folders", "The folder list is not valid.").with_detail(error)
    })?;
    let truncated = names.len() > MAX_FOLDERS;
    names.truncate(MAX_FOLDERS);
    let parent = FsPath::new(&resolved)
        .parent()
        .and_then(|parent| parent.to_str())
        .map(str::to_owned);
    let folders: Vec<Value> = names
        .into_iter()
        .map(|folder| json!({"name": folder, "path": join(&resolved, &folder)}))
        .collect();
    Ok(json!({
        "host": name,
        "path": resolved,
        "parent": parent,
        "folders": folders,
        "truncated": truncated,
    }))
}

pub async fn list(
    State(app): State<Arc<App>>,
    Extension(context): Extension<Context>,
    Query(request): Query<Request>,
) -> Response {
    let runtime = app.runtime.borrow().clone();
    match run(&runtime.config, context, &request).await {
        Ok(value) => Json(value).into_response(),
        Err(error) => error.into_response(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        Discovery,
        web::{router, tests::test_app},
    };
    use axum::{body::Body, http::Request as HttpRequest};
    use serde_json::Value;
    use tower::util::ServiceExt;

    async fn call(app: &Arc<App>, token: &str, query: &str) -> (u16, Value) {
        let request = HttpRequest::builder()
            .method("GET")
            .uri(format!("/api/folders?{query}"))
            .header("host", "127.0.0.1:8788")
            .header("origin", "http://127.0.0.1:8788")
            .header("authorization", format!("Bearer {token}"))
            .body(Body::empty())
            .unwrap();
        let response = router(app.clone()).oneshot(request).await.unwrap();
        let status = response.status().as_u16();
        let bytes = axum::body::to_bytes(response.into_body(), 1 << 20)
            .await
            .unwrap();
        (
            status,
            serde_json::from_slice(&bytes).unwrap_or(Value::Null),
        )
    }

    #[tokio::test]
    async fn only_the_owner_can_list_folders() {
        let folder = tempfile::tempdir().unwrap();
        let mut config = Config::default();
        config.agents.state_dir = folder.path().into();
        let trust = Arc::new(crate::auth::Trust::open(folder.path()).unwrap());
        let phone = {
            let mut next = trust.snapshot();
            let token = next.grant(&"d".repeat(64));
            trust.commit(next).unwrap();
            token
        };
        let app = test_app(&config, Discovery::new(config.clone()), trust.clone());
        let query = format!("host=Local&path={}", folder.path().display());
        assert_eq!(call(&app, trust.agent_token(), &query).await.0, 401);
        let (status, answer) = call(&app, &phone, &query).await;
        assert_eq!((status, answer["code"].as_str()), (403, Some("forbidden")));
        let owner = trust.owner_fragment().to_owned();
        let (status, answer) = call(&app, &owner, "host=nowhere&path=%2F").await;
        assert_eq!((status, answer["code"].as_str()), (400, Some("host")));
        let (status, answer) = call(&app, &owner, "host=Local&path=relative").await;
        assert_eq!((status, answer["code"].as_str()), (400, Some("cwd")));
    }

    #[tokio::test]
    async fn the_list_shows_only_child_folders() {
        let root = tempfile::tempdir().unwrap();
        let base = root.path().join("base");
        std::fs::create_dir_all(&base).unwrap();
        for name in ["Beta", "alpha", ".hidden", "with space"] {
            std::fs::create_dir(base.join(name)).unwrap();
        }
        std::os::unix::fs::symlink(".", base.join("around")).unwrap();
        std::fs::write(base.join("note.txt"), "file").unwrap();
        let canonical = base.canonicalize().unwrap();
        let mut config = Config::default();
        config.agents.state_dir = root.path().into();
        let trust = Arc::new(crate::auth::Trust::open(root.path()).unwrap());
        let app = test_app(&config, Discovery::new(config.clone()), trust.clone());
        let owner = trust.owner_fragment().to_owned();
        let query = format!(
            "host=Local&path={}",
            url_component(canonical.to_str().unwrap())
        );
        let (status, answer) = call(&app, &owner, &query).await;
        assert_eq!(status, 200, "{answer}");
        assert_eq!(answer["path"], canonical.to_str().unwrap());
        assert_eq!(
            answer["parent"],
            canonical.parent().unwrap().to_str().unwrap()
        );
        let names: Vec<&str> = answer["folders"]
            .as_array()
            .unwrap()
            .iter()
            .map(|folder| folder["name"].as_str().unwrap())
            .collect();
        assert_eq!(names, ["alpha", "around", "Beta", "with space"]);
        assert_eq!(
            answer["folders"][0]["path"],
            canonical.join("alpha").to_str().unwrap()
        );
        let (status, answer) = call(
            &app,
            &owner,
            &format!(
                "host=Local&path={}",
                url_component(canonical.join("note.txt").to_str().unwrap())
            ),
        )
        .await;
        assert_eq!((status, answer["code"].as_str()), (400, Some("cwd")));
        let (status, answer) = call(&app, &owner, "host=Local&path=%20").await;
        assert_eq!((status, answer["code"].as_str()), (400, Some("cwd")));
    }

    #[tokio::test]
    async fn a_large_folder_stops_at_the_limit() {
        let root = tempfile::tempdir().unwrap();
        let base = root.path().join("base");
        std::fs::create_dir_all(&base).unwrap();
        for index in 0..(MAX_FOLDERS + 2) {
            std::fs::create_dir(base.join(format!("d{index:04}"))).unwrap();
        }
        let canonical = base.canonicalize().unwrap();
        let mut config = Config::default();
        config.agents.state_dir = root.path().into();
        let trust = Arc::new(crate::auth::Trust::open(root.path()).unwrap());
        let app = test_app(&config, Discovery::new(config.clone()), trust.clone());
        let owner = trust.owner_fragment().to_owned();
        let query = format!(
            "host=Local&path={}",
            url_component(canonical.to_str().unwrap())
        );
        let (status, answer) = call(&app, &owner, &query).await;
        assert_eq!(status, 200, "{answer}");
        assert_eq!(answer["folders"].as_array().unwrap().len(), MAX_FOLDERS);
        assert_eq!(answer["truncated"], true);
    }

    #[test]
    fn the_listing_parser_rejects_bad_output_and_orders_names() {
        assert_eq!(
            parse_listing(b"/tmp/base\0./beta\0./Alpha\0./.hidden\0./link/name\0").unwrap(),
            (
                "/tmp/base".to_owned(),
                vec!["Alpha".to_owned(), "beta".to_owned()]
            )
        );
        assert_eq!(
            parse_listing(b"/tmp/base\0./with space\0./a\nb\0")
                .unwrap()
                .1,
            vec!["with space".to_owned()]
        );
        assert!(parse_listing(b"").is_err());
        assert!(parse_listing(b"relative\0./a\0").is_err());
        assert!(parse_listing(b"/tmp/base\n\0").is_err());
        let (root, names) = parse_listing(b"/\0./etc\0").unwrap();
        assert_eq!(join(&root, &names[0]), "/etc");
    }

    fn url_component(value: &str) -> String {
        let mut out = String::new();
        for byte in value.bytes() {
            if byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_' | b'.' | b'~') {
                out.push(byte as char);
            } else {
                out.push_str(&format!("%{byte:02X}"));
            }
        }
        out
    }
}
