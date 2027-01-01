//! The live-call flow of an API client export: stored credentials, the per-operation buttons, the
//! call form, the consent card, the running job and the result card. It stays separate from the
//! export panel's file viewer in `api_client_ui`.

use crate::i18n::{tr, trf};
use crate::theme::{self, Tokens};
use crate::widgets;
use crate::{CraftApp, CredentialAction, CredentialDone, Done, icons};
use craft_anything_engine::evidence::{Evidence, ToolError};
use craft_anything_engine::tools::web_client_tools::{credential_worker_failure, forget_credentials, read_credentials, save_credentials};
use craft_anything_platform::api_credentials::ApiCredentialStore;
use egui::{RichText, Ui};
use serde_json::{Map, Value, json};
use std::path::{Path, PathBuf};

const CALL_TOOL: &str = "web_api_client_call";

/// True when the evidence is one live call of an exported API client.
pub(crate) fn is_call(e: &Evidence) -> bool {
    e.operation == CALL_TOOL
}

/// The state the call controls, the keychain fields and the result card keep between frames.
pub(crate) struct State {
    cache: Option<OpsCache>,
    draft: Option<Draft>,
    consent: Option<PendingCall>,
    running: Option<Running>,
    last: Option<Outcome>,
    store: ApiCredentialStore,
    credentials: CredentialUi,
    cred_request: u64,
}

impl Default for State {
    fn default() -> Self {
        Self::with_store(ApiCredentialStore::memory())
    }
}

impl State {
    /// A state over `store`: the system keychain in the app, an in-memory store in tests/demos.
    pub(crate) fn with_store(store: ApiCredentialStore) -> Self {
        State { cache: None, draft: None, consent: None, running: None, last: None, store, credentials: CredentialUi::default(), cred_request: 0 }
    }

    fn ensure_cache(&mut self, e: &Evidence) {
        let manifest = e.result.get("manifest").and_then(Value::as_str).unwrap_or_default().to_string();
        if self.cache.as_ref().is_some_and(|cache| cache.export_id == e.id && cache.manifest == manifest) {
            return;
        }
        let (clients, error) = match load_manifest_operations(e) {
            Ok(clients) => (clients, None),
            Err(error) => (Vec::new(), Some(error)),
        };
        self.cache = Some(OpsCache { export_id: e.id.clone(), manifest, clients, error });
    }
}

#[derive(Default)]
struct CredentialUi {
    /// True once the first read of the keychain was started.
    loaded: bool,
    /// The keychain job still running, if any.
    job: Option<u64>,
    /// What the running job is doing, so a worker failure retries the same action.
    job_action: CredentialAction,
    token_saved: bool,
    cookie_saved: bool,
    /// The failed job and its tool error (message and remediation).
    failure: Option<(CredentialAction, ToolError)>,
    token_input: String,
    cookie_input: String,
}

struct OpsCache {
    export_id: String,
    manifest: String,
    clients: Vec<ClientOps>,
    error: Option<String>,
}

#[derive(Clone)]
struct ClientOps {
    host: String,
    operations: Vec<Operation>,
}

#[derive(Clone)]
struct Operation {
    method: String,
    path: String,
    name: String,
}

struct Draft {
    export_id: String,
    output_directory: String,
    host: String,
    operation: String,
    method: String,
    path: String,
    path_params: Vec<(String, String)>,
    query: String,
    body: String,
    base_url: String,
    error: Option<String>,
}

struct PendingCall {
    export_id: String,
    host: String,
    operation: String,
    method: String,
    path: String,
    target: String,
    params: Value,
}

struct Running {
    job: u64,
    export_id: String,
    host: String,
    operation: String,
    method: String,
    path: String,
}

struct Outcome {
    output_directory: String,
    host: String,
    operation: String,
    method: String,
    path: String,
    result: Result<Value, ToolError>,
}

enum FormAction {
    Submit(PendingCall),
    Cancel,
}

enum ConsentAction {
    Allow,
    Cancel,
    None,
}

enum CredentialRetry {
    Check,
    Save { token: String, cookie: String },
    Forget,
}

#[derive(Default)]
struct CredentialUiAction {
    save: Option<(String, String)>,
    forget: bool,
    retry: Option<CredentialRetry>,
}

#[derive(Default)]
struct SectionAction {
    allow: Option<PendingCall>,
    save_credentials: Option<(String, String)>,
    forget_credentials: bool,
    retry_credentials: Option<CredentialRetry>,
}

fn path_parameters(path: &str) -> Vec<String> {
    let mut names = Vec::new();
    let mut rest = path;
    while let Some(open) = rest.find('{') {
        let after = &rest[open + 1..];
        let Some(close) = after.find('}') else { break };
        let name = &after[..close];
        if !name.is_empty() && !names.iter().any(|seen| seen == name) {
            names.push(name.to_string());
        }
        rest = &after[close + 1..];
    }
    names
}

fn parse_manifest_operations(manifest: &Value) -> Result<Vec<ClientOps>, String> {
    let rows = manifest.get("clients").and_then(Value::as_array).ok_or_else(|| tr("manifest.json names no clients."))?;
    let mut clients = Vec::new();
    for row in rows {
        let host = row.get("host").and_then(Value::as_str).unwrap_or("").to_string();
        let mut operations = Vec::new();
        if let Some(list) = row.get("operations_list").and_then(Value::as_array) {
            for op in list {
                let (Some(method), Some(path), Some(name)) =
                    (op.get("method").and_then(Value::as_str), op.get("path").and_then(Value::as_str), op.get("name").and_then(Value::as_str))
                else {
                    continue;
                };
                operations.push(Operation { method: method.to_string(), path: path.to_string(), name: name.to_string() });
            }
        }
        if !operations.is_empty() {
            clients.push(ClientOps { host, operations });
        }
    }
    if clients.is_empty() {
        return Err(tr("This export has no operations to call."));
    }
    Ok(clients)
}

fn load_manifest_operations(e: &Evidence) -> Result<Vec<ClientOps>, String> {
    let directory = e.result.get("output_directory").and_then(Value::as_str).ok_or_else(|| tr("The export result names no output folder."))?;
    let manifest_path = e.result.get("manifest").and_then(Value::as_str).map(PathBuf::from).unwrap_or_else(|| Path::new(directory).join("manifest.json"));
    let text = std::fs::read_to_string(&manifest_path).map_err(|error| trf("Could not read manifest.json: {error}", &[("error", &error.to_string())]))?;
    let manifest: Value = serde_json::from_str(&text).map_err(|error| trf("manifest.json is not valid JSON: {error}", &[("error", &error.to_string())]))?;
    parse_manifest_operations(&manifest)
}

fn parse_query(text: &str) -> Result<Map<String, Value>, String> {
    let mut query = Map::new();
    for (index, raw) in text.lines().enumerate() {
        let line = raw.trim();
        if line.is_empty() {
            continue;
        }
        let Some((key, value)) = line.split_once('=') else {
            let number = (index + 1).to_string();
            return Err(trf("Query line {line} must be key=value.", &[("line", &number)]));
        };
        let key = key.trim();
        if key.is_empty() {
            let number = (index + 1).to_string();
            return Err(trf("Query line {line} needs a key before '='.", &[("line", &number)]));
        }
        let value = value.trim();
        match query.get_mut(key) {
            Some(Value::Array(values)) => values.push(Value::String(value.to_string())),
            Some(existing) => {
                let first = existing.take();
                *existing = Value::Array(vec![first, Value::String(value.to_string())]);
            }
            None => {
                query.insert(key.to_string(), Value::String(value.to_string()));
            }
        }
    }
    Ok(query)
}

fn build_call_params(draft: &Draft, use_stored_credentials: bool) -> Result<Value, String> {
    let mut path_params = Map::new();
    for (name, value) in &draft.path_params {
        let value = value.trim();
        if value.is_empty() {
            return Err(trf("Fill the path parameter {name}.", &[("name", name)]));
        }
        path_params.insert(name.clone(), Value::String(value.to_string()));
    }
    let query = parse_query(&draft.query)?;
    let body = draft.body.trim();
    let body = if body.is_empty() {
        None
    } else {
        if let Err(error) = serde_json::from_str::<Value>(body) {
            return Err(trf("Body is not valid JSON: {error}", &[("error", &error.to_string())]));
        }
        Some(body.to_string())
    };
    let base_url = draft.base_url.trim();
    let mut params = Map::new();
    params.insert("output_directory".into(), json!(draft.output_directory));
    if !draft.host.trim().is_empty() {
        params.insert("host".into(), json!(draft.host));
    }
    params.insert("operation".into(), json!(draft.operation));
    params.insert("path_params".into(), Value::Object(path_params));
    params.insert("query".into(), Value::Object(query));
    if let Some(body) = body {
        params.insert("body".into(), json!(body));
    }
    if !base_url.is_empty() {
        params.insert("base_url".into(), json!(base_url));
    }
    if use_stored_credentials {
        params.insert("use_stored_credentials".into(), json!(true));
    }
    Ok(Value::Object(params))
}

impl Draft {
    fn open(export_id: &str, output_directory: &str, host: String, op: &Operation) -> Draft {
        Draft {
            export_id: export_id.to_string(),
            output_directory: output_directory.to_string(),
            host,
            operation: op.name.clone(),
            method: op.method.clone(),
            path: op.path.clone(),
            path_params: path_parameters(&op.path).into_iter().map(|name| (name, String::new())).collect(),
            query: String::new(),
            body: String::new(),
            base_url: String::new(),
            error: None,
        }
    }
}

fn form_field(ui: &mut Ui, t: &Tokens, label: &str, value: &mut String, hint: &str) {
    ui.label(RichText::new(label).color(t.text_faint).size(theme::CAPTION));
    let response = ui.add(widgets::field(ui, value, hint).desired_width(f32::INFINITY));
    widgets::named(response, label);
}

fn form_multiline(ui: &mut Ui, t: &Tokens, label: &str, value: &mut String, hint: &str, rows: usize) {
    ui.label(RichText::new(label).color(t.text_faint).size(theme::CAPTION));
    let response = ui.add(
        egui::TextEdit::multiline(value)
            .hint_text(RichText::new(tr(hint)).font(theme::mono(theme::CAPTION)))
            .desired_rows(rows)
            .desired_width(f32::INFINITY)
            .frame(widgets::text_field_frame(t)),
    );
    widgets::named(response, label);
}

fn credential_field(ui: &mut Ui, t: &Tokens, label: &str, value: &mut String, hint: &str) {
    ui.label(RichText::new(label).color(t.text_faint).size(theme::CAPTION));
    let response = ui.add(widgets::field(ui, value, hint).password(true).desired_width(f32::INFINITY));
    widgets::named(response, label);
}

fn draw_credentials(ui: &mut Ui, t: &Tokens, state: &mut State) -> CredentialUiAction {
    let mut action = CredentialUiAction::default();
    let can_edit = state.running.is_none() && state.credentials.job.is_none();
    let cred = &mut state.credentials;
    egui::Frame::new().fill(t.raised).stroke(egui::Stroke::new(1.0, t.card_border)).corner_radius(t.r_lg()).inner_margin(theme::pad::CARD).show(ui, |ui| {
        ui.set_width(ui.available_width());
        ui.horizontal_wrapped(|ui| {
            icons::show(ui, "shield", theme::icon::MD, t.accent);
            ui.label(RichText::new(tr("Stored credentials in your system keychain")).font(theme::semibold(theme::BODY)));
        });
        ui.add(
            egui::Label::new(
                RichText::new(tr(
                    "API_TOKEN and API_COOKIE are kept only in your system keychain: not in settings, project files or the journal. Each live call still asks before it sends them.",
                ))
                .color(t.text_dim)
                .size(theme::CAPTION),
            )
            .wrap(),
        );
        ui.add_space(theme::space::XS);
        ui.horizontal_wrapped(|ui| {
            let token = if cred.token_saved { tr("API_TOKEN: saved in your system keychain") } else { tr("API_TOKEN: not saved") };
            ui.label(RichText::new(token).color(if cred.token_saved { t.success } else { t.text_faint }).size(theme::CAPTION));
            let cookie = if cred.cookie_saved { tr("API_COOKIE: saved in your system keychain") } else { tr("API_COOKIE: not saved") };
            ui.label(RichText::new(cookie).color(if cred.cookie_saved { t.success } else { t.text_faint }).size(theme::CAPTION));
        });
        if let Some((failed_action, error)) = &cred.failure {
            let retry = match failed_action {
                CredentialAction::Check => CredentialRetry::Check,
                CredentialAction::Save => CredentialRetry::Save { token: cred.token_input.clone(), cookie: cred.cookie_input.clone() },
                CredentialAction::Forget => CredentialRetry::Forget,
            };
            ui.horizontal_wrapped(|ui| {
                ui.add(egui::Label::new(RichText::new(&error.message).color(t.danger).size(theme::CAPTION)).wrap());
                ui.add_enabled_ui(can_edit, |ui| {
                    if widgets::secondary(ui, None, &tr("Try again")).clicked() {
                        action.retry = Some(retry);
                    }
                });
            });
            if let Some(remediation) = &error.remediation {
                ui.add(egui::Label::new(RichText::new(remediation).color(t.text_faint).size(theme::CAPTION)).wrap());
            }
        }
        ui.add_space(theme::space::XS);
        ui.add_enabled_ui(can_edit, |ui| {
            let token_label = tr("API_TOKEN");
            credential_field(ui, t, &token_label, &mut cred.token_input, "Paste API_TOKEN");
            ui.add_space(theme::space::XS);
            let cookie_label = tr("API_COOKIE");
            credential_field(ui, t, &cookie_label, &mut cred.cookie_input, "Paste API_COOKIE");
            ui.add_space(theme::space::SM);
            let ready = !cred.token_input.trim().is_empty() || !cred.cookie_input.trim().is_empty();
            ui.horizontal_wrapped(|ui| {
                ui.add_enabled_ui(ready, |ui| {
                    if widgets::primary(ui, &tr("Save in keychain")).clicked() {
                        action.save = Some((cred.token_input.clone(), cred.cookie_input.clone()));
                    }
                });
                ui.add_enabled_ui(cred.token_saved || cred.cookie_saved, |ui| {
                    if widgets::secondary(ui, Some("trash-2"), &tr("Forget stored credentials")).clicked() {
                        action.forget = true;
                    }
                });
            });
        });
    });
    action
}

fn draw_form(ui: &mut Ui, t: &Tokens, draft: &mut Draft, use_stored_credentials: bool) -> Option<FormAction> {
    let mut submitted = false;
    let mut cancelled = false;
    egui::Frame::new().fill(t.raised).stroke(egui::Stroke::new(1.0, t.card_border)).corner_radius(t.r_lg()).inner_margin(theme::pad::CARD).show(ui, |ui| {
        ui.set_width(ui.available_width());
        ui.horizontal_wrapped(|ui| {
            ui.label(RichText::new(format!("{} {}", draft.method, draft.path)).font(theme::mono(theme::SMALL)).color(t.text));
            ui.label(RichText::new(&draft.operation).font(theme::mono(theme::CAPTION)).color(t.text_faint));
        });
        ui.add_space(theme::space::XS);
        for (name, value) in &mut draft.path_params {
            let label = trf("Path parameter {name}", &[("name", name)]);
            form_field(ui, t, &label, value, "value");
        }
        form_multiline(ui, t, &tr("Query (one key=value per line)"), &mut draft.query, "page=2", 2);
        form_multiline(ui, t, &tr("Body (JSON, optional)"), &mut draft.body, "{\"title\": \"x\"}", 3);
        form_field(ui, t, &tr("Base URL (optional)"), &mut draft.base_url, "https://api.example.com");
        if let Some(error) = &draft.error {
            ui.colored_label(t.danger, error);
        }
        ui.add_space(theme::space::SM);
        ui.horizontal(|ui| {
            let call = widgets::named(widgets::primary(ui, "Call"), &tr("Call this operation"));
            if call.clicked() {
                submitted = true;
            }
            if widgets::secondary(ui, None, "Cancel").clicked() {
                cancelled = true;
            }
        });
    });
    if submitted {
        draft.error = None;
        match build_call_params(draft, use_stored_credentials) {
            Ok(params) => {
                let target = params.get("base_url").and_then(Value::as_str).map(str::to_string).unwrap_or_else(|| draft.host.clone());
                Some(FormAction::Submit(PendingCall {
                    export_id: draft.export_id.clone(),
                    host: draft.host.clone(),
                    operation: draft.operation.clone(),
                    method: draft.method.clone(),
                    path: draft.path.clone(),
                    target,
                    params,
                }))
            }
            Err(error) => {
                draft.error = Some(error);
                None
            }
        }
    } else if cancelled {
        Some(FormAction::Cancel)
    } else {
        None
    }
}

fn draw_consent(ui: &mut Ui, t: &Tokens, pending: &PendingCall) -> ConsentAction {
    let mut action = ConsentAction::None;
    egui::Frame::new().fill(t.card).stroke(egui::Stroke::new(1.5, t.warning)).corner_radius(t.r_lg()).inner_margin(theme::pad::CARD).show(ui, |ui| {
        ui.set_width(ui.available_width());
        ui.horizontal(|ui| {
            icons::show(ui, "shield", theme::icon::LG, t.warning);
            ui.add(
                egui::Label::new(
                    RichText::new(trf("Allow one live request to {target}?", &[("target", &pending.target)]))
                        .font(theme::semibold(theme::BODY)),
                )
                .wrap(),
            );
        });
        ui.label(
            RichText::new(format!("{} {} · {}", pending.method, pending.path, pending.operation))
                .font(theme::mono(theme::CAPTION))
                .color(t.text_dim),
        );
        ui.add(
            egui::Label::new(
                RichText::new(tr(
                    "This contacts the real service, not the local stand-in. API_TOKEN and API_COOKIE from the system keychain or the app's environment are sent if set. Nothing is sent until you allow it.",
                ))
                .color(t.text_dim),
            )
            .wrap(),
        );
        ui.add_space(theme::space::SM);
        ui.horizontal(|ui| {
            if widgets::primary(ui, "Allow once").clicked() {
                action = ConsentAction::Allow;
            }
            if widgets::secondary(ui, None, "Cancel").clicked() {
                action = ConsentAction::Cancel;
            }
        });
    });
    action
}

fn body_text(result: &Value) -> String {
    if let Some(text) = result.get("body_text").and_then(Value::as_str) {
        return text.to_string();
    }
    match result.get("body") {
        Some(value) if !value.is_null() => serde_json::to_string_pretty(value).unwrap_or_else(|_| value.to_string()),
        _ => String::new(),
    }
}

fn draw_call_card(ui: &mut Ui, t: &Tokens, result: &Value) {
    let method = result.get("method").and_then(Value::as_str).unwrap_or("");
    let path = result.get("path").and_then(Value::as_str).unwrap_or("");
    let host = result.get("host").and_then(Value::as_str).unwrap_or("");
    let operation = result.get("operation").and_then(Value::as_str).unwrap_or("");
    let ok = result.get("ok").and_then(Value::as_bool).unwrap_or(false);
    let status = result.get("status").and_then(Value::as_str).unwrap_or("unknown");
    let body = body_text(result);
    egui::Frame::new().fill(t.card).stroke(egui::Stroke::new(1.0, t.card_border)).corner_radius(t.r_lg()).inner_margin(theme::pad::CARD).show(ui, |ui| {
        ui.set_width(ui.available_width());
        ui.horizontal_wrapped(|ui| {
            icons::show(ui, if ok { "check" } else { "triangle-alert" }, theme::icon::MD, if ok { t.success } else { t.warning });
            ui.label(
                RichText::new(trf("{method} {path} on {host}", &[("method", method), ("path", path), ("host", host)]))
                    .font(theme::mono(theme::SMALL))
                    .color(t.text),
            );
            if !operation.is_empty() {
                ui.label(RichText::new(operation).font(theme::mono(theme::CAPTION)).color(t.text_faint));
            }
        });
        ui.add_space(theme::space::XS);
        let status_text = if ok { trf("Success: HTTP {status}", &[("status", status)]) } else { trf("HTTP {status}", &[("status", status)]) };
        ui.horizontal_wrapped(|ui| {
            ui.label(RichText::new(status_text).font(theme::medium(theme::SMALL)).color(if ok { t.success } else { t.warning }));
            if let Some(ms) = result.get("duration_ms").and_then(Value::as_u64) {
                let ms = ms.to_string();
                ui.label(RichText::new(trf("{ms} ms", &[("ms", &ms)])).color(t.text_faint));
            }
            if let Some(bytes) = result.get("body_bytes").and_then(Value::as_u64) {
                let bytes = bytes.to_string();
                ui.label(RichText::new(trf("{bytes} byte(s)", &[("bytes", &bytes)])).color(t.text_faint));
            }
        });
        let flag = |name: &str| result.get(name).and_then(Value::as_bool).unwrap_or(false);
        let token = flag("token_from_env") || flag("token_from_store");
        let cookie = flag("cookie_from_env") || flag("cookie_from_store");
        if !token || !cookie {
            let notice = match (token, cookie) {
                (false, false) => tr("No credentials were sent: API_TOKEN and API_COOKIE were not set in the system keychain or the app's environment."),
                (true, false) => tr("API_COOKIE was not set in the system keychain or the app's environment: no cookie was sent."),
                _ => tr("API_TOKEN was not set in the system keychain or the app's environment: no bearer token was sent."),
            };
            ui.add(egui::Label::new(RichText::new(notice).color(t.warning).size(theme::CAPTION)).wrap());
        }
        if result.get("body_truncated").and_then(Value::as_bool) == Some(true) {
            ui.horizontal(|ui| {
                icons::show(ui, "triangle-alert", theme::icon::SM, t.warning);
                ui.add(
                    egui::Label::new(RichText::new(tr("The response body is truncated; only the first part is shown.")).color(t.warning).size(theme::CAPTION))
                        .wrap(),
                );
            });
        }
        ui.add_space(theme::space::SM);
        widgets::caption(ui, &tr("Response body"));
        if body.is_empty() {
            ui.label(RichText::new(tr("The response body is empty.")).color(t.text_dim));
        } else {
            egui::Frame::new().fill(t.code_bg).corner_radius(t.r()).inner_margin(theme::pad::TIGHT).show(ui, |ui| {
                ui.set_width(ui.available_width());
                egui::ScrollArea::both().max_height(260.0).auto_shrink([false, true]).show(ui, |ui| {
                    ui.add(egui::Label::new(RichText::new(&body).font(theme::mono(theme::CAPTION)).color(t.text)).wrap());
                });
            });
            ui.horizontal(|ui| {
                if widgets::secondary(ui, Some("copy"), &tr("Copy body")).clicked() {
                    ui.ctx().copy_text(body.clone());
                }
            });
        }
    });
}

fn draw_outcome(ui: &mut Ui, t: &Tokens, outcome: &Outcome) {
    match &outcome.result {
        Ok(result) => draw_call_card(ui, t, result),
        Err(error) => {
            egui::Frame::new().fill(t.card).stroke(egui::Stroke::new(1.0, t.card_border)).corner_radius(t.r_lg()).inner_margin(theme::pad::CARD).show(
                ui,
                |ui| {
                    ui.set_width(ui.available_width());
                    ui.horizontal(|ui| {
                        icons::show(ui, "triangle-alert", theme::icon::MD, t.danger);
                        ui.label(RichText::new(tr("The call failed")).font(theme::semibold(theme::BODY)));
                    });
                    if !outcome.method.is_empty() || !outcome.path.is_empty() {
                        ui.label(
                            RichText::new(trf("{method} {path} on {host}", &[("method", &outcome.method), ("path", &outcome.path), ("host", &outcome.host)]))
                                .font(theme::mono(theme::CAPTION))
                                .color(t.text_dim),
                        );
                    } else if !outcome.operation.is_empty() {
                        ui.label(RichText::new(trf("{operation} on {host}", &[("operation", &outcome.operation), ("host", &outcome.host)])).color(t.text_dim));
                    }
                    ui.add(egui::Label::new(RichText::new(&error.message).color(t.text_dim)).wrap());
                    if let Some(remediation) = &error.remediation {
                        ui.add(egui::Label::new(RichText::new(remediation).color(t.text_faint).size(theme::CAPTION)).wrap());
                    }
                },
            );
        }
    }
}

fn call_section(
    ui: &mut Ui,
    t: &Tokens,
    state: &mut State,
    export_id: &str,
    output_directory: &str,
    clients: &[ClientOps],
    cache_error: Option<&str>,
) -> SectionAction {
    widgets::caption(ui, &tr("Call an operation"));
    ui.add(
        egui::Label::new(
            RichText::new(tr("Live calls read API_TOKEN and API_COOKIE from the system keychain or the app's environment, if set."))
                .color(t.text_dim)
                .size(theme::CAPTION),
        )
        .wrap(),
    );
    let cred_action = draw_credentials(ui, t, state);
    ui.add_space(theme::space::SM);
    // A keychain read/save/forget can change which credentials a call uses; keep the call controls
    // still while one runs so a call cannot start with stale stored-credential status.
    let busy = state.running.is_some() || state.credentials.job.is_some();
    let running_here = state.running.as_ref().is_some_and(|running| running.export_id == export_id);
    if running_here {
        ui.horizontal(|ui| {
            ui.add(widgets::Spinner::new().color(t.accent));
            ui.label(RichText::new(tr("Calling…")).color(t.text_dim));
        });
    } else if let Some(running) = state.running.as_ref() {
        ui.add(
            egui::Label::new(RichText::new(trf("A live call to {host} is still running.", &[("host", &running.host)])).color(t.text_dim).size(theme::CAPTION))
                .wrap(),
        );
    }
    if !busy {
        if let Some(error) = cache_error {
            ui.add(egui::Label::new(RichText::new(error).color(t.danger)).wrap());
        } else {
            let mut opened: Option<(String, Operation)> = None;
            for client in clients {
                widgets::caption(ui, &client.host);
                for op in &client.operations {
                    ui.horizontal(|ui| {
                        ui.label(RichText::new(&op.method).font(theme::mono(theme::CAPTION)).color(t.accent_ink));
                        ui.add(egui::Label::new(RichText::new(&op.path).font(theme::mono(theme::SMALL)).color(t.text)).truncate());
                        ui.add(egui::Label::new(RichText::new(&op.name).font(theme::mono(theme::CAPTION)).color(t.text_faint)).truncate());
                        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                            let label = trf("Call {name}", &[("name", &op.name)]);
                            let call = widgets::named(widgets::secondary(ui, Some("play"), &tr("Call")), &label);
                            if call.clicked() {
                                opened = Some((client.host.clone(), op.clone()));
                            }
                        });
                    });
                }
            }
            if let Some((host, op)) = opened {
                state.draft = Some(Draft::open(export_id, output_directory, host, &op));
                state.consent = None;
            }
        }
    }
    let mut allow = None;
    if !busy && state.consent.as_ref().is_some_and(|pending| pending.export_id == export_id) {
        if let Some(pending) = state.consent.take() {
            match draw_consent(ui, t, &pending) {
                ConsentAction::Allow => allow = Some(pending),
                ConsentAction::Cancel => state.consent = None,
                ConsentAction::None => state.consent = Some(pending),
            }
        }
    } else if !busy && state.consent.is_none() && state.draft.as_ref().is_some_and(|draft| draft.export_id == export_id) {
        let use_stored = state.credentials.token_saved || state.credentials.cookie_saved;
        let action = state.draft.as_mut().and_then(|draft| draw_form(ui, t, draft, use_stored));
        match action {
            Some(FormAction::Submit(pending)) => state.consent = Some(pending),
            Some(FormAction::Cancel) => state.draft = None,
            None => {}
        }
    }
    if let Some(outcome) = state.last.as_ref().filter(|outcome| outcome.output_directory == output_directory) {
        ui.add_space(theme::space::SM);
        draw_outcome(ui, t, outcome);
    }
    ui.add_space(theme::space::SM);
    SectionAction { allow, save_credentials: cred_action.save, forget_credentials: cred_action.forget, retry_credentials: cred_action.retry }
}

/// Draw the live-call controls for one export result and run the action the person clicked.
pub(crate) fn section(app: &mut CraftApp, ui: &mut Ui, e: &Evidence) {
    if !app.api_client.credentials.loaded && app.api_client.credentials.job.is_none() {
        credentials_check(app);
    }
    app.api_client.ensure_cache(e);
    let t = Tokens::get(ui.ctx());
    let folder = e.result.get("output_directory").and_then(Value::as_str).unwrap_or("").to_string();
    let action = {
        let state = &mut app.api_client;
        let clients = state.cache.as_ref().map(|cache| cache.clients.clone()).unwrap_or_default();
        let cache_error = state.cache.as_ref().and_then(|cache| cache.error.clone());
        call_section(ui, &t, state, &e.id, &folder, &clients, cache_error.as_deref())
    };
    if let Some(retry) = action.retry_credentials {
        match retry {
            CredentialRetry::Check => credentials_check(app),
            CredentialRetry::Save { token, cookie } => credentials_save(app, token, cookie),
            CredentialRetry::Forget => credentials_forget(app),
        }
    }
    if let Some((token, cookie)) = action.save_credentials {
        credentials_save(app, token, cookie);
    }
    if action.forget_credentials {
        credentials_forget(app);
    }
    if let Some(pending) = action.allow {
        let job = app.act(CALL_TOOL, pending.params.clone(), tr("Call an API operation"));
        app.api_client.running =
            Some(Running { job, export_id: pending.export_id, host: pending.host, operation: pending.operation, method: pending.method, path: pending.path });
        app.api_client.consent = None;
        app.api_client.draft = None;
    }
}

fn stored_flags(store: &ApiCredentialStore) -> Result<[bool; 2], ToolError> {
    read_credentials(store).map(|creds| [creds.token.is_some(), creds.cookie.is_some()])
}

/// Read the stored credential status off the UI thread (the keychain can be slow).
pub(crate) fn credentials_check(app: &mut CraftApp) {
    if app.api_client.credentials.job.is_some() {
        return;
    }
    app.api_client.credentials.loaded = true;
    app.api_client.cred_request = app.api_client.cred_request.wrapping_add(1);
    let request = app.api_client.cred_request;
    let store = app.api_client.store.clone();
    let job = app.jobs.spawn(tr("Read the stored API credentials"), false, move |_| {
        let stored = stored_flags(&store);
        Ok(Done::ApiCredentials { request, done: CredentialDone { action: CredentialAction::Check, stored, error: None, saved: [false, false] } })
    });
    app.api_client.credentials.job = Some(job);
    app.api_client.credentials.job_action = CredentialAction::Check;
}

/// Save the non-empty typed credentials in the system keychain through the same validation,
/// save order and error messages as the credentials tool, off the UI thread.
pub(crate) fn credentials_save(app: &mut CraftApp, token: String, cookie: String) {
    if app.api_client.credentials.job.is_some() {
        return;
    }
    let token = token.trim().to_string();
    let cookie = cookie.trim().to_string();
    if token.is_empty() && cookie.is_empty() {
        return;
    }
    app.api_client.cred_request = app.api_client.cred_request.wrapping_add(1);
    let request = app.api_client.cred_request;
    let store = app.api_client.store.clone();
    let job = app.jobs.spawn(tr("Save the API credentials"), true, move |_| {
        let (stored, error, saved) = match save_credentials(&store, Some(&token), Some(&cookie)) {
            Ok(creds) => (Ok([creds.token.is_some(), creds.cookie.is_some()]), None, [!token.is_empty(), !cookie.is_empty()]),
            Err(error) => (stored_flags(&store), Some(error), [false, false]),
        };
        Ok(Done::ApiCredentials { request, done: CredentialDone { action: CredentialAction::Save, stored, error, saved } })
    });
    app.api_client.credentials.job = Some(job);
    app.api_client.credentials.job_action = CredentialAction::Save;
}

/// Forget both stored credentials with the same store calls, read-back check and error messages
/// as the credentials tool, off the UI thread.
pub(crate) fn credentials_forget(app: &mut CraftApp) {
    if app.api_client.credentials.job.is_some() {
        return;
    }
    app.api_client.cred_request = app.api_client.cred_request.wrapping_add(1);
    let request = app.api_client.cred_request;
    let store = app.api_client.store.clone();
    let job = app.jobs.spawn(tr("Forget the stored API credentials"), true, move |_| {
        let (stored, error) = match forget_credentials(&store) {
            Ok(()) => (Ok([false, false]), None),
            Err(error) => (stored_flags(&store), Some(error)),
        };
        Ok(Done::ApiCredentials { request, done: CredentialDone { action: CredentialAction::Forget, stored, error, saved: [false, false] } })
    });
    app.api_client.credentials.job = Some(job);
    app.api_client.credentials.job_action = CredentialAction::Forget;
}

/// Show a credential failure on the card and as the error toast, replacing the previous error
/// toast. The error carries the tool contract's message and remediation.
fn report_credentials_failure(app: &mut CraftApp, previous_error: Option<String>, failure: (CredentialAction, ToolError)) {
    let message = failure.1.for_people();
    app.api_client.credentials.failure = Some(failure);
    if let Some(previous) = previous_error {
        app.remove_toast(&previous, true);
    }
    app.log(true, message.clone());
    app.toast(message, true);
    app.mark_dirty();
}

/// Apply a finished keychain job: update the status, clear saved drafts, and report errors without
/// ever showing a credential value.
pub(crate) fn credentials_done(app: &mut CraftApp, request: u64, done: CredentialDone) {
    if request != app.api_client.cred_request {
        return;
    }
    let previous_error = app.api_client.credentials.failure.as_ref().map(|(_, error)| error.for_people());
    let mut failure = done.error.map(|error| (done.action, error));
    let toast = {
        let cred = &mut app.api_client.credentials;
        cred.job = None;
        match done.stored {
            Ok(flags) => {
                cred.token_saved = flags[0];
                cred.cookie_saved = flags[1];
            }
            Err(why) => {
                if failure.is_none() {
                    failure = Some((done.action, why));
                }
            }
        }
        if failure.is_some() {
            None
        } else if done.action == CredentialAction::Save {
            if done.saved[0] {
                cred.token_input.clear();
            }
            if done.saved[1] {
                cred.cookie_input.clear();
            }
            Some(tr("Saved the API credentials in your system keychain."))
        } else if done.action == CredentialAction::Forget {
            Some(tr("Forgot the stored API credentials."))
        } else {
            None
        }
    };
    if let Some(failure) = failure {
        report_credentials_failure(app, previous_error, failure);
    } else {
        app.api_client.credentials.failure = None;
        if let Some(previous) = previous_error {
            app.remove_toast(&previous, true);
        }
        if let Some(message) = toast {
            app.toast(message, false);
        }
        app.mark_dirty();
    }
}

/// Report a keychain job whose worker failed before returning a result with the same message and
/// remediation contract as the credentials tools, replacing the previous error and its toast.
/// Returns true when the failed job belonged to the credentials panel.
pub(crate) fn credentials_failed(app: &mut CraftApp, job: u64, error: &str) -> bool {
    if app.api_client.credentials.job != Some(job) {
        return false;
    }
    let previous_error = app.api_client.credentials.failure.as_ref().map(|(_, error)| error.for_people());
    let action = app.api_client.credentials.job_action;
    app.api_client.credentials.job = None;
    report_credentials_failure(app, previous_error, (action, credential_worker_failure(error)));
    true
}

/// Forget a call job that ended without a result (a Clean room refusal opens the Deep mode modal).
pub(crate) fn call_clear(app: &mut CraftApp, job: u64) {
    if app.api_client.running.as_ref().is_some_and(|running| running.job == job) {
        app.api_client.running = None;
    }
}

/// Keep one live-call result for the panel and its toast on failure.
pub(crate) fn call_done(app: &mut CraftApp, job: u64, params: &Value, result: Result<Value, ToolError>) {
    let running = if app.api_client.running.as_ref().is_some_and(|running| running.job == job) { app.api_client.running.take() } else { None };
    let output_directory = params.get("output_directory").and_then(Value::as_str).unwrap_or_default().to_string();
    let field = |result: &Result<Value, ToolError>, name: &str| -> String {
        result.as_ref().ok().and_then(|value| value.get(name)).and_then(Value::as_str).map(str::to_string).unwrap_or_default()
    };
    let host = Some(field(&result, "host"))
        .filter(|value| !value.is_empty())
        .or_else(|| running.as_ref().map(|running| running.host.clone()))
        .or_else(|| params.get("host").and_then(Value::as_str).map(str::to_string))
        .unwrap_or_default();
    let operation = Some(field(&result, "operation"))
        .filter(|value| !value.is_empty())
        .or_else(|| running.as_ref().map(|running| running.operation.clone()))
        .or_else(|| params.get("operation").and_then(Value::as_str).map(str::to_string))
        .unwrap_or_default();
    let method =
        Some(field(&result, "method")).filter(|value| !value.is_empty()).or_else(|| running.as_ref().map(|running| running.method.clone())).unwrap_or_default();
    let path =
        Some(field(&result, "path")).filter(|value| !value.is_empty()).or_else(|| running.as_ref().map(|running| running.path.clone())).unwrap_or_default();
    if let Err(error) = &result {
        app.log(true, format!("{CALL_TOOL} failed: {}", error.message));
        app.toast(error.for_people(), true);
    }
    app.api_client.last = Some(Outcome { output_directory, host, operation, method, path, result });
    app.mark_dirty();
}

/// Draw the dedicated result card for one live call evidence record.
pub(crate) fn call_evidence(ui: &mut Ui, e: &Evidence) {
    let t = Tokens::get(ui.ctx());
    draw_call_card(ui, &t, &e.result);
}

#[cfg(test)]
mod tests {
    use super::*;

    fn manifest() -> Value {
        json!({
            "clients": [{
                "host": "api.example.test",
                "operations_list": [
                    {"method": "GET", "path": "/notes/{n}", "name": "get_notes"},
                    {"method": "POST", "path": "/notes", "name": "post_notes"}
                ]
            }]
        })
    }

    #[test]
    fn manifest_operations_are_listed_with_method_path_and_name() {
        let clients = parse_manifest_operations(&manifest()).unwrap();
        assert_eq!(clients.len(), 1);
        assert_eq!(clients[0].host, "api.example.test");
        assert_eq!(clients[0].operations.len(), 2);
        assert_eq!(clients[0].operations[0].method, "GET");
        assert_eq!(clients[0].operations[0].path, "/notes/{n}");
        assert_eq!(clients[0].operations[0].name, "get_notes");
        assert_eq!(clients[0].operations[1].name, "post_notes");
    }

    #[test]
    fn a_manifest_without_operations_is_reported() {
        assert!(parse_manifest_operations(&json!({"clients": [{"host": "a.test", "operations_list": []}]})).is_err());
        assert!(parse_manifest_operations(&json!({})).is_err());
    }

    #[test]
    fn path_parameters_keep_their_order_without_duplicates() {
        assert_eq!(path_parameters("/api/{id}/notes/{n}/rev/{id}"), vec!["id".to_string(), "n".to_string()]);
        assert!(path_parameters("/api/notes").is_empty());
    }

    #[test]
    fn call_params_collect_path_query_body_and_base_url() {
        let draft = Draft {
            export_id: "ev".into(),
            output_directory: "/tmp/export".into(),
            host: "api.example.test".into(),
            operation: "get_notes".into(),
            method: "GET".into(),
            path: "/notes/{n}".into(),
            path_params: vec![("n".into(), "7".into())],
            query: "page=2\ntag=a\ntag=b\n".into(),
            body: "{\"title\":\"x\"}".into(),
            base_url: "http://127.0.0.1:8080".into(),
            error: None,
        };
        let params = build_call_params(&draft, false).unwrap();
        assert_eq!(params["output_directory"], "/tmp/export");
        assert_eq!(params["host"], "api.example.test");
        assert_eq!(params["operation"], "get_notes");
        assert_eq!(params["path_params"], json!({"n": "7"}));
        assert_eq!(params["query"], json!({"page": "2", "tag": ["a", "b"]}));
        assert_eq!(params["body"], "{\"title\":\"x\"}");
        assert_eq!(params["base_url"], "http://127.0.0.1:8080");
        assert!(params.get("use_stored_credentials").is_none());
        let stored = build_call_params(&draft, true).unwrap();
        assert_eq!(stored["use_stored_credentials"], true);
    }

    #[test]
    fn call_params_leave_out_empty_optional_fields() {
        let draft = Draft {
            export_id: "ev".into(),
            output_directory: "/tmp/export".into(),
            host: "api.example.test".into(),
            operation: "post_notes".into(),
            method: "POST".into(),
            path: "/notes".into(),
            path_params: Vec::new(),
            query: String::new(),
            body: "  ".into(),
            base_url: "   ".into(),
            error: None,
        };
        let params = build_call_params(&draft, false).unwrap();
        assert_eq!(params["path_params"], json!({}));
        assert_eq!(params["query"], json!({}));
        assert!(params.get("body").is_none());
        assert!(params.get("base_url").is_none());
    }

    #[test]
    fn call_params_refuse_bad_fields_before_a_call() {
        let base = Draft {
            export_id: "ev".into(),
            output_directory: "/tmp/export".into(),
            host: "api.example.test".into(),
            operation: "get_notes".into(),
            method: "GET".into(),
            path: "/notes/{n}".into(),
            path_params: vec![("n".into(), " ".into())],
            query: String::new(),
            body: String::new(),
            base_url: String::new(),
            error: None,
        };
        assert!(build_call_params(&base, false).err().is_some_and(|e| e.contains("n")));
        let mut query = Draft { path_params: vec![("n".into(), "7".into())], query: "page".into(), ..base };
        assert!(build_call_params(&query, false).err().is_some_and(|e| e.contains("key=value")));
        query.query = "=2".into();
        assert!(build_call_params(&query, false).err().is_some_and(|e| e.contains("key")));
        let body = Draft { path_params: vec![("n".into(), "7".into())], query: String::new(), body: "{bad".into(), ..query };
        assert!(build_call_params(&body, false).err().is_some_and(|e| e.contains("JSON")));
    }

    #[test]
    fn call_done_keeps_the_result_and_reports_an_error() {
        let mut app = crate::demo::app(crate::demo::engine(craft_anything_engine::Mode::Beginner, true));
        let params = json!({"output_directory": "/tmp/export", "host": "api.example.test", "operation": "get_notes"});
        let value = json!({
            "output_directory": "/tmp/export",
            "host": "api.example.test",
            "operation": "get_notes",
            "method": "GET",
            "path": "/notes/{n}",
            "status": "2xx",
            "ok": true,
            "body_text": "{\"ok\":true}",
            "body_truncated": true,
            "body_bytes": 70000,
            "duration_ms": 12,
            "token_from_env": false,
            "cookie_from_env": true
        });
        app.api_client.running = Some(Running {
            job: 7,
            export_id: "ev".into(),
            host: "api.example.test".into(),
            operation: "get_notes".into(),
            method: "GET".into(),
            path: "/notes/{n}".into(),
        });
        call_done(&mut app, 7, &params, Ok(value.clone()));
        let outcome = app.api_client.last.as_ref().expect("an outcome");
        assert_eq!(outcome.output_directory, "/tmp/export");
        assert_eq!(outcome.method, "GET");
        assert_eq!(outcome.result.as_ref().expect("ok")["status"], "2xx");
        assert!(app.api_client.running.is_none());

        call_done(&mut app, 8, &params, Err(ToolError::invalid("body is not valid JSON")));
        assert!(app.api_client.last.as_ref().is_some_and(|outcome| outcome.result.is_err()));
        assert!(app.state.toasts.iter().any(|(text, error)| *error && text.contains("body is not valid JSON")), "{:?}", app.state.toasts);
    }
}
