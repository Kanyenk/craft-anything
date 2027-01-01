//! The REA bridge: declares REA's own MCP server (`rea --mcp`) as a Craft Anything plugin,
//! gates its tools to Deep mode and targets open in Craft Anything, and reports its state.
//!
//! The server is an ordinary MCP plugin with the id `rea`; [`crate::plugins`] starts it on the
//! first call and exposes its tools as `rea_<tool>` in the built-in REA group. This module adds
//! the built-in declaration, a clear error when REA isn't installed, and the target checks run
//! before every proxied call.

use crate::plugins::{McpPlugin, Plugins};
use crate::session::Session;
use craft_anything_evidence::{ErrorCode, ToolError};
use serde_json::{Value, json};
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

/// The plugin id, toolset id and tool-id prefix of REA's MCP server.
pub const PLUGIN_ID: &str = "rea";

/// REA's MCP server as it is declared in `config.toml`: the `rea` program with `--mcp`, asking
/// before each call.
pub fn declaration() -> McpPlugin {
    McpPlugin {
        id: PLUGIN_ID.into(),
        name: Some("REA".into()),
        command: "rea".into(),
        args: vec!["--mcp".into()],
        env: BTreeMap::new(),
        cwd: None,
        url: None,
        headers: BTreeMap::new(),
        enabled: true,
        consent: true,
    }
}

fn missing_program() -> ToolError {
    ToolError::new(ErrorCode::EngineMissing, "REA isn't installed or `rea` isn't on your PATH.")
        .with_remediation(
            "Install REA with `npm install -g rea-agents` (Node.js must be on your PATH), then try again. Or declare its MCP server under Settings → Plugins.",
        )
        .with_details(json!({"program": "rea", "reason": "not_found"}))
}

/// Where the `rea` program is, or a clear REA error with a remedy when it isn't installed.
pub fn require_program() -> Result<PathBuf, ToolError> {
    match declaration().program() {
        Ok(Some(path)) => Ok(path),
        _ => Err(missing_program()),
    }
}

/// Add or update REA's declaration in `config.toml` and this session's settings. Returns the
/// plugin, the config file and whether anything changed. A WASM plugin using the id `rea` is
/// refused, since ids name toolsets and are shared.
pub fn declare(session: &mut Session) -> Result<(McpPlugin, PathBuf, bool), ToolError> {
    if session.settings.plugins.wasm.iter().any(|w| w.id == PLUGIN_ID) {
        return Err(ToolError::invalid(format!("The plugin id {PLUGIN_ID} is already used by a WASM plugin."))
            .with_remediation("Remove that WASM plugin with plugins_remove, then set up the REA bridge again."));
    }
    let plugin = declaration();
    let mut next = session.settings.clone();
    let changed = match next.plugins.mcp.iter_mut().find(|p| p.id == PLUGIN_ID) {
        Some(slot) => {
            let changed = *slot != plugin;
            *slot = plugin.clone();
            changed
        }
        None => {
            next.plugins.mcp.push(plugin.clone());
            true
        }
    };
    let path = session.config_dir().join("config.toml");
    next.save_to(&path)?;
    session.settings = next;
    Ok((plugin, path, changed))
}

/// The bridge's state, for `rea_bridge_show`.
pub fn status(session: &Session) -> Value {
    let declared = declaration();
    let program = declared.program().ok().flatten();
    let config = session.config_dir();
    let configured = session.settings.plugins.mcp.iter().find(|p| p.id == PLUGIN_ID);
    let cached = configured.map_or(0, |p| p.cached_tools(&config).len());
    let exposed = session.ext.get::<Plugins>().map_or(0, |p| p.tool_count(PLUGIN_ID));
    let installed = program.is_some();
    let is_declared = configured.is_some();
    let enabled = configured.is_some_and(|p| p.enabled);
    let clean = session.clean_room();
    let next = if !installed {
        "Install REA (`npm install -g rea-agents`) so `rea` is on PATH."
    } else if !is_declared {
        "Call rea_bridge_setup to declare REA's MCP server and read its tools."
    } else if !enabled {
        "Set enabled = true for the rea plugin in config.toml."
    } else if cached == 0 {
        "Call rea_bridge_setup (or plugins_refresh with id \"rea\") to read REA's tools."
    } else if clean {
        "REA tools need Deep mode; Clean room refuses them."
    } else if exposed == 0 {
        "Restart the app or CLI: REA's cached tools are offered from the next start."
    } else {
        "REA tools are exposed in the REA group. They work only in Deep mode and only on targets open in Craft Anything."
    };
    json!({
        "installed": installed,
        "program": program.as_ref().map(|p| p.display().to_string()),
        "declared": is_declared,
        "runs": configured.map(|p| p.place()).unwrap_or_else(|| declared.place()),
        "enabled": enabled,
        "ask_before_each_call": configured.map_or(declared.consent, |p| p.consent),
        "cached_tools": cached,
        "exposed_tools": exposed,
        "mode": if clean { "clean-room" } else { "deep" },
        "usable": installed && is_declared && enabled && !clean && exposed > 0,
        "next": next,
    })
}

/// The local path arguments of REA's tools that name a file or folder it reads. Output folders,
/// files on a phone, archive-inner roots and JEB unit paths are not local paths; relative
/// `source_paths` are inside the application path checked with them.
fn is_target_argument(key: &str) -> bool {
    if matches!(
        key,
        "output_directory"
            | "working_directory"
            | "device_path"
            | "target_id"
            | "input_format"
            | "targets"
            | "managed_artifact"
            | "root"
            | "unit_path"
            | "parent_unit_path"
    ) {
        return false;
    }
    key == "path" || key == "roots" || key == "application_root" || key.ends_with("_path") || key.ends_with("_paths")
}

fn absolute(path: &Path) -> PathBuf {
    std::fs::canonicalize(path).or_else(|_| std::path::absolute(path)).unwrap_or_else(|_| path.to_path_buf())
}

/// Open targets of the session, normalized, with whether each is a folder (files inside a
/// target folder are part of that target).
fn open_targets(session: &Session) -> Vec<(PathBuf, bool)> {
    session
        .targets()
        .map(|t| {
            let path = absolute(&t.target.path);
            let is_dir = path.is_dir();
            (path, is_dir)
        })
        .collect()
}

fn within(candidate: &Path, target: &Path, target_is_dir: bool) -> bool {
    candidate == target || (target_is_dir && candidate.starts_with(target))
}

/// Check a REA MCP tool call before it reaches REA's server: Deep mode only, at least one target
/// open in Craft Anything, and every target path argument must be an open target (or inside an
/// open folder target).
pub fn authorize_call(session: &Session, tool_id: &str, args: &Value) -> Result<(), ToolError> {
    if session.clean_room() {
        return Err(crate::clean_room::refusal(tool_id, true, true));
    }
    let open = open_targets(session);
    if open.is_empty() {
        return Err(ToolError::new(ErrorCode::NotFound, "REA tools only work on targets open in Craft Anything, and nothing is open yet.")
            .with_remediation("Open a file, app or folder first, in Deep mode.")
            .with_details(json!({"reason": "rea_target_required", "tool": tool_id})));
    }
    let Some(arguments) = args.as_object() else { return Ok(()) };
    for (key, value) in arguments {
        if !is_target_argument(key) {
            continue;
        }
        let mut paths: Vec<&str> = Vec::new();
        match value {
            Value::String(s) => paths.push(s),
            Value::Array(items) => paths.extend(items.iter().filter_map(Value::as_str)),
            _ => {}
        }
        for raw in paths.into_iter().filter(|p| !p.trim().is_empty()) {
            // REA's relative source paths are inside the application path checked with them.
            if key == "source_paths" && !Path::new(raw).is_absolute() {
                continue;
            }
            let candidate = absolute(Path::new(raw));
            if !open.iter().any(|(target, is_dir)| within(&candidate, target, *is_dir)) {
                return Err(ToolError::new(
                    ErrorCode::NoPermission,
                    format!("The REA bridge only works on targets open in Craft Anything: {raw} isn't one of them."),
                )
                .with_remediation("Open that file or folder in Craft Anything first, in Deep mode, or pass the path of an open target.")
                .with_details(json!({"reason": "rea_target_not_open", "tool": tool_id, "argument": key, "path": raw})));
            }
        }
    }
    Ok(())
}

/// Targets REA has open in its current server, by kind: the binary (`open_binary`), a Rizin
/// debug session, a JEB project and opened bundle resources. When one is closed in Craft
/// Anything, REA's path-less tools are refused until it is open again.
#[derive(Default)]
pub struct ReaTargets {
    open: BTreeMap<&'static str, PathBuf>,
}

fn opened_key(remote_tool: &str) -> Option<&'static str> {
    match remote_tool {
        "open_binary" => Some("binary"),
        "start_rizin_debug_session" => Some("rizin"),
        "open_jeb_project" => Some("jeb"),
        "open_bundle_resources" => Some("bundle"),
        _ => None,
    }
}

fn closed_key(remote_tool: &str) -> Option<&'static str> {
    match remote_tool {
        "close_binary" => Some("binary"),
        "close_rizin_debug_session" => Some("rizin"),
        _ => None,
    }
}

fn kind_words(kind: &str) -> &'static str {
    match kind {
        "binary" => "open binary",
        "rizin" => "Rizin debug session",
        "jeb" => "JEB project",
        "bundle" => "bundle resources",
        _ => "open target",
    }
}

/// Keep track of the targets REA opened (`open_binary`, `start_rizin_debug_session`,
/// `open_jeb_project`, `open_bundle_resources`): when one is no longer open in Craft Anything,
/// path-less REA tools are refused until it is open again. A call that names its own `path` is
/// checked by [`authorize_call`] and doesn't rely on an open target in REA. `fresh_server`
/// forgets the targets of a server that just started.
pub fn track_target(session: &Session, remote_tool: &str, args: &Value, targets: &mut ReaTargets, fresh_server: bool) -> Result<(), ToolError> {
    if fresh_server {
        targets.open.clear();
    }
    if let Some(key) = opened_key(remote_tool) {
        if let Some(raw) = args.get("path").and_then(Value::as_str).filter(|p| !p.trim().is_empty()) {
            targets.open.insert(key, absolute(Path::new(raw)));
        }
        return Ok(());
    }
    if let Some(key) = closed_key(remote_tool) {
        targets.open.remove(key);
        return Ok(());
    }
    // A tool that names its own target path doesn't rely on an open target in REA.
    if args.get("path").and_then(Value::as_str).is_some_and(|p| !p.trim().is_empty()) {
        return Ok(());
    }
    let open = open_targets(session);
    for (kind, opened) in &targets.open {
        if !open.iter().any(|(target, is_dir)| within(opened, target, *is_dir)) {
            return Err(ToolError::new(
                ErrorCode::NoPermission,
                format!("REA's {} ({}) is no longer open in Craft Anything.", kind_words(kind), opened.display()),
            )
            .with_remediation("Open that target in Craft Anything again, or open a target that is open with the matching REA tool.")
            .with_details(json!({"reason": "rea_target_closed", "target": opened.display().to_string(), "kind": kind})));
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::Target;
    use crate::registry::custom_toolset;
    use crate::tool::{Requires, Toolset};

    fn write_cache(plugin: &McpPlugin, config: &Path) {
        let path = plugin.cache_path(config);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        let tools = json!([
            {
                "name": "inspect_native_exports",
                "title": "Inspect native exports",
                "description": "Inspect the exports of a native binary.",
                "inputSchema": {"type": "object", "properties": {"path": {"type": "string"}}},
                "annotations": {"readOnlyHint": true, "openWorldHint": false}
            },
            {"name": "open_binary", "inputSchema": {"type": "object", "properties": {"path": {"type": "string"}}}, "annotations": {}}
        ]);
        std::fs::write(path, serde_json::to_vec(&tools).unwrap()).unwrap();
    }

    #[test]
    fn declaration_is_rea_mcp_server_asking_first_in_the_rea_group() {
        let p = declaration();
        assert_eq!(p.id, PLUGIN_ID);
        assert_eq!(p.display_name(), "REA");
        assert_eq!(p.place(), "rea --mcp");
        assert!(p.enabled && p.consent, "the REA server is on and asks before each call");
        assert!(p.problem().is_none());
        assert_eq!(custom_toolset(&p.id), Some(Toolset::Rea), "its tools land in the REA group");
    }

    #[test]
    fn rea_tools_need_deep_mode_and_an_open_target() {
        let mut s = crate::testing::session();
        let plugin = declaration();
        write_cache(&plugin, &s.config_dir());
        s.settings.plugins.mcp = vec![plugin];
        let runtime = crate::plugins::install(&mut s);
        assert_eq!(runtime.len(), 2);
        assert!(runtime.iter().all(|t| t.toolset == Toolset::Rea && t.requires == Requires::Target && t.id.starts_with("rea_")));
        let engine = crate::Engine::shared_with(s, Vec::new(), runtime);
        let spec = *engine.registry().get("rea_inspect_native_exports").unwrap();
        assert_eq!(spec.toolset, Toolset::Rea);
        assert_eq!(spec.requires, Requires::Target);
        assert_eq!(status(&engine.session())["exposed_tools"], 2);
        {
            let session = engine.session();
            let no_target = engine.availability(&spec, &session);
            assert!(!no_target.available);
            assert_eq!(no_target.reason.as_deref(), Some("Nothing is open yet."));
        }
        let path = std::env::temp_dir().join("craft-anything-rea-bridge-target.bin");
        {
            let mut session = engine.session();
            session.add_target(Target::from_bytes(path, "target.bin".into(), b"MZ".to_vec()));
        }
        {
            let session = engine.session();
            assert!(engine.availability(&spec, &session).available, "a target is open in Deep mode");
        }
        {
            let mut session = engine.session();
            session.settings.deep_mode = false;
        }
        let reason = {
            let session = engine.session();
            engine.availability(&spec, &session).reason.unwrap()
        };
        assert!(reason.contains("REA") && !reason.contains("plugin"), "{reason}");
        let err = engine.call("rea_inspect_native_exports", json!({}), crate::CallOptions::new(crate::Caller::Cli)).unwrap_err();
        assert_eq!(err.code, ErrorCode::FeatureMissing);
        assert_eq!(err.details.as_ref().and_then(|d| d.get("reason")).and_then(Value::as_str), Some("clean_room"));
        assert_eq!(err.message, reason);
    }

    #[test]
    fn calls_only_reach_open_targets() {
        let dir = tempfile::tempdir().unwrap();
        let target_path = dir.path().join("target.bin");
        std::fs::write(&target_path, b"MZ").unwrap();
        let other_path = dir.path().join("other.bin");
        std::fs::write(&other_path, b"MZ").unwrap();
        let nested = dir.path().join("folder").join("file.bin");
        std::fs::create_dir_all(nested.parent().unwrap()).unwrap();
        std::fs::write(&nested, b"MZ").unwrap();
        let mut s = crate::testing::session();
        let reason = |e: &ToolError| e.details.as_ref().and_then(|d| d.get("reason")).and_then(Value::as_str).map(str::to_string);

        let none_open = authorize_call(&s, "rea_open_binary", &json!({"path": target_path})).unwrap_err();
        assert_eq!(none_open.code, ErrorCode::NotFound);
        assert_eq!(reason(&none_open).as_deref(), Some("rea_target_required"));

        s.add_target(Target::from_bytes(target_path.clone(), "target.bin".into(), b"MZ".to_vec()));
        assert!(authorize_call(&s, "rea_open_binary", &json!({"path": target_path})).is_ok());
        let refused = authorize_call(&s, "rea_inspect_pe_resources", &json!({"path": other_path})).unwrap_err();
        assert_eq!(refused.code, ErrorCode::NoPermission);
        assert_eq!(reason(&refused).as_deref(), Some("rea_target_not_open"));
        assert!(authorize_call(&s, "rea_decompile_all", &json!({"output_directory": other_path})).is_ok(), "an output folder is not a target");
        assert!(authorize_call(&s, "rea_inspect_artifact", &json!({})).is_ok(), "a path-less tool uses the open target");
        let capture = authorize_call(&s, "rea_inspect_web_network_capture", &json!({"capture_path": other_path})).unwrap_err();
        assert_eq!(reason(&capture).as_deref(), Some("rea_target_not_open"), "a capture file is a local path");
        assert!(authorize_call(&s, "rea_inspect_web_network_capture", &json!({"capture_path": target_path})).is_ok());
        let snapshot = authorize_call(&s, "rea_open_binary", &json!({"path": target_path, "snapshot_path": other_path})).unwrap_err();
        assert_eq!(reason(&snapshot).as_deref(), Some("rea_target_not_open"));
        let manifest = authorize_call(&s, "rea_trace_web_module_imports", &json!({"manifest_path": other_path})).unwrap_err();
        assert_eq!(reason(&manifest).as_deref(), Some("rea_target_not_open"));
        assert!(
            authorize_call(&s, "rea_analyze_javascript_application", &json!({"input_path": target_path, "source_paths": ["src/app.js"]})).is_ok(),
            "relative source paths are inside the checked application path"
        );
        let abs_source =
            authorize_call(&s, "rea_analyze_javascript_application", &json!({"input_path": target_path, "source_paths": [other_path]})).unwrap_err();
        assert_eq!(reason(&abs_source).as_deref(), Some("rea_target_not_open"));
        assert!(
            authorize_call(&s, "rea_inspect_keyed_archive", &json!({"path": target_path, "root": "assets"})).is_ok(),
            "an archive-inner root is not a local path"
        );
        assert!(authorize_call(&s, "rea_list_jeb_units", &json!({"parent_unit_path": "/Main"})).is_ok(), "a JEB unit path belongs to the opened project");

        s.add_target(Target::from_bytes(dir.path().to_path_buf(), "folder".into(), Vec::new()));
        assert!(authorize_call(&s, "rea_open_binary", &json!({"path": nested})).is_ok(), "a file inside an open folder is part of the target");

        s.settings.deep_mode = false;
        let clean = authorize_call(&s, "rea_open_binary", &json!({"path": target_path})).unwrap_err();
        assert_eq!(clean.code, ErrorCode::FeatureMissing);
        assert_eq!(reason(&clean).as_deref(), Some("clean_room"));
        assert!(clean.message.contains("REA") && !clean.message.contains("plugin"), "{}", clean.message);
    }

    #[test]
    fn a_closed_rea_target_is_refused_for_pathless_tools() {
        let dir = tempfile::tempdir().unwrap();
        let a_path = dir.path().join("a.bin");
        let b_path = dir.path().join("b.bin");
        std::fs::write(&a_path, b"MZ").unwrap();
        std::fs::write(&b_path, b"ZM").unwrap();
        let mut s = crate::testing::session();
        let a_id = s.add_target(Target::from_bytes(a_path.clone(), "a.bin".into(), b"MZ".to_vec()));
        let b_id = s.add_target(Target::from_bytes(b_path.clone(), "b.bin".into(), b"ZM".to_vec()));
        let mut tracked = ReaTargets::default();
        assert!(track_target(&s, "open_binary", &json!({"path": a_path}), &mut tracked, true).is_ok());
        assert!(tracked.open.contains_key("binary"));
        assert!(track_target(&s, "inspect_artifact", &json!({}), &mut tracked, false).is_ok());

        // b is still open, but REA's binary target a is closed: path-less tools stop.
        s.close_target(&a_id);
        let stale = track_target(&s, "inspect_artifact", &json!({}), &mut tracked, false).unwrap_err();
        assert_eq!(stale.code, ErrorCode::NoPermission);
        assert_eq!(stale.details.as_ref().and_then(|d| d.get("reason")).and_then(Value::as_str), Some("rea_target_closed"));
        assert!(stale.message.contains("a.bin"), "{}", stale.message);
        // A tool that names its own open path doesn't rely on the stale target.
        assert!(track_target(&s, "inspect_pe_resources", &json!({"path": b_path}), &mut tracked, false).is_ok());
        assert!(track_target(&s, "close_binary", &json!({}), &mut tracked, false).is_ok());
        assert!(tracked.open.is_empty());

        // JEB projects are tracked too.
        assert!(track_target(&s, "open_jeb_project", &json!({"path": b_path}), &mut tracked, false).is_ok());
        assert!(tracked.open.contains_key("jeb"));
        s.close_target(&b_id);
        let jeb_stale = track_target(&s, "list_jeb_units", &json!({}), &mut tracked, false).unwrap_err();
        assert_eq!(jeb_stale.details.as_ref().and_then(|d| d.get("reason")).and_then(Value::as_str), Some("rea_target_closed"));
        // A new server forgets the old targets.
        assert!(track_target(&s, "list_jeb_units", &json!({}), &mut tracked, true).is_ok());
        assert!(tracked.open.is_empty());

        // Rizin debug sessions are tracked and forgotten when closed.
        let a2 = s.add_target(Target::from_bytes(a_path.clone(), "a.bin".into(), b"MZ".to_vec()));
        assert!(track_target(&s, "start_rizin_debug_session", &json!({"path": a_path}), &mut tracked, false).is_ok());
        assert!(tracked.open.contains_key("rizin"));
        assert!(track_target(&s, "close_rizin_debug_session", &json!({}), &mut tracked, false).is_ok());
        assert!(!tracked.open.contains_key("rizin"));
        s.close_target(&a2);
    }

    #[test]
    fn setup_declaration_is_saved_and_a_second_setup_changes_nothing() {
        let mut s = crate::testing::session();
        let (plugin, path, changed) = declare(&mut s).unwrap();
        assert!(changed);
        assert_eq!(plugin, declaration());
        assert!(path.ends_with("config.toml"));
        let text = std::fs::read_to_string(&path).unwrap();
        assert!(text.contains("id = \"rea\"") && text.contains("--mcp"), "{text}");
        assert_eq!(s.settings.plugins.mcp.iter().filter(|p| p.id == PLUGIN_ID).count(), 1);
        let (_, _, changed_again) = declare(&mut s).unwrap();
        assert!(!changed_again, "a second setup keeps the same declaration");

        let st = status(&s);
        assert_eq!(st["declared"], true);
        assert_eq!(st["runs"], "rea --mcp");
        assert_eq!(st["cached_tools"], 0);
        assert_eq!(st["exposed_tools"], 0);
        assert_eq!(st["mode"], "deep");
        assert_eq!(st["usable"], false);

        // Cached tools are usable only once a start exposes them.
        write_cache(&declaration(), &s.config_dir());
        let cached = status(&s);
        assert_eq!(cached["cached_tools"], 2);
        assert_eq!(cached["exposed_tools"], 0);
        assert_eq!(cached["usable"], false);
    }
}
