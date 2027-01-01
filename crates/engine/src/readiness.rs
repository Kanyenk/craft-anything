//! The study preparation sheet and the build gate.
//!
//! The sheet has three states:
//! - `ready`: at least one proved rule for the target (when there is a target), every rule's
//!   proof is available, and no open high or critical question, assumption or active hypothesis
//!   is left.
//! - `ready_with_assumptions`: no blocking condition, but assumptions, open questions or active
//!   hypotheses remain.
//! - `blocked`: a non-empty target has no proved rule, or has an open high or critical question.
//!
//! A person can force a blocked build with `core_readiness_force`. The decision is saved in
//! `<project>/readiness-decision.json` with its reason, time, author, investigation revision and
//! the digest of the sheet it covers. Any change to the findings, evidence, questions or
//! hypotheses changes the digest, so an old decision no longer opens the gate. Every decision is
//! also kept in `<project>/readiness-decisions.jsonl`; a person can remove a forced decision with
//! `core_readiness_unforce`.
//!
//! At each build start, `spec-pin.json` keeps the rules the build started with, so later changes
//! to the spec are shown beside the sheet. Local barrier counts (`barrier_stats.rs`) show how the
//! gate is used: ready, blocked and forced sheets, refused starts, time to unblock, and build
//! outcomes by class.

use crate::barrier_stats::{self, BarrierStats};
use crate::journal;
use crate::project::{Project, write_atomic};
use crate::session::Session;
use crate::spec::{self, Claim, ClaimStatus, ClaimsDoc, RuleVerification, SPEC_FILE, UnknownSummary};
use crate::tools::investigation_tools::{Finding, HypothesisStatus, Investigation, update_project};
use crate::workspace::{TargetRef, Workspace};
use craft_anything_evidence::{Confidence, ErrorCode, Severity, ToolError, UnknownStatus, sha256_hex};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::path::Path;

pub const DECISION_FILE: &str = "readiness-decision.json";
pub const HISTORY_FILE: &str = "readiness-decisions.jsonl";
pub const PIN_FILE: &str = "spec-pin.json";
pub const PIN_VERSION: u32 = 1;
const DECISION_KIND: &str = "force";
const REVOKE_KIND: &str = "revoke";
const HISTORY_KEEP: usize = 100;
const HISTORY_SHOWN: usize = 20;
const MAX_REASON_CHARS: usize = 2000;

/// The three states of the preparation sheet.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ReadinessState {
    Ready,
    ReadyWithAssumptions,
    Blocked,
}

impl ReadinessState {
    pub fn as_str(self) -> &'static str {
        match self {
            ReadinessState::Ready => "ready",
            ReadinessState::ReadyWithAssumptions => "ready_with_assumptions",
            ReadinessState::Blocked => "blocked",
        }
    }
}

/// A forced decision recorded by a person.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Decision {
    pub decision: String,
    pub reason: String,
    /// UTC time, `YYYY-MM-DDThh:mm:ssZ`.
    pub at: String,
    /// Who forced it (`cli`, `ui`, `mcp`).
    pub by: String,
    pub investigation_revision: u64,
    pub sheet_sha256: String,
}

/// One line of the decision history (a force or a revoke).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DecisionHistoryEntry {
    /// `force` or `revoke`.
    pub action: String,
    /// UTC time, `YYYY-MM-DDThh:mm:ssZ`.
    pub at: String,
    /// Who made the decision (`cli`, `ui`, `mcp`).
    pub by: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reason: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub investigation_revision: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub sheet_sha256: Option<String>,
}

/// The reference copy of the spec saved when a build starts (`spec-pin.json`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct BuildPin {
    pub version: u32,
    /// UTC time when the build started.
    pub at: String,
    pub investigation_revision: u64,
    pub sheet_sha256: String,
    /// True when the build started with a person's forced decision.
    pub forced: bool,
    pub claims: Vec<Claim>,
    pub unknowns: Vec<UnknownSummary>,
    pub hypotheses: Vec<HypothesisView>,
}

/// What the sheet shows about the last build's spec pin.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct BuildPinInfo {
    pub at: String,
    pub investigation_revision: u64,
    pub forced: bool,
    pub sheet_sha256: String,
}

/// One difference between the spec a build started with and the current spec.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct SpecChange {
    /// `new_rule`, `rule_removed`, `rule_changed`, `rule_proved`, `rule_unproved`, `proof_lost`,
    /// `proof_added`, `question_resolved`, `question_opened`, `question_added`,
    /// `hypothesis_settled`, `hypothesis_added`, `hypothesis_reopened` or `hypothesis_removed`.
    pub kind: String,
    /// The rule, question or hypothesis id.
    pub id: String,
    /// The change in one plain sentence.
    pub text: String,
}

/// Counts of the claims.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct RuleCounts {
    pub total: usize,
    pub proved: usize,
    pub assumptions: usize,
    /// Proved rules whose linked check (a build check or a spec check) passed.
    pub verified: usize,
}

/// Counts of the questions.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct UnknownCounts {
    pub total: usize,
    /// Not resolved (open, investigating, blocked or contradicted).
    pub open: usize,
    /// Unresolved and of severity high or critical; these block a build on a target.
    pub blocking: usize,
}

/// A hypothesis as shown on the sheet.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct HypothesisView {
    pub id: String,
    pub claim: String,
    pub status: HypothesisStatus,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub prediction: Option<String>,
}

/// Where the generated spec files live.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct SpecPaths {
    pub spec_path: String,
    pub claims_path: String,
}

/// The preparation sheet: everything the UI, CLI or an agent needs before a build.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct ReadinessSheet {
    pub state: ReadinessState,
    /// True when the build may start: the sheet is not blocked, or a valid forced decision exists.
    pub can_build: bool,
    pub forced: bool,
    /// True when the project rebuilds something (a local target or a website).
    pub has_target: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub target: Option<Value>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub target_label: Option<String>,
    pub rules: RuleCounts,
    pub claims: Vec<Claim>,
    pub hypotheses: Vec<HypothesisView>,
    pub unknowns: Vec<UnknownSummary>,
    pub unknown_counts: UnknownCounts,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub limits: Vec<String>,
    /// Machine codes of what blocks the build: `no_proved_rule`, `open_high_unknown`.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub blocked_by: Vec<String>,
    /// Plain sentences for what blocks the build.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub reasons: Vec<String>,
    /// What to do next while the sheet is blocked and not forced.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub next: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub spec: Option<SpecPaths>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub decision: Option<Decision>,
    /// True when a saved decision exists but covers an older sheet.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub decision_stale: bool,
    /// The saved decision that no longer covers this sheet, when it can be read.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub stale_decision: Option<Decision>,
    /// The newest decisions first (at most 20): forces and revokes.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub decision_history: Vec<DecisionHistoryEntry>,
    /// The spec reference saved when the last build started.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub build_pin: Option<BuildPinInfo>,
    /// What changed in the spec since that build started.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub pin_changes: Vec<SpecChange>,
    /// Local counts of how the barrier is used in this workspace.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub effect: Option<BarrierStats>,
    pub investigation_revision: u64,
    /// Digest of the claims, target and hypotheses this sheet describes.
    pub sheet_sha256: String,
}

#[derive(Clone)]
struct TargetCtx {
    has_target: bool,
    target: Option<Value>,
    target_label: Option<String>,
}

impl TargetCtx {
    fn none() -> Self {
        TargetCtx { has_target: false, target: None, target_label: None }
    }

    fn from_workspace(ws: &Workspace) -> Self {
        match &ws.manifest.target {
            TargetRef::None => Self::none(),
            t => TargetCtx { has_target: true, target: serde_json::to_value(t).ok(), target_label: Some(t.label()) },
        }
    }
}

fn is_blocking_unknown(u: &UnknownSummary) -> bool {
    u.status != UnknownStatus::Resolved && u.severity >= Severity::High
}

fn active_hypothesis(status: HypothesisStatus) -> bool {
    matches!(status, HypothesisStatus::Testing | HypothesisStatus::Supported)
}

fn evaluate_doc(
    doc: ClaimsDoc,
    inv: &Investigation,
    target: TargetCtx,
    project_root: Option<&Path>,
    stats_root: Option<&Path>,
) -> Result<ReadinessSheet, ToolError> {
    let (total, proved) = spec::counts(&doc);
    let assumptions = total - proved;
    let verified = doc.claims.iter().filter(|c| c.verification == RuleVerification::Verified).count();
    let unknown_total = doc.unknowns.len();
    let open_unknowns = doc.unknowns.iter().filter(|u| u.status != UnknownStatus::Resolved).count();
    let blocking_unknowns: Vec<&UnknownSummary> = doc.unknowns.iter().filter(|u| is_blocking_unknown(u)).collect();
    let blocking_count = blocking_unknowns.len();
    let hypotheses: Vec<HypothesisView> = inv
        .hypotheses
        .iter()
        .map(|h| HypothesisView { id: h.id.clone(), claim: h.claim.clone(), status: h.status, prediction: h.prediction.clone() })
        .collect();
    let active = hypotheses.iter().filter(|h| active_hypothesis(h.status)).count();

    // Only the study itself is digested: findings (with their proofs and checks), questions,
    // limits, target and hypotheses. Revision numbers and timestamps are left out, so saving a
    // handoff, plan or brief note does not expire a forced decision.
    let digest_input = json!({
        "claims": &doc.claims,
        "unknowns": &doc.unknowns,
        "limits": &doc.limits,
        "has_target": target.has_target,
        "target": &target.target,
        "hypotheses": &hypotheses,
    });
    let digest = sha256_hex(serde_json::to_string(&digest_input).unwrap_or_default().as_bytes());

    let mut blocked_by = Vec::new();
    let mut reasons = Vec::new();
    if target.has_target && proved == 0 {
        blocked_by.push("no_proved_rule".to_string());
        reasons.push(if total == 0 {
            "No rule is proved yet: no finding has been recorded for this target.".to_string()
        } else {
            "No rule is proved yet: no finding has an available proof with observed or derived confidence.".to_string()
        });
    }
    if target.has_target && !blocking_unknowns.is_empty() {
        blocked_by.push("open_high_unknown".to_string());
        for u in &blocking_unknowns {
            let severity = match u.severity {
                Severity::High => "high",
                Severity::Critical => "critical",
                _ => "high",
            };
            reasons.push(format!("Open {severity} question: {}", u.question.replace('\n', " ")));
        }
    }

    let state = if !blocked_by.is_empty() {
        ReadinessState::Blocked
    } else if assumptions > 0 || open_unknowns > 0 || active > 0 {
        ReadinessState::ReadyWithAssumptions
    } else {
        ReadinessState::Ready
    };

    let mut decision = None;
    let mut stale_decision = None;
    let mut decision_stale = false;
    let mut decision_history = Vec::new();
    if let Some(root) = project_root {
        let path = root.join(DECISION_FILE);
        if let Ok(bytes) = std::fs::read(&path) {
            match serde_json::from_slice::<Decision>(&bytes) {
                Ok(d) if d.decision == DECISION_KIND && d.sheet_sha256 == digest => decision = Some(d),
                Ok(d) if d.decision == DECISION_KIND => {
                    decision_stale = true;
                    stale_decision = Some(d);
                }
                _ => decision_stale = true,
            }
        }
        decision_history = read_history(root);
    }
    let (build_pin, pin_changes) = match project_root {
        Some(root) => pin_info_and_changes(root, &doc, &hypotheses),
        None => (None, Vec::new()),
    };
    let effect = stats_root.map(barrier_stats::load);
    let forced = decision.is_some();
    let can_build = state != ReadinessState::Blocked || forced;
    let next = (!can_build).then(|| {
        "Record a finding backed by evidence (core_finding_record) and write the spec (core_spec_write), settle open high questions, or let the person force this build (core_readiness_force).".to_string()
    });
    let spec = project_root
        .map(|root| SpecPaths { spec_path: root.join(SPEC_FILE).display().to_string(), claims_path: root.join(spec::CLAIMS_FILE).display().to_string() });

    Ok(ReadinessSheet {
        state,
        can_build,
        forced,
        has_target: target.has_target,
        target: target.target,
        target_label: target.target_label,
        rules: RuleCounts { total, proved, assumptions, verified },
        claims: doc.claims,
        hypotheses,
        unknowns: doc.unknowns,
        unknown_counts: UnknownCounts { total: unknown_total, open: open_unknowns, blocking: blocking_count },
        limits: doc.limits,
        blocked_by,
        reasons,
        next,
        spec,
        decision,
        decision_stale,
        stale_decision,
        decision_history,
        build_pin,
        pin_changes,
        effect,
        investigation_revision: inv.revision,
        sheet_sha256: digest,
    })
}

/// Evaluate a project folder with the workspace that holds it, when there is one.
pub fn evaluate_project_with_workspace(project_root: &Path, workspace: Option<&Workspace>) -> Result<ReadinessSheet, ToolError> {
    let doc = spec::compute_project(project_root)?;
    let inv = spec::load_investigation(project_root);
    let target = workspace.map(TargetCtx::from_workspace).unwrap_or_else(TargetCtx::none);
    let stats_root = workspace.map(|w| w.root.as_path()).or(Some(project_root));
    evaluate_doc(doc, &inv, target, Some(project_root), stats_root)
}

/// Evaluate a build workspace's investigation project.
pub fn evaluate_workspace(ws: &Workspace) -> Result<ReadinessSheet, ToolError> {
    evaluate_project_with_workspace(&ws.investigation_dir(), Some(ws))
}

/// Evaluate the session: its open project (read from the project's files, with its workspace
/// target when it has one), or its in-memory ledger and unknowns when no project is open.
pub fn evaluate_session(session: &Session) -> Result<ReadinessSheet, ToolError> {
    if let Some(root) = session.project.as_ref().map(|p| p.root.clone()) {
        let workspace = spec::workspace_of_project(&root);
        return evaluate_project_with_workspace(&root, workspace.as_ref());
    }
    let doc = spec::compute_session(session)?;
    let inv = crate::tools::investigation_tools::load(session);
    evaluate_doc(doc, &inv, TargetCtx::none(), None, None)
}

fn checked_reason(reason: &str) -> Result<String, ToolError> {
    let reason = reason.trim();
    if reason.is_empty() {
        return Err(ToolError::invalid("A forced build needs a reason.").with_remediation("Say why the build may start before the sheet is ready."));
    }
    if reason.chars().count() > MAX_REASON_CHARS {
        return Err(ToolError::invalid(format!("The reason is too long (at most {MAX_REASON_CHARS} characters).")));
    }
    Ok(reason.to_string())
}

/// Record a person's decision to build even though the sheet is blocked. The project folder is
/// created when it is a workspace's missing `investigation.cany`, so the decision has a place.
/// Returns the sheet again, now `forced: true`.
pub fn force_project(project_root: &Path, workspace: Option<&Workspace>, reason: &str, by: &str) -> Result<ReadinessSheet, ToolError> {
    let reason = checked_reason(reason)?;
    let detected = workspace.is_none().then(|| spec::workspace_of_project(project_root)).flatten();
    let workspace = workspace.or(detected.as_ref());
    // Keep spec.md and claims.json in step with the sheet the person is forcing.
    spec::sync_project(project_root)?;
    let before = evaluate_project_with_workspace(project_root, workspace)?;
    if before.state != ReadinessState::Blocked {
        return Err(ToolError::invalid(format!("The preparation sheet is {}, not blocked, so there is nothing to force.", before.state.as_str()))
            .with_remediation("The build can start without a forced decision; read the sheet with core_readiness_show."));
    }
    if before.forced {
        return Ok(before);
    }
    // Only a blocked sheet needs a place for the decision: a workspace's missing investigation
    // project is created here, in the normal layout, and gets its empty spec files.
    let created = !spec::is_project(project_root);
    spec::ensure_project(project_root)?;
    if created {
        spec::sync_project(project_root)?;
    }
    let (_, date, time) = journal::now_utc();
    let decision = Decision {
        decision: DECISION_KIND.to_string(),
        reason,
        at: format!("{date}T{time}Z"),
        by: by.to_string(),
        investigation_revision: before.investigation_revision,
        sheet_sha256: before.sheet_sha256.clone(),
    };
    let mut text = serde_json::to_string_pretty(&decision).map_err(|e| ToolError::internal(format!("{DECISION_FILE}: {e}")))?;
    text.push('\n');
    write_atomic(&project_root.join(DECISION_FILE), text.as_bytes())?;
    append_history(
        project_root,
        DecisionHistoryEntry {
            action: DECISION_KIND.to_string(),
            at: decision.at.clone(),
            by: decision.by.clone(),
            reason: Some(decision.reason.clone()),
            investigation_revision: Some(decision.investigation_revision),
            sheet_sha256: Some(decision.sheet_sha256.clone()),
        },
    );
    let stats_root = workspace.map(|w| w.root.as_path()).unwrap_or(project_root);
    barrier_stats::record_force(stats_root);
    // Read the sheet again, so it carries the new history and counts.
    evaluate_project_with_workspace(project_root, workspace)
}

/// Force a build workspace's blocked preparation sheet.
pub fn force_workspace(ws: &Workspace, reason: &str, by: &str) -> Result<ReadinessSheet, ToolError> {
    force_project(&ws.investigation_dir(), Some(ws), reason, by)
}

/// Remove a saved forced decision (active or expired) and keep a revoke line in the history.
pub fn revoke_project(project_root: &Path, workspace: Option<&Workspace>, by: &str) -> Result<ReadinessSheet, ToolError> {
    let detected = workspace.is_none().then(|| spec::workspace_of_project(project_root)).flatten();
    let workspace = workspace.or(detected.as_ref());
    spec::sync_project(project_root)?;
    let before = evaluate_project_with_workspace(project_root, workspace)?;
    if before.decision.is_none() && !before.decision_stale {
        return Err(ToolError::invalid("No forced decision is saved for this study, so there is nothing to remove.")
            .with_remediation("A blocked sheet stays blocked until a person forces it with core_readiness_force."));
    }
    let path = project_root.join(DECISION_FILE);
    match std::fs::remove_file(&path) {
        Ok(()) => {}
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
        Err(e) => return Err(ToolError::io(path.display(), e)),
    }
    append_history(
        project_root,
        DecisionHistoryEntry {
            action: REVOKE_KIND.to_string(),
            at: now_utc(),
            by: by.to_string(),
            reason: None,
            investigation_revision: Some(before.investigation_revision),
            sheet_sha256: Some(before.sheet_sha256.clone()),
        },
    );
    evaluate_project_with_workspace(project_root, workspace)
}

/// Remove a build workspace's forced decision.
pub fn unforce_workspace(ws: &Workspace, by: &str) -> Result<ReadinessSheet, ToolError> {
    revoke_project(&ws.investigation_dir(), Some(ws), by)
}

fn now_utc() -> String {
    let (_, date, time) = journal::now_utc();
    format!("{date}T{time}Z")
}

fn read_history(root: &Path) -> Vec<DecisionHistoryEntry> {
    let Ok(text) = std::fs::read_to_string(root.join(HISTORY_FILE)) else { return Vec::new() };
    let mut entries: Vec<DecisionHistoryEntry> = text.lines().filter_map(|l| serde_json::from_str(l).ok()).collect();
    entries.reverse();
    entries.truncate(HISTORY_SHOWN);
    entries
}

/// Append a decision to the history file. The history is informational: a failed write is logged
/// and never undoes the decision itself.
fn append_history(root: &Path, entry: DecisionHistoryEntry) {
    let path = root.join(HISTORY_FILE);
    let mut entries: Vec<DecisionHistoryEntry> = std::fs::read_to_string(&path)
        .ok()
        .into_iter()
        .flat_map(|text| text.lines().filter_map(|l| serde_json::from_str::<DecisionHistoryEntry>(l).ok()).collect::<Vec<_>>())
        .collect();
    entries.push(entry);
    let start = entries.len().saturating_sub(HISTORY_KEEP);
    let mut text = String::new();
    for e in &entries[start..] {
        if let Ok(line) = serde_json::to_string(e) {
            text.push_str(&line);
            text.push('\n');
        }
    }
    if let Err(e) = write_atomic(&path, text.as_bytes()) {
        log::warn!("Couldn't save the readiness decision history ({}): {}", path.display(), e.message);
    }
}

/// Save the current spec as the reference of the build that starts now (`spec-pin.json`). Returns
/// `None` when the workspace has no investigation project yet.
pub fn pin_build(ws: &Workspace) -> Result<Option<BuildPin>, ToolError> {
    let project_root = ws.investigation_dir();
    if !spec::is_project(&project_root) {
        return Ok(None);
    }
    spec::sync_project(&project_root)?;
    let sheet = evaluate_project_with_workspace(&project_root, Some(ws))?;
    let pin = BuildPin {
        version: PIN_VERSION,
        at: now_utc(),
        investigation_revision: sheet.investigation_revision,
        sheet_sha256: sheet.sheet_sha256.clone(),
        forced: sheet.forced,
        claims: sheet.claims.clone(),
        unknowns: sheet.unknowns.clone(),
        hypotheses: sheet.hypotheses.clone(),
    };
    let mut text = serde_json::to_string_pretty(&pin).map_err(|e| ToolError::internal(format!("{PIN_FILE}: {e}")))?;
    text.push('\n');
    write_atomic(&project_root.join(PIN_FILE), text.as_bytes())?;
    Ok(Some(pin))
}

fn pin_info_and_changes(root: &Path, doc: &ClaimsDoc, hypotheses: &[HypothesisView]) -> (Option<BuildPinInfo>, Vec<SpecChange>) {
    let Ok(bytes) = std::fs::read(root.join(PIN_FILE)) else { return (None, Vec::new()) };
    let Ok(pin) = serde_json::from_slice::<BuildPin>(&bytes) else { return (None, Vec::new()) };
    let info =
        BuildPinInfo { at: pin.at.clone(), investigation_revision: pin.investigation_revision, forced: pin.forced, sheet_sha256: pin.sheet_sha256.clone() };
    let changes = spec_changes(&pin.claims, &pin.unknowns, &pin.hypotheses, &doc.claims, &doc.unknowns, hypotheses);
    (Some(info), changes)
}

fn one_line(text: &str) -> String {
    text.trim().replace('\n', " ")
}

/// What changed between the spec a build started with and the current sheet: new or removed
/// rules, changed status or proof, settled or new questions and hypotheses.
fn spec_changes(
    was_claims: &[Claim],
    was_unknowns: &[UnknownSummary],
    was_hypotheses: &[HypothesisView],
    claims: &[Claim],
    unknowns: &[UnknownSummary],
    hypotheses: &[HypothesisView],
) -> Vec<SpecChange> {
    let mut out = Vec::new();
    let change = |kind: &str, id: &str, text: String| SpecChange { kind: kind.into(), id: id.into(), text };
    for claim in claims {
        let Some(old) = was_claims.iter().find(|c| c.id == claim.id) else {
            out.push(change("new_rule", &claim.id, format!("New rule {} ({}): {}", claim.id, claim.status.as_str(), one_line(&claim.statement))));
            continue;
        };
        if old.statement.trim() != claim.statement.trim() {
            out.push(change("rule_changed", &claim.id, format!("Rule {} changed: {}", claim.id, one_line(&claim.statement))));
        }
        if old.status != claim.status {
            if claim.status == ClaimStatus::Proved {
                out.push(change("rule_proved", &claim.id, format!("Rule {} is now proved.", claim.id)));
            } else {
                out.push(change("rule_unproved", &claim.id, format!("Rule {} is now an assumption.", claim.id)));
            }
        }
        let lost: Vec<&str> = old
            .proof
            .iter()
            .filter(|p| p.available)
            .filter(|p| !claim.proof.iter().any(|q| q.evidence_id == p.evidence_id && q.available))
            .map(|p| p.evidence_id.as_str())
            .collect();
        if !lost.is_empty() {
            out.push(change("proof_lost", &claim.id, format!("Rule {} lost its proof: {}.", claim.id, lost.join(", "))));
        }
        let added: Vec<&str> = claim
            .proof
            .iter()
            .filter(|p| p.available)
            .filter(|p| !old.proof.iter().any(|q| q.evidence_id == p.evidence_id && q.available))
            .map(|p| p.evidence_id.as_str())
            .collect();
        if !added.is_empty() {
            out.push(change("proof_added", &claim.id, format!("Rule {} has a new proof: {}.", claim.id, added.join(", "))));
        }
    }
    for claim in was_claims {
        if !claims.iter().any(|c| c.id == claim.id) {
            out.push(change("rule_removed", &claim.id, format!("Rule {} is no longer in the spec: {}", claim.id, one_line(&claim.statement))));
        }
    }
    for u in unknowns {
        match was_unknowns.iter().find(|o| o.id == u.id) {
            None => {
                if u.status != UnknownStatus::Resolved {
                    out.push(change("question_added", &u.id, format!("New open question: {}", one_line(&u.question))));
                }
            }
            Some(old) => {
                let was_open = old.status != UnknownStatus::Resolved;
                let is_open = u.status != UnknownStatus::Resolved;
                if was_open && !is_open {
                    out.push(change("question_resolved", &u.id, format!("Question resolved: {}", one_line(&u.question))));
                } else if !was_open && is_open {
                    out.push(change("question_opened", &u.id, format!("Question open again: {}", one_line(&u.question))));
                }
            }
        }
    }
    for h in hypotheses {
        match was_hypotheses.iter().find(|o| o.id == h.id) {
            None => out.push(change("hypothesis_added", &h.id, format!("New hypothesis: {}", one_line(&h.claim)))),
            Some(old) => {
                if active_hypothesis(old.status) && !active_hypothesis(h.status) {
                    out.push(change("hypothesis_settled", &h.id, format!("Hypothesis settled: {}", one_line(&h.claim))));
                } else if !active_hypothesis(old.status) && active_hypothesis(h.status) {
                    out.push(change("hypothesis_reopened", &h.id, format!("Hypothesis active again: {}", one_line(&h.claim))));
                }
            }
        }
    }
    for h in was_hypotheses {
        if !hypotheses.iter().any(|cur| cur.id == h.id) {
            out.push(change("hypothesis_removed", &h.id, format!("Hypothesis removed: {}", one_line(&h.claim))));
        }
    }
    out
}

/// Check that every evidence id exists in the project store and passes its integrity check.
fn check_evidence(project: &Project, ids: &[String]) -> Result<(), ToolError> {
    for id in ids {
        let ev = project.load_evidence(id).map_err(|_| {
            ToolError::invalid(format!("Evidence {id} is not available in the project store."))
                .with_remediation("Choose evidence ids that the project still holds.")
        })?;
        if !ev.verify() {
            return Err(ToolError::invalid(format!("Evidence {id} failed its integrity check.")).with_remediation("Record the evidence again, then cite it."));
        }
    }
    Ok(())
}

fn resolved_project(project_root: &Path) -> Result<std::path::PathBuf, ToolError> {
    let (root, _workspace) = spec::resolve_project_path(project_root)?;
    if !spec::is_project(&root) {
        return Err(ToolError::invalid("This project has no study records yet, so there is nothing to change.")
            .with_remediation("Run a study first, so the rule or the answer can cite its evidence."));
    }
    Ok(root)
}

/// Record a finding (a rule) in a project folder from the app's project page, with the person's
/// evidence ids. The spec files refresh at once. Returns the new finding id and revision.
pub fn record_rule(project_root: &Path, statement: &str, evidence_ids: &[String], confidence: Confidence) -> Result<Value, ToolError> {
    let statement = statement.trim();
    if statement.is_empty() {
        return Err(ToolError::invalid("A rule needs a statement.").with_remediation("Say what the builder must follow."));
    }
    if evidence_ids.is_empty() {
        return Err(ToolError::invalid("A rule must cite at least one evidence record.").with_remediation("Choose the evidence that proves it."));
    }
    let root = resolved_project(project_root)?;
    let project = Project::open(&root)?;
    check_evidence(&project, evidence_ids)?;
    // Take the same update lock as the investigation tools and allocate the id from the current
    // state, so a concurrent builder edit is never overwritten.
    let (inv, id) = update_project(&root, |inv| {
        let id = format!("fnd_{}", inv.findings.len() + 1);
        inv.findings.push(Finding { id: id.clone(), statement: statement.to_string(), evidence_ids: evidence_ids.to_vec(), confidence });
        Ok(id)
    })?;
    spec::sync_project(&root)?;
    Ok(json!({"finding_id": id, "revision": inv.revision}))
}

/// Resolve an open question in a project folder from the app's project page: a resolution and at
/// least one evidence record that answers it. The spec files refresh at once.
pub fn resolve_unknown(project_root: &Path, unknown_id: &str, resolution: &str, evidence_ids: &[String]) -> Result<Value, ToolError> {
    let resolution = resolution.trim();
    if resolution.is_empty() {
        return Err(ToolError::invalid("A resolved question needs a resolution.").with_remediation("Say how the question was settled."));
    }
    if evidence_ids.is_empty() {
        return Err(ToolError::invalid("A resolved question must cite at least one evidence record.").with_remediation("Choose the evidence that answers it."));
    }
    let root = resolved_project(project_root)?;
    let project = Project::open(&root)?;
    check_evidence(&project, evidence_ids)?;
    let current = project
        .load_unknowns()?
        .into_iter()
        .find(|u| u.id == unknown_id)
        .ok_or_else(|| ToolError::invalid(format!("No open question {unknown_id} in this project.")))?;
    if current.status == UnknownStatus::Resolved {
        return Err(ToolError::invalid(format!("Question {unknown_id} is already resolved.")).with_remediation("Choose a question that is still open."));
    }
    let mut next = current.clone();
    next.status = UnknownStatus::Resolved;
    next.resolution = Some(resolution.to_string());
    next.evidence_for = evidence_ids.to_vec();
    let mut updated = current.clone();
    updated.apply_update(current.revision, next)?;
    project.store_unknown(&updated)?;
    spec::sync_project(&root)?;
    serde_json::to_value(&updated).map_err(|e| ToolError::internal(e.to_string()))
}

/// The refusal a build gets when the preparation sheet is blocked and not forced.
pub fn blocked_error(sheet: &ReadinessSheet) -> ToolError {
    let why = if sheet.reasons.is_empty() { "the preparation sheet is blocked".to_string() } else { sheet.reasons.join(" ") };
    ToolError::new(ErrorCode::ConsentRequired, format!("This build cannot start: {why}"))
        .with_remediation(
            "Read the preparation sheet with core_readiness_show. Record a finding backed by evidence with core_finding_record and write the spec with core_spec_write, or let the person force the build in the app or with core_readiness_force in the CLI.",
        )
        .with_details(json!({
            "reason": "preparation_blocked",
            "state": sheet.state,
            "blocked_by": sheet.blocked_by,
            "proved_rules": sheet.rules.proved,
            "assumptions": sheet.rules.assumptions,
            "open_high_unknowns": sheet.unknown_counts.blocking,
            "investigation_revision": sheet.investigation_revision,
            "sheet_sha256": sheet.sheet_sha256,
            "spec": sheet.spec.as_ref().map(|s| s.spec_path.clone()),
            "claims": sheet.spec.as_ref().map(|s| s.claims_path.clone()),
            "next": sheet.next,
        }))
}
