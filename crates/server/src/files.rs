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
/// True for a file that `read` returned and that a browser can show as a page.
pub fn is_page(file: &Value) -> bool {
    let extension = file["path"]
        .as_str()
        .and_then(|path| Path::new(path).extension()?.to_str());
    file["kind"] == "text"
        && extension
            .is_some_and(|name| ["html", "htm"].contains(&name.to_ascii_lowercase().as_str()))
}
/// The types that an HTML preview may copy into its page. An HTML page has
/// its own styles, pictures, fonts and media, and nothing that runs code.
fn asset_mime(path: &Path) -> Option<&'static str> {
    if let Some(image) = image_type(path) {
        return Some(image);
    }
    Some(
        match path.extension()?.to_str()?.to_ascii_lowercase().as_str() {
            "css" => "text/css",
            "woff2" => "font/woff2",
            "woff" => "font/woff",
            "ttf" => "font/ttf",
            "otf" => "font/otf",
            "eot" => "application/vnd.ms-fontobject",
            "mp4" => "video/mp4",
            "webm" => "video/webm",
            "ogv" => "video/ogg",
            "ogg" | "oga" => "audio/ogg",
            "mp3" => "audio/mpeg",
            "wav" => "audio/wav",
            "m4a" => "audio/mp4",
            _ => return None,
        },
    )
}
/// The roots a session may preview. The session workspace and rc-troll's own
/// attachment store are implicit. The filesystem root is never one. An agent
/// started in the home directory grants that directory as its workspace; add a
/// narrower `[safety] extra_roots` entry if that is too broad.
fn roots(c: &Config, s: &Session) -> Vec<PathBuf> {
    let mut roots = vec![PathBuf::from(&s.cwd)];
    roots.push(c.agents.state_dir.join("images"));
    roots.extend(c.safety.extra_roots.iter().map(PathBuf::from));
    roots
        .into_iter()
        .filter_map(|p| p.canonicalize().ok())
        .filter(|p| crate::safe_file::usable_root(p))
        .collect()
}
/// Return the authorized root, the canonical file and its path under the root.
fn resolve(roots: &[PathBuf], path: &str) -> Result<(PathBuf, PathBuf, PathBuf)> {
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
                return Ok((root.clone(), real, rel));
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
    let helper = format!("{}/bin/rc-troll", r.state_dir.trim_end_matches('/'));
    let output = Host::remote(&r.name, &r.ssh)
        .run(&[&helper, "remote-files"], Some(&data), 30)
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
    if s.host != "Local" && s.cwd == "/" {
        let files: serde_json::Map<_, _> =
            paths.iter().map(|p| (p.clone(), false.into())).collect();
        return Ok(json!({"files":files}));
    }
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

/// Canonicalize, check and open a path in one blocking step, so the file that
/// was authorized is the file the caller reads.
async fn locate(
    c: &Config,
    s: &Session,
    path: &str,
) -> Result<(tokio::fs::File, PathBuf, PathBuf)> {
    let c = c.clone();
    let s = s.clone();
    let path = path.to_owned();
    tokio::task::spawn_blocking(move || {
        let (root, real, relative) = resolve(&roots(&c, &s), &path)?;
        let file = crate::safe_file::open(&root, &relative).map_err(|_| {
            ApiError::new(403, "outside", "the file cannot be read from this folder")
        })?;
        Ok((tokio::fs::File::from_std(file), real, relative))
    })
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
    if s.host != "Local" && s.cwd == "/" {
        return Err(ApiError::new(
            403,
            "outside",
            "the file is outside the session folder",
        ));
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
    let (file, real, relative) = locate(c, s, path).await?;
    let image = image_type(&real);
    let limit = if image.is_some() {
        c.safety.max_image_bytes
    } else {
        c.safety.max_file_bytes
    };
    let err = |_| ApiError::new(400, "read", "the file could not be read");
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
    Ok(render(
        json!({"path":real,"relative":relative}),
        image,
        &bytes,
    ))
}
/// True for a file that an HTML preview can copy into its page.
pub fn is_asset_path(path: &str) -> bool {
    asset_mime(Path::new(path)).is_some()
}
/// Read one local asset of an HTML preview: a stylesheet, picture, font or media
/// file. It obeys the same session folder and size rules as `read`.
pub async fn asset(c: &Config, s: &Session, path: &str) -> Result<(Vec<u8>, &'static str)> {
    if path.is_empty() || path.contains('\0') || s.cwd.is_empty() {
        return Err(ApiError::new(400, "path", "invalid file path"));
    }
    if s.host != "Local" && s.cwd == "/" {
        return Err(ApiError::new(
            403,
            "outside",
            "the file is outside the session folder",
        ));
    }
    let mime = asset_mime(Path::new(path))
        .ok_or_else(|| ApiError::new(415, "kind", "this file cannot join a page preview"))?;
    let limit = if mime == "text/css" {
        c.safety.max_file_bytes
    } else {
        c.safety.max_image_bytes
    };
    if s.host != "Local" {
        let image = (mime != "text/css").then_some(mime);
        let v = remote(
            c,
            s,
            json!({"root":s.cwd,"path":path,"limit":limit,"image":image}),
        )
        .await?;
        return match image {
            Some(kind) => {
                let url = v["dataUrl"].as_str().ok_or_else(|| {
                    ApiError::new(502, "remote", "the remote host returned an invalid asset")
                })?;
                let encoded = url
                    .strip_prefix(&format!("data:{kind};base64,"))
                    .ok_or_else(|| {
                        ApiError::new(502, "remote", "the remote host returned an invalid asset")
                    })?;
                let bytes = STANDARD.decode(encoded).map_err(|_| {
                    ApiError::new(502, "remote", "the remote host returned an invalid asset")
                })?;
                Ok((bytes, mime))
            }
            None => {
                let text = v["text"].as_str().ok_or_else(|| {
                    ApiError::new(502, "remote", "the remote host returned an invalid asset")
                })?;
                Ok((text.as_bytes().to_vec(), mime))
            }
        };
    }
    let (file, _real, _relative) = locate(c, s, path).await?;
    let err = |_| ApiError::new(400, "read", "the file could not be read");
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
    Ok((bytes, mime))
}
fn render(mut v: Value, image: Option<&str>, bytes: &[u8]) -> Value {
    v["size"] = json!(bytes.len());
    if let Some(t) = image {
        v["kind"] = json!("image");
        v["mediaType"] = json!(t);
        v["dataUrl"] = json!(format!("data:{t};base64,{}", STANDARD.encode(bytes)))
    } else {
        v["kind"] = json!("text");
        v["text"] = json!(String::from_utf8_lossy(bytes))
    }
    v
}

// The SSH peer receives paths through stdin only. Apply the same containment
// check and renderer as local previews, scoped to this one session root.
fn peer_request(v: &Value) -> std::io::Result<Value> {
    use std::io::{Error, ErrorKind, Read};
    let invalid = || Error::new(ErrorKind::InvalidInput, "invalid file request");
    if v["tail"].is_u64() {
        return peer_tail(v);
    }
    let root = Path::new(v["root"].as_str().ok_or_else(invalid)?);
    if !root.is_absolute() {
        return Err(invalid());
    }
    let root = root.canonicalize()?;
    let usable = crate::safe_file::usable_root(&root);
    let roots = [root];
    if let Some(paths) = v["paths"].as_array() {
        let mut files = serde_json::Map::new();
        for p in paths {
            let path = p.as_str().ok_or_else(invalid)?;
            let found = usable && resolve(&roots, clean(path)).is_ok();
            files.insert(path.into(), Value::Bool(found));
        }
        return Ok(json!({"files":files}));
    }
    let path = v["path"].as_str().ok_or_else(invalid)?;
    let limit = v["limit"].as_u64().ok_or_else(invalid)?;
    if !usable {
        return Ok(json!({"error":"outside"}));
    }
    let (root, _, relative) = match resolve(&roots, path) {
        Ok(found) => found,
        Err(e) => return Ok(json!({"error":e.code})),
    };
    let mut bytes = Vec::new();
    let Ok(file) = crate::safe_file::open(&root, &relative) else {
        return Ok(json!({"error":"outside"}));
    };
    if file
        .take(limit.saturating_add(1))
        .read_to_end(&mut bytes)
        .is_err()
    {
        return Ok(json!({"error":"outside"}));
    }
    if bytes.len() as u64 > limit {
        return Ok(json!({"error":"too_large"}));
    }
    Ok(render(
        json!({"path":path,"relative":path}),
        v["image"].as_str(),
        &bytes,
    ))
}

/// The helper resolves `~/` itself, because the server never learns the
/// remote home directory.
fn peer_root(text: &str) -> Option<PathBuf> {
    let path = match text.strip_prefix("~/") {
        Some(rest) => PathBuf::from(std::env::var_os("HOME")?).join(rest),
        None => PathBuf::from(text),
    };
    if !path.is_absolute() {
        return None;
    }
    let real = path.canonicalize().ok()?;
    crate::safe_file::usable_root(&real).then_some(real)
}

/// Read the last `tail` bytes of a task output file under one of `roots`.
/// Size and content come from the one descriptor `safe_file::open` returns,
/// so a rename between the check and the read cannot change the file.
fn peer_tail(v: &Value) -> std::io::Result<Value> {
    use std::io::{Error, ErrorKind, Read, Seek, SeekFrom};
    let invalid = || Error::new(ErrorKind::InvalidInput, "invalid task output request");
    let tail = v["tail"].as_u64().ok_or_else(invalid)?;
    let path = v["path"].as_str().ok_or_else(invalid)?;
    if !Path::new(path).is_absolute() || path.contains('\0') {
        return Ok(json!({"error":"outside"}));
    }
    let roots: Vec<PathBuf> = v["roots"]
        .as_array()
        .ok_or_else(invalid)?
        .iter()
        .filter_map(|root| peer_root(root.as_str()?))
        .collect();
    if roots.is_empty() {
        return Ok(json!({"error":"outside"}));
    }
    let (root, _, relative) = match resolve(&roots, path) {
        Ok(found) => found,
        Err(e) => return Ok(json!({"error":e.code})),
    };
    let Ok(mut file) = crate::safe_file::open(&root, &relative) else {
        return Ok(json!({"error":"outside"}));
    };
    let size = file.metadata()?.len();
    file.seek(SeekFrom::Start(size.saturating_sub(tail)))?;
    let mut bytes = Vec::new();
    file.take(tail).read_to_end(&mut bytes)?;
    Ok(json!({
        "text": String::from_utf8_lossy(&bytes),
        "truncated": size > tail,
        "size": size,
    }))
}

pub fn remote_files() -> std::result::Result<(), String> {
    let v: Value = serde_json::from_reader(std::io::stdin().lock()).map_err(|e| e.to_string())?;
    let response = peer_request(&v).map_err(|e| e.to_string())?;
    println!("{response}");
    Ok(())
}

#[test]
fn preview_roots_are_the_session_and_private_store_not_the_source_tree() {
    let dir = tempfile::tempdir().unwrap();
    let work = dir.path().join("work");
    std::fs::create_dir(&work).unwrap();
    let mut config = Config::default();
    config.agents.state_dir = dir.path().join("state");
    let session = Session {
        cwd: work.to_string_lossy().into_owned(),
        ..Default::default()
    };
    let roots = roots(&config, &session);
    assert!(roots.contains(&work.canonicalize().unwrap()));
    assert!(!roots.iter().any(|root| root == Path::new("/")));
    assert!(
        !roots
            .iter()
            .any(|root| root == Path::new(env!("CARGO_MANIFEST_DIR")))
    );
}

#[test]
fn remote_previews_obey_root_type_and_byte_limits() {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path().join("work");
    std::fs::create_dir(&root).unwrap();
    std::fs::write(root.join("text"), b"ok").unwrap();
    let other = tmp.path().join("other");
    std::fs::write(&other, b"private").unwrap();
    std::os::unix::fs::symlink(other, root.join("link")).unwrap();
    let read = |path: &str, limit: usize| {
        peer_request(&json!({"root":root,"path":path,"limit":limit})).unwrap()
    };
    assert_eq!(read("text", 2)["text"], "ok");
    assert_eq!(read("text", 1)["error"], "too_large");
    assert_eq!(read("link", 10)["error"], "outside");
    assert_eq!(read("../other", 10)["error"], "outside");
    let image =
        peer_request(&json!({"root":root,"path":"text","limit":2,"image":"image/png"})).unwrap();
    assert_eq!(image["dataUrl"], "data:image/png;base64,b2s=");
    let found = peer_request(&json!({"root":root,"paths":["text","link","missing"]})).unwrap();
    assert_eq!(
        found["files"],
        json!({"text":true,"link":false,"missing":false})
    );
    let whole_disk = peer_request(&json!({"root":"/","path":"etc/hosts","limit":10_000})).unwrap();
    assert_eq!(whole_disk["error"], "outside");
    let whole_disk = peer_request(&json!({"root":"/","paths":["etc/hosts"]})).unwrap();
    assert_eq!(whole_disk["files"], json!({"etc/hosts":false}));
}

#[test]
fn remote_task_output_is_read_through_one_descriptor_under_a_root() {
    let tmp = tempfile::tempdir().unwrap();
    let base = tmp.path().canonicalize().unwrap();
    let tasks = base.join("work/tasks");
    std::fs::create_dir_all(&tasks).unwrap();
    std::fs::write(tasks.join("t1.output"), b"0123456789").unwrap();
    let outside = base.join("outside/tasks");
    std::fs::create_dir_all(&outside).unwrap();
    std::fs::write(outside.join("t2.output"), b"private").unwrap();
    std::os::unix::fs::symlink(outside.join("t2.output"), tasks.join("link.output")).unwrap();
    std::os::unix::fs::symlink(&outside, base.join("work/linked")).unwrap();
    let work = base.join("work");
    let tail = |roots: Value, path: &Path, tail: u64| {
        peer_request(&json!({"roots":roots,"path":path,"tail":tail})).unwrap()
    };
    let whole = tail(json!([work]), &tasks.join("t1.output"), 100);
    assert_eq!(whole["text"], "0123456789");
    assert_eq!(whole["truncated"], false);
    let end = tail(json!([work]), &tasks.join("t1.output"), 4);
    assert_eq!(
        (end["text"].as_str(), end["truncated"].as_bool()),
        (Some("6789"), Some(true))
    );
    assert_eq!(end["size"], 10);
    for path in [
        tasks.join("link.output"),
        base.join("work/linked/t2.output"),
        outside.join("t2.output"),
    ] {
        assert_eq!(
            tail(json!([work]), &path, 100)["error"],
            "outside",
            "{path:?}"
        );
    }
    let whole_disk = tail(json!(["/"]), &tasks.join("t1.output"), 100);
    assert_eq!(whole_disk["error"], "outside");
    // A root given through a symlinked ancestor still works: the helper
    // canonicalizes it before the descriptor walk.
    std::os::unix::fs::symlink(&base, base.join("alias")).unwrap();
    let aliased = tail(
        json!([base.join("alias/work")]),
        &tasks.join("t1.output"),
        100,
    );
    assert_eq!(aliased["text"], "0123456789");
    assert_eq!(
        tail(json!([work]), &tasks.join("none.output"), 100)["error"],
        "missing"
    );
}

#[tokio::test]
async fn a_remote_session_at_the_disk_root_is_refused_before_ssh() {
    // No remote is configured. Reaching the ssh path would give 409 `host`.
    let config = Config::default();
    let session = Session {
        host: "spark".into(),
        cwd: "/".into(),
        ..Default::default()
    };
    let error = read(&config, &session, "etc/hosts").await.unwrap_err();
    assert_eq!((error.status, error.code.as_str()), (403, "outside"));
    let found = exist(&config, &session, &["etc/hosts".into()])
        .await
        .unwrap();
    assert_eq!(found["files"], json!({"etc/hosts":false}));
}
