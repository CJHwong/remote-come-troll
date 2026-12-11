use crate::{
    config::Config,
    discovery::Session,
    error::{ApiError, Result},
    transport::Host,
};
use base64::{Engine, engine::general_purpose::STANDARD};
use regex::Regex;
use serde_json::{Value, json};
use std::{
    path::{Path, PathBuf},
    sync::LazyLock,
};
use tokio::io::AsyncReadExt;
static LOCATION: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"^(.*\.[A-Za-z][A-Za-z0-9]{0,7}):\d+(?::\d+)?$").unwrap());
fn clean(path: &str) -> &str {
    let p = path.trim();
    let p = p.strip_prefix('@').unwrap_or(p);
    p.strip_prefix("./").unwrap_or(p)
}
fn image_type(path: &Path) -> Option<&'static str> {
    Some(
        match path.extension()?.to_str()?.to_ascii_lowercase().as_str() {
            "png" => "image/png",
            "jpg" | "jpeg" => "image/jpeg",
            "gif" => "image/gif",
            "webp" => "image/webp",
            "svg" => "image/svg+xml",
            "bmp" => "image/bmp",
            "ico" => "image/x-icon",
            "avif" => "image/avif",
            _ => return None,
        },
    )
}
fn roots(c: &Config, s: &Session) -> Vec<PathBuf> {
    let mut roots = vec![
        PathBuf::from(&s.cwd),
        PathBuf::from(env!("CARGO_MANIFEST_DIR")),
    ];
    roots.extend(c.safety.extra_roots.iter().map(PathBuf::from));
    roots
        .into_iter()
        .filter_map(|p| p.canonicalize().ok())
        .collect()
}
fn resolve(roots: &[PathBuf], path: &str) -> Result<(PathBuf, PathBuf)> {
    let mut outside = false;
    for root in roots {
        let candidate = root.join(path);
        if let Ok(real) = candidate.canonicalize() {
            if !real.starts_with(root) {
                outside = true;
                continue;
            }
            if real.is_file() {
                let rel = real.strip_prefix(root).unwrap().to_owned();
                return Ok((real, rel));
            }
        } else if candidate.is_absolute() && !candidate.starts_with(root) {
            outside = true
        }
    }
    if outside {
        Err(ApiError::new(
            403,
            "outside",
            "the file is outside the session folder",
        ))
    } else {
        Err(ApiError::new(
            404,
            "missing",
            format!("the file does not exist: {path}"),
        ))
    }
}
async fn remote(c: &Config, s: &Session, payload: Value) -> Result<Value> {
    let r = c
        .remote
        .iter()
        .find(|r| r.name == s.host)
        .ok_or_else(|| ApiError::new(409, "host", "this remote host is not configured"))?;
    let data = serde_json::to_vec(&payload).expect("JSON value");
    let output = Host::remote(&r.name, &r.ssh)
        .run(
            &["python3", "-c", include_str!("remote_files.py")],
            Some(&data),
            30,
        )
        .await
        .map_err(|_| ApiError::new(502, "remote", "the remote host did not answer"))?;
    if !output.status.success() {
        return Err(ApiError::new(
            502,
            "remote",
            "the remote file command failed",
        ));
    }
    let v: Value = serde_json::from_slice(&output.stdout)
        .map_err(|_| ApiError::new(502, "remote", "the remote host returned invalid data"))?;
    match v["error"].as_str() {
        Some("outside") => Err(ApiError::new(
            403,
            "outside",
            "the file is outside the session folder",
        )),
        Some("missing") => Err(ApiError::new(404, "missing", "the file does not exist")),
        Some("too_large") => Err(ApiError::new(
            413,
            "too_large",
            "the file is too large to view",
        )),
        Some(_) => Err(ApiError::new(502, "remote", "could not read remote file")),
        None => Ok(v),
    }
}
pub async fn exist(c: &Config, s: &Session, paths: &[String]) -> Result<Value> {
    if s.host != "Local" && !s.cwd.is_empty() {
        return remote(c, s, json!({"root":s.cwd,"paths":paths})).await;
    }
    let c = c.clone();
    let s = s.clone();
    let paths = paths.to_vec();
    let files = tokio::task::spawn_blocking(move || {
        let roots = roots(&c, &s);
        let mut files = serde_json::Map::new();
        for path in paths {
            files.insert(
                path.clone(),
                Value::Bool(s.host == "Local" && resolve(&roots, clean(&path)).is_ok()),
            );
        }
        files
    })
    .await
    .map_err(|e| ApiError::new(500, "files", format!("file lookup failed: {e}")))?;
    Ok(json!({"files":files}))
}

/// Canonicalize and check a path off the async reactor.
async fn locate(c: &Config, s: &Session, path: &str) -> Result<(PathBuf, PathBuf)> {
    let c = c.clone();
    let s = s.clone();
    let path = path.to_owned();
    tokio::task::spawn_blocking(move || resolve(&roots(&c, &s), &path))
        .await
        .map_err(|e| ApiError::new(500, "files", format!("file lookup failed: {e}")))?
}
pub async fn read(c: &Config, s: &Session, path: &str) -> Result<Value> {
    let path = clean(path);
    let captures = LOCATION.captures(path);
    let path = captures
        .as_ref()
        .and_then(|m| m.get(1))
        .map_or(path, |m| m.as_str());
    if path.is_empty() || path.contains('\0') || s.cwd.is_empty() {
        return Err(ApiError::new(400, "path", "invalid file path"));
    }
    if s.host != "Local" {
        let image = image_type(Path::new(path));
        let limit = if image.is_some() {
            c.safety.max_image_bytes
        } else {
            c.safety.max_file_bytes
        };
        return remote(
            c,
            s,
            json!({"root":s.cwd,"path":path,"limit":limit,"image":image}),
        )
        .await;
    }
    let (real, relative) = locate(c, s, path).await?;
    let image = image_type(&real);
    let limit = if image.is_some() {
        c.safety.max_image_bytes
    } else {
        c.safety.max_file_bytes
    };
    let err = |_| ApiError::new(400, "read", "the file could not be read");
    let file = tokio::fs::File::open(&real).await.map_err(err)?;
    let mut bytes = vec![];
    file.take(limit as u64 + 1)
        .read_to_end(&mut bytes)
        .await
        .map_err(err)?;
    if bytes.len() > limit {
        return Err(ApiError::new(
            413,
            "too_large",
            "the file is too large to view",
        ));
    }
    let mut v = json!({"path":real,"relative":relative,"size":bytes.len()});
    if let Some(t) = image {
        v["kind"] = json!("image");
        v["mediaType"] = json!(t);
        v["dataUrl"] = json!(format!("data:{t};base64,{}", STANDARD.encode(bytes)))
    } else {
        v["kind"] = json!("text");
        v["text"] = json!(String::from_utf8_lossy(&bytes))
    }
    Ok(v)
}
