//! One isolated live call of an exported API client: run a single operation once against the
//! real service named by the client, with the bearer token and cookie read from the system
//! keychain when asked or else from the environment (`API_TOKEN`, `API_COOKIE`). The generated
//! client does the HTTP work, so its runtime follows its language: Python 3 or Bun. Nothing is
//! retried, no redirect is followed (a 3xx answer comes back as its HTTP status, so credentials
//! never travel to another URL), no response header is kept, and anything the tool reports or
//! journals has the secret values hidden.

use super::web_client_verify::{TempDir, runtime, tail, write};
use crate::journal;
use craft_anything_analysis::web_client::Language;
use craft_anything_evidence::{ErrorCode, ToolError};
use craft_anything_platform::cancel::CancelToken;
use craft_anything_platform::process::Process;
use craft_anything_platform::which::which;
use serde::Serialize;
use serde_json::Value;
use std::collections::BTreeMap;
use std::path::PathBuf;
use std::time::{Duration, Instant};

/// Credentials used by one live call: the system keychain when asked, else the process
/// environment. Their values never go into params, results, errors or the journal.
#[derive(Debug, Default)]
pub(super) struct EnvCredentials {
    pub(super) token: Option<String>,
    pub(super) cookie: Option<String>,
    pub(super) api_base_url: Option<String>,
    /// True when the token came from the system keychain rather than `API_TOKEN`.
    pub(super) token_from_store: bool,
    /// True when the cookie came from the system keychain rather than `API_COOKIE`.
    pub(super) cookie_from_store: bool,
}

impl EnvCredentials {
    /// Read `API_TOKEN`, `API_COOKIE` and `API_BASE_URL` from this process's environment.
    pub(super) fn from_env() -> Self {
        let read = |name: &str| std::env::var(name).ok().filter(|value| !value.trim().is_empty());
        EnvCredentials {
            token: read("API_TOKEN"),
            cookie: read("API_COOKIE"),
            api_base_url: read("API_BASE_URL"),
            token_from_store: false,
            cookie_from_store: false,
        }
    }

    /// Let stored keychain credentials replace the environment ones per slot. A slot missing from
    /// the keychain keeps the environment value.
    pub(super) fn apply_stored(&mut self, stored: craft_anything_platform::api_credentials::StoredApiCredentials) {
        if let Some(token) = stored.token {
            self.token = Some(token);
            self.token_from_store = true;
        }
        if let Some(cookie) = stored.cookie {
            self.cookie = Some(cookie);
            self.cookie_from_store = true;
        }
    }

    /// Values that must never appear in a log line, an error or a returned body: the token, the
    /// cookie and each value of a `name=value` cookie pair.
    pub(super) fn secrets(&self) -> Vec<String> {
        let mut out = Vec::new();
        if let Some(token) = &self.token {
            out.push(token.clone());
        }
        if let Some(cookie) = &self.cookie {
            out.push(cookie.clone());
            for part in cookie.split(';') {
                if let Some((_, value)) = part.split_once('=') {
                    let value = value.trim();
                    if !value.is_empty() {
                        out.push(value.to_string());
                    }
                }
            }
        }
        out
    }
}

/// The one operation a live call runs, resolved from the export's manifest.
pub(super) struct CallTarget {
    pub(super) host: String,
    pub(super) operation: String,
    pub(super) method: String,
    /// Path template as the manifest names it, e.g. `/api/notes/{n}`.
    pub(super) path: String,
    /// Path with the parameter values filled in and percent-encoded.
    pub(super) concrete_path: String,
    pub(super) language: Language,
    pub(super) client_file: PathBuf,
    pub(super) query: BTreeMap<String, Value>,
    pub(super) headers: BTreeMap<String, String>,
    pub(super) body: Option<Value>,
    pub(super) content_type: Option<String>,
    pub(super) base_url: Option<String>,
}

/// The outcome of one live call, with its body bounded and secret values hidden.
pub(super) struct LiveCall {
    /// `ok` for a 2xx answer, `http_error` for any other HTTP status the client rejected.
    pub(super) outcome: &'static str,
    /// `2xx` when the client accepted the answer, else the HTTP status code.
    pub(super) status: String,
    pub(super) base_url: Option<String>,
    pub(super) body: Option<Value>,
    pub(super) body_text: Option<String>,
    pub(super) body_truncated: bool,
    pub(super) body_bytes: usize,
    pub(super) runtime: String,
    pub(super) duration_ms: u64,
    pub(super) token_sent: bool,
    pub(super) cookie_sent: bool,
    /// True when the token came from the system keychain rather than the environment.
    pub(super) token_from_store: bool,
    /// True when the cookie came from the system keychain rather than the environment.
    pub(super) cookie_from_store: bool,
}

#[derive(Serialize)]
struct RunnerSpec<'a> {
    method: &'a str,
    path: &'a str,
    query: &'a BTreeMap<String, Value>,
    headers: &'a BTreeMap<String, String>,
    body: &'a Option<Value>,
    content_type: &'a Option<String>,
    base_url: &'a Option<String>,
}

const PYTHON_RUNNER: &str = r##"import json

import urllib.error
import urllib.request

import client as generated


# The generated client calls urllib.request.urlopen. This opener turns every redirect into an
# HTTPError, so the token and cookie never travel to another URL or host.
class _NoRedirect(urllib.request.HTTPRedirectHandler):
    def redirect_request(self, req, fp, code, msg, headers, newurl):
        raise urllib.error.HTTPError(req.full_url, code, msg, headers, fp)


urllib.request.urlopen = urllib.request.build_opener(_NoRedirect).open

LIMIT = 65536


def _preview(value):
    if value is None:
        return {"body": None, "body_bytes": 0}
    if isinstance(value, str) and len(value) > LIMIT:
        text = value
    else:
        text = json.dumps(value, ensure_ascii=True)
    size = len(text.encode("utf-8"))
    if size > LIMIT:
        return {"body_text": text[:LIMIT], "body_truncated": True, "body_bytes": size}
    return {"body": value, "body_bytes": size}


def main() -> None:
    with open("call.json", encoding="utf-8") as handle:
        spec = json.load(handle)
    if spec.get("base_url"):
        c = generated.Client(base_url=spec["base_url"])
    else:
        c = generated.Client()
    base = c.base_url
    try:
        value = c._request(
            spec["method"],
            spec["path"],
            query=spec.get("query") or None,
            body=spec.get("body"),
            content_type=spec.get("content_type"),
            extra_headers=spec.get("headers") or None,
        )
    except generated.ApiError as error:
        payload = {"ok": False, "http_error": True, "base_url": base, "status": error.status}
        payload.update(_preview(error.body))
        print(json.dumps(payload, ensure_ascii=True))
        return
    except Exception as error:
        payload = {"ok": False, "http_error": False, "base_url": base, "error": f"{type(error).__name__}: {error}"}
        print(json.dumps(payload, ensure_ascii=True))
        return
    payload = {"ok": True, "base_url": base}
    payload.update(_preview(value))
    print(json.dumps(payload, ensure_ascii=True))


if __name__ == "__main__":
    main()
"##;

const TYPESCRIPT_RUNNER: &str = r##"// @ts-nocheck
import { readFileSync } from "node:fs";
import { Client, ApiError } from "./client.ts";

const LIMIT = 65536;
const spec = JSON.parse(readFileSync("call.json", "utf8"));

function preview(value: unknown) {
  if (value === undefined || value === null) return { body: null, body_bytes: 0 };
  const text = typeof value === "string" ? value : JSON.stringify(value);
  const size = new TextEncoder().encode(text).length;
  if (size > LIMIT) return { body_text: text.slice(0, LIMIT), body_truncated: true, body_bytes: size };
  return { body: value, body_bytes: size };
}

const c = new Client({
  ...(spec.base_url ? { baseUrl: spec.base_url } : {}),
  // No redirect is followed: a 3xx answer comes back as a non-2xx status, so the token and cookie
  // never travel to another URL or host.
  fetch: (input, init) => fetch(input, { ...init, redirect: "manual" }),
});
let payload;
try {
  const value = await c.request(spec.method, spec.path, {
    query: spec.query ?? undefined,
    body: spec.body ?? undefined,
    contentType: spec.content_type ?? undefined,
    headers: spec.headers ?? undefined,
  });
  payload = { ok: true, base_url: c.baseUrl, ...preview(value) };
} catch (error) {
  if (error instanceof ApiError) {
    payload = { ok: false, http_error: true, base_url: c.baseUrl, status: error.status, ...preview(error.body) };
  } else {
    payload = { ok: false, http_error: false, base_url: c.baseUrl, error: String(error) };
  }
}
console.log(JSON.stringify(payload));
"##;

/// Percent-encode one path segment as the generated clients do.
pub(super) fn encode_path_value(value: &str) -> String {
    let mut out = String::with_capacity(value.len());
    for byte in value.bytes() {
        match byte {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'.' | b'_' | b'~' => out.push(char::from(byte)),
            _ => out.push_str(&format!("%{byte:02X}")),
        }
    }
    out
}

/// A base URL with no user name or password, for the journal; `None` when there is none.
pub(super) fn safe_base_url(url: Option<&str>) -> Option<String> {
    url.map(str::trim).filter(|url| !url.is_empty()).map(without_userinfo)
}

/// A URL without any `user:password@` part, so a logged base URL never shows credentials.
pub(super) fn without_userinfo(url: &str) -> String {
    let Some((scheme, rest)) = url.split_once("://") else { return url.to_string() };
    let end = rest.find(['/', '?', '#']).unwrap_or(rest.len());
    let (authority, tail) = rest.split_at(end);
    match authority.rsplit_once('@') {
        Some((_, host)) => format!("{scheme}://{host}{tail}"),
        None => url.to_string(),
    }
}

/// `text` with every secret value replaced by `[hidden]`.
pub(super) fn scrub_text(text: &str, secrets: &[String]) -> String {
    let mut out = text.to_string();
    let mut ordered: Vec<&String> = secrets.iter().filter(|secret| !secret.is_empty()).collect();
    ordered.sort_by_key(|secret| std::cmp::Reverse(secret.len()));
    for secret in ordered {
        if out.contains(secret.as_str()) {
            out = out.replace(secret.as_str(), "[hidden]");
        }
    }
    out
}

/// A JSON value with every secret value hidden inside its strings.
pub(super) fn scrub_value(value: &Value, secrets: &[String]) -> Value {
    match value {
        Value::String(text) => Value::String(scrub_text(text, secrets)),
        Value::Array(items) => Value::Array(items.iter().map(|item| scrub_value(item, secrets)).collect()),
        Value::Object(map) => Value::Object(map.iter().map(|(key, item)| (key.clone(), scrub_value(item, secrets))).collect()),
        other => other.clone(),
    }
}

/// An error line with the environment's secrets and credential-shaped words hidden.
pub(super) fn scrub_for_log(text: &str, env: &EnvCredentials) -> String {
    scrub_text(&journal::scrubbed_line(text), &env.secrets())
}

fn runner_error(message: String, env: &EnvCredentials, remediation: &str) -> ToolError {
    ToolError::new(ErrorCode::ProgramFailed, scrub_for_log(&message, env)).with_remediation(remediation)
}

fn missing_runtime(language: Language) -> ToolError {
    match language {
        Language::Python => ToolError::new(ErrorCode::EngineMissing, "no Python 3 runtime was found on PATH, so the generated Python client cannot run")
            .with_remediation("Install Python 3.11 or newer and make sure `python3` or `python` is on PATH, then call it again."),
        Language::TypeScript => ToolError::new(ErrorCode::EngineMissing, "bun was not found on PATH, so the generated TypeScript client cannot run")
            .with_remediation("Install Bun and make sure `bun` is on PATH, or export the client in Python, then call it again."),
    }
}

/// Run one call of the generated client in a fresh temporary folder, with only the given
/// credentials in its environment, and return its outcome with secrets hidden. Stopping the
/// session (`cancel`) ends the call.
pub(super) fn run(target: &CallTarget, env: &EnvCredentials, timeout: Duration, cancel: &CancelToken) -> Result<LiveCall, ToolError> {
    let (runtime_name, program) = match target.language {
        Language::Python => runtime(&["python3", "python", "py"]).ok_or_else(|| missing_runtime(Language::Python))?,
        Language::TypeScript => which("bun").map(|path| ("bun".to_string(), path)).ok_or_else(|| missing_runtime(Language::TypeScript))?,
    };
    let size = std::fs::metadata(&target.client_file).map(|meta| meta.len()).map_err(|e| {
        ToolError::new(ErrorCode::FileError, format!("cannot read {}: {e}", target.client_file.display()))
            .with_remediation("Pass the export folder the API client export wrote.")
    })?;
    if size > 16 * 1024 * 1024 {
        return Err(ToolError::new(ErrorCode::OverLimit, format!("{} is larger than 16 MiB", target.client_file.display()))
            .with_remediation("Export the client again with fewer operations."));
    }
    let client_code = std::fs::read_to_string(&target.client_file).map_err(|e| {
        ToolError::new(ErrorCode::FileError, format!("cannot read {}: {e}", target.client_file.display()))
            .with_remediation("Pass the export folder the API client export wrote.")
    })?;
    let temp = TempDir::new().map_err(|e| ToolError::new(ErrorCode::FileError, e))?;
    let write_error = |e: String| ToolError::new(ErrorCode::FileError, e);
    write(&temp.0.join(target.language.file_name()), &client_code).map_err(write_error)?;
    let spec = RunnerSpec {
        method: &target.method,
        path: &target.concrete_path,
        query: &target.query,
        headers: &target.headers,
        body: &target.body,
        content_type: &target.content_type,
        base_url: &target.base_url,
    };
    let spec_text = serde_json::to_string(&spec).map_err(|e| ToolError::internal(e.to_string()))?;
    write(&temp.0.join("call.json"), &spec_text).map_err(write_error)?;
    let (script_name, script) = match target.language {
        Language::Python => ("run.py", PYTHON_RUNNER),
        Language::TypeScript => ("run.ts", TYPESCRIPT_RUNNER),
    };
    write(&temp.0.join(script_name), script).map_err(write_error)?;
    let stop = cancel.clone();
    let mut process = Process::new(&program)
        .cwd(&temp.0)
        // The token and cookie cross only through the environment, never the argument list.
        // Removing the three names first makes the given EnvCredentials the only source.
        .env_remove("API_TOKEN")
        .env_remove("API_COOKIE")
        .env_remove("API_BASE_URL")
        .stdout_cap(1024 * 1024)
        .stderr_cap(256 * 1024)
        .cancel_when(move || stop.is_cancelled());
    match target.language {
        Language::Python => {
            process = process.args(["-B", script_name]);
        }
        Language::TypeScript => {
            process = process.arg(script_name);
        }
    }
    if let Some(token) = &env.token {
        process = process.env("API_TOKEN", token);
    }
    if let Some(cookie) = &env.cookie {
        process = process.env("API_COOKIE", cookie);
    }
    if let Some(base_url) = &env.api_base_url {
        process = process.env("API_BASE_URL", base_url);
    }
    let started = Instant::now();
    let output = match process.timeout(timeout).run() {
        Ok(output) => output,
        Err(error) if error.code == ErrorCode::TimedOut => {
            return Err(ToolError::new(ErrorCode::TimedOut, scrub_for_log(&format!("the call to {} did not finish: {}", target.host, error.message), env))
                .with_remediation("Raise timeout_seconds (at most 120) or call it again when the service answers faster."));
        }
        Err(error) if error.code == ErrorCode::Cancelled => {
            return Err(error);
        }
        Err(error) => {
            return Err(runner_error(
                format!("the {} runner could not start: {}", runtime_name, error.message),
                env,
                "Check that the runtime starts, then call it again.",
            ));
        }
    };
    let duration_ms = started.elapsed().as_millis() as u64;
    if !output.success {
        let detail = tail(&format!("{}{}", output.stderr_text(), output.stdout_text()));
        return Err(runner_error(
            format!("the {} runner for {} exited with an error: {detail}", runtime_name, target.host),
            env,
            "Check that the generated client file is intact and the runtime runs it, then call it again.",
        ));
    }
    let stdout = output.stdout_text();
    let envelope: Value = match serde_json::from_str(stdout.trim()) {
        Ok(value) => value,
        Err(e) => {
            let detail = tail(&stdout);
            return Err(ToolError::new(
                ErrorCode::GarbledOutput,
                scrub_for_log(&format!("the {} runner printed no JSON answer ({e}): {detail}", runtime_name), env),
            )
            .with_remediation("Call it again; if it keeps failing, export the client again with this build."));
        }
    };
    let secrets = env.secrets();
    let ok = envelope.get("ok").and_then(Value::as_bool).unwrap_or(false);
    let http_error = envelope.get("http_error").and_then(Value::as_bool).unwrap_or(false);
    if !ok && !http_error {
        let detail = envelope.get("error").and_then(Value::as_str).unwrap_or("no detail");
        return Err(runner_error(
            format!("the call to {} did not get an HTTP answer: {detail}", target.host),
            env,
            "Check the base URL, the host name and the network, then call it again.",
        ));
    }
    let status =
        if ok { "2xx".to_string() } else { envelope.get("status").and_then(Value::as_u64).map(|code| code.to_string()).unwrap_or_else(|| "unknown".into()) };
    let base_url = envelope.get("base_url").and_then(Value::as_str).map(str::trim).filter(|url| !url.is_empty()).map(without_userinfo);
    let body = envelope.get("body").map(|value| scrub_value(value, &secrets));
    let body_text = envelope.get("body_text").and_then(Value::as_str).map(|text| scrub_text(text, &secrets));
    Ok(LiveCall {
        outcome: if ok { "ok" } else { "http_error" },
        status,
        base_url,
        body,
        body_text,
        body_truncated: envelope.get("body_truncated").and_then(Value::as_bool).unwrap_or(false),
        body_bytes: envelope.get("body_bytes").and_then(Value::as_u64).unwrap_or(0) as usize,
        runtime: runtime_name,
        duration_ms,
        token_sent: env.token.is_some(),
        cookie_sent: env.cookie.is_some(),
        token_from_store: env.token.is_some() && env.token_from_store,
        cookie_from_store: env.cookie.is_some() && env.cookie_from_store,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn path_segments_are_percent_encoded() {
        assert_eq!(encode_path_value("a/b c"), "a%2Fb%20c");
        assert_eq!(encode_path_value("A-Z_0.9~"), "A-Z_0.9~");
        assert_eq!(encode_path_value("é"), "%C3%A9");
    }

    #[test]
    fn secrets_are_hidden_from_text_and_json() {
        let env = EnvCredentials {
            token: Some("tok-secret".into()),
            cookie: Some("session=sess-secret; theme=dark".into()),
            api_base_url: None,
            token_from_store: false,
            cookie_from_store: false,
        };
        let secrets = env.secrets();
        let text = scrub_text("auth tok-secret session=sess-secret other:sess-secret", &secrets);
        assert!(!text.contains("tok-secret") && !text.contains("sess-secret"), "{text}");
        assert!(text.contains("[hidden]"), "{text}");
        let value = scrub_value(&json!({"a": ["tok-secret", 1]}), &secrets);
        assert_eq!(value["a"][0], "[hidden]");
        assert_eq!(value["a"][1], 1);
        let logged = scrub_for_log("API_TOKEN=tok-secret failed", &env);
        assert!(!logged.contains("tok-secret"), "{logged}");
    }

    #[test]
    fn a_url_shown_in_the_log_has_no_user_name_or_password() {
        assert_eq!(without_userinfo("https://me:pw@api.test/v1?x=1"), "https://api.test/v1?x=1");
        assert_eq!(without_userinfo("http://127.0.0.1:8080"), "http://127.0.0.1:8080");
    }
}
