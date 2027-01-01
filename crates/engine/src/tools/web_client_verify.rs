//! Offline check of a generated API client: compile it, then call every generated method once
//! against a local stand-in HTTP server that expects the recorded method, path, query, body and
//! content type. The captured site is never contacted.

use craft_anything_analysis::web_client::{ExpectedCall, GeneratedClient, Language};
use craft_anything_platform::process::Process;
use craft_anything_platform::standin_server::{self, Answerer, Limits, LoopbackServer, Request, Response};
use craft_anything_platform::sync::Mutex;
use craft_anything_platform::which::which;
use serde_json::{Value, json};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

/// One check's outcome: `ok`, `failed` or `skipped`.
#[derive(Debug, Clone)]
pub(super) struct Check {
    pub(super) status: &'static str,
    pub(super) detail: Option<String>,
}

impl Check {
    fn ok() -> Self {
        Check { status: "ok", detail: None }
    }

    fn failed(detail: impl Into<String>) -> Self {
        Check { status: "failed", detail: Some(detail.into()) }
    }

    fn skipped(detail: impl Into<String>) -> Self {
        Check { status: "skipped", detail: Some(detail.into()) }
    }
}

/// The offline verification result written to the manifest and the tool result.
#[derive(Debug, Clone)]
pub(super) struct VerificationReport {
    pub(super) runtime: Option<String>,
    pub(super) syntax: Check,
    pub(super) smoke: Check,
    pub(super) smoke_passed: usize,
    pub(super) smoke_calls: usize,
}

impl VerificationReport {
    /// True when the syntax check or the smoke test failed.
    pub(super) fn failed(&self) -> bool {
        self.syntax.status == "failed" || self.smoke.status == "failed"
    }

    /// The detail of the failed step: the syntax error first, then the smoke failure.
    pub(super) fn failure_detail(&self) -> Option<&str> {
        if self.syntax.status == "failed" { self.syntax.detail.as_deref() } else { self.smoke.detail.as_deref() }
    }

    /// The detail of the step that was skipped, smoke first.
    pub(super) fn skipped_detail(&self) -> Option<&str> {
        let from_smoke = self.smoke.status == "skipped";
        let from_syntax = self.syntax.status == "skipped";
        if from_smoke && self.smoke.detail.is_some() {
            self.smoke.detail.as_deref()
        } else if from_syntax {
            self.syntax.detail.as_deref()
        } else {
            None
        }
    }

    pub(super) fn to_json(&self) -> Value {
        json!({
            "runtime": self.runtime,
            "syntax": self.syntax.status,
            "syntax_detail": self.syntax.detail,
            "smoke": self.smoke.status,
            "smoke_detail": self.smoke.detail,
            "smoke_passed": self.smoke_passed,
            "smoke_calls": self.smoke_calls,
        })
    }
}

/// A sentence for the tool summary.
pub(super) fn summary(report: &VerificationReport) -> String {
    if report.failed() {
        format!("Offline check failed: {}", report.failure_detail().unwrap_or("the client did not pass the offline check"))
    } else if report.syntax.status == "ok" && report.smoke.status == "ok" {
        format!(
            "Offline check: {} compiled the client and passed {}/{} stand-in call(s).",
            report.runtime.as_deref().unwrap_or("the runtime"),
            report.smoke_passed,
            report.smoke_calls
        )
    } else {
        format!("Offline check skipped: {}", report.skipped_detail().unwrap_or("no runtime was found"))
    }
}

pub(super) struct TempDir(pub(super) PathBuf);

impl TempDir {
    pub(super) fn new() -> Result<Self, String> {
        let nanos = SystemTime::now().duration_since(UNIX_EPOCH).map(|d| d.as_nanos()).unwrap_or(0);
        let path = std::env::temp_dir().join(format!("craft-anything-verify-{}-{nanos}", std::process::id()));
        std::fs::create_dir_all(&path).map_err(|e| format!("cannot make a temporary folder: {e}"))?;
        Ok(TempDir(path))
    }
}

impl Drop for TempDir {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

/// The first candidate on PATH that answers `--version` with a Python 3 version. On Windows
/// the `python3` name can point at the Microsoft Store alias, which opens the store or hangs
/// instead of running, so a path alone is not enough.
pub(super) fn runtime(candidates: &[&str]) -> Option<(String, PathBuf)> {
    for name in candidates {
        let Some(path) = which(name) else { continue };
        if let Ok(out) = Process::new(&path).arg("--version").timeout(Duration::from_secs(3)).run()
            && out.success
            && format!("{}{}", out.stdout_text(), out.stderr_text()).contains("Python 3.")
        {
            return Some(((*name).to_string(), path));
        }
    }
    None
}

pub(super) fn tail(text: &str) -> String {
    let text = text.trim();
    let kept: String = text.chars().rev().take(1200).collect::<String>().chars().rev().collect();
    if kept.is_empty() { "no output".into() } else { kept }
}

/// Run a prepared program, returning (success, combined output) or a plain error sentence.
fn run_process(process: Process, timeout: Duration) -> Result<(bool, String), String> {
    match process.timeout(timeout).run() {
        Ok(out) => Ok((out.success, format!("{}{}", out.stdout_text(), out.stderr_text()))),
        Err(e) => Err(e.message),
    }
}

pub(super) fn write(path: &Path, text: &str) -> Result<(), String> {
    std::fs::write(path, text).map_err(|e| format!("cannot write {}: {e}", path.display()))
}

fn python_syntax(python: &Path, dir: &Path, client: &GeneratedClient) -> Check {
    if let Err(e) = write(&dir.join("client.py"), &client.code) {
        return Check::failed(e);
    }
    let process = Process::new(python).args(["-m", "py_compile", "client.py"]).cwd(dir);
    match run_process(process, Duration::from_secs(60)) {
        Ok((true, _)) => Check::ok(),
        Ok((false, output)) => Check::failed(format!("python could not compile {}: {}", client.host, tail(&output))),
        Err(e) => Check::failed(format!("python check for {} did not run: {e}", client.host)),
    }
}

fn typescript_syntax(tsc: Option<&Path>, bun: Option<&Path>, dir: &Path, client: &GeneratedClient) -> Check {
    if let Err(e) = write(&dir.join("client.ts"), &client.code) {
        return Check::failed(e);
    }
    if let Some(tsc) = tsc {
        let process = Process::new(tsc)
            .args([
                "--noEmit",
                "--strict",
                "--exactOptionalPropertyTypes",
                "--noUncheckedIndexedAccess",
                "--target",
                "ES2022",
                "--module",
                "ESNext",
                "--moduleResolution",
                "bundler",
                "--lib",
                "ES2022,DOM",
                "client.ts",
            ])
            .cwd(dir);
        return match run_process(process, Duration::from_secs(180)) {
            Ok((true, _)) => Check::ok(),
            Ok((false, output)) => Check::failed(format!("tsc found an error in {}: {}", client.host, tail(&output))),
            Err(e) => Check::failed(format!("tsc check for {} did not run: {e}", client.host)),
        };
    }
    let Some(bun) = bun else { return Check::skipped("tsc and bun were not found on PATH") };
    let process = Process::new(bun).args(["build", "client.ts", "--outfile", "out.js", "--target", "bun"]).cwd(dir);
    match run_process(process, Duration::from_secs(120)) {
        Ok((true, _)) => Check::ok(),
        Ok((false, output)) => Check::failed(format!("bun could not parse {}: {}", client.host, tail(&output))),
        Err(e) => Check::failed(format!("bun check for {} did not run: {e}", client.host)),
    }
}

struct StandIn {
    matched: usize,
    failures: Vec<String>,
    saw_error: bool,
}

fn percent_decode(text: &str) -> String {
    let bytes = text.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        match bytes[i] {
            b'+' => {
                out.push(b' ');
                i += 1;
            }
            b'%' if i + 2 < bytes.len() => match u8::from_str_radix(&text[i + 1..i + 3], 16) {
                Ok(value) => {
                    out.push(value);
                    i += 3;
                }
                Err(_) => {
                    out.push(bytes[i]);
                    i += 1;
                }
            },
            byte => {
                out.push(byte);
                i += 1;
            }
        }
    }
    String::from_utf8_lossy(&out).to_string()
}

fn query_pairs(query: &str) -> Vec<(String, String)> {
    let mut pairs: Vec<(String, String)> = query
        .split('&')
        .filter(|part| !part.is_empty())
        .map(|part| match part.split_once('=') {
            Some((key, value)) => (percent_decode(key), percent_decode(value)),
            None => (percent_decode(part), String::new()),
        })
        .collect();
    pairs.sort();
    pairs
}

fn check_call(request: &Request, expected: &ExpectedCall) -> Vec<String> {
    let mut errors = Vec::new();
    if request.method != expected.http_method {
        errors.push(format!("method {}, expected {}", request.method, expected.http_method));
    }
    if request.path != expected.path {
        errors.push(format!("path {}, expected {}", request.path, expected.path));
    }
    let mut expected_query: Vec<(String, String)> = expected.query.iter().map(|key| (key.clone(), "x".to_string())).collect();
    expected_query.sort();
    if query_pairs(&request.query) != expected_query {
        errors.push(format!("query {:?}, expected {:?}", request.query, expected.query));
    }
    if request.header("authorization") != Some("Bearer smoke-token") {
        errors.push("missing or wrong Authorization header".to_string());
    }
    if request.header("cookie") != Some("smoke=1") {
        errors.push("missing or wrong Cookie header".to_string());
    }
    match &expected.content_type {
        Some(mime) => {
            if !request.header("content-type").is_some_and(|value| value.to_ascii_lowercase().starts_with(mime.as_str())) {
                errors.push(format!("content type {:?}, expected {mime}", request.header("content-type")));
            }
        }
        None => {
            if request.header("content-type").is_some() {
                errors.push(format!("unexpected content type {:?}", request.header("content-type")));
            }
        }
    }
    match &expected.body_marker {
        Some(marker) => {
            if !String::from_utf8_lossy(&request.body).contains(marker.as_str()) {
                errors.push(format!("body did not hold {marker:?}"));
            }
        }
        None => {
            if !request.body.is_empty() {
                errors.push("unexpected request body".to_string());
            }
        }
    }
    errors
}

/// One running stand-in server and the state its answerer shares with the check.
type StandInServer = (LoopbackServer, Arc<Mutex<StandIn>>);

/// Start a loopback stand-in server for one client's expected calls.
fn stand_in(calls: Vec<ExpectedCall>) -> Result<StandInServer, String> {
    let state = Arc::new(Mutex::new(StandIn { matched: 0, failures: Vec::new(), saw_error: false }));
    let answer_state = Arc::clone(&state);
    let answer = move |request: &Request| -> Response {
        if request.path.starts_with("/__smoke/") {
            {
                let mut state = answer_state.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
                state.saw_error = true;
            }
            return Response::json(404, &json!({"error": "smoke"}));
        }
        let mut state = answer_state.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
        let Some(expected) = calls.get(state.matched) else {
            state.failures.push(format!("unexpected extra request {} {}", request.method, request.path));
            return Response::json(500, &json!({"error": "extra"}));
        };
        let errors = check_call(request, expected);
        if errors.is_empty() {
            state.matched += 1;
            if expected.empty_response {
                Response { status: 200, headers: Vec::new(), body: Vec::new(), ..Response::default() }
            } else {
                Response::json(200, &json!({"ok": true}))
            }
        } else {
            state.failures.push(format!("{} {}: {}", expected.http_method, expected.path, errors.join("; ")));
            Response::json(500, &json!({"error": "mismatch"}))
        }
    };
    let answerer: Arc<dyn Answerer> = Arc::new(answer);
    let server = standin_server::serve(0, Limits::default(), answerer).map_err(|e| format!("cannot open a local stand-in server: {e}"))?;
    Ok((server, state))
}

fn smoke_result(host: &str, total: usize, outcome: &Result<(bool, String), String>, state: &StandIn) -> (usize, Result<(), String>) {
    let passed = state.matched;
    match outcome {
        Err(e) => (passed, Err(format!("the smoke script for {host} did not run: {e}"))),
        Ok((false, output)) => (passed, Err(format!("the smoke script for {host} failed: {}", tail(output)))),
        Ok((true, output)) => {
            if !state.failures.is_empty() {
                (passed, Err(format!("the stand-in server saw a wrong request for {host}: {}", state.failures.join("; "))))
            } else if passed != total || !state.saw_error {
                (passed, Err(format!("{passed} of {total} stand-in call(s) reached the server for {host}")))
            } else if !output.contains("SMOKE OK") {
                (passed, Err(format!("the smoke script for {host} printed no OK line: {}", tail(output))))
            } else {
                (passed, Ok(()))
            }
        }
    }
}

fn python_smoke(python: &Path, dir: &Path, client: &GeneratedClient) -> (usize, Result<(), String>) {
    if let Err(e) = write(&dir.join("client.py"), &client.code) {
        return (0, Err(e));
    }
    if let Err(e) = write(&dir.join("smoke.py"), &client.smoke.script) {
        return (0, Err(e));
    }
    let total = client.smoke.calls.len();
    let (server, state) = match stand_in(client.smoke.calls.clone()) {
        Ok(parts) => parts,
        Err(e) => return (0, Err(e)),
    };
    let base = server.url();
    let process = Process::new(python).args(["-B", "smoke.py", &base]).cwd(dir);
    let outcome = run_process(process, Duration::from_secs(60));
    drop(server);
    let state = state.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
    smoke_result(&client.host, total, &outcome, &state)
}

fn typescript_smoke(bun: &Path, dir: &Path, client: &GeneratedClient) -> (usize, Result<(), String>) {
    if let Err(e) = write(&dir.join("client.ts"), &client.code) {
        return (0, Err(e));
    }
    if let Err(e) = write(&dir.join("smoke.ts"), &client.smoke.script) {
        return (0, Err(e));
    }
    let total = client.smoke.calls.len();
    let (server, state) = match stand_in(client.smoke.calls.clone()) {
        Ok(parts) => parts,
        Err(e) => return (0, Err(e)),
    };
    let base = server.url();
    let process = Process::new(bun).args(["smoke.ts", &base]).cwd(dir);
    let outcome = run_process(process, Duration::from_secs(60));
    drop(server);
    let state = state.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
    smoke_result(&client.host, total, &outcome, &state)
}

/// Compile the clients, then run each client's smoke script against a loopback stand-in server.
pub(super) fn verify_clients(language: Language, clients: &[GeneratedClient]) -> VerificationReport {
    let smoke_calls: usize = clients.iter().map(|client| client.smoke.calls.len()).sum();
    let (python, tsc, bun) = match language {
        Language::Python => (runtime(&["python3", "python", "py"]), None, None),
        Language::TypeScript => (None, which("tsc"), which("bun")),
    };
    let runtime_label =
        python.as_ref().map(|(name, _)| name.clone()).or_else(|| tsc.as_ref().map(|_| "tsc".to_string())).or_else(|| bun.as_ref().map(|_| "bun".to_string()));
    if language == Language::Python && python.is_none() {
        let check = Check::skipped("python3 and python were not found on PATH or did not answer");
        return VerificationReport { runtime: None, syntax: check.clone(), smoke: check, smoke_passed: 0, smoke_calls };
    }
    if language == Language::TypeScript && tsc.is_none() && bun.is_none() {
        let check = Check::skipped("tsc and bun were not found on PATH");
        return VerificationReport { runtime: None, syntax: check.clone(), smoke: check, smoke_passed: 0, smoke_calls };
    }
    let temp = match TempDir::new() {
        Ok(temp) => temp,
        Err(e) => {
            let check = Check::failed(e);
            return VerificationReport { runtime: runtime_label, syntax: check.clone(), smoke: check, smoke_passed: 0, smoke_calls };
        }
    };
    let mut syntax = Check::ok();
    for (index, client) in clients.iter().enumerate() {
        let dir = temp.0.join(format!("syntax-{index}"));
        if let Err(e) = std::fs::create_dir_all(&dir) {
            syntax = Check::failed(format!("cannot make a temporary folder: {e}"));
            break;
        }
        let check = match language {
            Language::Python => match &python {
                Some((_, path)) => python_syntax(path, &dir, client),
                None => Check::skipped("python3 was not found on PATH"),
            },
            Language::TypeScript => typescript_syntax(tsc.as_deref(), bun.as_deref(), &dir, client),
        };
        if check.status != "ok" {
            syntax = check;
            break;
        }
    }
    if syntax.status == "failed" {
        return VerificationReport {
            runtime: runtime_label,
            syntax,
            smoke: Check::skipped("not run because the syntax check failed"),
            smoke_passed: 0,
            smoke_calls,
        };
    }
    let smoke_runtime = match language {
        Language::Python => python.as_ref().map(|(_, path)| path.clone()),
        Language::TypeScript => bun.clone(),
    };
    let Some(smoke_runtime) = smoke_runtime else {
        return VerificationReport {
            runtime: runtime_label,
            syntax,
            smoke: Check::skipped("bun was not found; the script needs a runtime that runs TypeScript"),
            smoke_passed: 0,
            smoke_calls,
        };
    };
    let mut passed = 0usize;
    let mut smoke = Check::ok();
    for (index, client) in clients.iter().enumerate() {
        let dir = temp.0.join(format!("smoke-{index}"));
        if let Err(e) = std::fs::create_dir_all(&dir) {
            smoke = Check::failed(format!("cannot make a temporary folder: {e}"));
            break;
        }
        let (client_passed, outcome) = match language {
            Language::Python => python_smoke(&smoke_runtime, &dir, client),
            Language::TypeScript => typescript_smoke(&smoke_runtime, &dir, client),
        };
        passed += client_passed;
        if let Err(e) = outcome {
            smoke = Check::failed(e);
            break;
        }
    }
    VerificationReport { runtime: runtime_label, syntax, smoke, smoke_passed: passed, smoke_calls }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn expected(path: &str, query: &[&str]) -> ExpectedCall {
        ExpectedCall {
            http_method: "GET".into(),
            path: path.into(),
            query: query.iter().map(|key| (*key).to_string()).collect(),
            content_type: None,
            body_marker: None,
            empty_response: false,
        }
    }

    fn request(method: &str, path: &str, query: &str) -> Request {
        Request {
            method: method.into(),
            path: path.into(),
            query: query.into(),
            headers: vec![("authorization".into(), "Bearer smoke-token".into()), ("cookie".into(), "smoke=1".into())],
            body: Vec::new(),
        }
    }

    #[test]
    fn query_pairs_decode_and_sort() {
        assert_eq!(query_pairs("b=2&a=1&a=0"), vec![("a".into(), "0".into()), ("a".into(), "1".into()), ("b".into(), "2".into())]);
        assert_eq!(query_pairs("first+name=a%20b"), vec![("first name".into(), "a b".into())]);
        assert_eq!(query_pairs(""), Vec::new());
    }

    #[test]
    fn a_failed_syntax_check_reports_the_compiler_message() {
        let report = VerificationReport {
            runtime: Some("tsc".into()),
            syntax: Check::failed("tsc found an error in a.test: bad type"),
            smoke: Check::skipped("not run because the syntax check failed"),
            smoke_passed: 0,
            smoke_calls: 2,
        };
        assert!(report.failed());
        assert_eq!(report.failure_detail(), Some("tsc found an error in a.test: bad type"));
        assert_eq!(summary(&report), "Offline check failed: tsc found an error in a.test: bad type");
        let skipped = VerificationReport {
            runtime: Some("tsc".into()),
            syntax: Check::ok(),
            smoke: Check::skipped("bun was not found; the script needs a runtime that runs TypeScript"),
            smoke_passed: 0,
            smoke_calls: 2,
        };
        assert!(!skipped.failed());
        assert!(summary(&skipped).contains("Offline check skipped: bun was not found"), "{}", summary(&skipped));
    }

    #[test]
    fn a_wrong_path_or_query_is_reported() {
        let call = expected("/items/7", &["page", "tag"]);
        assert!(check_call(&request("GET", "/items/7", "page=x&tag=x"), &call).is_empty());
        assert!(check_call(&request("GET", "/items/8", "page=x&tag=x"), &call).iter().any(|e| e.contains("path /items/8")));
        assert!(check_call(&request("GET", "/items/7", "page=x"), &call).iter().any(|e| e.contains("query")));
        assert!(check_call(&request("POST", "/items/7", "page=x&tag=x"), &call).iter().any(|e| e.contains("method POST")));
    }
}
