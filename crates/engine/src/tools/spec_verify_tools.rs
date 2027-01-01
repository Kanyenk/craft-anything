//! The spec verification tools: the web replay tools record a walkthrough of the original site
//! and compare a rebuilt run with it. Each check is saved in `spec-checks.json` and can link the
//! rules it verifies.

use super::artifact_tools;
use crate::spec;
use crate::spec_checks::{self, SpecCheckKind};
use crate::tool::{Ctx, Effects, Requires, ToolOutput, ToolSpec, Toolset, parse_params, schema_of};
use crate::web_replay;
use craft_anything_evidence::ToolError;
use schemars::JsonSchema;
use serde::Deserialize;
use serde_json::{Value, json};
use std::path::Path;

pub const SPEC_WEB_RECORD_TOOL: &str = "core_spec_web_record";
pub const SPEC_WEB_REPLAY_TOOL: &str = "core_spec_web_replay";

pub fn specs() -> Vec<ToolSpec> {
    vec![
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
}
