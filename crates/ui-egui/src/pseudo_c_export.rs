//! Writing a pseudo-C result (complete or cut) to a folder the person picks.
//!
//! The file starts with a comment header: function, address, binary, engine and, when the
//! pseudo-C is cut, the `incomplete_pseudocode` limitation. Then it holds the whole pseudo-C
//! text the engine returned.

use crate::CraftApp;
use crate::i18n::{tr, trf};
use crate::widgets;
use craft_anything_engine::evidence::Evidence;
use egui::Ui;
use std::io::Write;
use std::path::{Path, PathBuf};

const INCOMPLETE_CODE: &str = "incomplete_pseudocode";

/// A readable file to write for one pseudo-C result.
pub(crate) struct PseudoCFile {
    file_name: String,
    text: String,
}

fn code_text(e: &Evidence) -> Option<&str> {
    e.result.get("pseudo_code").and_then(|v| v.as_str()).filter(|s| !s.trim().is_empty())
}

fn field<'a>(e: &'a Evidence, key: &str) -> Option<&'a str> {
    e.result.get(key).and_then(|v| v.as_str()).map(str::trim).filter(|s| !s.is_empty())
}

fn can_write(e: &Evidence) -> bool {
    code_text(e).is_some()
}

/// The button shown beside a pseudo-C result; true when clicked.
pub fn button(ui: &mut Ui, e: &Evidence) -> bool {
    can_write(e) && widgets::secondary(ui, Some("folder"), "Write the pseudo-C to a folder…").clicked()
}

/// The button that writes every pseudo-C result of the ledger to one folder; true when clicked.
pub fn all_button(ui: &mut Ui, evidences: &[Evidence]) -> bool {
    evidences.iter().any(can_write) && widgets::secondary(ui, Some("folder"), "Write all the pseudo-C to a folder…").clicked()
}

fn one_line(s: &str) -> String {
    s.chars().map(|c| if c.is_control() { ' ' } else { c }).take(512).collect()
}

fn safe_part(s: &str, max: usize) -> String {
    let out: String = s.chars().filter(char::is_ascii).map(|c| if c.is_ascii_alphanumeric() || c == '_' { c } else { '_' }).take(max).collect();
    out.trim_matches('_').to_string()
}

/// A file name that is safe in any folder, whatever the function is called.
fn file_name(address: &str, function: &str) -> String {
    let bare = address.strip_prefix("0x").or_else(|| address.strip_prefix("0X")).unwrap_or(address);
    let address = safe_part(bare, 32);
    let name = safe_part(function, 64);
    let stem = match (address.is_empty(), name.is_empty()) {
        (true, true) => return "pseudocode.c".into(),
        (true, false) => name,
        (false, true) => address,
        (false, false) => format!("{address}_{name}"),
    };
    format!("{stem}.c")
}

/// Build the readable file for an evidence that carries pseudo-C text.
/// `None` when the evidence carries no pseudo-C text. The `Limitation` line is present only
/// when the pseudo-C is cut (`incomplete_pseudocode`).
pub(crate) fn build(e: &Evidence) -> Option<PseudoCFile> {
    let code = code_text(e)?;
    let function = field(e, "function").unwrap_or("unknown");
    let address = field(e, "entry").unwrap_or("unknown");
    let binary = e.subject.name.as_deref().map(str::trim).filter(|s| !s.is_empty()).unwrap_or("unknown");
    let engine = field(e, "engine").unwrap_or(e.environment.engine.as_str());
    let mut text =
        format!("// Function: {}\n// Address: {}\n// Binary: {}\n// Engine: {}\n", one_line(function), one_line(address), one_line(binary), one_line(engine),);
    if let Some(l) = e.limitations.iter().find(|l| l.code == INCOMPLETE_CODE) {
        text.push_str(&format!("// Limitation: {}: {}\n", one_line(&l.code), one_line(&l.message)));
    }
    text.push('\n');
    text.push_str(code);
    text.push('\n');
    Some(PseudoCFile { file_name: file_name(address, function), text })
}

/// One file per exportable evidence, in the order given, with names de-duplicated.
fn files_for(evidences: &[Evidence]) -> Vec<PseudoCFile> {
    let mut seen = std::collections::HashSet::new();
    evidences.iter().filter_map(build).filter(|f| seen.insert(f.file_name.clone())).collect()
}

fn write_to(folder: &Path, file: &PseudoCFile) -> Result<PathBuf, String> {
    write_new(folder, file, |out, bytes| out.write_all(bytes))
}

/// Create the next free file and fill it through `write`.
/// A failed write removes the new file, so no empty or partial file is left behind.
fn write_new(folder: &Path, file: &PseudoCFile, write: impl Fn(&mut std::fs::File, &[u8]) -> std::io::Result<()>) -> Result<PathBuf, String> {
    let (stem, ext) = file.file_name.rsplit_once('.').unwrap_or((file.file_name.as_str(), ""));
    let mut n = 1u32;
    loop {
        let name = match (n, ext.is_empty()) {
            (1, _) => file.file_name.clone(),
            (_, true) => format!("{stem}_{n}"),
            (_, false) => format!("{stem}_{n}.{ext}"),
        };
        let path = folder.join(name);
        match std::fs::OpenOptions::new().write(true).create_new(true).open(&path) {
            Ok(mut out) => {
                let written = write(&mut out, file.text.as_bytes());
                drop(out);
                if let Err(e) = written {
                    let _ = std::fs::remove_file(&path);
                    return Err(format!("{}: {e}", path.display()));
                }
                return Ok(path);
            }
            Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => n += 1,
            Err(e) => return Err(format!("{}: {e}", path.display())),
        }
    }
}

/// Ask for a folder, then write this pseudo-C result there.
pub fn start(app: &mut CraftApp, e: &Evidence) {
    if let Some(file) = build(e) {
        app.pending_pseudo_c_export = Some(vec![file]);
        app.pick(crate::Pick::ExportPseudoC);
    }
}

/// Ask for one folder, then write every pseudo-C result of `evidences` there.
pub fn start_all(app: &mut CraftApp, evidences: &[Evidence]) {
    let files = files_for(evidences);
    if !files.is_empty() {
        app.pending_pseudo_c_export = Some(files);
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

/// The folder was picked: write the pending file(s) and say where they went.
pub fn finish(app: &mut CraftApp, folder: &Path) {
    let Some(files) = app.pending_pseudo_c_export.take() else { return };
    if files.len() == 1 {
        let file = &files[0];
        match write_to(folder, file) {
            Ok(path) => {
                app.toast(format!("{} {}", tr("Saved"), path.display()), false);
                app.log(false, format!("Wrote pseudo-C to {}", path.display()));
                remember(app, folder);
                app.state.toast_folder = Some(folder.to_path_buf());
            }
            Err(why) => {
                app.toast(trf("The pseudo-C could not be written: {why}", &[("why", &why)]), true);
                app.log(true, format!("Writing pseudo-C failed: {why}"));
            }
        }
        return;
    }
    let (mut wrote, mut failed) = (0usize, 0usize);
    let mut first_err: Option<String> = None;
    for file in &files {
        match write_to(folder, file) {
            Ok(path) => {
                wrote += 1;
                app.log(false, format!("Wrote pseudo-C to {}", path.display()));
            }
            Err(why) => {
                failed += 1;
                first_err.get_or_insert_with(|| why.clone());
                app.log(true, format!("Writing pseudo-C failed: {why}"));
            }
        }
    }
    if wrote > 0 {
        remember(app, folder);
    }
    match first_err {
        None => {
            let dir = folder.display().to_string();
            let n = wrote.to_string();
            app.toast(trf("Wrote {n} pseudo-C files to {dir}", &[("n", &n), ("dir", &dir)]), false);
            app.state.toast_folder = Some(folder.to_path_buf());
        }
        Some(why) => {
            let (w, f) = (wrote.to_string(), failed.to_string());
            app.toast(trf("{wrote} pseudo-C files written; {failed} failed: {why}", &[("wrote", &w), ("failed", &f), ("why", &why)]), true);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use craft_anything_engine::evidence::{Environment, EvidenceBuilder, Limitation, Subject};
    use serde_json::json;

    fn evidence(limitations: Vec<Limitation>, pseudo_code: Option<&str>) -> Evidence {
        let mut result = json!({"function": "long_chain", "entry": "0x140001760", "engine": "zword"});
        if let Some(code) = pseudo_code {
            result["pseudo_code"] = json!(code);
        }
        let mut builder = EvidenceBuilder::new(
            "native_function_pseudocode",
            Subject { kind: "native".into(), sha256: None, name: Some("long.exe".into()) },
            Environment { clean_room: false, engine: "zword".into(), engine_version: Some("0.2.5".into()), host: "windows-x86_64".into(), language_id: None },
        )
        .summary("Pseudo-C for long_chain from the Deep engine (4389 lines).")
        .result(result)
        .limitation(Limitation::new("deep_engine", "the pseudo-C comes from the external Deep engine (Zword), not the original source"));
        for l in limitations {
            builder = builder.limitation(l);
        }
        builder.build().unwrap()
    }

    #[test]
    fn a_partial_pseudo_c_writes_a_readable_file_with_its_header_and_all_the_text() {
        let code = "int long_chain(int a) {\n    // first line\n    return a;\n}\n// end marker";
        let e =
            evidence(vec![Limitation::new(INCOMPLETE_CODE, "Zword's pseudo-C for this function is incomplete: pseudocode output limit reached")], Some(code));
        assert!(can_write(&e));
        let file = build(&e).expect("a partial result builds a file");
        assert_eq!(file.file_name, "140001760_long_chain.c");
        let expected_header = "// Function: long_chain\n// Address: 0x140001760\n// Binary: long.exe\n// Engine: zword\n// Limitation: incomplete_pseudocode: Zword's pseudo-C for this function is incomplete: pseudocode output limit reached\n\n";
        assert!(file.text.starts_with(expected_header), "{}", file.text);
        assert!(file.text.ends_with(&format!("{code}\n")), "the whole received pseudo-C is kept");
    }

    #[test]
    fn only_a_pseudo_c_with_text_can_be_written() {
        let cut_without_text = evidence(vec![Limitation::new(INCOMPLETE_CODE, "cut")], None);
        assert!(!can_write(&cut_without_text));
        assert!(build(&cut_without_text).is_none());
        let no_text = evidence(Vec::new(), None);
        assert!(!can_write(&no_text));
        assert!(build(&no_text).is_none());
    }

    #[test]
    fn a_complete_pseudo_c_writes_a_file_without_a_limitation_line() {
        let code = "int f(void) {\n    return 0;\n}";
        let e = evidence(Vec::new(), Some(code));
        assert!(can_write(&e));
        let file = build(&e).expect("a complete result builds a file");
        assert_eq!(file.file_name, "140001760_long_chain.c");
        let expected_header = "// Function: long_chain\n// Address: 0x140001760\n// Binary: long.exe\n// Engine: zword\n\n";
        assert!(!file.text.contains("// Limitation:"), "{}", file.text);
        assert_eq!(file.text, format!("{expected_header}{code}\n"));
    }

    #[test]
    fn file_names_are_safe_and_readable() {
        assert_eq!(file_name("0x140001760", "long_chain"), "140001760_long_chain.c");
        assert_eq!(file_name("0x10", "../../evil name"), "10_evil_name.c");
        assert_eq!(file_name("0x10", "é"), "10.c");
        assert_eq!(file_name("unknown", "unknown"), "unknown_unknown.c");
    }

    #[test]
    fn writing_puts_the_file_in_the_chosen_folder() {
        let root = std::env::temp_dir().join(format!("ca-pseudo-export-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(&root).unwrap();
        let code = "void f(void) {\n    g();\n}";
        let e = evidence(vec![Limitation::new(INCOMPLETE_CODE, "pseudocode output limit reached")], Some(code));
        let file = build(&e).unwrap();
        let path = write_to(&root, &file).unwrap();
        assert_eq!(path, root.join(&file.file_name));
        assert_eq!(std::fs::read_to_string(&path).unwrap(), file.text);
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn writing_twice_keeps_the_first_file_and_picks_a_new_name() {
        let root = std::env::temp_dir().join(format!("ca-pseudo-export-unique-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(&root).unwrap();
        let e = evidence(vec![Limitation::new(INCOMPLETE_CODE, "pseudocode output limit reached")], Some("int f(void) { return 0; }"));
        let file = build(&e).unwrap();
        let first = write_to(&root, &file).unwrap();
        std::fs::write(&first, "old content").unwrap();
        let second = write_to(&root, &file).unwrap();
        assert_eq!(first, root.join(&file.file_name));
        assert_eq!(second, root.join("140001760_long_chain_2.c"));
        assert_eq!(std::fs::read_to_string(&first).unwrap(), "old content");
        assert_eq!(std::fs::read_to_string(&second).unwrap(), file.text);
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn a_failed_write_removes_the_partial_file_and_names_path_and_error() {
        let root = std::env::temp_dir().join(format!("ca-pseudo-export-fail-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(&root).unwrap();
        let e = evidence(vec![Limitation::new(INCOMPLETE_CODE, "pseudocode output limit reached")], Some("int f(void) { return 0; }"));
        let file = build(&e).unwrap();
        let expected = root.join(&file.file_name);
        // Simulate a disk that fills up after a few bytes.
        let result = write_new(&root, &file, |out, bytes| {
            out.write_all(&bytes[..5])?;
            Err(std::io::Error::other("No space left on device"))
        });
        let why = result.unwrap_err();
        assert!(why.contains(&expected.display().to_string()), "{why}");
        assert!(why.contains("No space left on device"), "{why}");
        assert!(!expected.exists(), "the partial file is removed");
        assert_eq!(std::fs::read_dir(&root).unwrap().count(), 0, "nothing is left in the folder");
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn all_the_ledger_files_go_to_one_folder_and_a_second_run_gets_new_names() {
        let root = std::env::temp_dir().join(format!("ca-pseudo-export-all-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(&root).unwrap();
        let mut a = evidence(Vec::new(), Some("int a(void) { return 1; }"));
        a.result["function"] = json!("alpha");
        let mut b = evidence(vec![Limitation::new(INCOMPLETE_CODE, "cut")], Some("int b(void) { return 2; }"));
        b.result["function"] = json!("beta");
        b.result["entry"] = json!("0x140002000");
        // A duplicate of the same function is written once, and an evidence with no text is skipped.
        let duplicate = a.clone();
        let empty = evidence(Vec::new(), None);
        let files = files_for(&[a, b, duplicate, empty]);
        let names: Vec<&str> = files.iter().map(|f| f.file_name.as_str()).collect();
        assert_eq!(names, vec!["140001760_alpha.c", "140002000_beta.c"]);
        for f in &files {
            write_to(&root, f).unwrap();
        }
        for f in &files {
            write_to(&root, f).unwrap();
        }
        let mut written: Vec<String> = std::fs::read_dir(&root).unwrap().map(|e| e.unwrap().file_name().to_string_lossy().into_owned()).collect();
        written.sort();
        assert_eq!(written, vec!["140001760_alpha.c", "140001760_alpha_2.c", "140002000_beta.c", "140002000_beta_2.c"]);
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn a_very_long_folder_path_still_writes_the_file() {
        let root = std::env::temp_dir().join(format!("ca-pseudo-export-long-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        // Nested folders push the full path well past the old 260-character Windows limit.
        let mut deep = root.clone();
        for i in 0..8 {
            deep = deep.join(format!("folder_{i:02}_with_a_long_enough_name"));
        }
        std::fs::create_dir_all(&deep).unwrap();
        let e = evidence(Vec::new(), Some("int f(void) { return 0; }"));
        let file = build(&e).unwrap();
        let result = write_to(&deep, &file);
        let path = result.unwrap_or_else(|why| panic!("long path failed: {why}"));
        assert_eq!(path, deep.join(&file.file_name));
        assert_eq!(std::fs::read_to_string(&path).unwrap(), file.text);
        assert!(path.as_os_str().len() > 260, "the path is longer than 260 characters");
        let _ = std::fs::remove_dir_all(&root);
    }
}
