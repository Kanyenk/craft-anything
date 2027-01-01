//! The panel shown for an API client export result: returned files, README, client code with
//! colouring, a copy button and a link to the folder. The live-call flow lives in
//! `api_client_call`.

use crate::CraftApp;
use crate::i18n::{tr, trf};
use crate::theme::{self, Tokens};
use crate::widgets;
use craft_anything_engine::evidence::Evidence;
use egui::{RichText, Ui};
use serde_json::Value;
use std::path::Path;

const MAX_FILE_BYTES: usize = 512 * 1024;

enum Kind {
    Code,
    Readme,
    Manifest,
}

struct Entry {
    key: String,
    label: String,
    path: String,
    kind: Kind,
}

/// True when the evidence is an API client export with files to show.
pub(crate) fn is_export(e: &Evidence) -> bool {
    e.operation == "web_api_client_export" && e.result.get("clients").and_then(Value::as_array).is_some()
}

fn read_text(path: &str) -> String {
    match std::fs::read(path) {
        Ok(bytes) => {
            let cut = bytes.len() > MAX_FILE_BYTES;
            let mut text = String::from_utf8_lossy(&bytes[..bytes.len().min(MAX_FILE_BYTES)]).into_owned();
            if cut {
                text.push_str("\n…");
            }
            text
        }
        Err(error) => trf("Could not read the file: {error}", &[("error", &error.to_string())]),
    }
}

fn entries(result: &Value) -> Vec<Entry> {
    let mut entries = Vec::new();
    if let Some(readme) = result.get("readme").and_then(Value::as_str) {
        entries.push(Entry { key: "root-readme".into(), label: "README.md".into(), path: readme.to_string(), kind: Kind::Readme });
    }
    if let Some(manifest) = result.get("manifest").and_then(Value::as_str) {
        entries.push(Entry { key: "manifest".into(), label: "manifest.json".into(), path: manifest.to_string(), kind: Kind::Manifest });
    }
    if let Some(clients) = result.get("clients").and_then(Value::as_array) {
        for client in clients {
            let host = client.get("host").and_then(Value::as_str).unwrap_or("").to_string();
            if let Some(code) = client.get("client").and_then(Value::as_str) {
                let name = Path::new(code).file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
                entries.push(Entry { key: format!("{host}:code"), label: format!("{host}/{name}"), path: code.to_string(), kind: Kind::Code });
            }
            if let Some(readme) = client.get("readme").and_then(Value::as_str) {
                entries.push(Entry { key: format!("{host}:readme"), label: format!("{host}/README.md"), path: readme.to_string(), kind: Kind::Readme });
            }
        }
    }
    entries
}

/// The detail of the check that did not pass: a syntax failure first, then the smoke detail.
fn check_detail(verification: &Value) -> &str {
    let syntax = verification["syntax"].as_str().unwrap_or("unknown");
    if syntax == "failed" {
        verification["syntax_detail"].as_str().or(verification["smoke_detail"].as_str()).unwrap_or("")
    } else {
        verification["smoke_detail"].as_str().or(verification["syntax_detail"].as_str()).unwrap_or("")
    }
}

fn verification_line(verification: &Value) -> (String, &'static str) {
    let syntax = verification["syntax"].as_str().unwrap_or("unknown");
    let smoke = verification["smoke"].as_str().unwrap_or("unknown");
    let passed = verification["smoke_passed"].as_u64().unwrap_or(0).to_string();
    let calls = verification["smoke_calls"].as_u64().unwrap_or(0).to_string();
    let runtime = verification["runtime"].as_str().unwrap_or("");
    let detail = check_detail(verification);
    if syntax == "failed" || smoke == "failed" {
        (trf("Offline check failed: {detail}", &[("detail", detail)]), "failed")
    } else if smoke == "ok" {
        (trf("Offline check: {passed}/{calls} stand-in call(s) passed with {runtime}.", &[("passed", &passed), ("calls", &calls), ("runtime", runtime)]), "ok")
    } else {
        (trf("Offline check skipped: {detail}", &[("detail", detail)]), "skipped")
    }
}

/// Draw the export panel: verification line, live-call controls, file tabs, copy and open-folder
/// buttons, and the selected file (code with colouring, README and manifest as monospace text).
pub(crate) fn panel(app: &mut CraftApp, ui: &mut Ui, e: &Evidence) {
    let t = Tokens::get(ui.ctx());
    let result = &e.result;
    let folder = result.get("output_directory").and_then(Value::as_str).unwrap_or("").to_string();
    let entries = entries(result);
    if entries.is_empty() {
        return;
    }
    if let Some(verification) = result.get("verification") {
        let (line, state) = verification_line(verification);
        let color = match state {
            "ok" => t.success,
            "failed" => t.danger,
            _ => t.text_dim,
        };
        ui.add(egui::Label::new(RichText::new(line).color(color)).wrap());
        ui.add_space(theme::space::SM);
    }
    crate::api_client_call::section(app, ui, e);
    ui.add_space(theme::space::MD);
    let sel_id = ui.scope_id().with(("api-client-sel", &e.id));
    let mut selected: String = ui.data_mut(|d| d.get_temp(sel_id).unwrap_or_default());
    if !entries.iter().any(|entry| entry.key == selected) {
        selected = entries[0].key.clone();
    }
    widgets::caption(ui, &tr("Files"));
    ui.horizontal_wrapped(|ui| {
        for entry in &entries {
            let active = entry.key == selected;
            if ui.selectable_label(active, RichText::new(&entry.label).font(theme::mono(theme::CAPTION))).clicked() {
                selected = entry.key.clone();
            }
        }
    });
    ui.data_mut(|d| d.insert_temp(sel_id, selected.clone()));
    let Some(entry) = entries.iter().find(|entry| entry.key == selected) else { return };
    ui.add_space(theme::space::XS);
    let content_id = ui.scope_id().with(("api-client-content", &e.id, &entry.key));
    let cached: Option<String> = ui.data_mut(|d| d.get_temp(content_id));
    let content = match cached {
        Some(text) => text,
        None => {
            let text = read_text(&entry.path);
            ui.data_mut(|d| d.insert_temp(content_id, text.clone()));
            text
        }
    };
    let error_id = ui.scope_id().with(("api-client-open-error", &e.id));
    ui.horizontal(|ui| {
        if widgets::secondary(ui, None, &tr("Copy")).clicked() {
            ui.ctx().copy_text(content.clone());
        }
        if widgets::secondary(ui, Some("folder"), &tr("Open the folder")).clicked()
            && !folder.is_empty()
            && let Err(error) = craft_anything_platform::process::open_path(&folder)
        {
            ui.data_mut(|d| d.insert_temp(error_id, error.message));
        }
        ui.add(egui::Label::new(RichText::new(&entry.path).font(theme::mono(theme::CAPTION)).color(t.text_faint)).truncate());
    });
    if let Some(error) = ui.data_mut(|d| d.get_temp::<String>(error_id)) {
        ui.colored_label(t.danger, error);
    }
    ui.add_space(theme::space::XS);
    match entry.kind {
        Kind::Code => crate::workbench::code_view(ui, &content, &t),
        Kind::Readme | Kind::Manifest => {
            egui::Frame::new().fill(t.code_bg).corner_radius(t.r()).inner_margin(theme::pad::TIGHT).show(ui, |ui| {
                ui.set_width(ui.available_width());
                egui::ScrollArea::both().auto_shrink([false, false]).show(ui, |ui| {
                    ui.add(egui::Label::new(RichText::new(&content).font(theme::mono(theme::CAPTION)).color(t.text)).wrap());
                });
            });
        }
    }
}
