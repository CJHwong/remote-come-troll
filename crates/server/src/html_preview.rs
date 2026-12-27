//! Inline the local files of an HTML preview into its page.
//!
//! The sealed frame in the file reader loads nothing from the network. Local
//! stylesheets, pictures, fonts and media are copied into the page as inline
//! styles and data URLs, inside the session folder and under its size limits.
//! External URLs remain untouched and the frame policy still refuses them.

use crate::{config::Config, discovery::Session, files};
use base64::{Engine, engine::general_purpose::STANDARD};
use html5ever::{
    Attribute, LocalName, ParseOpts, QualName, namespace_url, ns, parse_document, serialize,
    serialize::SerializeOpts, tendril::StrTendril, tendril::TendrilSink,
};
use markup5ever_rcdom::{Handle, Node, NodeData, RcDom, SerializableHandle};
use std::{
    cell::RefCell,
    collections::{HashMap, HashSet, VecDeque},
    rc::Rc,
};

const MAX_ASSET_ATTEMPTS: usize = 256;
const MAX_REMOTE_ASSET_ATTEMPTS: usize = 16;
const MAX_INLINED_BYTES: usize = 16 * 1024 * 1024;
const MAX_INLINED_OUTPUT: usize = 24 * 1024 * 1024;
const MAX_CSS_DEPTH: usize = 4;
const MAX_HTML_DEPTH: usize = 256;
const CSS_DATA_PREFIX: &str = "data:text/css;base64,";

enum Asset {
    Css(String),
    Data(String),
}

#[derive(Default)]
struct CssState {
    memo: HashMap<(String, usize), Rc<str>>,
    memo_bytes: usize,
    visiting: HashSet<String>,
    written: usize,
}
impl CssState {
    fn charge(&mut self, bytes: usize) -> bool {
        let Some(total) = self.written.checked_add(bytes) else {
            return false;
        };
        if total > MAX_INLINED_OUTPUT {
            return false;
        }
        self.written = total;
        true
    }
}

struct CssUrl {
    start: usize,
    end: usize,
    url: String,
}

/// Return the HTML with its local styles, pictures and fonts inside the page.
/// An asset that cannot be read or is outside the session folder stays as the
/// author wrote it, and the page policy refuses the load.
pub async fn inline_local(
    config: &Config,
    session: &Session,
    path: &str,
    html: &str,
    scripts: bool,
) -> String {
    let root = session.cwd.clone();
    let first_html = html.to_owned();
    let first_path = path.to_owned();
    let first_root = root.clone();
    let parsed = tokio::task::spawn_blocking(move || {
        find_local_refs(&first_html, &first_path, &first_root, scripts)
    })
    .await
    .ok()
    .flatten();
    let Some((base_dir, refs)) = parsed else {
        return html.to_owned();
    };
    if refs.is_empty() {
        return html.to_owned();
    }
    let mut assets = HashMap::new();
    load_assets(config, session, refs, &root, &mut assets).await;
    if assets.is_empty() {
        return html.to_owned();
    }
    let second_html = html.to_owned();
    tokio::task::spawn_blocking(move || {
        rewrite_html(&second_html, &base_dir, &root, scripts, &assets)
    })
    .await
    .ok()
    .flatten()
    .unwrap_or_else(|| html.to_owned())
}

fn find_local_refs(
    html: &str,
    path: &str,
    root: &str,
    scripts: bool,
) -> Option<(String, Vec<String>)> {
    let dom = parse_html(html, scripts);
    if !within_depth(&dom.document, MAX_HTML_DEPTH) {
        return None;
    }
    let base_dir = html_base_dir(&dom, path, root)?;
    let mut refs = Vec::new();
    collect_html_refs(&dom.document, &base_dir, root, &mut refs);
    Some((base_dir, refs))
}

fn parse_html(html: &str, scripts: bool) -> RcDom {
    let mut opts = ParseOpts::default();
    opts.tree_builder.scripting_enabled = scripts;
    let mut source = html.as_bytes();
    parse_document(RcDom::default(), opts)
        .from_utf8()
        .read_from(&mut source)
        .expect("HTML source is in memory")
}

fn within_depth(root: &Handle, limit: usize) -> bool {
    let mut stack = vec![(root.clone(), 0usize)];
    while let Some((node, depth)) = stack.pop() {
        if depth > limit {
            return false;
        }
        if let NodeData::Element {
            template_contents, ..
        } = &node.data
            && let Some(contents) = template_contents.borrow().as_ref()
        {
            stack.push((contents.clone(), depth + 1));
        }
        for child in node.children.borrow().iter() {
            stack.push((child.clone(), depth + 1));
        }
    }
    true
}

fn tendril(text: &str) -> StrTendril {
    let mut value = StrTendril::new();
    value.push_slice(text);
    value
}

fn text_node(text: &str) -> Handle {
    Node::new(NodeData::Text {
        contents: RefCell::new(tendril(text)),
    })
}

fn style_element(css: &str, attrs: Vec<Attribute>) -> Handle {
    let style = Node::new(NodeData::Element {
        name: QualName::new(None, ns!(html), LocalName::from("style")),
        attrs: RefCell::new(attrs),
        template_contents: RefCell::new(None),
        mathml_annotation_xml_integration_point: false,
    });
    style.children.borrow_mut().push(text_node(css));
    style
}

fn style_attr_kept(attr: &Attribute) -> bool {
    let key = attr.name.local.as_ref();
    matches!(key, "media" | "id" | "class" | "title" | "nonce") || key.starts_with("data-")
}

fn element_name(node: &Handle) -> Option<&str> {
    match &node.data {
        NodeData::Element { name, .. } => Some(name.local.as_ref()),
        _ => None,
    }
}

fn attr_value(attrs: &[Attribute], key: &str) -> Option<String> {
    attrs
        .iter()
        .find(|attr| attr.name.local.as_ref() == key)
        .map(|attr| attr.value.to_string())
}

fn set_attr(attr: &mut Attribute, value: &str) {
    attr.value.clear();
    attr.value.push_slice(value);
}

fn text_of(node: &Handle) -> String {
    let mut text = String::new();
    for child in node.children.borrow().iter() {
        if let NodeData::Text { contents } = &child.data {
            text.push_str(&contents.borrow());
        }
    }
    text
}

fn parent_dir(path: &str) -> String {
    let absolute = path.starts_with('/');
    match path.rfind('/') {
        Some(0) if absolute => "/".into(),
        Some(0) => String::new(),
        Some(index) => path[..index].to_owned(),
        None => String::new(),
    }
}

fn is_external_url(url: &str) -> bool {
    if url.starts_with("//") || url.starts_with('\\') {
        return true;
    }
    let Some(colon) = url.find(':') else {
        return false;
    };
    let scheme = &url[..colon];
    !scheme.is_empty()
        && scheme.as_bytes()[0].is_ascii_alphabetic()
        && scheme
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'+' | b'-' | b'.'))
}

fn split_url_tail(url: &str) -> &str {
    let end = url.find(['#', '?']).unwrap_or(url.len());
    &url[..end]
}

fn fragment_suffix(url: &str) -> String {
    let Some(index) = url.find('#') else {
        return String::new();
    };
    let mut out = String::from("#");
    for byte in url[index + 1..].bytes() {
        if byte.is_ascii_alphanumeric()
            || matches!(
                byte,
                b'-' | b'.'
                    | b'_'
                    | b'~'
                    | b'!'
                    | b'$'
                    | b'&'
                    | b'\''
                    | b'('
                    | b')'
                    | b'*'
                    | b'+'
                    | b','
                    | b';'
                    | b'='
                    | b':'
                    | b'@'
                    | b'/'
                    | b'?'
                    | b'%'
            )
        {
            out.push(byte as char);
        } else {
            out.push_str(&format!("%{byte:02X}"));
        }
    }
    out
}

fn hex_digit(byte: u8) -> Option<u8> {
    match byte {
        b'0'..=b'9' => Some(byte - b'0'),
        b'a'..=b'f' => Some(byte - b'a' + 10),
        b'A'..=b'F' => Some(byte - b'A' + 10),
        _ => None,
    }
}

fn percent_decode(text: &str) -> Option<String> {
    let bytes = text.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut index = 0;
    while index < bytes.len() {
        if bytes[index] == b'%' {
            if index + 2 >= bytes.len() {
                return None;
            }
            let high = hex_digit(bytes[index + 1])?;
            let low = hex_digit(bytes[index + 2])?;
            out.push(high * 16 + low);
            index += 3;
        } else {
            out.push(bytes[index]);
            index += 1;
        }
    }
    let decoded = String::from_utf8(out).ok()?;
    (!decoded.chars().any(|c| c.is_control() || c == '\0')).then_some(decoded)
}

fn normalize_path(path: &str, absolute: bool, allow_root: bool) -> Option<String> {
    let mut parts: Vec<&str> = Vec::new();
    for segment in path.split('/') {
        match segment {
            "" | "." => {}
            ".." => {
                parts.pop()?;
            }
            _ => parts.push(segment),
        }
    }
    let joined = parts.join("/");
    if parts.is_empty() {
        if !allow_root {
            return None;
        }
        return Some(if absolute { "/".into() } else { String::new() });
    }
    Some(if absolute {
        format!("/{joined}")
    } else {
        joined
    })
}

fn resolve_url_path(base_dir: &str, url: &str, root: &str, allow_root: bool) -> Option<String> {
    let trimmed = url.trim();
    let path = split_url_tail(trimmed);
    if path.is_empty() || is_external_url(path) {
        return None;
    }
    let decoded = percent_decode(path)?;
    if decoded.is_empty() {
        return None;
    }
    if decoded.starts_with('/') {
        let root_abs = root.starts_with('/');
        let root = root.trim_end_matches('/');
        if root.is_empty() {
            return None;
        }
        let combined = format!("{root}/{}", decoded.trim_start_matches('/'));
        return normalize_path(&combined, root_abs, allow_root);
    }
    let base_abs = base_dir.starts_with('/');
    let base = base_dir.trim_end_matches('/');
    let combined = if base.is_empty() {
        if base_abs {
            format!("/{decoded}")
        } else {
            decoded
        }
    } else {
        format!("{base}/{decoded}")
    };
    normalize_path(&combined, base_abs, allow_root)
}

/// Resolve one URL reference against a folder. External URLs and `#fragments`
/// return None. The result keeps the absolute or relative form of the base, so
/// it matches the path that the session file reader accepts.
fn resolve_asset_path(base_dir: &str, url: &str, root: &str) -> Option<String> {
    resolve_url_path(base_dir, url, root, false)
}

fn resolve_base_path(base_dir: &str, url: &str, root: &str) -> Option<String> {
    resolve_url_path(base_dir, url, root, true)
}

fn find_base_href(node: &Handle) -> Option<String> {
    let mut stack = vec![node.clone()];
    while let Some(node) = stack.pop() {
        if let NodeData::Element { name, attrs, .. } = &node.data
            && name.local.as_ref() == "base"
            && let Some(href) = attr_value(&attrs.borrow(), "href")
        {
            return Some(href);
        }
        for child in node.children.borrow().iter().rev() {
            stack.push(child.clone());
        }
    }
    None
}

fn html_base_dir(dom: &RcDom, html_path: &str, root: &str) -> Option<String> {
    let html_dir = parent_dir(html_path);
    let Some(href) = find_base_href(&dom.document) else {
        return Some(html_dir);
    };
    let trimmed = href.trim();
    if trimmed.is_empty() || trimmed.starts_with('#') || trimmed.starts_with('?') {
        return Some(html_dir);
    }
    if is_external_url(trimmed) {
        return None;
    }
    let resolved = resolve_base_path(&html_dir, trimmed, root)?;
    let directory = percent_decode(split_url_tail(trimmed)).is_some_and(|path| {
        path.ends_with('/') || matches!(path.rsplit('/').next(), Some("." | ".."))
    });
    Some(if directory {
        resolved
    } else {
        parent_dir(&resolved)
    })
}

fn push_ref(out: &mut Vec<String>, base_dir: &str, url: &str, root: &str) {
    if let Some(path) = resolve_asset_path(base_dir, url, root)
        && files::is_asset_path(&path)
    {
        out.push(path);
    }
}

struct SrcsetUrl {
    url: String,
    descriptor: String,
}

/// Read srcset the way a browser does: a URL runs to whitespace, so a comma
/// inside a data URL is not a candidate break. A trailing comma ends the
/// candidate before any descriptor.
fn parse_srcset(value: &str) -> Vec<SrcsetUrl> {
    let bytes = value.as_bytes();
    let mut out = Vec::new();
    let mut index = 0;
    while index < bytes.len() {
        while index < bytes.len() && (bytes[index].is_ascii_whitespace() || bytes[index] == b',') {
            index += 1;
        }
        if index >= bytes.len() {
            break;
        }
        let start = index;
        while index < bytes.len() && !bytes[index].is_ascii_whitespace() {
            index += 1;
        }
        let token = &value[start..index];
        let url = token.trim_end_matches(',');
        if url.is_empty() {
            continue;
        }
        if token.ends_with(',') {
            out.push(SrcsetUrl {
                url: url.to_owned(),
                descriptor: String::new(),
            });
            continue;
        }
        while index < bytes.len() && bytes[index].is_ascii_whitespace() {
            index += 1;
        }
        let descriptor_start = index;
        let mut parens = 0usize;
        while index < bytes.len() {
            match bytes[index] {
                b'(' => parens += 1,
                b')' if parens > 0 => parens -= 1,
                b',' if parens == 0 => break,
                _ => {}
            }
            index += 1;
        }
        out.push(SrcsetUrl {
            url: url.to_owned(),
            descriptor: value[descriptor_start..index].trim().to_owned(),
        });
        if index < bytes.len() && bytes[index] == b',' {
            index += 1;
        }
    }
    out
}

fn srcset_urls(value: &str) -> Vec<String> {
    parse_srcset(value)
        .into_iter()
        .map(|item| item.url)
        .collect()
}

fn collect_css_refs(css: &str, base_dir: &str, root: &str, out: &mut Vec<String>) {
    for record in scan_css(css) {
        push_ref(out, base_dir, &record.url, root);
    }
}

fn collect_html_refs(node: &Handle, base_dir: &str, root: &str, out: &mut Vec<String>) {
    let mut stack = vec![node.clone()];
    while let Some(node) = stack.pop() {
        if let NodeData::Element {
            name,
            attrs,
            template_contents,
            ..
        } = &node.data
        {
            let local = name.local.as_ref();
            let html_element = name.ns == ns!(html);
            let attrs = attrs.borrow();
            if let Some(style) = attr_value(&attrs, "style") {
                collect_css_refs(&style, base_dir, root, out);
            }
            match local {
                "link" if html_element => {
                    let rel = attr_value(&attrs, "rel")
                        .unwrap_or_default()
                        .to_ascii_lowercase();
                    let words: Vec<&str> = rel.split_whitespace().collect();
                    let skipped =
                        words.contains(&"alternate") || attr_value(&attrs, "disabled").is_some();
                    let wanted = !skipped
                        && words
                            .iter()
                            .any(|word| *word == "stylesheet" || *word == "icon");
                    if wanted && let Some(href) = attr_value(&attrs, "href") {
                        push_ref(out, base_dir, &href, root);
                    }
                }
                "img" | "source" => {
                    if let Some(src) = attr_value(&attrs, "src") {
                        push_ref(out, base_dir, &src, root);
                    }
                    if let Some(list) = attr_value(&attrs, "srcset") {
                        for url in srcset_urls(&list) {
                            push_ref(out, base_dir, &url, root);
                        }
                    }
                }
                "input" => {
                    if let Some(src) = attr_value(&attrs, "src") {
                        push_ref(out, base_dir, &src, root);
                    }
                }
                "video" => {
                    if let Some(src) = attr_value(&attrs, "src") {
                        push_ref(out, base_dir, &src, root);
                    }
                    if let Some(poster) = attr_value(&attrs, "poster") {
                        push_ref(out, base_dir, &poster, root);
                    }
                }
                "audio" | "track" => {
                    if let Some(src) = attr_value(&attrs, "src") {
                        push_ref(out, base_dir, &src, root);
                    }
                }
                "image" => {
                    if let Some(href) = attr_value(&attrs, "href") {
                        push_ref(out, base_dir, &href, root);
                    }
                }
                "style" => {
                    let css = text_of(&node);
                    collect_css_refs(&css, base_dir, root, out);
                }
                _ => {}
            }
            drop(attrs);
            if let Some(contents) = template_contents.borrow().as_ref() {
                stack.push(contents.clone());
            }
        }
        for child in node.children.borrow().iter().rev() {
            stack.push(child.clone());
        }
    }
}

async fn load_assets(
    config: &Config,
    session: &Session,
    refs: Vec<String>,
    root: &str,
    assets: &mut HashMap<String, Asset>,
) {
    let mut queue = VecDeque::new();
    let mut queued = HashSet::new();
    for path in refs {
        if queued.insert(path.clone()) {
            queue.push_back(path);
        }
    }
    let mut attempts = 0usize;
    let mut total = 0usize;
    let max_attempts = if session.host == "Local" {
        MAX_ASSET_ATTEMPTS
    } else {
        MAX_REMOTE_ASSET_ATTEMPTS
    };
    while let Some(path) = queue.pop_front() {
        if attempts >= max_attempts || total >= MAX_INLINED_BYTES {
            break;
        }
        attempts += 1;
        let (bytes, mime) = match files::asset(config, session, &path).await {
            Ok(asset) => asset,
            Err(error) => {
                if session.host != "Local" && error.status >= 500 {
                    break;
                }
                continue;
            }
        };
        if total.saturating_add(bytes.len()) > MAX_INLINED_BYTES {
            continue;
        }
        total += bytes.len();
        if mime == "text/css" {
            let text = String::from_utf8_lossy(&bytes).into_owned();
            let mut nested = Vec::new();
            collect_css_refs(&text, &parent_dir(&path), root, &mut nested);
            for child in nested {
                if queued.insert(child.clone()) {
                    queue.push_back(child);
                }
            }
            assets.insert(path, Asset::Css(text));
        } else {
            assets.insert(
                path,
                Asset::Data(format!("data:{mime};base64,{}", STANDARD.encode(&bytes))),
            );
        }
    }
}

/// The HTML parser drops one leading newline after `<pre>`, `<listing>` and
/// `<textarea>`. The serializer must add it back before writing the page.
fn preserve_element_newlines(root: &Handle) {
    let mut stack = vec![root.clone()];
    while let Some(node) = stack.pop() {
        if let NodeData::Element {
            name,
            template_contents,
            ..
        } = &node.data
        {
            if name.ns == ns!(html) && matches!(name.local.as_ref(), "pre" | "listing" | "textarea")
            {
                let first = node.children.borrow().first().cloned();
                if let Some(first) = first
                    && let NodeData::Text { contents } = &first.data
                {
                    let value = contents.borrow().to_string();
                    if value.starts_with('\n') {
                        *contents.borrow_mut() = tendril(&format!("\n{value}"));
                    }
                }
            }
            if let Some(contents) = template_contents.borrow().as_ref() {
                stack.push(contents.clone());
            }
        }
        for child in node.children.borrow().iter() {
            stack.push(child.clone());
        }
    }
}

/// rcdom keeps the children of a template outside its `children` list, and its
/// serializer does not visit them. Move a copy into the list before writing.
fn flatten_templates(root: &Handle) {
    let mut stack = vec![root.clone()];
    while let Some(node) = stack.pop() {
        let mut children = node.children.borrow().clone();
        if let NodeData::Element {
            template_contents, ..
        } = &node.data
            && let Some(contents) = template_contents.borrow().as_ref()
        {
            let inside = contents.children.borrow().clone();
            node.children.borrow_mut().extend(inside.iter().cloned());
            children.extend(inside);
        }
        stack.extend(children);
    }
}

/// The html5ever serializer keeps only the doctype name. Keep the original
/// declaration, with its public and system ids, so quirks mode does not change.
fn doctype_range(html: &str) -> Option<(usize, usize)> {
    let bytes = html.as_bytes();
    let mut index = if bytes.starts_with(&[0xEF, 0xBB, 0xBF]) {
        3
    } else {
        0
    };
    loop {
        while index < bytes.len() && bytes[index].is_ascii_whitespace() {
            index += 1;
        }
        if html[index..].starts_with("<!--") {
            let end = html[index + 4..].find("-->")?;
            index += 4 + end + 3;
        } else {
            break;
        }
    }
    if !starts_ci(&bytes[index..], b"<!doctype") {
        return None;
    }
    let mut quote = None;
    for (offset, &byte) in bytes[index..].iter().enumerate() {
        match (quote, byte) {
            (Some(open), b) if b == open => quote = None,
            (None, b'"' | b'\'') => quote = Some(byte),
            (None, b'>') => return Some((index, index + offset + 1)),
            _ => {}
        }
    }
    None
}

fn keep_doctype(original: &str, serialized: String) -> String {
    let Some((original_start, original_end)) = doctype_range(original) else {
        return serialized;
    };
    let Some((start, end)) = doctype_range(&serialized) else {
        return serialized;
    };
    format!(
        "{}{}{}",
        &serialized[..start],
        &original[original_start..original_end],
        &serialized[end..]
    )
}

fn rewrite_html(
    html: &str,
    base_dir: &str,
    root: &str,
    scripts: bool,
    assets: &HashMap<String, Asset>,
) -> Option<String> {
    let dom = parse_html(html, scripts);
    if !within_depth(&dom.document, MAX_HTML_DEPTH) {
        return None;
    }
    let mut state = CssState::default();
    rewrite_children(&dom.document, base_dir, root, assets, &mut state);
    preserve_element_newlines(&dom.document);
    flatten_templates(&dom.document);
    let mut out = Vec::new();
    let document: SerializableHandle = dom.document.clone().into();
    let opts = SerializeOpts {
        scripting_enabled: scripts,
        ..SerializeOpts::default()
    };
    serialize(&mut out, &document, opts).ok()?;
    let serialized = String::from_utf8(out).ok()?;
    Some(keep_doctype(html, serialized))
}

fn rewrite_children(
    parent: &Handle,
    base_dir: &str,
    root: &str,
    assets: &HashMap<String, Asset>,
    state: &mut CssState,
) {
    let children = parent.children.borrow().clone();
    let mut next = Vec::with_capacity(children.len());
    for child in children {
        if let Some(style) = stylesheet_replacement(&child, base_dir, root, assets, state) {
            next.push(style);
            continue;
        }
        rewrite_node(&child, base_dir, root, assets, state);
        next.push(child);
    }
    *parent.children.borrow_mut() = next;
}

fn stylesheet_replacement(
    node: &Handle,
    base_dir: &str,
    root: &str,
    assets: &HashMap<String, Asset>,
    state: &mut CssState,
) -> Option<Handle> {
    let NodeData::Element { name, attrs, .. } = &node.data else {
        return None;
    };
    if name.ns != ns!(html) || name.local.as_ref() != "link" {
        return None;
    }
    let attrs = attrs.borrow();
    let rel = attr_value(&attrs, "rel")?;
    let classes: Vec<String> = rel
        .split_whitespace()
        .map(str::to_ascii_lowercase)
        .collect();
    if !classes.iter().any(|word| word == "stylesheet")
        || classes.iter().any(|word| word == "alternate")
        || attr_value(&attrs, "disabled").is_some()
    {
        return None;
    }
    let href = attr_value(&attrs, "href")?;
    let path = resolve_asset_path(base_dir, &href, root)?;
    let remaining = MAX_INLINED_OUTPUT.saturating_sub(state.written);
    let limit = remaining.saturating_sub(16);
    if limit == 0 {
        return None;
    }
    let css = css_text(&path, root, assets, state, 0, limit)?;
    let escaped = escape_style_text(&css);
    let needed = escaped.len() + 16;
    if needed > remaining || !state.charge(needed) {
        return None;
    }
    let attrs = attrs
        .iter()
        .filter(|attr| style_attr_kept(attr))
        .cloned()
        .collect();
    Some(style_element(&escaped, attrs))
}

fn attr_carries_asset(tag: &str, key: &str) -> bool {
    match key {
        "src" => matches!(
            tag,
            "img" | "source" | "input" | "video" | "audio" | "track"
        ),
        "srcset" => matches!(tag, "img" | "source"),
        "poster" => tag == "video",
        "href" => tag == "image" || tag == "link",
        _ => false,
    }
}

fn rewrite_node(
    node: &Handle,
    base_dir: &str,
    root: &str,
    assets: &HashMap<String, Asset>,
    state: &mut CssState,
) {
    if element_name(node) == Some("style") {
        let raw = text_of(node);
        let limit = MAX_INLINED_OUTPUT.saturating_sub(state.written);
        if let Some(css) = rewrite_css(&raw, base_dir, root, assets, state, 0, limit) {
            let escaped = escape_style_text(&css);
            if state.charge(escaped.len()) {
                *node.children.borrow_mut() = vec![text_node(&escaped)];
            }
        }
        return;
    }
    if let NodeData::Element {
        name,
        attrs,
        template_contents,
        ..
    } = &node.data
    {
        let tag = name.local.as_ref();
        let html_element = name.ns == ns!(html);
        let mut list = attrs.borrow_mut();
        let link_icon = html_element
            && tag == "link"
            && attr_value(&list, "rel")
                .unwrap_or_default()
                .split_whitespace()
                .any(|word| word.eq_ignore_ascii_case("icon"));
        for attr in list.iter_mut() {
            let key = attr.name.local.as_ref();
            if key == "style" {
                let value = attr.value.to_string();
                let limit = MAX_INLINED_OUTPUT.saturating_sub(state.written);
                let Some(rewritten) = rewrite_css(&value, base_dir, root, assets, state, 0, limit)
                else {
                    continue;
                };
                if state.charge(rewritten.len()) {
                    set_attr(attr, &rewritten);
                }
                continue;
            }
            if !attr_carries_asset(tag, key) {
                continue;
            }
            if tag == "link" && !link_icon {
                continue;
            }
            let value = attr.value.to_string();
            let rewritten = if key == "srcset" {
                rewrite_srcset(&value, base_dir, root, assets, state)
            } else {
                rewrite_url_attr(&value, base_dir, root, assets, state)
            };
            if let Some(rewritten) = rewritten {
                set_attr(attr, &rewritten);
            }
        }
        drop(list);
        if let Some(contents) = template_contents.borrow().clone() {
            rewrite_children(&contents, base_dir, root, assets, state);
        }
    }
    rewrite_children(node, base_dir, root, assets, state);
}

fn rewrite_url_attr(
    url: &str,
    base_dir: &str,
    root: &str,
    assets: &HashMap<String, Asset>,
    state: &mut CssState,
) -> Option<String> {
    let path = resolve_asset_path(base_dir, url, root)?;
    let suffix = fragment_suffix(url);
    let remaining = MAX_INLINED_OUTPUT.saturating_sub(state.written);
    if remaining == 0 {
        return None;
    }
    match assets.get(&path)? {
        Asset::Data(data) => {
            let needed = data.len() + suffix.len();
            if needed > remaining || !state.charge(needed) {
                return None;
            }
            Some(format!("{data}{suffix}"))
        }
        Asset::Css(_) => {
            let limit = remaining.saturating_sub(suffix.len() + CSS_DATA_PREFIX.len() + 16);
            let css = css_text(&path, root, assets, state, 0, limit)?;
            let needed = CSS_DATA_PREFIX.len() + css.len().div_ceil(3) * 4 + suffix.len();
            if needed > remaining || !state.charge(needed) {
                return None;
            }
            Some(format!("{}{suffix}", css_data_url(&css)))
        }
    }
}

fn rewrite_srcset(
    value: &str,
    base_dir: &str,
    root: &str,
    assets: &HashMap<String, Asset>,
    state: &mut CssState,
) -> Option<String> {
    let mut changed = false;
    let parts: Vec<String> = parse_srcset(value)
        .into_iter()
        .map(|item| {
            let url = match rewrite_url_attr(&item.url, base_dir, root, assets, state) {
                Some(data) => {
                    changed = true;
                    data
                }
                None => item.url,
            };
            if item.descriptor.is_empty() {
                url
            } else {
                format!("{url} {}", item.descriptor)
            }
        })
        .collect();
    changed.then(|| parts.join(", "))
}

fn escape_style_text(css: &str) -> String {
    // A local stylesheet must not close the style element that now holds it.
    let lower = css.to_ascii_lowercase();
    let mut out = String::with_capacity(css.len());
    let mut last = 0;
    let mut index = 0;
    while let Some(offset) = lower[index..].find("</style") {
        let start = index + offset;
        out.push_str(&css[last..start]);
        out.push_str("<\\");
        last = start + 1;
        index = start + 7;
    }
    out.push_str(&css[last..]);
    out
}

fn css_data_url(css: &str) -> String {
    format!("{CSS_DATA_PREFIX}{}", STANDARD.encode(css.as_bytes()))
}

fn css_text(
    path: &str,
    root: &str,
    assets: &HashMap<String, Asset>,
    state: &mut CssState,
    depth: usize,
    limit: usize,
) -> Option<Rc<str>> {
    if depth > MAX_CSS_DEPTH {
        return None;
    }
    let key = (path.to_owned(), depth);
    if let Some(done) = state.memo.get(&key) {
        return (done.len() <= limit).then(|| done.clone());
    }
    let Asset::Css(raw) = assets.get(path)? else {
        return None;
    };
    if !state.visiting.insert(path.to_owned()) {
        return Some(Rc::from(""));
    }
    let rendered = rewrite_css(raw, &parent_dir(path), root, assets, state, depth, limit);
    state.visiting.remove(path);
    let rendered: Rc<str> = Rc::from(rendered?);
    if state.memo_bytes.saturating_add(rendered.len()) <= MAX_INLINED_OUTPUT {
        state.memo_bytes += rendered.len();
        state.memo.insert(key, rendered.clone());
    }
    Some(rendered)
}

fn rewrite_css(
    raw: &str,
    base_dir: &str,
    root: &str,
    assets: &HashMap<String, Asset>,
    state: &mut CssState,
    depth: usize,
    limit: usize,
) -> Option<String> {
    if raw.len() > limit {
        return None;
    }
    let records = scan_css(raw);
    if records.is_empty() {
        return Some(raw.to_owned());
    }
    let mut out = String::with_capacity(raw.len().min(limit));
    let mut last = 0;
    for record in records {
        let Some(path) = resolve_asset_path(base_dir, &record.url, root) else {
            continue;
        };
        let suffix = fragment_suffix(&record.url);
        let Some(asset) = assets.get(&path) else {
            continue;
        };
        let replacement = match asset {
            Asset::Data(url) => {
                let needed = 7 + url.len() + suffix.len();
                let prospective = out
                    .len()
                    .saturating_add(record.start.saturating_sub(last))
                    .saturating_add(needed);
                if prospective > limit {
                    continue;
                }
                format!("url(\"{url}{suffix}\")")
            }
            Asset::Css(_) => {
                let Some(css) = css_text(&path, root, assets, state, depth + 1, limit) else {
                    continue;
                };
                let needed = 7 + CSS_DATA_PREFIX.len() + css.len().div_ceil(3) * 4 + suffix.len();
                let prospective = out
                    .len()
                    .saturating_add(record.start.saturating_sub(last))
                    .saturating_add(needed);
                if prospective > limit {
                    continue;
                }
                format!("url(\"{}{suffix}\")", css_data_url(&css))
            }
        };
        out.push_str(&raw[last..record.start]);
        out.push_str(&replacement);
        last = record.end;
    }
    out.push_str(&raw[last..]);
    (out.len() <= limit).then_some(out)
}

fn starts_ci(bytes: &[u8], needle: &[u8]) -> bool {
    bytes.len() >= needle.len() && bytes[..needle.len()].eq_ignore_ascii_case(needle)
}

fn is_ident_byte(byte: u8) -> bool {
    byte.is_ascii_alphanumeric() || byte == b'_' || byte == b'-' || byte >= 0x80
}

fn skip_space_comments(bytes: &[u8], mut index: usize) -> usize {
    loop {
        while index < bytes.len() && bytes[index].is_ascii_whitespace() {
            index += 1;
        }
        if index + 1 < bytes.len() && bytes[index] == b'/' && bytes[index + 1] == b'*' {
            index += 2;
            while index + 1 < bytes.len() && !(bytes[index] == b'*' && bytes[index + 1] == b'/') {
                index += 1;
            }
            index = (index + 2).min(bytes.len());
        } else {
            return index;
        }
    }
}

fn css_escape(raw: &str, start: usize) -> Option<(usize, char)> {
    let bytes = raw.as_bytes();
    let mut index = start + 1;
    if index >= bytes.len() {
        return None;
    }
    if bytes[index].is_ascii_hexdigit() {
        let mut value = 0u32;
        let mut digits = 0;
        while index < bytes.len() && digits < 6 && bytes[index].is_ascii_hexdigit() {
            value = value * 16 + u32::from(hex_digit(bytes[index])?);
            index += 1;
            digits += 1;
        }
        if index < bytes.len() && bytes[index].is_ascii_whitespace() {
            if bytes[index] == b'\r' && index + 1 < bytes.len() && bytes[index + 1] == b'\n' {
                index += 2;
            } else {
                index += 1;
            }
        }
        let ch = char::from_u32(value)
            .filter(|ch| *ch != '\0' && !ch.is_control())
            .unwrap_or('\u{FFFD}');
        Some((index, ch))
    } else {
        let ch = raw[index..].chars().next()?;
        Some((index + ch.len_utf8(), ch))
    }
}

fn parse_css_string(raw: &str, start: usize) -> Option<(usize, String)> {
    let bytes = raw.as_bytes();
    let quote = *bytes.get(start)?;
    let mut index = start + 1;
    let mut out = String::new();
    while index < bytes.len() {
        let byte = bytes[index];
        if byte == quote {
            return Some((index + 1, out));
        }
        if byte == b'\\' {
            if index + 1 >= bytes.len() {
                return None;
            }
            if bytes[index + 1] == b'\n' || bytes[index + 1] == b'\r' {
                index += 2;
                if bytes[index - 1] == b'\r' && index < bytes.len() && bytes[index] == b'\n' {
                    index += 1;
                }
                continue;
            }
            let (next, ch) = css_escape(raw, index)?;
            out.push(ch);
            index = next;
        } else {
            let ch = raw[index..].chars().next()?;
            out.push(ch);
            index += ch.len_utf8();
        }
    }
    None
}

fn parse_css_url(raw: &str, start: usize) -> Option<(usize, String)> {
    let bytes = raw.as_bytes();
    let mut index = start + 4;
    while index < bytes.len() && bytes[index].is_ascii_whitespace() {
        index += 1;
    }
    let (end, url) = if matches!(bytes.get(index), Some(b'"' | b'\'')) {
        parse_css_string(raw, index)?
    } else {
        let mut out = String::new();
        loop {
            let byte = *bytes.get(index)?;
            if byte == b')' {
                break;
            }
            if byte == b'\\' {
                let (next, ch) = css_escape(raw, index)?;
                out.push(ch);
                index = next;
                continue;
            }
            if byte.is_ascii_whitespace() {
                let mut next = index;
                while next < bytes.len() && bytes[next].is_ascii_whitespace() {
                    next += 1;
                }
                if bytes.get(next) == Some(&b')') {
                    index = next;
                    break;
                }
                return None;
            }
            if matches!(byte, b'"' | b'\'' | b'(') {
                return None;
            }
            let ch = raw[index..].chars().next()?;
            out.push(ch);
            index += ch.len_utf8();
        }
        (index, out)
    };
    let mut close = end;
    while close < bytes.len() && bytes[close].is_ascii_whitespace() {
        close += 1;
    }
    (bytes.get(close) == Some(&b')')).then(|| (close + 1, url.trim().to_owned()))
}

fn scan_css(raw: &str) -> Vec<CssUrl> {
    let bytes = raw.as_bytes();
    let mut out = Vec::new();
    let mut index = 0;
    while index < bytes.len() {
        if bytes[index] == b'/' && index + 1 < bytes.len() && bytes[index + 1] == b'*' {
            index += 2;
            while index + 1 < bytes.len() && !(bytes[index] == b'*' && bytes[index + 1] == b'/') {
                index += 1;
            }
            index = (index + 2).min(bytes.len());
            continue;
        }
        if bytes[index] == b'"' || bytes[index] == b'\'' {
            index = parse_css_string(raw, index)
                .map(|(end, _)| end)
                .unwrap_or(bytes.len());
            continue;
        }
        if bytes[index] == b'\\' {
            index = css_escape(raw, index)
                .map(|(end, _)| end)
                .unwrap_or(bytes.len());
            continue;
        }
        if bytes[index] == b'@'
            && starts_ci(&bytes[index..], b"@import")
            && bytes
                .get(index + 7)
                .is_none_or(|byte| !is_ident_byte(*byte))
        {
            let next = skip_space_comments(bytes, index + 7);
            if matches!(bytes.get(next), Some(b'"' | b'\''))
                && let Some((end, url)) = parse_css_string(raw, next)
            {
                out.push(CssUrl {
                    start: next,
                    end,
                    url,
                });
                index = end;
                continue;
            }
            index += 7;
            continue;
        }
        if (bytes[index] == b'u' || bytes[index] == b'U')
            && starts_ci(&bytes[index..], b"url(")
            && (index == 0 || !is_ident_byte(bytes[index - 1]))
            && let Some((end, url)) = parse_css_url(raw, index)
        {
            out.push(CssUrl {
                start: index,
                end,
                url,
            });
            index = end;
            continue;
        }
        let ch = raw[index..]
            .chars()
            .next()
            .expect("valid character boundary");
        index += ch.len_utf8();
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn setup() -> (tempfile::TempDir, Config, Session) {
        let dir = tempfile::tempdir().unwrap();
        let work = dir.path().join("site");
        std::fs::create_dir_all(work.join("docs")).unwrap();
        let mut config = Config::default();
        config.agents.state_dir = dir.path().join("state");
        let session = Session {
            session_id: "s".into(),
            runtime: "claude".into(),
            host: "Local".into(),
            pane_id: "%1".into(),
            agent_pid: 1,
            cwd: work.to_string_lossy().into_owned(),
            ..Session::default()
        };
        (dir, config, session)
    }

    #[tokio::test]
    async fn a_page_takes_its_local_styles_pictures_and_imports() {
        let (dir, config, session) = setup();
        let work = dir.path().join("site");
        std::fs::create_dir_all(work.join("img")).unwrap();
        let svg = r#"<svg xmlns="http://www.w3.org/2000/svg" width="4" height="4"></svg>"#;
        std::fs::write(work.join("img/dot.svg"), svg).unwrap();
        std::fs::write(work.join("docs/more.css"), "#more { color: rgb(7, 8, 9); }").unwrap();
        std::fs::write(
            work.join("docs/style.css"),
            "@import \"more.css\";\n#box { background: url(\"../img/dot.svg\"); }\n",
        )
        .unwrap();
        let html = r#"<!doctype html><html><head><link rel="stylesheet" href="style.css" media="screen"></head><body><img id="dot" src="../img/dot.svg"><div id="box" style="background: url('../img/dot.svg')"></div></body></html>"#;
        let path = work.join("docs/page.html");
        let page = inline_local(&config, &session, path.to_str().unwrap(), html, false).await;
        assert!(page.contains("<style media=\"screen\">"), "{page}");
        assert!(
            page.contains("@import url(\"data:text/css;base64,"),
            "{page}"
        );
        assert!(
            page.contains("#box { background: url(\"data:image/svg+xml;base64,"),
            "{page}"
        );
        let image = format!("data:image/svg+xml;base64,{}", STANDARD.encode(svg));
        assert!(page.matches(&image).count() >= 3, "{page}");
        assert!(!page.contains("href=\"style.css\""), "{page}");
        assert!(page.starts_with("<!doctype html>"), "{page}");
    }

    #[tokio::test]
    async fn a_page_stays_sealed_to_outside_and_external_files() {
        let (dir, config, session) = setup();
        let work = dir.path().join("site");
        std::fs::write(
            dir.path().join("secret.css"),
            "#secret { color: rgb(9, 9, 9); }",
        )
        .unwrap();
        std::fs::write(work.join("docs/style.css"), "p { color: green; }").unwrap();
        let html = r#"<!doctype html><html><head><link rel="stylesheet" href="style.css"><link rel="stylesheet" href="../secret.css"><link rel="stylesheet" href="https://example.invalid/a.css"></head><body><p>x</p></body></html>"#;
        let path = work.join("docs/page.html");
        let page = inline_local(&config, &session, path.to_str().unwrap(), html, false).await;
        assert!(page.contains("p { color: green; }"), "{page}");
        assert!(!page.contains("#secret"), "{page}");
        assert!(page.contains("href=\"../secret.css\""), "{page}");
        assert!(page.contains("https://example.invalid/a.css"), "{page}");
        assert!(!page.contains("example.invalid\" data:"), "{page}");
    }

    #[tokio::test]
    async fn a_local_style_cannot_close_its_style_element() {
        let (dir, config, session) = setup();
        let work = dir.path().join("site");
        std::fs::write(
            work.join("docs/style.css"),
            "p::after { content: \"</style><script>alert(1)</script>\"; }",
        )
        .unwrap();
        let html = r#"<!doctype html><html><head><link rel="stylesheet" href="style.css"></head><body><p>x</p></body></html>"#;
        let path = work.join("docs/page.html");
        let page = inline_local(&config, &session, path.to_str().unwrap(), html, false).await;
        assert!(!page.contains("</style><script"), "{page}");
        assert_eq!(page.matches("</style>").count(), 1, "{page}");
        assert!(page.contains(r#"<\/style>"#), "{page}");
    }

    #[tokio::test]
    async fn a_base_element_moves_the_local_folder() {
        let (dir, config, session) = setup();
        let work = dir.path().join("site");
        std::fs::create_dir_all(work.join("assets")).unwrap();
        std::fs::write(work.join("assets/style.css"), "p { color: teal; }").unwrap();
        let html = r#"<!doctype html><html><head><base href="../assets/"><link rel="stylesheet" href="style.css"></head><body><p>x</p></body></html>"#;
        let path = work.join("docs/page.html");
        let page = inline_local(&config, &session, path.to_str().unwrap(), html, false).await;
        assert!(page.contains("p { color: teal; }"), "{page}");
    }

    #[tokio::test]
    async fn a_dot_base_href_is_a_directory() {
        let (dir, config, session) = setup();
        let work = dir.path().join("site");
        std::fs::create_dir_all(work.join("docs/sub/sub")).unwrap();
        std::fs::write(work.join("docs/style.css"), "p { color: docs; }").unwrap();
        std::fs::write(work.join("docs/sub/style.css"), "p { color: sub; }").unwrap();
        std::fs::write(work.join("docs/sub/sub/style.css"), "p { color: nested; }").unwrap();
        let path = work.join("docs/sub/page.html");
        for (base, color) in [(".", "sub"), ("..", "docs"), ("sub/.", "nested")] {
            let html = format!(
                r#"<!doctype html><html><head><base href="{base}"><link rel="stylesheet" href="style.css"></head><body><p>x</p></body></html>"#
            );
            let page = inline_local(&config, &session, path.to_str().unwrap(), &html, false).await;
            assert!(page.contains(&format!("color: {color};")), "{base}: {page}");
        }
    }

    #[tokio::test]
    async fn a_deep_page_keeps_the_original_html_without_recursion() {
        let (dir, config, session) = setup();
        let work = dir.path().join("site");
        std::fs::write(work.join("docs/pic.svg"), "<svg/>").unwrap();
        let html = format!(
            "<!doctype html><html><body>{}<img src=\"pic.svg\">{}</body></html>",
            "<div>".repeat(300),
            "</div>".repeat(300)
        );
        let path = work.join("docs/page.html");
        let page = inline_local(&config, &session, path.to_str().unwrap(), &html, false).await;
        assert_eq!(page, html);
    }

    #[tokio::test]
    async fn templates_and_a_legacy_doctype_survive_the_rewrite() {
        let (dir, config, session) = setup();
        let work = dir.path().join("site");
        std::fs::write(work.join("docs/style.css"), "p { color: green; }").unwrap();
        let doctype = r#"<!DOCTYPE HTML PUBLIC "-//W3C//DTD HTML 4.01 Transitional//EN" "http://www.w3.org/TR/html4/loose.dtd">"#;
        let html = format!(
            r#"{doctype}<html><head><link rel="stylesheet" href="style.css"></head><body><template id="row"><p>Hello</p></template></body></html>"#
        );
        let path = work.join("docs/page.html");
        let page = inline_local(&config, &session, path.to_str().unwrap(), &html, false).await;
        assert!(page.starts_with(doctype), "{page}");
        assert!(
            page.contains(r#"<template id="row"><p>Hello</p></template>"#),
            "{page}"
        );
    }

    #[tokio::test]
    async fn a_link_is_rewritten_only_inside_html() {
        let (dir, config, session) = setup();
        let work = dir.path().join("site");
        std::fs::write(work.join("docs/style.css"), "p { color: green; }").unwrap();
        std::fs::write(work.join("docs/evil.css"), "#evil { color: red; }").unwrap();
        let html = r#"<!doctype html><html><head><link rel="stylesheet" href="style.css"></head><body><a rel="stylesheet" href="evil.css">Theme</a><svg><link rel="stylesheet" href="evil.css"></svg></body></html>"#;
        let path = work.join("docs/page.html");
        let page = inline_local(&config, &session, path.to_str().unwrap(), html, false).await;
        assert!(page.contains(">Theme</a>"), "{page}");
        assert!(!page.contains("#evil"), "{page}");
        assert!(!page.contains("<svg><style"), "{page}");
    }

    #[tokio::test]
    async fn missing_references_do_not_use_up_the_asset_budget() {
        let (dir, config, session) = setup();
        let work = dir.path().join("site");
        let svg = r#"<svg xmlns="http://www.w3.org/2000/svg"/>"#;
        std::fs::write(work.join("docs/pic.svg"), svg).unwrap();
        let missing: String = (0..70)
            .map(|number| format!(r#"<img src="missing{number}.svg">"#))
            .collect();
        let html = format!(
            r#"<!doctype html><html><body>{missing}<img id="real" src="pic.svg"></body></html>"#
        );
        let path = work.join("docs/page.html");
        let page = inline_local(&config, &session, path.to_str().unwrap(), &html, false).await;
        let image = format!("data:image/svg+xml;base64,{}", STANDARD.encode(svg));
        assert!(page.contains(&image), "{page}");
    }

    #[tokio::test]
    async fn srcset_keeps_commas_and_local_candidates() {
        let (dir, config, session) = setup();
        let work = dir.path().join("site");
        let comma = r#"<svg xmlns="http://www.w3.org/2000/svg" id="comma"/>"#;
        let pic = r#"<svg xmlns="http://www.w3.org/2000/svg" id="pic"/>"#;
        std::fs::write(work.join("docs/a,b.svg"), comma).unwrap();
        std::fs::write(work.join("docs/pic.svg"), pic).unwrap();
        let path = work.join("docs/page.html");
        let html = r#"<!doctype html><html><body><img srcset="a,b.svg 1x"><img srcset="data:image/svg+xml;base64,PHN2Zy8+ 1x, pic.svg 2x"></body></html>"#;
        let page = inline_local(&config, &session, path.to_str().unwrap(), html, false).await;
        let comma_url = format!("data:image/svg+xml;base64,{}", STANDARD.encode(comma));
        let pic_url = format!("data:image/svg+xml;base64,{}", STANDARD.encode(pic));
        assert!(
            page.contains(&format!("srcset=\"{comma_url} 1x\"")),
            "{page}"
        );
        assert!(
            page.contains("data:image/svg+xml;base64,PHN2Zy8+ 1x, "),
            "{page}"
        );
        assert!(page.contains(&format!("{pic_url} 2x")), "{page}");
    }

    #[tokio::test]
    async fn an_escaped_quote_does_not_hide_a_css_url() {
        let (dir, config, session) = setup();
        let work = dir.path().join("site");
        let svg = r#"<svg xmlns="http://www.w3.org/2000/svg"/>"#;
        std::fs::write(work.join("docs/pic.svg"), svg).unwrap();
        let html = r#"<!doctype html><html><head><style>.a\"b{color:red} q{background:url(pic.svg)}</style></head><body><p>x</p></body></html>"#;
        let path = work.join("docs/page.html");
        let page = inline_local(&config, &session, path.to_str().unwrap(), html, false).await;
        let image = format!("data:image/svg+xml;base64,{}", STANDARD.encode(svg));
        assert!(page.contains(&image), "{page}");
    }

    #[tokio::test]
    async fn a_remote_style_root_base_still_loads_local_files() {
        let (dir, config, session) = setup();
        let work = dir.path().join("site");
        let svg = r#"<svg xmlns="http://www.w3.org/2000/svg"/>"#;
        std::fs::write(work.join("pic.png"), svg).unwrap();
        let html = r#"<!doctype html><html><head><base href="./"></head><body><img src="pic.png"></body></html>"#;
        let page = inline_local(&config, &session, "page.html", html, false).await;
        let image = format!("data:image/png;base64,{}", STANDARD.encode(svg));
        assert!(page.contains(&image), "{page}");
    }

    #[tokio::test]
    async fn an_at_sign_in_a_relative_asset_name_is_not_stripped() {
        let (dir, config, session) = setup();
        let work = dir.path().join("site");
        let at_svg = r#"<svg xmlns="http://www.w3.org/2000/svg" id="at"/>"#;
        let plain_svg = r#"<svg xmlns="http://www.w3.org/2000/svg" id="plain"/>"#;
        std::fs::write(work.join("@logo.svg"), at_svg).unwrap();
        std::fs::write(work.join("logo.svg"), plain_svg).unwrap();
        let html = r#"<!doctype html><html><body><img src="@logo.svg"></body></html>"#;
        let page = inline_local(&config, &session, "page.html", html, false).await;
        let image = format!("data:image/svg+xml;base64,{}", STANDARD.encode(at_svg));
        assert!(page.contains(&image), "{page}");
        assert!(!page.contains(&STANDARD.encode(plain_svg)), "{page}");
    }

    #[tokio::test]
    async fn pre_and_textarea_keep_their_first_blank_line() {
        let (dir, config, session) = setup();
        let work = dir.path().join("site");
        std::fs::write(work.join("docs/pic.svg"), "<svg/>").unwrap();
        let html = "<!doctype html><html><body><img src=\"pic.svg\"><pre>\n\nline1\nline2</pre><textarea>\n\nvalue</textarea></body></html>";
        let path = work.join("docs/page.html");
        let page = inline_local(&config, &session, path.to_str().unwrap(), html, false).await;
        assert!(page.contains("<pre>\n\nline1\nline2</pre>"), "{page}");
        assert!(page.contains("<textarea>\n\nvalue</textarea>"), "{page}");
    }

    #[tokio::test]
    async fn a_stylesheet_cached_at_a_deep_level_is_not_reused_at_the_top() {
        let (dir, config, session) = setup();
        let work = dir.path().join("site");
        for (name, next) in [("a", "b"), ("b", "c"), ("c", "d"), ("d", "e")] {
            std::fs::write(
                work.join(format!("docs/{name}.css")),
                format!("@import \"{next}.css\";"),
            )
            .unwrap();
        }
        let final_css = "#f { color: rgb(1, 1, 1); }";
        std::fs::write(work.join("docs/f.css"), final_css).unwrap();
        std::fs::write(
            work.join("docs/e.css"),
            "@import \"f.css\"; #e { color: red; }",
        )
        .unwrap();
        let html = r#"<!doctype html><html><head><link rel="stylesheet" href="a.css"><link rel="stylesheet" href="e.css"></head><body><p>x</p></body></html>"#;
        let path = work.join("docs/page.html");
        let page = inline_local(&config, &session, path.to_str().unwrap(), html, false).await;
        assert_eq!(page.matches("<style>").count(), 2, "{page}");
        assert!(
            page.contains(&STANDARD.encode(final_css.as_bytes())),
            "{page}"
        );
    }
}
