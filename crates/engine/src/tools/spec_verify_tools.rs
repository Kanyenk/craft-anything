//! The spec verification tools: FunctionMatch compares an original program with its rebuild, and
//! the web replay tools record a walkthrough of the original site and compare a rebuilt run with
//! it. Each check is saved in `spec-checks.json` and can link the rules it verifies.
//!
//! FunctionMatch reuses the program loading and analysis of `program_facts_tools`.

use super::artifact_tools;
use super::native_common::{CtxControl, disasm_err};
use super::program_facts_tools::{DEFAULT_MATCH_BYTES, MAX_PROGRAM, analyse_side};
use crate::spec;
use crate::spec_checks::{self, SpecCheckKind};
use crate::tool::{Ctx, Effects, Requires, ToolOutput, ToolSpec, Toolset, parse_params, schema_of};
use crate::web_replay;
use craft_anything_analysis::function_match::{self, BodyStatus, MatchedPair};
use craft_anything_evidence::ToolError;
use schemars::JsonSchema;
use serde::Deserialize;
use serde_json::{Value, json};
use std::path::Path;

pub const SPEC_FUNCTION_MATCH_TOOL: &str = "core_spec_function_match";
pub const SPEC_WEB_RECORD_TOOL: &str = "core_spec_web_record";
pub const SPEC_WEB_REPLAY_TOOL: &str = "core_spec_web_replay";

pub fn specs() -> Vec<ToolSpec> {
    vec![
        ToolSpec {
            id: SPEC_FUNCTION_MATCH_TOOL,
            title: "Match functions against the original",
            summary: "FunctionMatch: compare the key functions of the original program (absolute path) with the rebuilt program (absolute path) using the built-in matcher. Reports a score (the share of the original's key functions paired with unchanged bodies), and gaps: functions changed in calls or strings, functions missing from the rebuild, extra functions, and ambiguous pairs. The result is saved in spec-checks.json and updates spec.md and claims.json; rule_ids links the rules this check verifies. Reads both programs, so Clean room refuses it.",
            beginner: "Compare the original program's functions with the rebuilt one and show what matches and what differs.",
            toolset: Toolset::Core,
            effects: Effects::WRITES_FILESYSTEM.union(Effects::CARRIES_TARGET_CONTENT),
            requires: Requires::Nothing,
            input_schema: schema_of::<FunctionMatchParams>,
            run: core_spec_function_match,
        },
        ToolSpec {
            id: SPEC_WEB_RECORD_TOOL,
            title: "Record a web replay scenario",
            summary: "Turn a web_walkthrough_record run on the original site into a replay recording. Give the actions (the same list run on the original), a scenario name and the walkthrough evidence; the run must have screenshot_each_step and a per-step DOM or accessibility capture. Each action must match the original run's recorded action parameters, and the recording keeps the evidence's scrubbed parameters (declared secrets stay redacted). Writes web-replay.json and the original's screenshots under web-replay/ in the project folder.",
            beginner: "Save a walk through the original website, with its screenshots and visible text, so it can be replayed on the rebuild.",
            toolset: Toolset::Core,
            effects: Effects::WRITES_FILESYSTEM,
            requires: Requires::Nothing,
            input_schema: schema_of::<WebRecordParams>,
            run: core_spec_web_record,
        },
        ToolSpec {
            id: SPEC_WEB_REPLAY_TOOL,
            title: "Replay a web scenario on the rebuild",
            summary: "Compare the saved web replay recording (the original run's actions, visible text and screenshots) with a web_walkthrough_record run of the same actions on the rebuilt site. The browser is driven by web_walkthrough_record in both runs; this tool only compares evidence and needs no browser. Each step compares its action's kind and parameters (a goto by URL path and query, since the origins differ), its screenshot pixel by pixel, its visible text and its URL; a difference or a failed step is reported with its step. A failed replay (extra or missing step, aborted run, changed environment, missing screenshot) never scores 100%. Run both walkthroughs in fresh browser profiles; a click waits up to half a second for a navigation to start and, when one starts, waits for the page to load before its capture. Saves the full report in web-replay-report.json, records the check with its counts in spec-checks.json and updates spec.md and claims.json; rule_ids links the rules this check verifies.",
            beginner: "Run the recorded walkthrough against the rebuilt site and show screen or text differences.",
            toolset: Toolset::Core,
            effects: Effects::WRITES_FILESYSTEM,
            requires: Requires::Nothing,
            input_schema: schema_of::<WebReplayParams>,
            run: core_spec_web_replay,
        },
    ]
}

#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct FunctionMatchParams {
    /// Build project folder (holding craft.json) or investigation project folder (holding
    /// project.toml). Default: the open project.
    #[serde(default)]
    pub project: Option<String>,
    /// Absolute path of the original program.
    pub original: String,
    /// Absolute path of the rebuilt program.
    pub rebuilt: String,
    /// Rule ids (fnd_N) this check verifies. Empty records the check without linking a rule.
    #[serde(default)]
    pub rule_ids: Vec<String>,
    /// Largest program read whole (default 512 MiB, at most 2 GiB).
    #[serde(default)]
    pub max_file_bytes: Option<u64>,
}

#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct WebRecordParams {
    /// Build project folder (holding craft.json) or investigation project folder (holding
    /// project.toml). Default: the open project.
    #[serde(default)]
    pub project: Option<String>,
    /// Name of the scenario, e.g. "home and about". Default: "scenario".
    #[serde(default)]
    pub scenario: Option<String>,
    /// The actions run on the original, in the same form as web_walkthrough_record's actions.
    pub actions: Vec<Value>,
    /// The web_walkthrough_record evidence of that original run.
    pub original: Value,
}

#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct WebReplayParams {
    /// Build project folder (holding craft.json) or investigation project folder (holding
    /// project.toml). Default: the open project.
    #[serde(default)]
    pub project: Option<String>,
    /// The web_walkthrough_record evidence of the rebuilt site, run with the recorded actions.
    pub built: Value,
    /// Rule ids (fnd_N) this check verifies. Empty records the check without linking a rule.
    #[serde(default)]
    pub rule_ids: Vec<String>,
    /// Per-channel difference that counts as a changed pixel (0..=255, default 0).
    #[serde(default)]
    pub tolerance: Option<u8>,
}

fn validate_rule_ids(project_root: &Path, wanted: Vec<String>) -> Result<Vec<String>, ToolError> {
    let doc = spec::compute_project(project_root)?;
    let mut out = Vec::new();
    for raw in wanted {
        let id = raw.trim().to_string();
        if id.is_empty() {
            continue;
        }
        if !doc.claims.iter().any(|c| c.id == id) {
            return Err(
                ToolError::invalid(format!("No rule {id} in the spec.")).with_remediation("Pass rule ids from claims.json, or call core_spec_write first.")
            );
        }
        if !out.contains(&id) {
            out.push(id);
        }
    }
    Ok(out)
}

fn written_value(written: &spec::SpecFiles) -> Value {
    json!({
        "spec_path": written.spec_path,
        "claims_path": written.claims_path,
        "rules": written.rules,
        "proved_rules": written.proved_rules,
        "assumptions": written.assumptions,
        "changed": written.changed,
    })
}

fn sync_after_check(project_root: &Path) -> Result<spec::SpecFiles, ToolError> {
    let doc = spec::compute_project(project_root)?;
    spec::write_files(project_root, &doc)
}

fn is_key(f: &function_match::FunctionRef) -> bool {
    f.size >= function_match::MIN_BODY_BYTES
}

fn core_spec_function_match(ctx: &mut Ctx<'_>, params: Value) -> Result<ToolOutput, ToolError> {
    let p: FunctionMatchParams = parse_params(params)?;
    let target = spec::resolve_target(ctx.session, p.project.as_deref())?.ok_or_else(spec::no_project)?;
    spec::ensure_project(&target.root)?;
    let max = p.max_file_bytes.unwrap_or(DEFAULT_MATCH_BYTES);
    if max > MAX_PROGRAM {
        return Err(ToolError::invalid(format!("max_file_bytes can be at most {MAX_PROGRAM}")));
    }
    let rule_ids = validate_rule_ids(&target.root, p.rule_ids)?;
    let (left_input, limg, lprog) = analyse_side(ctx, &p.original, max, "original")?;
    ctx.cancel.check()?;
    let (right_input, rimg, rprog) = analyse_side(ctx, &p.rebuilt, max, "rebuild")?;
    ctx.cancel.check()?;
    let result = function_match::match_programs((&limg, &lprog), (&rimg, &rprog), &CtxControl::of(ctx)).map_err(disasm_err)?;

    let key_total = lprog.functions.values().filter(|f| f.size() >= function_match::MIN_BODY_BYTES).count();
    let unchanged =
        |p: &MatchedPair| is_key(&p.left) && matches!(p.body, BodyStatus::Identical | BodyStatus::SameApartFromAddresses) && p.differences.is_empty();
    let key_unchanged = result.pairs.iter().filter(|p| unchanged(p)).count();
    let changed: Vec<&MatchedPair> = result.pairs.iter().filter(|p| is_key(&p.left) && !unchanged(p)).collect();
    let missing: Vec<&function_match::FunctionRef> = result.only_left.iter().filter(|f| is_key(f)).collect();
    let extra: Vec<&function_match::FunctionRef> = result.only_right.iter().filter(|f| is_key(f)).collect();
    let ambiguous: Vec<&function_match::AmbiguousGroup> = result.ambiguous.iter().filter(|g| g.left.iter().any(is_key)).collect();
    let score = if key_total == 0 { 0.0 } else { 100.0 * key_unchanged as f64 / key_total as f64 };
    let passed = key_total > 0 && key_unchanged == key_total;
    let summary = format!(
        "FunctionMatch: {key_unchanged} of {key_total} key function(s) match the original (score {score:.0}%); {} changed, {} missing, {} added, {} ambiguous group(s).",
        changed.len(),
        missing.len(),
        extra.len(),
        ambiguous.len()
    );
    let changed_rows: Vec<Value> = changed
        .iter()
        .take(50)
        .map(|p| {
            json!({
                "original": p.left,
                "rebuilt": p.right,
                "method": p.method,
                "confidence": p.confidence,
                "body": p.body,
                "renamed": p.renamed,
                "differences": p.differences,
            })
        })
        .collect();
    let details = json!({
        "original": {"path": left_input.path, "sha256": left_input.subject.sha256, "processor": lprog.mode.name()},
        "rebuilt": {"path": right_input.path, "sha256": right_input.subject.sha256, "processor": rprog.mode.name()},
        "score": score,
        "counts": {
            "original_functions": lprog.functions.len(),
            "rebuilt_functions": rprog.functions.len(),
            "key_functions": key_total,
            "key_matched": result.pairs.iter().filter(|p| is_key(&p.left)).count(),
            "key_unchanged": key_unchanged,
            "key_changed": changed.len(),
            "key_missing": missing.len(),
            "key_extra": extra.len(),
            "pairs": result.pairs.len(),
            "ambiguous_groups": result.ambiguous.len(),
        },
        "gaps": {
            "changed": changed_rows,
            "missing": missing.iter().take(50).collect::<Vec<_>>(),
            "extra": extra.iter().take(50).collect::<Vec<_>>(),
            "ambiguous": ambiguous.iter().take(50).map(|g| json!({"method": g.method, "original": g.left, "rebuilt": g.right})).collect::<Vec<_>>(),
        },
    });
    let check = spec_checks::record(&target.root, SpecCheckKind::FunctionMatch, passed, Some(score), summary, rule_ids, details)?;
    let written = sync_after_check(&target.root)?;
    Ok(ToolOutput::Value(json!({"check": check, "spec": written_value(&written)})))
}

fn core_spec_web_record(ctx: &mut Ctx<'_>, params: Value) -> Result<ToolOutput, ToolError> {
    let p: WebRecordParams = parse_params(params)?;
    let target = spec::resolve_target(ctx.session, p.project.as_deref())?.ok_or_else(spec::no_project)?;
    spec::ensure_project(&target.root)?;
    let ev = artifact_tools::resolve_evidence_input(ctx, &p.original, &["web_walkthrough_record"])?;
    let scenario = p.scenario.unwrap_or_else(|| "scenario".into());
    let recording = web_replay::record(&target.root, &scenario, &p.actions, &ev.result)?;
    let path = web_replay::save_recording(&target.root, &recording)?;
    Ok(ToolOutput::Value(json!({
        "recording_path": path,
        "scenario": recording.scenario,
        "steps": recording.steps.len(),
    })))
}

fn core_spec_web_replay(ctx: &mut Ctx<'_>, params: Value) -> Result<ToolOutput, ToolError> {
    let p: WebReplayParams = parse_params(params)?;
    let target = spec::resolve_target(ctx.session, p.project.as_deref())?.ok_or_else(spec::no_project)?;
    spec::ensure_project(&target.root)?;
    let rule_ids = validate_rule_ids(&target.root, p.rule_ids)?;
    let recording = web_replay::load_recording(&target.root)?;
    let ev = artifact_tools::resolve_evidence_input(ctx, &p.built, &["web_walkthrough_record"])?;
    let report = web_replay::compare(&target.root, &recording, &ev.result, p.tolerance.unwrap_or(0))?;
    // Write the full report first, so a saved check never points to a missing or stale report.
    let report_path = web_replay::write_report(&target.root, &report)?;
    let passed = report.get("passed").and_then(Value::as_bool).unwrap_or(false);
    let score = report.get("score").and_then(Value::as_f64);
    let summary = report.get("summary").and_then(Value::as_str).unwrap_or("Web replay finished.").to_string();
    let check = spec_checks::record(&target.root, SpecCheckKind::WebReplay, passed, score, summary, rule_ids, web_replay::check_details(&report))?;
    let written = sync_after_check(&target.root)?;
    Ok(ToolOutput::Value(json!({"check": check, "report_path": report_path, "report": report, "spec": written_value(&written)})))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::project::{Project, Purpose};
    use crate::tools::spec_tools::test_support::import_rea;
    use crate::tools::spec_tools::{READINESS_SHOW_TOOL, SPEC_WRITE_TOOL};
    use crate::workspace::{TargetRef, Workspace};
    use crate::{CallOptions, Caller, Engine};
    use craft_anything_evidence::{Confidence, Environment, ErrorCode, EvidenceBuilder, Subject};
    use serde_json::json;

    fn call(e: &Engine, id: &str, p: Value) -> Value {
        e.call(id, p, CallOptions::new(Caller::Cli)).unwrap().to_json()
    }

    fn open_workspace_project(ws: &Workspace) -> (Engine, Project) {
        let project = Project::create(&ws.investigation_dir(), "Probe", Purpose::default()).unwrap();
        let mut session = crate::testing::session();
        session.open_project(project.clone()).unwrap();
        (Engine::new(session), project)
    }

    fn add_rule_evidence(e: &Engine, project: &Project) -> String {
        let ev = EvidenceBuilder::new(
            "inspect_pe_imports",
            Subject { kind: "native".into(), sha256: None, name: Some("target.exe".into()) },
            Environment::builtin(true),
        )
        .summary("Evidence for the rule.")
        .confidence(Confidence::Derived)
        .build()
        .unwrap();
        let id = ev.id.clone();
        project.store_evidence(&ev).unwrap();
        e.session().record(ev).unwrap();
        id
    }

    fn synthetic_step(step_id: &str, kind: &str, fields: Value, png: &[u8], html: &str, url: &str) -> Value {
        use crate::tools::web_common;
        let shot = web_common::png_artifact(png).unwrap();
        let mut params = fields.as_object().cloned().unwrap_or_default();
        params.insert("kind".into(), json!(kind));
        json!({
            "index": 0,
            "step_id": step_id,
            "action": kind,
            "action_params": Value::Object(params),
            "status": "ok",
            "url": url,
            "screenshot": shot,
            "artifacts": {"dom": {"state": "captured", "text": html}}
        })
    }

    fn goto_step(step_id: &str, png: &[u8], html: &str, origin: &str) -> Value {
        let url = format!("{origin}/");
        synthetic_step(step_id, "goto", json!({"url": url}), png, html, &url)
    }

    fn synthetic_walkthrough_run(steps: Vec<Value>, environment: Value, aborted: Option<&str>) -> Value {
        use craft_anything_evidence::{Environment, EvidenceBuilder, Subject};
        let url = steps.first().and_then(|s| s.get("url")).and_then(Value::as_str).unwrap_or("http://original.test/").to_string();
        let mut result = json!({
            "start_url": url,
            "action_count": steps.len(),
            "aborted": aborted,
            "steps": steps,
        });
        if !environment.is_null() {
            result["environment"] = environment;
        }
        let ev = EvidenceBuilder::new("web_walkthrough_record", Subject { kind: "website".into(), sha256: None, name: Some(url) }, Environment::builtin(true))
            .result(result)
            .summary("Ran the scripted scenario.")
            .build()
            .unwrap();
        serde_json::to_value(ev).unwrap()
    }

    fn synthetic_walkthrough(png: &[u8], html: &str, url: &str) -> Value {
        let origin = url.trim_end_matches('/');
        synthetic_walkthrough_run(vec![goto_step("home", png, html, origin)], Value::Null, None)
    }

    fn gap_kinds(response: &Value) -> Vec<String> {
        response["result"]["report"]["gaps"].as_array().into_iter().flatten().filter_map(|g| g["kind"].as_str().map(String::from)).collect()
    }

    fn tiny_png(rgba: [u8; 4]) -> Vec<u8> {
        use crate::tools::web_common;
        web_common::encode_png(&web_common::Image { width: 2, height: 2, rgba: rgba.repeat(4) }).unwrap()
    }

    #[test]
    fn web_replay_detects_a_screen_difference_and_text_gaps() {
        let dir = tempfile::tempdir().unwrap();
        let ws = Workspace::create(dir.path(), "Probe", "Recreate a site", TargetRef::None).unwrap();
        let (e, project) = open_workspace_project(&ws);
        let evidence_id = add_rule_evidence(&e, &project);
        call(&e, "core_finding_record", json!({"statement": "The page says welcome.", "evidence_ids": [evidence_id], "confidence": "derived"}));
        let actions = json!([{"step_id": "home", "kind": "goto", "url": "http://original.test/"}]);
        let same = tiny_png([250, 250, 250, 255]);
        let html = "<h1>Welcome</h1><p>Original text</p>";
        let original = synthetic_walkthrough(&same, html, "http://original.test/");
        let recorded = call(&e, SPEC_WEB_RECORD_TOOL, json!({"scenario": "home", "actions": actions, "original": original}));
        assert_eq!(recorded["result"]["steps"], 1, "{recorded}");
        assert_eq!(recorded["result"]["scenario"], "home");
        assert!(project.root.join(crate::web_replay::WEB_REPLAY_FILE).is_file());
        assert!(project.root.join("web-replay/step-1.png").is_file());

        // The rebuilt site serving the same screen and text matches on another origin.
        let built = synthetic_walkthrough(&same, html, "http://built.test/");
        let ok = call(&e, SPEC_WEB_REPLAY_TOOL, json!({"built": built, "rule_ids": ["fnd_1"]}));
        assert_eq!(ok["result"]["check"]["kind"], "web_replay", "{ok}");
        assert_eq!(ok["result"]["check"]["passed"], true, "{ok}");
        assert_eq!(ok["result"]["check"]["score"], 100.0, "{ok}");
        assert!(project.root.join(crate::web_replay::WEB_REPLAY_REPORT_FILE).is_file());
        let doc: Value = serde_json::from_slice(&std::fs::read(project.root.join(spec::CLAIMS_FILE)).unwrap()).unwrap();
        assert_eq!(doc["claims"][0]["verification"], "verified", "{doc}");
        assert_eq!(doc["claims"][0]["spec_checks"][0]["kind"], "web_replay", "{doc}");
        assert_eq!(doc["claims"][0]["spec_checks"][0]["score"], 100.0, "{doc}");
        let checks: Value = serde_json::from_slice(&std::fs::read(project.root.join(spec_checks::SPEC_CHECKS_FILE)).unwrap()).unwrap();
        let row = checks["checks"].as_array().and_then(|a| a.last()).expect("a saved check");
        assert_eq!(row["details"]["report"], "web-replay-report.json", "{row}");
        assert_eq!(row["details"]["counts"]["steps"], 1, "{row}");
        assert!(row["details"].get("steps").is_none(), "the full report is kept only in web-replay-report.json: {row}");

        // A different screen and different text are reported with their step and gap kinds.
        let other = tiny_png([10, 20, 30, 255]);
        let changed = synthetic_walkthrough(&other, "<h1>Welcome</h1><p>Rebuilt text</p>", "http://built.test/");
        let failed = call(&e, SPEC_WEB_REPLAY_TOOL, json!({"built": changed, "rule_ids": ["fnd_1"]}));
        assert_eq!(failed["result"]["check"]["passed"], false, "{failed}");
        let report = &failed["result"]["report"];
        assert_eq!(report["counts"]["screen_changed"], 1, "{report}");
        assert_eq!(report["counts"]["text_changed"], 1, "{report}");
        assert_eq!(report["steps"][0]["screen_same"], false, "{report}");
        assert_eq!(report["steps"][0]["screen"]["identical"], false, "{report}");
        assert!(report["steps"][0]["screen"]["differing_pixels"].as_u64().unwrap() > 0, "{report}");
        let gaps = report["gaps"].as_array().unwrap();
        assert!(gaps.iter().any(|g| g["kind"] == "screen_changed" && g["difference_fraction"].as_f64().unwrap() > 0.0), "{report}");
        let text_gap = gaps.iter().find(|g| g["kind"] == "text_changed").expect("a text gap");
        assert_eq!(text_gap["missing"], json!(["Original text"]), "{report}");
        assert_eq!(text_gap["unexpected"], json!(["Rebuilt text"]), "{report}");
        let saved: Value = serde_json::from_slice(&std::fs::read(project.root.join(crate::web_replay::WEB_REPLAY_REPORT_FILE)).unwrap()).unwrap();
        assert_eq!(saved["passed"], false);
        assert_eq!(saved["steps"][0]["action_same"], true, "{saved}");
        assert_eq!(saved["steps"][0]["action_params_same"], true, "{saved}");
        let doc: Value = serde_json::from_slice(&std::fs::read(project.root.join(spec::CLAIMS_FILE)).unwrap()).unwrap();
        assert_eq!(doc["claims"][0]["verification"], "gap", "{doc}");
        // The failed check is cited with its id and score in claims.json and spec.md.
        let cited = &doc["claims"][0]["spec_checks"][0];
        assert_eq!(cited["kind"], "web_replay", "{doc}");
        assert_eq!(cited["passed"], false, "{doc}");
        assert_eq!(cited["score"], 0.0, "{doc}");
        let id = cited["id"].as_str().expect("the failed check has an id");
        let md = std::fs::read_to_string(project.root.join(spec::SPEC_FILE)).unwrap();
        assert!(md.contains(&format!("- Spec check: `{id}` (web_replay, failed, score 0%)")), "{md}");

        // A failed or incomplete original run cannot be recorded and leaves no recording behind.
        let aborted = synthetic_walkthrough_run(vec![goto_step("home", &same, html, "http://original.test")], Value::Null, Some("step 1 failed"));
        let err = e.call(SPEC_WEB_RECORD_TOOL, json!({"actions": actions, "original": aborted}), CallOptions::new(Caller::Cli)).unwrap_err();
        assert_eq!(err.code, ErrorCode::BadInput);
        assert!(project.root.join(crate::web_replay::WEB_REPLAY_FILE).is_file(), "the old recording stays");

        // A rebuilt run that was aborted fails even when the steps that ran look the same.
        let aborted_built = synthetic_walkthrough_run(vec![goto_step("home", &same, html, "http://built.test")], Value::Null, Some("step 2 failed"));
        let stopped = call(&e, SPEC_WEB_REPLAY_TOOL, json!({"built": aborted_built, "rule_ids": ["fnd_1"]}));
        assert_eq!(stopped["result"]["check"]["passed"], false, "{stopped}");
        assert!(stopped["result"]["check"]["score"].as_f64().unwrap() < 100.0, "a failed replay never scores 100%: {stopped}");
        assert!(stopped["result"]["report"]["gaps"].as_array().unwrap().iter().any(|g| g["kind"] == "aborted"), "{stopped}");
        let doc: Value = serde_json::from_slice(&std::fs::read(project.root.join(spec::CLAIMS_FILE)).unwrap()).unwrap();
        assert_eq!(doc["claims"][0]["verification"], "gap", "{doc}");
    }

    #[test]
    fn web_replay_reports_environment_url_action_and_step_gaps() {
        let dir = tempfile::tempdir().unwrap();
        let ws = Workspace::create(dir.path(), "Probe", "Recreate a site", TargetRef::None).unwrap();
        let (e, project) = open_workspace_project(&ws);
        let evidence_id = add_rule_evidence(&e, &project);
        call(&e, "core_finding_record", json!({"statement": "The page says welcome.", "evidence_ids": [evidence_id], "confidence": "derived"}));
        let actions = json!([
            {"step_id": "home", "kind": "goto", "url": "http://original.test/"},
            {"step_id": "go", "kind": "click", "selector": "#go"},
            {"step_id": "name", "kind": "fill", "selector": "#name", "value": "Ada"},
        ]);
        let same = tiny_png([250, 250, 250, 255]);
        let env = json!({"requested": {"width": 800, "height": 600}, "settings": {"viewport": "applied"}});
        let original = synthetic_walkthrough_run(
            vec![
                goto_step("home", &same, "<h1>Home</h1>", "http://original.test"),
                synthetic_step("go", "click", json!({"selector": "#go"}), &same, "<h1>Next</h1>", "http://original.test/next"),
                synthetic_step("name", "fill", json!({"selector": "#name", "value": "Ada"}), &same, "<h1>Hello</h1>", "http://original.test/next"),
            ],
            env.clone(),
            None,
        );
        let recorded = call(&e, SPEC_WEB_RECORD_TOOL, json!({"scenario": "walk", "actions": actions, "original": original}));
        assert_eq!(recorded["result"]["steps"], 3, "{recorded}");

        // The same actions, texts and screens on the rebuilt origin pass; a `goto` URL compares by path.
        let steps = |env: Value| {
            synthetic_walkthrough_run(
                vec![
                    goto_step("home", &same, "<h1>Home</h1>", "http://built.test"),
                    synthetic_step("go", "click", json!({"selector": "#go"}), &same, "<h1>Next</h1>", "http://built.test/next"),
                    synthetic_step("name", "fill", json!({"selector": "#name", "value": "Ada"}), &same, "<h1>Hello</h1>", "http://built.test/next"),
                ],
                env,
                None,
            )
        };
        let ok = call(&e, SPEC_WEB_REPLAY_TOOL, json!({"built": steps(env.clone()), "rule_ids": ["fnd_1"]}));
        assert_eq!(ok["result"]["check"]["passed"], true, "{ok}");
        assert_eq!(ok["result"]["report"]["steps"][0]["action_params_same"], true, "{ok}");
        assert_eq!(ok["result"]["report"]["steps"][2]["action_params_same"], true, "{ok}");

        // A different browser environment is a gap.
        let changed_env = json!({"requested": {"width": 1024, "height": 600}, "settings": {"viewport": "applied"}});
        let env_gap = call(&e, SPEC_WEB_REPLAY_TOOL, json!({"built": steps(changed_env)}));
        assert_eq!(env_gap["result"]["check"]["passed"], false, "{env_gap}");
        assert!(env_gap["result"]["check"]["score"].as_f64().unwrap() < 100.0, "{env_gap}");
        assert_eq!(env_gap["result"]["report"]["counts"]["environment_same"], false, "{env_gap}");
        assert!(gap_kinds(&env_gap).contains(&"environment_changed".to_string()), "{env_gap}");

        // A changed URL path, a changed action kind, changed action parameters and a missing action
        // description each get their own gap on the right step.
        let with_step = |index: usize, change: fn(&mut Value)| {
            let mut s = vec![
                goto_step("home", &same, "<h1>Home</h1>", "http://built.test"),
                synthetic_step("go", "click", json!({"selector": "#go"}), &same, "<h1>Next</h1>", "http://built.test/next"),
                synthetic_step("name", "fill", json!({"selector": "#name", "value": "Ada"}), &same, "<h1>Hello</h1>", "http://built.test/next"),
            ];
            change(&mut s[index]);
            synthetic_walkthrough_run(s, env.clone(), None)
        };
        let url_gap = call(&e, SPEC_WEB_REPLAY_TOOL, json!({"built": with_step(1, |s| s["url"] = json!("http://built.test/other"))}));
        assert_eq!(url_gap["result"]["report"]["gaps"][0]["kind"], "url_changed", "{url_gap}");
        assert_eq!(url_gap["result"]["report"]["gaps"][0]["step"], 2, "{url_gap}");
        let kind_gap = call(
            &e,
            SPEC_WEB_REPLAY_TOOL,
            json!({"built": with_step(1, |s| {
                s["action"] = json!("press");
                s["action_params"] = json!({"kind": "press", "selector": "#go", "key": "Enter"});
            })}),
        );
        assert_eq!(kind_gap["result"]["report"]["gaps"][0]["kind"], "action_changed", "{kind_gap}");
        assert_eq!(kind_gap["result"]["report"]["steps"][1]["action_same"], false, "{kind_gap}");
        let params_gap = call(&e, SPEC_WEB_REPLAY_TOOL, json!({"built": with_step(2, |s| s["action_params"]["value"] = json!("Grace"))}));
        assert_eq!(params_gap["result"]["report"]["gaps"][0]["kind"], "action_params_changed", "{params_gap}");
        assert_eq!(params_gap["result"]["report"]["gaps"][0]["step"], 3, "{params_gap}");
        assert_eq!(params_gap["result"]["report"]["counts"]["action_params_changed"], 1, "{params_gap}");
        assert_eq!(params_gap["result"]["report"]["steps"][2]["action_params_same"], false, "{params_gap}");
        let missing = call(
            &e,
            SPEC_WEB_REPLAY_TOOL,
            json!({"built": with_step(0, |s| {
                if let Some(obj) = s.as_object_mut() {
                    obj.remove("action_params");
                }
            })}),
        );
        assert_eq!(missing["result"]["report"]["gaps"][0]["kind"], "action_params_missing", "{missing}");

        // A goto to another path is a changed action parameter too.
        let goto_gap = call(&e, SPEC_WEB_REPLAY_TOOL, json!({"built": with_step(0, |s| s["action_params"]["url"] = json!("http://built.test/elsewhere"))}));
        assert_eq!(goto_gap["result"]["report"]["gaps"][0]["kind"], "action_params_changed", "{goto_gap}");
        assert_eq!(goto_gap["result"]["report"]["gaps"][0]["step"], 1, "{goto_gap}");

        // A missing step and an extra step are gaps as well.
        let short = synthetic_walkthrough_run(
            vec![
                goto_step("home", &same, "<h1>Home</h1>", "http://built.test"),
                synthetic_step("go", "click", json!({"selector": "#go"}), &same, "<h1>Next</h1>", "http://built.test/next"),
            ],
            env.clone(),
            None,
        );
        let missing_step = call(&e, SPEC_WEB_REPLAY_TOOL, json!({"built": short}));
        assert_eq!(missing_step["result"]["report"]["gaps"][0]["kind"], "missing_step", "{missing_step}");
        assert_eq!(missing_step["result"]["report"]["gaps"][0]["step"], 3, "{missing_step}");
        assert_eq!(missing_step["result"]["report"]["counts"]["failed_steps"], 1, "{missing_step}");
        let long = synthetic_walkthrough_run(
            vec![
                goto_step("home", &same, "<h1>Home</h1>", "http://built.test"),
                synthetic_step("go", "click", json!({"selector": "#go"}), &same, "<h1>Next</h1>", "http://built.test/next"),
                synthetic_step("name", "fill", json!({"selector": "#name", "value": "Ada"}), &same, "<h1>Hello</h1>", "http://built.test/next"),
                synthetic_step("more", "wait", json!({"ms": 10}), &same, "<h1>Hello</h1>", "http://built.test/next"),
            ],
            env.clone(),
            None,
        );
        let extra = call(&e, SPEC_WEB_REPLAY_TOOL, json!({"built": long}));
        assert_eq!(extra["result"]["report"]["counts"]["extra_steps"], 1, "{extra}");
        assert_eq!(extra["result"]["report"]["gaps"].as_array().unwrap().iter().filter(|g| g["kind"] == "extra_step").count(), 1, "{extra}");
        assert_eq!(extra["result"]["check"]["passed"], false, "{extra}");
        assert!(extra["result"]["check"]["score"].as_f64().unwrap() < 100.0, "{extra}");
    }

    #[test]
    fn web_replay_record_checks_action_parameters_and_stores_redacted_parameters() {
        let dir = tempfile::tempdir().unwrap();
        let ws = Workspace::create(dir.path(), "Probe", "Recreate a site", TargetRef::None).unwrap();
        let (e, project) = open_workspace_project(&ws);
        let same = tiny_png([250, 250, 250, 255]);
        let actions = json!([
            {"step_id": "home", "kind": "goto", "url": "http://original.test/"},
            {"step_id": "fill", "kind": "fill", "selector": "#name", "value": "Ada"},
        ]);
        // The original walkthrough declared "Ada" a secret, so its evidence carries the redaction mark.
        let original = synthetic_walkthrough_run(
            vec![
                goto_step("home", &same, "<h1>Home</h1>", "http://original.test"),
                synthetic_step("fill", "fill", json!({"selector": "#name", "value": "«redacted»"}), &same, "<h1>Hello</h1>", "http://original.test/"),
            ],
            Value::Null,
            None,
        );
        let recorded = call(&e, SPEC_WEB_RECORD_TOOL, json!({"scenario": "form", "actions": actions, "original": original}));
        assert_eq!(recorded["result"]["steps"], 2, "{recorded}");
        let saved = std::fs::read_to_string(project.root.join(crate::web_replay::WEB_REPLAY_FILE)).unwrap();
        assert!(!saved.contains("Ada"), "the declared secret is not stored in the recording: {saved}");
        assert!(saved.contains("«redacted»"), "{saved}");
        let doc: Value = serde_json::from_str(&saved).unwrap();
        assert_eq!(doc["steps"][1]["action"], json!({"kind": "fill", "selector": "#name", "value": "«redacted»", "step_id": "fill"}), "{doc}");

        // The caller's actions must match the original run's recorded parameters: a different
        // selector is refused with its step number and leaves the saved recording in place.
        let mut wrong = actions.clone();
        wrong[1]["selector"] = json!("#other");
        let err = e.call(SPEC_WEB_RECORD_TOOL, json!({"scenario": "form", "actions": wrong, "original": original}), CallOptions::new(Caller::Cli)).unwrap_err();
        assert_eq!(err.code, ErrorCode::BadInput);
        assert!(err.message.contains("Step 2") && err.message.contains("parameters"), "{}", err.message);
        assert_eq!(std::fs::read_to_string(project.root.join(crate::web_replay::WEB_REPLAY_FILE)).unwrap(), saved);
        // An original run without action parameters for a step is refused too.
        let mut no_params_step =
            synthetic_step("fill", "fill", json!({"selector": "#name", "value": "«redacted»"}), &same, "<h1>Hello</h1>", "http://original.test/");
        no_params_step.as_object_mut().unwrap().remove("action_params");
        let no_params = synthetic_walkthrough_run(vec![goto_step("home", &same, "<h1>Home</h1>", "http://original.test"), no_params_step], Value::Null, None);
        let err =
            e.call(SPEC_WEB_RECORD_TOOL, json!({"scenario": "form", "actions": actions, "original": no_params}), CallOptions::new(Caller::Cli)).unwrap_err();
        assert!(err.message.contains("Step 2") && err.message.contains("no action parameters"), "{}", err.message);

        // Replaying with the rebuilt run redacting the value (a declared secret there) matches.
        let redacted_built = synthetic_walkthrough_run(
            vec![
                goto_step("home", &same, "<h1>Home</h1>", "http://built.test"),
                synthetic_step("fill", "fill", json!({"selector": "#name", "value": "«redacted»"}), &same, "<h1>Hello</h1>", "http://built.test/"),
            ],
            Value::Null,
            None,
        );
        let ok = call(&e, SPEC_WEB_REPLAY_TOOL, json!({"built": redacted_built}));
        assert_eq!(ok["result"]["check"]["passed"], true, "{ok}");
        assert_eq!(ok["result"]["report"]["steps"][1]["action_params_same"], true, "{ok}");
        // A plain rebuilt value with the same selector is a changed parameter, and the report's
        // expected value stays redacted.
        let plain_built = synthetic_walkthrough_run(
            vec![
                goto_step("home", &same, "<h1>Home</h1>", "http://built.test"),
                synthetic_step("fill", "fill", json!({"selector": "#name", "value": "Grace"}), &same, "<h1>Hello</h1>", "http://built.test/"),
            ],
            Value::Null,
            None,
        );
        let gap = call(&e, SPEC_WEB_REPLAY_TOOL, json!({"built": plain_built}));
        assert_eq!(gap["result"]["report"]["gaps"][0]["kind"], "action_params_changed", "{gap}");
        assert_eq!(gap["result"]["report"]["gaps"][0]["expected"]["value"], "«redacted»", "{gap}");
        assert!(!gap.to_string().contains("Ada"), "the secret stays out of the report: {gap}");

        // A recorded plain value matches when the rebuilt run redacted it (its own declared secret).
        let plain_original = synthetic_walkthrough_run(
            vec![
                goto_step("home", &same, "<h1>Home</h1>", "http://original.test"),
                synthetic_step("fill", "fill", json!({"selector": "#name", "value": "Ada"}), &same, "<h1>Hello</h1>", "http://original.test/"),
            ],
            Value::Null,
            None,
        );
        let ok_record = call(&e, SPEC_WEB_RECORD_TOOL, json!({"scenario": "form", "actions": actions, "original": plain_original}));
        assert_eq!(ok_record["result"]["steps"], 2, "{ok_record}");
        let redacted_match = call(&e, SPEC_WEB_REPLAY_TOOL, json!({"built": redacted_built}));
        assert_eq!(redacted_match["result"]["check"]["passed"], true, "{redacted_match}");
    }

    /// The branches meet on one open project and session: a REA finding proves a rule, a web
    /// replay verifies it, pseudo-C exports to a folder, and an OpenAPI client exports and reads
    /// back. The Clean room table keeps the target-touching tools behind Deep mode.
    #[test]
    fn branch_seams_share_one_project_from_rea_to_replay_pseudocode_and_api_client() {
        let dir = tempfile::tempdir().unwrap();
        let ws = Workspace::create(dir.path(), "Probe", "Recreate the program and its site", TargetRef::None).unwrap();
        let (e, project) = open_workspace_project(&ws);

        // REA evidence leads to a proved rule written by core_spec_write.
        let evidence_id = import_rea(&e, &dir);
        call(&e, "core_finding_record", json!({"statement": "The program imports CreateFileW.", "evidence_ids": [evidence_id], "confidence": "derived"}));
        let written = call(&e, SPEC_WRITE_TOOL, json!({}));
        assert_eq!(written["result"]["proved_rules"], 1, "{written}");
        assert!(project.root.join(spec::SPEC_FILE).is_file());

        // Web replay links a passing rebuilt walkthrough to the same rule and keeps its report.
        let png = tiny_png([250, 250, 250, 255]);
        let html = "<h1>Welcome</h1><p>Original text</p>";
        let actions = json!([{"step_id": "home", "kind": "goto", "url": "http://original.test/"}]);
        let original = synthetic_walkthrough(&png, html, "http://original.test/");
        let recorded = call(&e, SPEC_WEB_RECORD_TOOL, json!({"scenario": "seam", "actions": actions, "original": original}));
        assert_eq!(recorded["result"]["steps"], 1, "{recorded}");
        let built = synthetic_walkthrough(&png, html, "http://built.test/");
        let replayed = call(&e, SPEC_WEB_REPLAY_TOOL, json!({"built": built, "rule_ids": ["fnd_1"]}));
        assert_eq!(replayed["result"]["check"]["passed"], true, "{replayed}");
        assert_eq!(replayed["result"]["check"]["rule_ids"], json!(["fnd_1"]), "{replayed}");
        assert!(project.root.join(crate::web_replay::WEB_REPLAY_REPORT_FILE).is_file());
        let doc: Value = serde_json::from_slice(&std::fs::read(project.root.join(spec::CLAIMS_FILE)).unwrap()).unwrap();
        assert_eq!(doc["claims"][0]["verification"], "verified", "{doc}");
        assert_eq!(doc["claims"][0]["spec_checks"][0]["kind"], "web_replay", "{doc}");

        // Pseudo-C from the session ledger writes to a folder with its header and whole text.
        let code = "int seam(void) {\n    return 7;\n}";
        let ev = EvidenceBuilder::new(
            "native_function_pseudocode",
            Subject { kind: "native".into(), sha256: None, name: Some("seam.exe".into()) },
            Environment::builtin(true),
        )
        .summary("Pseudo-C for the seam test.")
        .result(json!({"function": "seam", "entry": "0x1000", "engine": "zword", "pseudo_code": code}))
        .build()
        .unwrap();
        let pseudo_id = ev.id.clone();
        e.session().record(ev).unwrap();
        let pseudo_dir = project.root.join("pseudo-c");
        let exported = call(&e, "native_pseudocode_export", json!({"evidence_id": pseudo_id, "folder": pseudo_dir}));
        assert_eq!(exported["result"]["count"], 1, "{exported}");
        let file = exported["result"]["written"][0]["path"].as_str().expect("the written file path");
        assert!(std::path::Path::new(file).ends_with("1000_seam.c"), "{exported}");
        let text = std::fs::read_to_string(file).unwrap();
        assert!(
            text.contains("// Function: seam") && text.contains("// Address: 0x1000") && text.contains("// Engine: zword") && text.contains(code),
            "{text}"
        );

        // An OpenAPI description exports a typed client that reads back with no missing file.
        let openapi = dir.path().join("openapi.json");
        std::fs::write(
            &openapi,
            serde_json::to_vec(&json!({
                "openapi": "3.0.3",
                "info": {"title": "Seam API", "version": "1"},
                "paths": {"/ping": {"get": {"responses": {"200": {"description": "ok"}}}}}
            }))
            .unwrap(),
        )
        .unwrap();
        let client_dir = dir.path().join("api-client");
        let exported = call(&e, "web_api_client_export", json!({"path": openapi, "output_directory": client_dir}));
        assert_eq!(exported["result"]["source_format"], "openapi", "{exported}");
        assert_eq!(exported["result"]["operations_total"], 1, "{exported}");
        assert!(client_dir.join("clients/api/client.py").is_file(), "{exported}");
        assert!(client_dir.join("manifest.json").is_file(), "{exported}");
        let shown = call(&e, "web_api_client_show", json!({"output_directory": client_dir}));
        assert_eq!(shown["result"]["source_format"], "openapi", "{shown}");
        assert_eq!(shown["result"]["operations_total"], 1, "{shown}");
        assert_eq!(shown["result"]["missing_files"], json!([]), "{shown}");

        // The Clean room table keeps pseudo-C export and web replay checks, and refuses the rest.
        assert!(crate::clean_room::allows("native_pseudocode_export"));
        assert!(crate::clean_room::allows("core_spec_web_record"));
        assert!(crate::clean_room::allows("core_spec_web_replay"));
        assert!(!crate::clean_room::allows("web_api_client_export"));
        assert!(!crate::clean_room::allows("core_spec_function_match"));
    }

    #[test]
    fn function_match_scores_key_functions_and_sets_rule_verification() {
        use craft_anything_testkit::program_facts as pf;
        use craft_anything_testkit::temp_file;
        let dir = tempfile::tempdir().unwrap();
        let ws = Workspace::create(dir.path(), "Probe", "Study a program", TargetRef::None).unwrap();
        let (e, project) = open_workspace_project(&ws);
        let evidence_id = import_rea(&e, &dir);
        call(&e, "core_finding_record", json!({"statement": "The program imports CreateFileW.", "evidence_ids": [evidence_id], "confidence": "derived"}));
        call(&e, SPEC_WRITE_TOOL, json!({}));

        // The rebuild keeps one function, changes another and drops a third.
        let original = pf::elf_with_functions(&[("kept", pf::plain_body(1)), ("edited", pf::plain_body(2)), ("removed", pf::plain_body(3))]);
        let rebuilt = pf::elf_with_functions(&[("kept", pf::plain_body(1)), ("edited", pf::plain_body(9))]);
        let lp = temp_file("original.elf", &original);
        let rp = temp_file("rebuilt.elf", &rebuilt);
        let v = call(&e, SPEC_FUNCTION_MATCH_TOOL, json!({"original": lp, "rebuilt": rp, "rule_ids": ["fnd_1"]}));
        assert_eq!(v["result"]["check"]["kind"], "function_match", "{v}");
        assert_eq!(v["result"]["check"]["passed"], false, "{v}");
        assert_eq!(v["result"]["check"]["rule_ids"], json!(["fnd_1"]));
        let score = v["result"]["check"]["score"].as_f64().unwrap();
        assert!(score > 0.0 && score < 100.0, "{v}");
        let details = &v["result"]["check"]["details"];
        assert_eq!(details["gaps"]["changed"].as_array().map(Vec::len), Some(1), "{details}");
        assert_eq!(details["gaps"]["changed"][0]["original"]["name"], "edited", "{details}");
        assert_eq!(details["gaps"]["changed"][0]["body"], "changed", "{details}");
        assert_eq!(details["gaps"]["missing"][0]["name"], "removed", "{details}");
        assert!(project.root.join(spec_checks::SPEC_CHECKS_FILE).is_file());
        let doc: Value = serde_json::from_slice(&std::fs::read(project.root.join(spec::CLAIMS_FILE)).unwrap()).unwrap();
        assert_eq!(doc["claims"][0]["verification"], "gap", "{doc}");
        let md = std::fs::read_to_string(project.root.join(spec::SPEC_FILE)).unwrap();
        assert!(md.contains("Verification: **gap**"), "{md}");

        // Matching the original with itself verifies the linked rule and the output report shows it.
        let clean = call(&e, SPEC_FUNCTION_MATCH_TOOL, json!({"original": lp, "rebuilt": lp, "rule_ids": ["fnd_1"]}));
        assert_eq!(clean["result"]["check"]["passed"], true, "{clean}");
        assert_eq!(clean["result"]["check"]["score"], 100.0, "{clean}");
        let doc: Value = serde_json::from_slice(&std::fs::read(project.root.join(spec::CLAIMS_FILE)).unwrap()).unwrap();
        assert_eq!(doc["claims"][0]["verification"], "verified", "{doc}");
        assert_eq!(doc["claims"][0]["spec_checks"][0]["id"], "sc_2", "the rule cites the latest check: {doc}");
        assert_eq!(doc["claims"][0]["spec_checks"][0]["kind"], "function_match", "{doc}");
        assert_eq!(doc["claims"][0]["spec_checks"][0]["passed"], true, "{doc}");
        assert_eq!(doc["claims"][0]["spec_checks"][0]["score"], 100.0, "{doc}");
        let sheet = call(&e, READINESS_SHOW_TOOL, json!({}));
        assert_eq!(sheet["result"]["rules"]["verified"], 1, "the sheet counts a rule verified by a spec check: {sheet}");
        assert_eq!(sheet["result"]["claims"][0]["spec_checks"][0]["id"], "sc_2", "{sheet}");
        let md = std::fs::read_to_string(project.root.join(spec::SPEC_FILE)).unwrap();
        let origin = format!("rea (REA `ev_{}`, Ghidra)", "1".repeat(64));
        assert!(md.contains("Verification: **verified**"), "{md}");
        assert!(md.contains("- Spec check: `sc_2` (function_match, passed, score 100%): FunctionMatch: 3 of 3 key function(s) match the original"), "{md}");
        assert!(md.contains(&format!("Evidence origin: {origin}")), "{md}");
        let report = call(&e, "core_report_write", json!({}));
        let text = report["result"]["report"].as_str().unwrap();
        assert!(text.contains("## Spec rule status"), "{text}");
        assert!(text.contains(&format!("- **verified** `fnd_1` — The program imports CreateFileW. — evidence: {origin}")), "{text}");
        assert!(text.contains(" — spec check: sc_2 (function_match, passed, score 100%)"), "{text}");
        let html = call(&e, "core_report_write", json!({"format": "html"}));
        let html = html["result"]["report"].as_str().unwrap();
        assert!(html.contains("Spec rule status"));
        assert!(html.contains("spec check: sc_2 (function_match, passed, score 100%)"), "{html}");

        // Unknown rules are refused before any check is saved.
        let err = e.call(SPEC_FUNCTION_MATCH_TOOL, json!({"original": lp, "rebuilt": rp, "rule_ids": ["fnd_9"]}), CallOptions::new(Caller::Cli)).unwrap_err();
        assert_eq!(err.code, ErrorCode::BadInput);
        let checks: spec_checks::SpecChecksDoc = serde_json::from_slice(&std::fs::read(project.root.join(spec_checks::SPEC_CHECKS_FILE)).unwrap()).unwrap();
        assert_eq!(checks.checks.len(), 2, "the refused call added no check");
    }
}
