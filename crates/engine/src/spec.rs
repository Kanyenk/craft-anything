//! The intermediate spec generated from the investigation: `spec.md` and `claims.json` in the
//! project folder (`<project>/spec.md`, `<project>/claims.json`).
//!
//! Each finding is a claim. A claim is proved only when its finding is observed or derived,
//! every evidence id it cites is still available in the project store, and at least one cited
//! record is observed or derived. Missing evidence or an inferred finding leaves the claim as an
//! assumption. Proofs keep their origin: Craft Anything evidence (`ca`) or imported REA evidence
//! (`rea`, with the original REA id and provider).

use crate::project::{Project, Purpose, write_atomic};
use crate::session::Session;
use crate::tools::investigation_tools::{Investigation, load as load_investigation_from_session};
use crate::tools::rea_tools::is_rea_evidence;
use crate::workspace::{MANIFEST, Workspace};
use craft_anything_evidence::{Authority, Confidence, ErrorCode, Evidence, Severity, ToolError, Unknown, UnknownStatus, sha256_hex};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::collections::BTreeSet;
use std::path::{Path, PathBuf};

pub const SPEC_FILE: &str = "spec.md";
pub const CLAIMS_FILE: &str = "claims.json";
pub const RULE_CHECKS_FILE: &str = "rule-checks.json";
pub const INVESTIGATION_DIR: &str = "investigation.cany";
pub const CLAIMS_VERSION: u32 = 1;
pub const RULE_CHECKS_VERSION: u32 = 1;

/// Whether the claim counts as a proved rule or as an assumption.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ClaimStatus {
    Proved,
    Assumption,
}

impl ClaimStatus {
    pub fn as_str(self) -> &'static str {
        match self {
            ClaimStatus::Proved => "proved",
            ClaimStatus::Assumption => "assumption",
        }
    }
}

/// Whether a rule is verified by a check, has a gap, or is untested.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RuleVerification {
    /// At least one linked check passed and none failed.
    Verified,
    /// A linked check failed, or the rule is only an assumption.
    Gap,
    /// The rule is proved but no check is linked to it yet.
    #[default]
    Untested,
}

impl RuleVerification {
    pub fn as_str(self) -> &'static str {
        match self {
            RuleVerification::Verified => "verified",
            RuleVerification::Gap => "gap",
            RuleVerification::Untested => "untested",
        }
    }
}

/// The REA origin of an imported proof.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ReaProof {
    /// The evidence id in the REA bundle.
    pub evidence_id: String,
    /// The provider that produced the record in REA (for example `Ghidra`).
    pub provider: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub original_confidence: Option<String>,
}

/// One cited piece of evidence for a claim, with what it says about itself.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Proof {
    pub evidence_id: String,
    pub available: bool,
    /// `ca`, `rea`, or `unavailable` when the evidence id is not in the project store.
    pub origin: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub operation: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub summary: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub confidence: Option<Confidence>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub authority: Option<Authority>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub limitations: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub subject: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub sha256: Option<String>,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub carries_target_content: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub rea: Option<ReaProof>,
}

/// The build check that was linked to a rule, with its result and round.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ClaimCheck {
    /// The check id: `build`, `web-visual`, or another check's id.
    pub id: String,
    /// The check's number among the build's checks (its place in the feed).
    pub number: u32,
    /// The round the check ran in.
    pub round: u32,
    /// True when the check worked and every claim it made held.
    pub passed: bool,
    /// When the check was linked to the rule (UTC, `YYYY-MM-DDThh:mm:ssZ`).
    pub at: String,
    /// What the check proved about the rule, in the builder's words.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub note: Option<String>,
}

/// One spec check (FunctionMatch or web replay) linked to a rule: the latest check of its kind.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ClaimSpecCheck {
    /// The check id in `spec-checks.json` (`sc_N`).
    pub id: String,
    /// `function_match` or `web_replay`.
    pub kind: String,
    pub passed: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub score: Option<f64>,
    pub summary: String,
    /// UTC time of the check, `YYYY-MM-DDThh:mm:ssZ`.
    pub at: String,
}

/// One link between a rule and a build check, as stored in `rule-checks.json`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RuleCheckEntry {
    /// Same id as the rule (`fnd_N`).
    pub rule_id: String,
    pub check: ClaimCheck,
}

/// The contents of `rule-checks.json`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RuleChecksDoc {
    pub version: u32,
    #[serde(default)]
    pub checks: Vec<RuleCheckEntry>,
}

impl Default for RuleChecksDoc {
    fn default() -> Self {
        RuleChecksDoc { version: RULE_CHECKS_VERSION, checks: Vec::new() }
    }
}

/// One rule of the spec: a finding with its proof and status.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Claim {
    /// Same id as the finding (`fnd_N`), so the rule and the finding match.
    pub id: String,
    pub finding_id: String,
    pub statement: String,
    pub confidence: Confidence,
    pub status: ClaimStatus,
    pub proof: Vec<Proof>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub limitations: Vec<String>,
    /// The build check linked to the rule, when one exists.
    pub check: Option<ClaimCheck>,
    /// The latest linked spec check of each kind (FunctionMatch, web replay), when one exists.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub spec_checks: Vec<ClaimSpecCheck>,
    /// Whether a linked check verified the rule, found a gap, or no check exists yet.
    #[serde(default)]
    pub verification: RuleVerification,
}

/// What the spec was generated from.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct GeneratedFrom {
    pub investigation_revision: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub updated: Option<String>,
    pub findings: usize,
    pub proved_rules: usize,
    pub assumptions: usize,
}

/// A question kept beside the rules.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct UnknownSummary {
    pub id: String,
    pub question: String,
    pub severity: Severity,
    pub status: UnknownStatus,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub resolution: Option<String>,
}

/// The contents of `claims.json`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ClaimsDoc {
    pub version: u32,
    pub generated_from: GeneratedFrom,
    pub claims: Vec<Claim>,
    pub unknowns: Vec<UnknownSummary>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub limits: Vec<String>,
}

/// What `write_files` did, and where the files are.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct SpecFiles {
    pub spec_path: String,
    pub claims_path: String,
    pub rules: usize,
    pub proved_rules: usize,
    pub assumptions: usize,
    pub open_unknowns: usize,
    pub claims_sha256: String,
    /// True when the files changed; false when they already had this content.
    pub changed: bool,
}

/// `(rules, proved rules)` of a claims document.
pub fn counts(doc: &ClaimsDoc) -> (usize, usize) {
    let proved = doc.claims.iter().filter(|c| c.status == ClaimStatus::Proved).count();
    (doc.claims.len(), proved)
}

fn limitation_messages(ev: &Evidence) -> Vec<String> {
    let mut out = Vec::new();
    for l in &ev.limitations {
        if !l.message.trim().is_empty() && !out.contains(&l.message) {
            out.push(l.message.clone());
        }
    }
    out
}

fn proof_of(id: &str, ev: Option<&Evidence>) -> Proof {
    let Some(ev) = ev else {
        return Proof {
            evidence_id: id.to_string(),
            available: false,
            origin: "unavailable".into(),
            operation: None,
            summary: None,
            confidence: None,
            authority: None,
            limitations: Vec::new(),
            subject: None,
            sha256: None,
            carries_target_content: false,
            rea: None,
        };
    };
    let rea = is_rea_evidence(ev).then(|| ReaProof {
        evidence_id: ev.result.get("evidence_id").and_then(Value::as_str).unwrap_or_default().to_string(),
        provider: ev.result.pointer("/provider/name").and_then(Value::as_str).unwrap_or_default().to_string(),
        original_confidence: ev.result.get("rea_confidence").and_then(Value::as_str).map(str::to_string),
    });
    Proof {
        evidence_id: ev.id.clone(),
        available: true,
        origin: if rea.is_some() { "rea".into() } else { "ca".into() },
        operation: Some(ev.operation.clone()),
        summary: (!ev.summary.trim().is_empty()).then(|| ev.summary.trim().to_string()),
        confidence: Some(ev.confidence),
        authority: Some(ev.authority),
        limitations: limitation_messages(ev),
        subject: ev.subject.name.clone().or_else(|| (!ev.subject.kind.trim().is_empty()).then(|| ev.subject.kind.clone())),
        sha256: ev.subject.sha256.clone(),
        carries_target_content: ev.carries_target_content,
        rea,
    }
}

/// Build the claims document from an investigation, its unknowns and a resolver for evidence ids.
pub fn build(inv: &Investigation, unknowns: &[Unknown], resolve: &dyn Fn(&str) -> Option<Evidence>) -> ClaimsDoc {
    let mut claims = Vec::with_capacity(inv.findings.len());
    for finding in &inv.findings {
        let proof: Vec<Proof> = finding.evidence_ids.iter().map(|id| proof_of(id, resolve(id).as_ref())).collect();
        let all_available = !proof.is_empty() && proof.iter().all(|p| p.available);
        let any_non_inferred = proof.iter().any(|p| p.available && p.confidence.is_some_and(|c| c != Confidence::Inferred));
        let status =
            if finding.confidence != Confidence::Inferred && all_available && any_non_inferred { ClaimStatus::Proved } else { ClaimStatus::Assumption };
        let mut limitations = BTreeSet::new();
        for p in &proof {
            limitations.extend(p.limitations.iter().cloned());
        }
        claims.push(Claim {
            id: finding.id.clone(),
            finding_id: finding.id.clone(),
            statement: finding.statement.clone(),
            confidence: finding.confidence,
            status,
            proof,
            limitations: limitations.into_iter().collect(),
            check: None,
            spec_checks: Vec::new(),
            verification: if status == ClaimStatus::Assumption { RuleVerification::Gap } else { RuleVerification::Untested },
        });
    }
    let mut summary_unknowns: Vec<UnknownSummary> = unknowns
        .iter()
        .map(|u| UnknownSummary {
            id: u.id.clone(),
            question: u.question.clone(),
            severity: u.severity,
            status: u.status,
            resolution: u.resolution.clone().filter(|r| !r.trim().is_empty()),
        })
        .collect();
    summary_unknowns.sort_by(|a, b| a.id.cmp(&b.id));
    let limits: BTreeSet<String> = claims.iter().flat_map(|c| c.limitations.iter().cloned()).collect();
    let proved = claims.iter().filter(|c| c.status == ClaimStatus::Proved).count();
    ClaimsDoc {
        version: CLAIMS_VERSION,
        generated_from: GeneratedFrom {
            investigation_revision: inv.revision,
            updated: inv.updated.clone(),
            findings: inv.findings.len(),
            proved_rules: proved,
            assumptions: claims.len() - proved,
        },
        claims,
        unknowns: summary_unknowns,
        limits: limits.into_iter().collect(),
    }
}

/// Read a project's investigation state from disk (empty when there is none yet).
pub fn load_investigation(project_root: &Path) -> Investigation {
    std::fs::read(project_root.join("investigation").join("state.json")).ok().and_then(|b| serde_json::from_slice(&b).ok()).unwrap_or_default()
}

/// Whether a folder is a `.cany` project (it has `project.toml`).
pub fn is_project(project_root: &Path) -> bool {
    project_root.join("project.toml").is_file()
}

/// When the folder is a workspace's `investigation.cany`, the workspace that holds it.
pub fn workspace_of_project(project_root: &Path) -> Option<Workspace> {
    if project_root.file_name()? != INVESTIGATION_DIR {
        return None;
    }
    let parent = project_root.parent()?;
    if parent.join(MANIFEST).is_file() { Workspace::open(parent).ok() } else { None }
}

/// A resolved project folder and, when it sits in a build workspace, that workspace.
pub struct Target {
    pub root: PathBuf,
    pub workspace: Option<Workspace>,
}

/// Resolve a tool's `project` argument: the given folder, or the open project when omitted.
pub fn resolve_target(session: &Session, project: Option<&str>) -> Result<Option<Target>, ToolError> {
    match project {
        Some(p) => {
            let p = p.trim();
            if p.is_empty() {
                return Err(ToolError::invalid("`project` is empty.")
                    .with_remediation("Pass the build folder (holding craft.json) or the project folder (holding project.toml)."));
            }
            let path = PathBuf::from(p);
            if !path.is_absolute() {
                return Err(ToolError::invalid(format!("`project` must be an absolute path: {p}"))
                    .with_remediation("Pass the full path of the build folder or the project folder."));
            }
            let (root, workspace) = resolve_project_path(&path)?;
            Ok(Some(Target { root, workspace }))
        }
        None => match session.project.as_ref().map(|p| p.root.clone()) {
            Some(root) => {
                let workspace = workspace_of_project(&root);
                Ok(Some(Target { root, workspace }))
            }
            None => Ok(None),
        },
    }
}

/// The error when no project is open and none is given.
pub fn no_project() -> ToolError {
    ToolError::invalid("No project is open, so there is no spec or preparation sheet to use.")
        .with_remediation("Open or create a project (.cany), or pass its folder as `project` (or the build folder holding craft.json).")
}

/// Make sure the project folder exists so `spec.md`, `claims.json` and a forced decision have
/// their place. A workspace's missing `investigation.cany` is created as a real project, the way
/// the first run creates it.
pub fn ensure_project(project_root: &Path) -> Result<(), ToolError> {
    if is_project(project_root) {
        Project::open(project_root)?;
        return Ok(());
    }
    let name = project_root
        .parent()
        .filter(|p| p.join(MANIFEST).is_file())
        .and_then(|p| Workspace::open(p).ok())
        .map(|w| w.manifest.name)
        .or_else(|| project_root.file_stem().map(|s| s.to_string_lossy().into_owned()))
        .unwrap_or_else(|| "Project".into());
    Project::create(project_root, &name, Purpose::default())?;
    Ok(())
}

/// Resolve a tool's `project` argument: a build project folder (holding `craft.json`), a
/// `.cany` project folder, or a workspace's `investigation.cany` (even before it exists).
/// Returns the investigation project root and, when it belongs to a build workspace, the workspace.
pub fn resolve_project_path(path: &Path) -> Result<(PathBuf, Option<Workspace>), ToolError> {
    if path.join(MANIFEST).is_file() {
        let ws = Workspace::open(path)?;
        return Ok((ws.investigation_dir(), Some(ws)));
    }
    if is_project(path) {
        return Ok((path.to_path_buf(), workspace_of_project(path)));
    }
    if path.file_name().is_some_and(|n| n == INVESTIGATION_DIR)
        && let Some(parent) = path.parent()
        && parent.join(MANIFEST).is_file()
    {
        let ws = Workspace::open(parent)?;
        return Ok((path.to_path_buf(), Some(ws)));
    }
    Err(ToolError::new(ErrorCode::NotFound, format!("No Craft Anything project or build folder at {}.", path.display()))
        .with_remediation("Pass the folder that holds craft.json (a build project) or project.toml (a .cany project)."))
}

/// Read a project's rule checks from disk (empty when there is none yet).
pub fn load_rule_checks(project_root: &Path) -> RuleChecksDoc {
    std::fs::read(project_root.join(RULE_CHECKS_FILE)).ok().and_then(|b| serde_json::from_slice(&b).ok()).unwrap_or_default()
}

/// Save one rule check, replacing an earlier check of the same rule.
pub fn save_rule_check(project_root: &Path, entry: RuleCheckEntry) -> Result<RuleChecksDoc, ToolError> {
    let mut doc = load_rule_checks(project_root);
    doc.version = RULE_CHECKS_VERSION;
    doc.checks.retain(|c| c.rule_id != entry.rule_id);
    doc.checks.push(entry);
    doc.checks.sort_by(|a, b| a.rule_id.cmp(&b.rule_id));
    let mut text = serde_json::to_string_pretty(&doc).map_err(|e| ToolError::internal(format!("{RULE_CHECKS_FILE}: {e}")))?;
    text.push('\n');
    write_atomic(&project_root.join(RULE_CHECKS_FILE), text.as_bytes())?;
    Ok(doc)
}

/// Attach each stored rule check to its rule. In a build workspace the check's current result
/// in the build manifest is used, so a check that later failed or is gone no longer counts.
fn attach_rule_checks(project_root: &Path, doc: &mut ClaimsDoc) {
    let checks = load_rule_checks(project_root);
    if checks.checks.is_empty() {
        return;
    }
    let results = workspace_of_project(project_root).and_then(|ws| Workspace::open(&ws.root).ok()).map(|ws| ws.manifest.checks);
    for entry in checks.checks {
        let Some(claim) = doc.claims.iter_mut().find(|c| c.id == entry.rule_id) else { continue };
        let mut check = entry.check;
        // A check counts only when the build folder can be read and still holds that check
        // passed: an unreadable manifest never leaves an old "passed" standing.
        match results.as_ref().and_then(|checks| checks.iter().find(|r| r.shown_number() == check.number)) {
            Some(result) => {
                check.id = result.check.clone();
                check.round = result.round;
                check.passed = result.passed && !result.skipped && result.claims.iter().all(|c| c.passed);
            }
            None => check.passed = false,
        }
        claim.check = Some(check);
    }
}

/// The claims document a project folder holds now, computed from its files. Evidence records
/// that are missing or no longer pass their integrity check count as unavailable.
pub fn compute_project(project_root: &Path) -> Result<ClaimsDoc, ToolError> {
    let project = if is_project(project_root) { Some(Project::open(project_root)?) } else { None };
    let inv = load_investigation(project_root);
    let unknowns = match &project {
        Some(p) => p.load_unknowns()?,
        None => Vec::new(),
    };
    let mut doc = build(&inv, &unknowns, &|id| project.as_ref().and_then(|p| p.load_evidence(id).ok()));
    attach_rule_checks(project_root, &mut doc);
    crate::spec_checks::attach(project_root, &mut doc)?;
    Ok(doc)
}

/// The claims document of the session's open project, or of the session's own ledger and
/// unknowns when no project is open.
pub fn compute_session(session: &Session) -> Result<ClaimsDoc, ToolError> {
    let inv = load_investigation_from_session(session);
    let unknowns: Vec<Unknown> = session.unknowns().cloned().collect();
    Ok(build(&inv, &unknowns, &|id| session.resolve_evidence(id).ok()))
}

/// Serialize `claims.json` (pretty, one trailing newline).
pub fn claims_json(doc: &ClaimsDoc) -> Result<String, ToolError> {
    let mut s = serde_json::to_string_pretty(doc).map_err(|e| ToolError::internal(format!("claims.json: {e}")))?;
    s.push('\n');
    Ok(s)
}

/// Render `spec.md` from the claims document.
pub fn render_spec(doc: &ClaimsDoc) -> String {
    use std::fmt::Write as _;
    let (rules, proved) = counts(doc);
    let assumptions = rules - proved;
    let open_unknowns = doc.unknowns.iter().filter(|u| u.status != UnknownStatus::Resolved).count();
    let mut s = String::new();
    let _ = writeln!(s, "# Spec\n");
    let _ = writeln!(
        s,
        "Generated from the investigation's findings (revision {}): {rules} rule(s), {proved} proved, {assumptions} assumption(s), {open_unknowns} open question(s).\n",
        doc.generated_from.investigation_revision
    );
    let _ = writeln!(
        s,
        "A rule is proved only when its finding is observed or derived, every cited evidence record is available, and at least one proof is observed or derived. Missing evidence or an inferred finding leaves the rule as an assumption. REA proofs keep their original id and provider; their Craft Anything confidence is capped at derived. Its verification is `verified` when a linked check passed (`core_spec_rule_check`, `core_spec_function_match` or `core_spec_web_replay`), `gap` when one failed or the rule is only an assumption, and `untested` when it is proved without a linked check.\n"
    );
    let _ = writeln!(s, "## Rules\n");
    if doc.claims.is_empty() {
        let _ = writeln!(s, "_No finding is recorded yet, so no rule is proved._\n");
    }
    for c in &doc.claims {
        let _ = writeln!(s, "### {}\n", c.statement.replace('\n', " "));
        let _ = writeln!(s, "- Id: `{}`", c.id);
        let _ = writeln!(s, "- Finding: `{}`", c.finding_id);
        let _ = writeln!(s, "- Status: **{}**", c.status.as_str());
        let _ = writeln!(s, "- Verification: **{}**", c.verification.as_str());
        let _ = writeln!(s, "- Confidence: {} ({})", confidence_label(c.confidence), confidence_name(c.confidence));
        let _ = writeln!(s, "- Evidence origin: {}", origin_line(c));
        let _ = writeln!(s, "- Check: {}", check_line(c));
        if c.spec_checks.is_empty() {
            let _ = writeln!(s, "- Spec check: none yet");
        }
        for k in &c.spec_checks {
            let _ = writeln!(s, "- Spec check: `{}` ({}, {}): {}", k.id, k.kind, spec_check_outcome(k), k.summary.replace('\n', " "));
        }
        if c.status == ClaimStatus::Assumption {
            let missing = c.proof.iter().any(|p| !p.available);
            let inferred = c.proof.iter().all(|p| !p.available || p.confidence == Some(Confidence::Inferred));
            if missing {
                let _ = writeln!(s, "- Why an assumption: at least one cited evidence record is missing or fails its integrity check.");
            } else if inferred {
                let _ = writeln!(s, "- Why an assumption: every cited evidence record is inferred, or the finding itself is inferred.");
            }
        }
        let _ = writeln!(s, "- Proof:");
        if c.proof.is_empty() {
            let _ = writeln!(s, "  - none");
        }
        for p in &c.proof {
            if !p.available {
                let _ = writeln!(s, "  - `{}`: not available in the project store", p.evidence_id);
                continue;
            }
            let operation = p.operation.as_deref().unwrap_or("evidence");
            let mut origin = String::from("CA");
            if let Some(rea) = &p.rea {
                origin = format!("REA `{}`", rea.evidence_id);
                if !rea.provider.is_empty() {
                    let _ = write!(origin, ", provider {}", rea.provider);
                }
                if let Some(c) = &rea.original_confidence {
                    let _ = write!(origin, ", original confidence {c}");
                }
            }
            let conf = p.confidence.map(confidence_name).unwrap_or("unknown");
            let auth = p.authority.map(authority_name).unwrap_or("unknown");
            let _ = writeln!(s, "  - `{}`: {operation} ({origin}; confidence {conf}; authority {auth})", p.evidence_id);
            if let Some(summary) = &p.summary {
                let _ = writeln!(s, "    - Summary: {}", summary.replace('\n', " "));
            }
            if let Some(subject) = &p.subject {
                let _ = writeln!(s, "    - Subject: {subject}");
            }
            for limit in &p.limitations {
                let _ = writeln!(s, "    - Limit: {}", limit.replace('\n', " "));
            }
        }
        let _ = writeln!(s);
    }
    if !doc.unknowns.is_empty() {
        let _ = writeln!(s, "## Questions\n");
        for u in &doc.unknowns {
            let _ = writeln!(s, "- `{}` [{}, {}] {}", u.id, severity_name(u.severity), status_name(u.status), u.question.replace('\n', " "));
            if let Some(r) = &u.resolution {
                let _ = writeln!(s, "  - Resolution: {}", r.replace('\n', " "));
            }
        }
        let _ = writeln!(s);
    }
    if !doc.limits.is_empty() {
        let _ = writeln!(s, "## Limits\n");
        for l in &doc.limits {
            let _ = writeln!(s, "- {}", l.replace('\n', " "));
        }
        let _ = writeln!(s);
    }
    s
}

/// The evidence origins of a rule, e.g. `ca (ev_ab…)` or `rea (ev_cd…)`.
pub fn origin_line(c: &Claim) -> String {
    if c.proof.is_empty() {
        return "none".to_string();
    }
    c.proof
        .iter()
        .map(|p| match &p.rea {
            Some(rea) if p.available => {
                if rea.provider.is_empty() {
                    format!("{} (REA `{}`)", p.origin, rea.evidence_id)
                } else {
                    format!("{} (REA `{}`, {})", p.origin, rea.evidence_id, rea.provider)
                }
            }
            _ => format!("{} ({})", p.origin, p.evidence_id),
        })
        .collect::<Vec<_>>()
        .join(", ")
}

fn check_line(c: &Claim) -> String {
    match &c.check {
        None => "none yet".to_string(),
        Some(k) => {
            let result = if k.passed { "passed" } else { "failed" };
            let mut text = format!("check {} ({}, round {}): {result}", k.number, k.id, k.round);
            if let Some(note) = &k.note {
                text.push_str(" — ");
                text.push_str(note);
            }
            text
        }
    }
}

/// How one spec check ended, e.g. `passed, score 100%` or `failed`.
fn spec_check_outcome(k: &ClaimSpecCheck) -> String {
    let result = if k.passed { "passed" } else { "failed" };
    match k.score {
        Some(score) => format!("{result}, score {score:.0}%"),
        None => result.to_string(),
    }
}

/// One spec check citation, e.g. `sc_2 (function_match, passed, score 100%)`.
pub fn spec_check_line(k: &ClaimSpecCheck) -> String {
    format!("{} ({}, {})", k.id, k.kind, spec_check_outcome(k))
}

/// The spec checks linked to a rule (their ids, kinds, results and scores), or `none`.
pub fn spec_checks_line(c: &Claim) -> String {
    if c.spec_checks.is_empty() { "none".to_string() } else { c.spec_checks.iter().map(spec_check_line).collect::<Vec<_>>().join(", ") }
}

fn confidence_name(c: Confidence) -> &'static str {
    match c {
        Confidence::Observed => "observed",
        Confidence::Derived => "derived",
        Confidence::Inferred => "inferred",
    }
}

fn confidence_label(c: Confidence) -> &'static str {
    match c {
        Confidence::Observed => "seen directly",
        Confidence::Derived => "worked out",
        Confidence::Inferred => "best guess",
    }
}

fn authority_name(a: Authority) -> &'static str {
    match a {
        Authority::OriginalFiles => "original-files",
        Authority::OurRun => "our-run",
        Authority::EarlierRecord => "earlier-record",
        Authority::OutsideService => "outside-service",
        Authority::Reasoning => "reasoning",
    }
}

fn severity_name(s: Severity) -> &'static str {
    match s {
        Severity::Low => "low",
        Severity::Medium => "medium",
        Severity::High => "high",
        Severity::Critical => "critical",
    }
}

fn status_name(s: UnknownStatus) -> &'static str {
    match s {
        UnknownStatus::Open => "open",
        UnknownStatus::Investigating => "investigating",
        UnknownStatus::Blocked => "blocked",
        UnknownStatus::Contradicted => "contradicted",
        UnknownStatus::Resolved => "resolved",
    }
}

fn write_if_changed(path: &Path, bytes: &[u8]) -> Result<bool, ToolError> {
    if std::fs::read(path).ok().as_deref() == Some(bytes) {
        return Ok(false);
    }
    write_atomic(path, bytes)?;
    Ok(true)
}

/// Write `spec.md` and `claims.json` into an existing project folder. Unchanged files are not
/// rewritten.
pub fn write_files(project_root: &Path, doc: &ClaimsDoc) -> Result<SpecFiles, ToolError> {
    let json = claims_json(doc)?;
    let markdown = render_spec(doc);
    let spec_path = project_root.join(SPEC_FILE);
    let claims_path = project_root.join(CLAIMS_FILE);
    let a = write_if_changed(&spec_path, markdown.as_bytes())?;
    let b = write_if_changed(&claims_path, json.as_bytes())?;
    let (rules, proved_rules) = counts(doc);
    Ok(SpecFiles {
        spec_path: spec_path.display().to_string(),
        claims_path: claims_path.display().to_string(),
        rules,
        proved_rules,
        assumptions: rules - proved_rules,
        open_unknowns: doc.unknowns.iter().filter(|u| u.status != UnknownStatus::Resolved).count(),
        claims_sha256: sha256_hex(json.as_bytes()),
        changed: a || b,
    })
}

/// Regenerate the spec files for the session's open project from the project's own files.
/// Fails when no project is open.
pub fn write_session(session: &Session) -> Result<SpecFiles, ToolError> {
    let root = session.project.as_ref().map(|p| p.root.clone()).ok_or_else(|| {
        ToolError::invalid("No project is open, so there is nowhere to write the spec.")
            .with_remediation("Open or create a project (.cany), or pass its folder.")
    })?;
    let doc = compute_project(&root)?;
    write_files(&root, &doc)
}

/// Best-effort spec refresh after a finding or question change in a session with an open project.
pub fn refresh_session(session: &Session) {
    if session.project.is_none() {
        return;
    }
    if let Err(e) = write_session(session) {
        log::warn!("spec files were not refreshed: {e}");
    }
}

/// Regenerate `spec.md` and `claims.json` for an existing project folder, even when it has no
/// claim or question yet. Returns `None` when the folder is not a project.
pub fn sync_project(project_root: &Path) -> Result<Option<SpecFiles>, ToolError> {
    if !is_project(project_root) {
        return Ok(None);
    }
    let doc = compute_project(project_root)?;
    write_files(project_root, &doc).map(Some)
}

/// For a build workspace: when its investigation project exists, regenerate `spec.md` and
/// `claims.json` from the project's files (even when empty, so the app's open buttons always find
/// current files) and return the summary. Returns `None` when the folder is not a project.
pub fn sync_workspace(workspace_root: &Path) -> Result<Option<SpecFiles>, ToolError> {
    let project_root = workspace_root.join(INVESTIGATION_DIR);
    if !is_project(&project_root) {
        return Ok(None);
    }
    let doc = compute_project(&project_root)?;
    write_files(&project_root, &doc).map(Some)
}

/// Same as [`sync_workspace`] for an already opened workspace.
pub fn sync_workspace_of(ws: &Workspace) -> Result<Option<SpecFiles>, ToolError> {
    sync_workspace(&ws.root)
}
