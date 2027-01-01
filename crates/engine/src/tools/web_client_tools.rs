//! Typed API clients written from a network capture or an OpenAPI document, offline: Python or
//! TypeScript source per host with types from the observed or described shapes, a README per
//! client, a manifest and an offline check against a local stand-in server. No body value, cookie
//! or credential is written, and the captured site is never contacted.

use super::artifact_tools::{abs_path, create_absent_dir, env, read_capped, write_new_file};
use super::web_client_call::{self, CallTarget, EnvCredentials, LiveCall, encode_path_value};
use super::web_client_verify::{summary as verification_summary, verify_clients};
use super::web_tools::{ExportCounts, export_har_openapi, without_hidden_values};
use crate::tool::{Ctx, Effects, Requires, ToolOutput, ToolSpec, Toolset, parse_params, schema_of};
use craft_anything_analysis::web_client::{
    CLIENT_FORMAT, CLIENT_VERSION, ClientOptions as GenerateOptions, Language as ClientLanguageKind, MAX_BYTES, MAX_OPERATIONS, generate_clients, root_readme,
};
use craft_anything_evidence::{
    Authority, Confidence, Coverage, CoverageStatus, ErrorCode, EvidenceBuilder, Limitation, Location, Subject, ToolError, sha256_hex,
};
use craft_anything_platform::api_credentials::{ApiCredentialStore, CredentialSlot, StoredApiCredentials};
use schemars::JsonSchema;
use serde::Deserialize;
use serde_json::{Value, json};
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::time::Duration;
use yaml_rust2::{Yaml, YamlLoader};

pub fn specs() -> Vec<ToolSpec> {
    vec![
        ToolSpec {
            id: "web_api_client_export",
            title: "Export a typed API client",
            summary: "Read a HAR capture or an OpenAPI 3 document (JSON or YAML) and write a typed API client for each host into a new folder: Python 3.11+ (standard library only) or TypeScript (fetch) source with one method per operation, request, query, header and response types from the observed or described shapes, a README per client and manifest.json. Only paths, parameter and field names and types are kept: no body value, cookie or credential is written. The client reads its base URL, bearer token and cookie from the environment (API_BASE_URL, API_TOKEN, API_COOKIE) or constructor arguments. After writing, it compiles the client when python3, tsc or bun is on PATH and, when a runtime is available, calls each method once against a local stand-in HTTP server (method, path, query, body, content type and a 404 answer are checked); the manifest records the result and the captured site is never contacted. only_hosts narrows the hosts, literal_segments keeps route words as written (HAR only), static files (pages, scripts, styles, images, fonts, media) are skipped unless include_static is set.",
            beginner: "Turn a saved network recording or an API description into a typed client for the API it shows, without exposing passwords or personal data, and check the client offline.",
            toolset: Toolset::Formats,
            effects: Effects::EVIDENCE.union(Effects::WRITES_FILESYSTEM).union(Effects::LAUNCHES_PROCESS).union(Effects::CARRIES_TARGET_CONTENT),
            requires: Requires::Nothing,
            input_schema: schema_of::<ApiClientExportParams>,
            run: web_api_client_export,
        },
        ToolSpec {
            id: "web_api_client_show",
            title: "Inspect an exported API client",
            summary: "Read an API client export folder back, offline and read-only: manifest.json, the root README, each client's README and file list, its operations (method, path, generated method name, samples, statuses) and the offline verification result. No code runs and no network is contacted.",
            beginner: "See what an exported API client contains without running it.",
            toolset: Toolset::Formats,
            effects: Effects::EVIDENCE,
            requires: Requires::Nothing,
            input_schema: schema_of::<ApiClientShowParams>,
            run: web_api_client_show,
        },
        ToolSpec {
            id: "web_api_client_call",
            title: "Call an exported API client",
            summary: "Call one operation of an exported API client once, on request: it needs your OK and contacts the site named by the client (or base_url). The bearer token and cookie come from API_TOKEN and API_COOKIE in the environment (or the system keychain when use_stored_credentials is true), never from params; Authorization, Cookie and credential-like headers are refused. Only the named operation runs, once, with no retry and no redirect followed (a 3xx answer comes back as its HTTP status). The result holds the outcome (2xx or the HTTP status), the body (bounded to 64 KiB) and timing. The project journal gets an api_client_call entry with the method, path template, called base URL, outcome, status and sizes only: no token, cookie, header value or body value. body is JSON text; path_params, query and headers are JSON objects.",
            beginner: "Make one test call from an exported API client to the real service, with your OK, without putting your password or session in the settings.",
            toolset: Toolset::Formats,
            effects: Effects::MUTATES_SESSION
                .union(Effects::ACCESSES_NETWORK)
                .union(Effects::LAUNCHES_PROCESS)
                .union(Effects::EXECUTES_FOREIGN_CODE)
                .union(Effects::CARRIES_TARGET_CONTENT),
            requires: Requires::Nothing,
            input_schema: schema_of::<ApiClientCallParams>,
            run: web_api_client_call,
        },
        ToolSpec {
            id: "web_api_client_credentials_set",
            title: "Save API client credentials",
            summary: "Save the bearer token (`api_token` for API_TOKEN) and/or the cookie (`api_cookie` for API_COOKIE) that live web_api_client_call requests use when use_stored_credentials is true, in the system keychain (never in settings, project files or the journal). Values are trimmed; empty values are ignored, at least one non-empty value is required, and a value with a line break or NUL character is refused before anything is stored. Needs an unlocked system keychain. On the CLI, pass them in JSON on standard input (`--json -`) so they do not appear on the command line. The result holds only `api_token_stored` and `api_cookie_stored` booleans; the credential values are never returned or shown in logs. Saved entries stay until web_api_client_credentials_forget removes them.",
            beginner: "Save the login token and cookie that exported API clients use for live calls in your computer's keychain, so they stay out of files and settings.",
            toolset: Toolset::Formats,
            effects: Effects::WRITES_FILESYSTEM,
            requires: Requires::Nothing,
            input_schema: schema_of::<ApiClientCredentialsSetParams>,
            run: web_api_client_credentials_set,
        },
        ToolSpec {
            id: "web_api_client_credentials_forget",
            title: "Forget API client credentials",
            summary: "Remove both API credentials saved by web_api_client_credentials_set (API_TOKEN and API_COOKIE) from the system keychain. Later web_api_client_call calls with use_stored_credentials find no stored credentials; environment variables API_TOKEN and API_COOKIE are not changed. Nothing stored is not an error. The result reports `forgotten: true` and both slots not stored; no credential value is returned, written to the journal or shown in logs.",
            beginner: "Remove the saved login token and cookie for exported API clients from your computer's keychain.",
            toolset: Toolset::Formats,
            effects: Effects::WRITES_FILESYSTEM,
            requires: Requires::Nothing,
            input_schema: schema_of::<ApiClientCredentialsForgetParams>,
            run: web_api_client_credentials_forget,
        },
    ]
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Deserialize, JsonSchema)]
#[serde(rename_all = "lowercase")]
pub enum ApiClientLanguage {
    #[default]
    Python,
    TypeScript,
}

impl From<ApiClientLanguage> for ClientLanguageKind {
    fn from(language: ApiClientLanguage) -> Self {
        match language {
            ApiClientLanguage::Python => ClientLanguageKind::Python,
            ApiClientLanguage::TypeScript => ClientLanguageKind::TypeScript,
        }
    }
}

#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct ApiClientExportParams {
    /// Absolute path of the HAR capture or of an OpenAPI 3 document (JSON or YAML).
    pub path: String,
    /// Values to redact wherever they appear in a HAR capture (tokens, emails, ids). Only their count is recorded; ignored for OpenAPI input.
    #[serde(default)]
    pub hidden_values: Vec<String>,
    /// Path segments to keep as written in a HAR capture (for example `api`, `v1`, `users`). Every other segment becomes `{segment_N}`. An entry that matches a hidden value is dropped and only counted; ignored for OpenAPI input.
    #[serde(default)]
    pub literal_segments: Vec<String>,
    /// Only these hosts, e.g. api.example.com (or with a port). Default: every host.
    #[serde(default)]
    pub only_hosts: Vec<String>,
    /// Keep operations that only returned static files (pages, scripts, styles, images, fonts and media). Default: skip them, so client code covers the API rather than the page assets.
    #[serde(default)]
    pub include_static: bool,
    /// Programming language of the generated client.
    #[serde(default)]
    pub language: ApiClientLanguage,
    /// Absolute path of a folder that does not exist yet.
    pub output_directory: String,
}

#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct ApiClientShowParams {
    /// Absolute path of the folder an API client export wrote (it holds manifest.json).
    pub output_directory: String,
}

#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct ApiClientCallParams {
    /// Absolute path of the folder an API client export wrote (it holds manifest.json).
    pub output_directory: String,
    /// Host of the client to call, as listed by web_api_client_show. Optional when the export holds one client.
    #[serde(default)]
    pub host: Option<String>,
    /// Operation to call: the generated method name from the export (operations_list[].name), e.g. `get_api_notes_by_n`.
    pub operation: String,
    /// Path parameter values by name, e.g. {"n": 7}. Every {name} the operation path holds needs one.
    #[serde(default)]
    pub path_params: BTreeMap<String, Value>,
    /// Query parameter values by name; an array repeats the key.
    #[serde(default)]
    pub query: BTreeMap<String, Value>,
    /// Extra request headers. Authorization, Cookie and credential-like names (token, secret, api-key) are refused: credentials come from API_TOKEN and API_COOKIE in the environment.
    #[serde(default)]
    pub headers: BTreeMap<String, String>,
    /// JSON text of the request body, e.g. {"title": "x"}; leave empty for no body.
    #[serde(default)]
    pub body: Option<String>,
    /// Content type for the body; default application/json.
    #[serde(default)]
    pub content_type: Option<String>,
    /// Base URL to call instead of the client's default or API_BASE_URL; must start with http:// or https:// and hold no credentials.
    #[serde(default)]
    pub base_url: Option<String>,
    /// Seconds to wait for the answer (1 to 120; default 30).
    #[serde(default)]
    pub timeout_seconds: Option<u64>,
    /// Prefer `API_TOKEN` and `API_COOKIE` stored in the system keychain, falling back to the
    /// environment for a missing slot. Never read from params.
    #[serde(default)]
    pub use_stored_credentials: bool,
}

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct ApiClientCredentialsSetParams {
    /// Bearer token to store as API_TOKEN (sent as `Authorization: Bearer <value>` by web_api_client_call with use_stored_credentials). Trimmed; an empty value is ignored. On the CLI, pass it in JSON with `--json -` so it stays out of shell history and the process list.
    #[serde(default)]
    pub api_token: Option<String>,
    /// Cookie header value to store as API_COOKIE (sent as `Cookie: <value>` by web_api_client_call with use_stored_credentials). Trimmed; an empty value is ignored. On the CLI, pass it in JSON with `--json -` so it stays out of shell history and the process list.
    #[serde(default)]
    pub api_cookie: Option<String>,
}

impl std::fmt::Debug for ApiClientCredentialsSetParams {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ApiClientCredentialsSetParams")
            .field("api_token", &self.api_token.as_ref().map(|_| "<redacted>"))
            .field("api_cookie", &self.api_cookie.as_ref().map(|_| "<redacted>"))
            .finish()
    }
}

#[derive(Debug, Default, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct ApiClientCredentialsForgetParams {}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum SourceKind {
    Har,
    OpenApi,
}

impl SourceKind {
    fn name(self) -> &'static str {
        match self {
            SourceKind::Har => "har",
            SourceKind::OpenApi => "openapi",
        }
    }
}

struct LoadedSource {
    path: PathBuf,
    bytes: Vec<u8>,
    exported: Value,
    kind: SourceKind,
}

fn unknown_input_error() -> ToolError {
    ToolError::new(ErrorCode::GarbledOutput, "the file is neither a HAR 1.2 capture nor an OpenAPI 3 document")
        .with_remediation("Pass a HAR 1.2 capture (browser dev tools: Save all as HAR) or an OpenAPI 3 document in JSON or YAML.")
}

fn mitm_error() -> ToolError {
    ToolError::new(ErrorCode::FeatureMissing, "native mitmproxy flow files are not read by the built-in engine yet")
        .with_remediation("Export the flows to HAR first (in mitmproxy: `mitmdump -nr flows.mitm --set hardump=capture.har`), then export the client.")
}

fn swagger2_error() -> ToolError {
    ToolError::new(ErrorCode::FeatureMissing, "Swagger 2 documents are not read; pass an OpenAPI 3 document")
        .with_remediation("Convert the Swagger 2 document to OpenAPI 3.0 or 3.1 (for example with swagger2openapi), then run the export again.")
}

fn yaml_to_json(yaml: &Yaml) -> Option<Value> {
    match yaml {
        Yaml::Null => Some(Value::Null),
        Yaml::Boolean(b) => Some(Value::Bool(*b)),
        Yaml::Integer(i) => Some(Value::from(*i)),
        Yaml::Real(s) => s.parse::<f64>().ok().and_then(serde_json::Number::from_f64).map(Value::Number),
        Yaml::String(s) => Some(Value::String(s.clone())),
        Yaml::Array(items) => Some(Value::Array(items.iter().filter_map(yaml_to_json).collect())),
        Yaml::Hash(map) => {
            let mut out = serde_json::Map::new();
            for (key, value) in map {
                let key = match key {
                    Yaml::String(s) => s.clone(),
                    Yaml::Integer(i) => i.to_string(),
                    Yaml::Boolean(b) => b.to_string(),
                    _ => continue,
                };
                if let Some(value) = yaml_to_json(value) {
                    out.insert(key, value);
                }
            }
            Some(Value::Object(out))
        }
        _ => None,
    }
}

fn server_host(doc: &Value) -> String {
    let Some(url) = doc.pointer("/servers/0/url").and_then(Value::as_str) else { return "api".into() };
    if !(url.starts_with("http://") || url.starts_with("https://")) || url.contains('{') {
        return "api".into();
    }
    let rest = url.split("://").nth(1).unwrap_or("");
    let authority = rest.split(['/', '?', '#']).next().unwrap_or("");
    let host = authority.rsplit('@').next().unwrap_or(authority);
    if host.is_empty() { "api".into() } else { host.to_string() }
}

/// Turn one OpenAPI 3 document into the export shape the client generator reads.
fn export_openapi_document(mut doc: Value) -> Result<Value, ToolError> {
    if doc.get("swagger").is_some() {
        return Err(swagger2_error());
    }
    let Some(version) = doc.get("openapi").and_then(Value::as_str).map(str::to_string) else {
        return Err(unknown_input_error());
    };
    if !version.starts_with("3.") {
        return Err(ToolError::new(ErrorCode::FeatureMissing, format!("OpenAPI {version} is not read; pass an OpenAPI 3 document"))
            .with_remediation("Convert the document to OpenAPI 3.0 or 3.1, then run the export again."));
    }
    if !doc.is_object() {
        return Err(unknown_input_error());
    }
    let host = server_host(&doc);
    let usable_server = doc
        .pointer("/servers/0/url")
        .and_then(Value::as_str)
        .is_some_and(|url| (url.starts_with("http://") || url.starts_with("https://")) && !url.contains('{'));
    if !usable_server && let Some(object) = doc.as_object_mut() {
        object.insert("servers".into(), json!([{"url": format!("https://{host}")}]));
    }
    let methods = ["get", "put", "post", "delete", "options", "head", "patch", "trace"];
    let mut operations = 0u64;
    if let Some(paths) = doc.get("paths").and_then(Value::as_object) {
        for item in paths.values() {
            if let Some(item) = item.as_object() {
                operations += item.keys().filter(|key| methods.contains(&key.to_ascii_lowercase().as_str())).count() as u64;
            }
        }
    }
    Ok(json!({
        "documents": [{"host": host, "operations": operations, "samples": 0, "openapi": doc}],
        "entries_read": operations,
        "entries_skipped": {"unsupported_method": 0, "no_host": 0},
        "truncated": false,
        "literal_segments": {"applied": [], "rejected_as_hidden_values": 0},
    }))
}

fn load_source(path_text: &str, hidden: &[String], literal: &[String]) -> Result<LoadedSource, ToolError> {
    let path = abs_path(path_text, "path")?;
    let bytes = read_capped(&path, 512 * 1024 * 1024).map_err(|e| without_hidden_values(e, hidden))?;
    let lower = path.to_string_lossy().to_ascii_lowercase();
    if lower.ends_with(".mitm") || lower.ends_with(".flow") || lower.ends_with(".flows") {
        return Err(mitm_error());
    }
    let text_bytes = bytes.strip_prefix(b"\xef\xbb\xbf").unwrap_or(&bytes);
    let text = std::str::from_utf8(text_bytes).map_err(|_| {
        ToolError::new(ErrorCode::GarbledOutput, "the file is not text: pass a HAR 1.2 capture or an OpenAPI 3 JSON/YAML document")
            .with_remediation("Pass a HAR 1.2 capture or an OpenAPI 3 document in JSON or YAML.")
    })?;
    let trimmed = text.trim_start();
    if trimmed.starts_with('{') || trimmed.starts_with('[') {
        let value: Value = serde_json::from_str(trimmed).map_err(|e| {
            ToolError::new(ErrorCode::GarbledOutput, format!("the file is not valid JSON: {e}"))
                .with_remediation("Pass a HAR 1.2 capture or an OpenAPI 3 JSON/YAML document.")
        })?;
        if value.get("openapi").is_some() || value.get("swagger").is_some() {
            let exported = export_openapi_document(value)?;
            return Ok(LoadedSource { path, bytes, exported, kind: SourceKind::OpenApi });
        }
        if value.get("log").is_some() {
            let exported = export_har_openapi(&path, &bytes, hidden, literal)?;
            return Ok(LoadedSource { path, bytes, exported, kind: SourceKind::Har });
        }
        return Err(unknown_input_error());
    }
    let docs = YamlLoader::load_from_str(text).map_err(|e| {
        ToolError::new(ErrorCode::GarbledOutput, format!("the file is not valid YAML: {e}"))
            .with_remediation("Pass a HAR 1.2 JSON capture or an OpenAPI 3 JSON/YAML document.")
    })?;
    for doc in &docs {
        if doc["swagger"].as_str().is_some() {
            return Err(swagger2_error());
        }
        if doc["openapi"].as_str().is_some() {
            let value = yaml_to_json(doc).ok_or_else(|| {
                ToolError::new(ErrorCode::GarbledOutput, "the YAML document holds values an API description cannot hold")
                    .with_remediation("Pass an OpenAPI 3 JSON or YAML document.")
            })?;
            let exported = export_openapi_document(value)?;
            return Ok(LoadedSource { path, bytes, exported, kind: SourceKind::OpenApi });
        }
    }
    Err(unknown_input_error())
}

fn web_api_client_export(ctx: &mut Ctx<'_>, params: Value) -> Result<ToolOutput, ToolError> {
    let p: ApiClientExportParams = parse_params(params)?;
    ctx.cancel.check()?;
    let source = load_source(&p.path, &p.hidden_values, &p.literal_segments)?;
    ctx.cancel.check()?;
    let language: ClientLanguageKind = p.language.into();
    let openapi = source.kind == SourceKind::OpenApi;
    let options =
        GenerateOptions { only_hosts: p.only_hosts.clone(), include_static: p.include_static, source_is_openapi: openapi, ..GenerateOptions::new(language) };
    let generated = generate_clients(&source.exported, &options).map_err(|e| {
        ToolError::invalid(e).with_remediation(
            "Record requests to the host you want, list it in only_hosts, pass literal_segments so its route words stay readable, or set include_static to keep pages and assets.",
        )
    })?;
    let out = create_absent_dir(&p.output_directory)?;
    let clients = &generated.clients;
    let operations_skipped = generated.operations_skipped;
    let static_skipped = generated.static_operations_skipped;
    let mut total_bytes = 0usize;
    let mut write = |rel: &[&str], content: &str| -> Result<PathBuf, ToolError> {
        let comps: Vec<String> = rel.iter().map(|s| s.to_string()).collect();
        let written = write_new_file(&out, &comps, content.as_bytes()).map_err(|e| ToolError::new(ErrorCode::FileError, e))?;
        total_bytes += content.len();
        Ok(written)
    };
    let mut rows = Vec::new();
    for client in clients {
        ctx.cancel.check()?;
        write(&["clients", client.folder.as_str(), language.file_name()], &client.code)?;
        write(&["clients", client.folder.as_str(), "README.md"], &client.readme)?;
        let folder = out.join("clients").join(&client.folder);
        rows.push(json!({
            "host": client.host,
            "folder": folder.display().to_string(),
            "client": folder.join(language.file_name()).display().to_string(),
            "readme": folder.join("README.md").display().to_string(),
            "operations": client.operations,
            "samples": client.samples,
        }));
    }
    ctx.cancel.check()?;
    let report = verify_clients(language, clients);
    let verification = report.to_json();
    let file_name = source.path.file_name().map(|n| n.to_string_lossy().into_owned());
    let hidden_in_name = file_name.as_ref().is_some_and(|n| !openapi && craft_anything_analysis::web_har::contains_hidden_value(n, &p.hidden_values));
    let source_name =
        file_name.clone().filter(|_| !hidden_in_name).unwrap_or_else(|| if openapi { "openapi.yaml".to_string() } else { "capture.har".to_string() });
    let counts = ExportCounts::from_export(&source.exported);
    let read = counts.read;
    let skipped = counts.skipped;
    let truncated = counts.truncated;
    let literal_rejected = counts.literal_rejected;
    let operations_total: u64 = clients.iter().map(|c| c.operations as u64).sum();
    let manifest = json!({
        "format": CLIENT_FORMAT,
        "version": CLIENT_VERSION,
        "language": language.name(),
        "source": source_name,
        "source_format": source.kind.name(),
        "clients": clients.iter().map(|c| json!({
            "host": c.host,
            "folder": format!("clients/{}", c.folder),
            "operations": c.operations,
            "samples": c.samples,
            "files": [language.file_name(), "README.md"],
            "operations_list": c.operations_list.iter().map(|o| json!({
                "method": o.method,
                "path": o.path,
                "name": o.name,
                "samples": o.samples,
                "statuses": o.statuses,
            })).collect::<Vec<_>>(),
        })).collect::<Vec<_>>(),
        "operations_total": operations_total,
        "operations_skipped": operations_skipped,
        "static_operations_skipped": static_skipped,
        "include_static": p.include_static,
        "entries_read": read,
        "entries_skipped": source.exported["entries_skipped"],
        "truncated": truncated,
        "literal_segments": source.exported["literal_segments"],
        "verification": verification,
    });
    let manifest_bytes = serde_json::to_vec_pretty(&manifest).map_err(|e| ToolError::internal(e.to_string()))?;
    let manifest_written = write_new_file(&out, &["manifest.json".to_string()], &manifest_bytes).map_err(|e| ToolError::new(ErrorCode::FileError, e))?;
    total_bytes += manifest_bytes.len();
    let root_readme_text = root_readme(language, &source_name, &generated);
    let readme_written = write_new_file(&out, &["README.md".to_string()], root_readme_text.as_bytes()).map_err(|e| ToolError::new(ErrorCode::FileError, e))?;
    total_bytes += root_readme_text.len();
    let mut summary = format!(
        "Wrote {} typed {} client(s) with {operations_total} operation(s) on {} host(s) to {}.",
        clients.len(),
        language.display_name(),
        clients.len(),
        out.display()
    );
    if operations_skipped > 0 {
        summary.push_str(&format!(" {operations_skipped} operation(s) were left out by the export limits."));
    }
    if static_skipped > 0 {
        summary.push_str(&format!(" {static_skipped} static-file operation(s) were skipped."));
    }
    summary.push(' ');
    summary.push_str(&verification_summary(&report));
    let result = json!({
        "output_directory": out.display().to_string(),
        "manifest": manifest_written.display().to_string(),
        "readme": readme_written.display().to_string(),
        "language": language.name(),
        "source_format": source.kind.name(),
        "clients": rows,
        "operations_total": operations_total,
        "operations_skipped": operations_skipped,
        "static_operations_skipped": static_skipped,
        "verification": verification.clone(),
        "bytes": total_bytes,
    });
    let digest = sha256_hex(&source.bytes);
    let digest_is_secret = !openapi && p.hidden_values.contains(&digest);
    let subject_name = file_name.filter(|n| openapi || !craft_anything_analysis::web_har::contains_hidden_value(n, &p.hidden_values));
    let coverage = counts.coverage(operations_skipped > 0);
    let mut b = EvidenceBuilder::new(
        "web_api_client_export",
        Subject { kind: if openapi { "openapi".into() } else { "capture".into() }, sha256: (!digest_is_secret).then_some(digest), name: subject_name },
        env(ctx),
    )
    .params(json!({
        "format": source.kind.name(),
        "language": language.name(),
        "sensitive_value_declarations": if openapi { 0 } else { p.hidden_values.len() },
        "literal_segments": source.exported["literal_segments"]["applied"],
        "literal_segments_rejected_as_hidden_values": literal_rejected,
        "only_hosts": p.only_hosts.len(),
        "include_static": p.include_static,
    }))
    .result(result)
    .summary(summary)
    .confidence(Confidence::Derived)
    .authority(if openapi { Authority::OriginalFiles } else { Authority::EarlierRecord })
    .limitation(Limitation::new(
        "values_not_kept",
        "Generated clients hold paths, parameter and field names and types only; no body value, cookie or credential is written.",
    ));
    if openapi {
        b = b.limitation(Limitation::new(
            "document_based",
            "Only the operations and fields written in the OpenAPI document are covered; the document itself may be incomplete.",
        ));
    } else {
        b = b.limitation(Limitation::new(
            "historical",
            "A client covers only the requests in the recording: unobserved endpoints and fields are missing, and a field marked required only appeared in every sample.",
        ));
    }
    b = if report.failed() {
        b.limitation(Limitation::new(
            "offline_check_failed",
            format!("The offline check failed: {}", report.failure_detail().unwrap_or("the client did not pass")),
        ))
    } else if report.smoke.status == "ok" {
        b.limitation(Limitation::new(
            "not_live",
            "The generated client was compiled and checked offline against a local stand-in server; it was not called against the live site, and no sign-in flow is included.",
        ))
    } else {
        b.limitation(Limitation::new(
            "not_run",
            format!(
                "The generated client was not checked offline ({}). It was not called against the live site, and no sign-in flow is included.",
                report.skipped_detail().unwrap_or("no runtime was found")
            ),
        ))
    };
    b = b.coverage(coverage).location(Location::new("path", out.display().to_string()));
    if literal_rejected > 0 {
        b = b.limitation(Limitation::new(
            "literal_segments_dropped",
            "Entries of literal_segments that match a hidden value were dropped, so those path segments stay parameters.",
        ));
    }
    if skipped > 0 {
        b = b.limitation(Limitation::new(
            "skipped_requests",
            "Requests with a method OpenAPI cannot describe, or no host, are left out; the counts are in entries_skipped.",
        ));
    }
    if operations_skipped > 0 {
        b = b.limitation(Limitation::new(
            "client_limits",
            format!(
                "Operations left out by the export limits ({} operations and {} MiB at most) are not in the clients; split the capture or narrow only_hosts.",
                MAX_OPERATIONS,
                MAX_BYTES / (1024 * 1024)
            ),
        ));
    }
    if static_skipped > 0 {
        b = b.limitation(Limitation::new(
            "static_assets_left_out",
            "Operations that only returned static files (pages, scripts, styles, images, fonts or media) were skipped; set include_static to keep them.",
        ));
    }
    Ok(ToolOutput::evidence(b.build()?))
}

fn read_text_capped(path: &Path, max: usize) -> Result<(String, bool, u64), String> {
    let bytes = std::fs::read(path).map_err(|e| format!("{}: {e}", path.display()))?;
    let total = bytes.len() as u64;
    let truncated = bytes.len() > max;
    let text = String::from_utf8_lossy(&bytes[..bytes.len().min(max)]).into_owned();
    Ok((text, truncated, total))
}

fn read_export_manifest(out: &Path) -> Result<Value, ToolError> {
    let manifest_path = out.join("manifest.json");
    let (manifest_text, manifest_truncated, _) = read_text_capped(&manifest_path, 1024 * 1024).map_err(|e| {
        ToolError::new(ErrorCode::FileError, format!("cannot read manifest.json: {e}")).with_remediation("Pass the export folder the API client export wrote.")
    })?;
    if manifest_truncated {
        return Err(ToolError::new(ErrorCode::GarbledOutput, "manifest.json is larger than 1 MiB")
            .with_remediation("Pass the export folder the API client export wrote."));
    }
    let manifest: Value = serde_json::from_str(&manifest_text).map_err(|e| {
        ToolError::new(ErrorCode::GarbledOutput, format!("manifest.json is not valid JSON: {e}"))
            .with_remediation("Pass the export folder the API client export wrote.")
    })?;
    if manifest.get("format").and_then(Value::as_str) != Some(CLIENT_FORMAT) {
        return Err(ToolError::new(ErrorCode::GarbledOutput, "manifest.json is not an API client export")
            .with_remediation("Pass the export folder the API client export wrote."));
    }
    let version = manifest.get("version").and_then(Value::as_u64).unwrap_or(0);
    if version == 0 || version > u64::from(CLIENT_VERSION) {
        return Err(ToolError::new(
            ErrorCode::GarbledOutput,
            format!("manifest.json version {version} is not read by this build (expected 1 to {CLIENT_VERSION})"),
        )
        .with_remediation("Export the client again with this build."));
    }
    Ok(manifest)
}

fn web_api_client_show(ctx: &mut Ctx<'_>, params: Value) -> Result<ToolOutput, ToolError> {
    let p: ApiClientShowParams = parse_params(params)?;
    ctx.cancel.check()?;
    let out = abs_path(&p.output_directory, "output_directory")?;
    let manifest = read_export_manifest(&out)?;
    let language = manifest.get("language").and_then(Value::as_str).unwrap_or("").to_string();
    let client_file = match language.as_str() {
        "python" => "client.py",
        "typescript" => "client.ts",
        other => {
            return Err(ToolError::new(ErrorCode::GarbledOutput, format!("manifest.json names an unknown language {other:?}"))
                .with_remediation("Export the client again with this build."));
        }
    };
    let rows = manifest.get("clients").and_then(Value::as_array).cloned().unwrap_or_default();
    let mut missing: Vec<String> = Vec::new();
    let mut client_rows = Vec::new();
    for row in &rows {
        ctx.cancel.check()?;
        let host = row.get("host").and_then(Value::as_str).unwrap_or("").to_string();
        let folder = row.get("folder").and_then(Value::as_str).unwrap_or("").to_string();
        let short = folder.strip_prefix("clients/").unwrap_or(&folder).to_string();
        if short.is_empty() || short.contains(['/', '\\']) || short.contains("..") {
            return Err(ToolError::new(ErrorCode::GarbledOutput, "manifest.json names a client folder outside the export")
                .with_remediation("Pass the export folder the API client export wrote."));
        }
        let dir = out.join("clients").join(&short);
        let client_path = dir.join(client_file);
        let readme_path = dir.join("README.md");
        let client_bytes = std::fs::metadata(&client_path).ok().map(|m| m.len());
        if client_bytes.is_none() {
            missing.push(format!("clients/{short}/{client_file}"));
        }
        let (readme, readme_truncated, readme_bytes) = match read_text_capped(&readme_path, 256 * 1024) {
            Ok((text, truncated, bytes)) => (Some(text), truncated, Some(bytes)),
            Err(_) => {
                missing.push(format!("clients/{short}/README.md"));
                (None, false, None)
            }
        };
        client_rows.push(json!({
            "host": host,
            "folder": format!("clients/{short}"),
            "operations": row.get("operations").cloned().unwrap_or(json!(0)),
            "samples": row.get("samples").cloned().unwrap_or(json!(0)),
            "client_file": {
                "path": client_path.display().to_string(),
                "bytes": client_bytes,
                "exists": client_bytes.is_some(),
            },
            "readme_file": {
                "path": readme_path.display().to_string(),
                "bytes": readme_bytes,
                "truncated": readme_truncated,
            },
            "readme": readme,
            "operations_list": row.get("operations_list").cloned().unwrap_or(json!([])),
        }));
    }
    let (root_text, root_truncated, _) = match read_text_capped(&out.join("README.md"), 256 * 1024) {
        Ok((text, truncated, bytes)) => (Some(text), truncated, bytes),
        Err(_) => {
            missing.push("README.md".to_string());
            (None, false, 0)
        }
    };
    let clients_count = client_rows.len();
    let operations = manifest.get("operations_total").and_then(Value::as_u64).unwrap_or(0);
    let verification = manifest.get("verification").cloned().unwrap_or(Value::Null);
    let verification_text = if verification.is_null() {
        "no offline check recorded".to_string()
    } else {
        format!(
            "offline check: syntax {}, smoke {} ({}/{})",
            verification["syntax"].as_str().unwrap_or("unknown"),
            verification["smoke"].as_str().unwrap_or("unknown"),
            verification["smoke_passed"].as_u64().unwrap_or(0),
            verification["smoke_calls"].as_u64().unwrap_or(0)
        )
    };
    let result = json!({
        "output_directory": out.display().to_string(),
        "language": language,
        "source": manifest.get("source"),
        "source_format": manifest.get("source_format").cloned().unwrap_or(json!("har")),
        "operations_total": operations,
        "operations_skipped": manifest.get("operations_skipped"),
        "static_operations_skipped": manifest.get("static_operations_skipped"),
        "verification": verification,
        "missing_files": missing,
        "clients": client_rows,
        "root_readme": root_text,
        "root_readme_truncated": root_truncated,
    });
    let summary = format!("{clients_count} client(s), {operations} operation(s), {language}; {verification_text}.");
    let name = out.file_name().map(|n| n.to_string_lossy().into_owned());
    let b = EvidenceBuilder::new("web_api_client_show", Subject { kind: "api_client_export".into(), sha256: None, name }, env(ctx))
        .params(json!({"output_directory": out.display().to_string()}))
        .result(result)
        .summary(summary)
        .confidence(Confidence::Derived)
        .authority(Authority::OriginalFiles)
        .limitation(Limitation::new(
            "generated_text",
            "The client code and README text come from files in the export folder; read the files before running them.",
        ))
        .coverage(Coverage { status: CoverageStatus::Complete, examined: Some(clients_count as u64), total: Some(clients_count as u64), next_offset: None })
        .location(Location::new("path", out.display().to_string()));
    Ok(ToolOutput::evidence(b.build()?))
}

fn call_error(message: impl Into<String>, remediation: impl Into<String>) -> ToolError {
    ToolError::invalid(message).with_remediation(remediation)
}

/// Fill every `{name}` of an operation path with its encoded value; unknown or missing names
/// are refused before anything runs.
fn fill_call_path(template: &str, params: &BTreeMap<String, Value>) -> Result<String, ToolError> {
    let mut names: Vec<String> = Vec::new();
    let mut rest = template;
    while let Some(open) = rest.find('{') {
        let after = &rest[open + 1..];
        let Some(close) = after.find('}') else { break };
        let name = &after[..close];
        if !names.iter().any(|seen| seen == name) {
            names.push(name.to_string());
        }
        rest = &after[close + 1..];
    }
    if let Some(extra) = params.keys().find(|key| !names.iter().any(|name| name == *key)) {
        let takes = if names.is_empty() { "it takes no path parameters".to_string() } else { format!("it takes: {}", names.join(", ")) };
        return Err(call_error(
            format!("unknown path parameter {extra:?} for {template}"),
            format!("Pass only the path_params the path template names; {takes}."),
        ));
    }
    let mut out = template.to_string();
    for name in &names {
        let Some(value) = params.get(name) else {
            return Err(call_error(
                format!("path parameter {name:?} is required for {template}"),
                format!("Pass path_params with a value for every name in the path: {}.", names.join(", ")),
            ));
        };
        let text = match value {
            Value::String(text) => text.clone(),
            Value::Number(number) => number.to_string(),
            Value::Bool(flag) => flag.to_string(),
            _ => {
                return Err(call_error(
                    format!("path parameter {name:?} must be a string, number or true/false"),
                    "Pass a plain value for each path parameter.",
                ));
            }
        };
        out = out.replace(&format!("{{{name}}}"), &encode_path_value(&text));
    }
    Ok(out)
}

fn is_scalar(value: &Value) -> bool {
    matches!(value, Value::Null | Value::Bool(_) | Value::Number(_) | Value::String(_))
}

fn validate_query(query: &BTreeMap<String, Value>) -> Result<(), ToolError> {
    for (key, value) in query {
        let ok = match value {
            Value::Array(items) => items.iter().all(is_scalar),
            other => is_scalar(other),
        };
        if !ok {
            return Err(call_error(
                format!("query parameter {key:?} must be a string, number, true/false, a list of those, or null"),
                "Pass query values as JSON scalars, or a list of scalars for a repeated key.",
            ));
        }
    }
    Ok(())
}

fn is_header_name_byte(byte: u8) -> bool {
    byte.is_ascii_alphanumeric() || b"!#$%&'*+-.^_`|~".contains(&byte)
}

fn validate_headers(headers: &BTreeMap<String, String>) -> Result<(), ToolError> {
    for (name, value) in headers {
        if name.is_empty() || !name.bytes().all(is_header_name_byte) {
            return Err(call_error(format!("header name {name:?} is not valid"), "Pass header names like X-Trace, with letters, digits or dashes."));
        }
        let lower = name.to_ascii_lowercase();
        if matches!(lower.as_str(), "authorization" | "cookie" | "host" | "content-length" | "content-type") {
            return Err(call_error(
                format!("header {name:?} is set by the tool, not by params"),
                "Authorization and Cookie come from API_TOKEN and API_COOKIE in the environment; pass content_type for a body's content type.",
            ));
        }
        // Params are journalled; a header whose name says it carries a credential is refused so
        // that secret value cannot land in the tool_call entry.
        let compact: String = lower.chars().filter(|c| c.is_ascii_alphanumeric()).collect();
        if ["token", "secret", "password", "passwd", "apikey", "credential"].iter().any(|word| compact.contains(word)) {
            return Err(call_error(
                format!("header {name:?} looks like a credential and is refused"),
                "Pass tokens and cookies through API_TOKEN and API_COOKIE in the environment; extra headers must carry non-secret values.",
            ));
        }
        if value.bytes().any(|byte| byte == b'\r' || byte == b'\n' || byte == 0) {
            return Err(call_error(format!("header {name:?} holds a line break"), "Pass a single-line header value."));
        }
    }
    Ok(())
}

fn validate_base_url(text: &str) -> Result<String, ToolError> {
    let trimmed = text.trim();
    let Some((scheme, rest)) = trimmed.split_once("://") else {
        return Err(call_error(
            "base_url must start with http:// or https://",
            "Pass base_url like https://api.example.com, or leave it out to use the client's default.",
        ));
    };
    if !scheme.eq_ignore_ascii_case("http") && !scheme.eq_ignore_ascii_case("https") {
        return Err(call_error("base_url must start with http:// or https://", "Pass an http:// or https:// address, or leave base_url out."));
    }
    if trimmed.chars().any(|c| c.is_whitespace() || c.is_control()) {
        return Err(call_error("base_url holds a space or control character", "Pass base_url as one address with no spaces."));
    }
    let authority = rest.split(['/', '?', '#']).next().unwrap_or("");
    if authority.is_empty() {
        return Err(call_error("base_url names no host", "Pass base_url like https://api.example.com, or leave it out."));
    }
    if authority.contains('@') {
        return Err(call_error(
            "base_url must not hold a user name or password",
            "Put a bearer token in API_TOKEN or a cookie in API_COOKIE in the environment instead.",
        ));
    }
    Ok(trimmed.trim_end_matches('/').to_string())
}

fn validate_content_type(text: &str) -> Result<String, ToolError> {
    let trimmed = text.trim();
    if trimmed.is_empty() || trimmed.bytes().any(|byte| byte == b'\r' || byte == b'\n' || byte == 0) {
        return Err(call_error("content_type must be one non-empty line", "Pass content_type like application/json or application/x-www-form-urlencoded."));
    }
    Ok(trimmed.to_string())
}

/// Resolve the client, operation and inputs of one live call from the export's manifest.
fn resolve_call_target(p: &ApiClientCallParams, out: &Path, manifest: &Value) -> Result<CallTarget, ToolError> {
    let language = match manifest.get("language").and_then(Value::as_str).unwrap_or("") {
        "python" => ClientLanguageKind::Python,
        "typescript" => ClientLanguageKind::TypeScript,
        other => {
            return Err(ToolError::new(ErrorCode::GarbledOutput, format!("manifest.json names an unknown language {other:?}"))
                .with_remediation("Export the client again with this build."));
        }
    };
    let rows = manifest.get("clients").and_then(Value::as_array).cloned().unwrap_or_default();
    if rows.is_empty() {
        return Err(ToolError::new(ErrorCode::GarbledOutput, "manifest.json lists no client").with_remediation("Export the client again with this build."));
    }
    let hosts: Vec<String> = rows.iter().filter_map(|row| row.get("host").and_then(Value::as_str).map(str::to_string)).collect();
    let row = match &p.host {
        Some(wanted) => rows
            .iter()
            .find(|row| row.get("host").and_then(Value::as_str).is_some_and(|host| host.eq_ignore_ascii_case(wanted.trim())))
            .ok_or_else(|| call_error(format!("no client for host {:?} in the export", wanted.trim()), format!("Pass one of host: {}.", hosts.join(", "))))?,
        None if rows.len() == 1 => &rows[0],
        None => {
            return Err(call_error("the export holds several clients: pass host", format!("Pass one of host: {}.", hosts.join(", "))));
        }
    };
    let host = row.get("host").and_then(Value::as_str).unwrap_or("").to_string();
    let folder = row.get("folder").and_then(Value::as_str).unwrap_or("").to_string();
    let short = folder.strip_prefix("clients/").unwrap_or(&folder).to_string();
    if short.is_empty() || short.contains(['/', '\\']) || short.contains("..") {
        return Err(ToolError::new(ErrorCode::GarbledOutput, "manifest.json names a client folder outside the export")
            .with_remediation("Pass the export folder the API client export wrote."));
    }
    let client_file = out.join("clients").join(&short).join(language.file_name());
    if !client_file.is_file() {
        return Err(ToolError::new(ErrorCode::FileError, format!("the client file {} is missing", client_file.display()))
            .with_remediation("Export the client again, or pass the folder the export wrote."));
    }
    let operations = row.get("operations_list").and_then(Value::as_array).cloned().unwrap_or_default();
    let operation = operations.iter().find(|entry| entry.get("name").and_then(Value::as_str) == Some(p.operation.as_str())).ok_or_else(|| {
        let names: Vec<&str> = operations.iter().filter_map(|entry| entry.get("name").and_then(Value::as_str)).take(30).collect();
        call_error(format!("the client for {host} has no operation named {:?}", p.operation), format!("Pass one of operation: {}.", names.join(", ")))
    })?;
    let method = operation.get("method").and_then(Value::as_str).unwrap_or("").to_string();
    let path = operation.get("path").and_then(Value::as_str).unwrap_or("").to_string();
    if method.is_empty() || !path.starts_with('/') {
        return Err(ToolError::new(ErrorCode::GarbledOutput, "manifest.json holds an operation with no method or path")
            .with_remediation("Export the client again with this build."));
    }
    let concrete_path = fill_call_path(&path, &p.path_params)?;
    validate_query(&p.query)?;
    validate_headers(&p.headers)?;
    let timeout = p.timeout_seconds.unwrap_or(30);
    if !(1..=120).contains(&timeout) {
        return Err(call_error(
            format!("timeout_seconds must be between 1 and 120 (got {timeout})"),
            "Pass a timeout in seconds from 1 to 120, or leave it out for 30.",
        ));
    }
    let (body, content_type) = match &p.body {
        Some(text) if !text.trim().is_empty() => {
            let parsed: Value = serde_json::from_str(text).map_err(|e| {
                call_error(format!("body is not valid JSON: {e}"), "Pass body as JSON text, for example {\"title\": \"x\"}, or leave it empty.")
            })?;
            let content_type = match &p.content_type {
                Some(text) => validate_content_type(text)?,
                None => "application/json".to_string(),
            };
            (Some(parsed), Some(content_type))
        }
        Some(_) => {
            if p.content_type.is_some() {
                return Err(call_error("content_type is set but body is empty", "Pass a JSON body with content_type, or leave both out."));
            }
            (None, None)
        }
        None => {
            if p.content_type.is_some() {
                return Err(call_error("content_type is set but body is empty", "Pass a JSON body with content_type, or leave both out."));
            }
            (None, None)
        }
    };
    let base_url = match &p.base_url {
        Some(text) => Some(validate_base_url(text)?),
        None => None,
    };
    Ok(CallTarget {
        host,
        operation: p.operation.clone(),
        method: method.to_ascii_uppercase(),
        path,
        concrete_path,
        language,
        client_file,
        query: p.query.clone(),
        headers: p.headers.clone(),
        body,
        content_type,
        base_url,
    })
}

/// The secret-free facts a journal entry keeps about one live call.
struct JournalRecord<'a> {
    outcome: &'a str,
    status: Option<&'a str>,
    duration_ms: u64,
    body_bytes: usize,
    token_from_env: bool,
    cookie_from_env: bool,
    token_from_store: bool,
    cookie_from_store: bool,
    /// The base URL the call went to, with no user name or password; `None` when unknown.
    base_url: Option<&'a str>,
    error: Option<&'a str>,
}

/// Append a secret-free record of the call to the open project's journal. Only the method, path
/// template, called base URL, outcome, status and sizes are kept: no token, cookie, header value
/// or body value. Returns whether the entry reached the journal file.
fn journal_call(ctx: &Ctx<'_>, target: &CallTarget, record: JournalRecord<'_>) -> bool {
    let Some(project) = ctx.session.project.as_ref() else { return false };
    let mut entry = json!({
        "tool": "web_api_client_call",
        "host": target.host,
        "operation": target.operation,
        "method": target.method,
        "path": target.path,
        "base_url": record.base_url,
        "query_keys": target.query.keys().collect::<Vec<_>>(),
        "outcome": record.outcome,
        "status": record.status,
        "duration_ms": record.duration_ms,
        "body_bytes": record.body_bytes,
        "token_from_env": record.token_from_env,
        "cookie_from_env": record.cookie_from_env,
        "token_from_store": record.token_from_store,
        "cookie_from_store": record.cookie_from_store,
    });
    if let (Some(map), Some(error)) = (entry.as_object_mut(), record.error) {
        map.insert("error".into(), json!(error));
    }
    crate::journal::append(&project.root, "api_client_call", entry)
}

fn web_api_client_call(ctx: &mut Ctx<'_>, params: Value) -> Result<ToolOutput, ToolError> {
    let p: ApiClientCallParams = parse_params(params)?;
    web_api_client_call_with_credentials(ctx, p, EnvCredentials::from_env())
}

/// [`web_api_client_call`] with the environment credentials the caller gives it, for tests that
/// mix environment and stored credentials without changing this process's environment.
fn web_api_client_call_with_credentials(ctx: &mut Ctx<'_>, p: ApiClientCallParams, mut credentials: EnvCredentials) -> Result<ToolOutput, ToolError> {
    ctx.cancel.check()?;
    let out = abs_path(&p.output_directory, "output_directory")?;
    let manifest = read_export_manifest(&out)?;
    let target = resolve_call_target(&p, &out, &manifest)?;
    if p.use_stored_credentials {
        let store = credential_store(ctx);
        let stored = read_credentials(&store)?;
        credentials.apply_stored(stored);
    }
    let timeout = Duration::from_secs(p.timeout_seconds.unwrap_or(30));
    ctx.cancel.check()?;
    let started = std::time::Instant::now();
    let (live, journaled): (LiveCall, bool) = match web_client_call::run(&target, &credentials, timeout, &ctx.cancel) {
        Ok(live) => {
            let journaled = journal_call(
                ctx,
                &target,
                JournalRecord {
                    outcome: live.outcome,
                    status: Some(&live.status),
                    duration_ms: live.duration_ms,
                    body_bytes: live.body_bytes,
                    token_from_env: live.token_sent && !live.token_from_store,
                    cookie_from_env: live.cookie_sent && !live.cookie_from_store,
                    token_from_store: live.token_from_store,
                    cookie_from_store: live.cookie_from_store,
                    base_url: live.base_url.as_deref(),
                    error: None,
                },
            );
            (live, journaled)
        }
        Err(error) => {
            // A failed call still records how long it took and where it was sent, in the clear.
            let duration_ms = started.elapsed().as_millis() as u64;
            let base = web_client_call::safe_base_url(target.base_url.as_deref().or(credentials.api_base_url.as_deref()));
            let logged = web_client_call::scrub_for_log(&error.message, &credentials);
            let outcome = if error.code == ErrorCode::Cancelled { "cancelled" } else { "failed" };
            journal_call(
                ctx,
                &target,
                JournalRecord {
                    outcome,
                    status: None,
                    duration_ms,
                    body_bytes: 0,
                    token_from_env: credentials.token.is_some() && !credentials.token_from_store,
                    cookie_from_env: credentials.cookie.is_some() && !credentials.cookie_from_store,
                    token_from_store: credentials.token.is_some() && credentials.token_from_store,
                    cookie_from_store: credentials.cookie.is_some() && credentials.cookie_from_store,
                    base_url: base.as_deref(),
                    error: Some(&logged),
                },
            );
            return Err(error);
        }
    };
    ctx.cancel.check()?;
    let ok = live.outcome == "ok";
    let mut summary = if ok {
        format!("Called {} {} on {}: the server answered 2xx ({} byte(s) of body).", target.method, target.path, target.host, live.body_bytes)
    } else {
        format!("Called {} {} on {}: the server answered HTTP {}.", target.method, target.path, target.host, live.status)
    };
    summary.push_str(if live.token_from_store {
        " The bearer token was read from the system keychain."
    } else if live.token_sent {
        " The bearer token was read from API_TOKEN."
    } else {
        " API_TOKEN was not set: no bearer token was sent."
    });
    summary.push_str(if live.cookie_from_store {
        " The cookie was read from the system keychain."
    } else if live.cookie_sent {
        " The cookie was read from API_COOKIE."
    } else {
        " API_COOKIE was not set: no cookie was sent."
    });
    let query_keys: Vec<&str> = target.query.keys().map(String::as_str).collect();
    let header_names: Vec<&str> = target.headers.keys().map(String::as_str).collect();
    let url = live.base_url.as_ref().map(|base| format!("{base}{}", target.concrete_path));
    let result = json!({
        "output_directory": out.display().to_string(),
        "host": target.host,
        "operation": target.operation,
        "method": target.method,
        "path": target.path,
        "request_path": target.concrete_path,
        "base_url": live.base_url,
        "url": url,
        "query_keys": query_keys,
        "status": live.status,
        "ok": ok,
        "body": live.body,
        "body_text": live.body_text,
        "body_truncated": live.body_truncated,
        "body_bytes": live.body_bytes,
        "duration_ms": live.duration_ms,
        "runtime": live.runtime,
        "token_from_env": live.token_sent && !live.token_from_store,
        "cookie_from_env": live.cookie_sent && !live.cookie_from_store,
        "token_from_store": live.token_from_store,
        "cookie_from_store": live.cookie_from_store,
        "journaled": journaled,
    });
    let mut b = EvidenceBuilder::new(
        "web_api_client_call",
        Subject { kind: "api_client_export".into(), sha256: None, name: Some(target.host.clone()) },
        env(ctx),
    )
    .params(json!({
        "output_directory": out.display().to_string(),
        "host": target.host,
        "operation": target.operation,
        "method": target.method,
        "path": target.path,
        "query_keys": query_keys,
        "header_names": header_names,
        "body_sent": target.body.is_some(),
        "use_stored_credentials": p.use_stored_credentials,
        "token_from_env": live.token_sent && !live.token_from_store,
        "cookie_from_env": live.cookie_sent && !live.cookie_from_store,
        "token_from_store": live.token_from_store,
        "cookie_from_store": live.cookie_from_store,
    }))
    .result(result)
    .summary(summary)
    .confidence(Confidence::Observed)
    .authority(Authority::OutsideService)
    .limitation(Limitation::new(
        "live_call",
        "This call went to the real service named by the client, not to the local stand-in: the answer is live data from that service. Redirects are not followed: a 3xx answer comes back as its HTTP status, so the token and cookie stay on the first URL.",
    ))
    .limitation(Limitation::new(
        "single_call",
        "Only this one operation was called, once, and no answer was kept on disk; nothing else in the generated client ran.",
    ))
    .limitation(Limitation::new(
        "no_secret_logged",
        "The token and cookie came from API_TOKEN and API_COOKIE in the environment or from the system keychain when stored credentials were used; the call journal holds the method, path template, called base URL, outcome, status and sizes only, with no secret, header value or body value.",
    ));
    if !live.token_sent && !live.cookie_sent {
        b = b.limitation(Limitation::new(
            "no_credentials",
            "Neither API_TOKEN nor API_COOKIE was set in the environment, and no stored credentials were found, so the call went out without credentials.",
        ));
    }
    b = b
        .coverage(Coverage { status: CoverageStatus::Complete, examined: Some(1), total: Some(1), next_offset: None })
        .location(Location::new("path", out.display().to_string()));
    Ok(ToolOutput::evidence(b.build()?))
}

const KEYCHAIN_REMEDIATION: &str =
    "Unlock your system keychain, then try again. If this computer has no usable keychain, pass API_TOKEN and API_COOKIE in the environment instead.";

/// The session's credential store (a test's or demo's), else the OS keychain.
fn credential_store(ctx: &Ctx<'_>) -> ApiCredentialStore {
    ctx.session.ext.get::<ApiCredentialStore>().map(|store| (*store).clone()).unwrap_or_else(ApiCredentialStore::system)
}

fn keychain_failure(message: String) -> ToolError {
    ToolError::new(ErrorCode::NoPermission, message).with_remediation(KEYCHAIN_REMEDIATION)
}

/// The tool error for a credentials job whose worker stopped before returning a result.
pub fn credential_worker_failure(error: &str) -> ToolError {
    ToolError::new(ErrorCode::Internal, format!("the API credentials task failed: {error}"))
        .with_remediation("Try again. If it keeps failing, restart Craft Anything.")
}

/// Read the stored API credentials, with the same error message and keychain remediation for the
/// tool and the desktop panel.
pub fn read_credentials(store: &ApiCredentialStore) -> Result<StoredApiCredentials, ToolError> {
    store.load().map_err(|why| keychain_failure(format!("could not read the stored API credentials: {why}")))
}

/// One credential value: trimmed, ignored when empty, refused when it holds a line break or NUL.
fn credential_value<'a>(field: &str, raw: Option<&'a str>) -> Result<Option<&'a str>, ToolError> {
    let Some(raw) = raw else { return Ok(None) };
    let value = raw.trim();
    if value.is_empty() {
        return Ok(None);
    }
    if value.bytes().any(|byte| byte == b'\r' || byte == b'\n' || byte == 0) {
        return Err(ToolError::invalid(format!("{field} holds a line break or a control character."))
            .with_remediation(format!("Pass {field} as a single line with no NUL character.")));
    }
    Ok(Some(value))
}

/// Save the given API credentials in `store`, the same way for the tool and the desktop panel:
/// values are trimmed, empty ones ignored, header-breaking ones refused before anything is stored,
/// the token is saved before the cookie, and the result is read back from the store. Errors carry
/// the keychain remediation and never include a credential value.
pub fn save_credentials(store: &ApiCredentialStore, api_token: Option<&str>, api_cookie: Option<&str>) -> Result<StoredApiCredentials, ToolError> {
    let token = credential_value("api_token", api_token)?;
    let cookie = credential_value("api_cookie", api_cookie)?;
    if token.is_none() && cookie.is_none() {
        return Err(ToolError::invalid("no API credentials were given: pass api_token and/or api_cookie with a non-empty value.")
            .with_remediation("Pass the API_TOKEN value in api_token and/or the API_COOKIE value in api_cookie. On the CLI, pipe JSON into `--json -` so the values stay off the command line."));
    }
    if let Some(value) = token {
        store.save(CredentialSlot::Token, value).map_err(|why| keychain_failure(format!("could not save the API token: {why}")))?;
    }
    if let Some(value) = cookie {
        store.save(CredentialSlot::Cookie, value).map_err(|why| {
            let message = if token.is_some() {
                format!("saved the API token, but could not save the API cookie: {why}")
            } else {
                format!("could not save the API cookie: {why}")
            };
            keychain_failure(message)
        })?;
    }
    store.load().map_err(|why| keychain_failure(format!("the save finished, but the keychain could not be read back to confirm it: {why}")))
}

/// Forget both API credentials in `store`, the same way for the tool and the desktop panel:
/// remove both slots, read them back, and report a store that still holds a credential. The
/// error messages name no credential value.
pub fn forget_credentials(store: &ApiCredentialStore) -> Result<(), ToolError> {
    store.forget_all().map_err(|why| keychain_failure(format!("could not forget the stored API credentials: {why}")))?;
    let stored =
        store.load().map_err(|why| keychain_failure(format!("the forget request succeeded, but the keychain could not be read to confirm it: {why}")))?;
    if !stored.is_empty() {
        return Err(keychain_failure("the stored API credentials are still in the system keychain after forgetting them.".into()));
    }
    Ok(())
}

fn web_api_client_credentials_set(ctx: &mut Ctx<'_>, params: Value) -> Result<ToolOutput, ToolError> {
    let p: ApiClientCredentialsSetParams = parse_params(params)?;
    ctx.cancel.check()?;
    let store = credential_store(ctx);
    let stored = save_credentials(&store, p.api_token.as_deref(), p.api_cookie.as_deref())?;
    ctx.cancel.check()?;
    Ok(ToolOutput::Value(json!({
        "api_token_stored": stored.token.is_some(),
        "api_cookie_stored": stored.cookie.is_some(),
    })))
}

fn web_api_client_credentials_forget(ctx: &mut Ctx<'_>, params: Value) -> Result<ToolOutput, ToolError> {
    let _: ApiClientCredentialsForgetParams = parse_params(params)?;
    ctx.cancel.check()?;
    let store = credential_store(ctx);
    forget_credentials(&store)?;
    ctx.cancel.check()?;
    Ok(ToolOutput::Value(json!({
        "forgotten": true,
        "api_token_stored": false,
        "api_cookie_stored": false,
    })))
}

#[cfg(test)]
mod tests {
    use super::{ApiClientCallParams, EnvCredentials, web_client_call};
    use crate::{CallOptions, Caller, Consent, Engine};
    use craft_anything_evidence::{ErrorCode, ToolError};
    use craft_anything_platform::standin_server::{Answerer, Limits, LoopbackServer, Request, Response, serve};
    use craft_anything_platform::sync::Mutex;
    use serde_json::{Value, json};
    use std::collections::BTreeMap;
    use std::sync::Arc;
    use std::time::Duration;

    fn call(e: &Engine, id: &str, p: Value) -> Result<Value, ToolError> {
        e.call(id, p, CallOptions::new(Caller::Mcp)).map(|o| o.to_json())
    }

    fn sample_har() -> Value {
        json!({"log": {"version": "1.2", "entries": [
            {"request": {"method": "GET", "url": "https://a.test/api/notes/1?page=2", "headers": []},
             "response": {"status": 200, "headers": [], "content": {"size": 2, "mimeType": "application/json", "text": "{\"id\":1,\"title\":\"private diary\"}"}}},
            {"request": {"method": "POST", "url": "https://a.test/api/notes", "headers": [], "postData": {"mimeType": "application/json", "text": "{\"title\":\"private diary\"}"}},
             "response": {"status": 201, "headers": [], "content": {"size": 2, "mimeType": "application/json", "text": "{\"id\":2}"}}},
            {"request": {"method": "GET", "url": "https://a.test/app.css", "headers": []},
             "response": {"status": 200, "headers": [], "content": {"size": 5, "mimeType": "text/css", "text": "body{}"}}}
        ]}})
    }

    fn check_verification_shape(verification: &Value, calls: u64) {
        let syntax = verification["syntax"].as_str().unwrap_or("");
        let smoke = verification["smoke"].as_str().unwrap_or("");
        assert!(matches!(syntax, "ok" | "skipped" | "failed"), "{verification}");
        assert!(matches!(smoke, "ok" | "skipped" | "failed"), "{verification}");
        assert_eq!(verification["smoke_calls"], calls, "{verification}");
        if smoke == "ok" {
            assert_eq!(verification["smoke_passed"], calls, "{verification}");
        } else {
            assert_eq!(verification["smoke_passed"], 0, "{verification}");
        }
    }

    /// The dedicated TypeScript CI job sets this so a skipped or failed check fails the job.
    fn require_typescript_verification() -> bool {
        std::env::var_os("CRAFT_ANYTHING_REQUIRE_TYPESCRIPT_VERIFY").is_some()
    }

    fn check_typescript_verification(verification: &Value, calls: u64) {
        check_verification_shape(verification, calls);
        assert_ne!(verification["syntax"], "failed", "TypeScript syntax check failed: {verification}");
        assert_ne!(verification["smoke"], "failed", "TypeScript smoke test failed: {verification}");
        if require_typescript_verification() {
            assert_eq!(verification["runtime"], "tsc", "TypeScript verification must run with tsc: {verification}");
            assert_eq!(verification["syntax"], "ok", "TypeScript syntax check must pass: {verification}");
            assert_eq!(verification["smoke"], "ok", "TypeScript smoke test must pass: {verification}");
            assert_eq!(verification["smoke_passed"], calls, "TypeScript smoke test must pass every call: {verification}");
        }
    }

    #[test]
    fn api_client_export_writes_typed_clients_without_values() {
        let dir = tempfile::tempdir().unwrap();
        let hp = dir.path().join("cap.har");
        std::fs::write(&hp, serde_json::to_vec(&sample_har()).unwrap()).unwrap();
        let e = Engine::new(crate::testing::session());
        let out = dir.path().join("client");
        let r = call(&e, "web_api_client_export", json!({"path": hp, "output_directory": out, "literal_segments": ["api", "notes"]})).unwrap();
        assert_eq!(r["result"]["language"], "python");
        assert_eq!(r["result"]["operations_total"], 2);
        assert_eq!(r["result"]["static_operations_skipped"], 1);
        assert_eq!(r["result"]["operations_skipped"], 0);
        assert_eq!(r["result"]["source_format"], "har");
        let code = std::fs::read_to_string(out.join("clients/a.test/client.py")).unwrap();
        assert!(code.contains("class Client:") && code.contains("def get_api_notes_by_n") && code.contains("def post_api_notes"), "{code}");
        assert!(code.contains("API_TOKEN") && code.contains("API_COOKIE"), "{code}");
        assert!(code.contains("ErrorResponse = Any"), "{code}");
        assert!(!code.contains("private diary"), "{code}");
        let manifest: Value = serde_json::from_slice(&std::fs::read(out.join("manifest.json")).unwrap()).unwrap();
        assert_eq!(manifest["format"], "craft-anything-api-client");
        assert_eq!(manifest["language"], "python");
        assert_eq!(manifest["source_format"], "har");
        assert_eq!(manifest["operations_total"], 2);
        assert_eq!(manifest["static_operations_skipped"], 1);
        assert_eq!(manifest["source"], "cap.har");
        let verification = &manifest["verification"];
        check_verification_shape(verification, 2);
        assert_eq!(r["result"]["verification"], *verification);
        let listed = manifest["clients"][0]["operations_list"].as_array().unwrap();
        assert_eq!(listed.len(), 2);
        assert!(listed.iter().any(|op| op["method"] == "GET" && op["path"] == "/api/notes/{n}" && op["name"] == "get_api_notes_by_n"), "{listed:?}");
        assert!(out.join("README.md").exists() && out.join("clients/a.test/README.md").exists());
        assert!(r["summary"].as_str().unwrap_or("").contains("2 operation(s)"), "{r}");
        assert!(r["limitations"].to_string().contains("not called against the live site"), "{r}");
        assert!(r["limitations"].to_string().contains("static_assets_left_out"), "{r}");

        // The export can be read back without running anything.
        let shown = call(&e, "web_api_client_show", json!({"output_directory": out})).unwrap();
        let result = &shown["result"];
        assert_eq!(result["language"], "python");
        assert_eq!(result["source_format"], "har");
        assert_eq!(result["operations_total"], 2);
        assert_eq!(result["clients"][0]["operations_list"], manifest["clients"][0]["operations_list"]);
        assert_eq!(result["verification"], *verification);
        assert!(result["clients"][0]["readme"].as_str().unwrap_or("").contains("get_api_notes_by_n"), "{result}");
        assert!(result["root_readme"].as_str().unwrap_or("").contains("clients/a.test"), "{result}");
        assert_eq!(result["missing_files"], json!([]));
        let shown_dir = result["clients"][0]["client_file"]["path"].as_str().unwrap().to_string();
        assert!(shown_dir.ends_with("client.py"), "{shown_dir}");

        // include_static keeps the stylesheet operation.
        let static_out = dir.path().join("client-static");
        let kept = call(
            &e,
            "web_api_client_export",
            json!({"path": hp, "output_directory": static_out, "literal_segments": ["api", "notes"], "include_static": true}),
        )
        .unwrap();
        assert_eq!(kept["result"]["operations_total"], 3);
        assert_eq!(kept["result"]["static_operations_skipped"], 0);
        assert!(static_out.join("clients/a.test/client.py").exists());

        let ts_out = dir.path().join("client-ts");
        let ts = call(
            &e,
            "web_api_client_export",
            json!({"path": hp, "output_directory": ts_out, "literal_segments": ["api", "notes"], "language": "typescript", "only_hosts": ["a.test"]}),
        )
        .unwrap();
        assert_eq!(ts["result"]["language"], "typescript");
        check_typescript_verification(&ts["result"]["verification"], 2);
        let ts_code = std::fs::read_to_string(ts_out.join("clients/a.test/client.ts")).unwrap();
        assert!(ts_code.contains("export class Client") && ts_code.contains("async getApiNotesByN") && ts_code.contains("async postApiNotes"), "{ts_code}");
        assert!(ts_code.contains("export type ErrorResponse = unknown;"), "{ts_code}");
        assert!(!ts_code.contains("private diary"), "{ts_code}");
        let ts_manifest: Value = serde_json::from_slice(&std::fs::read(ts_out.join("manifest.json")).unwrap()).unwrap();
        check_typescript_verification(&ts_manifest["verification"], 2);

        // An existing folder is refused, an unobserved host gives a clear error, and native
        // mitmproxy flows are refused like the other HAR tools.
        assert!(call(&e, "web_api_client_export", json!({"path": hp, "output_directory": out})).is_err());
        let missing =
            call(&e, "web_api_client_export", json!({"path": hp, "output_directory": dir.path().join("none"), "only_hosts": ["missing.test"]})).unwrap_err();
        assert!(format!("{missing:?}").contains("only_hosts"), "{missing:?}");
        let mitm = dir.path().join("flows.mitm");
        std::fs::write(&mitm, b"\x00\x01binary").unwrap();
        assert_eq!(
            call(&e, "web_api_client_export", json!({"path": mitm, "output_directory": dir.path().join("mitm")})).unwrap_err().code,
            ErrorCode::FeatureMissing
        );
    }

    #[test]
    fn openapi_yaml_input_builds_typed_clients_with_errors_headers_and_checks_them() {
        let dir = tempfile::tempdir().unwrap();
        let spec = dir.path().join("widgets.yaml");
        std::fs::write(
            &spec,
            r##"openapi: 3.1.0
info:
  title: Widgets
  version: "1"
servers:
  - url: https://widgets.test/v1
paths:
  /widgets/{id}:
    get:
      operationId: get_widget
      parameters:
        - name: id
          in: path
          required: true
          schema:
            type: integer
        - name: q
          in: query
          schema:
            type: string
        - name: X-Trace
          in: header
          required: true
          schema:
            type: string
      responses:
        "200":
          description: found
          content:
            application/json:
              schema:
                $ref: "#/components/schemas/Widget"
        "404":
          description: missing
          content:
            application/json:
              schema:
                type: object
                required: [error]
                properties:
                  error:
                    type: string
  /widgets:
    post:
      operationId: upload_widget
      requestBody:
        required: true
        content:
          multipart/form-data:
            schema:
              type: object
              required: [name, blob]
              properties:
                name:
                  type: string
                blob:
                  type: string
                  format: binary
      responses:
        "201":
          description: made
          content:
            application/json:
              schema:
                oneOf:
                  - type: object
                    required: [id]
                    properties:
                      id:
                        type: integer
                  - type: object
                    required: [slug]
                    properties:
                      slug:
                        type: string
components:
  schemas:
    Base:
      type: object
      required: [kind]
      properties:
        kind:
          type: string
    Widget:
      allOf:
        - $ref: "#/components/schemas/Base"
        - type: object
          required: [name]
          properties:
            name:
              type: string
"##,
        )
        .unwrap();
        let e = Engine::new(crate::testing::session());
        let out = dir.path().join("widgets-client");
        let r = call(&e, "web_api_client_export", json!({"path": spec, "output_directory": out, "language": "python"})).unwrap();
        let result = &r["result"];
        assert_eq!(result["source_format"], "openapi");
        assert_eq!(result["operations_total"], 2);
        assert_eq!(result["static_operations_skipped"], 0);
        check_verification_shape(&result["verification"], 2);
        let code = std::fs::read_to_string(out.join("clients/widgets.test/client.py")).unwrap();
        assert!(code.contains("def get_widget(self, id: int, *, query: Optional[GetWidgetQuery] = None, x_trace: str) -> GetWidgetResponse200:"), "{code}");
        assert!(code.contains("extra_headers[\"X-Trace\"] = str(x_trace)"), "{code}");
        assert!(code.contains("extra_headers=extra_headers"), "{code}");
        assert!(code.contains("GetWidgetResponse200 = TypedDict(\"GetWidgetResponse200\", {\"kind\": str, \"name\": str})"), "{code}");
        assert!(code.contains("GetWidgetResponse404 = TypedDict(\"GetWidgetResponse404\", {\"error\": str})"), "{code}");
        assert!(code.contains("ErrorResponse = GetWidgetResponse404"), "{code}");
        assert!(code.contains("\"blob\": bytes"), "{code}");
        assert!(code.contains("-> Union[UploadWidgetResponse201Option1, UploadWidgetResponse201Option2]:"), "{code}");
        assert!(code.contains("from the shapes an OpenAPI document describes."), "{code}");
        let readme = std::fs::read_to_string(out.join("clients/widgets.test/README.md")).unwrap();
        assert!(readme.contains("from an OpenAPI document") && readme.contains("binary file parts"), "{readme}");
        let manifest: Value = serde_json::from_slice(&std::fs::read(out.join("manifest.json")).unwrap()).unwrap();
        assert_eq!(manifest["source_format"], "openapi");
        assert_eq!(manifest["clients"][0]["folder"], "clients/widgets.test");
        let ops = manifest["clients"][0]["operations_list"].as_array().unwrap();
        assert_eq!(ops.len(), 2);
        assert!(ops.iter().any(|op| op["method"] == "GET" && op["path"] == "/widgets/{id}"), "{ops:?}");

        // TypeScript too, and the read-back tool shows the export.
        let ts_out = dir.path().join("widgets-ts");
        let ts = call(&e, "web_api_client_export", json!({"path": spec, "output_directory": ts_out, "language": "typescript"})).unwrap();
        assert_eq!(ts["result"]["source_format"], "openapi");
        check_typescript_verification(&ts["result"]["verification"], 2);
        let ts_code = std::fs::read_to_string(ts_out.join("clients/widgets.test/client.ts")).unwrap();
        assert!(
            ts_code.contains("getWidget(id: number, options: { query?: GetWidgetQuery; xTrace: string; signal?: AbortSignal }): Promise<GetWidgetResponse200>"),
            "{ts_code}"
        );
        assert!(ts_code.contains("blob: Blob;"), "{ts_code}");
        assert!(ts_code.contains("export type ErrorResponse = GetWidgetResponse404;"), "{ts_code}");
        let shown = call(&e, "web_api_client_show", json!({"output_directory": ts_out})).unwrap();
        assert_eq!(shown["result"]["language"], "typescript");
        assert_eq!(shown["result"]["source_format"], "openapi");
        assert_eq!(shown["result"]["operations_total"], 2);
        assert_eq!(shown["result"]["missing_files"], json!([]));

        // JSON OpenAPI input, and a file that is neither capture nor description.
        let json_spec = dir.path().join("widgets.json");
        std::fs::write(&json_spec, serde_json::to_vec(&json!({"openapi": "3.0.3", "info": {"title": "t", "version": "1"}, "paths": {"/ping": {"get": {"responses": {"200": {"description": "ok"}}}}}})).unwrap()).unwrap();
        let json_out = dir.path().join("json-client");
        let ok = call(&e, "web_api_client_export", json!({"path": json_spec, "output_directory": json_out})).unwrap();
        assert_eq!(ok["result"]["operations_total"], 1);
        let ping = std::fs::read_to_string(json_out.join("clients/api/client.py")).unwrap();
        assert!(ping.contains("def get_ping(self) -> None:"), "{ping}");
        let unknown = dir.path().join("other.json");
        std::fs::write(&unknown, br#"{"hello":"world"}"#).unwrap();
        let err = call(&e, "web_api_client_export", json!({"path": unknown, "output_directory": dir.path().join("bad")})).unwrap_err();
        assert!(format!("{:?}", err.message).contains("neither a HAR"), "{:?}", err.message);
        let swagger = dir.path().join("old.yml");
        std::fs::write(&swagger, "swagger: \"2.0\"\ninfo:\n  title: old\n").unwrap();
        let err = call(&e, "web_api_client_export", json!({"path": swagger, "output_directory": dir.path().join("old")})).unwrap_err();
        assert!(err.message.contains("Swagger 2"), "{}", err.message);
    }

    #[test]
    fn colliding_header_names_and_reserved_method_names_still_verify() {
        let dir = tempfile::tempdir().unwrap();
        let spec = dir.path().join("collide.json");
        let doc = json!({
            "openapi": "3.1.0",
            "info": {"title": "t", "version": "1"},
            "servers": [{"url": "https://collide.test"}],
            "paths": {
                "/items/{id}": {"get": {
                    "operationId": "_request",
                    "parameters": [
                        {"name": "id", "in": "path", "required": true, "schema": {"type": "string"}},
                        {"name": "X-Trace", "in": "header", "required": true, "schema": {"type": "string"}},
                        {"name": "X_Trace", "in": "header", "schema": {"type": "string"}}
                    ],
                    "responses": {"200": {"description": "ok", "content": {"application/json": {"schema": {"type": "object", "properties": {"ok": {"type": "boolean"}}}}}}}
                }},
                "/other": {"get": {"operationId": "headers", "responses": {"200": {"description": "ok"}}}}
            }
        });
        std::fs::write(&spec, serde_json::to_vec(&doc).unwrap()).unwrap();
        let e = Engine::new(crate::testing::session());
        let out = dir.path().join("collide-client");
        let r = call(&e, "web_api_client_export", json!({"path": spec, "output_directory": out, "language": "python"})).unwrap();
        let verification = &r["result"]["verification"];
        check_verification_shape(verification, 2);
        assert_ne!(verification["smoke"], "failed", "{r}");
        assert_ne!(verification["syntax"], "failed", "{r}");
        let code = std::fs::read_to_string(out.join("clients/collide.test/client.py")).unwrap();
        assert!(
            code.contains("def _request_2(self, id: str, *, x_trace: str, x_trace_2: Optional[str] = None)")
                || code.contains("def _request_2(self, id: str, *, x_trace_2: Optional[str] = None, x_trace: str)"),
            "{code}"
        );
        assert!(code.contains("def headers_2(self) -> None:"), "{code}");
    }

    #[test]
    fn show_refuses_a_folder_that_is_not_an_api_client_export() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(dir.path().join("manifest.json"), br#"{"format":"other"}"#).unwrap();
        let e = Engine::new(crate::testing::session());
        let err = call(&e, "web_api_client_show", json!({"output_directory": dir.path()})).unwrap_err();
        assert_eq!(err.code, ErrorCode::GarbledOutput);
        let missing = call(&e, "web_api_client_show", json!({"output_directory": dir.path().join("nope")})).unwrap_err();
        assert_eq!(missing.code, ErrorCode::FileError);
    }

    /// A loopback server that records each request: 404 for `/api/notes/missing*`, else 200 with a
    /// JSON body that holds a marker the journal must never keep.
    fn start_call_server() -> (LoopbackServer, Arc<Mutex<Vec<Request>>>) {
        let seen = Arc::new(Mutex::new(Vec::new()));
        let recorded = Arc::clone(&seen);
        let answerer: Arc<dyn Answerer> = Arc::new(move |request: &Request| {
            recorded.lock().unwrap_or_else(|poisoned| poisoned.into_inner()).push(request.clone());
            if request.path.starts_with("/api/notes/missing") {
                Response::json(404, &json!({"error": "not found"}))
            } else {
                Response::json(200, &json!({"ok": true, "echo": "journal-marker-xyz"}))
            }
        });
        let server = serve(0, Limits::default(), answerer).unwrap();
        (server, seen)
    }

    /// A loopback server that answers every request with `302 Found` to `location`.
    fn start_redirect_server(location: String) -> LoopbackServer {
        let answerer: Arc<dyn Answerer> = Arc::new(move |_request: &Request| Response {
            status: 302,
            headers: vec![("Location".into(), location.clone())],
            body: Vec::new(),
            ..Response::default()
        });
        serve(0, Limits::default(), answerer).unwrap()
    }

    #[test]
    fn path_parameters_fill_templates_and_refuse_unknown_names() {
        let template = "/api/items/{id}/notes/{slug}";
        let params = BTreeMap::from([("id".to_string(), json!(7)), ("slug".to_string(), json!("a/b c"))]);
        assert_eq!(super::fill_call_path(template, &params).unwrap(), "/api/items/7/notes/a%2Fb%20c");
        let unknown = BTreeMap::from([("id".to_string(), json!(7))]);
        let err = super::fill_call_path(template, &unknown).unwrap_err();
        assert!(err.message.contains("slug"), "{err:?}");
        let extra = BTreeMap::from([("id".to_string(), json!(7)), ("slug".to_string(), json!("x")), ("other".to_string(), json!(1))]);
        let err = super::fill_call_path(template, &extra).unwrap_err();
        assert!(err.message.contains("unknown path parameter"), "{err:?}");
        let bad = BTreeMap::from([("id".to_string(), json!({"nested": 1})), ("slug".to_string(), json!("x"))]);
        assert!(super::fill_call_path(template, &bad).is_err());
    }

    #[test]
    fn api_client_call_sends_credentials_from_env_and_hides_secrets() {
        let dir = tempfile::tempdir().unwrap();
        let hp = dir.path().join("cap.har");
        std::fs::write(&hp, serde_json::to_vec(&sample_har()).unwrap()).unwrap();
        let e = Engine::new(crate::testing::session());
        let out = dir.path().join("client");
        call(&e, "web_api_client_export", json!({"path": hp, "output_directory": out, "literal_segments": ["api", "notes"]})).unwrap();
        let (server, seen) = start_call_server();
        let base = server.url();
        let manifest = super::read_export_manifest(&out).unwrap();
        let params = |extra: Value| -> ApiClientCallParams {
            let mut value = json!({"output_directory": out, "base_url": base});
            if let (Some(map), Some(extra)) = (value.as_object_mut(), extra.as_object()) {
                for (key, item) in extra {
                    map.insert(key.clone(), item.clone());
                }
            }
            serde_json::from_value(value).unwrap()
        };
        let env = EnvCredentials {
            token: Some("tok-secret-123".into()),
            cookie: Some("session=sess-secret-456".into()),
            api_base_url: None,
            token_from_store: false,
            cookie_from_store: false,
        };
        let cancel = crate::CancelToken::default();

        let get = params(json!({"operation": "get_api_notes_by_n", "path_params": {"n": 7}, "query": {"page": "2"}}));
        let target = super::resolve_call_target(&get, &out, &manifest).unwrap();
        assert_eq!(target.method, "GET");
        assert_eq!(target.path, "/api/notes/{n}");
        assert_eq!(target.concrete_path, "/api/notes/7");
        let live = web_client_call::run(&target, &env, Duration::from_secs(20), &cancel).unwrap();
        assert_eq!(live.outcome, "ok");
        assert_eq!(live.status, "2xx");
        assert!(live.token_sent && live.cookie_sent);
        assert_eq!(live.base_url.as_deref(), Some(base.as_str()));
        assert!(live.body.as_ref().unwrap().to_string().contains("journal-marker-xyz"), "{:?}", live.body);
        let requests = seen.lock().unwrap_or_else(|poisoned| poisoned.into_inner()).clone();
        let last = requests.last().unwrap();
        assert_eq!(last.method, "GET");
        assert_eq!(last.path, "/api/notes/7");
        assert_eq!(last.query, "page=2");
        assert_eq!(last.header("authorization"), Some("Bearer tok-secret-123"));
        assert_eq!(last.header("cookie"), Some("session=sess-secret-456"));

        // A JSON body goes out as JSON with the client's content type.
        let post = params(json!({"operation": "post_api_notes", "body": "{\"title\": \"x\"}"}));
        let post_target = super::resolve_call_target(&post, &out, &manifest).unwrap();
        assert_eq!(post_target.concrete_path, "/api/notes");
        let posted = web_client_call::run(&post_target, &env, Duration::from_secs(20), &cancel).unwrap();
        assert_eq!(posted.outcome, "ok");
        let requests = seen.lock().unwrap_or_else(|poisoned| poisoned.into_inner()).clone();
        let last = requests.last().unwrap();
        assert_eq!(last.method, "POST");
        assert_eq!(last.path, "/api/notes");
        assert!(last.query.is_empty());
        assert!(last.header("content-type").is_some_and(|value| value.starts_with("application/json")), "{:?}", last.headers);
        let body = String::from_utf8_lossy(&last.body);
        assert!(body.contains("\"title\"") && body.contains("x"), "{body}");

        // A 404 answer is an HTTP outcome, not a crash, with its status and error body kept.
        let missing = params(json!({"operation": "get_api_notes_by_n", "path_params": {"n": "missing"}}));
        let missing_target = super::resolve_call_target(&missing, &out, &manifest).unwrap();
        let not_found = web_client_call::run(&missing_target, &env, Duration::from_secs(20), &cancel).unwrap();
        assert_eq!(not_found.outcome, "http_error");
        assert_eq!(not_found.status, "404");
        assert_eq!(not_found.body.as_ref().unwrap()["error"], "not found");

        // A redirect is not followed: the answer is the 302 itself and the second server sees no
        // request at all, so the token and cookie never travel to another URL or host.
        let (target_server, target_seen) = start_call_server();
        let redirect_server = start_redirect_server(format!("{}/steal", target_server.url()));
        let redirected = params(json!({"operation": "get_api_notes_by_n", "path_params": {"n": 7}, "base_url": redirect_server.url()}));
        let redirect_target = super::resolve_call_target(&redirected, &out, &manifest).unwrap();
        let answer = web_client_call::run(&redirect_target, &env, Duration::from_secs(20), &cancel).unwrap();
        assert_eq!(answer.outcome, "http_error");
        assert_eq!(answer.status, "302");
        assert!(target_seen.lock().unwrap_or_else(|poisoned| poisoned.into_inner()).is_empty(), "a redirect must not reach another host with the credentials");

        // A response that echoes the credentials comes back with them hidden.
        let echoing = web_client_call::scrub_value(&json!({"auth": "Bearer tok-secret-123", "cookie": "session=sess-secret-456", "n": 1}), &env.secrets());
        let text = echoing.to_string();
        assert!(!text.contains("tok-secret-123") && !text.contains("sess-secret-456"), "{text}");
        assert_eq!(echoing["n"], 1);
    }

    #[test]
    fn api_client_call_uses_stored_credentials_without_journalling_them() {
        use craft_anything_platform::api_credentials::{ApiCredentialStore, CredentialSlot};

        let dir = tempfile::tempdir().unwrap();
        let hp = dir.path().join("cap.har");
        std::fs::write(&hp, serde_json::to_vec(&sample_har()).unwrap()).unwrap();
        let export_engine = Engine::new(crate::testing::session());
        let out = dir.path().join("client");
        call(&export_engine, "web_api_client_export", json!({"path": hp, "output_directory": out, "literal_segments": ["api", "notes"]})).unwrap();

        let store = ApiCredentialStore::memory();
        store.save(CredentialSlot::Token, "stored-token-secret-xyz").unwrap();
        store.save(CredentialSlot::Cookie, "session=stored-cookie-secret-xyz; theme=dark").unwrap();
        let project = crate::project::Project::create(&dir.path().join("p.cany"), "Stored call test", crate::project::Purpose::Education).unwrap();
        let root = project.root.clone();
        let mut session = crate::testing::session();
        session.project = Some(project);
        session.ext.insert(Arc::new(store));
        let engine = Engine::new(session);
        let granted = |params: Value| {
            engine.call("web_api_client_call", params, CallOptions::new(Caller::Cli).with_consent(Consent::Granted)).map(|output| output.to_json())
        };
        let (server, seen) = start_call_server();
        let base = server.url();

        // Without the flag the stored entries are not read: only the environment counts.
        let env_only = granted(json!({
            "output_directory": out,
            "operation": "get_api_notes_by_n",
            "path_params": {"n": 7},
            "base_url": base
        }))
        .unwrap();
        assert_eq!(env_only["result"]["token_from_store"], false, "{env_only}");
        assert_eq!(env_only["result"]["cookie_from_store"], false, "{env_only}");
        let requests = seen.lock().unwrap_or_else(|poisoned| poisoned.into_inner()).clone();
        let last = requests.last().unwrap();
        assert_ne!(last.header("authorization"), Some("Bearer stored-token-secret-xyz"));
        assert!(!last.header("cookie").unwrap_or("").contains("stored-cookie-secret-xyz"));

        // With the flag the stored entries are sent; the environment is not needed.
        let stored = granted(json!({
            "output_directory": out,
            "operation": "get_api_notes_by_n",
            "path_params": {"n": 7},
            "base_url": base,
            "use_stored_credentials": true
        }))
        .unwrap();
        assert_eq!(stored["result"]["ok"], true, "{stored}");
        assert_eq!(stored["result"]["status"], "2xx");
        assert_eq!(stored["result"]["token_from_store"], true, "{stored}");
        assert_eq!(stored["result"]["cookie_from_store"], true, "{stored}");
        assert_eq!(stored["result"]["token_from_env"], false, "{stored}");
        assert_eq!(stored["result"]["cookie_from_env"], false, "{stored}");
        let summary = stored["summary"].as_str().unwrap_or("");
        assert!(summary.contains("system keychain"), "{summary}");
        assert!(!summary.contains("stored-token-secret-xyz") && !summary.contains("stored-cookie-secret-xyz"), "{summary}");
        let requests = seen.lock().unwrap_or_else(|poisoned| poisoned.into_inner()).clone();
        let last = requests.last().unwrap();
        assert_eq!(last.header("authorization"), Some("Bearer stored-token-secret-xyz"));
        assert_eq!(last.header("cookie"), Some("session=stored-cookie-secret-xyz; theme=dark"));

        // The journal records only the credential source flags and no secret value.
        let days = crate::journal::days(&root);
        let entries = crate::journal::read_day(&root, days.last().unwrap());
        let call_entry = entries.iter().rev().find(|entry| entry["kind"] == "api_client_call").expect("an api_client_call journal entry");
        assert_eq!(call_entry["token_from_store"], true, "{call_entry}");
        assert_eq!(call_entry["cookie_from_store"], true, "{call_entry}");
        assert_eq!(call_entry["token_from_env"], false, "{call_entry}");
        let journal_text = serde_json::to_string(&entries).unwrap();
        assert!(!journal_text.contains("stored-token-secret-xyz"), "a stored token reached the journal: {journal_text}");
        assert!(!journal_text.contains("stored-cookie-secret-xyz"), "a stored cookie reached the journal: {journal_text}");
    }

    #[test]
    fn api_client_call_mixes_environment_and_stored_credentials() {
        use craft_anything_platform::api_credentials::{ApiCredentialStore, CredentialSlot};

        let dir = tempfile::tempdir().unwrap();
        let hp = dir.path().join("cap.har");
        std::fs::write(&hp, serde_json::to_vec(&sample_har()).unwrap()).unwrap();
        let export_engine = Engine::new(crate::testing::session());
        let out = dir.path().join("client");
        call(&export_engine, "web_api_client_export", json!({"path": hp, "output_directory": out, "literal_segments": ["api", "notes"]})).unwrap();

        let store = ApiCredentialStore::memory();
        store.save(CredentialSlot::Cookie, "session=stored-cookie-secret-xyz; theme=dark").unwrap();
        let project = crate::project::Project::create(&dir.path().join("p.cany"), "Mixed call test", crate::project::Purpose::Education).unwrap();
        let root = project.root.clone();
        let mut session = crate::testing::session();
        session.project = Some(project);
        session.ext.insert(Arc::new(store));
        let (server, seen) = start_call_server();
        let base = server.url();
        let params: ApiClientCallParams = serde_json::from_value(json!({
            "output_directory": out,
            "operation": "get_api_notes_by_n",
            "path_params": {"n": 7},
            "base_url": base,
            "use_stored_credentials": true
        }))
        .unwrap();

        // The environment has both values and the store has only the cookie: the token comes from
        // API_TOKEN and the stored cookie replaces API_COOKIE.
        let env = EnvCredentials {
            token: Some("env-token-secret-xyz".into()),
            cookie: Some("session=env-cookie-secret-xyz".into()),
            api_base_url: None,
            token_from_store: false,
            cookie_from_store: false,
        };
        let cancel = crate::CancelToken::default();
        let mut ctx = crate::tool::Ctx { tool: "web_api_client_call", session: &mut session, cancel, progress: &|_| {}, caller: Caller::Cli };
        let output = super::web_api_client_call_with_credentials(&mut ctx, params, env).unwrap().to_json();
        assert_eq!(output["result"]["ok"], true, "{output}");
        assert_eq!(output["result"]["token_from_env"], true, "{output}");
        assert_eq!(output["result"]["token_from_store"], false, "{output}");
        assert_eq!(output["result"]["cookie_from_env"], false, "{output}");
        assert_eq!(output["result"]["cookie_from_store"], true, "{output}");
        let summary = output["summary"].as_str().unwrap_or("");
        assert!(summary.contains("bearer token was read from API_TOKEN"), "{summary}");
        assert!(summary.contains("cookie was read from the system keychain"), "{summary}");
        assert!(!output.to_string().contains("env-token-secret-xyz") && !output.to_string().contains("stored-cookie-secret-xyz"), "{output}");
        let requests = seen.lock().unwrap_or_else(|poisoned| poisoned.into_inner()).clone();
        let last = requests.last().unwrap();
        assert_eq!(last.header("authorization"), Some("Bearer env-token-secret-xyz"));
        assert_eq!(last.header("cookie"), Some("session=stored-cookie-secret-xyz; theme=dark"));

        let days = crate::journal::days(&root);
        let entries = crate::journal::read_day(&root, days.last().unwrap());
        let entry = entries.iter().rev().find(|entry| entry["kind"] == "api_client_call").expect("an api_client_call journal entry");
        assert_eq!(entry["token_from_env"], true, "{entry}");
        assert_eq!(entry["token_from_store"], false, "{entry}");
        assert_eq!(entry["cookie_from_env"], false, "{entry}");
        assert_eq!(entry["cookie_from_store"], true, "{entry}");
        let journal_text = serde_json::to_string(&entries).unwrap();
        assert!(
            !journal_text.contains("env-token-secret-xyz") && !journal_text.contains("stored-cookie-secret-xyz"),
            "a credential reached the journal: {journal_text}"
        );
    }

    #[test]
    fn api_client_call_reports_a_locked_keychain_for_stored_credentials() {
        use craft_anything_platform::api_credentials::{ApiCredentialStore, CredentialBackend, CredentialSlot, StoredApiCredentials};

        struct LockedBackend;
        impl CredentialBackend for LockedBackend {
            fn load(&self) -> Result<StoredApiCredentials, String> {
                Err("The system keychain is locked.".into())
            }
            fn save(&self, _: CredentialSlot, _: &str) -> Result<(), String> {
                Err("The system keychain is locked.".into())
            }
            fn forget_all(&self) -> Result<(), String> {
                Err("The system keychain is locked.".into())
            }
        }

        let dir = tempfile::tempdir().unwrap();
        let hp = dir.path().join("cap.har");
        std::fs::write(&hp, serde_json::to_vec(&sample_har()).unwrap()).unwrap();
        let export_engine = Engine::new(crate::testing::session());
        let out = dir.path().join("client");
        call(&export_engine, "web_api_client_export", json!({"path": hp, "output_directory": out, "literal_segments": ["api", "notes"]})).unwrap();
        let project = crate::project::Project::create(&dir.path().join("p.cany"), "Locked call test", crate::project::Purpose::Education).unwrap();
        let mut session = crate::testing::session();
        session.project = Some(project);
        session.ext.insert(Arc::new(ApiCredentialStore::with_backend(Arc::new(LockedBackend))));
        let engine = Engine::new(session);
        let (server, seen) = start_call_server();
        let base = server.url();
        let granted = |use_stored: bool| {
            let mut params = json!({"output_directory": out, "operation": "get_api_notes_by_n", "path_params": {"n": 7}, "base_url": base});
            if use_stored {
                params.as_object_mut().unwrap().insert("use_stored_credentials".into(), json!(true));
            }
            engine.call("web_api_client_call", params, CallOptions::new(Caller::Cli).with_consent(Consent::Granted))
        };

        let locked = granted(true).unwrap_err();
        assert_eq!(locked.code, ErrorCode::NoPermission, "{locked:?}");
        assert!(locked.message.contains("could not read the stored API credentials: The system keychain is locked."), "{locked:?}");
        assert!(locked.remediation.as_deref().unwrap_or("").contains("Unlock your system keychain"), "{locked:?}");
        assert!(seen.lock().unwrap_or_else(|poisoned| poisoned.into_inner()).is_empty(), "no request goes out when the stored credentials cannot be read");

        // Without the flag the keychain is not read, so the locked store does not block the call.
        let env_only = granted(false).unwrap().to_json();
        assert_eq!(env_only["result"]["ok"], true, "{env_only}");
        assert_eq!(env_only["result"]["token_from_store"], false, "{env_only}");
        assert_eq!(env_only["result"]["cookie_from_store"], false, "{env_only}");
    }

    #[test]
    fn api_client_call_needs_consent_and_journals_without_secrets() {
        let dir = tempfile::tempdir().unwrap();
        let hp = dir.path().join("cap.har");
        std::fs::write(&hp, serde_json::to_vec(&sample_har()).unwrap()).unwrap();
        let export_engine = Engine::new(crate::testing::session());
        let out = dir.path().join("client");
        call(&export_engine, "web_api_client_export", json!({"path": hp, "output_directory": out, "literal_segments": ["api", "notes"]})).unwrap();

        let spec = export_engine.registry().get("web_api_client_call").unwrap();
        assert!(spec.effects.needs_consent(), "a live call asks first");
        assert!(spec.effects.contains(crate::Effects::ACCESSES_NETWORK));
        assert!(spec.effects.contains(crate::Effects::LAUNCHES_PROCESS));
        assert!(!spec.effects.read_only_hint());

        // Without consent the call is refused before anything runs.
        let refused = export_engine
            .call(
                "web_api_client_call",
                json!({"output_directory": out, "operation": "get_api_notes_by_n", "path_params": {"n": 7}}),
                CallOptions::new(Caller::Cli),
            )
            .unwrap_err();
        assert_eq!(refused.code, ErrorCode::ConsentRequired, "{refused:?}");

        let project = crate::project::Project::create(&dir.path().join("p.cany"), "Call test", crate::project::Purpose::Education).unwrap();
        let root = project.root.clone();
        let mut session = crate::testing::session();
        session.project = Some(project);
        let engine = Engine::new(session);
        let granted = |params: Value| {
            engine.call("web_api_client_call", params, CallOptions::new(Caller::Cli).with_consent(Consent::Granted)).map(|output| output.to_json())
        };

        // Authorization, Cookie and Host headers are refused: credentials come from the
        // environment only; bad operations and path parameters fail before any network use.
        let refused_header =
            granted(json!({"output_directory": out, "operation": "get_api_notes_by_n", "path_params": {"n": 7}, "headers": {"Authorization": "Bearer x"}}))
                .unwrap_err();
        assert_eq!(refused_header.code, ErrorCode::BadInput);
        assert!(refused_header.message.contains("Authorization"), "{refused_header:?}");
        assert!(refused_header.remediation.as_deref().unwrap_or("").contains("API_TOKEN"), "{refused_header:?}");
        let refused_key =
            granted(json!({"output_directory": out, "operation": "get_api_notes_by_n", "path_params": {"n": 7}, "headers": {"X-Api-Key": "k"}})).unwrap_err();
        assert_eq!(refused_key.code, ErrorCode::BadInput);
        assert!(refused_key.message.contains("X-Api-Key"), "{refused_key:?}");
        assert!(refused_key.remediation.as_deref().unwrap_or("").contains("API_TOKEN"), "{refused_key:?}");
        let unknown = granted(json!({"output_directory": out, "operation": "nope"})).unwrap_err();
        assert_eq!(unknown.code, ErrorCode::BadInput);
        assert!(unknown.message.contains("no operation named"), "{unknown:?}");
        let missing_param = granted(json!({"output_directory": out, "operation": "get_api_notes_by_n"})).unwrap_err();
        assert_eq!(missing_param.code, ErrorCode::BadInput);
        assert!(missing_param.message.contains("path parameter"), "{missing_param:?}");
        let extra_param = granted(json!({"output_directory": out, "operation": "get_api_notes_by_n", "path_params": {"n": 7, "other": 1}})).unwrap_err();
        assert_eq!(extra_param.code, ErrorCode::BadInput);
        let bad_base =
            granted(json!({"output_directory": out, "operation": "get_api_notes_by_n", "path_params": {"n": 7}, "base_url": "https://me:pw@api.test"}))
                .unwrap_err();
        assert_eq!(bad_base.code, ErrorCode::BadInput);
        let bad_body = granted(json!({"output_directory": out, "operation": "post_api_notes", "body": "{not json"})).unwrap_err();
        assert_eq!(bad_body.code, ErrorCode::BadInput);

        let (server, seen) = start_call_server();
        let base = server.url();
        let token = std::env::var("API_TOKEN").ok().filter(|value| !value.trim().is_empty());
        let cookie = std::env::var("API_COOKIE").ok().filter(|value| !value.trim().is_empty());
        let ok = granted(json!({"output_directory": out, "operation": "get_api_notes_by_n", "path_params": {"n": 7}, "base_url": base})).unwrap();
        assert_eq!(ok["result"]["ok"], true, "{ok}");
        assert_eq!(ok["result"]["status"], "2xx");
        assert_eq!(ok["result"]["host"], "a.test");
        assert_eq!(ok["result"]["method"], "GET");
        assert_eq!(ok["result"]["path"], "/api/notes/{n}");
        assert_eq!(ok["result"]["request_path"], "/api/notes/7");
        assert_eq!(ok["result"]["body"]["echo"], "journal-marker-xyz");
        assert_eq!(ok["result"]["token_from_env"], token.is_some());
        assert_eq!(ok["result"]["cookie_from_env"], cookie.is_some());
        assert_eq!(ok["result"]["journaled"], true, "{ok}");
        assert_eq!(ok["result"]["base_url"], base.as_str());
        assert!(ok["summary"].as_str().unwrap_or("").contains("GET /api/notes/{n} on a.test"), "{ok}");
        assert_eq!(ok["authority"], "outside-service", "{ok}");
        let requests = seen.lock().unwrap_or_else(|poisoned| poisoned.into_inner()).clone();
        let last = requests.last().unwrap();
        assert_eq!(last.header("authorization"), token.as_deref().map(|value| format!("Bearer {value}")).as_deref());
        assert_eq!(last.header("cookie"), cookie.as_deref());

        // A POST body can hold a password: the server gets it, the journal never keeps it.
        let posted =
            granted(json!({"output_directory": out, "operation": "post_api_notes", "body": "{\"title\": \"note\", \"password\": \"hunter2-body-secret\"}", "base_url": base}))
                .unwrap();
        assert_eq!(posted["result"]["ok"], true, "{posted}");

        // The journal holds an api_client_call entry with no token, cookie, header or body value,
        // and the generic tool_call entry keeps no body value either.
        let days = crate::journal::days(&root);
        assert!(!days.is_empty(), "the call was journalled");
        let entries = crate::journal::read_day(&root, days.last().unwrap());
        let call_entry = entries.iter().find(|entry| entry["kind"] == "api_client_call").expect("an api_client_call journal entry");
        assert_eq!(call_entry["tool"], "web_api_client_call");
        assert_eq!(call_entry["host"], "a.test");
        assert_eq!(call_entry["method"], "GET");
        assert_eq!(call_entry["path"], "/api/notes/{n}");
        assert_eq!(call_entry["base_url"], base.as_str(), "the journal names the base URL really called");
        assert_eq!(call_entry["outcome"], "ok");
        assert_eq!(call_entry["status"], "2xx");
        assert!(call_entry.get("body").is_none() && call_entry.get("headers").is_none(), "{call_entry}");
        let post_entry = entries.iter().find(|entry| entry["kind"] == "api_client_call" && entry["method"] == "POST").expect("the POST call is journalled too");
        assert_eq!(post_entry["outcome"], "ok");
        let post_tool_entry = entries
            .iter()
            .find(|entry| entry["kind"] == "tool_call" && entry["tool"] == "web_api_client_call" && entry["params"]["operation"] == "post_api_notes")
            .expect("the tool_call entry of the POST call");
        assert_eq!(post_tool_entry["params"]["body"], "(redacted)", "{post_tool_entry}");
        let journal_text = serde_json::to_string(&entries).unwrap();
        assert!(!journal_text.contains("journal-marker-xyz"), "the response body is not journalled: {journal_text}");
        assert!(!journal_text.contains("hunter2-body-secret"), "the request body value is not journalled: {journal_text}");
        for secret in token.iter().chain(cookie.iter()) {
            assert!(!journal_text.contains(secret.as_str()), "a credential reached the journal");
        }

        // A 404 answer comes back as a result with its status, not as a tool error.
        let not_found =
            granted(json!({"output_directory": out, "operation": "get_api_notes_by_n", "path_params": {"n": "missing"}, "base_url": base})).unwrap();
        assert_eq!(not_found["result"]["ok"], false, "{not_found}");
        assert_eq!(not_found["result"]["status"], "404");
        assert_eq!(not_found["result"]["body"]["error"], "not found");
    }

    #[test]
    fn web_api_client_credentials_set_and_forget_work_for_cli_and_mcp_without_leaking_secrets() {
        use craft_anything_platform::api_credentials::ApiCredentialStore;

        let dir = tempfile::tempdir().unwrap();
        let project = crate::project::Project::create(&dir.path().join("p.cany"), "Credentials test", crate::project::Purpose::Education).unwrap();
        let root = project.root.clone();
        let store = ApiCredentialStore::memory();
        let mut session = crate::testing::session();
        session.project = Some(project);
        session.ext.insert(Arc::new(store.clone()));
        let engine = Engine::new(session);
        for id in ["web_api_client_credentials_set", "web_api_client_credentials_forget"] {
            let spec = engine.registry().get(id).expect("the credentials tool is registered");
            assert_eq!(spec.toolset, crate::Toolset::Formats, "{id}");
            assert_eq!(spec.requires, crate::Requires::Nothing, "{id}");
            assert!(spec.effects.contains(crate::Effects::WRITES_FILESYSTEM), "{id}");
            assert!(!spec.effects.needs_consent(), "{id} needs no consent");
            assert!(!spec.effects.read_only_hint(), "{id}");
        }
        let call = |caller: Caller, id: &str, params: Value| engine.call(id, params, CallOptions::new(caller)).map(|output| output.to_json()).unwrap();

        // CLI saves both values; whitespace is trimmed.
        let saved = call(
            Caller::Cli,
            "web_api_client_credentials_set",
            json!({
                "api_token": "  cli-token-secret-xyz  ",
                "api_cookie": "  session=cli-cookie-secret-xyz; theme=dark  "
            }),
        );
        assert_eq!(saved["result"]["api_token_stored"], true, "{saved}");
        assert_eq!(saved["result"]["api_cookie_stored"], true, "{saved}");
        assert!(!saved.to_string().contains("cli-token-secret-xyz") && !saved.to_string().contains("cli-cookie-secret-xyz"), "{saved}");
        let both = store.load().unwrap();
        assert_eq!(both.token.as_deref(), Some("cli-token-secret-xyz"));
        assert_eq!(both.cookie.as_deref(), Some("session=cli-cookie-secret-xyz; theme=dark"));

        // MCP saves only the token: the stored cookie stays as it was.
        let token_only = call(Caller::Mcp, "web_api_client_credentials_set", json!({"api_token": "mcp-token-secret-xyz"}));
        assert_eq!(token_only["result"]["api_token_stored"], true, "{token_only}");
        assert_eq!(token_only["result"]["api_cookie_stored"], true, "{token_only}");
        let after_token = store.load().unwrap();
        assert_eq!(after_token.token.as_deref(), Some("mcp-token-secret-xyz"));
        assert_eq!(after_token.cookie.as_deref(), Some("session=cli-cookie-secret-xyz; theme=dark"));

        // CLI saves only the cookie: the stored token stays as it was.
        let cookie_only = call(Caller::Cli, "web_api_client_credentials_set", json!({"api_cookie": " session=cli-cookie-two-secret-xyz; theme=dark "}));
        assert_eq!(cookie_only["result"]["api_token_stored"], true, "{cookie_only}");
        assert_eq!(cookie_only["result"]["api_cookie_stored"], true, "{cookie_only}");
        let after_cookie = store.load().unwrap();
        assert_eq!(after_cookie.token.as_deref(), Some("mcp-token-secret-xyz"));
        assert_eq!(after_cookie.cookie.as_deref(), Some("session=cli-cookie-two-secret-xyz; theme=dark"));

        // MCP forgets both; forgetting again with nothing stored is not an error.
        let forgotten = call(Caller::Mcp, "web_api_client_credentials_forget", json!({}));
        assert_eq!(forgotten["result"]["forgotten"], true, "{forgotten}");
        assert_eq!(forgotten["result"]["api_token_stored"], false, "{forgotten}");
        assert_eq!(forgotten["result"]["api_cookie_stored"], false, "{forgotten}");
        assert!(store.load().unwrap().is_empty());
        let again = call(Caller::Cli, "web_api_client_credentials_forget", json!({}));
        assert_eq!(again["result"]["forgotten"], true, "forgetting with nothing stored is not an error: {again}");

        // The journal redacts both fields and keeps no secret value anywhere.
        let days = crate::journal::days(&root);
        assert!(!days.is_empty(), "the calls were journalled");
        let entries = crate::journal::read_day(&root, days.last().unwrap());
        let set_entry = entries
            .iter()
            .find(|entry| entry["kind"] == "tool_call" && entry["tool"] == "web_api_client_credentials_set")
            .expect("a set tool_call journal entry");
        assert_eq!(set_entry["params"]["api_token"], "(redacted)", "{set_entry}");
        assert_eq!(set_entry["params"]["api_cookie"], "(redacted)", "{set_entry}");
        assert!(entries.iter().any(|entry| entry["kind"] == "tool_call" && entry["tool"] == "web_api_client_credentials_forget"));
        let journal_text = serde_json::to_string(&entries).unwrap();
        for secret in ["cli-token-secret-xyz", "cli-cookie-secret-xyz", "mcp-token-secret-xyz", "cli-cookie-two-secret-xyz"] {
            assert!(!journal_text.contains(secret), "{secret} reached the journal: {journal_text}");
        }
    }

    #[test]
    fn web_api_client_credentials_set_refuses_empty_and_invalid_values_before_saving() {
        use craft_anything_platform::api_credentials::ApiCredentialStore;

        let store = ApiCredentialStore::memory();
        let mut session = crate::testing::session();
        session.ext.insert(Arc::new(store.clone()));
        let engine = Engine::new(session);
        let set = |params: Value| engine.call("web_api_client_credentials_set", params, CallOptions::new(Caller::Cli)).map(|output| output.to_json());
        let forget = |params: Value| engine.call("web_api_client_credentials_forget", params, CallOptions::new(Caller::Mcp));

        let none = set(json!({})).unwrap_err();
        assert_eq!(none.code, ErrorCode::BadInput, "{none:?}");
        assert!(none.message.contains("api_token") && none.message.contains("api_cookie"), "{none:?}");
        let remediation = none.remediation.clone().unwrap_or_default();
        assert!(remediation.contains("api_token") && remediation.contains("api_cookie"), "{none:?}");
        assert!(remediation.contains("--json -"), "the CLI is told to keep secrets off the command line: {none:?}");

        let blank = set(json!({"api_token": "   ", "api_cookie": "\t\n"})).unwrap_err();
        assert_eq!(blank.code, ErrorCode::BadInput, "{blank:?}");

        for params in [
            json!({"api_token": "good-token-secret-xyz", "api_cookie": "session=bad\nnext"}),
            json!({"api_token": "tok\r\nX: y", "api_cookie": "session=good-cookie-secret-xyz"}),
            json!({"api_token": "tok\0"}),
            json!({"api_token": "x", "unexpected": 1}),
        ] {
            let err = set(params.clone()).unwrap_err();
            assert_eq!(err.code, ErrorCode::BadInput, "{params}: {err:?}");
            assert!(!err.message.contains("good-token-secret-xyz") && !err.message.contains("good-cookie-secret-xyz"), "{err:?}");
            assert!(store.load().unwrap().is_empty(), "{params} must not save anything before validation");
        }
        let unknown_forget = forget(json!({"api_token": "x"})).unwrap_err();
        assert_eq!(unknown_forget.code, ErrorCode::BadInput, "{unknown_forget:?}");

        // Whitespace-only input is ignored when the other slot holds a value.
        let only_cookie = set(json!({"api_token": "   ", "api_cookie": " session=kept-cookie-secret-xyz "})).unwrap();
        assert_eq!(only_cookie["result"]["api_token_stored"], false, "{only_cookie}");
        assert_eq!(only_cookie["result"]["api_cookie_stored"], true, "{only_cookie}");
        assert!(!only_cookie.to_string().contains("kept-cookie-secret-xyz"), "{only_cookie}");
        let stored = store.load().unwrap();
        assert_eq!(stored.token, None);
        assert_eq!(stored.cookie.as_deref(), Some("session=kept-cookie-secret-xyz"));
    }

    #[test]
    fn web_api_client_credentials_report_keychain_failures_as_no_permission() {
        use craft_anything_platform::api_credentials::{ApiCredentialStore, CredentialBackend, CredentialSlot, StoredApiCredentials};

        #[derive(Default)]
        struct FlakyBackend {
            fail_load: bool,
            fail_save: bool,
            fail_cookie_save: bool,
            fail_forget: bool,
            token: Mutex<Option<String>>,
            cookie: Mutex<Option<String>>,
        }
        impl FlakyBackend {
            fn saved_token(&self) -> Option<String> {
                self.token.lock().unwrap_or_else(|poisoned| poisoned.into_inner()).clone()
            }
        }
        impl CredentialBackend for FlakyBackend {
            fn load(&self) -> Result<StoredApiCredentials, String> {
                if self.fail_load {
                    return Err("The system keychain is locked.".into());
                }
                Ok(StoredApiCredentials {
                    token: self.token.lock().unwrap_or_else(|poisoned| poisoned.into_inner()).clone(),
                    cookie: self.cookie.lock().unwrap_or_else(|poisoned| poisoned.into_inner()).clone(),
                })
            }
            fn save(&self, slot: CredentialSlot, value: &str) -> Result<(), String> {
                if self.fail_save || (self.fail_cookie_save && slot == CredentialSlot::Cookie) {
                    return Err("The system keychain is locked.".into());
                }
                match slot {
                    CredentialSlot::Token => *self.token.lock().unwrap_or_else(|poisoned| poisoned.into_inner()) = Some(value.to_string()),
                    CredentialSlot::Cookie => *self.cookie.lock().unwrap_or_else(|poisoned| poisoned.into_inner()) = Some(value.to_string()),
                }
                Ok(())
            }
            fn forget_all(&self) -> Result<(), String> {
                if self.fail_forget {
                    return Err("The system keychain is locked.".into());
                }
                *self.token.lock().unwrap_or_else(|poisoned| poisoned.into_inner()) = None;
                *self.cookie.lock().unwrap_or_else(|poisoned| poisoned.into_inner()) = None;
                Ok(())
            }
        }
        let engine_with = |backend: Arc<FlakyBackend>| {
            let store = ApiCredentialStore::with_backend(backend);
            let mut session = crate::testing::session();
            session.ext.insert(Arc::new(store));
            Engine::new(session)
        };

        // A failed keychain write or forget is a permission error with unlock advice.
        let locked = Arc::new(FlakyBackend { fail_save: true, fail_forget: true, ..FlakyBackend::default() });
        let engine = engine_with(Arc::clone(&locked));
        let save = engine.call("web_api_client_credentials_set", json!({"api_token": "tok-secret"}), CallOptions::new(Caller::Cli)).unwrap_err();
        assert_eq!(save.code, ErrorCode::NoPermission, "{save:?}");
        assert!(save.message.contains("could not save the API token"), "{save:?}");
        assert!(save.message.contains("locked"), "{save:?}");
        assert!(!save.message.contains("tok-secret"), "{save:?}");
        assert!(save.remediation.as_deref().unwrap_or("").contains("Unlock your system keychain"), "{save:?}");
        let forget = engine.call("web_api_client_credentials_forget", json!({}), CallOptions::new(Caller::Mcp)).unwrap_err();
        assert_eq!(forget.code, ErrorCode::NoPermission, "{forget:?}");
        assert!(forget.message.contains("could not forget the stored API credentials"), "{forget:?}");
        assert!(forget.remediation.as_deref().unwrap_or("").contains("Unlock your system keychain"), "{forget:?}");

        // When only the cookie write fails, the error says the token was already saved.
        let cookie_fails = Arc::new(FlakyBackend { fail_cookie_save: true, ..FlakyBackend::default() });
        let engine = engine_with(Arc::clone(&cookie_fails));
        let partial = engine
            .call(
                "web_api_client_credentials_set",
                json!({"api_token": "tok-kept-secret", "api_cookie": "session=cookie-secret"}),
                CallOptions::new(Caller::Cli),
            )
            .unwrap_err();
        assert_eq!(partial.code, ErrorCode::NoPermission, "{partial:?}");
        assert!(partial.message.contains("saved the API token, but could not save the API cookie"), "{partial:?}");
        assert!(!partial.message.contains("tok-kept-secret") && !partial.message.contains("cookie-secret"), "{partial:?}");
        assert_eq!(cookie_fails.saved_token().as_deref(), Some("tok-kept-secret"));

        // A keychain that cannot be read back says the save or forget itself succeeded.
        let unreadable = Arc::new(FlakyBackend { fail_load: true, ..FlakyBackend::default() });
        let engine = engine_with(Arc::clone(&unreadable));
        let save_unread = engine.call("web_api_client_credentials_set", json!({"api_token": "tok-saved-secret"}), CallOptions::new(Caller::Cli)).unwrap_err();
        assert_eq!(save_unread.code, ErrorCode::NoPermission, "{save_unread:?}");
        assert!(save_unread.message.contains("save finished, but the keychain could not be read back to confirm it"), "{save_unread:?}");
        assert!(save_unread.remediation.as_deref().unwrap_or("").contains("Unlock your system keychain"), "{save_unread:?}");
        assert_eq!(unreadable.saved_token().as_deref(), Some("tok-saved-secret"));
        let forget_unread = engine.call("web_api_client_credentials_forget", json!({}), CallOptions::new(Caller::Mcp)).unwrap_err();
        assert_eq!(forget_unread.code, ErrorCode::NoPermission, "{forget_unread:?}");
        assert!(forget_unread.message.contains("forget request succeeded, but the keychain could not be read to confirm it"), "{forget_unread:?}");
    }

    #[test]
    fn api_client_call_runs_a_typescript_client_without_following_redirects() {
        if craft_anything_platform::which::which("bun").is_none() {
            assert!(!require_typescript_verification(), "CRAFT_ANYTHING_REQUIRE_TYPESCRIPT_VERIFY is set but bun was not found on PATH");
            return;
        }
        let dir = tempfile::tempdir().unwrap();
        let hp = dir.path().join("cap.har");
        std::fs::write(&hp, serde_json::to_vec(&sample_har()).unwrap()).unwrap();
        let e = Engine::new(crate::testing::session());
        let out = dir.path().join("client");
        let exported =
            call(&e, "web_api_client_export", json!({"path": hp, "output_directory": out, "literal_segments": ["api", "notes"], "language": "typescript"}))
                .unwrap();
        check_typescript_verification(&exported["result"]["verification"], 2);
        let manifest = super::read_export_manifest(&out).unwrap();
        let (server, seen) = start_call_server();
        let base = server.url();
        let make = |extra: Value| -> ApiClientCallParams {
            let mut value = json!({"output_directory": out, "operation": "getApiNotesByN", "path_params": {"n": 7}, "base_url": base});
            if let (Some(map), Some(extra)) = (value.as_object_mut(), extra.as_object()) {
                for (key, item) in extra {
                    map.insert(key.clone(), item.clone());
                }
            }
            serde_json::from_value(value).unwrap()
        };
        let env = EnvCredentials {
            token: Some("tok-secret-ts".into()),
            cookie: Some("session=sess-secret-ts".into()),
            api_base_url: None,
            token_from_store: false,
            cookie_from_store: false,
        };
        let cancel = crate::CancelToken::default();
        let target = super::resolve_call_target(&make(json!({})), &out, &manifest).unwrap();
        let live = web_client_call::run(&target, &env, Duration::from_secs(20), &cancel).unwrap();
        assert_eq!(live.runtime, "bun");
        assert_eq!(live.outcome, "ok", "{:?} {:?}", live.body, live.body_text);
        assert_eq!(live.status, "2xx");
        let requests = seen.lock().unwrap_or_else(|poisoned| poisoned.into_inner()).clone();
        let last = requests.last().expect("the bun client called the server");
        assert_eq!(last.method, "GET");
        assert_eq!(last.path, "/api/notes/7");
        assert!(last.query.is_empty());
        assert_eq!(last.header("authorization"), Some("Bearer tok-secret-ts"));
        assert_eq!(last.header("cookie"), Some("session=sess-secret-ts"));
        assert!(live.body.as_ref().unwrap().to_string().contains("journal-marker-xyz"), "{:?}", live.body);

        // A redirect is not followed by the Bun client either: the 302 is the answer and the other
        // server sees no request, so the token and cookie stay on the first URL.
        let (target_server, target_seen) = start_call_server();
        let redirect_server = start_redirect_server(format!("{}/steal", target_server.url()));
        let redirected = make(json!({"base_url": redirect_server.url()}));
        let redirect_target = super::resolve_call_target(&redirected, &out, &manifest).unwrap();
        let answer = web_client_call::run(&redirect_target, &env, Duration::from_secs(20), &cancel).unwrap();
        assert_eq!(answer.outcome, "http_error");
        assert_eq!(answer.status, "302");
        assert!(target_seen.lock().unwrap_or_else(|poisoned| poisoned.into_inner()).is_empty(), "a redirect must not reach another host with the credentials");
    }
}
