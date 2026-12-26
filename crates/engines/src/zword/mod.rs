//! Our adapter for Zword, the Rust decompiler made for agents (Deep mode).
//!
//! Zword needs no Java and no long analysis: it imports the target into its own content-addressed
//! store in moments and decompiles a function in one command. Each target gets a cache folder
//! under the engine store (keyed by its SHA-256), holding a copy of its bytes and Zword's store.
//! The copy is what Zword reads, so `decompile` calls use the binary's id (its SHA-256) and never
//! hash the file again.
//!
//! Every command runs through [`craft_anything_platform::process`]: it has a deadline, honours a
//! cancel flag, and its process tree is killed on timeout or cancel. Output is JSON; a reply that
//! is still preparing indexes says so, and the same call is repeated until it finishes.

use crate::deep::{DeepDecompiler, DeepError, DeepFunction};
use craft_anything_platform::process::{Output, Process, RunningProcess, StdinMode};
use craft_anything_platform::write_atomic_private;
use serde_json::Value;
use std::ffi::OsString;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

/// Zword's engine id, as the engine table, Settings and every listing name it.
pub const ID: &str = "zword";
/// The Zword release the engine table pins.
pub const VERSION: &str = "0.2.5";
/// How long one Zword question (decompiling a function, preparing a big program) may take.
pub const REQUEST_TIME_SECS: u64 = 15 * 60;
/// Largest stdout we read from one call; a page of pseudocode is 256 KiB at most.
const STDOUT_CAP: usize = 8 * 1024 * 1024;
const STDERR_CAP: usize = 1024 * 1024;
/// Most pseudocode bytes asked of Zword in one page. Zword caps its own output near 850 KB, so a
/// 1 MiB request never yields a `next_offset`; 256 KiB keeps every page under the cap and lets a
/// very long function come back in several pages.
const MAX_BYTES: &str = "262144";
/// Largest budget one `prepare` call waits inside Zword (Zword's own maximum is 600000 ms).
const MAX_BUDGET_MS: u64 = 60_000;
/// The first `prepare` call made when a session starts: enough to import the target and build
/// what it can in a moment; anything left is prepared by the decompile calls that need it.
const IMPORT_BUDGET_MS: u64 = 2_000;

/// Where Zword is, where its store lives, and how long to wait.
#[derive(Debug, Clone)]
pub struct Config {
    /// The `zword` executable.
    pub exe: PathBuf,
    /// Craft Anything's engine store; Zword's cache goes under it.
    pub store_dir: PathBuf,
    /// How long preparing a target or decompiling one function may take in all.
    pub request_timeout: Duration,
}

impl Config {
    pub fn startup_timeout(&self) -> Duration {
        self.request_timeout
    }
}

/// The cache folder for one target, keyed by its SHA-256.
pub fn cache_dir(store: &Path, target_sha256: &str) -> PathBuf {
    store.join("zword-cache").join(target_sha256.get(..16).unwrap_or(target_sha256))
}

/// The copy of the target's bytes that Zword reads.
pub fn snapshot_path(store: &Path, target_sha256: &str) -> PathBuf {
    cache_dir(store, target_sha256).join("target.bin")
}

/// Zword's own store for this target (it holds the imported image, indexes and saved pseudocode).
fn zword_store(store: &Path, target_sha256: &str) -> PathBuf {
    cache_dir(store, target_sha256).join("store")
}

/// Write (or keep) the copy of the target and return its path. The bytes are verified against
/// `target_sha256` first, so the cache folder and Zword's binary id always name the same content.
fn ensure_snapshot(cfg: &Config, target_bytes: &[u8], target_sha256: &str) -> Result<PathBuf, DeepError> {
    if craft_anything_evidence::sha256_hex(target_bytes) != target_sha256 {
        return Err(DeepError::Other("Zword target bytes do not match the expected sha256".into()));
    }
    let path = snapshot_path(&cfg.store_dir, target_sha256);
    let dir = path.parent().unwrap_or(&cfg.store_dir);
    std::fs::create_dir_all(dir).map_err(|e| DeepError::Other(format!("Zword could not make its cache folder: {e}")))?;
    // The cached copy is trusted only when its bytes still hash to the target's SHA-256: the
    // store and binary id must name the same content for Zword to decompile the right program.
    let fresh = std::fs::read(&path).is_ok_and(|cached| cached.len() == target_bytes.len() && craft_anything_evidence::sha256_hex(&cached) == target_sha256);
    if !fresh {
        write_atomic_private(&path, target_bytes).map_err(|e| DeepError::Other(format!("Zword could not copy the target: {e}")))?;
    }
    std::fs::create_dir_all(zword_store(&cfg.store_dir, target_sha256)).map_err(|e| DeepError::Other(format!("Zword could not make its store: {e}")))?;
    Ok(path)
}

/// Run one Zword command and wait for it, honouring `cancel` and the timeout. A non-zero exit is
/// returned as an `Ok(Output)`: Zword writes its errors as JSON on stdout with exit code 1.
fn run(exe: &Path, args: &[OsString], timeout: Duration, cancel: Option<&dyn Fn() -> bool>) -> Result<Output, DeepError> {
    if cancel.is_some_and(|c| c()) {
        return Err(DeepError::Cancelled);
    }
    if !exe.is_file() {
        return Err(DeepError::Other(format!("could not start Zword: {} isn't there", exe.display())));
    }
    let mut running: RunningProcess = Process::new(exe)
        .args(args)
        .stdin(StdinMode::Closed)
        .timeout(timeout)
        .stdout_cap(STDOUT_CAP)
        .stderr_cap(STDERR_CAP)
        .label("Zword")
        .spawn()
        .map_err(|e| DeepError::Other(format!("could not start Zword: {}", e.message)))?;
    let deadline = Instant::now() + timeout;
    loop {
        if cancel.is_some_and(|c| c()) {
            running.kill_and_wait(Duration::from_secs(5));
            return Err(DeepError::Cancelled);
        }
        if let Some(result) = running.wait_timeout(Duration::from_millis(100)) {
            return match result {
                Ok(out) => Ok(out.clone()),
                Err(e) => Err(DeepError::Other(format!("Zword did not answer: {}", e.message))),
            };
        }
        if Instant::now() >= deadline {
            running.kill_and_wait(Duration::from_secs(5));
            return Err(DeepError::Other(format!("Zword did not finish within {} s", timeout.as_secs())));
        }
    }
}

fn clip(text: &str) -> String {
    let one = text.trim().replace(['\r', '\n'], " ");
    if one.chars().count() > 300 { format!("{}…", one.chars().take(300).collect::<String>()) } else { one }
}

/// Read a JSON reply from Zword's stdout. Zword reports its own failures as JSON (`status:
/// "error"`), which callers classify; unreadable output becomes a typed failure here.
fn json_reply(out: &Output, what: &str) -> Result<Value, DeepError> {
    let text = out.stdout_text();
    let text = text.trim();
    if text.is_empty() {
        let detail = clip(&out.end_text());
        return Err(DeepError::Other(if detail.is_empty() {
            format!("Zword returned no answer for {what}")
        } else {
            format!("Zword failed during {what}: {detail}")
        }));
    }
    serde_json::from_str::<Value>(text).map_err(|e| {
        DeepError::Other(format!("Zword returned output we couldn't read for {what}: {e} (start: {})", clip(text).chars().take(160).collect::<String>()))
    })
}

fn ok_str<'a>(v: &'a Value, key: &str) -> &'a str {
    v.get(key).and_then(Value::as_str).unwrap_or("")
}

fn flag(args: &[&str]) -> Vec<OsString> {
    args.iter().map(OsString::from).collect()
}

/// Parse Zword's `--version` line (`zword 0.2.5 (commit …, target)`) into its version.
pub fn version_from(text: &str) -> Option<String> {
    let line = text.lines().map(str::trim).find(|l| l.starts_with("zword "))?;
    let rest = line.strip_prefix("zword ")?.trim();
    let version = rest.split_whitespace().next()?;
    (!version.is_empty()).then(|| version.to_string())
}

/// The first line of C pseudocode: its signature (without `{`) and the function's name.
pub fn header(pseudocode: &str) -> Option<(String, String)> {
    let line = pseudocode.lines().map(str::trim).find(|l| !l.is_empty() && !l.starts_with("//") && l.contains('(') && l.contains('{'))?;
    let signature = line.split('{').next().unwrap_or(line).trim().to_string();
    let before_params = signature.split('(').next().unwrap_or_default().trim();
    let name = before_params.split_whitespace().last()?.trim_matches('*').trim();
    let valid = name.chars().next().is_some_and(|c| c.is_ascii_alphabetic() || c == '_')
        && name.chars().all(|c| c.is_ascii_alphanumeric() || matches!(c, '_' | ':' | '~'));
    let name = name.to_string();
    valid.then_some((name, signature))
}

/// What one Zword `decompile` reply says.
#[derive(Debug, PartialEq)]
enum Answer {
    Ready {
        pseudocode: String,
        function_name: Option<String>,
        next_offset: Option<u64>,
        /// Why Zword marked this answer partial (a cut-off decompilation), in plain words.
        partial_reasons: Vec<String>,
    },
    /// The address is inside a function's range but not on recovered code: retry with
    /// `--assume-entry` (Zword's suggestion, and what Ghidra's made-on-demand function does).
    Unresolved(String),
    /// Indexes were still being prepared; the same call continues from the saved work.
    Preparing,
    NotFound(String),
    Failed(String),
    Empty,
}

/// Reasons Zword gave for a partial answer (`partial_reasons.<stage>.reasons[].reason`). The note
/// about omitted warnings is left out: it doesn't say what limited the answer.
fn partial_reasons(v: &Value) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    for stage in v.get("partial_reasons").and_then(Value::as_object).into_iter().flat_map(|o| o.values()) {
        for r in stage.get("reasons").and_then(Value::as_array).into_iter().flatten() {
            let text = r.as_str().or_else(|| r.get("reason").and_then(Value::as_str)).unwrap_or("").trim();
            if !text.is_empty() && !text.contains("additional warnings omitted") && !out.iter().any(|s| s == text) {
                out.push(text.to_string());
            }
        }
    }
    out
}

fn is_not_found_message(message: &str) -> bool {
    let m = message.to_ascii_lowercase();
    ["not in file-backed executable memory", "is not in ", "not inside a function", "does not belong to a function", "not a function"]
        .iter()
        .any(|needle| m.contains(needle))
}

fn classify(v: &Value) -> Answer {
    let status = ok_str(v, "status");
    let message = ok_str(v, "message");
    if status == "error" {
        return if is_not_found_message(message) { Answer::NotFound(message.to_string()) } else { Answer::Failed(message.to_string()) };
    }
    if status == "not_found" {
        return Answer::NotFound(if message.is_empty() { "Zword found no function there".into() } else { message.to_string() });
    }
    if status == "preparing" || v.get("preparing").is_some_and(Value::is_object) {
        return Answer::Preparing;
    }
    if let Some(pseudocode) = v.get("pseudocode").and_then(Value::as_str) {
        if pseudocode.trim().is_empty() {
            return Answer::Empty;
        }
        let function_name = v.pointer("/function/name").and_then(Value::as_str).map(String::from);
        let next_offset = v.get("next_offset").and_then(Value::as_u64);
        let mut reasons = partial_reasons(v);
        if status == "partial" && reasons.is_empty() {
            reasons.push("Zword marked its answer as partial".into());
        }
        return Answer::Ready { pseudocode: pseudocode.to_string(), function_name, next_offset, partial_reasons: reasons };
    }
    if ok_str(v, "address_match") == "unresolved" {
        return Answer::Unresolved(if message.is_empty() { "Zword couldn't tell whether a function starts there".into() } else { message.to_string() });
    }
    if !message.is_empty() {
        return if is_not_found_message(message) { Answer::NotFound(message.to_string()) } else { Answer::Failed(message.to_string()) };
    }
    Answer::Empty
}

/// A live Zword target: its executable, its cache paths and the version it reported.
pub struct Session {
    exe: PathBuf,
    store: PathBuf,
    binary_id: String,
    version: Option<String>,
    request_timeout: Duration,
}

impl std::fmt::Debug for Session {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ZwordSession").field("binary_id", &self.binary_id).finish()
    }
}

impl Session {
    /// Import `target_bytes` into Zword's store for this target and get ready to decompile.
    /// Fast: Zword imports on first use, and indexes still preparing finish in later calls.
    pub fn start(
        cfg: &Config,
        target_bytes: &[u8],
        target_sha256: &str,
        cancel: &dyn Fn() -> bool,
        progress: &dyn Fn(f32, &str),
    ) -> Result<Session, DeepError> {
        if cancel() {
            return Err(DeepError::Cancelled);
        }
        progress(0.05, "Zword is getting ready…");
        let out = run(&cfg.exe, &flag(&["--version"]), Duration::from_secs(30).min(cfg.startup_timeout()), Some(cancel))?;
        let version = version_from(&out.stdout_text());
        let snapshot = ensure_snapshot(cfg, target_bytes, target_sha256)?;
        let store = zword_store(&cfg.store_dir, target_sha256);
        progress(0.3, "Zword is importing the program");
        let mut args: Vec<OsString> = vec!["prepare".into(), snapshot.into_os_string(), "--store".into(), store.clone().into_os_string()];
        args.push("--budget-ms".into());
        args.push(IMPORT_BUDGET_MS.to_string().into());
        let timeout = Duration::from_secs(30).min(cfg.startup_timeout());
        let out = run(&cfg.exe, &args, timeout, Some(cancel))?;
        let v = json_reply(&out, "prepare")?;
        if ok_str(&v, "status") == "error" {
            let why = ok_str(&v, "message");
            return Err(DeepError::Bridge {
                code: "open_failed".into(),
                message: format!("Zword could not open the program: {}", if why.is_empty() { "unknown error" } else { why }),
            });
        }
        let got = ok_str(&v, "binary_id");
        if got != target_sha256 {
            return Err(DeepError::Other(format!(
                "could not start Zword: it identified the target as {}, not {target_sha256}",
                if got.is_empty() { "(no id)" } else { got }
            )));
        }
        progress(1.0, "Zword is ready");
        Ok(Session { exe: cfg.exe.clone(), store, binary_id: target_sha256.to_string(), version, request_timeout: cfg.request_timeout })
    }

    fn decompile_call(&self, entry: u64, offset: u64, assume_entry: bool, timeout: Duration, cancel: &dyn Fn() -> bool) -> Result<Answer, DeepError> {
        let args = decompile_args(&self.binary_id, &self.store, entry, offset, assume_entry, timeout);
        let out = run(&self.exe, &args, timeout, Some(cancel))?;
        let v = json_reply(&out, "decompile")?;
        Ok(classify(&v))
    }
}

/// The command line for one `decompile` page. Offset 0 asks from the start and adds no
/// `--offset`; later pages pass the `next_offset` Zword gave.
fn decompile_args(binary_id: &str, store: &Path, entry: u64, offset: u64, assume_entry: bool, timeout: Duration) -> Vec<OsString> {
    let budget = (timeout.as_millis() as u64).clamp(1_000, MAX_BUDGET_MS);
    let mut args: Vec<OsString> = vec![
        "decompile".into(),
        binary_id.into(),
        format!("{entry:#x}").into(),
        "--store".into(),
        store.as_os_str().to_os_string(),
        "--detail".into(),
        "brief".into(),
        "--max-bytes".into(),
        MAX_BYTES.into(),
        "--budget-ms".into(),
        budget.to_string().into(),
    ];
    if offset > 0 {
        args.push("--offset".into());
        args.push(offset.to_string().into());
    }
    if assume_entry {
        args.push("--assume-entry".into());
    }
    args
}

impl DeepDecompiler for Session {
    fn engine(&self) -> &'static str {
        ID
    }

    fn engine_version(&self) -> Option<String> {
        self.version.clone()
    }

    fn decompile(&self, entry: u64, cancel: &dyn Fn() -> bool, waiting: &dyn Fn(&str)) -> Result<Option<DeepFunction>, DeepError> {
        fetch_pages(entry, self.request_timeout, cancel, waiting, |offset, assume_entry, timeout| {
            self.decompile_call(entry, offset, assume_entry, timeout, cancel)
        })
    }

    fn list_functions(&self) -> Result<Vec<DeepFunction>, DeepError> {
        let args: Vec<OsString> =
            vec!["functions".into(), self.binary_id.clone().into(), "--store".into(), self.store.clone().into_os_string(), "--limit".into(), "100000".into()];
        let out = run(&self.exe, &args, Duration::from_secs(60), None)?;
        let v = json_reply(&out, "functions")?;
        if ok_str(&v, "status") == "sweep_not_prepared" {
            // Zword lists functions from a saved sweep; without one there is nothing to list.
            return Ok(Vec::new());
        }
        let mut out = Vec::new();
        for row in v.get("functions").and_then(Value::as_array).into_iter().flatten() {
            let entry = match row.get("address") {
                Some(Value::Number(n)) => n.as_u64().unwrap_or(0),
                Some(Value::String(s)) => parse_hex(s).unwrap_or(0),
                _ => 0,
            };
            let name = row.get("name").and_then(Value::as_str).map(String::from).unwrap_or_else(|| format!("sub_{entry:x}"));
            out.push(DeepFunction { entry, name, signature: None, pseudocode: None, created: false, partial_reasons: Vec::new() });
        }
        Ok(out)
    }
}

/// Ask Zword for a function page by page until it stops giving a `next_offset`, and join the
/// pseudocode. `call` performs one `decompile` request for an offset and returns its answer.
fn fetch_pages(
    entry: u64,
    request_timeout: Duration,
    cancel: &dyn Fn() -> bool,
    waiting: &dyn Fn(&str),
    mut call: impl FnMut(u64, bool, Duration) -> Result<Answer, DeepError>,
) -> Result<Option<DeepFunction>, DeepError> {
    let deadline = Instant::now() + request_timeout;
    let mut assume_entry = false;
    let mut offset = 0u64;
    let mut text = String::new();
    let mut function_name: Option<String> = None;
    let mut partial_reasons: Vec<String> = Vec::new();
    loop {
        if cancel() {
            return Err(DeepError::Cancelled);
        }
        let remaining = deadline.saturating_duration_since(Instant::now());
        if remaining.is_zero() {
            return Err(DeepError::Other(format!("Zword timed out decompiling {entry:#x} ({} s)", request_timeout.as_secs())));
        }
        let answer = call(offset, assume_entry, remaining)?;
        match answer {
            Answer::Preparing => {
                waiting("Zword is preparing this program's indexes (once per program; it finishes on its own)");
                std::thread::sleep(Duration::from_millis(50));
            }
            Answer::Unresolved(message) if !assume_entry => {
                // Zword suggests --assume-entry when the address is not on recovered code; try
                // it once, as a made-on-demand function (never saved to the index).
                let _ = message;
                assume_entry = true;
                offset = 0;
                text.clear();
                function_name = None;
                partial_reasons.clear();
            }
            Answer::Unresolved(message) => return Err(DeepError::Bridge { code: "not_found".into(), message }),
            Answer::NotFound(message) => return Err(DeepError::Bridge { code: "not_found".into(), message }),
            Answer::Failed(message) => {
                let message = if message.is_empty() { "Zword could not decompile this function".to_string() } else { message };
                return Err(DeepError::Bridge { code: "decompile_failed".into(), message });
            }
            Answer::Empty => {
                if text.trim().is_empty() {
                    return Ok(None);
                }
                break;
            }
            Answer::Ready { pseudocode, function_name: got_name, next_offset, partial_reasons: reasons } => {
                if function_name.is_none() {
                    function_name = got_name;
                }
                for reason in reasons {
                    if !partial_reasons.contains(&reason) {
                        partial_reasons.push(reason);
                    }
                }
                if !text.is_empty() && !text.ends_with('\n') && !pseudocode.starts_with('\n') {
                    text.push('\n');
                }
                text.push_str(&pseudocode);
                // Zword caps its whole output near 850 KB, so the pages end on their own; the
                // only guard needed is a `next_offset` that doesn't move forward.
                match next_offset {
                    Some(next) if next > offset => offset = next,
                    _ => break,
                }
            }
        }
    }
    if text.trim().is_empty() {
        return Ok(None);
    }
    let (parsed_name, signature) = match header(&text) {
        Some((name, signature)) => (Some(name), Some(signature)),
        None => (None, None),
    };
    let name = function_name.or(parsed_name).unwrap_or_else(|| format!("sub_{entry:x}"));
    Ok(Some(DeepFunction { entry, name, signature, pseudocode: Some(text), created: assume_entry, partial_reasons }))
}

fn parse_hex(s: &str) -> Option<u64> {
    let t = s.trim();
    let h = t.strip_prefix("0x").or_else(|| t.strip_prefix("0X")).unwrap_or(t);
    u64::from_str_radix(h, 16).ok()
}

/// Prepare a target ahead of time (Deep mode), so the builder's first decompile is quick. Zword
/// imports the target and builds its function, reference and string indexes; what is saved is
/// continued by later calls. `progress` gets a short line now and then.
pub fn prepare(cfg: &Config, target_bytes: &[u8], target_sha256: &str, cancel: &dyn Fn() -> bool, progress: &dyn Fn(&str)) -> Result<(), DeepError> {
    let snapshot = ensure_snapshot(cfg, target_bytes, target_sha256)?;
    let store = zword_store(&cfg.store_dir, target_sha256);
    let deadline = Instant::now() + cfg.request_timeout;
    let mut last = String::new();
    loop {
        if cancel() {
            return Err(DeepError::Cancelled);
        }
        let remaining = deadline.saturating_duration_since(Instant::now());
        if remaining.is_zero() {
            return Err(DeepError::Other(format!("Zword's preparation did not finish within {} s", cfg.request_timeout.as_secs())));
        }
        let budget = (remaining.as_millis() as u64).clamp(1_000, MAX_BUDGET_MS);
        let args: Vec<OsString> = vec![
            "prepare".into(),
            snapshot.clone().into_os_string(),
            "--store".into(),
            store.clone().into_os_string(),
            "--budget-ms".into(),
            budget.to_string().into(),
        ];
        let timeout = remaining.min(Duration::from_secs(MAX_BUDGET_MS / 1000 + 30));
        let out = run(&cfg.exe, &args, timeout, Some(cancel))?;
        let v = json_reply(&out, "prepare")?;
        if ok_str(&v, "status") == "error" {
            let why = ok_str(&v, "message");
            return Err(DeepError::Bridge {
                code: "open_failed".into(),
                message: format!("Zword could not open the program: {}", if why.is_empty() { "unknown error" } else { why }),
            });
        }
        let got = ok_str(&v, "binary_id");
        if got != target_sha256 {
            return Err(DeepError::Other(format!("Zword identified the target as {}, not {target_sha256}", if got.is_empty() { "(no id)" } else { got })));
        }
        if let Some(p) = v.get("preparing").filter(|p| p.is_object()) {
            let stage = ok_str(p, "stage").replace('_', " ");
            let fraction = p.get("progress").and_then(Value::as_f64).unwrap_or(0.0).clamp(0.0, 1.0);
            let line = format!("Zword is preparing the program ({}; {:.0}%)", if stage.is_empty() { "indexes".into() } else { stage }, fraction * 100.0);
            if line != last {
                progress(&line);
                last = line;
            }
            continue;
        }
        progress("Zword has prepared the program");
        return Ok(());
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn version_is_read_from_zwords_own_line() {
        assert_eq!(version_from("zword 0.2.5 (commit 913f9cd1616e, x86_64-pc-windows-msvc)\n").as_deref(), Some("0.2.5"));
        assert_eq!(version_from("something else\nzword 0.3.0\n").as_deref(), Some("0.3.0"));
        assert_eq!(version_from("zword-mcp 0.2.5"), None);
        assert_eq!(version_from(""), None);
    }

    #[test]
    fn header_reads_the_signature_and_name_of_pseudocode() {
        let code = "// assumes: microsoft_x64 at 2 calls with inferred arguments\nuint64_t sub_140001550(uint32_t rcx, uint64_t rdx) {\n    return 0;\n}\n";
        let (name, signature) = header(code).expect("a header");
        assert_eq!(name, "sub_140001550");
        assert_eq!(signature, "uint64_t sub_140001550(uint32_t rcx, uint64_t rdx)");
        // Exported C++ names keep their class qualification and pointer return types lose the star.
        let (name, _) = header("void *__cdecl Foo::bar(int x) {\n}\n").unwrap();
        assert_eq!(name, "Foo::bar");
        assert!(header("// only a comment\n").is_none());
    }

    #[test]
    fn replies_are_classified_by_status_and_payload() {
        let ready = serde_json::json!({"status": "complete", "pseudocode": "int main() {\n}", "next_offset": 3});
        assert_eq!(
            classify(&ready),
            Answer::Ready { pseudocode: "int main() {\n}".into(), function_name: None, next_offset: Some(3), partial_reasons: Vec::new() }
        );
        let named = serde_json::json!({"status": "complete", "pseudocode": "int f() {}", "function": {"name": "f"}});
        assert!(matches!(classify(&named), Answer::Ready { function_name: Some(n), .. } if n == "f"));
        assert_eq!(classify(&serde_json::json!({"status": "preparing", "preparing": {}})), Answer::Preparing);
        assert_eq!(classify(&serde_json::json!({"preparing": {"progress": 0.5}})), Answer::Preparing);
        assert!(matches!(classify(&serde_json::json!({"status": "not_found", "message": "none"})), Answer::NotFound(_)));
        assert!(matches!(
            classify(&serde_json::json!({"status": "error", "message": "0x140000000 is not in file-backed executable memory"})),
            Answer::NotFound(_)
        ));
        assert!(matches!(classify(&serde_json::json!({"status": "error", "message": "the decoder crashed"})), Answer::Failed(_)));
        // A real failure whose wording happens to mention a missing thing stays a failure, not
        // "no function at this address".
        assert!(matches!(classify(&serde_json::json!({"status": "error", "message": "index not found; no function table loaded"})), Answer::Failed(_)));
        assert!(matches!(classify(&serde_json::json!({"status": "partial", "address_match": "unresolved", "message": "unresolved"})), Answer::Unresolved(_)));
        assert_eq!(classify(&serde_json::json!({"status": "complete", "pseudocode": "  "})), Answer::Empty);
        assert_eq!(classify(&serde_json::json!({})), Answer::Empty);
    }

    #[test]
    fn several_pages_are_chained_through_next_offset() {
        let asked = std::cell::RefCell::new(Vec::new());
        let pages = [(0, "int big(void) {\n    a();\n", Some(4096)), (4096, "    b();\n", Some(8192)), (8192, "    return 0;\n}\n", None)];
        let got = fetch_pages(0x140001000, Duration::from_secs(30), &|| false, &|_| {}, |offset, assume_entry, _| {
            assert!(!assume_entry, "a ready function needs no --assume-entry");
            asked.borrow_mut().push(offset);
            let (_, pseudocode, next_offset) = pages.iter().find(|(start, _, _)| *start == offset).expect("a known page offset");
            Ok(Answer::Ready {
                pseudocode: (*pseudocode).to_string(),
                function_name: Some("big".into()),
                next_offset: *next_offset,
                partial_reasons: Vec::new(),
            })
        })
        .expect("the pages join")
        .expect("a function");
        assert_eq!(*asked.borrow(), [0, 4096, 8192]);
        assert_eq!(got.name, "big");
        assert_eq!(got.signature.as_deref(), Some("int big(void)"));
        assert_eq!(got.pseudocode.as_deref(), Some("int big(void) {\n    a();\n    b();\n    return 0;\n}\n"));
    }

    #[test]
    fn decompile_args_ask_for_256_kib_pages_and_pass_later_offsets() {
        let args = |offset, assume_entry| decompile_args("id", Path::new("/store"), 0x140001000, offset, assume_entry, Duration::from_secs(30));
        let words = |args: &[OsString]| args.iter().map(|a| a.to_string_lossy().into_owned()).collect::<Vec<_>>();
        let value = |args: &[OsString], key: &str| {
            let all = words(args);
            all.iter().position(|w| w == key).and_then(|i| all.get(i + 1).cloned())
        };
        let first = args(0, false);
        assert_eq!(value(&first, "--max-bytes").as_deref(), Some("262144"));
        assert_eq!(value(&first, "--detail").as_deref(), Some("brief"));
        assert!(!words(&first).iter().any(|w| w == "--offset" || w == "--assume-entry"));
        let later = args(4096, true);
        assert_eq!(value(&later, "--offset").as_deref(), Some("4096"));
        assert!(words(&later).iter().any(|w| w == "--assume-entry"));
    }

    #[test]
    fn a_next_offset_that_does_not_advance_stops_the_loop() {
        let asked = std::cell::RefCell::new(Vec::new());
        let got = fetch_pages(0x140001000, Duration::from_secs(30), &|| false, &|_| {}, |offset, _, _| {
            asked.borrow_mut().push(offset);
            let page = if offset == 0 { ("int f() {\n", Some(128)) } else { ("}\n", Some(128)) };
            Ok(Answer::Ready { pseudocode: page.0.to_string(), function_name: None, next_offset: page.1, partial_reasons: Vec::new() })
        })
        .expect("a function")
        .expect("some text");
        assert_eq!(*asked.borrow(), [0, 128]);
        assert_eq!(got.pseudocode.as_deref(), Some("int f() {\n}\n"));
    }

    #[test]
    fn a_partial_answer_keeps_the_reason_its_pseudocode_is_cut() {
        let reply = serde_json::json!({
            "status": "partial",
            "pseudocode": "int f(void) {\n    a();\n/* output limit reached */",
            "function": {"name": "f"},
            "partial_reasons": {"decompilation": {"reasons": [
                {"reason": "pseudocode output limit reached"},
                {"reason": "additional warnings omitted after limit"}
            ]}}
        });
        let Answer::Ready { partial_reasons: reasons, .. } = classify(&reply) else { panic!("a ready answer") };
        assert_eq!(reasons, ["pseudocode output limit reached"]);
        // The joined function carries the reason to the evidence, where it becomes a limitation.
        let got =
            fetch_pages(0x140001000, Duration::from_secs(30), &|| false, &|_| {}, |_, _, _| Ok(classify(&reply))).expect("a function").expect("some text");
        assert_eq!(got.partial_reasons, ["pseudocode output limit reached"]);
        // Partial without a reason still says it is partial; a complete answer says nothing.
        let bare = classify(&serde_json::json!({"status": "partial", "pseudocode": "int g(void) {}"}));
        assert!(matches!(bare, Answer::Ready { partial_reasons: ref r, .. } if !r.is_empty()));
        let whole = classify(&serde_json::json!({"status": "complete", "pseudocode": "int h(void) {}"}));
        assert!(matches!(whole, Answer::Ready { partial_reasons: ref r, .. } if r.is_empty()));
    }

    #[test]
    fn cache_paths_are_content_addressed_and_short() {
        let store = Path::new("/tmp/engines");
        let sha = "4948f3edf0233d75a987249313cf4f3c9144726c5c41b90f93cc140a5f2b0c38";
        assert_eq!(cache_dir(store, sha), store.join("zword-cache").join("4948f3edf0233d75"));
        assert_eq!(snapshot_path(store, sha), store.join("zword-cache").join("4948f3edf0233d75").join("target.bin"));
        assert_eq!(zword_store(store, sha), store.join("zword-cache").join("4948f3edf0233d75").join("store"));
        // A short or odd hash never panics.
        let _ = cache_dir(store, "abc");
        let _ = cache_dir(store, "");
    }
}
