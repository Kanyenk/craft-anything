//! The parsed OpenAPI document: one host's base URL and its operations.

use serde_json::{Value, json};
use std::collections::BTreeSet;

/// Default base URL when the captured host was redacted: a reserved, unusable name.
pub(super) const REDACTED_BASE_URL: &str = "https://example.invalid";

const METHODS: &[&str] = &["get", "put", "post", "delete", "options", "head", "patch", "trace"];

pub(super) struct HostApi {
    pub(super) host: String,
    pub(super) base_url: String,
    pub(super) operations: Vec<Operation>,
}

pub(super) struct Operation {
    pub(super) method: String,
    pub(super) path: String,
    pub(super) op_id: String,
    pub(super) path_params: Vec<PathParam>,
    pub(super) query_params: Vec<QueryParam>,
    pub(super) header_params: Vec<HeaderParam>,
    pub(super) body: Option<Body>,
    pub(super) responses: Vec<Response>,
    pub(super) samples: u64,
}

impl Operation {
    /// True when every response is a static file (page, script, style, image, font or media).
    pub(super) fn is_static(&self) -> bool {
        !self.responses.is_empty() && self.responses.iter().all(Response::is_static)
    }
}

#[derive(Clone)]
pub(super) struct PathParam {
    pub(super) name: String,
    pub(super) schema: Value,
}

pub(super) struct QueryParam {
    pub(super) name: String,
    pub(super) required: bool,
    pub(super) schema: Value,
}

pub(super) struct HeaderParam {
    pub(super) name: String,
    pub(super) required: bool,
    pub(super) schema: Value,
}

pub(super) struct Body {
    pub(super) mime: String,
    pub(super) required: bool,
    pub(super) schema: Value,
}

pub(super) struct Response {
    pub(super) status: String,
    pub(super) schema: Option<Value>,
    /// Media types in the response content, lowercased without parameters.
    pub(super) mimes: Vec<String>,
}

impl Response {
    fn is_static(&self) -> bool {
        !self.mimes.is_empty() && self.mimes.iter().all(|mime| is_static_mime(mime))
    }
}

impl HostApi {
    pub(super) fn parse(host: &str, openapi: &Value) -> Self {
        let url = openapi
            .pointer("/servers/0/url")
            .and_then(Value::as_str)
            .filter(|s| !s.is_empty())
            .map(str::to_string)
            .unwrap_or_else(|| format!("https://{host}"));
        let base_url = if host.contains("[redacted]") || url.contains("[redacted]") { REDACTED_BASE_URL.to_string() } else { url };
        let mut operations = Vec::new();
        if let Some(paths) = openapi.get("paths").and_then(Value::as_object) {
            for (path, item) in paths {
                let Some(methods) = item.as_object() else { continue };
                let common = item.get("parameters").and_then(Value::as_array);
                for (method, op) in methods {
                    let method = method.to_ascii_lowercase();
                    if !METHODS.contains(&method.as_str()) || !op.is_object() {
                        continue;
                    }
                    operations.push(operation_from(method, path, op, openapi, common));
                }
            }
        }
        operations.sort_by(|a, b| (a.path.as_str(), a.method.as_str()).cmp(&(b.path.as_str(), b.method.as_str())));
        HostApi { host: host.to_string(), base_url, operations }
    }

    pub(super) fn samples(&self) -> u64 {
        self.operations.iter().map(|o| o.samples).sum()
    }
}

fn operation_from(method: String, path: &str, op: &Value, root: &Value, common: Option<&Vec<Value>>) -> Operation {
    let op_id =
        op.get("operationId").and_then(Value::as_str).filter(|s| !s.is_empty()).map(str::to_string).unwrap_or_else(|| fallback_operation_id(&method, path));
    let samples = op.get("x-observed-samples").and_then(Value::as_u64).unwrap_or(0);
    let mut path_map: Vec<PathParam> = Vec::new();
    let mut query_params = Vec::new();
    let mut header_params = Vec::new();
    let mut seen_params: BTreeSet<(String, String)> = BTreeSet::new();
    let own = op.get("parameters").and_then(Value::as_array);
    for p in own.into_iter().flatten().chain(common.into_iter().flatten()) {
        let p = resolve_refs(root, p);
        let Some(name) = p.get("name").and_then(Value::as_str) else { continue };
        let Some(location) = p.get("in").and_then(Value::as_str) else { continue };
        if !seen_params.insert((location.to_string(), name.to_string())) {
            continue;
        }
        let schema = p.get("schema").map(|s| resolve_refs(root, s)).unwrap_or_else(|| json!({}));
        let required = p.get("required").and_then(Value::as_bool).unwrap_or(false);
        match location {
            "path" => path_map.push(PathParam { name: name.to_string(), schema }),
            "query" => query_params.push(QueryParam { name: name.to_string(), required, schema }),
            "header" if !is_standard_header(name) => header_params.push(HeaderParam { name: name.to_string(), required, schema }),
            _ => {}
        }
    }
    // Path parameters in the order of the path template; a placeholder with no declaration keeps
    // an open schema.
    let mut path_params: Vec<PathParam> = Vec::new();
    let mut seen: BTreeSet<String> = BTreeSet::new();
    let mut rest = path;
    while let Some(open) = rest.find('{') {
        let after = &rest[open + 1..];
        let Some(close) = after.find('}') else { break };
        let name = &after[..close];
        if seen.insert(name.to_string()) {
            let param = path_map.iter().find(|p| p.name == name).cloned().unwrap_or(PathParam { name: name.to_string(), schema: serde_json::json!({}) });
            path_params.push(param);
        }
        rest = &after[close + 1..];
    }
    let body = op.get("requestBody").and_then(|rb| {
        let rb = resolve_refs(root, rb);
        let content = rb.get("content").and_then(Value::as_object)?;
        let (mime, media) = pick_media(content)?;
        Some(Body {
            mime: mime.to_string(),
            required: rb.get("required").and_then(Value::as_bool).unwrap_or(false),
            schema: media.get("schema").map(|s| resolve_refs(root, s)).unwrap_or_else(|| json!({})),
        })
    });
    let mut responses = Vec::new();
    if let Some(map) = op.get("responses").and_then(Value::as_object) {
        for (status, response) in map {
            let response = resolve_refs(root, response);
            let content = response.get("content").and_then(Value::as_object);
            let mimes: Vec<String> =
                content.into_iter().flat_map(|c| c.keys()).map(|mime| mime.split(';').next().unwrap_or("").trim().to_ascii_lowercase()).collect();
            let schema = content.and_then(pick_media).and_then(|(_, media)| media.get("schema").map(|s| resolve_refs(root, s)));
            responses.push(Response { status: status.clone(), schema, mimes });
        }
    }
    Operation { method, path: path.to_string(), op_id, path_params, query_params, header_params, body, responses, samples }
}

/// Headers the client sets itself: never generated as operation options.
fn is_standard_header(name: &str) -> bool {
    matches!(
        name.to_ascii_lowercase().as_str(),
        "accept"
            | "accept-encoding"
            | "authorization"
            | "connection"
            | "content-length"
            | "content-type"
            | "cookie"
            | "host"
            | "origin"
            | "referer"
            | "user-agent"
    )
}

/// Replace every local `$ref` ("#/components/...") with its target so schemas can be walked
/// directly. A recursive reference becomes an empty schema (any), bounded in depth and in the
/// total number of nodes so a small document cannot expand exponentially.
fn resolve_refs(root: &Value, schema: &Value) -> Value {
    fn walk(root: &Value, value: &Value, stack: &mut Vec<String>, depth: usize, budget: &mut usize) -> Value {
        if depth > 32 || *budget == 0 {
            return json!({});
        }
        *budget -= 1;
        match value {
            Value::Object(map) => {
                if let Some(reference) = map.get("$ref").and_then(Value::as_str) {
                    let Some(pointer) = reference.strip_prefix('#') else { return json!({}) };
                    if stack.iter().any(|seen| seen == reference) {
                        return json!({});
                    }
                    let Some(target) = root.pointer(pointer) else { return json!({}) };
                    stack.push(reference.to_string());
                    let resolved = walk(root, target, stack, depth + 1, budget);
                    stack.pop();
                    return resolved;
                }
                let mut out = serde_json::Map::new();
                for (key, child) in map {
                    out.insert(key.clone(), walk(root, child, stack, depth + 1, budget));
                }
                Value::Object(out)
            }
            Value::Array(items) => Value::Array(items.iter().map(|item| walk(root, item, stack, depth + 1, budget)).collect()),
            other => other.clone(),
        }
    }
    let mut budget = 4096;
    walk(root, schema, &mut Vec::new(), 0, &mut budget)
}

fn fallback_operation_id(method: &str, path: &str) -> String {
    let mut id = method.to_string();
    for seg in path.split('/').filter(|s| !s.is_empty()) {
        id.push('_');
        if let Some(name) = seg.strip_prefix('{').and_then(|s| s.strip_suffix('}')) {
            id.push_str("by_");
            id.push_str(name);
        } else {
            id.push_str(seg);
        }
    }
    id
}

fn pick_media(content: &serde_json::Map<String, Value>) -> Option<(&str, &Value)> {
    for preferred in ["application/json", "application/x-www-form-urlencoded", "multipart/form-data"] {
        if let Some((key, media)) = content.get_key_value(preferred) {
            return Some((key.as_str(), media));
        }
    }
    content.iter().next().map(|(key, media)| (key.as_str(), media))
}

/// A file a page loaded or a document the browser navigated to, not an API answer.
fn is_static_mime(mime: &str) -> bool {
    let base = mime.split(';').next().unwrap_or("").trim().to_ascii_lowercase();
    base.starts_with("image/")
        || base.starts_with("font/")
        || base.starts_with("audio/")
        || base.starts_with("video/")
        || matches!(
            base.as_str(),
            "text/css"
                | "text/html"
                | "application/xhtml+xml"
                | "text/javascript"
                | "application/javascript"
                | "application/x-javascript"
                | "application/ecmascript"
                | "text/ecmascript"
                | "application/wasm"
                | "application/font-woff"
                | "application/font-woff2"
                | "application/x-font-woff"
                | "application/x-font-ttf"
                | "application/x-font-truetype"
                | "application/vnd.ms-fontobject"
        )
}

pub(super) fn host_wanted(host: &str, only: &[String]) -> bool {
    only.is_empty() || only.iter().any(|h| h.eq_ignore_ascii_case(host) || host.split(':').next().is_some_and(|name| h.eq_ignore_ascii_case(name)))
}
