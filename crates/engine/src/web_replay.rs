//! Replay a recorded web scenario: the original run's actions, visible text and screenshots are
//! the recording; a later walkthrough of the rebuilt site runs those same actions. Both runs are
//! driven by `web_walkthrough_record`; this module only compares their evidence, so it needs no
//! browser. The browser environment in the evidence (viewport, locale, time zone…) is compared
//! too; browser history and pointer hover are outside it, so run both sides in fresh browser
//! profiles. Each step compares its action's kind and parameters (a `goto` by URL path and query,
//! since the origins differ), its screenshot pixel by pixel, its visible text and its URL, so each
//! difference is reported with the step it belongs to.

use crate::html_text;
use crate::project::write_atomic;
use crate::tools::web_common;
use craft_anything_evidence::ToolError;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::collections::BTreeSet;
use std::path::{Component, Path, PathBuf};

pub const WEB_REPLAY_FILE: &str = "web-replay.json";
pub const WEB_REPLAY_REPORT_FILE: &str = "web-replay-report.json";
pub const WEB_REPLAY_URL: &str = "web-replay";
pub const WEB_REPLAY_VERSION: u32 = 1;

/// One recorded step: its action, expected visible text and screenshots of the original.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct RecordingStep {
    /// The action as the original run recorded it: the evidence's `action_params` (kind and used
    /// fields, declared secrets redacted) with the caller's `step_id` label when given.
    pub action: Value,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub url: Option<String>,
    /// Visible text lines taken from the page (DOM text or accessibility names).
    pub text: Vec<String>,
    /// Screenshot path relative to the project folder.
    pub screenshot: String,
    pub screenshot_sha256: String,
}

/// A recorded scenario: the original run's steps, ready to compare against the rebuilt site.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Recording {
    pub version: u32,
    pub scenario: String,
    /// The browser environment of the original run, when the walkthrough recorded one.
    #[serde(default)]
    pub environment: Value,
    pub steps: Vec<RecordingStep>,
}

/// The recording path of a project.
pub fn recording_path(project_root: &Path) -> PathBuf {
    project_root.join(WEB_REPLAY_FILE)
}

/// Read a project's recording.
pub fn load_recording(project_root: &Path) -> Result<Recording, ToolError> {
    let path = recording_path(project_root);
    let bytes = std::fs::read(&path).map_err(|e| ToolError::io(path.display(), e))?;
    let recording: Recording = serde_json::from_slice(&bytes).map_err(|e| ToolError::invalid(format!("{WEB_REPLAY_FILE} is unreadable: {e}")))?;
    if recording.version != WEB_REPLAY_VERSION {
        return Err(ToolError::invalid(format!("{WEB_REPLAY_FILE} has version {}; this build reads version {WEB_REPLAY_VERSION}.", recording.version))
            .with_remediation("Record the scenario again with core_spec_web_record."));
    }
    if recording.steps.is_empty() {
        return Err(ToolError::invalid(format!("{WEB_REPLAY_FILE} has no steps.")).with_remediation("Record the scenario again with core_spec_web_record."));
    }
    for step in &recording.steps {
        checked_screenshot(project_root, &step.screenshot)?;
    }
    Ok(recording)
}

/// Resolve a recording's screenshot path, refusing paths outside `web-replay/`.
fn checked_screenshot(project_root: &Path, relative: &str) -> Result<PathBuf, ToolError> {
    let path = Path::new(relative);
    let normal_only = !path.is_absolute() && !relative.contains('\\') && path.components().all(|c| matches!(c, Component::Normal(_)));
    let in_folder = matches!(path.components().next(), Some(Component::Normal(first)) if first == WEB_REPLAY_URL);
    if !normal_only || !in_folder {
        return Err(ToolError::invalid(format!("The recording's screenshot path {relative:?} is not inside {WEB_REPLAY_URL}/."))
            .with_remediation("Record the scenario again with core_spec_web_record."));
    }
    Ok(project_root.join(path))
}

/// Write a recording into the project folder and return its path as text.
pub fn save_recording(project_root: &Path, recording: &Recording) -> Result<String, ToolError> {
    let mut text = serde_json::to_string_pretty(recording).map_err(|e| ToolError::internal(format!("{WEB_REPLAY_FILE}: {e}")))?;
    text.push('\n');
    write_atomic(&recording_path(project_root), text.as_bytes())?;
    Ok(recording_path(project_root).display().to_string())
}

/// Write a replay report into the project folder.
pub fn write_report(project_root: &Path, report: &Value) -> Result<String, ToolError> {
    let path = project_root.join(WEB_REPLAY_REPORT_FILE);
    let mut text = serde_json::to_string_pretty(report).map_err(|e| ToolError::internal(format!("{WEB_REPLAY_REPORT_FILE}: {e}")))?;
    text.push('\n');
    write_atomic(&path, text.as_bytes())?;
    Ok(path.display().to_string())
}

/// The details kept in `spec-checks.json` for a web replay check: the counts and a pointer to
/// the full report in `web-replay-report.json`, so the report itself is stored once.
pub fn check_details(report: &Value) -> Value {
    json!({
        "report": WEB_REPLAY_REPORT_FILE,
        "scenario": report.get("scenario").cloned().unwrap_or(Value::Null),
        "tolerance": report.get("tolerance").cloned().unwrap_or(Value::Null),
        "counts": report.get("counts").cloned().unwrap_or(Value::Null),
    })
}

fn shot_artifact<'a>(step: &'a Value, key: &str) -> Option<&'a Value> {
    step.get(key).filter(|v| v.is_object()).or_else(|| step.get("artifacts").and_then(|a| a.get(key)).filter(|v| v.is_object()))
}

fn screenshot_bytes(step: &Value) -> Result<Option<Vec<u8>>, ToolError> {
    let Some(shot) = shot_artifact(step, "screenshot") else { return Ok(None) };
    let Some(b64) = shot.get("base64").and_then(Value::as_str) else { return Ok(None) };
    web_common::b64_decode(b64).map(Some)
}

fn accessibility_text(v: &Value) -> Option<Vec<String>> {
    let nodes = v.get("nodes")?.as_array()?;
    let mut lines = Vec::new();
    for node in nodes {
        if node.get("ignored").and_then(Value::as_bool) == Some(true) {
            continue;
        }
        if let Some(name) = node.get("name").and_then(Value::as_str) {
            let line = normalize_line(name);
            if !line.is_empty() && !lines.contains(&line) {
                lines.push(line);
            }
        }
    }
    Some(lines)
}

/// The visible text lines of a step, from its captured DOM (preferred) or accessibility tree.
fn text_for_step(step: &Value) -> Option<Vec<String>> {
    if let Some(dom) = step.get("artifacts").and_then(|a| a.get("dom")).filter(|d| d.get("state").and_then(Value::as_str) == Some("captured"))
        && let Some(html) = dom.get("text").and_then(Value::as_str)
    {
        return Some(html_text::html_visible_text(html));
    }
    if let Some(acc) = step.get("artifacts").and_then(|a| a.get("accessibility")) {
        return accessibility_text(acc);
    }
    None
}

fn normalize_line(s: &str) -> String {
    s.split_whitespace().collect::<Vec<_>>().join(" ")
}

fn step_text_required(step: &Value, what: &str) -> Result<Vec<String>, ToolError> {
    text_for_step(step).ok_or_else(|| {
        ToolError::invalid(format!("The {what} run has no captured visible text for a step.")).with_remediation(
            "Run web_walkthrough_record on it with capture.after_each_step containing \"dom\" (or \"accessibility\"), and screenshot_each_step: true.",
        )
    })
}

/// Build a recording from the original run's walkthrough result and the actions it ran.
pub fn record(project_root: &Path, scenario: &str, actions: &[Value], walkthrough: &Value) -> Result<Recording, ToolError> {
    let scenario = scenario.trim();
    let scenario = if scenario.is_empty() { "scenario" } else { scenario };
    if actions.is_empty() || actions.len() > 200 {
        return Err(ToolError::invalid("actions must contain 1..=200 steps, like web_walkthrough_record."));
    }
    if !walkthrough.get("aborted").is_none_or(Value::is_null) {
        return Err(ToolError::invalid("The original walkthrough run was aborted; record a run where every step succeeded.")
            .with_remediation("Fix the script with web_walkthrough_check, then run it on the original again."));
    }
    let steps = walkthrough.get("steps").and_then(Value::as_array).ok_or_else(|| ToolError::invalid("The original run has no steps list."))?;
    if steps.len() != actions.len() {
        return Err(ToolError::invalid(format!("The original run has {} step(s), but {} action(s) were given.", steps.len(), actions.len())));
    }
    // Validate every step before writing any file, so a bad recording leaves no partial set.
    let mut prepared = Vec::with_capacity(steps.len());
    for (i, (action, step)) in actions.iter().zip(steps).enumerate() {
        if step.get("status").and_then(Value::as_str) != Some("ok") {
            return Err(ToolError::invalid(format!("Step {} failed in the original run; a recording needs every step to succeed.", i + 1))
                .with_remediation("Make the step pass on the original site, or leave it out of the scenario."));
        }
        let expected_action = action_name(action);
        if step.get("action").and_then(Value::as_str) != Some(expected_action.as_str()) {
            return Err(ToolError::invalid(format!("Step {} of the original run is not the same action as the script ({expected_action}).", i + 1))
                .with_remediation("Give the same action list that web_walkthrough_record ran on the original."));
        }
        // The walkthrough evidence's scrubbed parameters are the one description of the action:
        // the caller's action must match them, and they are what the recording keeps.
        let Some(recorded_params) = step.get("action_params").filter(|v| v.is_object()) else {
            return Err(ToolError::invalid(format!("Step {} of the original run has no action parameters.", i + 1))
                .with_remediation("Run web_walkthrough_record from this build so its evidence records each action's parameters."));
        };
        if params_same(action, Some(recorded_params)) != Some(true) {
            return Err(ToolError::invalid(format!("Step {}'s action parameters do not match the original run.", i + 1))
                .with_remediation("Give the same action list that web_walkthrough_record ran on the original."));
        }
        let mut stored = recorded_params.clone();
        if let Some(id) = action.get("step_id").filter(|v| !v.is_null())
            && let Some(obj) = stored.as_object_mut()
        {
            obj.insert("step_id".into(), id.clone());
        }
        let bytes = screenshot_bytes(step)?.ok_or_else(|| {
            ToolError::invalid(format!("Step {} of the original run has no screenshot.", i + 1))
                .with_remediation("Run web_walkthrough_record with screenshot_each_step: true.")
        })?;
        let text = step_text_required(step, "original")?;
        prepared.push((stored, step, bytes, text));
    }
    let dir = project_root.join(WEB_REPLAY_URL);
    if dir.exists() {
        std::fs::remove_dir_all(&dir).map_err(|e| ToolError::io(dir.display(), e))?;
    }
    std::fs::create_dir_all(&dir).map_err(|e| ToolError::io(dir.display(), e))?;
    let mut recorded = Vec::with_capacity(prepared.len());
    for (i, (action, step, bytes, text)) in prepared.into_iter().enumerate() {
        let name = format!("step-{}.png", i + 1);
        write_atomic(&dir.join(&name), &bytes)?;
        recorded.push(RecordingStep {
            action: action.clone(),
            url: step.get("url").and_then(Value::as_str).map(String::from),
            text,
            screenshot: format!("{WEB_REPLAY_URL}/{name}"),
            screenshot_sha256: craft_anything_evidence::sha256_hex(&bytes),
        });
    }
    Ok(Recording {
        version: WEB_REPLAY_VERSION,
        scenario: scenario.to_string(),
        environment: walkthrough.get("environment").cloned().unwrap_or(Value::Null),
        steps: recorded,
    })
}

/// The path and query of a URL, so the original's origin and the rebuilt site's origin compare.
fn url_path(url: &str) -> String {
    let without_fragment = url.split('#').next().unwrap_or(url);
    if let Some(after_scheme) = without_fragment.find("://").map(|i| &without_fragment[i + 3..]) {
        match after_scheme.find('/') {
            Some(slash) => after_scheme[slash..].to_string(),
            None => "/".to_string(),
        }
    } else if without_fragment.starts_with('/') {
        without_fragment.to_string()
    } else {
        format!("/{without_fragment}")
    }
}

fn action_name(action: &Value) -> String {
    action.get("kind").or_else(|| action.get("action")).and_then(Value::as_str).unwrap_or("step").to_string()
}

/// The fields of an action besides its kind and its `step_id` label, with null values left out.
fn parameter_fields(obj: &serde_json::Map<String, Value>) -> serde_json::Map<String, Value> {
    obj.iter().filter(|(k, v)| !matches!(k.as_str(), "kind" | "action" | "step_id") && !v.is_null()).map(|(k, v)| (k.clone(), v.clone())).collect()
}

/// The parameter fields of a recorded or given action.
fn action_fields(action: &Value) -> serde_json::Map<String, Value> {
    action.as_object().map(parameter_fields).unwrap_or_default()
}

/// True when a text carries the redaction mark of a declared secret, so the runs cannot compare it.
fn redacted(s: &str) -> bool {
    s.contains(web_common::REDACTED)
}

/// Two parameter values are the same. A value the rebuilt run redacted (a declared secret) is
/// not comparable, so it matches any recorded value.
fn value_same(expected: &Value, actual: &Value) -> bool {
    match (expected, actual) {
        (Value::String(e), Value::String(a)) => redacted(a) || e == a,
        (Value::Object(e), Value::Object(a)) => {
            let keys: BTreeSet<&String> = e.keys().chain(a.keys()).collect();
            keys.into_iter().all(|k| match (e.get(k), a.get(k)) {
                (Some(x), Some(y)) => value_same(x, y),
                _ => false,
            })
        }
        (Value::Array(e), Value::Array(a)) => e.len() == a.len() && e.iter().zip(a).all(|(x, y)| value_same(x, y)),
        _ => expected == actual,
    }
}

/// Compare a recorded action's parameters with the rebuilt step's action parameters. A `goto`
/// compares its URL by path and query, because the rebuilt site has its own origin. `None` means
/// the rebuilt run carries no action parameters to compare.
fn params_same(recorded: &Value, actual: Option<&Value>) -> Option<bool> {
    let actual = actual?.as_object()?;
    let expected = action_fields(recorded);
    let got = parameter_fields(actual);
    let kind = action_name(recorded);
    let keys: BTreeSet<&String> = expected.keys().chain(got.keys()).collect();
    let mut same = true;
    for key in keys {
        let field_same = match (expected.get(key), got.get(key)) {
            (Some(e), Some(a)) => {
                if kind == "goto" && key.as_str() == "url" {
                    match (e.as_str(), a.as_str()) {
                        (Some(e), Some(a)) => redacted(a) || url_path(e) == url_path(a),
                        _ => false,
                    }
                } else {
                    value_same(e, a)
                }
            }
            _ => false,
        };
        if !field_same {
            same = false;
        }
    }
    Some(same)
}

fn step_id(recorded: &RecordingStep, actual: Option<&Value>) -> String {
    recorded
        .action
        .get("step_id")
        .and_then(Value::as_str)
        .or_else(|| actual.and_then(|s| s.get("step_id")).and_then(Value::as_str))
        .map(String::from)
        .unwrap_or_default()
}

/// Compare a recorded scenario with a later walkthrough of the rebuilt site.
pub fn compare(project_root: &Path, recording: &Recording, built: &Value, tolerance: u8) -> Result<Value, ToolError> {
    let actual_steps = built.get("steps").and_then(Value::as_array).ok_or_else(|| ToolError::invalid("The rebuilt run has no steps list."))?;
    let mut rows = Vec::new();
    let mut gaps = Vec::new();
    let mut matched = 0usize;
    let mut screen_changed = 0usize;
    let mut text_changed = 0usize;
    let mut failed = 0usize;
    let mut action_changed = 0usize;
    let mut action_params_changed = 0usize;
    for (i, rec) in recording.steps.iter().enumerate() {
        let n = i + 1;
        let id = step_id(rec, actual_steps.get(i));
        let action = action_name(&rec.action);
        let Some(actual) = actual_steps.get(i) else {
            failed += 1;
            gaps.push(json!({"step": n, "step_id": id, "kind": "missing_step"}));
            rows.push(json!({"step": n, "step_id": id, "action": action, "same": false, "gaps": ["missing_step"]}));
            continue;
        };
        let mut step_gaps: Vec<Value> = Vec::new();
        let actual_action = actual.get("action").and_then(Value::as_str);
        let action_kind_same = actual_action == Some(action.as_str());
        let action_params_ok = if !action_kind_same {
            action_changed += 1;
            step_gaps.push(json!({"step": n, "step_id": id, "kind": "action_changed", "expected": action, "actual": actual_action}));
            None
        } else {
            match params_same(&rec.action, actual.get("action_params")) {
                Some(true) => Some(true),
                Some(false) => {
                    action_params_changed += 1;
                    step_gaps.push(json!({
                        "step": n,
                        "step_id": id,
                        "kind": "action_params_changed",
                        "expected": action_fields(&rec.action),
                        "actual": actual.get("action_params").cloned().unwrap_or(Value::Null),
                    }));
                    Some(false)
                }
                None => {
                    action_params_changed += 1;
                    step_gaps.push(json!({
                        "step": n,
                        "step_id": id,
                        "kind": "action_params_missing",
                        "expected": action_fields(&rec.action),
                    }));
                    Some(false)
                }
            }
        };
        let action_same = action_kind_same && action_params_ok == Some(true);
        let status = actual.get("status").and_then(Value::as_str).unwrap_or("error");
        if status != "ok" {
            failed += 1;
            step_gaps.push(json!({"step": n, "step_id": id, "kind": "step_failed", "error": actual.get("error")}));
        }
        // URL path and query.
        let actual_url = actual.get("url").and_then(Value::as_str);
        let url_same = match (&rec.url, actual_url) {
            (Some(expected), Some(got)) => url_path(expected) == url_path(got),
            (Some(_), None) => false,
            _ => true,
        };
        if !url_same {
            step_gaps.push(json!({"step": n, "step_id": id, "kind": "url_changed", "expected": rec.url, "actual": actual_url}));
        }
        // Visible text.
        let expected_set: BTreeSet<&str> = rec.text.iter().map(String::as_str).collect();
        let (text_same, missing_text, unexpected_text) = match text_for_step(actual) {
            Some(actual_text) => {
                let actual_set: BTreeSet<&str> = actual_text.iter().map(String::as_str).collect();
                let missing: Vec<String> = rec.text.iter().filter(|l| !actual_set.contains(l.as_str())).take(50).cloned().collect();
                let unexpected: Vec<String> = actual_text.iter().filter(|l| !expected_set.contains(l.as_str())).take(50).cloned().collect();
                (missing.is_empty() && unexpected.is_empty(), missing, unexpected)
            }
            None => (false, vec!["(visible text was not captured)".to_string()], Vec::new()),
        };
        if !text_same {
            text_changed += 1;
            step_gaps.push(json!({"step": n, "step_id": id, "kind": "text_changed", "missing": missing_text, "unexpected": unexpected_text}));
        }
        // Screenshot pixels.
        let expected_path = checked_screenshot(project_root, &rec.screenshot)?;
        let expected_bytes = std::fs::read(&expected_path).map_err(|e| ToolError::io(expected_path.display(), e))?;
        if craft_anything_evidence::sha256_hex(&expected_bytes) != rec.screenshot_sha256 {
            return Err(ToolError::new(
                craft_anything_evidence::ErrorCode::EvidenceHashMismatch,
                format!("The recorded screenshot {} no longer matches the recording.", rec.screenshot),
            )
            .with_remediation("Record the scenario again with core_spec_web_record."));
        }
        let expected_img = web_common::decode_png(&expected_bytes)?;
        let screen = match screenshot_bytes(actual)? {
            Some(bytes) => {
                let actual_img = web_common::decode_png(&bytes)?;
                let diff = web_common::pixel_diff(&expected_img, &actual_img, tolerance);
                let same = diff.get("identical").and_then(Value::as_bool).unwrap_or(false);
                if !same {
                    screen_changed += 1;
                    let mut gap = json!({"step": n, "step_id": id, "kind": "screen_changed"});
                    if let Some(obj) = gap.as_object_mut() {
                        for key in [
                            "comparable",
                            "reason",
                            "before",
                            "after",
                            "difference_fraction",
                            "differing_pixels",
                            "total_pixels",
                            "max_channel_delta",
                            "changed_bounding_box",
                        ] {
                            if let Some(v) = diff.get(key) {
                                obj.insert(key.to_string(), v.clone());
                            }
                        }
                    }
                    step_gaps.push(gap);
                }
                (same, diff)
            }
            None => {
                screen_changed += 1;
                step_gaps.push(json!({"step": n, "step_id": id, "kind": "screenshot_missing"}));
                (false, json!({"error": "screenshot missing or unavailable"}))
            }
        };
        let same = step_gaps.is_empty();
        if same {
            matched += 1;
        }
        gaps.extend(step_gaps.iter().cloned());
        rows.push(json!({
            "step": n,
            "step_id": id,
            "action": action,
            "same": same,
            "action_same": action_same,
            "action_params_same": action_params_ok,
            "status": status,
            "url_same": url_same,
            "text_same": text_same,
            "screen_same": screen.0,
            "screen": screen.1,
            "gaps": step_gaps.iter().filter_map(|g| g.get("kind").cloned()).collect::<Vec<_>>(),
        }));
    }
    let steps = recording.steps.len();
    let extra_steps = actual_steps.len().saturating_sub(steps);
    for (offset, actual) in actual_steps.iter().skip(steps).enumerate() {
        let n = steps + offset + 1;
        let action = action_name(actual);
        gaps.push(json!({"step": n, "kind": "extra_step", "action": action}));
        rows.push(json!({"step": n, "action": action, "same": false, "gaps": ["extra_step"]}));
    }
    let aborted = built.get("aborted").filter(|v| !v.is_null()).cloned();
    if let Some(error) = &aborted {
        gaps.push(json!({"step": steps + extra_steps + 1, "kind": "aborted", "error": error}));
    }
    let environment_same = recording.environment.is_null() || built.get("environment") == Some(&recording.environment);
    if !environment_same {
        gaps.push(json!({
            "step": 0,
            "kind": "environment_changed",
            "expected": recording.environment,
            "actual": built.get("environment").cloned().unwrap_or(Value::Null),
        }));
    }
    let passed = gaps.is_empty() && matched == steps;
    // A failed replay (extra step, aborted run, changed environment, missing screenshot…) never
    // reports a perfect score, even when every recorded step matched.
    let score = if passed {
        100.0
    } else if steps == 0 {
        0.0
    } else {
        let total = steps + extra_steps;
        (100.0 * matched as f64 / total.max(1) as f64).min(99.0)
    };
    let summary = if passed {
        format!("Web replay \"{}\": all {steps} step(s) match the original (screens, text, URLs and actions).", recording.scenario)
    } else {
        let mut extra = String::new();
        if extra_steps > 0 {
            extra.push_str(&format!(", {extra_steps} extra step(s)"));
        }
        if aborted.is_some() {
            extra.push_str(", the rebuilt run was aborted");
        }
        if !environment_same {
            extra.push_str(", the browser environment differs");
        }
        format!(
            "Web replay \"{}\": {matched} of {steps} step(s) match; {screen_changed} screen difference(s), {text_changed} text difference(s), {action_changed} changed action(s), {action_params_changed} changed action parameter(s), {failed} failed step(s){extra}.",
            recording.scenario
        )
    };
    Ok(json!({
        "kind": "web_replay",
        "scenario": recording.scenario,
        "passed": passed,
        "score": score,
        "summary": summary,
        "tolerance": tolerance,
        "aborted": aborted,
        "counts": {
            "steps": steps,
            "matched_steps": matched,
            "screen_changed": screen_changed,
            "text_changed": text_changed,
            "action_changed": action_changed,
            "action_params_changed": action_params_changed,
            "failed_steps": failed,
            "extra_steps": extra_steps,
            "environment_same": environment_same,
        },
        "steps": rows,
        "gaps": gaps,
    }))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_redacted_rebuilt_value_matches_any_recorded_string() {
        let mark = json!(web_common::REDACTED);
        assert!(value_same(&json!("Ada"), &mark));
        assert!(value_same(&mark, &mark));
        assert!(!value_same(&mark, &json!("Ada")), "a redacted recording needs the rebuilt run to redact too");
        assert!(!value_same(&json!("Ada"), &json!("Grace")));
        assert!(value_same(&json!({"selector": "#name", "value": "Ada"}), &json!({"selector": "#name", "value": "«redacted»"})));
    }

    #[test]
    fn urls_compare_by_path_and_query() {
        assert_eq!(url_path("http://127.0.0.1:8080/about?x=1#frag"), "/about?x=1");
        assert_eq!(url_path("https://example.com"), "/");
        assert_ne!(url_path("https://example.com/a"), url_path("https://example.com/b"));
    }

    #[test]
    fn screenshot_paths_stay_inside_the_replay_folder() {
        let root = Path::new("project");
        assert!(checked_screenshot(root, "web-replay/step-1.png").is_ok());
        assert!(checked_screenshot(root, "web-replay/../secret.png").is_err());
        assert!(checked_screenshot(root, "../secret.png").is_err());
        assert!(checked_screenshot(root, "/etc/passwd").is_err());
        assert!(checked_screenshot(root, "other/step-1.png").is_err());
        assert!(checked_screenshot(root, "web-replay\\step-1.png").is_err());
    }
}
