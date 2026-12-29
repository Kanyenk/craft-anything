//! The spec and preparation tools: write `spec.md` / `claims.json`, link a rule to its build
//! check, show the preparation sheet, record a person's decision to force a blocked build and
//! remove that decision. FunctionMatch and web replay live in `spec_verify_tools`.

use crate::readiness::{self, DECISION_FILE, ReadinessSheet};
use crate::spec;
use crate::tool::{Ctx, Effects, Requires, ToolOutput, ToolSpec, Toolset, parse_params, schema_of};
use crate::workspace::Workspace;
use craft_anything_evidence::{ErrorCode, ToolError};
use schemars::JsonSchema;
use serde::Deserialize;
use serde_json::{Value, json};

pub const SPEC_WRITE_TOOL: &str = "core_spec_write";
pub const SPEC_RULE_CHECK_TOOL: &str = "core_spec_rule_check";
pub const READINESS_SHOW_TOOL: &str = "core_readiness_show";
pub const READINESS_FORCE_TOOL: &str = "core_readiness_force";
pub const READINESS_UNFORCE_TOOL: &str = "core_readiness_unforce";

pub fn specs() -> Vec<ToolSpec> {
    vec![
        ToolSpec {
            id: SPEC_WRITE_TOOL,
            title: "Write the spec",
            summary: "Regenerate spec.md and claims.json in the project folder from the investigation's findings and their evidence. Each rule keeps its status (proved or assumption), proof with origin (Craft Anything or REA), confidence, limits and check. Readiness and the builder brief use the same rules.",
            beginner: "Write down what we know and the proof, in a page the builder can follow.",
            toolset: Toolset::Core,
            effects: Effects::WRITES_FILESYSTEM.union(Effects::IDEMPOTENT),
            requires: Requires::Nothing,
            input_schema: schema_of::<ProjectParams>,
            run: core_spec_write,
        },
        ToolSpec {
            id: SPEC_RULE_CHECK_TOOL,
            title: "Link a rule to a build check",
            summary: "Record the build check that verified a rule. Give the rule id (fnd_N), and the check's number from rebuild_check or its id (build, web-visual) for its latest check; the check's real result and round are kept from the build's manifest. spec.md, claims.json and the builder brief show it, and the readiness sheet counts verified rules. A later check that failed or is gone no longer counts.",
            beginner: "Link a rule from the study sheet to the build check that proved it holds.",
            toolset: Toolset::Core,
            effects: Effects::WRITES_FILESYSTEM,
            requires: Requires::Nothing,
            input_schema: schema_of::<RuleCheckParams>,
            run: core_spec_rule_check,
        },
        ToolSpec {
            id: READINESS_SHOW_TOOL,
            title: "Show the preparation sheet",
            summary: "The study preparation sheet before a build: three states (ready, ready_with_assumptions, blocked), counts of rules, assumptions and open questions, each rule with its proof (Craft Anything or REA), confidence and limits, hypotheses, and any forced decision. A build on a target needs at least one proved rule and no open high or critical question unless the person forces it. Refreshes spec.md and claims.json when the project exists, so the sheet and the spec agree.",
            beginner: "See whether the study is ready to build, and what is still missing or assumed.",
            toolset: Toolset::Core,
            effects: Effects::WRITES_FILESYSTEM.union(Effects::IDEMPOTENT),
            requires: Requires::Nothing,
            input_schema: schema_of::<ProjectParams>,
            run: core_readiness_show,
        },
        ToolSpec {
            id: READINESS_FORCE_TOOL,
            title: "Force a blocked build",
            summary: "Record the person's decision to build even though the preparation sheet is blocked, with the reason. A coding agent cannot call this. The decision is saved in the project folder and names the investigation revision and sheet digest it covers; a later change to findings, evidence, questions or hypotheses needs a new decision.",
            beginner: "Say that the build may start even though the study is not ready, and why.",
            toolset: Toolset::Core,
            effects: Effects::WRITES_FILESYSTEM,
            requires: Requires::Nothing,
            input_schema: schema_of::<ForceParams>,
            run: core_readiness_force,
        },
        ToolSpec {
            id: READINESS_UNFORCE_TOOL,
            title: "Remove a forced decision",
            summary: "Remove the forced decision saved for a project (active or expired), so a blocked preparation sheet needs a new person's decision. A coding agent cannot call this. The removal is kept in the decision history.",
            beginner: "Take back the decision to build before the study was ready.",
            toolset: Toolset::Core,
            effects: Effects::WRITES_FILESYSTEM,
            requires: Requires::Nothing,
            input_schema: schema_of::<ProjectParams>,
            run: core_readiness_unforce,
        },
    ]
}

#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct ProjectParams {
    /// Build project folder (holding craft.json) or investigation project folder (holding
    /// project.toml). Default: the open project.
    #[serde(default)]
    pub project: Option<String>,
}

#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct ForceParams {
    /// Build project folder (holding craft.json) or investigation project folder (holding
    /// project.toml). Default: the open project.
    #[serde(default)]
    pub project: Option<String>,
    /// Why the build may start before the sheet is ready.
    pub reason: String,
}

#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct RuleCheckParams {
    /// Build project folder (holding craft.json) or investigation project folder (holding
    /// project.toml). Default: the open project.
    #[serde(default)]
    pub project: Option<String>,
    /// The rule (finding) id from claims.json or the preparation sheet, e.g. fnd_1.
    pub rule_id: String,
    /// The build check's number (from rebuild_check or the feed), or its id (build, web-visual)
    /// for its latest check.
    pub check: String,
    /// What the check proved about the rule, in a few words.
    #[serde(default)]
    pub note: Option<String>,
}

fn caller_name(caller: crate::Caller) -> &'static str {
    match caller {
        crate::Caller::Ui => "ui",
        crate::Caller::Cli => "cli",
        crate::Caller::Mcp => "mcp",
        crate::Caller::Agent => "agent",
    }
}

fn core_spec_write(ctx: &mut Ctx<'_>, params: Value) -> Result<ToolOutput, ToolError> {
    let p: ProjectParams = parse_params(params)?;
    let target = spec::resolve_target(ctx.session, p.project.as_deref())?.ok_or_else(spec::no_project)?;
    // A workspace's investigation project may not exist before its first run; create it in the
    // normal layout so the spec has its place. Always compute from the project's own files.
    spec::ensure_project(&target.root)?;
    let doc = spec::compute_project(&target.root)?;
    let written = spec::write_files(&target.root, &doc)?;
    Ok(ToolOutput::Value(serde_json::to_value(written).map_err(|e| ToolError::internal(e.to_string()))?))
}

fn core_spec_rule_check(ctx: &mut Ctx<'_>, params: Value) -> Result<ToolOutput, ToolError> {
    let p: RuleCheckParams = parse_params(params)?;
    let target = spec::resolve_target(ctx.session, p.project.as_deref())?.ok_or_else(spec::no_project)?;
    let Some(workspace) = target.workspace else {
        return Err(ToolError::invalid("A rule check needs a build project folder (holding craft.json).")
            .with_remediation("Pass the build folder, or the investigation.cany folder inside one."));
    };
    let rule_id = p.rule_id.trim().to_string();
    let doc = spec::compute_project(&target.root)?;
    if !doc.claims.iter().any(|c| c.id == rule_id) {
        return Err(
            ToolError::invalid(format!("No rule {rule_id} in the spec.")).with_remediation("Call core_spec_write first, and pass a rule id from claims.json.")
        );
    }
    let ws = Workspace::open(&workspace.root).unwrap_or(workspace);
    let checks = &ws.manifest.checks;
    if checks.is_empty() {
        return Err(ToolError::invalid("No build check is recorded yet, so there is nothing to link the rule to.")
            .with_remediation("Run rebuild_check during the build, or wait for the build's check round."));
    }
    let wanted = p.check.trim();
    let found = match wanted.parse::<u32>() {
        Ok(number) => checks.iter().find(|c| c.shown_number() == number),
        Err(_) => checks.iter().rev().find(|c| c.check == wanted),
    };
    let Some(result) = found else {
        let available: Vec<String> = checks.iter().rev().take(6).map(|c| format!("{} ({}, round {})", c.shown_number(), c.check, c.round)).collect();
        return Err(ToolError::invalid(format!("No build check matches \"{wanted}\"."))
            .with_remediation(format!("Use a check number or id from the build: {}.", available.join(", "))));
    };
    let (_, date, time) = crate::journal::now_utc();
    let check = spec::ClaimCheck {
        id: result.check.clone(),
        number: result.shown_number(),
        round: result.round,
        passed: result.passed && !result.skipped && result.claims.iter().all(|c| c.passed),
        at: format!("{date}T{time}Z"),
        note: p.note.map(|n| n.trim().to_string()).filter(|n| !n.is_empty()),
    };
    let entry = spec::RuleCheckEntry { rule_id, check };
    spec::save_rule_check(&target.root, entry.clone())?;
    let written = spec::sync_workspace_of(&ws)?.ok_or_else(|| ToolError::internal("the study project could not be written"))?;
    Ok(ToolOutput::Value(json!({
        "rule_id": entry.rule_id,
        "check": entry.check,
        "rules": written.rules,
        "proved_rules": written.proved_rules,
        "changed": written.changed,
    })))
}

fn core_readiness_show(ctx: &mut Ctx<'_>, params: Value) -> Result<ToolOutput, ToolError> {
    let p: ProjectParams = parse_params(params)?;
    let sheet = match spec::resolve_target(ctx.session, p.project.as_deref())? {
        Some(target) => {
            // The sheet and the spec files must tell the same story: refresh the files first
            // when the project exists (a workspace's missing project is not created here).
            spec::sync_project(&target.root)?;
            readiness::evaluate_project_with_workspace(&target.root, target.workspace.as_ref())?
        }
        None => readiness::evaluate_session(ctx.session)?,
    };
    Ok(ToolOutput::Value(sheet_value(&sheet)?))
}

fn core_readiness_force(ctx: &mut Ctx<'_>, params: Value) -> Result<ToolOutput, ToolError> {
    let p: ForceParams = parse_params(params)?;
    // Coding agents reach our tools through the bundled MCP server (`Caller::Mcp`) or as a
    // started CLI (`Caller::Agent`): neither may force a build. Only a person in the app or CLI.
    if matches!(ctx.caller, crate::Caller::Agent | crate::Caller::Mcp) {
        return Err(ToolError::new(ErrorCode::ConsentRequired, "A coding agent cannot force a blocked build.").with_remediation(
            "Ask the person to force it themselves in the app or with core_readiness_force in the CLI, or record the missing proof and write the spec.",
        ));
    }
    let target = spec::resolve_target(ctx.session, p.project.as_deref())?.ok_or_else(spec::no_project)?;
    let workspace = match target.workspace {
        Some(ws) => Some(ws),
        None => spec::workspace_of_project(&target.root),
    };
    let sheet = readiness::force_project(&target.root, workspace.as_ref(), &p.reason, caller_name(ctx.caller))?;
    let mut out = sheet_value(&sheet)?;
    if let Value::Object(m) = &mut out {
        m.insert("decision_file".into(), json!(target.root.join(DECISION_FILE).display().to_string()));
    }
    Ok(ToolOutput::Value(out))
}

fn core_readiness_unforce(ctx: &mut Ctx<'_>, params: Value) -> Result<ToolOutput, ToolError> {
    let p: ProjectParams = parse_params(params)?;
    if matches!(ctx.caller, crate::Caller::Agent | crate::Caller::Mcp) {
        return Err(ToolError::new(ErrorCode::ConsentRequired, "A coding agent cannot remove a forced build decision.").with_remediation(
            "Ask the person to remove it themselves in the app or with core_readiness_unforce in the CLI, or record the missing proof and write the spec.",
        ));
    }
    let target = spec::resolve_target(ctx.session, p.project.as_deref())?.ok_or_else(spec::no_project)?;
    let workspace = match target.workspace {
        Some(ws) => Some(ws),
        None => spec::workspace_of_project(&target.root),
    };
    let sheet = readiness::revoke_project(&target.root, workspace.as_ref(), caller_name(ctx.caller))?;
    let mut out = sheet_value(&sheet)?;
    if let Value::Object(m) = &mut out {
        m.insert("decision_file".into(), json!(target.root.join(DECISION_FILE).display().to_string()));
    }
    Ok(ToolOutput::Value(out))
}

fn sheet_value(sheet: &ReadinessSheet) -> Result<Value, ToolError> {
    serde_json::to_value(sheet).map_err(|e| ToolError::internal(e.to_string()))
}

/// Helpers shared by the spec tool tests in this module and in `spec_verify_tools`.
#[cfg(test)]
pub(crate) mod test_support {
    use crate::project::{Project, Purpose};
    use crate::workspace::Workspace;
    use crate::{CallOptions, Caller, Engine};
    use serde_json::{Value, json};

    pub(crate) fn call(e: &Engine, id: &str, p: Value) -> Value {
        e.call(id, p, CallOptions::new(Caller::Cli)).unwrap().to_json()
    }

    fn sample_bundle() -> Value {
        let rea_evidence = format!("ev_{}", "11".repeat(32));
        json!({
            "evidence_format": 2,
            "artifacts": [], "providers": [], "environments": [], "scenarios": [], "captures": [], "unknowns": [],
            "records": [{
                "evidence_id": rea_evidence,
                "evidence_format": 2,
                "subject": {"identity": {"kind": "file", "sha256": "a".repeat(64), "format": "pe"}, "name": "target.exe"},
                "provider": {"id": "ghidra", "name": "Ghidra", "version": "11.4"},
                "analysis_profile": null, "predicate_type": "rea.analysis",
                "operation": "inspect_pe_imports", "parameters": {},
                "raw_result": {"raw": true},
                "normalized_result": {"imports": [{"name": "CreateFileW"}]},
                "confidence": "observed", "authority": "shipped-artifact",
                "environment": {"id": "win", "platform": "windows", "architecture": "x86_64", "isolation": "none"},
                "limitations": ["imports may be bound at load"],
                "relationship_coverage": null, "locations": [], "evidence_links": []
            }]
        })
    }

    pub(crate) fn import_rea(e: &Engine, dir: &tempfile::TempDir) -> String {
        let path = dir.path().join("bundle.json");
        std::fs::write(&path, serde_json::to_vec(&sample_bundle()).unwrap()).unwrap();
        let out = call(e, "rea_bundle_import", json!({"path": path}));
        assert_eq!(out["result"]["imported"], 1, "{out}");
        e.session().ledger().next().map(|x| x.id.clone()).unwrap_or_default()
    }

    pub(crate) fn open_workspace_project(ws: &Workspace) -> (Engine, Project) {
        let project = Project::create(&ws.investigation_dir(), "Probe", Purpose::default()).unwrap();
        let mut session = crate::testing::session();
        session.open_project(project.clone()).unwrap();
        (Engine::new(session), project)
    }
}

#[cfg(test)]
mod tests {
    use super::test_support::{call, import_rea, open_workspace_project};
    use super::*;
    use crate::project::{Project, Purpose};
    use crate::workspace::{CheckResult, Claim as BuildClaim, TargetRef};
    use crate::{CallOptions, Caller, Engine};
    use craft_anything_evidence::{Confidence, EvidenceBuilder, Subject};
    use serde_json::json;

    #[test]
    fn spec_and_claims_carry_a_rea_proof_and_refresh_when_findings_change() {
        let dir = tempfile::tempdir().unwrap();
        let ws = Workspace::create(dir.path(), "Probe", "Study a program", TargetRef::None).unwrap();
        let (e, project) = open_workspace_project(&ws);
        let evidence_id = import_rea(&e, &dir);
        assert!(evidence_id.starts_with("ev_"));
        call(&e, "core_finding_record", json!({"statement": "The program imports CreateFileW.", "evidence_ids": [evidence_id], "confidence": "derived"}));
        // Recording a finding refreshes the files without a separate call.
        let spec_path = project.root.join(spec::SPEC_FILE);
        let claims_path = project.root.join(spec::CLAIMS_FILE);
        assert!(spec_path.is_file() && claims_path.is_file());
        let doc: Value = serde_json::from_slice(&std::fs::read(&claims_path).unwrap()).unwrap();
        assert_eq!(doc["version"], 1);
        assert_eq!(doc["claims"][0]["status"], "proved");
        assert_eq!(doc["claims"][0]["confidence"], "derived");
        assert_eq!(doc["claims"][0]["check"], Value::Null);
        assert_eq!(doc["claims"][0]["proof"][0]["origin"], "rea");
        assert_eq!(doc["claims"][0]["proof"][0]["evidence_id"], evidence_id);
        assert_eq!(doc["claims"][0]["proof"][0]["rea"]["evidence_id"], format!("ev_{}", "11".repeat(32)));
        assert_eq!(doc["claims"][0]["proof"][0]["rea"]["provider"], "Ghidra");
        assert_eq!(doc["claims"][0]["proof"][0]["rea"]["original_confidence"], "observed");
        assert_eq!(doc["claims"][0]["proof"][0]["limitations"], json!(["imports may be bound at load"]));
        assert_eq!(doc["limits"], json!(["imports may be bound at load"]));
        assert_eq!(doc["generated_from"]["proved_rules"], 1);
        let md = std::fs::read_to_string(&spec_path).unwrap();
        assert!(md.contains("The program imports CreateFileW."), "{md}");
        assert!(md.contains("**proved**"), "{md}");
        assert!(md.contains("REA"));
        assert!(md.contains("Ghidra"));
        assert!(md.contains("imports may be bound at load"), "{md}");
        assert!(md.contains("Check: none yet"), "{md}");

        let written = call(&e, SPEC_WRITE_TOOL, json!({}));
        assert_eq!(written["result"]["proved_rules"], 1, "{written}");
        assert_eq!(written["result"]["changed"], false, "files were already current");

        // An inferred finding is an assumption, and the files follow the edit.
        call(
            &e,
            "core_finding_edit",
            json!({"finding_id": "fnd_1", "statement": "The program imports CreateFileW.", "evidence_ids": [evidence_id], "confidence": "inferred"}),
        );
        let doc: Value = serde_json::from_slice(&std::fs::read(&claims_path).unwrap()).unwrap();
        assert_eq!(doc["claims"][0]["status"], "assumption");
        assert_eq!(doc["generated_from"]["proved_rules"], 0);
        let md = std::fs::read_to_string(&spec_path).unwrap();
        assert!(md.contains("**assumption**"), "{md}");
    }

    #[test]
    fn removing_the_evidence_blocks_the_sheet_and_a_traced_decision_unblocks_it() {
        let dir = tempfile::tempdir().unwrap();
        let target = dir.path().join("target.bin");
        std::fs::write(&target, b"MZ").unwrap();
        let ws = Workspace::create(&dir.path().join("projects"), "Probe", "Study a program", TargetRef::Local { path: target }).unwrap();
        let (e, project) = open_workspace_project(&ws);
        let evidence_id = import_rea(&e, &dir);
        call(&e, "core_finding_record", json!({"statement": "The program imports CreateFileW.", "evidence_ids": [evidence_id], "confidence": "derived"}));
        call(&e, SPEC_WRITE_TOOL, json!({}));

        let sheet = call(&e, READINESS_SHOW_TOOL, json!({}));
        assert_eq!(sheet["result"]["state"], "ready", "{sheet}");
        assert_eq!(sheet["result"]["can_build"], true);
        assert_eq!(sheet["result"]["forced"], false);
        assert_eq!(sheet["result"]["has_target"], true);
        assert_eq!(sheet["result"]["target_label"], "target.bin");
        assert_eq!(sheet["result"]["rules"]["proved"], 1);
        assert_eq!(sheet["result"]["claims"][0]["status"], "proved");

        // Removing the evidence record makes the proof unavailable: zero proved rules, blocked.
        let ev_path = project.root.join("evidence").join(&evidence_id[3..5]).join(format!("{evidence_id}.json"));
        std::fs::remove_file(&ev_path).unwrap();
        let spec_path = project.root.join(spec::SPEC_FILE);
        let claims_path = project.root.join(spec::CLAIMS_FILE);
        // The files still hold the old proof until the project is read again.
        let stale: Value = serde_json::from_slice(&std::fs::read(&claims_path).unwrap()).unwrap();
        assert_eq!(stale["claims"][0]["status"], "proved");
        // Writing the spec reads the project store, not the session ledger that still holds the
        // evidence in memory: the claim falls back to an assumption in both files.
        let written = call(&e, SPEC_WRITE_TOOL, json!({}));
        assert_eq!(written["result"]["proved_rules"], 0, "{written}");
        let doc: Value = serde_json::from_slice(&std::fs::read(&claims_path).unwrap()).unwrap();
        assert_eq!(doc["claims"][0]["status"], "assumption");
        assert_eq!(doc["claims"][0]["proof"][0]["available"], false);
        assert_eq!(doc["generated_from"]["proved_rules"], 0);
        let md = std::fs::read_to_string(&spec_path).unwrap();
        assert!(md.contains("**assumption**"), "{md}");
        let sheet = call(&e, READINESS_SHOW_TOOL, json!({}));
        assert_eq!(sheet["result"]["state"], "blocked", "{sheet}");
        assert_eq!(sheet["result"]["can_build"], false);
        assert_eq!(sheet["result"]["blocked_by"], json!(["no_proved_rule"]));
        assert_eq!(sheet["result"]["rules"]["proved"], 0);
        assert_eq!(sheet["result"]["rules"]["assumptions"], 1);
        assert_eq!(sheet["result"]["claims"][0]["status"], "assumption");
        assert_eq!(sheet["result"]["claims"][0]["proof"][0]["available"], false);
        assert!(sheet["result"]["reasons"][0].as_str().is_some_and(|r| r.contains("No rule is proved")));

        // A coding agent cannot force it: neither a started CLI nor an MCP client (the bundled
        // MCP server is how builder agents call our tools).
        for caller in [Caller::Agent, Caller::Mcp] {
            let err = e.call(READINESS_FORCE_TOOL, json!({"reason": "ship it"}), CallOptions::new(caller)).unwrap_err();
            assert_eq!(err.code, ErrorCode::ConsentRequired, "{caller:?}: {err:?}");
            assert!(!project.root.join(DECISION_FILE).exists());
        }

        // The person can, with a reason; the decision names the sheet digest and revision.
        let forced = call(&e, READINESS_FORCE_TOOL, json!({"reason": "Accept the risk for a prototype"}));
        assert_eq!(forced["result"]["forced"], true, "{forced}");
        assert_eq!(forced["result"]["state"], "blocked");
        assert_eq!(forced["result"]["can_build"], true);
        assert_eq!(forced["result"]["decision"]["reason"], "Accept the risk for a prototype");
        assert_eq!(forced["result"]["decision"]["by"], "cli");
        assert_eq!(forced["result"]["decision"]["sheet_sha256"], forced["result"]["sheet_sha256"]);
        assert_eq!(forced["result"]["decision"]["investigation_revision"], forced["result"]["investigation_revision"]);
        let decision_file = project.root.join(DECISION_FILE);
        assert!(decision_file.is_file());
        assert_eq!(forced["result"]["decision_file"], decision_file.display().to_string());
        let saved: Value = serde_json::from_slice(&std::fs::read(&decision_file).unwrap()).unwrap();
        assert_eq!(saved["decision"], "force");
        assert_eq!(saved["reason"], "Accept the risk for a prototype");

        // A later change (a new high question) invalidates the decision.
        call(&e, "core_unknown_add", json!({"question": "Does the file format change at runtime?", "severity": "high"}));
        let stale = call(&e, READINESS_SHOW_TOOL, json!({}));
        assert_eq!(stale["result"]["state"], "blocked", "{stale}");
        assert_eq!(stale["result"]["blocked_by"], json!(["no_proved_rule", "open_high_unknown"]));
        assert_eq!(stale["result"]["forced"], false);
        assert_eq!(stale["result"]["decision_stale"], true);
        assert_eq!(stale["result"]["can_build"], false);

        let forced_again = call(&e, READINESS_FORCE_TOOL, json!({"reason": "Prototype with a known open question"}));
        assert_eq!(forced_again["result"]["forced"], true, "{forced_again}");
        assert_eq!(forced_again["result"]["can_build"], true);
        assert_eq!(forced_again["result"]["decision"]["reason"], "Prototype with a known open question");
    }

    #[test]
    fn targetless_projects_and_open_high_questions_take_the_right_state() {
        let dir = tempfile::tempdir().unwrap();
        // A standalone project has no target: an inferred finding is an assumption, not a block.
        let project = Project::create(&dir.path().join("solo.cany"), "Solo", Purpose::default()).unwrap();
        let ev = EvidenceBuilder::new(
            "inspect_pe_imports",
            Subject { kind: "native".into(), sha256: None, name: Some("target.exe".into()) },
            craft_anything_evidence::Environment::builtin(true),
        )
        .summary("Imports listed.")
        .confidence(Confidence::Derived)
        .build()
        .unwrap();
        project.store_evidence(&ev).unwrap();
        let mut session = crate::testing::session();
        session.open_project(project.clone()).unwrap();
        let e = Engine::new(session);
        call(&e, "core_finding_record", json!({"statement": "The program imports CreateFileW.", "evidence_ids": [ev.id]}));
        let sheet = call(&e, READINESS_SHOW_TOOL, json!({}));
        assert_eq!(sheet["result"]["has_target"], false, "{sheet}");
        assert_eq!(sheet["result"]["state"], "ready_with_assumptions", "{sheet}");
        assert_eq!(sheet["result"]["can_build"], true);
        assert_eq!(sheet["result"]["rules"]["assumptions"], 1);
        call(
            &e,
            "core_finding_edit",
            json!({"finding_id": "fnd_1", "statement": "The program imports CreateFileW.", "evidence_ids": [ev.id], "confidence": "derived"}),
        );
        let sheet = call(&e, READINESS_SHOW_TOOL, json!({}));
        assert_eq!(sheet["result"]["state"], "ready", "{sheet}");

        // With a target: a proved rule and no high question is ready; a high question blocks until resolved.
        let target = dir.path().join("target.bin");
        std::fs::write(&target, b"MZ").unwrap();
        let ws = Workspace::create(&dir.path().join("projects"), "Probe", "Study a program", TargetRef::Local { path: target }).unwrap();
        let (e, ws_project) = open_workspace_project(&ws);
        ws_project.store_evidence(&ev).unwrap();
        call(&e, "core_finding_record", json!({"statement": "The program imports CreateFileW.", "evidence_ids": [ev.id], "confidence": "derived"}));
        let sheet = call(&e, READINESS_SHOW_TOOL, json!({"project": ws.root}));
        assert_eq!(sheet["result"]["state"], "ready", "{sheet}");
        let added = call(&e, "core_unknown_add", json!({"question": "Is the checksum table generated at run time?", "severity": "high"}));
        let unknown_id = added["result"]["id"].as_str().unwrap().to_string();
        let blocked = call(&e, READINESS_SHOW_TOOL, json!({}));
        assert_eq!(blocked["result"]["state"], "blocked", "{blocked}");
        assert_eq!(blocked["result"]["can_build"], false);
        assert_eq!(blocked["result"]["blocked_by"], json!(["open_high_unknown"]));
        assert_eq!(blocked["result"]["unknown_counts"]["blocking"], 1);
        let evaluated = readiness::evaluate_workspace(&Workspace::open(&ws.root).unwrap()).unwrap();
        let err = readiness::blocked_error(&evaluated);
        assert_eq!(err.code, ErrorCode::ConsentRequired);
        assert_eq!(err.details.as_ref().and_then(|d| d.get("reason")).and_then(Value::as_str), Some("preparation_blocked"));
        assert!(err.remediation.is_some());
        call(
            &e,
            "core_unknown_edit",
            json!({"unknown_id": unknown_id, "based_on_revision": 1, "status": "resolved", "resolution": "The table is constant.", "evidence_for": [ev.id]}),
        );
        let resolved = call(&e, READINESS_SHOW_TOOL, json!({}));
        assert_eq!(resolved["result"]["state"], "ready", "{resolved}");

        // An active hypothesis is an assumption to flag, not a block.
        let hypothesis = call(&e, "core_hypothesis_record", json!({"claim": "The table is generated at startup."}));
        assert_eq!(hypothesis["result"]["hypothesis_id"], "hyp_1", "{hypothesis}");
        let with_hypothesis = call(&e, READINESS_SHOW_TOOL, json!({}));
        assert_eq!(with_hypothesis["result"]["state"], "ready_with_assumptions", "{with_hypothesis}");
        assert_eq!(with_hypothesis["result"]["hypotheses"][0]["status"], "testing");
        // A critical unknown blocks the target build.
        call(&e, "core_unknown_add", json!({"question": "Does the key change per launch?", "severity": "critical"}));
        let critical = call(&e, READINESS_SHOW_TOOL, json!({}));
        assert_eq!(critical["result"]["state"], "blocked", "{critical}");
        assert_eq!(critical["result"]["can_build"], false);
        assert_eq!(critical["result"]["blocked_by"], json!(["open_high_unknown"]));
        assert_eq!(critical["result"]["unknown_counts"]["blocking"], 1);

        // A website target is a non-empty target too: no proved rule blocks it.
        let web =
            Workspace::create(&dir.path().join("projects"), "Site", "Recreate this site", TargetRef::Website { url: "https://example.com".into() }).unwrap();
        let web_sheet = readiness::evaluate_workspace(&web).unwrap();
        assert_eq!(web_sheet.state, readiness::ReadinessState::Blocked);
        assert_eq!(web_sheet.blocked_by, vec!["no_proved_rule"]);
        assert!(!web_sheet.can_build);
    }

    #[test]
    fn spec_and_force_need_a_project_or_a_known_folder() {
        let dir = tempfile::tempdir().unwrap();
        let e = Engine::new(crate::testing::session());
        let err = e.call(SPEC_WRITE_TOOL, json!({}), CallOptions::new(Caller::Cli)).unwrap_err();
        assert_eq!(err.code, ErrorCode::BadInput);
        let err = e.call(READINESS_FORCE_TOOL, json!({"reason": "because"}), CallOptions::new(Caller::Cli)).unwrap_err();
        assert_eq!(err.code, ErrorCode::BadInput);
        // Without a project, the sheet is the session's empty state: ready, nothing to build.
        let sheet = call(&e, READINESS_SHOW_TOOL, json!({}));
        assert_eq!(sheet["result"]["state"], "ready", "{sheet}");
        assert_eq!(sheet["result"]["has_target"], false);

        // A build folder whose investigation project does not exist yet: blocked, and forcing
        // creates the project and the decision in it.
        let target = dir.path().join("target.bin");
        std::fs::write(&target, b"MZ").unwrap();
        let ws = Workspace::create(&dir.path().join("projects"), "Probe", "Study a program", TargetRef::Local { path: target }).unwrap();
        let blocked = call(&e, READINESS_SHOW_TOOL, json!({"project": ws.root}));
        assert_eq!(blocked["result"]["state"], "blocked", "{blocked}");
        assert_eq!(blocked["result"]["blocked_by"], json!(["no_proved_rule"]));
        assert_eq!(blocked["result"]["investigation_revision"], 0);
        let written = call(&e, SPEC_WRITE_TOOL, json!({"project": ws.root}));
        assert_eq!(written["result"]["rules"], 0, "{written}");
        assert!(ws.investigation_dir().join("project.toml").is_file());
        assert!(ws.investigation_dir().join(spec::SPEC_FILE).is_file());
        assert!(ws.investigation_dir().join(spec::CLAIMS_FILE).is_file());
        let err = e.call(READINESS_FORCE_TOOL, json!({"project": ws.root, "reason": "   "}), CallOptions::new(Caller::Cli)).unwrap_err();
        assert_eq!(err.code, ErrorCode::BadInput);
        let forced = call(&e, READINESS_FORCE_TOOL, json!({"project": ws.root, "reason": "First look only"}));
        assert_eq!(forced["result"]["forced"], true, "{forced}");
        assert!(ws.investigation_dir().join(DECISION_FILE).is_file());
        let sheet = readiness::evaluate_workspace(&Workspace::open(&ws.root).unwrap()).unwrap();
        assert_eq!(sheet.state, readiness::ReadinessState::Blocked);
        assert!(sheet.forced && sheet.can_build);

        // A blocked reason can't be forced when the sheet is not blocked, and leaves no project behind.
        let ok_ws = Workspace::create(&dir.path().join("projects"), "Clean", "A notes app", TargetRef::None).unwrap();
        let err = e.call(READINESS_FORCE_TOOL, json!({"project": ok_ws.root, "reason": "why not"}), CallOptions::new(Caller::Cli)).unwrap_err();
        assert_eq!(err.code, ErrorCode::BadInput);
        assert!(err.message.contains("nothing to force"), "{}", err.message);
        assert!(!ok_ws.investigation_dir().exists(), "a refused force creates nothing");
    }

    fn add_check(ws: &Workspace, check: CheckResult) {
        let mut ws = Workspace::open(&ws.root).unwrap();
        ws.manifest.checks.push(check);
        ws.manifest.number_checks();
        ws.save().unwrap();
    }

    #[test]
    fn a_rule_check_links_a_rule_to_a_real_build_check() {
        let dir = tempfile::tempdir().unwrap();
        let target = dir.path().join("target.bin");
        std::fs::write(&target, b"MZ").unwrap();
        let ws = Workspace::create(&dir.path().join("projects"), "Probe", "Study a program", TargetRef::Local { path: target }).unwrap();
        let (e, project) = open_workspace_project(&ws);
        let evidence_id = import_rea(&e, &dir);
        call(&e, "core_finding_record", json!({"statement": "The program imports CreateFileW.", "evidence_ids": [evidence_id], "confidence": "derived"}));
        call(&e, SPEC_WRITE_TOOL, json!({}));
        // No check yet: the error says there is nothing to link the rule to.
        let err = e.call(SPEC_RULE_CHECK_TOOL, json!({"rule_id": "fnd_1", "check": "1"}), CallOptions::new(Caller::Agent)).unwrap_err();
        assert_eq!(err.code, ErrorCode::BadInput);
        assert!(err.message.contains("No build check"), "{}", err.message);

        add_check(&ws, CheckResult::new(CheckResult::BUILD, 1, true, "`cargo build` passed."));
        // A builder (an agent caller) may link the check that verified the rule.
        let linked = e
            .call(
                SPEC_RULE_CHECK_TOOL,
                json!({"rule_id": "fnd_1", "check": "1", "note": "The imports are present in the build."}),
                CallOptions::new(Caller::Agent),
            )
            .unwrap()
            .to_json();
        assert_eq!(linked["result"]["rule_id"], "fnd_1", "{linked}");
        assert_eq!(linked["result"]["check"]["id"], "build");
        assert_eq!(linked["result"]["check"]["number"], 1);
        assert_eq!(linked["result"]["check"]["round"], 1);
        assert_eq!(linked["result"]["check"]["passed"], true);
        assert_eq!(linked["result"]["check"]["note"], "The imports are present in the build.");
        let doc: Value = serde_json::from_slice(&std::fs::read(project.root.join(spec::CLAIMS_FILE)).unwrap()).unwrap();
        assert_eq!(doc["claims"][0]["check"]["number"], 1);
        assert_eq!(doc["claims"][0]["check"]["passed"], true);
        let md = std::fs::read_to_string(project.root.join(spec::SPEC_FILE)).unwrap();
        assert!(md.contains("Check: check 1 (build, round 1): passed — The imports are present in the build."), "{md}");
        let sheet = call(&e, READINESS_SHOW_TOOL, json!({}));
        assert_eq!(sheet["result"]["rules"]["verified"], 1, "{sheet}");
        assert_eq!(sheet["result"]["claims"][0]["check"]["id"], "build");

        // A later failing check leaves the rule proved but unverified when linked to it.
        add_check(&ws, CheckResult::new(CheckResult::WEB_VISUAL, 2, false, "The start page is 10% alike."));
        let failed = call(&e, SPEC_RULE_CHECK_TOOL, json!({"rule_id": "fnd_1", "check": "web-visual"}));
        assert_eq!(failed["result"]["check"]["id"], "web-visual", "{failed}");
        assert_eq!(failed["result"]["check"]["number"], 2);
        assert_eq!(failed["result"]["check"]["passed"], false);
        let sheet = call(&e, READINESS_SHOW_TOOL, json!({}));
        assert_eq!(sheet["result"]["rules"]["proved"], 1, "the rule itself is still proved");
        assert_eq!(sheet["result"]["rules"]["verified"], 0, "{sheet}");
        let md = std::fs::read_to_string(project.root.join(spec::SPEC_FILE)).unwrap();
        assert!(md.contains("Check: check 2 (web-visual, round 2): failed"), "{md}");

        // A check with a failed claim doesn't count even when the check itself worked.
        let mut c = CheckResult::new(CheckResult::BUILD, 1, true, "Built with a failed claim.");
        c.claims.push(BuildClaim::new("The start page has the original's title", false, "missing"));
        add_check(&ws, c);
        let with_claim = call(&e, SPEC_RULE_CHECK_TOOL, json!({"rule_id": "fnd_1", "check": "3"}));
        assert_eq!(with_claim["result"]["check"]["passed"], false, "{with_claim}");

        // Unknown rules and checks are refused with the usable choices.
        let err = e.call(SPEC_RULE_CHECK_TOOL, json!({"rule_id": "fnd_9", "check": "1"}), CallOptions::new(Caller::Cli)).unwrap_err();
        assert_eq!(err.code, ErrorCode::BadInput);
        let err = e.call(SPEC_RULE_CHECK_TOOL, json!({"rule_id": "fnd_1", "check": "42"}), CallOptions::new(Caller::Cli)).unwrap_err();
        assert!(err.message.contains("No build check matches"), "{}", err.message);
        assert!(err.remediation.as_deref().is_some_and(|r| r.contains("1 (build")), "{err:?}");
        // An unreadable build folder never leaves an old passed check standing.
        std::fs::write(ws.root.join(crate::workspace::MANIFEST), b"{ not json").unwrap();
        let doc = spec::compute_project(&project.root).unwrap();
        assert_eq!(doc.claims[0].check.as_ref().map(|c| c.passed), Some(false), "an unreadable build folder fails the check closed");

        // A targetless project has no build manifest check to link to.
        let solo = Project::create(&dir.path().join("solo.cany"), "Solo", Purpose::default()).unwrap();
        let mut session = crate::testing::session();
        session.open_project(solo.clone()).unwrap();
        let solo_engine = Engine::new(session);
        let err = solo_engine.call(SPEC_RULE_CHECK_TOOL, json!({"rule_id": "fnd_1", "check": "1"}), CallOptions::new(Caller::Cli)).unwrap_err();
        assert_eq!(err.code, ErrorCode::BadInput);
    }

    #[test]
    fn decisions_keep_a_history_an_expired_force_is_shown_and_a_force_can_be_removed() {
        let dir = tempfile::tempdir().unwrap();
        let target = dir.path().join("target.bin");
        std::fs::write(&target, b"MZ").unwrap();
        let ws = Workspace::create(&dir.path().join("projects"), "Probe", "Study a program", TargetRef::Local { path: target }).unwrap();
        let (e, project) = open_workspace_project(&ws);
        let evidence_id = import_rea(&e, &dir);
        // The study is ready first, so there is nothing to force and nothing to remove.
        call(&e, "core_finding_record", json!({"statement": "The program imports CreateFileW.", "evidence_ids": [evidence_id], "confidence": "derived"}));
        call(&e, SPEC_WRITE_TOOL, json!({}));
        let err = e.call(READINESS_FORCE_TOOL, json!({"reason": "why not"}), CallOptions::new(Caller::Cli)).unwrap_err();
        assert!(err.message.contains("nothing to force"), "{}", err.message);
        let err = e.call(READINESS_UNFORCE_TOOL, json!({}), CallOptions::new(Caller::Cli)).unwrap_err();
        assert_eq!(err.code, ErrorCode::BadInput);
        assert!(err.message.contains("nothing to remove"), "{}", err.message);

        // Remove the evidence: blocked. A person forces it; the history keeps the decision.
        let ev_path = project.root.join("evidence").join(&evidence_id[3..5]).join(format!("{evidence_id}.json"));
        std::fs::remove_file(&ev_path).unwrap();
        let forced = call(&e, READINESS_FORCE_TOOL, json!({"reason": "First look only"}));
        assert_eq!(forced["result"]["forced"], true, "{forced}");
        assert_eq!(forced["result"]["decision_history"][0]["action"], "force");
        assert_eq!(forced["result"]["decision_history"][0]["reason"], "First look only");
        assert_eq!(forced["result"]["decision_history"][0]["by"], "cli");
        assert_eq!(forced["result"]["stale_decision"], Value::Null);
        assert_eq!(forced["result"]["effect"]["forced_decisions"], 1, "{forced}");
        assert!(project.root.join(readiness::HISTORY_FILE).is_file());

        // Saving a handoff bumps the investigation revision but changes no study content: the
        // forced decision still covers the sheet.
        call(&e, "core_handoff_write", json!({"text": "next: check the loader"}));
        let after_handoff = call(&e, READINESS_SHOW_TOOL, json!({}));
        assert_eq!(after_handoff["result"]["forced"], true, "{after_handoff}");
        assert_eq!(after_handoff["result"]["can_build"], true);
        assert_eq!(after_handoff["result"]["decision_stale"], Value::Null);
        assert!(after_handoff["result"]["investigation_revision"].as_u64().unwrap() > 1, "{after_handoff}");

        // A new high question changes the sheet: the saved decision no longer matches and is shown as expired.
        call(&e, "core_unknown_add", json!({"question": "Does the format change at runtime?", "severity": "high"}));
        let stale = call(&e, READINESS_SHOW_TOOL, json!({}));
        assert_eq!(stale["result"]["decision_stale"], true, "{stale}");
        assert_eq!(stale["result"]["forced"], false);
        assert_eq!(stale["result"]["can_build"], false);
        assert_eq!(stale["result"]["stale_decision"]["reason"], "First look only", "{stale}");
        assert_eq!(stale["result"]["stale_decision"]["by"], "cli");
        assert_eq!(stale["result"]["decision"], Value::Null);

        // A new force replaces it and keeps both in the history.
        let again = call(&e, READINESS_FORCE_TOOL, json!({"reason": "Prototype with a known question"}));
        assert_eq!(again["result"]["forced"], true, "{again}");
        assert_eq!(again["result"]["decision"]["reason"], "Prototype with a known question");
        assert_eq!(again["result"]["decision_history"].as_array().map(Vec::len), Some(2));
        assert_eq!(again["result"]["decision_history"][0]["reason"], "Prototype with a known question");
        assert_eq!(again["result"]["decision_history"][1]["reason"], "First look only");
        assert_eq!(again["result"]["stale_decision"], Value::Null);

        // A coding agent cannot remove it; the person can, and the history keeps the removal.
        for caller in [Caller::Agent, Caller::Mcp] {
            let err = e.call(READINESS_UNFORCE_TOOL, json!({}), CallOptions::new(caller)).unwrap_err();
            assert_eq!(err.code, ErrorCode::ConsentRequired, "{caller:?}: {err:?}");
            assert!(project.root.join(DECISION_FILE).is_file());
        }
        let removed = call(&e, READINESS_UNFORCE_TOOL, json!({}));
        assert_eq!(removed["result"]["forced"], false, "{removed}");
        assert_eq!(removed["result"]["decision"], Value::Null);
        assert_eq!(removed["result"]["stale_decision"], Value::Null);
        assert_eq!(removed["result"]["can_build"], false, "a high question still blocks the study");
        assert_eq!(removed["result"]["decision_history"][0]["action"], "revoke");
        assert_eq!(removed["result"]["decision_history"][0]["by"], "cli");
        assert!(!project.root.join(DECISION_FILE).exists());
        assert_eq!(removed["result"]["decision_history"].as_array().map(Vec::len), Some(3));

        // An expired decision can be removed too and leaves no force behind.
        let forced = call(&e, READINESS_FORCE_TOOL, json!({"reason": "One more look"}));
        assert_eq!(forced["result"]["forced"], true);
        call(&e, "core_unknown_add", json!({"question": "Is the table constant?", "severity": "high"}));
        let expired = call(&e, READINESS_SHOW_TOOL, json!({}));
        assert_eq!(expired["result"]["decision_stale"], true, "{expired}");
        let cleared = call(&e, READINESS_UNFORCE_TOOL, json!({}));
        assert_eq!(cleared["result"]["decision_stale"], Value::Null, "{cleared}");
        assert!(!project.root.join(DECISION_FILE).exists());
    }

    #[test]
    fn the_build_pin_shows_changes_since_the_last_build() {
        let dir = tempfile::tempdir().unwrap();
        let target = dir.path().join("target.bin");
        std::fs::write(&target, b"MZ").unwrap();
        let ws = Workspace::create(&dir.path().join("projects"), "Probe", "Study a program", TargetRef::Local { path: target }).unwrap();
        let (e, project) = open_workspace_project(&ws);
        let evidence_id = import_rea(&e, &dir);
        call(&e, "core_finding_record", json!({"statement": "The program imports CreateFileW.", "evidence_ids": [evidence_id], "confidence": "derived"}));
        call(&e, "core_hypothesis_record", json!({"claim": "The table is generated at startup."}));
        call(&e, SPEC_WRITE_TOOL, json!({}));
        let fresh = call(&e, READINESS_SHOW_TOOL, json!({}));
        assert_eq!(fresh["result"]["build_pin"], Value::Null, "no build started yet");
        assert_eq!(fresh["result"]["pin_changes"], Value::Null);

        // Starting a build pins the spec it starts with.
        let pin = readiness::pin_build(&Workspace::open(&ws.root).unwrap()).unwrap().expect("the project exists");
        assert!(!pin.forced);
        assert!(project.root.join(readiness::PIN_FILE).is_file());
        let pinned = call(&e, READINESS_SHOW_TOOL, json!({}));
        assert_eq!(pinned["result"]["build_pin"]["forced"], false, "{pinned}");
        assert_eq!(pinned["result"]["pin_changes"], Value::Null, "nothing changed yet");

        // A new rule, an unproved rule, a lost proof, a settled hypothesis and a resolved question are named.
        let added = call(&e, "core_unknown_add", json!({"question": "Does the format change at runtime?", "severity": "medium"}));
        let unknown_id = added["result"]["id"].as_str().unwrap().to_string();
        let with_question = call(&e, READINESS_SHOW_TOOL, json!({}));
        assert_eq!(with_question["result"]["pin_changes"][0]["kind"], "question_added", "{with_question}");
        // The next build starts with that question open and pins it.
        let _ = readiness::pin_build(&Workspace::open(&ws.root).unwrap()).unwrap();
        call(&e, "core_finding_record", json!({"statement": "The program reads a config file.", "evidence_ids": [evidence_id], "confidence": "derived"}));
        let with_rule = call(&e, READINESS_SHOW_TOOL, json!({}));
        let kinds: Vec<&str> = with_rule["result"]["pin_changes"].as_array().map(|a| a.iter().filter_map(|c| c["kind"].as_str()).collect()).unwrap_or_default();
        assert!(kinds.contains(&"new_rule"), "{with_rule}");
        call(
            &e,
            "core_finding_edit",
            json!({"finding_id": "fnd_1", "statement": "The program imports CreateFileW.", "evidence_ids": [evidence_id], "confidence": "inferred"}),
        );
        let ev_path = project.root.join("evidence").join(&evidence_id[3..5]).join(format!("{evidence_id}.json"));
        std::fs::remove_file(&ev_path).unwrap();
        call(&e, "core_hypothesis_update", json!({"hypothesis_id": "hyp_1", "status": "refuted", "note": "The table is constant."}));
        let changed = call(&e, READINESS_SHOW_TOOL, json!({}));
        let changes = changed["result"]["pin_changes"].as_array().cloned().unwrap_or_default();
        let kinds: Vec<&str> = changes.iter().filter_map(|c| c["kind"].as_str()).collect();
        for kind in ["rule_unproved", "proof_lost", "hypothesis_settled"] {
            assert!(kinds.contains(&kind), "{kind} missing from {changed}");
        }
        let texts: Vec<&str> = changes.iter().filter_map(|c| c["text"].as_str()).collect();
        assert!(texts.iter().any(|t| t.contains("lost its proof") && t.contains(&evidence_id)), "{texts:?}");
        call(
            &e,
            "core_unknown_edit",
            json!({"unknown_id": unknown_id, "based_on_revision": 1, "status": "resolved", "resolution": "The format is fixed.", "evidence_for": [evidence_id]}),
        );
        let resolved = call(&e, READINESS_SHOW_TOOL, json!({}));
        let kinds: Vec<&str> = resolved["result"]["pin_changes"].as_array().map(|a| a.iter().filter_map(|c| c["kind"].as_str()).collect()).unwrap_or_default();
        assert!(kinds.contains(&"question_resolved"), "{resolved}");
    }

    #[test]
    fn a_person_can_record_a_rule_and_resolve_a_question_in_a_project_folder() {
        let dir = tempfile::tempdir().unwrap();
        let target = dir.path().join("target.bin");
        std::fs::write(&target, b"MZ").unwrap();
        let ws = Workspace::create(&dir.path().join("projects"), "Probe", "Study a program", TargetRef::Local { path: target }).unwrap();
        // A new workspace has no investigation project yet: the action says what to do.
        let err = readiness::record_rule(&ws.root, "The program imports CreateFileW.", &["ev_bad".into()], Confidence::Derived).unwrap_err();
        assert_eq!(err.code, ErrorCode::BadInput, "{err:?}");
        let project = Project::create(&ws.investigation_dir(), "Probe", Purpose::default()).unwrap();
        let ev = EvidenceBuilder::new(
            "inspect_pe_imports",
            Subject { kind: "native".into(), sha256: None, name: Some("target.exe".into()) },
            craft_anything_evidence::Environment::builtin(true),
        )
        .summary("Imports listed.")
        .confidence(Confidence::Derived)
        .build()
        .unwrap();
        project.store_evidence(&ev).unwrap();

        // The rule needs a statement and known evidence.
        let err = readiness::record_rule(&ws.root, "  ", std::slice::from_ref(&ev.id), Confidence::Derived).unwrap_err();
        assert_eq!(err.code, ErrorCode::BadInput);
        let err = readiness::record_rule(&ws.root, "The program imports CreateFileW.", &[], Confidence::Derived).unwrap_err();
        assert_eq!(err.code, ErrorCode::BadInput);
        let err = readiness::record_rule(&ws.root, "The program imports CreateFileW.", &["ev_bad".into()], Confidence::Derived).unwrap_err();
        assert_eq!(err.code, ErrorCode::BadInput);

        let recorded = readiness::record_rule(&ws.root, "The program imports CreateFileW.", std::slice::from_ref(&ev.id), Confidence::Derived).unwrap();
        assert_eq!(recorded["finding_id"], "fnd_1", "{recorded}");
        let sheet = readiness::evaluate_workspace(&Workspace::open(&ws.root).unwrap()).unwrap();
        assert_eq!(sheet.state, readiness::ReadinessState::Ready, "{sheet:?}");
        assert_eq!(sheet.rules.proved, 1);
        assert!(project.root.join(spec::SPEC_FILE).is_file());

        // A high question blocks; resolving it with a resolution and evidence unblocks.
        let unknown = craft_anything_evidence::Unknown::new("Does the format change at runtime?", "general", craft_anything_evidence::Severity::High);
        project.store_unknown(&unknown).unwrap();
        let sheet = readiness::evaluate_workspace(&Workspace::open(&ws.root).unwrap()).unwrap();
        assert_eq!(sheet.state, readiness::ReadinessState::Blocked);
        let err = readiness::resolve_unknown(&ws.root, &unknown.id, "  ", std::slice::from_ref(&ev.id)).unwrap_err();
        assert_eq!(err.code, ErrorCode::BadInput);
        let err = readiness::resolve_unknown(&ws.root, &unknown.id, "The format is fixed.", &[]).unwrap_err();
        assert_eq!(err.code, ErrorCode::BadInput);
        let err = readiness::resolve_unknown(&ws.root, "unk_nope", "The format is fixed.", std::slice::from_ref(&ev.id)).unwrap_err();
        assert_eq!(err.code, ErrorCode::BadInput);
        let resolved = readiness::resolve_unknown(&ws.root, &unknown.id, "The format is fixed.", std::slice::from_ref(&ev.id)).unwrap();
        assert_eq!(resolved["status"], "resolved", "{resolved}");
        assert_eq!(resolved["resolution"], "The format is fixed.");
        assert_eq!(resolved["evidence_for"][0], ev.id);
        let sheet = readiness::evaluate_workspace(&Workspace::open(&ws.root).unwrap()).unwrap();
        assert_eq!(sheet.state, readiness::ReadinessState::Ready, "{sheet:?}");
        let stored = project.load_unknowns().unwrap();
        assert_eq!(stored[0].revision, 2, "the stored question keeps its new revision");
    }
}
