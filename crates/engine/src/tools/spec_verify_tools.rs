//! The spec verification tools: FunctionMatch compares an original program with its rebuild.
//! Each check is saved in `spec-checks.json` and can link the rules it verifies.
//!
//! FunctionMatch reuses the program loading and analysis of `program_facts_tools`.

use super::native_common::{CtxControl, disasm_err};
use super::program_facts_tools::{DEFAULT_MATCH_BYTES, MAX_PROGRAM, analyse_side};
use crate::spec;
use crate::spec_checks::{self, SpecCheckKind};
use crate::tool::{Ctx, Effects, Requires, ToolOutput, ToolSpec, Toolset, parse_params, schema_of};
use craft_anything_analysis::function_match::{self, BodyStatus, MatchedPair};
use craft_anything_evidence::ToolError;
use schemars::JsonSchema;
use serde::Deserialize;
use serde_json::{Value, json};
use std::path::Path;

pub const SPEC_FUNCTION_MATCH_TOOL: &str = "core_spec_function_match";

pub fn specs() -> Vec<ToolSpec> {
    vec![ToolSpec {
        id: SPEC_FUNCTION_MATCH_TOOL,
        title: "Match functions against the original",
        summary: "FunctionMatch: compare the key functions of the original program (absolute path) with the rebuilt program (absolute path) using the built-in matcher. Reports a score (the share of the original's key functions paired with unchanged bodies), and gaps: functions changed in calls or strings, functions missing from the rebuild, extra functions, and ambiguous pairs. The result is saved in spec-checks.json and updates spec.md and claims.json; rule_ids links the rules this check verifies. Reads both programs, so Clean room refuses it.",
        beginner: "Compare the original program's functions with the rebuilt one and show what matches and what differs.",
        toolset: Toolset::Core,
        effects: Effects::WRITES_FILESYSTEM.union(Effects::CARRIES_TARGET_CONTENT),
        requires: Requires::Nothing,
        input_schema: schema_of::<FunctionMatchParams>,
        run: core_spec_function_match,
    }]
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

#[cfg(test)]
mod tests {
    use super::*;
    use crate::tools::spec_tools::test_support::{call, import_rea, open_workspace_project};
    use crate::tools::spec_tools::{READINESS_SHOW_TOOL, SPEC_WRITE_TOOL};
    use crate::workspace::{TargetRef, Workspace};
    use crate::{CallOptions, Caller};
    use craft_anything_evidence::ErrorCode;
    use serde_json::json;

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
