//! Spec checks beyond the build manifest: a FunctionMatch comparison of two builds, and a web
//! scenario replayed from a recording. They are stored in `<project>/spec-checks.json`, each
//! linked to the rules it verifies. A rule's verification status is `verified` when a linked
//! check passed, `gap` when one failed or the rule is only an assumption, and `untested` when it
//! is proved but no check is linked. The latest linked check of each kind is cited on the rule
//! (`spec_checks` in `claims.json`), with its id, result and score.

use crate::journal;
use crate::project::write_atomic;
use crate::spec::{ClaimSpecCheck, ClaimStatus, ClaimsDoc, RuleVerification};
use craft_anything_evidence::ToolError;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::collections::BTreeMap;
use std::path::Path;

pub const SPEC_CHECKS_FILE: &str = "spec-checks.json";
pub const SPEC_CHECKS_VERSION: u32 = 1;
const SPEC_CHECKS_KEEP: usize = 200;

/// What kind of spec check a row records.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SpecCheckKind {
    FunctionMatch,
    WebReplay,
}

impl SpecCheckKind {
    pub fn as_str(self) -> &'static str {
        match self {
            SpecCheckKind::FunctionMatch => "function_match",
            SpecCheckKind::WebReplay => "web_replay",
        }
    }
}

/// One spec check: its result, score, summary, linked rules and details.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct SpecCheck {
    pub id: String,
    pub kind: SpecCheckKind,
    pub passed: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub score: Option<f64>,
    pub summary: String,
    #[serde(default)]
    pub rule_ids: Vec<String>,
    /// UTC time, `YYYY-MM-DDThh:mm:ssZ`.
    pub at: String,
    pub details: Value,
}

/// The contents of `spec-checks.json`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct SpecChecksDoc {
    pub version: u32,
    #[serde(default)]
    pub checks: Vec<SpecCheck>,
}

impl Default for SpecChecksDoc {
    fn default() -> Self {
        SpecChecksDoc { version: SPEC_CHECKS_VERSION, checks: Vec::new() }
    }
}

/// Read a project's spec checks from disk (empty when there is none yet). An unreadable or
/// corrupt file is an error, so a broken check record never turns verified rules into untested
/// ones without saying so.
pub fn load(project_root: &Path) -> Result<SpecChecksDoc, ToolError> {
    let path = project_root.join(SPEC_CHECKS_FILE);
    let bytes = match std::fs::read(&path) {
        Ok(bytes) => bytes,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(SpecChecksDoc::default()),
        Err(e) => return Err(ToolError::io(path.display(), e)),
    };
    serde_json::from_slice(&bytes).map_err(|e| {
        ToolError::invalid(format!("{SPEC_CHECKS_FILE} is unreadable: {e}")).with_remediation("Fix or remove spec-checks.json, then run the check again.")
    })
}

fn save(project_root: &Path, doc: &SpecChecksDoc) -> Result<(), ToolError> {
    let mut text = serde_json::to_string_pretty(doc).map_err(|e| ToolError::internal(format!("{SPEC_CHECKS_FILE}: {e}")))?;
    text.push('\n');
    write_atomic(&project_root.join(SPEC_CHECKS_FILE), text.as_bytes())
}

/// Append one spec check and save it.
pub fn record(
    project_root: &Path,
    kind: SpecCheckKind,
    passed: bool,
    score: Option<f64>,
    summary: String,
    rule_ids: Vec<String>,
    details: Value,
) -> Result<SpecCheck, ToolError> {
    let mut doc = load(project_root)?;
    doc.version = SPEC_CHECKS_VERSION;
    let next = doc.checks.iter().filter_map(|c| c.id.strip_prefix("sc_").and_then(|n| n.parse::<u32>().ok())).max().unwrap_or(0) + 1;
    let (_, date, time) = journal::now_utc();
    let check = SpecCheck { id: format!("sc_{next}"), kind, passed, score, summary, rule_ids, at: format!("{date}T{time}Z"), details };
    doc.checks.push(check.clone());
    if doc.checks.len() > SPEC_CHECKS_KEEP {
        let extra = doc.checks.len() - SPEC_CHECKS_KEEP;
        doc.checks.drain(..extra);
    }
    save(project_root, &doc)?;
    Ok(check)
}

/// Set each rule's verification status from its manifest rule check and linked spec checks.
/// For each rule and kind of spec check, only the latest check counts, so a rerun after a fix
/// replaces the earlier result; earlier checks stay in the history.
pub fn attach(project_root: &Path, doc: &mut ClaimsDoc) -> Result<(), ToolError> {
    let checks = load(project_root)?;
    let mut latest: BTreeMap<(&str, SpecCheckKind), &SpecCheck> = BTreeMap::new();
    for check in &checks.checks {
        for rule_id in &check.rule_ids {
            latest.insert((rule_id.as_str(), check.kind), check);
        }
    }
    for claim in &mut doc.claims {
        let mut passed = false;
        let mut failed = false;
        if let Some(c) = &claim.check {
            if c.passed {
                passed = true;
            } else {
                failed = true;
            }
        }
        claim.spec_checks.clear();
        for ((rule, kind), check) in &latest {
            if *rule != claim.id.as_str() {
                continue;
            }
            claim.spec_checks.push(ClaimSpecCheck {
                id: check.id.clone(),
                kind: kind.as_str().to_string(),
                passed: check.passed,
                score: check.score,
                summary: check.summary.clone(),
                at: check.at.clone(),
            });
            if check.passed {
                passed = true;
            } else {
                failed = true;
            }
        }
        claim.verification = if claim.status == ClaimStatus::Assumption || failed {
            RuleVerification::Gap
        } else if passed {
            RuleVerification::Verified
        } else {
            RuleVerification::Untested
        };
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_corrupt_check_file_is_an_error_and_not_an_empty_history() {
        let dir = tempfile::tempdir().unwrap();
        let missing = load(dir.path()).unwrap();
        assert!(missing.checks.is_empty());
        std::fs::write(dir.path().join(SPEC_CHECKS_FILE), b"{not json").unwrap();
        assert!(load(dir.path()).is_err(), "a corrupt file fails loudly");
        let mut doc = ClaimsDoc {
            version: 1,
            generated_from: crate::spec::GeneratedFrom { investigation_revision: 0, updated: None, findings: 0, proved_rules: 0, assumptions: 0 },
            claims: Vec::new(),
            unknowns: Vec::new(),
            limits: Vec::new(),
        };
        let err = attach(dir.path(), &mut doc).unwrap_err();
        assert!(err.message.contains(SPEC_CHECKS_FILE), "{err:?}");
    }
}
