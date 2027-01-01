//! Python client renderer: standard library only, typed with TypedDict.

use super::Language;
use super::naming::{pascal, push_line, str_lit};
use super::parse::HostApi;
use super::plan::{PlanWriter, ResponsePlan, path_expr, plan_host};
use super::readme::host_readme;
use super::smoke::python_smoke;
use super::types::{Field, TypeWriter};
use super::{OperationInfo, RenderedClient};
use serde_json::Value;
use std::collections::BTreeSet;

const PY_KEYWORDS: &[&str] = &[
    "False", "None", "True", "and", "as", "assert", "async", "await", "break", "class", "continue", "def", "del", "elif", "else", "except", "finally", "for",
    "from", "global", "if", "import", "in", "is", "lambda", "nonlocal", "not", "or", "pass", "raise", "return", "try", "while", "with", "yield",
];

fn py_ident(name: &str) -> String {
    let mut out = String::new();
    for (i, c) in name.chars().enumerate() {
        if c.is_ascii_alphanumeric() || c == '_' {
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
    if PY_KEYWORDS.contains(&out.as_str()) {
        out.push('_');
    }
    out
}

/// Join Python type names; callers pass each name at most once.
fn py_union(parts: Vec<String>) -> String {
    if parts.is_empty() {
        return "Any".into();
    }
    if parts.iter().any(|p| p == "Any") {
        return "Any".into();
    }
    let has_none = parts.iter().any(|p| p == "None");
    let mut rest: Vec<String> = parts.into_iter().filter(|p| p != "None").collect();
    if has_none {
        if rest.is_empty() {
            return "None".into();
        }
        let inner = if rest.len() == 1 { rest.remove(0) } else { format!("Union[{}]", rest.join(", ")) };
        return format!("Optional[{inner}]");
    }
    if rest.len() == 1 { rest.remove(0) } else { format!("Union[{}]", rest.join(", ")) }
}

struct PyGen {
    models: Vec<String>,
    taken: BTreeSet<String>,
    methods: BTreeSet<String>,
}

impl PyGen {
    fn new() -> Self {
        let taken = ["Client", "ApiError", "ErrorResponse", "Any", "Dict", "List", "NotRequired", "Optional", "TypedDict", "Union"]
            .iter()
            .map(|s| s.to_string())
            .collect();
        let methods = ["__init__", "_request", "base_url", "token", "cookie", "headers"].iter().map(|s| s.to_string()).collect();
        PyGen { models: Vec::new(), taken, methods }
    }

    fn method_name(&mut self, op_id: &str) -> String {
        let base = py_ident(op_id);
        let mut name = base.clone();
        let mut n = 1u32;
        while !self.methods.insert(name.clone()) {
            n += 1;
            name = format!("{base}_{n}");
        }
        name
    }
}

impl TypeWriter for PyGen {
    fn taken(&mut self) -> &mut BTreeSet<String> {
        &mut self.taken
    }

    fn any_type(&self) -> &'static str {
        "Any"
    }

    fn empty_object(&self) -> &'static str {
        "Dict[str, Any]"
    }

    fn primitive(&self, ty: &str) -> Option<&'static str> {
        match ty {
            "string" => Some("str"),
            "integer" => Some("int"),
            "number" => Some("float"),
            "boolean" => Some("bool"),
            "null" => Some("None"),
            _ => None,
        }
    }

    fn array_type(&self, inner: String) -> String {
        format!("List[{inner}]")
    }

    fn union_type(&self, parts: Vec<String>) -> String {
        py_union(parts)
    }

    fn binary_type(&self) -> &'static str {
        "bytes"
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
        let fields: Vec<String> = fields
            .iter()
            .map(|field| {
                let ty = if field.required { field.ty.clone() } else { format!("NotRequired[{}]", field.ty) };
                format!("{}: {}", str_lit(&field.name), ty)
            })
            .collect();
        self.models.push(format!("{} = TypedDict({}, {{{}}})", name, str_lit(name), fields.join(", ")));
    }
}

impl PlanWriter for PyGen {
    fn path_ident(&self, name: &str) -> String {
        let mut ident = py_ident(name);
        if matches!(ident.as_str(), "self" | "query" | "body") {
            ident.push('_');
        }
        ident
    }

    fn header_ident(&self, name: &str) -> String {
        let mut ident = py_ident(&name.to_ascii_lowercase());
        if matches!(ident.as_str(), "self" | "query" | "body" | "headers" | "extra_headers" | "signal") {
            ident.push('_');
        }
        ident
    }

    fn reserved_param_idents(&self) -> &'static [&'static str] {
        &["self", "query", "body", "headers", "extra_headers", "signal"]
    }

    fn name_method(&mut self, op_id: &str) -> String {
        self.method_name(op_id)
    }

    fn empty_response_type(&self) -> &'static str {
        "None"
    }

    fn fallback_response_type(&self) -> &'static str {
        "Any"
    }
}

const PY_HELPERS: &str = r#"class ApiError(Exception):
    """An HTTP answer whose status is not 2xx."""

    def __init__(self, status: int, body: ErrorResponse) -> None:
        super().__init__(f"HTTP {status}")
        self.status = status
        self.body = body


def _form_name(name: Any) -> str:
    text = str(name).replace("\\", "\\\\").replace('"', "%22")
    return text.replace("\r", "%0D").replace("\n", "%0A")


def _encode_body(body: Any, content_type: Optional[str]) -> tuple[bytes, str]:
    kind = (content_type or "application/json").lower()
    if "json" in kind:
        return json.dumps(body).encode("utf-8"), "application/json"
    if "x-www-form-urlencoded" in kind:
        return urllib.parse.urlencode(body, doseq=True).encode("utf-8"), "application/x-www-form-urlencoded"
    if "multipart/form-data" in kind:
        boundary = "----craft-anything-" + os.urandom(16).hex()
        chunks: List[bytes] = []
        for name, value in body.items():
            values = value if isinstance(value, (list, tuple)) else [value]
            for item in values:
                if item is None:
                    continue
                if isinstance(item, (bytes, bytearray)):
                    chunks.append(
                        f'--{boundary}\r\nContent-Disposition: form-data; name="{_form_name(name)}"; filename="upload"\r\nContent-Type: application/octet-stream\r\n\r\n'.encode("utf-8")
                    )
                    chunks.append(bytes(item))
                    chunks.append(b"\r\n")
                else:
                    chunks.append(f'--{boundary}\r\nContent-Disposition: form-data; name="{_form_name(name)}"\r\n\r\n{item}\r\n'.encode("utf-8"))
        chunks.append(f"--{boundary}--\r\n".encode("utf-8"))
        return b"".join(chunks), f"multipart/form-data; boundary={boundary}"
    if isinstance(body, (str, bytes)) and content_type:
        return (body.encode("utf-8") if isinstance(body, str) else body), content_type
    return json.dumps(body).encode("utf-8"), "application/json"


def _decode(raw: bytes) -> Any:
    if not raw:
        return None
    text = raw.decode("utf-8", errors="replace")
    try:
        return json.loads(text)
    except ValueError:
        return text


"#;

const PY_CLIENT_INIT: &str = r#"    def __init__(self, base_url: Optional[str] = None, token: Optional[str] = None, cookie: Optional[str] = None, headers: Optional[Dict[str, str]] = None) -> None:
        self.base_url = (base_url or os.environ.get("API_BASE_URL") or DEFAULT_BASE_URL).rstrip("/")
        self.token = token if token is not None else os.environ.get("API_TOKEN")
        self.cookie = cookie if cookie is not None else os.environ.get("API_COOKIE")
        self.headers = dict(headers or {})

    def _request(self, method: str, path: str, *, query: Optional[Dict[str, Any]] = None, body: Any = None, content_type: Optional[str] = None, extra_headers: Optional[Dict[str, str]] = None) -> Any:
        url = self.base_url + path
        if query:
            pairs: List[tuple[str, Any]] = []
            for key, value in query.items():
                values = value if isinstance(value, (list, tuple)) else [value]
                for item in values:
                    if item is None:
                        continue
                    pairs.append((key, "true" if item is True else "false" if item is False else item))
            if pairs:
                url += "?" + urllib.parse.urlencode(pairs)
        headers = {"Accept": "application/json", **self.headers, **(extra_headers or {})}
        if self.token and not any(name.lower() == "authorization" for name in headers):
            headers["Authorization"] = f"Bearer {self.token}"
        if self.cookie and not any(name.lower() == "cookie" for name in headers):
            headers["Cookie"] = self.cookie
        data = None
        if body is not None:
            data, content_type = _encode_body(body, content_type)
            if not any(name.lower() == "content-type" for name in headers):
                headers["Content-Type"] = content_type
        request = urllib.request.Request(url, data=data, headers=headers, method=method)
        try:
            with urllib.request.urlopen(request) as response:
                raw = response.read()
        except urllib.error.HTTPError as error:
            raise ApiError(error.code, _decode(error.read())) from None
        return _decode(raw)

"#;

pub(super) fn python_client(api: &HostApi, source_is_openapi: bool) -> RenderedClient {
    let mut g = PyGen::new();
    let plan = plan_host(api, &mut g);
    let mut method_code = String::new();
    for op in &plan.operations {
        let mut params = String::from("self");
        for pp in &op.path_params {
            params.push_str(&format!(", {}: {}", pp.ident, pp.ty));
        }
        let mut keyword = Vec::new();
        if let Some(body) = &op.body {
            if body.required {
                keyword.push(format!("body: {}", body.ty));
            } else if body.ty == "Any" {
                keyword.push("body: Any = None".to_string());
            } else {
                keyword.push(format!("body: Optional[{}] = None", body.ty));
            }
        }
        if let Some(qname) = &op.query {
            keyword.push(format!("query: Optional[{qname}] = None"));
        }
        for header in &op.headers {
            if header.required {
                keyword.push(format!("{}: {}", header.ident, header.ty));
            } else if header.ty == "Any" {
                keyword.push(format!("{}: Any = None", header.ident));
            } else {
                keyword.push(format!("{}: Optional[{}] = None", header.ident, header.ty));
            }
        }
        if !keyword.is_empty() {
            params.push_str(", *");
            for k in keyword {
                params.push_str(", ");
                params.push_str(&k);
            }
        }
        let path_code = path_expr(&op.path, &op.path_params, |ident| format!("urllib.parse.quote(str({ident}), safe=\"\")"));
        let mut args = String::new();
        if op.query.is_some() {
            args.push_str(", query=dict(query) if query is not None else None");
        }
        if let Some(body) = &op.body {
            args.push_str(", body=body");
            args.push_str(&format!(", content_type={}", str_lit(&body.mime)));
        }
        if !op.headers.is_empty() {
            args.push_str(", extra_headers=extra_headers");
        }
        let ret_ann = match &op.response {
            ResponsePlan::Empty => g.empty_response_type(),
            ResponsePlan::Unknown => g.fallback_response_type(),
            ResponsePlan::Typed(ty) => ty.as_str(),
        };
        method_code.push_str(&format!("    def {}({params}) -> {ret_ann}:\n", op.name));
        method_code.push_str(&format!("        path = {path_code}\n"));
        if !op.headers.is_empty() {
            method_code.push_str("        extra_headers: Dict[str, str] = {}\n");
            for header in &op.headers {
                method_code.push_str(&format!("        if {} is not None:\n", header.ident));
                method_code.push_str(&format!("            extra_headers[{}] = str({})\n", str_lit(&header.name), header.ident));
            }
        }
        method_code.push_str(&format!("        return self._request({}, path{args})\n\n", str_lit(&op.method)));
    }
    let source_text = if source_is_openapi { "from the shapes an OpenAPI document describes." } else { "from the shapes a network capture observed." };
    let mut code = String::new();
    push_line(&mut code, &format!("\"\"\"Typed client generated by Craft Anything {source_text}"));
    push_line(&mut code, "");
    push_line(&mut code, "It holds no recorded body value, cookie or credential. Set API_BASE_URL, API_TOKEN or");
    push_line(&mut code, "API_COOKIE in the environment, or pass them to Client(...).");
    push_line(&mut code, "\"\"\"");
    push_line(&mut code, "");
    code.push_str("from __future__ import annotations\n\nimport json\nimport os\nimport urllib.error\nimport urllib.parse\nimport urllib.request\nfrom typing import Any, Dict, List, NotRequired, Optional, TypedDict, Union\n\n");
    push_line(&mut code, &format!("DEFAULT_BASE_URL = {}", str_lit(&api.base_url)));
    push_line(&mut code, "");
    for model in &g.models {
        code.push_str(model);
        code.push_str("\n\n");
    }
    push_line(&mut code, &format!("ErrorResponse = {}", py_union(plan.errors.clone())));
    push_line(&mut code, "");
    code.push_str(PY_HELPERS);
    code.push_str("class Client:\n    \"\"\"Calls the API observed at DEFAULT_BASE_URL.\"\"\"\n\n");
    code.push_str(PY_CLIENT_INIT);
    code.push_str(&method_code);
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
    RenderedClient { code, readme: host_readme(api, &plan.rows, Language::Python, source_is_openapi), operations, smoke: python_smoke(&plan) }
}
