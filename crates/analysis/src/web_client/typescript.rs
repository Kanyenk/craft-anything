//! TypeScript client renderer: fetch and FormData, typed with interfaces.

use super::Language;
use super::naming::{pascal, push_line, str_lit};
use super::parse::HostApi;
use super::plan::{PlanWriter, ResponsePlan, path_expr, plan_host};
use super::readme::host_readme;
use super::smoke::typescript_smoke;
use super::types::{Field, TypeWriter};
use super::{OperationInfo, RenderedClient};
use serde_json::Value;
use std::collections::BTreeSet;

const TS_RESERVED: &[&str] = &[
    "break",
    "case",
    "catch",
    "class",
    "const",
    "continue",
    "debugger",
    "default",
    "delete",
    "do",
    "else",
    "enum",
    "export",
    "extends",
    "false",
    "finally",
    "for",
    "function",
    "if",
    "import",
    "in",
    "instanceof",
    "new",
    "null",
    "return",
    "super",
    "switch",
    "this",
    "throw",
    "true",
    "try",
    "typeof",
    "var",
    "void",
    "while",
    "with",
    "yield",
    "let",
    "static",
    "implements",
    "interface",
    "package",
    "private",
    "protected",
    "public",
    "await",
    "async",
];

fn ts_method_ident(op_id: &str) -> String {
    let mut out = String::new();
    let mut upper_next = false;
    for c in op_id.chars() {
        if c.is_ascii_alphanumeric() {
            if out.is_empty() {
                out.push(c.to_ascii_lowercase());
            } else if upper_next {
                out.push(c.to_ascii_uppercase());
            } else {
                out.push(c);
            }
            upper_next = false;
        } else {
            upper_next = true;
        }
    }
    if out.is_empty() {
        out.push_str("call");
    }
    if out.chars().next().is_some_and(|c| c.is_ascii_digit()) {
        out.insert(0, '_');
    }
    if TS_RESERVED.contains(&out.as_str()) || matches!(out.as_str(), "constructor" | "request") {
        out.push('_');
    }
    out
}

fn ts_ident(name: &str) -> String {
    let mut out = String::new();
    for (i, c) in name.chars().enumerate() {
        if c.is_ascii_alphanumeric() || c == '_' || c == '$' {
            if i == 0 && c.is_ascii_digit() {
                out.push('_');
            }
            out.push(c);
        } else {
            out.push('_');
        }
    }
    if out.is_empty() {
        out.push('_');
    }
    if TS_RESERVED.contains(&out.as_str()) {
        out.push('_');
    }
    out
}

fn ts_prop(key: &str) -> String {
    let valid = !key.is_empty()
        && key.chars().next().is_some_and(|c| c.is_ascii_alphabetic() || c == '_' || c == '$')
        && key.chars().all(|c| c.is_ascii_alphanumeric() || c == '_' || c == '$');
    if valid { key.to_string() } else { str_lit(key) }
}

/// Join TypeScript type names; callers pass each name at most once.
fn ts_union(mut parts: Vec<String>) -> String {
    if parts.is_empty() {
        return "unknown".into();
    }
    if parts.iter().any(|p| p == "unknown") {
        return "unknown".into();
    }
    if parts.len() == 1 { parts.remove(0) } else { parts.join(" | ") }
}

fn ts_array(inner: String) -> String {
    if inner.contains(" | ") { format!("({inner})[]") } else { format!("{inner}[]") }
}

struct TsGen {
    models: Vec<String>,
    taken: BTreeSet<String>,
    methods: BTreeSet<String>,
}

impl TsGen {
    fn new() -> Self {
        let taken = ["Client", "ApiError", "ClientOptions", "ErrorResponse", "Record", "Promise", "AbortSignal", "DEFAULT_BASE_URL"]
            .iter()
            .map(|s| s.to_string())
            .collect();
        let methods = ["constructor", "request", "baseUrl", "token", "cookie", "headers", "fetchImpl"].iter().map(|s| s.to_string()).collect();
        TsGen { models: Vec::new(), taken, methods }
    }

    fn method_name(&mut self, op_id: &str) -> String {
        let base = ts_method_ident(op_id);
        let mut name = base.clone();
        let mut n = 1u32;
        while !self.methods.insert(name.clone()) {
            n += 1;
            name = format!("{base}_{n}");
        }
        name
    }
}

impl TypeWriter for TsGen {
    fn taken(&mut self) -> &mut BTreeSet<String> {
        &mut self.taken
    }

    fn any_type(&self) -> &'static str {
        "unknown"
    }

    fn empty_object(&self) -> &'static str {
        "Record<string, unknown>"
    }

    fn primitive(&self, ty: &str) -> Option<&'static str> {
        match ty {
            "string" => Some("string"),
            "integer" | "number" => Some("number"),
            "boolean" => Some("boolean"),
            "null" => Some("null"),
            _ => None,
        }
    }

    fn array_type(&self, inner: String) -> String {
        ts_array(inner)
    }

    fn union_type(&self, parts: Vec<String>) -> String {
        ts_union(parts)
    }

    fn binary_type(&self) -> &'static str {
        "Blob"
    }

    fn object_type(&mut self, schema: &Value, hint: &str) -> String {
        let Some(props) = schema.get("properties").and_then(Value::as_object).filter(|p| !p.is_empty()) else {
            return self.empty_object().into();
        };
        let name = self.unique_type(hint);
        let required: BTreeSet<&str> = schema.get("required").and_then(Value::as_array).into_iter().flatten().filter_map(Value::as_str).collect();
        let mut fields = Vec::new();
        for (key, child) in props {
            let child_hint = format!("{name}{}", pascal(key));
            let ty = self.ty(child, &child_hint);
            fields.push(Field { name: key.clone(), ty, required: required.contains(key.as_str()) });
        }
        self.record_object(&name, &fields);
        name
    }

    fn record_object(&mut self, name: &str, fields: &[Field]) {
        let mut def = format!("export interface {name} {{\n");
        for field in fields {
            let field_name = ts_prop(&field.name);
            if field.required {
                def.push_str(&format!("  {field_name}: {};\n", field.ty));
            } else {
                def.push_str(&format!("  {field_name}?: {};\n", field.ty));
            }
        }
        def.push('}');
        self.models.push(def);
    }
}

impl PlanWriter for TsGen {
    fn path_ident(&self, name: &str) -> String {
        let mut ident = ts_ident(name);
        if matches!(ident.as_str(), "options" | "path") {
            ident.push('_');
        }
        ident
    }

    fn header_ident(&self, name: &str) -> String {
        let mut ident = ts_method_ident(name);
        if matches!(ident.as_str(), "options" | "path" | "query" | "body" | "signal" | "headers") {
            ident.push('_');
        }
        ident
    }

    fn reserved_param_idents(&self) -> &'static [&'static str] {
        &["options", "path", "query", "body", "signal", "headers"]
    }

    fn name_method(&mut self, op_id: &str) -> String {
        self.method_name(op_id)
    }

    fn empty_response_type(&self) -> &'static str {
        "undefined"
    }

    fn fallback_response_type(&self) -> &'static str {
        "unknown"
    }
}

const TS_HELPERS: &str = r#"declare const process: { env?: Record<string, string | undefined> } | undefined;

const env = (name: string): string | undefined => (typeof process !== "undefined" && process.env ? process.env[name] : undefined);

export interface ClientOptions {
  baseUrl?: string | undefined;
  token?: string | undefined;
  cookie?: string | undefined;
  headers?: Record<string, string> | undefined;
  fetch?: typeof fetch | undefined;
}

export class ApiError extends Error {
  constructor(
    public readonly status: number,
    public readonly body: ErrorResponse,
  ) {
    super(`HTTP ${status}`);
    this.name = "ApiError";
  }
}
"#;

const TS_CLIENT: &str = r#"export class Client {
  private readonly baseUrl: string;
  private readonly token: string | undefined;
  private readonly cookie: string | undefined;
  private readonly headers: Record<string, string>;
  private readonly fetchImpl: typeof fetch;

  constructor(options: ClientOptions = {}) {
    this.baseUrl = (options.baseUrl || env("API_BASE_URL") || DEFAULT_BASE_URL).replace(/\/+$/, "");
    this.token = options.token ?? env("API_TOKEN");
    this.cookie = options.cookie ?? env("API_COOKIE");
    this.headers = { ...(options.headers ?? {}) };
    this.fetchImpl = options.fetch ?? globalThis.fetch.bind(globalThis);
  }

  private async request<T>(
    method: string,
    path: string,
    options: {
      query?: object | undefined;
      body?: unknown;
      contentType?: string | undefined;
      headers?: Record<string, string> | undefined;
      signal?: AbortSignal | undefined;
    } = {},
  ): Promise<T> {
    const url = new URL(this.baseUrl + path);
    if (options.query) {
      for (const [key, value] of Object.entries(options.query)) {
        if (value === undefined || value === null) continue;
        if (Array.isArray(value)) {
          for (const item of value) {
            if (item !== undefined && item !== null) url.searchParams.append(key, String(item));
          }
        } else {
          url.searchParams.append(key, String(value));
        }
      }
    }
    const headers: Record<string, string> = { Accept: "application/json", ...this.headers, ...(options.headers ?? {}) };
    const hasHeader = (name: string) => Object.keys(headers).some((key) => key.toLowerCase() === name);
    if (this.token && !hasHeader("authorization")) headers["Authorization"] = `Bearer ${this.token}`;
    if (this.cookie && !hasHeader("cookie")) headers["Cookie"] = this.cookie;
    let body: BodyInit | undefined;
    if (options.body !== undefined && options.body !== null) {
      const contentType = (options.contentType ?? "application/json").toLowerCase();
      const formFields = (): Array<[string, string]> => {
        const fields: Array<[string, string]> = [];
        for (const [key, value] of Object.entries(options.body as object)) {
          const values: unknown[] = Array.isArray(value) ? value : [value];
          for (const item of values) {
            if (item !== undefined && item !== null) fields.push([key, String(item)]);
          }
        }
        return fields;
      };
      if (contentType.includes("json")) {
        body = JSON.stringify(options.body);
        if (!hasHeader("content-type")) headers["Content-Type"] = "application/json";
      } else if (contentType.includes("x-www-form-urlencoded")) {
        const form = new URLSearchParams();
        for (const [key, item] of formFields()) form.append(key, item);
        body = form;
        if (!hasHeader("content-type")) headers["Content-Type"] = "application/x-www-form-urlencoded";
      } else if (contentType.includes("multipart/form-data")) {
        const form = new FormData();
        for (const [key, value] of Object.entries(options.body as object)) {
          const values: unknown[] = Array.isArray(value) ? value : [value];
          for (const item of values) {
            if (item === undefined || item === null) continue;
            if (typeof Blob !== "undefined" && item instanceof Blob) form.append(key, item);
            else form.append(key, String(item));
          }
        }
        body = form;
      } else if (typeof options.body === "string") {
        body = options.body;
        if (!hasHeader("content-type")) headers["Content-Type"] = contentType;
      } else {
        body = JSON.stringify(options.body);
        if (!hasHeader("content-type")) headers["Content-Type"] = "application/json";
      }
    }
    const init: RequestInit = { method, headers };
    if (body !== undefined) init.body = body;
    if (options.signal !== undefined) init.signal = options.signal;
    const response = await this.fetchImpl(url.toString(), init);
    const text = await response.text();
    if (!response.ok) {
      let parsed: unknown = text;
      try {
        parsed = JSON.parse(text);
      } catch {
        // keep the response text
      }
      throw new ApiError(response.status, parsed as ErrorResponse);
    }
    if (!text) return undefined as T;
    try {
      return JSON.parse(text) as T;
    } catch {
      return text as T;
    }
  }
"#;

pub(super) fn typescript_client(api: &HostApi, source_is_openapi: bool) -> RenderedClient {
    let mut g = TsGen::new();
    let plan = plan_host(api, &mut g);
    let mut methods = String::new();
    for op in &plan.operations {
        let ret_ann = match &op.response {
            ResponsePlan::Empty => "void".to_string(),
            ResponsePlan::Unknown => g.fallback_response_type().to_string(),
            ResponsePlan::Typed(ty) => ty.clone(),
        };
        let mut args = Vec::new();
        for pp in &op.path_params {
            args.push(format!("{}: {}", pp.ident, pp.ty));
        }
        let body_required = op.body.as_ref().is_some_and(|body| body.required);
        let mut options_fields = Vec::new();
        if let Some(body) = &op.body {
            if body.required {
                options_fields.push(format!("body: {}", body.ty));
            } else {
                options_fields.push(format!("body?: {}", body.ty));
            }
        }
        if let Some(qname) = &op.query {
            options_fields.push(format!("query?: {qname}"));
        }
        for header in &op.headers {
            if header.required {
                options_fields.push(format!("{}: {}", header.ident, header.ty));
            } else {
                options_fields.push(format!("{}?: {}", header.ident, header.ty));
            }
        }
        options_fields.push("signal?: AbortSignal".to_string());
        let options_type = format!("{{ {} }}", options_fields.join("; "));
        let options_required = body_required || op.headers.iter().any(|header| header.required);
        if options_required {
            args.push(format!("options: {options_type}"));
        } else {
            args.push(format!("options: {options_type} = {{}}"));
        }
        let path_code = path_expr(&op.path, &op.path_params, |ident| format!("encodeURIComponent(String({ident}))"));
        let mut call_options = Vec::new();
        if op.query.is_some() {
            call_options.push("query: options.query".to_string());
        }
        if let Some(body) = &op.body {
            call_options.push("body: options.body".to_string());
            call_options.push(format!("contentType: {}", str_lit(&body.mime)));
        }
        if !op.headers.is_empty() {
            let parts: Vec<String> = op
                .headers
                .iter()
                .map(|header| format!("...(options.{} !== undefined ? {{ {}: String(options.{}) }} : {{}})", header.ident, str_lit(&header.name), header.ident))
                .collect();
            call_options.push(format!("headers: {{ {} }}", parts.join(", ")));
        }
        call_options.push("signal: options.signal".to_string());
        methods.push_str(&format!("  async {}({}): Promise<{ret_ann}> {{\n", op.name, args.join(", ")));
        methods.push_str(&format!("    const path = {path_code};\n"));
        methods.push_str(&format!("    return this.request<{ret_ann}>({}, path, {{ {} }});\n  }}\n\n", str_lit(&op.method), call_options.join(", ")));
    }
    let source_text = if source_is_openapi { "an OpenAPI document describes." } else { "a network capture observed." };
    let mut code = String::new();
    push_line(&mut code, "/**");
    push_line(&mut code, &format!(" * Typed client generated by Craft Anything from the shapes {source_text}"));
    push_line(&mut code, " * It holds no recorded body value, cookie or credential. Set API_BASE_URL, API_TOKEN or");
    push_line(&mut code, " * API_COOKIE in the environment, or pass them to new Client({...}).");
    push_line(&mut code, " */");
    push_line(&mut code, "");
    push_line(&mut code, &format!("export const DEFAULT_BASE_URL = {};", str_lit(&api.base_url)));
    push_line(&mut code, "");
    for model in &g.models {
        code.push_str(model);
        code.push_str("\n\n");
    }
    push_line(&mut code, &format!("export type ErrorResponse = {};", ts_union(plan.errors.clone())));
    push_line(&mut code, "");
    code.push_str(TS_HELPERS);
    code.push('\n');
    code.push_str(TS_CLIENT);
    code.push_str(&methods);
    code.push_str("}\n");
    let operations: Vec<OperationInfo> = plan
        .rows
        .iter()
        .map(|row| OperationInfo {
            method: row.method.clone(),
            path: row.path.clone(),
            name: row.name.clone(),
            samples: row.samples,
            statuses: row.statuses.clone(),
        })
        .collect();
    RenderedClient { code, readme: host_readme(api, &plan.rows, Language::TypeScript, source_is_openapi), operations, smoke: typescript_smoke(&plan) }
}
