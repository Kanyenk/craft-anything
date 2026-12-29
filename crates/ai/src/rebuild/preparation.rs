//! The preparation gate before a build, and the spec note added to the builder's brief.
//!
//! A build on a non-empty target does not start without at least one proved rule in the study
//! spec, and never while an open high or critical question remains, unless a person recorded a
//! forced decision for the current sheet (`core_readiness_force`). The gate runs before a run is
//! queued and again when it starts, so a queued run sees a sheet that changed while it waited.

use craft_anything_engine::barrier_stats;
use craft_anything_engine::readiness::{self, ReadinessSheet, ReadinessState};
use craft_anything_engine::spec::{self, ClaimStatus, RuleVerification};
use craft_anything_engine::workspace::Workspace;
use craft_anything_evidence::{Confidence, ToolError, UnknownStatus};

/// Keep the spec files current, then refuse a blocked build with a `ConsentRequired` error
/// whose details name the reason `preparation_blocked`. A refusal is counted locally; an
/// allowed check is counted only when the worker really starts ([`record_start`]).
pub(super) fn require_ready(ws: &Workspace) -> Result<ReadinessSheet, ToolError> {
    spec::sync_workspace_of(ws)?;
    let sheet = readiness::evaluate_workspace(ws)?;
    if sheet.can_build {
        Ok(sheet)
    } else {
        barrier_stats::record_gate(&ws.root, sheet.state, false, false);
        Err(readiness::blocked_error(&sheet))
    }
}

/// Count the build that really starts now, once the builder and extractor were found and the
/// worker thread exists and waits for its start signal.
pub(super) fn record_start(ws: &Workspace, sheet: &ReadinessSheet) {
    barrier_stats::record_gate(&ws.root, sheet.state, sheet.forced, true);
    if sheet.has_target {
        barrier_stats::record_build_start(&ws.root, sheet.forced);
    }
}

/// One plain line on how many proved rules a passing check verified (a build check or a spec
/// check), or `None` when the study has no proved rule.
pub(super) fn rule_check_note(ws: &Workspace) -> Option<String> {
    let _ = spec::sync_workspace_of(ws);
    let sheet = readiness::evaluate_workspace(ws).ok()?;
    let proved: Vec<_> = sheet.claims.iter().filter(|c| c.status == ClaimStatus::Proved).collect();
    if proved.is_empty() {
        return None;
    }
    let verified = proved.iter().filter(|c| c.verification == RuleVerification::Verified).count();
    let mut text = format!("{verified} of {} proved rule(s) verified by a passing check.", proved.len());
    let unchecked: Vec<&str> = proved.iter().filter(|c| c.verification == RuleVerification::Untested).map(|c| c.id.as_str()).collect();
    let failed: Vec<&str> = proved.iter().filter(|c| c.verification == RuleVerification::Gap).map(|c| c.id.as_str()).collect();
    if !unchecked.is_empty() {
        text.push_str(&format!(" No check recorded for {}.", unchecked.join(", ")));
    }
    if !failed.is_empty() {
        text.push_str(&format!(" Check failed for {}.", failed.join(", ")));
    }
    Some(text)
}

/// The spec note for the builder brief, or `None` when the investigation has nothing to say yet
/// (no rule and no open question). It is cut to fit `max_bytes` (UTF-8 bytes), so the brief
/// grows by at most the share it was given.
pub(super) fn brief_note(ws: &Workspace, max_bytes: usize) -> Option<String> {
    let _ = spec::sync_workspace_of(ws);
    let sheet = readiness::evaluate_workspace(ws).ok()?;
    let has_open_question = sheet.unknowns.iter().any(|u| u.status != UnknownStatus::Resolved);
    // A forced empty sheet still needs its note: the builder must know the study is blocked and
    // that a person chose to build anyway, and where the (empty) spec files are.
    if sheet.claims.is_empty() && !has_open_question && !sheet.forced {
        return None;
    }
    let state = match (sheet.state, sheet.forced) {
        (ReadinessState::Blocked, true) => "blocked, forced by the person",
        (ReadinessState::Blocked, false) => "blocked",
        (ReadinessState::ReadyWithAssumptions, _) => "ready_with_assumptions",
        (ReadinessState::Ready, _) => "ready",
    };
    let spec_ref = format!("{}/{}", spec::INVESTIGATION_DIR, spec::SPEC_FILE);
    let mut text = format!(
        "\n\nSpec ({spec_ref} and {}): {} rule(s), {} proved, {} assumption(s), {} open question(s); preparation: {state}. Follow proved rules; treat assumptions as unproved and say so in your reply. Check an evidence id with core_evidence_browse. Record new proved rules with core_finding_record and update the spec with core_spec_write. Record the check that verified a proved rule with core_spec_rule_check, core_spec_function_match or core_spec_web_replay (Core toolset).",
        spec::CLAIMS_FILE,
        sheet.rules.total,
        sheet.rules.proved,
        sheet.rules.assumptions,
        sheet.unknown_counts.open
    );
    for claim in &sheet.claims {
        let proof = if claim.proof.is_empty() {
            "none".to_string()
        } else {
            claim
                .proof
                .iter()
                .map(|p| {
                    if !p.available {
                        format!("{} unavailable", p.evidence_id)
                    } else {
                        let op = p.operation.as_deref().map(|o| format!(" {o}")).unwrap_or_default();
                        format!("{} ({}{op})", p.evidence_id, p.origin)
                    }
                })
                .collect::<Vec<_>>()
                .join(", ")
        };
        let limits = if claim.limitations.is_empty() { String::new() } else { format!("; limits: {}", claim.limitations.join("; ")) };
        let check = match &claim.check {
            None => String::new(),
            Some(k) => format!(", checked: check {} ({}, round {}; {})", k.number, k.id, k.round, if k.passed { "passed" } else { "failed" }),
        };
        let spec_checks = if claim.spec_checks.is_empty() { String::new() } else { format!(", spec check: {}", spec::spec_checks_line(claim)) };
        text.push_str(&format!(
            "\n- [{}] {} ({}, verification: {}{check}{spec_checks}; proof: {proof}{limits})",
            claim.status.as_str(),
            claim.statement.trim().replace('\n', " "),
            confidence_word(claim.confidence),
            claim.verification.as_str(),
        ));
    }
    for u in sheet.unknowns.iter().filter(|u| u.status != UnknownStatus::Resolved) {
        text.push_str(&format!("\n- Open {} question: {}", severity_word(u.severity), u.question.replace('\n', " ")));
    }
    let more = format!("\n- ... more in {spec_ref}");
    fit(text, max_bytes, &more)
}

fn confidence_word(c: Confidence) -> &'static str {
    match c {
        Confidence::Observed => "observed",
        Confidence::Derived => "derived",
        Confidence::Inferred => "inferred",
    }
}

fn severity_word(s: craft_anything_evidence::Severity) -> &'static str {
    use craft_anything_evidence::Severity::*;
    match s {
        Low => "low",
        Medium => "medium",
        High => "high",
        Critical => "critical",
    }
}

/// Cut `text` to at most `max_bytes` bytes without splitting a UTF-8 character, marking the cut
/// with `more` (which points to the full spec file).
fn fit(mut text: String, max_bytes: usize, more: &str) -> Option<String> {
    if max_bytes < 96 {
        return None;
    }
    if text.len() <= max_bytes {
        return Some(text);
    }
    if max_bytes <= more.len() + 40 {
        return None;
    }
    let mut cut = max_bytes - more.len();
    while !text.is_char_boundary(cut) {
        cut -= 1;
    }
    text.truncate(cut);
    if let Some(pos) = text.rfind('\n')
        && pos > cut / 2
    {
        text.truncate(pos);
    }
    text.push_str(more);
    Some(text)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::rebuild::kinds::{BriefCx, KindRegistry};
    use crate::rebuild::tools::specs;
    use crate::rebuild::{RebuildRun, RunOptions, RunSet, StandIns, Started};
    use craft_anything_engine::project::{Project, Purpose};
    use craft_anything_engine::workspace::TargetRef;
    use craft_anything_engine::{CallOptions, Caller, Consent, Engine};
    use craft_anything_evidence::{Environment, EvidenceBuilder, Subject};
    use serde_json::{Value, json};
    use std::path::Path;

    fn engine_with_local_backend() -> std::sync::Arc<Engine> {
        let mut s = craft_anything_engine::testing::session();
        let mut ai = crate::AiConfig::default();
        ai.upsert(crate::BackendEntry {
            config: crate::BackendConfig {
                name: "Local".into(),
                kind: crate::BackendKind::OpenaiCompatible,
                model: "qwen3:8b".into(),
                // Nothing listens there: the run only has to start and write its feed.
                base_url: Some("http://127.0.0.1:0/v1".into()),
                ssh_host: None,
                enabled: true,
            },
            options: Default::default(),
        });
        s.settings.ai = ai.to_table().unwrap();
        s.settings.save_to(&s.config_dir().join("config.toml")).unwrap();
        Engine::shared(s, specs())
    }

    fn rea_evidence() -> craft_anything_evidence::Evidence {
        EvidenceBuilder::new(
            "inspect_pe_imports",
            Subject { kind: "native".into(), sha256: Some("a".repeat(64)), name: Some("target.bin".into()) },
            Environment {
                clean_room: false,
                engine: "rea".into(),
                engine_version: Some("Ghidra 11.4".into()),
                host: "windows-x86_64".into(),
                language_id: None,
            },
        )
        .result(json!({
            "source": "rea",
            "evidence_id": format!("ev_{}", "11".repeat(32)),
            "operation": "inspect_pe_imports",
            "provider": {"id": "ghidra", "name": "Ghidra", "version": "11.4"},
            "rea_confidence": "observed",
            "rea_authority": "shipped-artifact",
        }))
        .summary("Imported from REA: 1 import.")
        .confidence(Confidence::Derived)
        .authority(craft_anything_evidence::Authority::OriginalFiles)
        .limitation(craft_anything_evidence::Limitation::new("imports", "imports may be bound at load"))
        .target_content(true)
        .build()
        .unwrap()
    }

    struct Fixture {
        dir: tempfile::TempDir,
        ws: Workspace,
        project: Project,
        evidence_id: String,
    }

    fn workspace_with_one_proved_rule(name: &str) -> Fixture {
        let dir = tempfile::tempdir().unwrap();
        let target = dir.path().join("target.bin");
        std::fs::write(&target, b"MZ").unwrap();
        let ws = Workspace::create(&dir.path().join("projects"), name, "Study a program", TargetRef::Local { path: target }).unwrap();
        let project = Project::create(&ws.investigation_dir(), name, Purpose::default()).unwrap();
        let ev = rea_evidence();
        project.store_evidence(&ev).unwrap();
        let mut session = craft_anything_engine::testing::session();
        session.open_project(project.clone()).unwrap();
        let e = Engine::new(session);
        let call = |id: &str, p: Value| e.call(id, p, CallOptions::new(Caller::Cli)).unwrap().to_json();
        let found = call(
            "core_finding_record",
            json!({
                "statement": "The program imports CreateFileW.",
                "evidence_ids": [ev.id],
                "confidence": "derived"
            }),
        );
        assert_eq!(found["result"]["finding_id"], "fnd_1", "{found}");
        call("core_spec_write", json!({}));
        Fixture { dir, ws, project, evidence_id: ev.id }
    }

    fn brief_for(ws: &Workspace) -> String {
        let kinds = KindRegistry::built_in();
        let kind = kinds.get("app").unwrap();
        let cx = BriefCx { ws, deep: true, ghidra: false, editor: None, assets: false, image_model: None, sees_pictures: true, sandboxed: false };
        super::super::brief::brief(kind.as_ref(), &cx, None)
    }

    #[test]
    fn the_builder_brief_carries_the_spec_and_points_to_it() {
        let f = workspace_with_one_proved_rule("Probe");
        let ws = Workspace::open(&f.ws.root).unwrap();
        let text = brief_for(&ws);
        assert!(text.contains("Spec (investigation.cany/spec.md and claims.json)"), "brief has the spec section");
        assert!(text.contains("The program imports CreateFileW."), "{text}");
        assert!(text.contains("[proved]"));
        assert!(text.contains("ev_"), "the proof id is named");
        assert!(text.contains("rea inspect_pe_imports"), "the REA origin is named");
        assert!(text.contains("imports may be bound at load"), "limits are named");
        assert!(text.contains("preparation: ready"), "{text}");
        assert!(f.project.root.join(spec::SPEC_FILE).is_file());
        assert!(f.project.root.join(spec::CLAIMS_FILE).is_file());

        // The section is cut to at most a tenth of the brief's own length.
        let prefix_len = text.find("\n\nSpec (").expect("spec section");
        let added = text.len() - prefix_len;
        assert!(added <= prefix_len / 10, "added {added} bytes, base {prefix_len} bytes");

        // With many long rules the note is truncated to its cap and says where the rest is.
        let mut session = craft_anything_engine::testing::session();
        session.open_project(Project::open(&f.project.root).unwrap()).unwrap();
        let e = Engine::new(session);
        for n in 0..40 {
            let statement = format!("Rule number {n}: {}", "the program does a long thing with the file format ".repeat(8));
            e.call(
                "core_finding_record",
                json!({"statement": statement, "evidence_ids": [f.evidence_id], "confidence": "derived"}),
                CallOptions::new(Caller::Cli),
            )
            .unwrap();
        }
        let ws = Workspace::open(&f.ws.root).unwrap();
        let text = brief_for(&ws);
        let prefix_len = text.find("\n\nSpec (").expect("spec section");
        let added = text.len() - prefix_len;
        assert!(added <= prefix_len / 10, "added {added} bytes, base {prefix_len} bytes");
        assert!(text.contains("... more in investigation.cany/spec.md"), "truncated note points to the file");
        assert!(brief_note(&ws, 64).is_none(), "too small a cap drops the note");
        let capped = brief_note(&ws, 300).unwrap_or_default();
        assert!(capped.len() <= 300 && capped.ends_with("investigation.cany/spec.md"), "{}", capped.len());
    }

    #[test]
    fn the_brief_names_a_forced_empty_sheet() {
        let dir = tempfile::tempdir().unwrap();
        let target = dir.path().join("target.bin");
        std::fs::write(&target, b"MZ").unwrap();
        let ws = Workspace::create(&dir.path().join("projects"), "Fresh", "Study a program", TargetRef::Local { path: target }).unwrap();
        assert!(brief_note(&ws, 4000).is_none(), "nothing to say before a force or a finding");
        let forced = readiness::force_workspace(&ws, "First look only", "ui").unwrap();
        assert!(forced.forced && forced.can_build, "{forced:?}");
        let ws = Workspace::open(&ws.root).unwrap();
        assert!(ws.investigation_dir().join(spec::SPEC_FILE).is_file());
        assert!(ws.investigation_dir().join(spec::CLAIMS_FILE).is_file());
        let text = brief_for(&ws);
        assert!(text.contains("Spec (investigation.cany/spec.md and claims.json): 0 rule(s), 0 proved, 0 assumption(s), 0 open question(s); preparation: blocked, forced by the person"), "{text}");
    }

    #[test]
    fn a_blocked_build_is_refused_until_the_person_forces_it() {
        let f = workspace_with_one_proved_rule("Probe");
        let e = engine_with_local_backend();
        e.session().open_project(Project::open(&f.project.root).unwrap()).unwrap();
        // A proved rule and no blocking question: the build starts.
        let ok = || CallOptions::new(Caller::Cli).with_consent(Consent::Granted);
        let start =
            |e: &Engine, project: &Path| e.call("rebuild_start", json!({"project": project, "request": "build it", "rounds": 0, "backend": "Local"}), ok());
        let stop_and_wait = |e: &Engine, project: &Path| {
            let _ = e.call("rebuild_stop", json!({"project": project}), ok());
            for _ in 0..200 {
                let st = e.call("rebuild_status", json!({"project": project}), ok()).map(|o| o.to_json()).unwrap_or(Value::Null);
                if st["result"]["running"] == false && st["result"]["queued"].is_null() {
                    break;
                }
                std::thread::sleep(std::time::Duration::from_millis(25));
            }
        };
        let started = start(&e, &f.ws.root).unwrap().to_json();
        assert_eq!(started["result"]["started"], true, "{started}");
        stop_and_wait(&e, &f.ws.root);

        // Remove the only evidence record: zero proved rules, blocked.
        let ev_path = f.project.root.join("evidence").join(&f.evidence_id[3..5]).join(format!("{}.json", f.evidence_id));
        std::fs::remove_file(&ev_path).unwrap();
        let err = start(&e, &f.ws.root).unwrap_err();
        assert_eq!(err.code, craft_anything_evidence::ErrorCode::ConsentRequired, "{err:?}");
        let details = err.details.clone().unwrap_or(Value::Null);
        assert_eq!(details["reason"], "preparation_blocked", "{details}");
        assert_eq!(details["state"], "blocked");
        assert_eq!(details["blocked_by"], json!(["no_proved_rule"]));
        assert_eq!(details["proved_rules"], 0);
        assert_eq!(details["assumptions"], 1);
        assert!(err.remediation.as_deref().is_some_and(|r| r.contains("core_readiness_force")));
        let status = e.call("rebuild_status", json!({"project": f.ws.root}), ok()).unwrap().to_json();
        assert_eq!(status["result"]["running"], false, "{status}");
        assert_eq!(status["result"]["queued"], Value::Null);

        // A fresh target project with no investigation is blocked too.
        let fresh_dir = tempfile::tempdir().unwrap();
        let fresh_target = fresh_dir.path().join("fresh.bin");
        std::fs::write(&fresh_target, b"MZ").unwrap();
        let fresh = Workspace::create(&fresh_dir.path().join("projects"), "Fresh", "Study a program", TargetRef::Local { path: fresh_target }).unwrap();
        let err = start(&e, &fresh.root).unwrap_err();
        assert_eq!(err.code, craft_anything_evidence::ErrorCode::ConsentRequired);
        assert_eq!(err.details.as_ref().and_then(|d| d.get("reason")).and_then(Value::as_str), Some("preparation_blocked"));

        // The person's forced decision opens the gate.
        let forced = e.call("core_readiness_force", json!({"project": f.ws.root, "reason": "Prototype now"}), CallOptions::new(Caller::Cli)).unwrap().to_json();
        assert_eq!(forced["result"]["forced"], true, "{forced}");
        let started = start(&e, &f.ws.root).unwrap().to_json();
        assert_eq!(started["result"]["started"], true, "{started}");
        stop_and_wait(&e, &f.ws.root);

        // A project with no target needs no proved rule.
        let none = Workspace::create(&fresh_dir.path().join("projects"), "Notes", "A notes app", TargetRef::None).unwrap();
        let sheet = readiness::evaluate_workspace(&none).unwrap();
        assert_eq!(sheet.state, ReadinessState::Ready);
        assert!(sheet.can_build);
        let _ = f.dir;
    }

    #[test]
    fn the_gate_also_runs_when_a_run_is_queued() {
        // A blocked request is refused at queue time while another run waits in the queue.
        let good = workspace_with_one_proved_rule("Good");
        let bad = workspace_with_one_proved_rule("Bad");
        let ev_path = bad.project.root.join("evidence").join(&bad.evidence_id[3..5]).join(format!("{}.json", bad.evidence_id));
        std::fs::remove_file(&ev_path).unwrap();
        let e = engine_with_local_backend();
        let hub = crate::AiHub::new(e.clone());
        let opts = || RunOptions { backend: Some("Local".into()), max_rounds: 0, ..Default::default() };
        let mut set = RunSet::new(1).with_starter(StandIns::new().starter());
        set.set_held(true);
        let started = set.start(&hub, Workspace::open(&good.ws.root).unwrap(), opts()).unwrap();
        assert_eq!(started, Started::Queued { position: 1 });
        assert_eq!(set.waiting(), 1);
        assert!(set.position(&good.ws.root).is_some());

        let err = set.start(&hub, Workspace::open(&bad.ws.root).unwrap(), opts()).unwrap_err();
        assert_eq!(err.code, craft_anything_evidence::ErrorCode::ConsentRequired, "{err:?}");
        assert_eq!(err.details.as_ref().and_then(|d| d.get("reason")).and_then(Value::as_str), Some("preparation_blocked"));
        assert_eq!(set.waiting(), 1, "the blocked request was not queued");
        assert!(set.position(&bad.ws.root).is_none());
        assert!(!set.is_busy(&bad.ws.root));
    }

    #[test]
    fn a_direct_start_is_refused_before_a_backend_is_needed() {
        let f = workspace_with_one_proved_rule("Direct");
        let ev_path = f.project.root.join("evidence").join(&f.evidence_id[3..5]).join(format!("{}.json", f.evidence_id));
        std::fs::remove_file(&ev_path).unwrap();
        // No backend is set up: the preparation gate must run before the builder lookup.
        let e = Engine::shared(craft_anything_engine::testing::session(), specs());
        let hub = crate::AiHub::new(e);
        let err = match RebuildRun::start(&hub, Workspace::open(&f.ws.root).unwrap(), RunOptions::default()) {
            Ok(_) => panic!("a blocked build started"),
            Err(e) => e,
        };
        assert_eq!(err.code, craft_anything_evidence::ErrorCode::ConsentRequired, "{err:?}");
        let details = err.details.clone().unwrap_or(Value::Null);
        assert_eq!(details["reason"], "preparation_blocked", "{details}");
        assert_eq!(details["blocked_by"], json!(["no_proved_rule"]));

        // A website target is blocked too, even with no investigation project yet.
        let dir = tempfile::tempdir().unwrap();
        let web =
            Workspace::create(&dir.path().join("projects"), "Web", "Recreate this site", TargetRef::Website { url: "https://example.com".into() }).unwrap();
        let err = match RebuildRun::start(&hub, Workspace::open(&web.root).unwrap(), RunOptions::default()) {
            Ok(_) => panic!("a blocked website build started"),
            Err(e) => e,
        };
        assert_eq!(err.code, craft_anything_evidence::ErrorCode::ConsentRequired, "{err:?}");
        let details = err.details.clone().unwrap_or(Value::Null);
        assert_eq!(details["reason"], "preparation_blocked", "{details}");
        assert_eq!(details["blocked_by"], json!(["no_proved_rule"]));
    }

    #[test]
    fn a_start_that_fails_before_the_worker_counts_nothing_and_leaves_the_pin() {
        let f = workspace_with_one_proved_rule("Probe");
        // No backend is configured: the gate passes, then the builder lookup fails.
        let e = Engine::shared(craft_anything_engine::testing::session(), specs());
        e.session().open_project(Project::open(&f.project.root).unwrap()).unwrap();
        let ok = || CallOptions::new(Caller::Cli).with_consent(Consent::Granted);
        let err = e.call("rebuild_start", json!({"project": f.ws.root, "request": "build it", "rounds": 0, "backend": "Missing"}), ok()).unwrap_err();
        assert!(err.message.to_lowercase().contains("backend"), "{err:?}");
        let sheet = readiness::evaluate_workspace(&Workspace::open(&f.ws.root).unwrap()).unwrap();
        assert!(sheet.build_pin.is_none(), "a start that failed before the worker leaves no pin");
        let stats = sheet.effect.expect("the sheet carries the barrier stats");
        assert_eq!(stats.builds_ready.started, 0, "nothing started");
        assert_eq!(stats.sheets.ready, 0, "a pass that did not start is not counted");
    }

    #[test]
    fn a_started_build_pins_the_spec_and_reports_the_verified_rules() {
        let f = workspace_with_one_proved_rule("Probe");
        let e = engine_with_local_backend();
        e.session().open_project(Project::open(&f.project.root).unwrap()).unwrap();
        let ok = || CallOptions::new(Caller::Cli).with_consent(Consent::Granted);
        // Before a build: no pin, no verified rule; the note names the rule without a check.
        let ws = Workspace::open(&f.ws.root).unwrap();
        assert!(readiness::evaluate_workspace(&ws).unwrap().build_pin.is_none());
        let note = rule_check_note(&ws).expect("one proved rule");
        assert!(note.starts_with("0 of 1 proved rule(s) verified by a passing check."), "{note}");
        assert!(note.contains("No check recorded for fnd_1."), "{note}");

        // Starting a build pins the spec and opens the build stats.
        let started = e.call("rebuild_start", json!({"project": f.ws.root, "request": "build it", "rounds": 0, "backend": "Local"}), ok()).unwrap().to_json();
        assert_eq!(started["result"]["started"], true, "{started}");
        let ws = Workspace::open(&f.ws.root).unwrap();
        let sheet = readiness::evaluate_workspace(&ws).unwrap();
        let pin = sheet.build_pin.expect("the build pinned the spec");
        assert!(!pin.forced);
        assert!(f.project.root.join(readiness::PIN_FILE).is_file());
        let stats = sheet.effect.expect("the sheet carries the barrier stats");
        assert_eq!(stats.builds_ready.started, 1, "{stats:?}");
        let _ = e.call("rebuild_stop", json!({"project": f.ws.root}), ok());
        for _ in 0..200 {
            let st = e.call("rebuild_status", json!({"project": f.ws.root}), ok()).map(|o| o.to_json()).unwrap_or(Value::Null);
            if st["result"]["running"] == false && st["result"]["queued"].is_null() {
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(25));
        }

        // Link the rule to a real passed build check: the note says 1 of 1.
        let mut manifest = Workspace::open(&f.ws.root).unwrap();
        manifest.manifest.checks.push(craft_anything_engine::workspace::CheckResult::new("build", 1, true, "`cargo build` passed."));
        manifest.manifest.number_checks();
        manifest.save().unwrap();
        let linked =
            e.call("core_spec_rule_check", json!({"project": f.ws.root, "rule_id": "fnd_1", "check": "1"}), CallOptions::new(Caller::Cli)).unwrap().to_json();
        assert_eq!(linked["result"]["check"]["passed"], true, "{linked}");
        let note = rule_check_note(&Workspace::open(&f.ws.root).unwrap()).expect("one proved rule");
        assert!(note.starts_with("1 of 1 proved rule(s) verified by a passing check."), "{note}");
        assert!(!note.contains("No check recorded"), "{note}");

        // A later failed check linked to it: 0 of 1, and the note names the failed check.
        let mut manifest = Workspace::open(&f.ws.root).unwrap();
        manifest.manifest.checks.push(craft_anything_engine::workspace::CheckResult::new("web-visual", 2, false, "The start page is 10% alike."));
        manifest.manifest.number_checks();
        manifest.save().unwrap();
        e.call("core_spec_rule_check", json!({"project": f.ws.root, "rule_id": "fnd_1", "check": "2"}), CallOptions::new(Caller::Cli)).unwrap();
        let note = rule_check_note(&Workspace::open(&f.ws.root).unwrap()).unwrap();
        assert!(note.starts_with("0 of 1 proved rule(s) verified by a passing check."), "{note}");
        assert!(note.contains("Check failed for fnd_1."), "{note}");
    }
}
