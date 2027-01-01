//! Buttons and the folder picker for writing pseudo-C results to files.
//!
//! The files themselves are written by the engine tool `native_pseudocode_export`, so the CLI
//! and MCP callers do the same; this module only asks for the folder and shows where the files
//! went.

use crate::CraftApp;
use crate::i18n::{tr, trf};
use crate::widgets;
use craft_anything_engine::evidence::{Evidence, ToolError};
use craft_anything_engine::tools::pseudo_c_export::{PSEUDOCODE_EXPORT_TOOL, has_pseudocode};
use egui::Ui;
use serde_json::{Value, json};
use std::path::{Path, PathBuf};

/// What a pending export writes: one evidence result, or every pseudo-C result of the ledger.
pub(crate) enum Pending {
    One(String),
    All,
}

/// The button shown beside a pseudo-C result; true when clicked.
pub fn button(ui: &mut Ui, e: &Evidence) -> bool {
    has_pseudocode(e) && widgets::secondary(ui, Some("folder"), "Write the pseudo-C to a folder…").clicked()
}

/// The button that writes every pseudo-C result of the ledger to one folder; true when clicked.
pub fn all_button(ui: &mut Ui, evidences: &[Evidence]) -> bool {
    evidences.iter().any(has_pseudocode) && widgets::secondary(ui, Some("folder"), "Write all the pseudo-C to a folder…").clicked()
}

/// Ask for a folder, then write this pseudo-C result there.
pub fn start(app: &mut CraftApp, e: &Evidence) {
    if has_pseudocode(e) {
        app.pending_pseudo_c_export = Some(Pending::One(e.id.clone()));
        app.pick(crate::Pick::ExportPseudoC);
    }
}

/// Ask for one folder, then write every pseudo-C result of `evidences` there.
pub fn start_all(app: &mut CraftApp, evidences: &[Evidence]) {
    if evidences.iter().any(has_pseudocode) {
        app.pending_pseudo_c_export = Some(Pending::All);
        app.pick(crate::Pick::ExportPseudoC);
    }
}

/// Keep this folder for the next export so its dialog opens there.
fn remember(app: &mut CraftApp, folder: &Path) {
    if app.settings.pseudo_c_dir.as_deref() != Some(folder) {
        app.settings.pseudo_c_dir = Some(folder.to_path_buf());
        app.settings_changed();
    }
}

/// The folder was picked: run the engine tool to write the pending result(s) and show where they went.
pub fn finish(app: &mut CraftApp, folder: &Path) {
    let Some(pending) = app.pending_pseudo_c_export.take() else { return };
    let dir = folder.display().to_string();
    let params = match pending {
        Pending::One(id) => json!({"folder": dir, "evidence_id": id}),
        Pending::All => json!({"folder": dir}),
    };
    app.act(PSEUDOCODE_EXPORT_TOOL, params, tr("Write the pseudo-C to a folder…"));
}

/// Show the result of the export tool run started by [`finish`].
pub(crate) fn written(app: &mut CraftApp, params: &Value, result: Result<Value, ToolError>) {
    let folder = params.get("folder").and_then(Value::as_str).map(PathBuf::from);
    let single = params.get("evidence_id").and_then(Value::as_str).is_some();
    match result {
        Ok(v) => {
            let written: Vec<&Value> = v.get("written").and_then(Value::as_array).into_iter().flatten().collect();
            let failed: Vec<&Value> = v.get("failed").and_then(Value::as_array).into_iter().flatten().collect();
            for w in &written {
                if let Some(path) = w.get("path").and_then(Value::as_str) {
                    app.log(false, format!("Wrote pseudo-C to {path}"));
                }
            }
            for f in &failed {
                if let Some(why) = f.get("error").and_then(Value::as_str) {
                    app.log(true, format!("Writing pseudo-C failed: {why}"));
                }
            }
            if single {
                if let Some(path) = written.first().and_then(|w| w.get("path")).and_then(Value::as_str) {
                    app.toast(format!("{} {}", tr("Saved"), path), false);
                    if let Some(folder) = folder {
                        remember(app, &folder);
                        app.state.toast_folder = Some(folder);
                    }
                }
                return;
            }
            let dir = folder.as_ref().map(|p| p.display().to_string()).unwrap_or_default();
            match failed.first() {
                None => {
                    let n = written.len().to_string();
                    app.toast(trf("Wrote {n} pseudo-C files to {dir}", &[("n", &n), ("dir", &dir)]), false);
                    if let Some(folder) = folder {
                        remember(app, &folder);
                        app.state.toast_folder = Some(folder);
                    }
                }
                Some(first) => {
                    if !written.is_empty()
                        && let Some(folder) = &folder
                    {
                        remember(app, folder);
                    }
                    let why = first.get("error").and_then(Value::as_str).unwrap_or_default();
                    let w = written.len().to_string();
                    let f = failed.len().to_string();
                    app.toast(trf("{wrote} pseudo-C files written; {failed} failed: {why}", &[("wrote", &w), ("failed", &f), ("why", why)]), true);
                }
            }
        }
        Err(e) => {
            let why = e.message;
            app.toast(trf("The pseudo-C could not be written: {why}", &[("why", &why)]), true);
            app.log(true, format!("Writing pseudo-C failed: {why}"));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn app() -> CraftApp {
        crate::demo::app(crate::demo::engine(craft_anything_engine::Mode::Beginner, true))
    }

    #[test]
    fn one_written_file_toasts_its_path_remembers_the_folder_and_logs_it() {
        let mut app = app();
        app.settings.pseudo_c_dir = None;
        let folder = "/tmp/pseudo-c";
        let path = "/tmp/pseudo-c/140001760_long_chain.c";
        written(&mut app, &json!({"folder": folder, "evidence_id": "ev_1"}), Ok(json!({"written": [{"evidence_id": "ev_1", "path": path}], "failed": []})));
        assert!(app.state.toasts.iter().any(|(text, error)| !error && text.contains("Saved") && text.contains(path)), "{:?}", app.state.toasts);
        assert!(app.log.iter().any(|l| !l.error && l.text.contains(path)), "{:?}", app.log);
        assert_eq!(app.settings.pseudo_c_dir.as_deref(), Some(Path::new(folder)));
        assert_eq!(app.state.toast_folder.as_deref(), Some(Path::new(folder)));
    }

    #[test]
    fn all_written_files_report_their_count_and_a_failure_keeps_the_written_ones_logged() {
        let mut app = app();
        app.settings.pseudo_c_dir = None;
        let folder = "/tmp/pseudo-c";
        written(
            &mut app,
            &json!({"folder": folder}),
            Ok(json!({"written": [
                {"path": "/tmp/pseudo-c/a.c"},
                {"path": "/tmp/pseudo-c/b.c"},
                {"path": "/tmp/pseudo-c/c_2.c"}
            ], "failed": []})),
        );
        assert!(app.state.toasts.iter().any(|(text, error)| !error && text.contains("3") && text.contains(folder)), "{:?}", app.state.toasts);
        assert_eq!(app.state.toast_folder.as_deref(), Some(Path::new(folder)));
        assert_eq!(app.settings.pseudo_c_dir.as_deref(), Some(Path::new(folder)));

        let mut app = self::app();
        written(
            &mut app,
            &json!({"folder": folder}),
            Ok(json!({"written": [{"path": "/tmp/pseudo-c/a.c"}, {"path": "/tmp/pseudo-c/b.c"}], "failed": [{"error": "disk full"}]})),
        );
        assert!(
            app.state.toasts.iter().any(|(text, error)| *error && text.contains("2") && text.contains("1") && text.contains("disk full")),
            "{:?}",
            app.state.toasts
        );
        assert!(app.log.iter().any(|l| l.error && l.text.contains("disk full")), "{:?}", app.log);
        assert_eq!(app.settings.pseudo_c_dir.as_deref(), Some(Path::new(folder)));
        assert!(app.state.toast_folder.is_none());
    }

    #[test]
    fn a_tool_error_is_shown_with_its_reason() {
        let mut app = app();
        written(&mut app, &json!({"folder": "/tmp/pseudo-c", "evidence_id": "ev_1"}), Err(ToolError::invalid("disk full")));
        assert!(app.state.toasts.iter().any(|(text, error)| *error && text.contains("disk full")), "{:?}", app.state.toasts);
        assert_eq!(app.settings.pseudo_c_dir, None);
    }
}
