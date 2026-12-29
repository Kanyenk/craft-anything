//! The study preparation sheet on the project page: its details, what changed since the last
//! build, the local barrier counts, and the actions that change it.
//!
//! The sheet has three states: ready, ready with assumptions, and blocked. A blocked build on a
//! target needs either a proved rule or a forced decision recorded by a person with a reason.
//! `core_readiness_force` and `core_readiness_unforce` refuse coding agents; the app calls them
//! with the UI caller. A person can also record a rule or resolve a blocking question from the
//! sheet, with evidence picked from the project store.

use crate::i18n::{tr, trf};
use crate::state::Modal;
use crate::theme::{self, Tokens};
use crate::{CraftApp, widgets};
use craft_anything_engine::evidence::{Confidence, Severity, ToolError, UnknownStatus};
use craft_anything_engine::readiness::{ReadinessSheet, ReadinessState};
use craft_anything_engine::spec::{ClaimCheck, ClaimStatus, RuleVerification};
use craft_anything_engine::tools::investigation_tools::HypothesisStatus;
use craft_anything_engine::tools::spec_tools::READINESS_UNFORCE_TOOL;
use craft_anything_engine::workspace::{MANIFEST, TargetRef, Workspace};
use egui::{RichText, Ui};
use serde_json::json;
use std::path::Path;

impl CraftApp {
    /// Open the "Build anyway" dialog for a blocked project (clears the last reason).
    pub fn ask_force_build(&mut self, root: &Path) {
        self.state.force_reason.clear();
        self.state.modal = Some(Modal::ForceBuild(root.to_path_buf()));
    }

    /// Open the "Record a rule" dialog (clears the form).
    pub fn ask_record_rule(&mut self, root: &Path) {
        self.state.prep_statement.clear();
        self.state.prep_evidence.clear();
        self.state.prep_confidence = "derived".into();
        self.state.modal = Some(Modal::RecordRule(root.to_path_buf()));
    }

    /// Open the "Resolve question" dialog for a blocking question (clears the form).
    pub fn ask_resolve_unknown(&mut self, root: &Path, unknown_id: &str) {
        self.state.prep_resolution.clear();
        self.state.prep_evidence.clear();
        self.state.modal = Some(Modal::ResolveUnknown(root.to_path_buf(), unknown_id.to_string()));
    }

    /// Record the rule typed in the dialog in the project, then read the sheet again. Returns the
    /// worker job, or `None` when the form is not ready.
    pub(crate) fn submit_rule(&mut self, root: &Path) -> Option<u64> {
        let statement = self.state.prep_statement.trim().to_string();
        let ids = self.state.prep_evidence.clone();
        if statement.is_empty() || ids.is_empty() {
            return None;
        }
        let confidence = match self.state.prep_confidence.as_str() {
            "observed" => Confidence::Observed,
            "inferred" => Confidence::Inferred,
            _ => Confidence::Derived,
        };
        self.state.prep_statement.clear();
        self.state.prep_evidence.clear();
        let project = root.to_path_buf();
        Some(self.jobs.spawn(tr("Record the rule"), false, move |_| {
            let result = craft_anything_engine::readiness::record_rule(&project, &statement, &ids, confidence).map(|v| {
                let id = v["finding_id"].as_str().unwrap_or("rule").to_string();
                trf("Rule recorded: {id}", &[("id", &id)])
            });
            Ok(crate::Done::PrepChanged { root: project, result })
        }))
    }

    /// Resolve the question typed in the dialog in the project, then read the sheet again.
    /// Returns the worker job, or `None` when the form is not ready.
    pub(crate) fn submit_resolve(&mut self, root: &Path, unknown_id: &str) -> Option<u64> {
        let resolution = self.state.prep_resolution.trim().to_string();
        let ids = self.state.prep_evidence.clone();
        if resolution.is_empty() || ids.is_empty() {
            return None;
        }
        self.state.prep_resolution.clear();
        self.state.prep_evidence.clear();
        let project = root.to_path_buf();
        let id = unknown_id.to_string();
        Some(self.jobs.spawn(tr("Resolve the question"), false, move |_| {
            let result = craft_anything_engine::readiness::resolve_unknown(&project, &id, &resolution, &ids).map(|_| tr("Question resolved."));
            Ok(crate::Done::PrepChanged { root: project, result })
        }))
    }

    /// The sheet changed from a project-page action: show the message and read the project again.
    pub(crate) fn prep_changed(&mut self, root: &Path, result: Result<String, ToolError>) {
        let open = self.workspace.as_ref().is_some_and(|w| w.root == root);
        if open {
            if let Some(ws) = self.workspace.as_mut() {
                let _ = ws.reload();
            }
            self.refresh_side_panel();
        }
        match result {
            Ok(message) => self.toast(message, false),
            Err(e) => self.toast(e.for_people(), true),
        }
    }
}

/// A compact preparation card on the project page. It does nothing for a targetless project or
/// a demo workspace that has no files on disk.
pub(crate) fn sheet_card(app: &mut CraftApp, ui: &mut Ui, ws: &Workspace) {
    if matches!(ws.manifest.target, TargetRef::None) || !ws.root.join(MANIFEST).is_file() {
        return;
    }
    // Read on the facts worker (see `project::Facts::read`), never on the frame path.
    let Some(sheet) = app.facts.prep.as_deref().filter(|_| app.facts.root == ws.root).cloned() else { return };
    let t = Tokens::get(ui.ctx());
    ui.add_space(theme::space::LG);
    widgets::card(&t).inner_margin(theme::pad::ROW).show(ui, |ui| {
        ui.set_width(ui.available_width());
        widgets::caption(ui, "Study preparation");
        let (title, color) = match (sheet.state, sheet.forced) {
            (ReadinessState::Blocked, true) => (tr("Study forced"), t.text_dim),
            (ReadinessState::Blocked, false) => (tr("Study not ready"), t.danger),
            (ReadinessState::ReadyWithAssumptions, _) => (tr("Study ready with assumptions"), t.text_dim),
            (ReadinessState::Ready, _) => (tr("Study ready"), t.text_dim),
        };
        ui.add(egui::Label::new(RichText::new(title).font(theme::semibold(theme::BODY)).color(color)).wrap());
        ui.add(
            egui::Label::new(
                RichText::new(trf(
                    "{proved} proved rule(s), {assumptions} assumption(s), {open} open question(s)",
                    &[
                        ("proved", &sheet.rules.proved.to_string()),
                        ("assumptions", &sheet.rules.assumptions.to_string()),
                        ("open", &sheet.unknown_counts.open.to_string()),
                    ],
                ))
                .color(t.text_faint)
                .size(theme::SMALL),
            )
            .wrap(),
        );
        // The last build's spec is the reference: say when the study moved away from it.
        if !sheet.pin_changes.is_empty() {
            let n = sheet.pin_changes.len().to_string();
            ui.add(
                egui::Label::new(RichText::new(trf("{n} change(s) in the spec since the last build", &[("n", &n)])).color(t.text_faint).size(theme::SMALL))
                    .wrap(),
            );
        }
        // An expired decision is said plainly, with who made it and why.
        if let Some(stale) = &sheet.stale_decision {
            ui.add_space(theme::space::XS);
            ui.add(egui::Label::new(RichText::new(tr("Forced decision expired")).font(theme::semibold(theme::SMALL)).color(t.text_dim)).wrap());
            let line = trf("Forced by {by} at {at}: {reason}", &[("by", &stale.by), ("at", &stale.at), ("reason", &stale.reason)]);
            ui.add(egui::Label::new(RichText::new(line).color(t.text_faint).size(theme::SMALL)).wrap());
            ui.add(
                egui::Label::new(
                    RichText::new(tr("The study changed since then, so the decision no longer opens the build gate.")).color(t.text_faint).size(theme::SMALL),
                )
                .wrap(),
            );
        }
        if sheet.state == ReadinessState::Blocked && !sheet.forced {
            for reason in &sheet.reasons {
                ui.add(egui::Label::new(RichText::new(reason).color(t.text_dim).size(theme::SMALL).line_height(Some(theme::leading(theme::SMALL)))).wrap());
            }
            guidance(app, ui, &sheet, &ws.root, &t);
            ui.add_space(theme::space::SM);
            ui.horizontal(|ui| {
                if widgets::secondary(ui, Some("triangle-alert"), "Build anyway…").clicked() {
                    app.ask_force_build(&ws.root);
                }
                if (sheet.decision.is_some() || sheet.decision_stale) && widgets::secondary(ui, None, "Remove the forced decision").clicked() {
                    remove_force(app, &ws.root);
                }
            });
        } else if let Some(decision) = &sheet.decision {
            ui.add(egui::Label::new(RichText::new(trf("Forced: {reason}", &[("reason", &decision.reason)])).color(t.text_faint).size(theme::SMALL)).wrap());
            let line = trf("Forced by {by} at {at}", &[("by", &decision.by), ("at", &decision.at)]);
            ui.add(egui::Label::new(RichText::new(line).color(t.text_faint).size(theme::SMALL)).wrap());
            ui.add_space(theme::space::XS);
            if widgets::secondary(ui, None, "Remove the forced decision").clicked() {
                remove_force(app, &ws.root);
            }
        } else if sheet.state == ReadinessState::ReadyWithAssumptions {
            ui.add(egui::Label::new(RichText::new(tr("The build can start. Treat assumptions as unproved.")).color(t.text_faint).size(theme::SMALL)).wrap());
        }
        // Details toggle and the spec files.
        ui.add_space(theme::space::SM);
        ui.horizontal_wrapped(|ui| {
            if widgets::secondary(ui, None, if app.state.prep_details_open { "Hide details" } else { "Show details" }).clicked() {
                app.state.prep_details_open = !app.state.prep_details_open;
            }
            if let Some(spec) = &sheet.spec {
                if widgets::secondary(ui, Some("folder-open"), "Open spec.md").clicked() {
                    open_spec_file(app, &spec.spec_path);
                }
                if widgets::secondary(ui, Some("folder-open"), "Open claims.json").clicked() {
                    open_spec_file(app, &spec.claims_path);
                }
            }
        });
        if app.state.prep_details_open {
            details(app, ui, &sheet, &ws.root, &t);
        }
    });
    ui.add_space(theme::space::LG);
}

fn remove_force(app: &mut CraftApp, root: &Path) {
    app.act(READINESS_UNFORCE_TOOL, json!({"project": root}), tr("Remove the forced decision"));
}

fn open_spec_file(app: &mut CraftApp, path: &str) {
    if let Err(e) = craft_anything_platform::open_path(path) {
        let head = tr("The file could not be opened.");
        app.toast(format!("{head} {path}: {}", e.message), true);
    }
}

/// What the person can do in the app to unblock the study: see the missing proof, record a rule,
/// resolve a blocking question.
fn guidance(app: &mut CraftApp, ui: &mut Ui, sheet: &ReadinessSheet, root: &Path, t: &Tokens) {
    ui.add_space(theme::space::SM);
    widgets::caption(ui, "To unblock the build");
    let no_rule = sheet.blocked_by.iter().any(|b| b == "no_proved_rule");
    let open_high = sheet.blocked_by.iter().any(|b| b == "open_high_unknown");
    if no_rule {
        let missing: Vec<String> = sheet.claims.iter().flat_map(|c| c.proof.iter()).filter(|p| !p.available).map(|p| p.evidence_id.clone()).collect();
        if !missing.is_empty() {
            let ids = missing.join(", ");
            ui.add(egui::Label::new(RichText::new(trf("Missing or changed evidence: {ids}", &[("ids", &ids)])).color(t.danger).size(theme::SMALL)).wrap());
            if widgets::secondary(ui, None, "See the missing proof").clicked() {
                app.state.prep_details_open = true;
            }
        }
        if widgets::secondary(ui, None, "Record a rule…").clicked() {
            app.ask_record_rule(root);
        }
    }
    if open_high {
        let blocking: Vec<_> = sheet
            .unknowns
            .iter()
            .filter(|u| u.status != UnknownStatus::Resolved && u.severity >= Severity::High)
            .map(|u| (u.id.clone(), u.question.replace('\n', " ")))
            .collect();
        for (id, question) in blocking {
            ui.horizontal_wrapped(|ui| {
                ui.add(egui::Label::new(RichText::new(format!("• {question}")).color(t.text_dim).size(theme::SMALL)).wrap());
                if widgets::secondary(ui, None, "Resolve…").clicked() {
                    app.ask_resolve_unknown(root, &id);
                }
            });
        }
    }
}

fn confidence_words(c: Confidence) -> String {
    match c {
        Confidence::Observed => tr("observed"),
        Confidence::Derived => tr("derived"),
        Confidence::Inferred => tr("inferred"),
    }
}

fn verification_words(v: RuleVerification) -> String {
    match v {
        RuleVerification::Verified => tr("verified"),
        RuleVerification::Gap => tr("gap"),
        RuleVerification::Untested => tr("untested"),
    }
}

fn check_words(k: &ClaimCheck) -> String {
    let result = if k.passed { tr("passed") } else { tr("failed") };
    let mut line = trf(
        "Check {number} ({id}, round {round}): {result}",
        &[("number", &k.number.to_string()), ("id", &k.id), ("round", &k.round.to_string()), ("result", &result)],
    );
    if let Some(note) = &k.note {
        line.push_str(" — ");
        line.push_str(note);
    }
    line
}

fn hypothesis_status_name(s: HypothesisStatus) -> &'static str {
    match s {
        HypothesisStatus::Testing => "testing",
        HypothesisStatus::Supported => "supported",
        HypothesisStatus::Refuted => "refuted",
        HypothesisStatus::Abandoned => "abandoned",
    }
}

fn unknown_status_name(s: UnknownStatus) -> &'static str {
    match s {
        UnknownStatus::Open => "open",
        UnknownStatus::Investigating => "investigating",
        UnknownStatus::Blocked => "blocked",
        UnknownStatus::Contradicted => "contradicted",
        UnknownStatus::Resolved => "resolved",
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

/// The full sheet: each rule with its proof and check, hypotheses, questions, what changed since
/// the last build, the local barrier counts, and the decision history.
fn details(app: &mut CraftApp, ui: &mut Ui, sheet: &ReadinessSheet, root: &Path, t: &Tokens) {
    ui.add_space(theme::space::SM);
    widgets::caption(ui, "Rules");
    // The blocked card (not forced) already offers these actions in its guidance.
    let guidance_shown = sheet.state == ReadinessState::Blocked && !sheet.forced;
    if !guidance_shown && widgets::secondary(ui, None, "Record a rule…").clicked() {
        app.ask_record_rule(root);
    }
    if sheet.claims.is_empty() {
        ui.add(egui::Label::new(RichText::new(tr("No rule is recorded yet.")).color(t.text_faint).size(theme::SMALL)).wrap());
    }
    for claim in &sheet.claims {
        ui.add_space(theme::space::XS);
        ui.add(egui::Label::new(RichText::new(claim.statement.trim().replace('\n', " ")).font(theme::semibold(theme::SMALL)).color(t.text)).wrap());
        let status = match claim.status {
            ClaimStatus::Proved => tr("proved"),
            ClaimStatus::Assumption => tr("assumption"),
        };
        let confidence = confidence_words(claim.confidence);
        let head = trf("{id}: {status}, {confidence}", &[("id", &claim.id), ("status", &status), ("confidence", &confidence)]);
        ui.add(egui::Label::new(RichText::new(head).color(t.text_faint).size(theme::SMALL)).wrap());
        for p in &claim.proof {
            let line = if !p.available {
                trf("Proof {id}: not available in the project store", &[("id", &p.evidence_id)])
            } else {
                let origin = match &p.rea {
                    Some(rea) => {
                        if rea.provider.is_empty() {
                            format!("REA {}", rea.evidence_id)
                        } else {
                            format!("REA {} ({})", rea.evidence_id, rea.provider)
                        }
                    }
                    None => tr("Craft Anything"),
                };
                let operation = p.operation.as_deref().unwrap_or("evidence");
                let conf = p.confidence.map(confidence_words).unwrap_or_else(|| "unknown".to_string());
                trf(
                    "Proof {id}: {origin}, {operation}, {confidence}",
                    &[("id", &p.evidence_id), ("origin", &origin), ("operation", operation), ("confidence", &conf)],
                )
            };
            let color = if p.available { t.text_dim } else { t.danger };
            ui.add(egui::Label::new(RichText::new(line).color(color).size(theme::SMALL)).wrap());
            if p.available {
                if let Some(summary) = &p.summary {
                    ui.add(egui::Label::new(RichText::new(format!("  {summary}")).color(t.text_faint).size(theme::SMALL)).wrap());
                }
                for limit in &p.limitations {
                    ui.add(egui::Label::new(RichText::new(trf("Limit: {limit}", &[("limit", limit)])).color(t.text_faint).size(theme::SMALL)).wrap());
                }
            }
        }
        if claim.proof.iter().all(|p| p.limitations.is_empty()) {
            for limit in &claim.limitations {
                ui.add(egui::Label::new(RichText::new(trf("Limit: {limit}", &[("limit", limit)])).color(t.text_faint).size(theme::SMALL)).wrap());
            }
        }
        let mut check_shown = false;
        if let Some(k) = &claim.check {
            ui.add(egui::Label::new(RichText::new(check_words(k)).color(t.text_faint).size(theme::SMALL)).wrap());
            check_shown = true;
        }
        for k in &claim.spec_checks {
            let result = if k.passed { tr("passed") } else { tr("failed") };
            let score = k.score.map(|s| format!("{s:.0}"));
            let line = match &score {
                Some(score) => {
                    trf("Spec check {id} ({kind}): {result}, score {score}%", &[("id", &k.id), ("kind", &k.kind), ("result", &result), ("score", score)])
                }
                None => trf("Spec check {id} ({kind}): {result}", &[("id", &k.id), ("kind", &k.kind), ("result", &result)]),
            };
            let line = format!("{line} — {}", k.summary);
            ui.add(egui::Label::new(RichText::new(line).color(t.text_faint).size(theme::SMALL)).wrap());
            check_shown = true;
        }
        if !check_shown {
            let check_line = match claim.verification {
                RuleVerification::Verified => tr("Verified by a spec check"),
                RuleVerification::Gap if claim.status == ClaimStatus::Proved => tr("Gap reported by a spec check"),
                _ => tr("No build check linked yet"),
            };
            ui.add(egui::Label::new(RichText::new(check_line).color(t.text_faint).size(theme::SMALL)).wrap());
        }
        let verification = verification_words(claim.verification);
        let verification_line = trf("Verification: {status}", &[("status", &verification)]);
        ui.add(egui::Label::new(RichText::new(verification_line).color(t.text_faint).size(theme::SMALL)).wrap());
    }
    if !sheet.hypotheses.is_empty() {
        ui.add_space(theme::space::SM);
        widgets::caption(ui, "Hypotheses");
        for h in &sheet.hypotheses {
            let status = tr(hypothesis_status_name(h.status));
            let line = trf("{id}: {claim} ({status})", &[("id", &h.id), ("claim", &h.claim.replace('\n', " ")), ("status", &status)]);
            ui.add(egui::Label::new(RichText::new(line).color(t.text_dim).size(theme::SMALL)).wrap());
        }
    }
    if !sheet.unknowns.is_empty() {
        ui.add_space(theme::space::SM);
        widgets::caption(ui, "Questions");
        for u in &sheet.unknowns {
            let status = tr(unknown_status_name(u.status));
            let severity = tr(severity_name(u.severity));
            let line = format!("{} — {} [{}]", u.question.replace('\n', " "), status, severity);
            let can_resolve = u.status != UnknownStatus::Resolved && (!guidance_shown || u.severity < Severity::High);
            ui.horizontal_wrapped(|ui| {
                ui.add(egui::Label::new(RichText::new(line).color(t.text_dim).size(theme::SMALL)).wrap());
                if can_resolve && widgets::secondary(ui, None, "Resolve…").clicked() {
                    app.ask_resolve_unknown(root, &u.id);
                }
            });
            if let Some(r) = &u.resolution {
                ui.add(egui::Label::new(RichText::new(format!("  {r}")).color(t.text_faint).size(theme::SMALL)).wrap());
            }
        }
    }
    if let Some(pin) = &sheet.build_pin {
        ui.add_space(theme::space::SM);
        widgets::caption(ui, "Since the last build");
        let forced = if pin.forced { tr(" (forced)") } else { String::new() };
        let line = trf("The last build started at {at}{forced}.", &[("at", &pin.at), ("forced", &forced)]);
        ui.add(egui::Label::new(RichText::new(line).color(t.text_faint).size(theme::SMALL)).wrap());
        if sheet.pin_changes.is_empty() {
            ui.add(egui::Label::new(RichText::new(tr("No change since the last build.")).color(t.text_faint).size(theme::SMALL)).wrap());
        } else {
            for c in &sheet.pin_changes {
                ui.add(egui::Label::new(RichText::new(&c.text).color(t.text_dim).size(theme::SMALL)).wrap());
            }
        }
    }
    if let Some(e) = &sheet.effect {
        ui.add_space(theme::space::SM);
        widgets::caption(ui, "Barrier effect");
        let sheets = trf(
            "Sheets: {ready} ready, {assumptions} ready with assumptions, {blocked} blocked, {forced} forced",
            &[
                ("ready", &e.sheets.ready.to_string()),
                ("assumptions", &e.sheets.ready_with_assumptions.to_string()),
                ("blocked", &e.sheets.blocked.to_string()),
                ("forced", &e.sheets.forced.to_string()),
            ],
        );
        ui.add(egui::Label::new(RichText::new(sheets).color(t.text_dim).size(theme::SMALL)).wrap());
        let refused = trf("Starts refused: {n}", &[("n", &e.refused_starts.to_string())]);
        ui.add(egui::Label::new(RichText::new(refused).color(t.text_dim).size(theme::SMALL)).wrap());
        let forced_builds = trf(
            "Forced builds: {started} started, {succeeded} succeeded, {failed} failed",
            &[
                ("started", &e.builds_forced.started.to_string()),
                ("succeeded", &e.builds_forced.succeeded.to_string()),
                ("failed", &e.builds_forced.failed.to_string()),
            ],
        );
        ui.add(egui::Label::new(RichText::new(forced_builds).color(t.text_dim).size(theme::SMALL)).wrap());
        let ready_builds = trf(
            "Ready builds: {started} started, {succeeded} succeeded, {failed} failed",
            &[
                ("started", &e.builds_ready.started.to_string()),
                ("succeeded", &e.builds_ready.succeeded.to_string()),
                ("failed", &e.builds_ready.failed.to_string()),
            ],
        );
        ui.add(egui::Label::new(RichText::new(ready_builds).color(t.text_dim).size(theme::SMALL)).wrap());
        if let Some(avg) = e.unblock.average_seconds() {
            let line = trf("Unblocked: {n} time(s), {avg} s on average", &[("n", &e.unblock.times.to_string()), ("avg", &format!("{avg:.1}"))]);
            ui.add(egui::Label::new(RichText::new(line).color(t.text_dim).size(theme::SMALL)).wrap());
        }
    }
    if !sheet.decision_history.is_empty() {
        ui.add_space(theme::space::SM);
        widgets::caption(ui, "Decision history");
        for entry in sheet.decision_history.iter().take(5) {
            let action = if entry.action == "revoke" { tr("removed") } else { tr("forced") };
            let line = match &entry.reason {
                Some(reason) => trf("{by} {action} at {at}: {reason}", &[("by", &entry.by), ("action", &action), ("at", &entry.at), ("reason", reason)]),
                None => trf("{by} {action} at {at}", &[("by", &entry.by), ("action", &action), ("at", &entry.at)]),
            };
            ui.add(egui::Label::new(RichText::new(line).color(t.text_dim).size(theme::SMALL)).wrap());
        }
    }
}

/// The "Build anyway" dialog: the blocked reasons, a required reason, and the person's decision.
pub(crate) fn force_modal(app: &mut CraftApp, ui: &mut Ui, root: &Path, close: &mut bool) {
    let t = Tokens::get(ui.ctx());
    let sheet = app.facts.prep.as_deref().filter(|_| app.facts.root == root).cloned();
    ui.label(theme::heading(tr("Build anyway"), theme::SECTION));
    ui.add_space(theme::space::SM);
    ui.add(
        egui::Label::new(
            RichText::new(tr("The study is not ready. The build starts anyway and the decision is saved in the project with your reason.")).color(t.text_dim),
        )
        .wrap(),
    );
    if let Some(sheet) = &sheet {
        for reason in &sheet.reasons {
            ui.add(egui::Label::new(RichText::new(reason).color(t.text).size(theme::SMALL).line_height(Some(theme::leading(theme::SMALL)))).wrap());
        }
    }
    ui.add_space(theme::space::SM);
    let r = ui.add(
        egui::TextEdit::multiline(&mut app.state.force_reason)
            .hint_text(tr("Why build now?"))
            .desired_rows(3)
            .desired_width(f32::INFINITY)
            .frame(widgets::text_field_frame(&t)),
    );
    widgets::named(r.clone(), "Reason");
    ui.add_space(theme::space::MD);
    ui.horizontal(|ui| {
        let ok = !app.state.force_reason.trim().is_empty();
        if widgets::primary_icon(ui, Some("triangle-alert"), "Build anyway", ok).clicked() && ok {
            let reason = app.state.force_reason.trim().to_string();
            app.act("core_readiness_force", json!({"project": root, "reason": reason}), tr("Build anyway"));
            app.state.force_reason.clear();
            *close = true;
        }
        if widgets::secondary(ui, None, "Cancel").clicked() {
            *close = true;
        }
    });
}

/// Pick the evidence records a new rule or a resolution cites, from the project store.
fn evidence_picker(app: &mut CraftApp, ui: &mut Ui) {
    let t = Tokens::get(ui.ctx());
    if app.facts.evidence.is_empty() {
        ui.add(
            egui::Label::new(RichText::new(tr("No evidence records yet. Run a study first, or import evidence.")).color(t.text_dim).size(theme::SMALL)).wrap(),
        );
        return;
    }
    widgets::caption(ui, "Evidence");
    let mut picked = app.state.prep_evidence.clone();
    for ev in &app.facts.evidence {
        let mut on = picked.iter().any(|id| id == &ev.id);
        let label = if ev.summary.is_empty() { ev.id.clone() } else { format!("{} — {}", ev.id, ev.summary) };
        if ui.checkbox(&mut on, RichText::new(label).size(theme::SMALL)).changed() {
            if on {
                picked.push(ev.id.clone());
            } else {
                picked.retain(|id| id != &ev.id);
            }
        }
    }
    if picked != app.state.prep_evidence {
        app.state.prep_evidence = picked;
    }
}

/// The "Record a rule" dialog: a statement, the evidence it cites, and its confidence.
pub(crate) fn record_rule_modal(app: &mut CraftApp, ui: &mut Ui, root: &Path, close: &mut bool) {
    let t = Tokens::get(ui.ctx());
    ui.label(theme::heading(tr("Record a rule"), theme::SECTION));
    ui.add_space(theme::space::XS);
    ui.add(egui::Label::new(RichText::new(tr("A rule counts as proved when it is observed or worked out from available evidence.")).color(t.text_dim)).wrap());
    ui.add_space(theme::space::SM);
    let r = ui.add(
        egui::TextEdit::multiline(&mut app.state.prep_statement)
            .hint_text(tr("What must the builder follow?"))
            .desired_rows(3)
            .desired_width(f32::INFINITY)
            .frame(widgets::text_field_frame(&t)),
    );
    widgets::named(r, "Rule");
    ui.add_space(theme::space::SM);
    evidence_picker(app, ui);
    ui.add_space(theme::space::SM);
    widgets::caption(ui, "Confidence");
    let current = match app.state.prep_confidence.as_str() {
        "observed" => 0,
        "inferred" => 2,
        _ => 1,
    };
    if let Some(i) = widgets::segmented(ui, &["observed", "derived", "inferred"], current, theme::ControlSize::Medium) {
        app.state.prep_confidence = ["observed", "derived", "inferred"].get(i).copied().unwrap_or("derived").to_string();
    }
    ui.add_space(theme::space::MD);
    let ok = !app.state.prep_statement.trim().is_empty() && !app.state.prep_evidence.is_empty();
    ui.horizontal(|ui| {
        if widgets::primary_icon(ui, None, "Save the rule", ok).clicked() && ok {
            app.submit_rule(root);
            *close = true;
        }
        if widgets::secondary(ui, None, "Cancel").clicked() {
            *close = true;
        }
    });
}

/// The "Resolve question" dialog: how the question was settled and the evidence that answers it.
pub(crate) fn resolve_unknown_modal(app: &mut CraftApp, ui: &mut Ui, root: &Path, unknown_id: &str, close: &mut bool) {
    let t = Tokens::get(ui.ctx());
    let question = app.facts.prep.as_deref().and_then(|s| s.unknowns.iter().find(|u| u.id == unknown_id).map(|u| u.question.replace('\n', " ")));
    ui.label(theme::heading(tr("Resolve question"), theme::SECTION));
    if let Some(q) = &question {
        ui.add_space(theme::space::XS);
        ui.add(egui::Label::new(RichText::new(q).color(t.text).font(theme::semibold(theme::BODY))).wrap());
    }
    ui.add_space(theme::space::XS);
    ui.add(egui::Label::new(RichText::new(tr("Say how the question was settled and cite the evidence that answers it.")).color(t.text_dim)).wrap());
    ui.add_space(theme::space::SM);
    let r = ui.add(
        egui::TextEdit::multiline(&mut app.state.prep_resolution)
            .hint_text(tr("How was it settled?"))
            .desired_rows(3)
            .desired_width(f32::INFINITY)
            .frame(widgets::text_field_frame(&t)),
    );
    widgets::named(r, "Resolution");
    ui.add_space(theme::space::SM);
    evidence_picker(app, ui);
    ui.add_space(theme::space::MD);
    let ok = !app.state.prep_resolution.trim().is_empty() && !app.state.prep_evidence.is_empty();
    ui.horizontal(|ui| {
        if widgets::primary_icon(ui, None, "Mark as resolved", ok).clicked() && ok {
            app.submit_resolve(root, unknown_id);
            *close = true;
        }
        if widgets::secondary(ui, None, "Cancel").clicked() {
            *close = true;
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::project::Facts;
    use craft_anything_ai::rebuild::{RunSet, StandIns};
    use craft_anything_ai::{AiConfig, BackendConfig, BackendEntry, BackendKind};
    use craft_anything_engine::evidence::{Environment, EvidenceBuilder, Subject, Unknown};
    use craft_anything_engine::project::{Project, Purpose};
    use craft_anything_engine::workspace::{TargetRef, Workspace};

    fn wait_job(app: &mut CraftApp, job: u64) {
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(10);
        loop {
            let mut finished = false;
            for done in app.jobs.poll() {
                if done.job == job {
                    finished = true;
                }
                app.handle_done(done);
            }
            if finished {
                break;
            }
            assert!(std::time::Instant::now() < deadline, "the job never finished");
            std::thread::sleep(std::time::Duration::from_millis(10));
        }
    }

    fn workspace_with_evidence(name: &str) -> (tempfile::TempDir, Workspace, Project, String) {
        let dir = tempfile::tempdir().unwrap();
        let target = dir.path().join("target.bin");
        std::fs::write(&target, b"MZ").unwrap();
        let ws = Workspace::create(&dir.path().join("projects"), name, "Study a program", TargetRef::Local { path: target }).unwrap();
        let project = Project::create(&ws.investigation_dir(), name, Purpose::default()).unwrap();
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
        (dir, ws, project, ev.id)
    }

    #[test]
    fn forcing_from_the_app_records_the_ui_decision_and_retries_the_build() {
        let dir = tempfile::tempdir().unwrap();
        let target = dir.path().join("target.bin");
        std::fs::write(&target, b"MZ").unwrap();
        let ws = Workspace::create(&dir.path().join("projects"), "Probe", "Study a program", TargetRef::Local { path: target }).unwrap();
        let mut app = crate::demo::app(crate::demo::engine(craft_anything_engine::Mode::Beginner, true));
        let backend =
            BackendConfig { name: "Agent".into(), kind: BackendKind::AgentCli, model: "claude-code".into(), base_url: None, ssh_host: None, enabled: true };
        let mut cfg = AiConfig::default();
        cfg.upsert(BackendEntry { config: backend.clone(), options: Default::default() });
        app.hub.save_config(&cfg).unwrap();
        app.backends = vec![backend];
        app.runs = RunSet::new(1).with_starter(StandIns::new().starter());
        app.workspace = Some(ws.clone());
        app.facts = Facts::read(&ws, None, &app.cargo_env);
        let sheet = app.facts.prep.as_deref().expect("the worker read the sheet");
        assert_eq!(sheet.state, ReadinessState::Blocked);

        app.ask_force_build(&ws.root);
        assert!(matches!(&app.state.modal, Some(Modal::ForceBuild(root)) if root == &ws.root));
        let job = app.act("core_readiness_force", json!({"project": ws.root, "reason": "First look only"}), tr("Build anyway"));
        wait_job(&mut app, job);
        let saved: serde_json::Value =
            serde_json::from_slice(&std::fs::read(ws.investigation_dir().join(craft_anything_engine::readiness::DECISION_FILE)).unwrap()).unwrap();
        assert_eq!(saved["decision"], "force");
        assert_eq!(saved["reason"], "First look only");
        assert_eq!(saved["by"], "ui");
        // The app retried the blocked build, and the gate let it start.
        assert!(app.runs.get(&ws.root).is_some(), "the build was retried and accepted");

        // The person can remove the decision again; the sheet blocks once more.
        let job = app.act(READINESS_UNFORCE_TOOL, json!({"project": ws.root}), tr("Remove the forced decision"));
        wait_job(&mut app, job);
        assert!(!ws.investigation_dir().join(craft_anything_engine::readiness::DECISION_FILE).exists());
        app.facts = Facts::read(&ws, None, &app.cargo_env);
        let sheet = app.facts.prep.as_deref().expect("the sheet is read again");
        assert!(!sheet.forced && !sheet.can_build, "{sheet:?}");
        assert_eq!(sheet.decision_history.len(), 2, "the force and the removal are kept");
        assert_eq!(sheet.decision_history[0].action, "revoke");
        assert_eq!(sheet.decision_history[1].action, "force");
    }

    #[test]
    fn recording_a_rule_and_resolving_a_question_from_the_app_refresh_the_sheet() {
        let (_dir, ws, project, ev_id) = workspace_with_evidence("Probe");
        let mut app = crate::demo::app(crate::demo::engine(craft_anything_engine::Mode::Beginner, true));
        app.workspace = Some(ws.clone());
        app.facts = Facts::read(&ws, None, &app.cargo_env);
        let sheet = app.facts.prep.as_deref().expect("the sheet is read");
        assert_eq!(sheet.state, ReadinessState::Blocked);
        assert!(sheet.blocked_by.iter().any(|b| b == "no_proved_rule"), "{:?}", sheet.blocked_by);
        assert_eq!(app.facts.evidence[0].id, ev_id, "the evidence is offered to cite");
        assert!(project.root.join("spec.md").exists(), "the spec files are current so the buttons open them");

        // The dialog's form is not ready without a statement and an evidence pick; once ready it records the rule.
        app.ask_record_rule(&ws.root);
        assert!(matches!(&app.state.modal, Some(Modal::RecordRule(root)) if root == &ws.root));
        assert!(app.submit_rule(&ws.root).is_none(), "nothing to record yet");
        app.state.prep_statement = "The program imports CreateFileW.".into();
        app.state.prep_evidence = vec![ev_id.clone()];
        app.state.prep_confidence = "derived".into();
        let job = app.submit_rule(&ws.root).expect("the form is ready");
        wait_job(&mut app, job);
        app.facts = Facts::read(&ws, None, &app.cargo_env);
        let sheet = app.facts.prep.as_deref().expect("the sheet is read again");
        assert_eq!(sheet.state, ReadinessState::Ready, "{sheet:?}");
        assert_eq!(sheet.rules.proved, 1);
        assert_eq!(sheet.claims[0].statement, "The program imports CreateFileW.");
        assert!(project.root.join("claims.json").is_file());

        // A high open question blocks the build; the dialog resolves it with the cited evidence.
        let unknown = Unknown::new("Does the format change at runtime?", "general", Severity::High);
        project.store_unknown(&unknown).unwrap();
        app.facts = Facts::read(&ws, None, &app.cargo_env);
        let sheet = app.facts.prep.as_deref().expect("the sheet is read");
        assert_eq!(sheet.state, ReadinessState::Blocked);
        assert!(sheet.blocked_by.iter().any(|b| b == "open_high_unknown"));
        app.ask_resolve_unknown(&ws.root, &unknown.id);
        assert!(matches!(&app.state.modal, Some(Modal::ResolveUnknown(root, id)) if root == &ws.root && id == &unknown.id));
        assert!(app.submit_resolve(&ws.root, &unknown.id).is_none(), "nothing to resolve yet");
        app.state.prep_resolution = "The format is fixed.".into();
        app.state.prep_evidence = vec![ev_id];
        let job = app.submit_resolve(&ws.root, &unknown.id).expect("the form is ready");
        wait_job(&mut app, job);
        app.facts = Facts::read(&ws, None, &app.cargo_env);
        let sheet = app.facts.prep.as_deref().expect("the sheet is read again");
        assert_eq!(sheet.state, ReadinessState::Ready, "{sheet:?}");
        let resolved = sheet.unknowns.iter().find(|u| u.id == unknown.id).expect("the question is kept");
        assert_eq!(resolved.status, UnknownStatus::Resolved);
        assert_eq!(resolved.resolution.as_deref(), Some("The format is fixed."));
    }
}
