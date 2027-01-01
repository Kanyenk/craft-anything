//! Render the study preparation card and its dialogs of a blocked target project, and force the
//! build from the dialog so the blocked build starts again.

use craft_anything_ai::rebuild::{RunSet, StandIns};
use craft_anything_ai::{AiConfig, BackendConfig, BackendEntry, BackendKind};
use craft_anything_engine::Mode;
use craft_anything_engine::evidence::{Confidence, Environment, EvidenceBuilder, Severity, Subject, Unknown};
use craft_anything_engine::project::{Project, Purpose};
use craft_anything_engine::workspace::{TargetRef, Workspace};
use craft_anything_ui_egui::project::Facts;
use craft_anything_ui_egui::{CraftApp, demo};
use egui_kittest::Harness;
use egui_kittest::kittest::{NodeT, Queryable};
use std::time::{Duration, Instant};

/// Save rendered PNGs for a visual check when `CRAFT_PREP_SHOTS` names an output folder.
fn shot(h: &mut Harness<'_, CraftApp>, name: &str) {
    if let Some(dir) = std::env::var_os("CRAFT_PREP_SHOTS") {
        let dir = std::path::PathBuf::from(dir);
        std::fs::create_dir_all(&dir).unwrap();
        let image = h.render().expect("render the preparation UI");
        image.save(dir.join(format!("{name}.png"))).unwrap();
    }
}

/// A blocked target project shows "Study not ready"; its "Build anyway" dialog renders and keeps
/// its button disabled while no reason is entered (empty or spaces only).
#[test]
fn study_not_ready_card_and_build_anyway_modal_need_a_reason() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().to_path_buf();
    let mut h = Harness::builder().with_size(egui::vec2(1440.0, 900.0)).with_max_steps(64).build_eframe(move |cc| {
        CraftApp::setup_context(&cc.egui_ctx);
        let target = root.join("target.bin");
        std::fs::write(&target, b"MZ").unwrap();
        let ws = Workspace::create(&root.join("projects"), "Probe", "Study a program", TargetRef::Local { path: target }).unwrap();
        let mut app = demo::app(demo::engine(Mode::Beginner, true));
        demo::fill_project(&mut app);
        app.workspace = Some(ws.clone());
        app.facts = Facts::read(&ws, None, &app.cargo_env);
        app
    });
    h.run_steps(6);
    h.get_by_label("Study preparation");
    h.get_by_label("Study not ready");
    h.get_by_label("Build anyway…");
    shot(&mut h, "01-blocked-card");
    h.render().expect("render the blocked project card");

    h.get_by_label("Build anyway…").click();
    h.run_steps(4);
    h.get_by_label("The study is not ready. The build starts anyway and the decision is saved in the project with your reason.");
    h.get_by_label("Reason");
    shot(&mut h, "02-build-anyway-modal");
    h.render().expect("render the Build anyway dialog");
    let disabled = |h: &Harness<'_, CraftApp>| h.get_by_role_and_label(egui::accesskit::Role::Button, "Build anyway").accesskit_node().is_disabled();
    assert!(disabled(&h), "Build anyway is disabled without a reason");

    // Whitespace is not a reason either.
    h.get_by_label("Reason").focus();
    h.get_by_label("Reason").type_text("   ");
    h.run_steps(2);
    assert!(disabled(&h), "Build anyway stays disabled with only spaces");

    h.get_by_label("Reason").type_text("First look only");
    h.run_steps(2);
    assert!(!disabled(&h), "Build anyway enables once a reason is entered");
}

/// A blocked project shows its expired decision, what blocks it, the details of the rules with
/// their missing proof, and the actions that can unblock it.
#[test]
fn study_details_guidance_and_an_expired_decision_are_shown() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().to_path_buf();
    let missing = format!("ev_{}", "0".repeat(64));
    let missing_in_app = missing.clone();
    // A real evidence record in the store, offered to cite in the "Record a rule" dialog.
    let ev = EvidenceBuilder::new(
        "inspect_pe_imports",
        Subject { kind: "native".into(), sha256: None, name: Some("target.exe".into()) },
        Environment::builtin(true),
    )
    .summary("Imports listed.")
    .confidence(Confidence::Derived)
    .build()
    .unwrap();
    let ev_label = format!("{} — Imports listed.", ev.id);
    let mut h = Harness::builder().with_size(egui::vec2(1440.0, 1400.0)).with_max_steps(64).build_eframe(move |cc| {
        CraftApp::setup_context(&cc.egui_ctx);
        let target = root.join("target.bin");
        std::fs::write(&target, b"MZ").unwrap();
        let ws = Workspace::create(&root.join("projects"), "Probe", "Study a program", TargetRef::Local { path: target }).unwrap();
        let project = Project::create(&ws.investigation_dir(), "Probe", Purpose::default()).unwrap();
        project.store_evidence(&ev).unwrap();
        // A finding whose evidence is gone (an assumption), a hypothesis and a high question block the build.
        std::fs::create_dir_all(project.root.join("investigation")).unwrap();
        let state = serde_json::json!({
            "revision": 1,
            "hypotheses": [{"id": "hyp_1", "claim": "The table is generated at startup.", "status": "testing"}],
            "findings": [{"id": "fnd_1", "statement": "The program imports CreateFileW.", "evidence_ids": [missing.clone()], "confidence": "derived"}]
        });
        std::fs::write(project.root.join("investigation").join("state.json"), serde_json::to_vec(&state).unwrap()).unwrap();
        project.store_unknown(&Unknown::new("Does the key change per launch?", "general", Severity::High)).unwrap();
        // An old force covers a different sheet: it is shown as expired.
        let stale = serde_json::json!({"decision":"force","reason":"Earlier look","at":"2026-01-01T00:00:00Z","by":"cli","investigation_revision":0,"sheet_sha256":"00"});
        std::fs::write(project.root.join("readiness-decision.json"), serde_json::to_vec(&stale).unwrap()).unwrap();
        let mut app = demo::app(demo::engine(Mode::Beginner, true));
        demo::fill_project(&mut app);
        app.workspace = Some(ws.clone());
        app.facts = Facts::read(&ws, None, &app.cargo_env);
        app
    });
    h.run_steps(6);
    h.get_by_label("Study not ready");
    h.get_by_label("Forced decision expired");
    h.get_by_label("Forced by cli at 2026-01-01T00:00:00Z: Earlier look");
    h.get_by_label("The study changed since then, so the decision no longer opens the build gate.");
    h.get_by_label("Remove the forced decision");
    h.get_by_label(&format!("Missing or changed evidence: {missing_in_app}"));
    h.get_by_label("Record a rule…");
    h.get_by_label("Resolve…");
    h.render().expect("render the blocked project card with its guidance");

    // The details show the rules, what proves them (and what is missing), hypotheses and questions.
    h.get_by_label("Show details").click();
    h.run_steps(3);
    h.get_by_label("Hide details");
    h.get_by_label("The program imports CreateFileW.");
    h.get_by_label("fnd_1: assumption, derived");
    h.get_by_label(&format!("Proof {missing_in_app}: not available in the project store"));
    h.get_by_label("No build check linked yet");
    h.get_by_label("hyp_1: The table is generated at startup. (testing)");
    h.get_by_label("Does the key change per launch? — open [high]");
    h.get_by_label("• Does the key change per launch?");
    h.get_by_label("Open spec.md");
    h.get_by_label("Open claims.json");
    h.render().expect("render the expanded preparation details");

    // The record dialog asks for a statement and evidence; it stays disabled without them.
    h.get_by_label("Record a rule…").click();
    h.run_steps(4);
    h.get_by_label("Record a rule");
    let save_disabled = |h: &Harness<'_, CraftApp>| h.get_by_role_and_label(egui::accesskit::Role::Button, "Save the rule").accesskit_node().is_disabled();
    assert!(save_disabled(&h), "Save the rule is disabled without a statement and evidence");
    h.get_by_label("Rule").focus();
    h.get_by_label("Rule").type_text("The program imports CreateFileW.");
    h.run_steps(2);
    assert!(save_disabled(&h), "Save the rule stays disabled without evidence");
    h.get_by_label(&ev_label).click();
    h.run_steps(2);
    assert!(!save_disabled(&h), "Save the rule enables once a statement and evidence are given");
    shot(&mut h, "03-rule-modal");
    h.get_by_label("Cancel").click();
    h.run_steps(2);

    // The resolve dialog names the question and keeps its button disabled until it has an answer.
    h.get_by_label("Resolve…").click();
    h.run_steps(4);
    h.get_by_label("Resolve question");
    h.get_by_label("Say how the question was settled and cite the evidence that answers it.");
    h.get_by_label("Resolution");
    let resolve_disabled =
        |h: &Harness<'_, CraftApp>| h.get_by_role_and_label(egui::accesskit::Role::Button, "Mark as resolved").accesskit_node().is_disabled();
    assert!(resolve_disabled(&h), "Mark as resolved is disabled without a resolution and evidence");
    shot(&mut h, "04-resolve-modal");
    h.render().expect("render the Resolve question dialog");
}

/// The "Build anyway" dialog on a blocked project saves the person's decision and starts the
/// blocked build again.
#[test]
fn build_anyway_modal_restarts_the_blocked_build() {
    let dir = tempfile::tempdir().unwrap();
    let target = dir.path().join("target.bin");
    std::fs::write(&target, b"MZ").unwrap();
    let ws = Workspace::create(&dir.path().join("projects"), "Probe", "Study a program", TargetRef::Local { path: target }).unwrap();
    let project = Project::create(&ws.investigation_dir(), "Probe", Purpose::default()).unwrap();
    let ev = EvidenceBuilder::new(
        "inspect_pe_imports",
        Subject { kind: "native".into(), sha256: None, name: Some("target.exe".into()) },
        Environment::builtin(true),
    )
    .summary("Imports listed.")
    .confidence(Confidence::Derived)
    .build()
    .unwrap();
    project.store_evidence(&ev).unwrap();
    let project_root = ws.root.clone();
    let mut h = Harness::builder().with_size(egui::vec2(1440.0, 900.0)).with_max_steps(64).build_eframe(move |cc| {
        CraftApp::setup_context(&cc.egui_ctx);
        let mut app = demo::app(demo::engine(Mode::Beginner, true));
        let backend =
            BackendConfig { name: "Agent".into(), kind: BackendKind::AgentCli, model: "claude-code".into(), base_url: None, ssh_host: None, enabled: true };
        let mut cfg = AiConfig::default();
        cfg.upsert(BackendEntry { config: backend.clone(), options: Default::default() });
        app.hub.save_config(&cfg).unwrap();
        app.backends = vec![backend];
        app.runs = RunSet::new(1).with_starter(StandIns::new().starter());
        demo::fill_project(&mut app);
        app.workspace = Some(ws.clone());
        app.facts = Facts::read(&ws, None, &app.cargo_env);
        app
    });
    h.run_steps(6);
    h.get_by_label("Study not ready");
    h.get_by_label("Build anyway…");
    h.get_by_label("Record a rule…");

    // Fill the required reason in the dialog and confirm.
    h.get_by_label("Build anyway…").click();
    h.run_steps(4);
    h.get_by_label("Reason").focus();
    h.get_by_label("Reason").type_text("First look only");
    h.run_steps(2);
    h.get_by_role_and_label(egui::accesskit::Role::Button, "Build anyway").click();

    // The decision is recorded and the blocked build starts again.
    let deadline = Instant::now() + Duration::from_secs(15);
    while h.state().runs.get(&project_root).is_none() || !h.state().facts.prep.as_deref().is_some_and(|s| s.forced) {
        h.run_steps(2);
        assert!(Instant::now() < deadline, "Build anyway must record the decision, read the forced sheet and restart the build");
        std::thread::sleep(Duration::from_millis(20));
    }
    h.get_by_label("Study forced");
    shot(&mut h, "05-forced-card");
    h.render().expect("render the forced project card");
    assert!(h.state().state.modal.is_none(), "the dialog closes once the decision is saved");
}
