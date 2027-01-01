//! Writing pseudo-C results to files in a folder.
//!
//! `native_pseudocode_export` writes one result (by evidence id) or every pseudo-C result in the
//! session's ledger to its own `.c` file in an absolute folder. The file starts with a comment
//! header: function, address, binary, engine and, when the pseudo-C is cut, the
//! `incomplete_pseudocode` limitation. Then it holds the whole pseudo-C text the engine returned.
//! Existing files are never overwritten: a taken name gets `_2`, `_3`, and so on, and a failed
//! write removes the partial file. The UI, the CLI and the MCP server all call this tool.

use crate::tool::{CancelToken, Ctx, Effects, Requires, ToolOutput, ToolSpec, Toolset, parse_params, schema_of};
use craft_anything_evidence::{ErrorCode, Evidence, ToolError};
use schemars::JsonSchema;
use serde::Deserialize;
use serde_json::{Value, json};
use std::io::Write as _;
use std::path::{Path, PathBuf};

/// The tool's id; its CLI spelling is `native-pseudocode-export`.
pub const PSEUDOCODE_EXPORT_TOOL: &str = "native_pseudocode_export";

const INCOMPLETE_CODE: &str = "incomplete_pseudocode";

pub fn specs() -> Vec<ToolSpec> {
    vec![ToolSpec {
        id: PSEUDOCODE_EXPORT_TOOL,
        title: "Export pseudo-C to a folder",
        summary: "Write one pseudo-C result (evidence_id) or every pseudo-C result in the session's ledger (evidence_id omitted) to its own .c file in an absolute folder. The folder is made when missing. Each file starts with a comment header (function, address, binary, engine and, when the pseudo-C is cut, the incomplete_pseudocode limitation) followed by the whole pseudo-C text. Never overwrites: an existing name gets _2, _3, and so on; a failed write removes the partial file. Returns the paths written.",
        beginner: "Save pseudo-C as C-like text files you can read in any editor.",
        toolset: Toolset::Core,
        effects: Effects::WRITES_FILESYSTEM | Effects::CARRIES_TARGET_CONTENT,
        requires: Requires::Nothing,
        input_schema: schema_of::<ExportPseudoCParams>,
        run: native_pseudocode_export,
    }]
}

#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct ExportPseudoCParams {
    /// Absolute path of the folder to write the files into; made when it doesn't exist.
    pub folder: String,
    /// Evidence id of the result to write. When omitted, every pseudo-C result in the session's ledger is written.
    #[serde(default)]
    pub evidence_id: Option<String>,
}

/// A readable file to write for one pseudo-C result.
struct PseudoCFile {
    evidence_id: String,
    file_name: String,
    text: String,
}

fn code_text(e: &Evidence) -> Option<&str> {
    e.result.get("pseudo_code").and_then(|v| v.as_str()).filter(|s| !s.trim().is_empty())
}

fn field<'a>(e: &'a Evidence, key: &str) -> Option<&'a str> {
    e.result.get(key).and_then(|v| v.as_str()).map(str::trim).filter(|s| !s.is_empty())
}

/// Whether an evidence record carries pseudo-C text that can be written to a file.
pub fn has_pseudocode(e: &Evidence) -> bool {
    code_text(e).is_some()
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
fn build(e: &Evidence) -> Option<PseudoCFile> {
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
    Some(PseudoCFile { evidence_id: e.id.clone(), file_name: file_name(address, function), text })
}

/// One file per exportable evidence, in the order given, with names de-duplicated.
fn files_for(evidences: &[Evidence]) -> Vec<PseudoCFile> {
    let mut seen = std::collections::HashSet::new();
    evidences.iter().filter_map(build).filter(|f| seen.insert(f.file_name.clone())).collect()
}

fn write_to(folder: &Path, file: &PseudoCFile) -> Result<PathBuf, String> {
    write_new(folder, file, |out, bytes| out.write_all(bytes))
}

/// Create the next free file through the platform's safe-create helper and fill it through
/// `write`. A failed write removes the new file, so no empty or partial file is left behind.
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
        match craft_anything_platform::fs::create_new_file(&path) {
            Ok(mut out) => {
                let written = write(&mut out, file.text.as_bytes());
                drop(out);
                if let Err(e) = written {
                    craft_anything_platform::fs::discard_new_file(&path);
                    return Err(format!("{}: {e}", path.display()));
                }
                return Ok(path);
            }
            Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => n += 1,
            Err(e) => return Err(format!("{}: {e}", path.display())),
        }
    }
}

fn native_pseudocode_export(ctx: &mut Ctx<'_>, params: Value) -> Result<ToolOutput, ToolError> {
    let p: ExportPseudoCParams = parse_params(params)?;
    let folder = PathBuf::from(&p.folder);
    if !folder.is_absolute() {
        return Err(ToolError::invalid(format!("{} is not an absolute path", p.folder))
            .with_remediation("Pass the full path of a folder, for example /Users/me/pseudo-c or C:\\Users\\me\\pseudo-c."));
    }
    let (files, single) = match &p.evidence_id {
        Some(id) => {
            let evidence = ctx.session.resolve_evidence(id)?;
            let Some(file) = build(&evidence) else {
                return Err(ToolError::invalid(format!("{id} has no pseudo-C to write"))
                    .with_remediation("Run native_function_pseudocode first, or pass the id of a result with pseudo_code.")
                    .with_details(json!({"reason": "no_pseudocode", "evidence_id": id})));
            };
            (vec![file], true)
        }
        None => {
            let evidences: Vec<Evidence> = ctx.session.ledger().cloned().collect();
            let files = files_for(&evidences);
            if files.is_empty() {
                return Err(ToolError::invalid("No pseudo-C results are in this session's ledger")
                    .with_remediation("Run native_function_pseudocode on a function first, or pass evidence_id for a saved result."));
            }
            (files, false)
        }
    };
    if folder.exists() && !folder.is_dir() {
        return Err(ToolError::invalid(format!("{} is a file, not a folder", folder.display())));
    }
    std::fs::create_dir_all(&folder).map_err(|e| ToolError::io(folder.display(), e))?;
    let mut result = export_files(&folder, &files, single, &ctx.cancel, write_to)?;
    if let Some(obj) = result.as_object_mut() {
        obj.insert("not_loaded".into(), ctx.session.unloaded_evidence().into());
    }
    Ok(ToolOutput::Value(result))
}

/// Write each file through `write`, keeping every path written and every failure. A single
/// result that fails, or a batch where nothing could be written, is an error that lists them.
fn export_files(
    folder: &Path,
    files: &[PseudoCFile],
    single: bool,
    cancel: &CancelToken,
    mut write: impl FnMut(&Path, &PseudoCFile) -> Result<PathBuf, String>,
) -> Result<Value, ToolError> {
    let mut written = Vec::new();
    let mut failed = Vec::new();
    for file in files {
        cancel.check()?;
        match write(folder, file) {
            Ok(path) => written.push(json!({"evidence_id": file.evidence_id, "path": path, "bytes": file.text.len()})),
            Err(why) => failed.push(json!({"evidence_id": file.evidence_id, "error": why})),
        }
    }
    if let Some(first) = failed.first()
        && (single || written.is_empty())
    {
        let why = first.get("error").and_then(Value::as_str).unwrap_or("the write failed");
        return Err(ToolError::new(ErrorCode::FileError, why.to_string()).with_details(json!({"failed": failed})));
    }
    Ok(json!({
        "folder": folder,
        "written": written,
        "failed": failed,
        "count": written.len(),
        "failed_count": failed.len(),
    }))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{CallOptions, Caller, Engine};
    use craft_anything_evidence::{Environment, EvidenceBuilder, Limitation, Subject};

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

    fn call(e: &Engine, params: Value) -> Result<Value, ToolError> {
        e.call(PSEUDOCODE_EXPORT_TOOL, params, CallOptions::new(Caller::Cli)).map(|o| match o {
            ToolOutput::Value(v) => v,
            ToolOutput::Evidence(ev) => serde_json::to_value(*ev).unwrap_or(Value::Null),
        })
    }

    #[test]
    fn a_partial_pseudo_c_writes_a_readable_file_with_its_header_and_all_the_text() {
        let code = "int long_chain(int a) {\n    // first line\n    return a;\n}\n// end marker";
        let e =
            evidence(vec![Limitation::new(INCOMPLETE_CODE, "Zword's pseudo-C for this function is incomplete: pseudocode output limit reached")], Some(code));
        assert!(has_pseudocode(&e));
        let file = build(&e).expect("a partial result builds a file");
        assert_eq!(file.file_name, "140001760_long_chain.c");
        let expected_header = "// Function: long_chain\n// Address: 0x140001760\n// Binary: long.exe\n// Engine: zword\n// Limitation: incomplete_pseudocode: Zword's pseudo-C for this function is incomplete: pseudocode output limit reached\n\n";
        assert!(file.text.starts_with(expected_header), "{}", file.text);
        assert!(file.text.ends_with(&format!("{code}\n")), "the whole received pseudo-C is kept");
    }

    #[test]
    fn only_a_pseudo_c_with_text_can_be_written() {
        let cut_without_text = evidence(vec![Limitation::new(INCOMPLETE_CODE, "cut")], None);
        assert!(!has_pseudocode(&cut_without_text));
        assert!(build(&cut_without_text).is_none());
        let no_text = evidence(Vec::new(), None);
        assert!(!has_pseudocode(&no_text));
        assert!(build(&no_text).is_none());
    }

    #[test]
    fn a_complete_pseudo_c_writes_a_file_without_a_limitation_line() {
        let code = "int f(void) {\n    return 0;\n}";
        let e = evidence(Vec::new(), Some(code));
        assert!(has_pseudocode(&e));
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
        let root = crate::testing::temp_dir();
        let code = "void f(void) {\n    g();\n}\n";
        let e = evidence(vec![Limitation::new(INCOMPLETE_CODE, "pseudocode output limit reached")], Some(code));
        let file = build(&e).unwrap();
        let path = write_to(&root, &file).unwrap();
        assert_eq!(path, root.join(&file.file_name));
        assert_eq!(std::fs::read_to_string(&path).unwrap(), file.text);
    }

    #[test]
    fn writing_twice_keeps_the_first_file_and_picks_a_new_name() {
        let root = crate::testing::temp_dir();
        let e = evidence(vec![Limitation::new(INCOMPLETE_CODE, "pseudocode output limit reached")], Some("int f(void) { return 0; }"));
        let file = build(&e).unwrap();
        let first = write_to(&root, &file).unwrap();
        std::fs::write(&first, "old content").unwrap();
        let second = write_to(&root, &file).unwrap();
        assert_eq!(first, root.join(&file.file_name));
        assert_eq!(second, root.join("140001760_long_chain_2.c"));
        assert_eq!(std::fs::read_to_string(&first).unwrap(), "old content");
        assert_eq!(std::fs::read_to_string(&second).unwrap(), file.text);
    }

    #[test]
    fn a_failed_write_removes_the_partial_file_and_names_path_and_error() {
        let root = crate::testing::temp_dir();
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
    }

    #[test]
    fn all_the_ledger_files_go_to_one_folder_and_a_second_run_gets_new_names() {
        let root = crate::testing::temp_dir();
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
    }

    #[test]
    fn a_very_long_folder_path_still_writes_the_file() {
        // Nested folders push the full path well past the old 260-character Windows limit.
        let mut deep = crate::testing::temp_dir();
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
    }

    #[test]
    fn the_tool_writes_one_result_by_id_and_then_the_whole_ledger_without_overwriting() {
        let e = Engine::new(crate::testing::session());
        let mut alpha = evidence(Vec::new(), Some("int alpha(void) { return 1; }"));
        alpha.result["function"] = json!("alpha");
        let alpha_id = alpha.id.clone();
        let mut beta = evidence(vec![Limitation::new(INCOMPLETE_CODE, "cut")], Some("int beta(void) { return 2; }"));
        beta.result["function"] = json!("beta");
        beta.result["entry"] = json!("0x140002000");
        let beta_id = beta.id.clone();
        let empty = evidence(Vec::new(), None);
        for record in [alpha, beta, empty] {
            e.session().record(record).unwrap();
        }
        let root = crate::testing::temp_dir();
        let folder = root.join("exports").join("nested");

        // One result, by id, into a folder that does not exist yet.
        let r = call(&e, json!({"folder": folder, "evidence_id": alpha_id})).unwrap();
        let written = r["written"].as_array().unwrap();
        assert_eq!(written.len(), 1);
        assert_eq!(written[0]["evidence_id"], alpha_id);
        let alpha_path = folder.join("140001760_alpha.c");
        assert_eq!(PathBuf::from(written[0]["path"].as_str().unwrap()), alpha_path);
        assert!(std::fs::read_to_string(&alpha_path).unwrap().contains("int alpha(void)"));
        assert!(!folder.join("140002000_beta.c").exists(), "the other result stays unwritten");

        // The whole ledger: the existing name gets _2 and the cut result keeps its limitation line.
        let r = call(&e, json!({"folder": folder})).unwrap();
        assert_eq!(r["count"], 2);
        assert_eq!(r["failed_count"], 0);
        let ids: Vec<&str> = r["written"].as_array().unwrap().iter().filter_map(|w| w["evidence_id"].as_str()).collect();
        assert!(ids.contains(&alpha_id.as_str()) && ids.contains(&beta_id.as_str()), "{ids:?}");
        let beta_path = folder.join("140002000_beta.c");
        let alpha_twice = folder.join("140001760_alpha_2.c");
        assert!(alpha_twice.is_file());
        assert!(beta_path.is_file());
        let beta_text = std::fs::read_to_string(&beta_path).unwrap();
        assert!(beta_text.contains("// Limitation: incomplete_pseudocode: cut\n"), "{beta_text}");
        assert!(std::fs::read_to_string(&alpha_path).unwrap().contains("int alpha(void)"), "the first file is kept");
    }

    #[test]
    fn the_tool_refuses_a_relative_folder_unknown_or_textless_results_and_an_empty_ledger() {
        let e = Engine::new(crate::testing::session());
        let root = crate::testing::temp_dir();
        assert!(call(&e, json!({"folder": "relative/dir"})).is_err(), "a relative folder is refused");
        assert!(call(&e, json!({"folder": root})).is_err(), "an empty ledger has nothing to write");

        let textless = evidence(Vec::new(), None);
        let textless_id = textless.id.clone();
        e.session().record(textless).unwrap();
        let err = call(&e, json!({"folder": root, "evidence_id": textless_id})).unwrap_err();
        assert!(err.message.contains("no pseudo-C"), "{err:?}");
        assert!(call(&e, json!({"folder": root, "evidence_id": "ev_0000000000000000000000000000000000000000000000000000000000000000"})).is_err());
        let mut file = std::fs::File::create(root.join("not-a-folder")).unwrap();
        file.write_all(b"x").unwrap();
        let with_text = evidence(Vec::new(), Some("int f(void) { return 0; }"));
        let id = with_text.id.clone();
        e.session().record(with_text).unwrap();
        assert!(call(&e, json!({"folder": root.join("not-a-folder"), "evidence_id": id})).is_err(), "a file is not a folder");
    }

    #[test]
    fn a_failed_single_write_is_an_error_listing_each_failure() {
        let file = build(&evidence(Vec::new(), Some("int f(void) { return 0; }"))).unwrap();
        let err = export_files(Path::new("folder"), &[file], true, &CancelToken::default(), |_, _| Err("disk full".into())).unwrap_err();
        assert_eq!(err.code, ErrorCode::FileError);
        assert!(err.message.contains("disk full"), "{err:?}");
        assert_eq!(err.details.as_ref().and_then(|d| d["failed"].as_array()).map(Vec::len), Some(1));
    }

    #[test]
    fn a_batch_keeps_what_it_wrote_and_lists_a_failure_but_errors_when_nothing_was_written() {
        let mut alpha = evidence(Vec::new(), Some("int alpha(void) { return 1; }"));
        alpha.result["function"] = json!("alpha");
        let alpha_id = alpha.id.clone();
        let mut beta = evidence(Vec::new(), Some("int beta(void) { return 2; }"));
        beta.result["function"] = json!("beta");
        let beta_id = beta.id.clone();
        let files = files_for(&[alpha, beta]);
        let fail_beta = |folder: &Path, file: &PseudoCFile| {
            if file.evidence_id == beta_id { Err(format!("{}: disk full", folder.join(&file.file_name).display())) } else { Ok(folder.join(&file.file_name)) }
        };
        let r = export_files(Path::new("out"), &files, false, &CancelToken::default(), fail_beta).unwrap();
        assert_eq!(r["count"], 1);
        assert_eq!(r["failed_count"], 1);
        assert_eq!(r["written"][0]["evidence_id"], alpha_id);
        assert!(r["failed"][0]["error"].as_str().is_some_and(|e| e.contains("disk full")));
        let err = export_files(Path::new("out"), &files, false, &CancelToken::default(), |_, _| Err("disk full".into())).unwrap_err();
        assert_eq!(err.code, ErrorCode::FileError);
        assert_eq!(err.details.as_ref().and_then(|d| d["failed"].as_array()).map(Vec::len), Some(2));
    }

    #[test]
    fn pseudo_c_export_runs_in_clean_room() {
        let mut s = crate::testing::session();
        s.settings.deep_mode = false;
        let e = Engine::new(s);
        let record = evidence(Vec::new(), Some("int f(void) { return 0; }"));
        let id = record.id.clone();
        e.session().record(record).unwrap();
        let root = crate::testing::temp_dir();
        let r = call(&e, json!({"folder": root, "evidence_id": id})).unwrap();
        assert_eq!(r["count"], 1);
        assert!(root.join("140001760_long_chain.c").is_file());
    }
}
