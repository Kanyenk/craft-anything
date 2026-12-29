//! Importing evidence exported by REA (rea-agents, `export_evidence_bundle`).
//!
//! A REA bundle (format revision 2) holds its records and its residual unknowns. The import keeps
//! each original record unchanged inside the Craft Anything record, preserves its limitations,
//! locations, confidence and authority, and records open questions as unknown records, so a
//! finding or a report can cite them. Importing the same bundle again adds nothing.

use crate::tool::{Ctx, Effects, Requires, ToolOutput, ToolSpec, Toolset, parse_params, schema_of};
use craft_anything_evidence::{
    Authority, Confidence, Environment, ErrorCode, Evidence, EvidenceBuilder, Limitation, Location, Severity, Subject, ToolError, Unknown, UnknownStatus,
    is_evidence_id, result_lists,
};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value, json};
use std::collections::{BTreeMap, BTreeSet};
use std::path::PathBuf;

pub const REA_IMPORT_TOOL: &str = "rea_bundle_import";
pub const REA_LIST_TOOL: &str = "rea_bundle_list";
pub const REA_VIEW_TOOL: &str = "rea_evidence_view";
pub const REA_BRIDGE_SHOW_TOOL: &str = "rea_bridge_show";
pub const REA_BRIDGE_SETUP_TOOL: &str = "rea_bridge_setup";

/// Value of `environment.engine` for a record imported from REA.
pub const REA_ENGINE: &str = "rea";

/// REA evidence format revision this reader understands (`EVIDENCE_FORMAT_REVISION` in REA).
pub const REA_FORMAT: u64 = 2;

/// Biggest bundle read by default. A bundle is JSON text; 64 MiB is far beyond a usual one.
const DEFAULT_MAX_BYTES: u64 = 64 * 1024 * 1024;
/// Hard ceiling for the `max_bytes` parameter.
const MAX_MAX_BYTES: u64 = 512 * 1024 * 1024;
/// Most records listed in the import result (call `rea_bundle_list` for the rest).
const MAX_REPORTED_MAPPINGS: usize = 100;
/// Most records returned by one `rea_bundle_list` call.
const MAX_LIST_LIMIT: usize = 500;

fn default_list_limit() -> usize {
    100
}

pub fn specs() -> Vec<ToolSpec> {
    vec![
        ToolSpec {
            id: REA_IMPORT_TOOL,
            title: "Import REA evidence",
            summary: "Import an evidence bundle exported by REA (rea-agents, export_evidence_bundle) into this session, so findings and reports can cite its records. Reads format revision 2 bundles and unversioned bundles from older REA releases (6.7 and earlier). Keeps each original record unchanged, preserves limitations and locations, and records REA's open questions as unknowns with their original REA record. REA's 'observed' confidence becomes 'worked it out' here; the original value stays in the record. Importing the same bundle again adds nothing.",
            beginner: "Load the proofs REA made into this investigation.",
            toolset: Toolset::Rea,
            effects: Effects::MUTATES_SESSION,
            requires: Requires::Nothing,
            input_schema: schema_of::<ReaImportParams>,
            run: rea_bundle_import,
        },
        ToolSpec {
            id: REA_LIST_TOOL,
            title: "REA evidence so far",
            summary: "The evidence records imported from REA into this session, with their original REA id, provider, confidence and limitations count. Reads the ledger only; runs no analysis.",
            beginner: "The proofs that came from REA, listed.",
            toolset: Toolset::Rea,
            effects: Effects::READ_ONLY,
            requires: Requires::Nothing,
            input_schema: schema_of::<ReaListParams>,
            run: rea_bundle_list,
        },
        ToolSpec {
            id: REA_VIEW_TOOL,
            title: "Read REA evidence",
            summary: "Read one imported REA record by its Craft Anything evidence id or its original REA evidence id: the summary, or the kept original REA record, its normalized result or its raw result. Page big lists with core_evidence_browse on the saved record.",
            beginner: "Look closely at one REA proof.",
            toolset: Toolset::Rea,
            effects: Effects::READ_ONLY.union(Effects::CARRIES_TARGET_CONTENT),
            requires: Requires::Nothing,
            input_schema: schema_of::<ReaViewParams>,
            run: rea_evidence_view,
        },
        ToolSpec {
            id: REA_BRIDGE_SHOW_TOOL,
            title: "Show the REA bridge",
            summary: "Whether the REA MCP bridge is ready: REA installed (`rea` on PATH), its MCP server (`rea --mcp`) declared as the `rea` plugin in config.toml, tools cached and exposed in this session's REA group, and whether this session is in Deep mode. This status check reads no target and runs in both modes; REA's own tools run only in Deep mode and only on targets open in Craft Anything, and Clean room refuses them.",
            beginner: "Shows whether REA's tools are connected to Craft Anything.",
            toolset: Toolset::Rea,
            effects: Effects::READ_ONLY,
            requires: Requires::Nothing,
            input_schema: schema_of::<ReaBridgeParams>,
            run: rea_bridge_show,
        },
        ToolSpec {
            id: REA_BRIDGE_SETUP_TOOL,
            title: "Set up the REA bridge",
            summary: "Declare REA's own MCP server (`rea --mcp`) as the `rea` plugin in config.toml, start it once, read its tool list and cache it, so its rea_* tools are offered in the REA group from the next start of the app or CLI. Runs REA's program, so it needs consent. Answers clearly when REA isn't installed. REA tools work only in Deep mode and on targets open in Craft Anything; Clean room refuses them.",
            beginner: "Connects REA's tools to Craft Anything.",
            toolset: Toolset::Rea,
            effects: Effects::LAUNCHES_PROCESS.union(Effects::WRITES_FILESYSTEM).union(Effects::EXECUTES_FOREIGN_CODE),
            requires: Requires::Nothing,
            input_schema: schema_of::<ReaBridgeParams>,
            run: rea_bridge_setup,
        },
    ]
}

#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct ReaImportParams {
    /// Path of an evidence bundle file written by REA's export_evidence_bundle.
    pub path: String,
    /// Refuse a bundle bigger than this many bytes (default 64 MiB, at most 512 MiB).
    #[serde(default)]
    pub max_bytes: Option<u64>,
}

#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct ReaListParams {
    #[serde(default)]
    pub offset: usize,
    /// At most 500 (default 100).
    #[serde(default = "default_list_limit")]
    pub limit: usize,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum ReaViewPart {
    /// Ids, provider, confidence, limitations count.
    #[default]
    Summary,
    /// The original REA record, unchanged.
    Original,
    /// The original record's normalized_result.
    Result,
    /// The original record's raw_result.
    Raw,
}

#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct ReaBridgeParams {}

#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct ReaViewParams {
    /// A Craft Anything evidence id of an imported record, or its original REA evidence id.
    pub evidence_id: String,
    #[serde(default)]
    pub part: ReaViewPart,
}

// ---- REA shapes (only the fields this importer reads; the original record is kept whole) ----

#[derive(Debug, Clone, Deserialize, Serialize)]
struct ReaProvider {
    id: String,
    name: String,
    #[serde(default)]
    version: Option<String>,
}

// Some fields are required only so serde refuses a broken record; the raw record is kept whole.
#[allow(dead_code)]
#[derive(Debug, Deserialize)]
struct ReaRecord {
    evidence_id: String,
    #[serde(default)]
    evidence_format: Option<u64>,
    subject: Value,
    provider: ReaProvider,
    #[serde(default)]
    analysis_profile: Value,
    predicate_type: String,
    operation: String,
    parameters: Value,
    #[serde(default)]
    raw_result: Value,
    normalized_result: Value,
    confidence: String,
    authority: String,
    #[serde(default)]
    environment: Value,
    #[serde(default)]
    limitations: Vec<String>,
    #[serde(default)]
    relationship_coverage: Value,
    #[serde(default)]
    locations: Vec<Value>,
    #[serde(default)]
    evidence_links: Vec<String>,
}

#[derive(Debug, Deserialize)]
struct ReaUnknown {
    unknown_id: String,
    #[serde(default = "first_revision")]
    revision: u64,
    question: String,
    status: String,
    severity: String,
    #[serde(default)]
    domain: String,
    #[serde(default)]
    supporting_evidence_ids: Vec<String>,
    #[serde(default)]
    contradicting_evidence_ids: Vec<String>,
    #[serde(default)]
    recommended_probes: Vec<ReaProbe>,
    #[serde(default)]
    resolution: Value,
}

#[derive(Debug, Deserialize)]
struct ReaProbe {
    operation: String,
    #[serde(default)]
    rationale: String,
}

fn first_revision() -> u64 {
    1
}

// ---- import ----

/// Which REA bundle shape a file uses.
#[derive(Clone, Copy, PartialEq, Eq)]
enum ReaFormat {
    /// REA evidence format revision 2: `evidence_format: 2` on the bundle and on every record;
    /// a subject is `{identity: {...}, name, local_path}`.
    Format2,
    /// REA 6.7 and earlier (re-a-private's snapshot): no `evidence_format` anywhere, the bundle
    /// has the seven REA sections, a subject may be null, and a file subject is
    /// `{name, format, digest: {sha256}, local_path}`.
    Legacy,
}

/// The seven sections every unversioned REA bundle has (REA's strict bundle schema).
const REA_BUNDLE_KEYS: [&str; 7] = ["artifacts", "captures", "environments", "providers", "records", "scenarios", "unknowns"];

/// The bundle's shape: format 2 when it declares `evidence_format`, else an older REA bundle.
fn bundle_format(obj: &Map<String, Value>) -> Result<ReaFormat, ToolError> {
    if let Some(format) = obj.get("evidence_format") {
        check_format(format)?;
        return Ok(ReaFormat::Format2);
    }
    for key in REA_BUNDLE_KEYS {
        match obj.get(key) {
            Some(Value::Array(_)) => {}
            Some(_) => return Err(ToolError::invalid(format!("not a REA evidence bundle: {key} is not an array"))),
            None => return Err(ToolError::invalid(format!("not a REA evidence bundle: no evidence_format and no {key} section"))),
        }
    }
    if let Some(extra) = obj.keys().find(|k| !REA_BUNDLE_KEYS.contains(&k.as_str())) {
        return Err(ToolError::invalid(format!("not a REA evidence bundle: unexpected field {extra:?}")));
    }
    Ok(ReaFormat::Legacy)
}

/// Byte cap for one import: 64 MiB by default; `max_bytes` can raise it up to the hard ceiling.
fn import_cap(max_bytes: Option<u64>) -> Result<u64, ToolError> {
    match max_bytes {
        Some(0) => Err(ToolError::invalid("max_bytes must be at least 1")),
        Some(n) => Ok(n.min(MAX_MAX_BYTES)),
        None => Ok(DEFAULT_MAX_BYTES),
    }
}

fn rea_bundle_import(ctx: &mut Ctx<'_>, params: Value) -> Result<ToolOutput, ToolError> {
    let p: ReaImportParams = parse_params(params)?;
    let cap = import_cap(p.max_bytes)?;
    let path = PathBuf::from(&p.path);
    let bytes = craft_anything_platform::fs::read_file_capped(&path, cap)?;
    let v: Value = serde_json::from_slice(&bytes).map_err(|e| {
        ToolError::invalid(format!("not a REA evidence bundle: the file is not valid JSON ({e})"))
            .with_remediation("Export the session with REA's export_evidence_bundle tool.")
    })?;
    let obj = v.as_object().ok_or_else(|| ToolError::invalid("not a REA evidence bundle: the file is not a JSON object"))?;
    if let Some(f) = obj.get("format").and_then(Value::as_str) {
        let hint = if f == "craft-anything-evidence-bundle" {
            "Use core_evidence_import for a Craft Anything bundle."
        } else {
            "Export a session bundle with REA's export_evidence_bundle tool."
        };
        return Err(ToolError::invalid(format!("not a REA evidence bundle: this is a {f} file")).with_remediation(hint));
    }
    let records_v = match obj.get("records") {
        Some(Value::Array(a)) => a,
        Some(_) => return Err(ToolError::invalid("not a REA evidence bundle: records is not an array")),
        None => {
            if obj.contains_key("evidence_id") || obj.contains_key("normalized_result") {
                return Err(ToolError::invalid("this is one REA evidence record, not a session bundle")
                    .with_remediation("Export a session bundle with REA's export_evidence_bundle tool and import that file."));
            }
            return Err(ToolError::invalid("not a REA evidence bundle: no records array"));
        }
    };
    let format = bundle_format(obj)?;

    // Convert every record and unknown first. One bad entry refuses the whole bundle, so a
    // broken bundle writes nothing.
    let mut prepared: Vec<(String, Evidence)> = Vec::with_capacity(records_v.len());
    let mut seen = BTreeSet::new();
    for (i, rv) in records_v.iter().enumerate() {
        let (rea_id, ev) = convert_record(i, rv, format)?;
        if !seen.insert(rea_id.clone()) {
            return Err(ToolError::invalid(format!("record {i}: duplicate evidence_id {rea_id}")));
        }
        prepared.push((rea_id, ev));
    }
    // REA evidence ids point at the Craft Anything ids of imported records. Records already in
    // the ledger (an earlier bundle) are mapped too, so links across bundles stay usable.
    let mut id_map: BTreeMap<String, String> =
        ctx.session.ledger().filter(|e| is_rea_evidence(e)).filter_map(|e| Some((e.result.get("evidence_id")?.as_str()?.to_string(), e.id.clone()))).collect();
    id_map.extend(prepared.iter().map(|(rea_id, ev)| (rea_id.clone(), ev.id.clone())));
    let mut unknowns = Vec::new();
    if let Some(uv) = obj.get("unknowns") {
        let arr = uv.as_array().ok_or_else(|| ToolError::invalid("not a REA evidence bundle: unknowns is not an array"))?;
        for head in rea_unknown_heads(arr)? {
            unknowns.push(convert_unknown(head, &id_map)?);
        }
    }
    let bundle_records = prepared.len();

    // Write phase.
    let mut imported = 0usize;
    let mut already_present = 0usize;
    let mut evidence = Vec::new();
    for (rea_id, ev) in prepared {
        let existed = ctx.session.resolve_evidence(&ev.id).is_ok();
        let info = json!({"rea_evidence_id": rea_id, "evidence_id": ev.id, "operation": ev.operation, "new": !existed});
        if existed {
            already_present += 1;
        } else {
            imported += 1;
        }
        ctx.session.record(ev)?;
        if evidence.len() < MAX_REPORTED_MAPPINGS {
            evidence.push(info);
        }
    }
    let mut unknowns_added = 0usize;
    let mut unknowns_updated = 0usize;
    let mut unknowns_existing = 0usize;
    for u in unknowns {
        match ctx.session.unknown(&u.id).map(|x| x.revision) {
            // Keep the head seen first, unless the bundle brings a newer revision.
            Some(rev) if rev >= u.revision => unknowns_existing += 1,
            Some(_) => {
                ctx.session.put_unknown(u)?;
                unknowns_updated += 1;
            }
            None => {
                ctx.session.put_unknown(u)?;
                unknowns_added += 1;
            }
        }
    }
    Ok(ToolOutput::Value(json!({
        "path": path,
        "bundle_records": bundle_records,
        "imported": imported,
        "already_present": already_present,
        "unknowns_added": unknowns_added,
        "unknowns_updated": unknowns_updated,
        "unknowns_existing": unknowns_existing,
        "total": ctx.session.ledger_len(),
        "evidence": evidence,
        "mapping_truncated": bundle_records > MAX_REPORTED_MAPPINGS,
    })))
}

fn check_format(format: &Value) -> Result<(), ToolError> {
    let label = match format {
        Value::Number(n) => n.to_string(),
        Value::Null => "null".to_string(),
        other => other.to_string(),
    };
    if format.as_u64() == Some(REA_FORMAT) {
        return Ok(());
    }
    Err(ToolError::new(ErrorCode::NotSupported, format!("unsupported REA evidence format {label}: this importer reads format {REA_FORMAT}")).with_remediation(
        "Keep the original export and open it with a REA reader that supports its format, or export with a REA release that writes format 2.",
    ))
}

fn convert_record(index: usize, raw: &Value, format: ReaFormat) -> Result<(String, Evidence), ToolError> {
    let at = |msg: String| ToolError::invalid(format!("record {index}: {msg}"));
    let r: ReaRecord = serde_json::from_value(raw.clone()).map_err(|e| at(e.to_string()))?;
    match (format, r.evidence_format) {
        (ReaFormat::Format2, Some(REA_FORMAT)) => {}
        (ReaFormat::Format2, Some(other)) => {
            return Err(ToolError::new(
                ErrorCode::NotSupported,
                format!("record {index}: unsupported REA evidence format {other}: this importer reads format {REA_FORMAT}"),
            )
            .with_remediation(
                "Keep the original export and open it with a REA reader that supports its format, or export with a REA release that writes format 2.",
            ));
        }
        (ReaFormat::Format2, None) => return Err(at(format!("evidence_format is missing; a format {REA_FORMAT} bundle needs it on every record"))),
        (ReaFormat::Legacy, None) => {}
        (ReaFormat::Legacy, Some(other)) => {
            return Err(at(format!("record has evidence_format {other} but the bundle has none; export the bundle again with REA")));
        }
    }
    let id = &r.evidence_id;
    if !is_evidence_id(id) {
        return Err(at(format!("evidence_id {id:?} is not an REA evidence id")));
    }
    if r.operation.trim().is_empty() {
        return Err(at(format!("{id}: operation is empty")));
    }
    if !r.parameters.is_object() {
        return Err(at(format!("{id}: parameters is not an object")));
    }
    if r.provider.id.trim().is_empty() || r.provider.name.trim().is_empty() {
        return Err(at(format!("{id}: provider needs an id and a name")));
    }
    // This app did not make the observation itself: REA's "observed" is kept as "worked it out".
    let confidence = match r.confidence.as_str() {
        "observed" | "derived" => Confidence::Derived,
        "inferred" => Confidence::Inferred,
        other => return Err(at(format!("{id}: unknown confidence {other:?}"))),
    };
    let authority = match r.authority.as_str() {
        "shipped-artifact" => Authority::OriginalFiles,
        "controlled-replay" => Authority::OurRun,
        "historical-reference" => Authority::EarlierRecord,
        "external-service" => Authority::OutsideService,
        "analyst-inference" => Authority::Reasoning,
        other => return Err(at(format!("{id}: unknown authority {other:?}"))),
    };
    let subject = convert_subject(&r.subject, format).ok_or_else(|| {
        let what = match format {
            ReaFormat::Format2 => "subject needs an identity object with a kind or a format",
            ReaFormat::Legacy => "subject needs a format and a digest sha256 (or null)",
        };
        at(format!("{id}: {what}"))
    })?;
    let mut locations = Vec::with_capacity(r.locations.len());
    for (i, l) in r.locations.iter().enumerate() {
        let loc = convert_location(l).map_err(|m| at(format!("{id}: location {i}: {m}")))?;
        locations.push(loc);
    }
    let limitations: Vec<Limitation> = r.limitations.iter().map(|s| Limitation::new("rea_limitation", s.clone())).collect();
    let environment = convert_environment(&r.provider, &r.environment);
    let wrapper = json!({
        "source": "rea",
        "evidence_id": id,
        "operation": r.operation,
        "provider": r.provider,
        "rea_confidence": r.confidence,
        "rea_authority": r.authority,
        "record": raw,
    });
    let summary = format!("Imported from REA: {} ({}).", r.operation, r.provider.name);
    let ev = EvidenceBuilder::new(r.operation, subject, environment)
        .params(r.parameters)
        .result(wrapper)
        .summary(summary)
        .confidence(confidence)
        .authority(authority)
        .limitations(limitations)
        .locations(locations)
        .target_content(true)
        .build()?;
    Ok((r.evidence_id, ev))
}

fn convert_subject(v: &Value, format: ReaFormat) -> Option<Subject> {
    match format {
        ReaFormat::Format2 => {
            let identity = v.get("identity")?.as_object()?;
            let kind = identity.get("format").and_then(Value::as_str).filter(|s| !s.is_empty()).or_else(|| identity.get("kind").and_then(Value::as_str))?;
            let sha256 = identity.get("sha256").and_then(Value::as_str).map(str::to_string);
            let name = subject_name(v);
            Some(Subject { kind: kind.to_string(), sha256, name })
        }
        ReaFormat::Legacy => {
            if v.is_null() {
                // REA records without an artifact (the residual-unknown registry's own mutation
                // records) have no subject.
                return Some(Subject { kind: "unknown".to_string(), sha256: None, name: None });
            }
            let o = v.as_object()?;
            let kind = o.get("format").and_then(Value::as_str).filter(|s| !s.is_empty())?;
            let sha256 = o.get("digest").and_then(|d| d.get("sha256")).and_then(Value::as_str).filter(|s| !s.is_empty()).map(str::to_string)?;
            let name = subject_name(v);
            Some(Subject { kind: kind.to_string(), sha256: Some(sha256), name })
        }
    }
}

fn subject_name(v: &Value) -> Option<String> {
    v.get("name")
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty())
        .map(str::to_string)
        .or_else(|| v.get("local_path").and_then(Value::as_str).and_then(file_name))
}

fn file_name(path: &str) -> Option<String> {
    let base = path.rsplit(['/', '\\']).next().unwrap_or(path);
    (!base.is_empty()).then(|| base.to_string())
}

fn convert_location(v: &Value) -> Result<Location, String> {
    let o = v.as_object().ok_or("not an object")?;
    let kind = o.get("kind").and_then(Value::as_str).ok_or("missing kind")?;
    let text = |key: &str| o.get(key).and_then(Value::as_str).map(str::to_string).ok_or(format!("missing {key}"));
    Ok(match kind {
        "address" => Location::new("address", text("address")?),
        "address-range" => Location::new("address_range", format!("{}..{}", text("start")?, text("end")?)),
        "artifact-path" => Location::new("path", text("path")?),
        "file-offset" => Location::new("file_offset", format!("{:#x}", number(o, "offset")?)),
        "file-offset-range" => Location::new("file_offset_range", format!("{:#x}..{:#x}", number(o, "start")?, number(o, "end")?)),
        other => Location::new(other, v.to_string()),
    })
}

fn number(o: &Map<String, Value>, key: &str) -> Result<u64, String> {
    o.get(key).and_then(Value::as_u64).ok_or_else(|| format!("{key} is not a non-negative integer"))
}

fn convert_environment(provider: &ReaProvider, rea_env: &Value) -> Environment {
    // Kept out of the local machine's identity so the same REA record gets the same id everywhere.
    let host = rea_env
        .as_object()
        .and_then(|e| Some(format!("{}-{}", e.get("platform")?.as_str()?, e.get("architecture")?.as_str()?)))
        .unwrap_or_else(|| "unknown".to_string());
    let engine_version = match provider.version.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
        Some(v) => format!("{} {v}", provider.name.trim()),
        None => provider.name.trim().to_string(),
    };
    Environment { clean_room: false, engine: REA_ENGINE.to_string(), engine_version: Some(engine_version), host, language_id: None }
}

// ---- unknowns ----

/// One unknown from the bundle: its newest revision, the original record of that revision, and
/// every revision the bundle held for it (in revision order).
struct ReaUnknownHead {
    parsed: ReaUnknown,
    raw: Value,
    history: Vec<Value>,
}

/// The newest revision of each unknown, with its original REA record kept whole.
fn rea_unknown_heads(arr: &[Value]) -> Result<Vec<ReaUnknownHead>, ToolError> {
    let mut heads: BTreeMap<String, ReaUnknown> = BTreeMap::new();
    let mut revisions: BTreeMap<String, Vec<(u64, Value)>> = BTreeMap::new();
    for (i, v) in arr.iter().enumerate() {
        let u: ReaUnknown = serde_json::from_value(v.clone()).map_err(|e| ToolError::invalid(format!("unknown {i}: {e}")))?;
        if u.unknown_id.trim().is_empty() {
            return Err(ToolError::invalid(format!("unknown {i}: unknown_id is empty")));
        }
        revisions.entry(u.unknown_id.clone()).or_default().push((u.revision, v.clone()));
        match heads.get(&u.unknown_id) {
            Some(prev) if prev.revision > u.revision => {}
            _ => {
                heads.insert(u.unknown_id.clone(), u);
            }
        }
    }
    let mut out = Vec::with_capacity(heads.len());
    for (id, parsed) in heads {
        let mut revs = revisions.remove(&id).unwrap_or_default();
        revs.sort_by_key(|(rev, _)| *rev);
        let raw = revs.iter().rev().find(|(rev, _)| *rev == parsed.revision).map(|(_, v)| v.clone()).unwrap_or(Value::Null);
        let history: Vec<Value> = revs.into_iter().map(|(_, v)| v).collect();
        out.push(ReaUnknownHead { parsed, raw, history });
    }
    Ok(out)
}

fn convert_unknown(head: ReaUnknownHead, ids: &BTreeMap<String, String>) -> Result<Unknown, ToolError> {
    let r = &head.parsed;
    let at = |msg: String| ToolError::invalid(format!("unknown {}: {msg}", r.unknown_id));
    if r.question.trim().is_empty() {
        return Err(at("question is empty".into()));
    }
    let severity = match r.severity.as_str() {
        "low" => Severity::Low,
        "medium" => Severity::Medium,
        "high" => Severity::High,
        "critical" => Severity::Critical,
        other => return Err(at(format!("unknown severity {other:?}"))),
    };
    let status = match r.status.as_str() {
        "open" => UnknownStatus::Open,
        "investigating" => UnknownStatus::Investigating,
        "blocked" => UnknownStatus::Blocked,
        "contradicted" => UnknownStatus::Contradicted,
        "resolved" => UnknownStatus::Resolved,
        other => return Err(at(format!("unknown status {other:?}"))),
    };
    let domain = if r.domain.trim().is_empty() { "rea" } else { r.domain.trim() };
    let mut u = Unknown::new(r.question.trim(), domain, severity);
    // Keep REA's own question id, so a report or an agent can match both sides.
    u.id = r.unknown_id.clone();
    u.revision = r.revision.max(1);
    u.status = status;
    let (rationale, resolution_ids) = resolution_of(&r.resolution).map_err(|e| at(e.message))?;
    let mut evidence_for = mapped(&r.supporting_evidence_ids, ids);
    for id in mapped(&resolution_ids, ids) {
        if !evidence_for.contains(&id) {
            evidence_for.push(id);
        }
    }
    u.evidence_for = evidence_for;
    u.evidence_against = mapped(&r.contradicting_evidence_ids, ids);
    u.probes = r
        .recommended_probes
        .iter()
        .map(|p| {
            let why = p.rationale.trim();
            if why.is_empty() { p.operation.clone() } else { format!("{}: {why}", p.operation) }
        })
        .collect();
    u.resolution = rationale;
    // Keep REA's full record (revision and scope digests, required authority, relationships,
    // mutation evidence ids, ...): Craft Anything's unknown has no field for those.
    u.imported_record = Some(head.raw);
    if head.history.len() > 1 {
        u.imported_revisions = Some(head.history);
    }
    Ok(u)
}

fn resolution_of(v: &Value) -> Result<(Option<String>, Vec<String>), ToolError> {
    let Some(res) = ImportedResolution::parse(v)? else {
        return Ok((None, Vec::new()));
    };
    Ok((res.imported_text(), res.evidence_ids))
}

/// Replaces REA evidence ids with the Craft Anything ids of the imported records.
fn mapped(ids: &[String], map: &BTreeMap<String, String>) -> Vec<String> {
    let mut out = Vec::new();
    for id in ids {
        if let Some(ca) = map.get(id)
            && !out.contains(ca)
        {
            out.push(ca.clone());
        }
    }
    out
}

// ---- imported unknown details ----

/// REA's own resolution of an imported question: how it closed and why.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ImportedResolution {
    /// `verified`, `withdrawn` or `out-of-scope`.
    pub disposition: String,
    pub rationale: Option<String>,
    /// REA evidence ids cited by the resolution.
    pub evidence_ids: Vec<String>,
}

impl ImportedResolution {
    /// Read REA's `resolution` value: `Ok(None)` when it is null. The one parser for the import
    /// and for the views, so both agree on what a resolution is.
    pub fn parse(v: &Value) -> Result<Option<ImportedResolution>, ToolError> {
        if v.is_null() {
            return Ok(None);
        }
        let o = v.as_object().ok_or_else(|| ToolError::invalid("resolution is not an object"))?;
        let text = |k: &str| o.get(k).and_then(Value::as_str).map(str::trim).filter(|s| !s.is_empty()).map(str::to_string);
        // REA says how a question closed: verified, withdrawn or out-of-scope. Keep that word,
        // so a withdrawn question does not read as proven.
        let disposition = text("disposition").unwrap_or_else(|| "verified".to_string());
        let mut evidence_ids = Vec::new();
        match o.get("evidence_ids") {
            None | Some(Value::Null) => {}
            Some(Value::Array(arr)) => {
                for x in arr {
                    let s = x.as_str().ok_or_else(|| ToolError::invalid("resolution evidence id is not a string"))?;
                    evidence_ids.push(s.to_string());
                }
            }
            Some(_) => return Err(ToolError::invalid("resolution evidence_ids is not an array")),
        }
        Ok(Some(ImportedResolution { disposition, rationale: text("rationale"), evidence_ids }))
    }

    /// `withdrawn — The export table alone cannot say …` (the disposition alone when REA gave
    /// no rationale).
    pub fn label(&self) -> String {
        match &self.rationale {
            Some(r) if !r.is_empty() => format!("{} — {r}", self.disposition),
            _ => self.disposition.clone(),
        }
    }

    /// The text the import writes into the unknown's `resolution`, so a view can tell whether
    /// that field adds anything to the original REA resolution.
    pub fn imported_text(&self) -> Option<String> {
        match (self.disposition.as_str(), self.rationale.as_deref()) {
            ("verified", Some(r)) => Some(r.to_string()),
            ("verified", None) => None,
            (d, Some(r)) => Some(format!("REA resolution ({d}): {r}")),
            (d, None) => Some(format!("REA resolution: {d}")),
        }
    }
}

/// A relation from one REA unknown to another: its type and the other unknown id.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ImportedRelation {
    pub kind: String,
    pub unknown_id: String,
}

impl ImportedRelation {
    /// `related-to unk_…` (just the id when REA gave no type).
    pub fn label(&self) -> String {
        if self.kind.is_empty() { self.unknown_id.clone() } else { format!("{} {}", self.kind, self.unknown_id) }
    }
}

/// The REA fields of an unknown imported from a REA bundle that Craft Anything keeps but has
/// no field for: REA's original resolution, the authority a settling record needs, and its
/// relations to other questions.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ImportedUnknownDetails {
    pub resolution: Option<ImportedResolution>,
    pub required_authority: Option<String>,
    pub relationships: Vec<ImportedRelation>,
}

impl ImportedUnknownDetails {
    /// True when the REA record has none of the details shown for an unknown.
    pub fn is_empty(&self) -> bool {
        self.resolution.is_none() && self.required_authority.is_none() && self.relationships.is_empty()
    }

    /// True when the unknown's `resolution` is only the text the import derived from the
    /// original REA resolution, so showing the REA line already shows it.
    pub fn covers_resolution(&self, resolution: Option<&str>) -> bool {
        match (resolution, self.resolution.as_ref().and_then(ImportedResolution::imported_text)) {
            (Some(ca), Some(rea)) => ca.trim() == rea.trim(),
            _ => false,
        }
    }
}

/// Read the REA details of an unknown imported from a REA bundle, or `None` when the unknown
/// has no imported record.
pub fn imported_unknown_details(u: &Unknown) -> Option<ImportedUnknownDetails> {
    let record = u.imported_record.as_ref()?.as_object()?;
    let text = |v: Option<&Value>| v.and_then(Value::as_str).map(str::trim).filter(|s| !s.is_empty()).map(str::to_string);
    // A resolution REA's parser would refuse is not shown; the raw record still keeps it.
    let resolution = record.get("resolution").and_then(|v| ImportedResolution::parse(v).ok().flatten());
    let relationships = record
        .get("relationships")
        .and_then(Value::as_array)
        .map(|a| {
            a.iter()
                .filter_map(|v| {
                    let o = v.as_object()?;
                    Some(ImportedRelation { kind: text(o.get("type")).unwrap_or_default(), unknown_id: text(o.get("unknown_id"))? })
                })
                .collect()
        })
        .unwrap_or_default();
    Some(ImportedUnknownDetails { resolution, required_authority: text(record.get("required_authority")), relationships })
}

// ---- list and view ----

/// True when this record came from a REA bundle (engine plus wrapper mark). The UI uses the same check.
pub fn is_rea_evidence(e: &Evidence) -> bool {
    e.environment.engine == REA_ENGINE && e.result.get("source").and_then(Value::as_str) == Some("rea")
}

fn rea_bundle_list(ctx: &mut Ctx<'_>, params: Value) -> Result<ToolOutput, ToolError> {
    let p: ReaListParams = parse_params(params)?;
    let limit = p.limit.clamp(1, MAX_LIST_LIMIT);
    let all: Vec<&Evidence> = ctx.session.ledger().filter(|e| is_rea_evidence(e)).collect();
    let total = all.len();
    let records: Vec<Value> = all
        .iter()
        .skip(p.offset)
        .take(limit)
        .map(|e| {
            let r = &e.result;
            json!({
                "evidence_id": e.id,
                "rea_evidence_id": r.get("evidence_id"),
                "operation": e.operation,
                "summary": e.summary,
                "confidence": e.confidence,
                "rea_confidence": r.get("rea_confidence"),
                "authority": e.authority,
                "rea_authority": r.get("rea_authority"),
                "provider": r.get("provider"),
                "subject": e.subject,
                "carries_target_content": e.carries_target_content,
                "limitations": e.limitations.len(),
                "locations": e.locations.len(),
                "lists": result_lists(&e.result),
            })
        })
        .collect();
    let shown = records.len();
    let next_offset = (p.offset.saturating_add(shown) < total).then_some(p.offset.saturating_add(shown));
    Ok(ToolOutput::Value(json!({
        "records": records,
        "total": total,
        "offset": p.offset,
        "limit": limit,
        "next_offset": next_offset,
    })))
}

fn rea_evidence_view(ctx: &mut Ctx<'_>, params: Value) -> Result<ToolOutput, ToolError> {
    let p: ReaViewParams = parse_params(params)?;
    let found: Option<Evidence> = ctx.session.resolve_evidence(&p.evidence_id).ok().filter(is_rea_evidence).or_else(|| {
        ctx.session.ledger().find(|e| is_rea_evidence(e) && e.result.get("evidence_id").and_then(Value::as_str) == Some(p.evidence_id.as_str())).cloned()
    });
    let ev = found.ok_or_else(|| {
        ToolError::invalid(format!("Unknown REA evidence {}", p.evidence_id))
            .with_remediation("Call rea_bundle_list for the imported REA records and their ids.")
    })?;
    let r = &ev.result;
    let record = r.get("record").cloned().unwrap_or(Value::Null);
    let body = match p.part {
        ReaViewPart::Summary => json!({
            "evidence_id": ev.id,
            "rea_evidence_id": r.get("evidence_id"),
            "operation": ev.operation,
            "summary": ev.summary,
            "confidence": ev.confidence,
            "rea_confidence": r.get("rea_confidence"),
            "authority": ev.authority,
            "rea_authority": r.get("rea_authority"),
            "provider": r.get("provider"),
            "environment": ev.environment,
            "subject": ev.subject,
            "limitations": ev.limitations,
            "locations": ev.locations,
            "coverage": ev.coverage,
            "lists": result_lists(&ev.result),
            "continue_with": "rea_evidence_view part=original|result|raw, or core_evidence_browse with this evidence_id",
        }),
        ReaViewPart::Original => json!({
            "evidence_id": ev.id,
            "rea_evidence_id": r.get("evidence_id"),
            "original": record,
        }),
        ReaViewPart::Result => json!({
            "evidence_id": ev.id,
            "rea_evidence_id": r.get("evidence_id"),
            "result": record.get("normalized_result").cloned().unwrap_or(Value::Null),
        }),
        ReaViewPart::Raw => json!({
            "evidence_id": ev.id,
            "rea_evidence_id": r.get("evidence_id"),
            "raw_result": record.get("raw_result").cloned().unwrap_or(Value::Null),
        }),
    };
    Ok(ToolOutput::Value(body))
}

// ---- MCP bridge ----

fn rea_bridge_show(ctx: &mut Ctx<'_>, params: Value) -> Result<ToolOutput, ToolError> {
    let _: ReaBridgeParams = parse_params(params)?;
    Ok(ToolOutput::Value(crate::rea_bridge::status(ctx.session)))
}

fn rea_bridge_setup(ctx: &mut Ctx<'_>, params: Value) -> Result<ToolOutput, ToolError> {
    let _: ReaBridgeParams = parse_params(params)?;
    let program = crate::rea_bridge::require_program()?;
    let (plugin, config, changed) = crate::rea_bridge::declare(ctx.session)?;
    ctx.report(None, "Reading REA's tools…");
    let tools = {
        let dir = ctx.session.config_dir();
        crate::plugins::refresh(&plugin, &dir)?
    };
    Ok(ToolOutput::Value(json!({
        "declared": plugin.id,
        "declaration_updated": changed,
        "runs": plugin.place(),
        "program": program.display().to_string(),
        "config": config.display().to_string(),
        "tools": tools.len(),
        "toolset": "rea",
        "next": "REA's tools are cached and are offered as rea_* in the REA group from the next start of the app or CLI. Call rea_bridge_show to check; in Clean room REA tools are refused, and in Deep mode they only work on targets open in Craft Anything.",
    })))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{CallOptions, Caller, Engine};
    use craft_anything_evidence::ErrorCode;
    use serde_json::json;

    fn rea_id(byte: &str) -> String {
        format!("ev_{}", byte.repeat(32))
    }

    #[test]
    fn rea_bridge_show_runs_in_clean_room_but_setup_is_refused() {
        let engine = Engine::shared(crate::testing::session(), Vec::new());
        for id in [REA_BRIDGE_SHOW_TOOL, REA_BRIDGE_SETUP_TOOL] {
            let spec = *engine.registry().get(id).unwrap();
            assert_eq!(spec.toolset, Toolset::Rea);
            assert_eq!(spec.requires, Requires::Nothing);
        }
        {
            let mut s = engine.session();
            s.settings.deep_mode = false;
        }
        // The status check reads no target: Clean room allows it and it reports the mode.
        let shown = engine.call(REA_BRIDGE_SHOW_TOOL, json!({}), CallOptions::new(Caller::Cli)).unwrap();
        assert_eq!(shown.to_json()["result"]["mode"], "clean-room");
        // Setting the bridge up starts REA: Clean room refuses it with REA's message.
        let err = engine.call(REA_BRIDGE_SETUP_TOOL, json!({}), CallOptions::new(Caller::Cli)).unwrap_err();
        assert_eq!(err.code, ErrorCode::FeatureMissing);
        assert_eq!(err.details.as_ref().and_then(|d| d.get("reason")).and_then(Value::as_str), Some("clean_room"));
        assert!(err.message.contains("REA"), "{}", err.message);
        {
            let mut s = engine.session();
            s.settings.deep_mode = true;
        }
        let out = engine.call(REA_BRIDGE_SHOW_TOOL, json!({}), CallOptions::new(Caller::Cli)).unwrap();
        let v = out.to_json();
        assert_eq!(v["result"]["mode"], "deep");
        assert_eq!(v["result"]["declared"], false);
    }

    fn sample_bundle() -> Value {
        let first = rea_id("11");
        let second = rea_id("22");
        let unknown = format!("unk_{}", "cd".repeat(32));
        json!({
            "evidence_format": 2,
            "artifacts": [],
            "providers": [],
            "environments": [],
            "scenarios": [],
            "captures": [],
            "unknowns": [
                {"unknown_id": unknown, "revision": 1, "question": "old wording?", "status": "open", "severity": "low", "domain": "native"},
                {
                    "unknown_id": unknown, "revision": 2, "question": "Which API builds the checksum?",
                    "status": "open", "severity": "high", "domain": "native",
                    "supporting_evidence_ids": [first, rea_id("ff")],
                    "contradicting_evidence_ids": [],
                    "recommended_probes": [{"operation": "inspect_pe_imports", "rationale": "list imports"}],
                    "resolution": null, "required_authority": null, "required_confidence": "derived",
                    "required_environment": null, "relationships": [], "mutation_evidence_ids": [first]
                }
            ],
            "records": [
                {
                    "evidence_id": first, "evidence_format": 2,
                    "subject": {"identity": {"kind": "file", "sha256": "a".repeat(64), "format": "pe", "architecture": null, "selection": null}, "name": "target.exe", "local_path": "C:\\tmp\\target.exe"},
                    "provider": {"id": "ghidra", "name": "Ghidra", "version": "11.4"},
                    "analysis_profile": {"profile": "x"}, "predicate_type": "rea.analysis",
                    "operation": "inspect_pe_imports", "parameters": {"path": "C:\\tmp\\target.exe"},
                    "raw_result": {"raw": true}, "normalized_result": {"imports": [{"name": "CreateFileW"}]},
                    "confidence": "observed", "authority": "shipped-artifact",
                    "environment": {"id": "win", "platform": "windows", "architecture": "x86_64", "isolation": "none"},
                    "limitations": ["imports may be bound at load", "delay imports not read"],
                    "relationship_coverage": null,
                    "locations": [{"kind": "address", "address": "0x140001000"}, {"kind": "artifact-path", "path": "target.exe"}],
                    "evidence_links": [second]
                },
                {
                    "evidence_id": second, "evidence_format": 2,
                    "subject": {"identity": {"kind": "file", "sha256": "a".repeat(64), "format": "pe"}, "name": "target.exe", "local_path": "C:\\tmp\\target.exe"},
                    "provider": {"id": "rea", "name": "REA", "version": null},
                    "analysis_profile": null, "predicate_type": "rea.analysis",
                    "operation": "decompile_function", "parameters": {"function": "checksum"},
                    "raw_result": null, "normalized_result": {"pseudocode": "int checksum(void) { return 0; }"},
                    "confidence": "derived", "authority": "shipped-artifact",
                    "environment": null, "limitations": [], "relationship_coverage": null,
                    "locations": [], "evidence_links": []
                }
            ]
        })
    }

    fn write_bundle(dir: &tempfile::TempDir, name: &str, v: &Value) -> String {
        let path = dir.path().join(name);
        std::fs::write(&path, serde_json::to_vec(v).unwrap()).unwrap();
        path.to_string_lossy().into_owned()
    }

    fn call(e: &Engine, id: &str, p: Value) -> Value {
        e.call(id, p, CallOptions::new(Caller::Cli)).unwrap().to_json()
    }

    #[test]
    fn imports_a_rea_bundle_and_keeps_everything() {
        let dir = tempfile::tempdir().unwrap();
        let bundle = sample_bundle();
        let path = write_bundle(&dir, "bundle.json", &bundle);
        let e = Engine::new(crate::testing::session());
        let r = call(&e, REA_IMPORT_TOOL, json!({"path": path}));
        assert_eq!(r["result"]["imported"], 2, "{r}");
        assert_eq!(r["result"]["already_present"], 0);
        assert_eq!(r["result"]["bundle_records"], 2);
        assert_eq!(r["result"]["unknowns_added"], 1);
        assert_eq!(r["result"]["unknowns_updated"], 0);
        assert_eq!(r["result"]["mapping_truncated"], false);
        let s = e.session();
        let records: Vec<Evidence> = s.ledger().cloned().collect();
        assert_eq!(records.len(), 2);
        let first = records.iter().find(|x| x.operation == "inspect_pe_imports").expect("first record");
        // Origin, engine and the untrusted-content mark.
        assert!(is_rea_evidence(first));
        assert!(!first.environment.clean_room);
        assert_eq!(first.environment.host, "windows-x86_64");
        assert_eq!(first.environment.engine_version.as_deref(), Some("Ghidra 11.4"));
        assert!(first.carries_target_content);
        // Confidence is capped at "worked it out"; authority is translated; limits and places stay.
        assert_eq!(first.confidence, Confidence::Derived);
        assert_eq!(first.authority, Authority::OriginalFiles);
        assert_eq!(first.limitations.iter().map(|l| l.message.as_str()).collect::<Vec<_>>(), vec!["imports may be bound at load", "delay imports not read"]);
        assert_eq!(first.locations[0], Location::new("address", "0x140001000"));
        assert_eq!(first.locations[1], Location::new("path", "target.exe"));
        assert_eq!(first.subject.kind, "pe");
        assert_eq!(first.subject.sha256.as_deref(), Some("a".repeat(64).as_str()));
        assert_eq!(first.subject.name.as_deref(), Some("target.exe"));
        assert_eq!(first.coverage.status, craft_anything_evidence::CoverageStatus::Unknown);
        // The original record is kept byte for byte (as JSON values).
        let original = &bundle["records"];
        assert_eq!(first.result["source"], "rea");
        assert_eq!(first.result["evidence_id"], original[0]["evidence_id"]);
        assert_eq!(first.result["rea_confidence"], "observed");
        assert_eq!(first.result["rea_authority"], "shipped-artifact");
        assert_eq!(first.result["record"], original[0]);
        // The second record keeps its own confidence and has no invented host.
        let second = records.iter().find(|x| x.operation == "decompile_function").expect("second record");
        assert_eq!(second.confidence, Confidence::Derived);
        assert_eq!(second.environment.host, "unknown");
        assert!(second.limitations.is_empty());
        // The unknown head (revision 2, not 1) is recorded with REA's id and mapped evidence.
        let u = s.unknowns().next().expect("one unknown");
        assert_eq!(u.id, format!("unk_{}", "cd".repeat(32)));
        assert_eq!(u.revision, 2);
        assert_eq!(u.question, "Which API builds the checksum?");
        assert_eq!(u.severity, Severity::High);
        assert_eq!(u.status, UnknownStatus::Open);
        assert_eq!(u.domain, "native");
        assert_eq!(u.probes, vec!["inspect_pe_imports: list imports".to_string()]);
        assert_eq!(u.evidence_for, vec![first.id.clone()], "only ids imported in this bundle, mapped to the Craft Anything ids");
        assert_eq!(u.evidence_against, Vec::<String>::new());
    }

    #[test]
    fn importing_the_same_bundle_again_adds_nothing() {
        let dir = tempfile::tempdir().unwrap();
        let path = write_bundle(&dir, "bundle.json", &sample_bundle());
        let e = Engine::new(crate::testing::session());
        let first = call(&e, REA_IMPORT_TOOL, json!({"path": path}));
        let ids: Vec<String> = first["result"]["evidence"].as_array().unwrap().iter().map(|x| x["evidence_id"].as_str().unwrap().to_string()).collect();
        let again = call(&e, REA_IMPORT_TOOL, json!({"path": path}));
        assert_eq!(again["result"]["imported"], 0, "{again}");
        assert_eq!(again["result"]["already_present"], 2);
        assert_eq!(again["result"]["unknowns_added"], 0);
        assert_eq!(again["result"]["unknowns_existing"], 1);
        assert_eq!(again["result"]["total"], 2);
        let again_ids: Vec<String> = again["result"]["evidence"].as_array().unwrap().iter().map(|x| x["evidence_id"].as_str().unwrap().to_string()).collect();
        assert_eq!(ids, again_ids, "the same record always gets the same id");
        assert_eq!(e.session().ledger_len(), 2);
        assert_eq!(e.session().unknowns().count(), 1);
    }

    #[test]
    fn imported_evidence_can_be_cited_by_a_finding_and_listed() {
        let dir = tempfile::tempdir().unwrap();
        let path = write_bundle(&dir, "bundle.json", &sample_bundle());
        let e = Engine::new(crate::testing::session());
        let r = call(&e, REA_IMPORT_TOOL, json!({"path": path}));
        let id = r["result"]["evidence"][0]["evidence_id"].as_str().unwrap().to_string();
        let finding = call(&e, "core_finding_record", json!({"statement": "The program imports CreateFileW.", "evidence_ids": [id]}));
        assert_eq!(finding["result"]["finding_id"], "fnd_1", "{finding}");
        let listed = call(&e, REA_LIST_TOOL, json!({}));
        assert_eq!(listed["result"]["total"], 2);
        let row = listed["result"]["records"].as_array().unwrap().iter().find(|x| x["evidence_id"] == id.as_str()).expect("listed record");
        assert_eq!(row["operation"], "inspect_pe_imports");
        assert_eq!(row["rea_evidence_id"], rea_id("11"));
        assert_eq!(row["rea_confidence"], "observed");
        assert_eq!(row["confidence"], "derived");
        assert_eq!(row["limitations"], 2);
        assert_eq!(row["provider"]["name"], "Ghidra");
    }

    #[test]
    fn list_and_view_read_both_ids_and_every_part() {
        let dir = tempfile::tempdir().unwrap();
        let bundle = sample_bundle();
        let path = write_bundle(&dir, "bundle.json", &bundle);
        let e = Engine::new(crate::testing::session());
        let r = call(&e, REA_IMPORT_TOOL, json!({"path": path}));
        let ca = r["result"]["evidence"][0]["evidence_id"].as_str().unwrap().to_string();
        let rea = rea_id("11");
        let by_ca = call(&e, REA_VIEW_TOOL, json!({"evidence_id": ca}));
        assert_eq!(by_ca["result"]["rea_evidence_id"], rea);
        assert_eq!(by_ca["result"]["confidence"], "derived");
        assert_eq!(by_ca["result"]["rea_confidence"], "observed");
        assert_eq!(by_ca["result"]["limitations"].as_array().unwrap().len(), 2);
        let by_rea = call(&e, REA_VIEW_TOOL, json!({"evidence_id": rea, "part": "original"}));
        assert_eq!(by_rea["result"]["original"], bundle["records"][0]);
        let result = call(&e, REA_VIEW_TOOL, json!({"evidence_id": ca, "part": "result"}));
        assert_eq!(result["result"]["result"], bundle["records"][0]["normalized_result"]);
        let raw = call(&e, REA_VIEW_TOOL, json!({"evidence_id": ca, "part": "raw"}));
        assert_eq!(raw["result"]["raw_result"], bundle["records"][0]["raw_result"]);
        // Paging the list.
        let page = call(&e, REA_LIST_TOOL, json!({"offset": 1, "limit": 1}));
        assert_eq!(page["result"]["records"].as_array().unwrap().len(), 1);
        assert_eq!(page["result"]["total"], 2);
        assert_eq!(page["result"]["next_offset"], Value::Null);
    }

    #[test]
    fn a_non_rea_record_is_not_shown_as_imported() {
        let e = Engine::new(crate::testing::session());
        let ev = EvidenceBuilder::new("x", Subject::default(), Environment::builtin(true)).result(json!(1)).build().unwrap();
        e.session().record(ev.clone()).unwrap();
        let err = e.call(REA_VIEW_TOOL, json!({"evidence_id": ev.id}), CallOptions::new(Caller::Cli)).unwrap_err();
        assert_eq!(err.code, ErrorCode::BadInput);
        let listed = call(&e, REA_LIST_TOOL, json!({}));
        assert_eq!(listed["result"]["total"], 0);
    }

    #[test]
    fn a_broken_or_foreign_bundle_writes_nothing() {
        let dir = tempfile::tempdir().unwrap();
        let e = Engine::new(crate::testing::session());
        let mut cases: Vec<(&str, String, ErrorCode)> = Vec::new();
        cases.push(("not json", "not json".into(), ErrorCode::BadInput));
        cases.push((
            "craft bundle",
            json!({"format": "craft-anything-evidence-bundle", "version": 1, "records": [], "unknowns": []}).to_string(),
            ErrorCode::BadInput,
        ));
        cases.push(("single record", json!({"evidence_id": rea_id("11"), "normalized_result": {}}).to_string(), ErrorCode::BadInput));
        let mut wrong_format = sample_bundle();
        wrong_format["evidence_format"] = json!(1);
        cases.push(("format 1", wrong_format.to_string(), ErrorCode::NotSupported));
        let mut newer_format = sample_bundle();
        newer_format["evidence_format"] = json!(3);
        cases.push(("format 3", newer_format.to_string(), ErrorCode::NotSupported));
        // One good record and one bad record: the whole bundle is refused.
        let mut mixed = sample_bundle();
        mixed["records"][1]["confidence"] = json!("certain");
        cases.push(("bad confidence", mixed.to_string(), ErrorCode::BadInput));
        let mut broken_location = sample_bundle();
        broken_location["records"][0]["locations"] = json!([{"kind": "address"}]);
        cases.push(("bad location", broken_location.to_string(), ErrorCode::BadInput));
        let mut bad_unknown = sample_bundle();
        bad_unknown["unknowns"][1]["severity"] = json!("huge");
        cases.push(("bad unknown", bad_unknown.to_string(), ErrorCode::BadInput));
        let mut old_record = sample_bundle();
        old_record["records"][0]["evidence_format"] = json!(1);
        cases.push(("old record format", old_record.to_string(), ErrorCode::NotSupported));
        let mut no_record_format = sample_bundle();
        no_record_format["records"][0].as_object_mut().unwrap().remove("evidence_format");
        cases.push(("record format missing", no_record_format.to_string(), ErrorCode::BadInput));
        // An unversioned bundle is read as the older REA shape, and must look like one.
        let mut legacy_with_format_record = sample_bundle();
        legacy_with_format_record.as_object_mut().unwrap().remove("evidence_format");
        cases.push(("record format in unversioned bundle", legacy_with_format_record.to_string(), ErrorCode::BadInput));
        let mut unversioned_foreign = sample_bundle();
        unversioned_foreign.as_object_mut().unwrap().remove("evidence_format");
        unversioned_foreign["extra"] = json!(1);
        cases.push(("unversioned bundle with an extra field", unversioned_foreign.to_string(), ErrorCode::BadInput));
        let mut unversioned_missing_section = sample_bundle();
        unversioned_missing_section.as_object_mut().unwrap().remove("evidence_format");
        unversioned_missing_section.as_object_mut().unwrap().remove("captures");
        cases.push(("unversioned bundle missing a section", unversioned_missing_section.to_string(), ErrorCode::BadInput));
        let mut legacy_bad_subject = sample_bundle();
        legacy_bad_subject.as_object_mut().unwrap().remove("evidence_format");
        for r in legacy_bad_subject["records"].as_array_mut().unwrap() {
            r.as_object_mut().unwrap().remove("evidence_format");
        }
        legacy_bad_subject["records"][0]["subject"] = json!({"name": "target.exe", "format": "pe", "local_path": "C:/tmp/target.exe"});
        cases.push(("legacy subject without digest", legacy_bad_subject.to_string(), ErrorCode::BadInput));
        for (name, text, code) in cases {
            let path = dir.path().join(format!("{}.json", name.replace(' ', "-")));
            std::fs::write(&path, text).unwrap();
            let err = e.call(REA_IMPORT_TOOL, json!({"path": path}), CallOptions::new(Caller::Cli)).unwrap_err();
            assert_eq!(err.code, code, "{name}: {err}");
            assert_eq!(e.session().ledger_len(), 0, "{name}: nothing written");
            assert_eq!(e.session().unknowns().count(), 0, "{name}: no unknown written");
        }
    }

    #[test]
    fn a_bundle_over_the_size_limit_is_refused() {
        let dir = tempfile::tempdir().unwrap();
        let path = write_bundle(&dir, "bundle.json", &sample_bundle());
        let e = Engine::new(crate::testing::session());
        let err = e.call(REA_IMPORT_TOOL, json!({"path": path, "max_bytes": 100}), CallOptions::new(Caller::Cli)).unwrap_err();
        assert_eq!(err.code, ErrorCode::OverLimit, "{err}");
        assert_eq!(e.session().ledger_len(), 0);
        let err = e.call(REA_IMPORT_TOOL, json!({"path": path, "max_bytes": 0}), CallOptions::new(Caller::Cli)).unwrap_err();
        assert_eq!(err.code, ErrorCode::BadInput);
        assert!(e.call(REA_IMPORT_TOOL, json!({"path": path, "max_bytes": 10_000_000}), CallOptions::new(Caller::Cli)).is_ok());
    }

    #[test]
    fn the_import_cap_is_64_mib_by_default_and_512_mib_at_most() {
        assert_eq!(import_cap(None).unwrap(), 64 * 1024 * 1024);
        assert_eq!(import_cap(Some(5)).unwrap(), 5);
        assert_eq!(import_cap(Some(MAX_MAX_BYTES + 1)).unwrap(), MAX_MAX_BYTES);
        assert_eq!(import_cap(Some(u64::MAX)).unwrap(), MAX_MAX_BYTES);
        assert_eq!(import_cap(Some(0)).unwrap_err().code, ErrorCode::BadInput);
    }

    #[test]
    fn a_large_bundle_imports_every_record_and_truncates_only_the_mapping_list() {
        let dir = tempfile::tempdir().unwrap();
        let mut records = Vec::new();
        for i in 0..120u32 {
            records.push(json!({
                "evidence_id": format!("ev_{i:064x}"), "evidence_format": 2,
                "subject": {"identity": {"kind": "file", "sha256": "a".repeat(64)}, "name": "target.exe"},
                "provider": {"id": "rea", "name": "REA", "version": "6.8.0"},
                "analysis_profile": null, "predicate_type": "rea.analysis",
                "operation": "inspect_pe_imports", "parameters": {"index": i},
                "raw_result": null, "normalized_result": {"imports": []},
                "confidence": "observed", "authority": "shipped-artifact",
                "environment": null, "limitations": [], "relationship_coverage": null,
                "locations": [], "evidence_links": []
            }));
        }
        let bundle = json!({
            "evidence_format": 2, "artifacts": [], "providers": [], "environments": [],
            "scenarios": [], "captures": [], "unknowns": [], "records": records
        });
        let path = write_bundle(&dir, "large.json", &bundle);
        let e = Engine::new(crate::testing::session());
        let r = call(&e, REA_IMPORT_TOOL, json!({"path": path}));
        assert_eq!(r["result"]["imported"], 120, "{r}");
        assert_eq!(r["result"]["bundle_records"], 120);
        assert_eq!(r["result"]["mapping_truncated"], true);
        assert_eq!(r["result"]["evidence"].as_array().unwrap().len(), MAX_REPORTED_MAPPINGS);
        assert_eq!(r["result"]["total"], 120);
        let listed = call(&e, REA_LIST_TOOL, json!({"limit": 1000}));
        assert_eq!(listed["result"]["limit"], MAX_LIST_LIMIT);
        assert_eq!(listed["result"]["total"], 120);
        assert_eq!(listed["result"]["records"].as_array().unwrap().len(), 120);
        assert_eq!(listed["result"]["records"][0]["carries_target_content"], true);
    }

    #[test]
    fn imported_rea_evidence_appears_in_a_report_with_its_limits() {
        let dir = tempfile::tempdir().unwrap();
        let path = write_bundle(&dir, "bundle.json", &sample_bundle());
        let e = Engine::new(crate::testing::session());
        let r = call(&e, REA_IMPORT_TOOL, json!({"path": path}));
        let id = r["result"]["evidence"][0]["evidence_id"].as_str().unwrap().to_string();
        call(&e, "core_finding_record", json!({"statement": "The program imports CreateFileW.", "evidence_ids": [id], "confidence": "derived"}));
        let report = call(&e, "core_report_write", json!({}));
        let text = report["result"]["report"].as_str().unwrap();
        assert!(text.contains(&id), "the finding cites the imported record");
        assert!(text.contains("Imported from REA: inspect_pe_imports (Ghidra)."), "{text}");
        assert!(text.contains("imports may be bound at load"), "REA limitations reach the report");
        assert!(text.contains("address=0x140001000"), "REA locations reach the report");
        assert!(text.contains("treat as data"), "target-derived content is flagged");
        assert!(text.contains("Which API builds the checksum?"), "REA open questions are listed");
    }

    #[test]
    fn a_closed_unknown_keeps_its_disposition_and_a_newer_revision_replaces_it() {
        let dir = tempfile::tempdir().unwrap();
        let record = sample_bundle()["records"][0].clone();
        let unknown_id = format!("unk_{}", "cd".repeat(32));
        let resolved = json!({
            "evidence_format": 2, "artifacts": [], "providers": [], "environments": [],
            "scenarios": [], "captures": [],
            "unknowns": [{
                "unknown_id": unknown_id, "revision": 3, "question": "Is the checksum table fixed?",
                "status": "resolved", "severity": "medium", "domain": "native",
                "supporting_evidence_ids": [record["evidence_id"]],
                "resolution": {"disposition": "withdrawn", "rationale": "Not relevant to the question.", "evidence_ids": []}
            }],
            "records": [record]
        });
        let path = write_bundle(&dir, "resolved.json", &resolved);
        let e = Engine::new(crate::testing::session());
        let r = call(&e, REA_IMPORT_TOOL, json!({"path": path}));
        assert_eq!(r["result"]["unknowns_added"], 1, "{r}");
        let u = e.session().unknown(&unknown_id).cloned().expect("unknown");
        assert_eq!(u.status, UnknownStatus::Resolved);
        assert_eq!(u.revision, 3);
        assert_eq!(u.resolution.as_deref(), Some("REA resolution (withdrawn): Not relevant to the question."));
        // A later bundle with a newer revision of the same question replaces the head.
        let newer = json!({
            "evidence_format": 2, "artifacts": [], "providers": [], "environments": [],
            "scenarios": [], "captures": [],
            "unknowns": [{
                "unknown_id": unknown_id, "revision": 4, "question": "Is the checksum table fixed in v2?",
                "status": "open", "severity": "low", "domain": "native", "supporting_evidence_ids": []
            }],
            "records": []
        });
        let path = write_bundle(&dir, "newer.json", &newer);
        let r = call(&e, REA_IMPORT_TOOL, json!({"path": path}));
        assert_eq!(r["result"]["unknowns_updated"], 1, "{r}");
        assert_eq!(r["result"]["unknowns_added"], 0);
        let u = e.session().unknown(&unknown_id).cloned().expect("unknown");
        assert_eq!(u.revision, 4);
        assert_eq!(u.question, "Is the checksum table fixed in v2?");
        assert_eq!(u.status, UnknownStatus::Open);
        // The same revision again changes nothing.
        let r = call(&e, REA_IMPORT_TOOL, json!({"path": path}));
        assert_eq!(r["result"]["unknowns_existing"], 1);
        assert_eq!(r["result"]["unknowns_updated"], 0);
    }

    /// A real bundle exported by REA's `export_evidence_bundle` tool from the re-a-private
    /// snapshot (rea-agents 6.7.0): two `inspect_native_exports` records and three residual-unknown
    /// registry mutations, with one withdrawn resolution. This REA predates `evidence_format`:
    /// the bundle has its seven sections only, subjects are `{name, format, digest, local_path}`
    /// or null, and unknowns carry revision digests, requirements, relationships and mutation ids.
    const REAL_PRIVATE_BUNDLE: &str = include_str!("../../tests/fixtures/rea/rea-private-export.json");
    const REAL_OPEN_UNKNOWN: &str = "unk_90d63a63d61eb13704203644380253ae091337a0f640116fcb818ddbc6280be7";
    const REAL_RESOLVED_UNKNOWN: &str = "unk_cc0dec65a30d60c7b177e242b5d43ce7f168bf2b56965fc7c97ce73ba081e378";

    #[test]
    fn imports_a_real_bundle_exported_by_the_private_rea() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("rea-private-export.json");
        std::fs::write(&path, REAL_PRIVATE_BUNDLE).unwrap();
        let bundle: Value = serde_json::from_str(REAL_PRIVATE_BUNDLE).unwrap();
        let e = Engine::new(crate::testing::session());
        let r = call(&e, REA_IMPORT_TOOL, json!({"path": path}));
        assert_eq!(r["result"]["imported"], 5, "{r}");
        assert_eq!(r["result"]["bundle_records"], 5);
        assert_eq!(r["result"]["already_present"], 0);
        assert_eq!(r["result"]["unknowns_added"], 2, "{r}");
        let s = e.session();
        // Every original record is kept unchanged in its wrapper.
        for raw in bundle["records"].as_array().unwrap() {
            let rea_id = raw["evidence_id"].as_str().unwrap();
            let ev = s.ledger().find(|x| is_rea_evidence(x) && x.result["evidence_id"] == rea_id).expect("imported record");
            assert_eq!(ev.result["source"], "rea");
            assert_eq!(&ev.result["record"], raw);
            assert!(ev.carries_target_content);
        }
        // An artifact record: the legacy subject {name, format, digest:{sha256}, local_path}.
        let exports: Vec<&Evidence> = s.ledger().filter(|x| x.operation == "inspect_native_exports").collect();
        assert_eq!(exports.len(), 2);
        let version = exports.iter().find(|x| x.subject.name.as_deref() == Some("version.dll")).expect("version.dll record");
        assert_eq!(version.subject.kind, "pe");
        assert_eq!(version.subject.sha256.as_deref(), Some("cea99f212af557a9613150c5509631403ed0f05f5d9a06ac42039bd59b40e39a"));
        assert_eq!(version.confidence, Confidence::Derived, "REA observed is capped");
        assert_eq!(version.authority, Authority::OriginalFiles);
        assert_eq!(version.limitations.len(), 2);
        assert_eq!(version.locations, vec![Location::new("path", "C:/Windows/System32/version.dll")]);
        // The registry's mutation records have a null subject: they import without an artifact.
        let registry: Vec<&Evidence> = s.ledger().filter(|x| x.result["provider"]["id"] == "rea-unknown-registry").collect();
        assert_eq!(registry.len(), 3);
        for ev in &registry {
            assert_eq!(ev.subject, Subject { kind: "unknown".into(), sha256: None, name: None });
            assert_eq!(ev.confidence, Confidence::Derived);
            assert_eq!(ev.authority, Authority::Reasoning);
            assert_eq!(ev.limitations.len(), 2);
        }
        // Unknowns: newest revision of each question, REA id kept, everything kept in rea_record.
        assert_eq!(s.unknowns().count(), 2);
        let resolved = s.unknown(REAL_RESOLVED_UNKNOWN).expect("resolved unknown");
        assert_eq!(resolved.revision, 2);
        assert_eq!(resolved.status, UnknownStatus::Resolved);
        assert_eq!(resolved.resolution.as_deref(), Some("REA resolution (withdrawn): The export table alone cannot say which function resolves strings."));
        assert_eq!(resolved.probes, vec!["inspect_native_exports: list exported names".to_string()]);
        assert_eq!(resolved.evidence_for.len(), 1, "supporting evidence mapped to the Craft Anything id");
        let raw_resolved = resolved.imported_record.as_ref().expect("original REA record");
        assert_eq!(raw_resolved["revision"], 2);
        assert_eq!(raw_resolved["resolution"]["disposition"], "withdrawn");
        assert!(raw_resolved["revision_digest"].is_string());
        let revs = resolved.imported_revisions.as_ref().expect("every REA revision kept");
        assert_eq!(revs.len(), 2);
        assert_eq!(revs[0]["revision"], 1);
        assert_eq!(revs[0]["status"], "open");
        assert!(revs[0]["resolution"].is_null());
        assert_eq!(revs[1]["revision"], 2);
        assert_eq!(revs[1]["resolution"]["disposition"], "withdrawn");
        let open = s.unknown(REAL_OPEN_UNKNOWN).expect("open unknown");
        assert_eq!(open.revision, 1);
        assert_eq!(open.status, UnknownStatus::Open);
        assert_eq!(open.evidence_for.len(), 1);
        assert!(open.imported_revisions.is_none(), "one revision in the bundle means no separate history list");
        let raw = open.imported_record.as_ref().expect("original REA record");
        assert_eq!(raw["required_authority"], "shipped-artifact");
        assert_eq!(raw["required_confidence"], "derived");
        assert_eq!(raw["relationships"][0]["type"], "related-to");
        assert_eq!(raw["relationships"][0]["unknown_id"], REAL_RESOLVED_UNKNOWN);
        assert_eq!(raw["mutation_evidence_ids"].as_array().unwrap().len(), 1);
        assert!(raw["revision_digest"].is_string());
        assert!(raw["scope_digest"].is_null());
        drop(s);
        // A second import adds nothing.
        let again = call(&e, REA_IMPORT_TOOL, json!({"path": path}));
        assert_eq!(again["result"]["imported"], 0, "{again}");
        assert_eq!(again["result"]["already_present"], 5);
        assert_eq!(again["result"]["unknowns_existing"], 2);
        assert_eq!(e.session().ledger_len(), 5);
        // The session's own export keeps the original REA unknown record.
        let out = dir.path().join("ca-export.json");
        call(&e, "core_evidence_export", json!({"path": out}));
        let exported: Value = serde_json::from_slice(&std::fs::read(&out).unwrap()).unwrap();
        let exported_open = exported["unknowns"].as_array().unwrap().iter().find(|u| u["id"] == REAL_OPEN_UNKNOWN).expect("exported unknown");
        assert_eq!(exported_open["imported_record"]["relationships"][0]["unknown_id"], REAL_RESOLVED_UNKNOWN);
        assert_eq!(exported_open["imported_record"]["mutation_evidence_ids"].as_array().unwrap().len(), 1);
        let exported_resolved = exported["unknowns"].as_array().unwrap().iter().find(|u| u["id"] == REAL_RESOLVED_UNKNOWN).expect("exported resolved unknown");
        assert_eq!(exported_resolved["imported_revisions"].as_array().unwrap().len(), 2);
        // Another session loads that Craft Anything bundle back, keeping the REA records and history.
        let other = Engine::new(crate::testing::session());
        let imported = call(&other, "core_evidence_import", json!({"path": out}));
        assert_eq!(imported["result"]["imported"], 5, "{imported}");
        assert_eq!(imported["result"]["unknowns_added"], 2, "{imported}");
        assert_eq!(imported["result"]["rejected"], json!([]));
        let s2 = other.session();
        let restored = s2.unknown(REAL_RESOLVED_UNKNOWN).expect("imported unknown");
        assert_eq!(restored.imported_revisions.as_ref().expect("history")[0]["revision"], 1);
        assert_eq!(restored.imported_record.as_ref().expect("record")["resolution"]["disposition"], "withdrawn");
    }

    /// A real format 2 bundle exported by current REA (rea-agents 7.1.0, upstream main) from
    /// the same observations: `evidence_format: 2` on the bundle and every record, subjects with
    /// an `identity` object (or an `unknown` identity without an artifact), and the same
    /// residual-unknown records.
    const REAL_FORMAT2_BUNDLE: &str = include_str!("../../tests/fixtures/rea/rea-format2-export.json");

    #[test]
    fn imports_a_real_format_2_bundle_exported_by_rea() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("rea-format2-export.json");
        std::fs::write(&path, REAL_FORMAT2_BUNDLE).unwrap();
        let bundle: Value = serde_json::from_str(REAL_FORMAT2_BUNDLE).unwrap();
        assert_eq!(bundle["evidence_format"], 2);
        let e = Engine::new(crate::testing::session());
        let r = call(&e, REA_IMPORT_TOOL, json!({"path": path}));
        assert_eq!(r["result"]["imported"], 5, "{r}");
        assert_eq!(r["result"]["unknowns_added"], 2, "{r}");
        let s = e.session();
        for raw in bundle["records"].as_array().unwrap() {
            assert_eq!(raw["evidence_format"], 2);
            let rea_id = raw["evidence_id"].as_str().unwrap();
            let ev = s.ledger().find(|x| is_rea_evidence(x) && x.result["evidence_id"] == rea_id).expect("imported record");
            assert_eq!(&ev.result["record"], raw);
            assert!(ev.carries_target_content);
        }
        let exports: Vec<&Evidence> = s.ledger().filter(|x| x.operation == "inspect_native_exports").collect();
        assert_eq!(exports.len(), 2);
        let version = exports.iter().find(|x| x.subject.name.as_deref() == Some("version.dll")).expect("version.dll record");
        assert_eq!(version.subject.kind, "pe");
        assert_eq!(version.subject.sha256.as_deref(), Some("cea99f212af557a9613150c5509631403ed0f05f5d9a06ac42039bd59b40e39a"));
        assert_eq!(version.confidence, Confidence::Derived);
        assert_eq!(version.authority, Authority::OriginalFiles);
        assert_eq!(version.limitations.len(), 2);
        assert_eq!(version.locations, vec![Location::new("path", "C:/Windows/System32/version.dll")]);
        // A format 2 record without an artifact has an `unknown` identity and no name or path.
        let registry: Vec<&Evidence> = s.ledger().filter(|x| x.result["provider"]["id"] == "rea-unknown-registry").collect();
        assert_eq!(registry.len(), 3);
        for ev in &registry {
            assert_eq!(ev.subject, Subject { kind: "unknown".into(), sha256: None, name: None });
            assert_eq!(ev.confidence, Confidence::Derived);
            assert_eq!(ev.authority, Authority::Reasoning);
            assert_eq!(ev.limitations.len(), 1);
        }
        assert_eq!(s.unknowns().count(), 2);
        let resolved = s.unknown(REAL_RESOLVED_UNKNOWN).expect("resolved unknown");
        assert_eq!(resolved.revision, 2);
        assert_eq!(resolved.status, UnknownStatus::Resolved);
        assert_eq!(resolved.resolution.as_deref(), Some("REA resolution (withdrawn): The export table alone cannot say which function resolves strings."));
        assert_eq!(resolved.evidence_for.len(), 1);
        assert_eq!(resolved.imported_record.as_ref().expect("original REA record")["resolution"]["disposition"], "withdrawn");
        assert_eq!(resolved.imported_revisions.as_ref().expect("REA history")[0]["revision"], 1);
        let open = s.unknown(REAL_OPEN_UNKNOWN).expect("open unknown");
        assert_eq!(open.revision, 1);
        assert_eq!(open.status, UnknownStatus::Open);
        assert_eq!(open.imported_record.as_ref().expect("original REA record")["required_authority"], "shipped-artifact");
        assert_eq!(open.imported_record.as_ref().expect("original REA record")["relationships"][0]["unknown_id"], REAL_RESOLVED_UNKNOWN);
        assert!(open.imported_revisions.is_none());
        drop(s);
        let again = call(&e, REA_IMPORT_TOOL, json!({"path": path}));
        assert_eq!(again["result"]["imported"], 0, "{again}");
        assert_eq!(again["result"]["already_present"], 5);
        assert_eq!(again["result"]["unknowns_existing"], 2);
    }

    #[test]
    fn reads_the_rea_details_of_an_imported_unknown_for_display() {
        let mut u = Unknown::new("Which API builds the checksum?", "native", Severity::Medium);
        assert!(imported_unknown_details(&u).is_none(), "a plain unknown has no REA details");
        // The parser used by the import and by the views: null, defaults and bad shapes.
        assert_eq!(ImportedResolution::parse(&Value::Null).unwrap(), None);
        assert!(ImportedResolution::parse(&json!("withdrawn")).is_err());
        let spaced = ImportedResolution::parse(&json!({"disposition": "  ", "rationale": "  "})).unwrap().unwrap();
        assert_eq!(spaced.disposition, "verified");
        assert_eq!(spaced.rationale, None);
        assert_eq!(spaced.imported_text(), None);
        assert_eq!(ImportedResolution::parse(&json!({"evidence_ids": ["ev_aa", 7]})).unwrap_err().message, "resolution evidence id is not a string");
        assert_eq!(ImportedResolution::parse(&json!({"evidence_ids": "ev_aa"})).unwrap_err().message, "resolution evidence_ids is not an array");
        u.imported_record = Some(json!({
            "resolution": {"disposition": "verified", "rationale": "  Decompiled checksum().  ", "evidence_ids": ["ev_aa"]},
            "required_authority": "shipped-artifact",
            "relationships": [{"type": "depends-on", "unknown_id": "unk_other"}, {"type": "related-to"}, {"unknown_id": "unk_plain"}],
            "scope_digest": "kept in the raw record only"
        }));
        let d = imported_unknown_details(&u).expect("REA details");
        assert!(!d.is_empty());
        let r = d.resolution.as_ref().expect("resolution");
        assert_eq!(r.disposition, "verified");
        assert_eq!(r.rationale.as_deref(), Some("Decompiled checksum()."));
        assert_eq!(r.evidence_ids, vec!["ev_aa".to_string()]);
        assert_eq!(r.label(), "verified — Decompiled checksum().");
        assert_eq!(r.imported_text().as_deref(), Some("Decompiled checksum()."));
        assert_eq!(d.required_authority.as_deref(), Some("shipped-artifact"));
        assert_eq!(
            d.relationships,
            [
                ImportedRelation { kind: "depends-on".into(), unknown_id: "unk_other".into() },
                ImportedRelation { kind: String::new(), unknown_id: "unk_plain".into() }
            ]
        );
        assert_eq!(d.relationships[0].label(), "depends-on unk_other");
        assert_eq!(d.relationships[1].label(), "unk_plain");
        assert!(!d.covers_resolution(None));
        // A withdrawn resolution with the text the import wrote is shown once, by the REA line.
        let mut w = Unknown::new("Which exported function resolves version strings?", "native", Severity::Medium);
        w.status = UnknownStatus::Resolved;
        w.resolution = Some("REA resolution (withdrawn): The export table alone cannot say which function resolves strings.".into());
        w.imported_record = Some(json!({
            "resolution": {"disposition": "withdrawn", "rationale": "The export table alone cannot say which function resolves strings.", "evidence_ids": []},
            "required_authority": null,
            "relationships": []
        }));
        let wd = imported_unknown_details(&w).unwrap();
        let wr = wd.resolution.as_ref().unwrap();
        assert_eq!(wr.label(), "withdrawn — The export table alone cannot say which function resolves strings.");
        assert!(wd.covers_resolution(w.resolution.as_deref()));
        assert!(!wd.covers_resolution(Some("A resolution written in Craft Anything.")));
    }

    #[test]
    fn clean_room_refuses_the_import() {
        let dir = tempfile::tempdir().unwrap();
        let path = write_bundle(&dir, "bundle.json", &sample_bundle());
        let mut session = crate::testing::session();
        session.settings.deep_mode = false;
        let e = Engine::new(session);
        let err = e.call(REA_IMPORT_TOOL, json!({"path": path}), CallOptions::new(Caller::Cli)).unwrap_err();
        assert_eq!(err.code, ErrorCode::FeatureMissing, "{err}");
        assert_eq!(e.session().ledger_len(), 0);
    }
}
