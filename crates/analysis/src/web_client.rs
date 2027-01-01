//! Typed API clients written from the API surface a network capture observed.
//!
//! The input is the result of [`crate::web_openapi::export_openapi`]: one OpenAPI 3.1 document
//! per host, built from shapes only. Nothing here reads a body value; the generated code holds
//! paths, parameter names, field names and types, and never a recorded value, cookie or
//! credential. The client uses only its language's standard library and reads credentials from
//! the environment at run time.

mod naming;
mod parse;
mod plan;
mod python;
mod readme;
mod smoke;
mod types;
mod typescript;

use naming::{display_text, unique_folder};
use parse::{HostApi, host_wanted};
use python::python_client;
use typescript::typescript_client;

use serde_json::Value;
use std::collections::BTreeSet;

/// Format name written in the export's manifest.
pub const CLIENT_FORMAT: &str = "craft-anything-api-client";
/// Version of the generated export layout.
pub const CLIENT_VERSION: u32 = 1;

/// Programming language a client is written in.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Language {
    Python,
    TypeScript,
}

/// Most operations written across all clients; operations past it are left out and counted.
pub const MAX_OPERATIONS: usize = 500;
/// Most bytes of generated client code and host READMEs together; clients past it are left out.
pub const MAX_BYTES: usize = 8 * 1024 * 1024;

impl Language {
    pub fn name(self) -> &'static str {
        match self {
            Self::Python => "python",
            Self::TypeScript => "typescript",
        }
    }

    pub fn display_name(self) -> &'static str {
        match self {
            Self::Python => "Python",
            Self::TypeScript => "TypeScript",
        }
    }

    pub fn file_name(self) -> &'static str {
        match self {
            Self::Python => "client.py",
            Self::TypeScript => "client.ts",
        }
    }
}

/// One generated client, for one host.
#[derive(Debug)]
pub struct GeneratedClient {
    pub host: String,
    /// Folder name under `clients/`; safe on every filesystem and unique in the export.
    pub folder: String,
    pub operations: usize,
    pub samples: u64,
    pub code: String,
    pub readme: String,
    /// The operations this client holds, in the order they appear in its README.
    pub operations_list: Vec<OperationInfo>,
    /// Offline smoke test material: a script and the HTTP calls a stand-in server must see.
    pub smoke: ClientSmoke,
}

/// One operation of a generated client.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OperationInfo {
    /// Upper-case HTTP method.
    pub method: String,
    /// Path template, e.g. `/v1/users/{n}`.
    pub path: String,
    /// Generated method name in the client.
    pub name: String,
    pub samples: u64,
    /// Observed response statuses, comma-separated.
    pub statuses: String,
}

/// One HTTP request the offline smoke test expects from a generated client.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ExpectedCall {
    pub http_method: String,
    /// Concrete path with synthetic parameter values, e.g. `/v1/users/7`.
    pub path: String,
    /// Query parameter names; the smoke script sends each one with the value `x`.
    pub query: Vec<String>,
    /// Expected Content-Type header, or `None` when the call has no body.
    pub content_type: Option<String>,
    /// Text the request body must hold, or `None` when there is no body.
    pub body_marker: Option<String>,
    /// The observed 2xx answer had no body, so the stand-in server answers with an empty body.
    pub empty_response: bool,
}

/// Offline smoke test material for one generated client.
#[derive(Debug, Clone)]
pub struct ClientSmoke {
    pub script: String,
    pub calls: Vec<ExpectedCall>,
}

/// How [`generate_clients`] selects what to write.
#[derive(Debug, Clone)]
pub struct ClientOptions {
    pub language: Language,
    /// Hosts to keep, with or without a port; an empty list keeps every host.
    pub only_hosts: Vec<String>,
    /// Keep operations that only returned static files (pages, scripts, styles, images, fonts and media).
    pub include_static: bool,
    /// The API description came from an OpenAPI file, not a network capture; wording follows.
    pub source_is_openapi: bool,
}

impl ClientOptions {
    /// Defaults for one language: every host, static files skipped.
    pub fn new(language: Language) -> Self {
        ClientOptions { language, only_hosts: Vec::new(), include_static: false, source_is_openapi: false }
    }
}

/// The clients written from one export, with what the limits or the static filter left out.
#[derive(Debug)]
pub struct GeneratedClients {
    pub clients: Vec<GeneratedClient>,
    /// Operations dropped by the export limits ([`MAX_OPERATIONS`], [`MAX_BYTES`]).
    pub operations_skipped: usize,
    /// Static-file operations skipped because `include_static` is false.
    pub static_operations_skipped: usize,
    pub source_is_openapi: bool,
}

/// One rendered client before it is placed in an export.
pub(super) struct RenderedClient {
    pub(super) code: String,
    pub(super) readme: String,
    pub(super) operations: Vec<OperationInfo>,
    pub(super) smoke: ClientSmoke,
}

/// Write a typed client for each host in the OpenAPI documents of an exported capture.
///
/// Hosts that match `options.only_hosts` are kept; an empty list keeps every host. Operations
/// that only returned static files (pages, scripts, styles, images, fonts and media) are
/// skipped unless `options.include_static` is set. A host with no operation is left out.
/// At most [`MAX_OPERATIONS`] operations and [`MAX_BYTES`] of client code and host READMEs
/// together are written; anything past those limits is counted in
/// [`GeneratedClients::operations_skipped`]. An error means there is no operation to write a
/// client for, or that one client alone is larger than [`MAX_BYTES`].
pub fn generate_clients(exported: &Value, options: &ClientOptions) -> Result<GeneratedClients, String> {
    generate_clients_within(exported, options, MAX_OPERATIONS, MAX_BYTES)
}

fn generate_clients_within(exported: &Value, options: &ClientOptions, max_operations: usize, max_bytes: usize) -> Result<GeneratedClients, String> {
    let docs = exported.get("documents").and_then(Value::as_array).ok_or_else(|| "the export has no documents".to_string())?;
    let mut static_operations_skipped = 0usize;
    let mut planned: Vec<HostApi> = Vec::new();
    for doc in docs {
        let host = doc.get("host").and_then(Value::as_str).unwrap_or_default();
        if host.is_empty() || !host_wanted(host, &options.only_hosts) {
            continue;
        }
        let openapi = doc.get("openapi").unwrap_or(&Value::Null);
        let mut api = HostApi::parse(host, openapi);
        if !options.include_static {
            let before = api.operations.len();
            api.operations.retain(|op| !op.is_static());
            static_operations_skipped += before - api.operations.len();
        }
        if api.operations.is_empty() {
            continue;
        }
        planned.push(api);
    }
    if planned.is_empty() {
        let mut message = if options.only_hosts.is_empty() {
            "the capture has no API operation to make a client from".to_string()
        } else {
            "no host in only_hosts has an API operation in the capture".to_string()
        };
        if static_operations_skipped > 0 {
            message.push_str(" (operations that only returned static files were skipped; set include_static to keep them)");
        }
        return Err(message);
    }
    let planned_operations: usize = planned.iter().map(|api| api.operations.len()).sum();
    let mut budget = max_operations;
    let mut kept: Vec<HostApi> = Vec::new();
    for mut api in planned {
        if budget == 0 {
            break;
        }
        if api.operations.len() > budget {
            api.operations.truncate(budget);
        }
        budget -= api.operations.len();
        kept.push(api);
    }
    let kept_operations: usize = kept.iter().map(|api| api.operations.len()).sum();
    let mut operations_skipped = planned_operations - kept_operations;
    let mut used_folders = BTreeSet::new();
    let mut clients: Vec<GeneratedClient> = Vec::new();
    let mut used_bytes = 0usize;
    let mut index = 0usize;
    while index < kept.len() {
        let api = &kept[index];
        let rendered = match options.language {
            Language::Python => python_client(api, options.source_is_openapi),
            Language::TypeScript => typescript_client(api, options.source_is_openapi),
        };
        let size = rendered.code.len().saturating_add(rendered.readme.len());
        if used_bytes.saturating_add(size) > max_bytes {
            if clients.is_empty() {
                return Err(format!("one client for {} needs {size} bytes, more than the export limit ({max_bytes})", display_text(&api.host)));
            }
            operations_skipped += kept[index..].iter().map(|api| api.operations.len()).sum::<usize>();
            break;
        }
        let folder = unique_folder(&api.host, &mut used_folders);
        used_bytes += size;
        clients.push(GeneratedClient {
            host: api.host.clone(),
            folder,
            operations: api.operations.len(),
            samples: api.samples(),
            code: rendered.code,
            readme: rendered.readme,
            operations_list: rendered.operations,
            smoke: rendered.smoke,
        });
        index += 1;
    }
    Ok(GeneratedClients { clients, operations_skipped, static_operations_skipped, source_is_openapi: options.source_is_openapi })
}

/// The README at the output folder's root, pointing at each client.
pub fn root_readme(language: Language, source: &str, generated: &GeneratedClients) -> String {
    readme::root_readme(language, source, generated)
}

#[cfg(test)]
mod tests;
