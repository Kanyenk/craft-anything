//! Offline smoke plans: a small script that calls every generated method once and the HTTP
//! requests a local stand-in server must see. Nothing here contacts the captured site.

use super::plan::{HostPlan, OperationPlan, ResponsePlan};
use super::{ClientSmoke, ExpectedCall};

/// A probe body that is valid JSON, form and multipart, or a plain string for text bodies.
fn probe(language: &str, mime: &str) -> (&'static str, &'static str) {
    let structured = mime.contains("json") || mime.contains("form") || mime.contains("multipart");
    if language == "python" {
        if structured { ("{\"smoke\": \"1\"}", "smoke") } else { ("\"x\"", "x") }
    } else if structured {
        ("{ \"smoke\": \"1\" }", "smoke")
    } else {
        ("\"x\"", "x")
    }
}

/// The synthetic value for a path parameter: a number when the type is numeric, else "x".
fn path_value(language: &str, ty: &str) -> (&'static str, &'static str) {
    let numeric = if language == "python" { ty.contains("int") || ty.contains("float") } else { ty.contains("number") };
    if numeric { ("7", "7") } else { ("\"x\"", "x") }
}

fn concrete_path(op: &OperationPlan, language: &str) -> String {
    let mut path = op.path.clone();
    for param in &op.path_params {
        let (_, text) = path_value(language, &param.ty);
        path = path.replace(&format!("{{{}}}", param.name), text);
    }
    path
}

fn expected_call(op: &OperationPlan, language: &str) -> ExpectedCall {
    let (body_marker, _) = match &op.body {
        Some(body) => {
            let (_, marker) = probe(language, &body.mime);
            (Some(marker.to_string()), Some(body.mime.to_ascii_lowercase()))
        }
        None => (None, None),
    };
    let content_type = op.body.as_ref().map(|body| body.mime.to_ascii_lowercase());
    ExpectedCall {
        http_method: op.method.clone(),
        path: concrete_path(op, language),
        query: op.query_keys.clone(),
        content_type,
        body_marker,
        empty_response: matches!(op.response, ResponsePlan::Empty),
    }
}

/// A Python smoke script and the requests its calls must produce.
pub(super) fn python_smoke(plan: &HostPlan) -> ClientSmoke {
    let mut script = String::new();
    script.push_str("import sys\n\nimport client as generated\n\n\ndef main() -> None:\n");
    script.push_str("    c = generated.Client(base_url=sys.argv[1], token=\"smoke-token\", cookie=\"smoke=1\")\n");
    let mut calls = Vec::new();
    for op in &plan.operations {
        let mut args = Vec::new();
        for param in &op.path_params {
            args.push(path_value("python", &param.ty).0.to_string());
        }
        if let Some(body) = &op.body {
            args.push(format!("body={}", probe("python", &body.mime).0));
        }
        if !op.query_keys.is_empty() {
            let fields: Vec<String> = op.query_keys.iter().map(|key| format!("{}: \"x\"", super::naming::str_lit(key))).collect();
            args.push(format!("query={{{}}}", fields.join(", ")));
        }
        for header in &op.headers {
            args.push(format!("{}=\"x\"", header.ident));
        }
        script.push_str(&format!("    c.{}({})\n", op.name, args.join(", ")));
        calls.push(expected_call(op, "python"));
    }
    script.push_str("    try:\n        c._request(\"GET\", \"/__smoke/missing\")\n");
    script.push_str("    except generated.ApiError as error:\n");
    script.push_str("        if error.status != 404 or not isinstance(error.body, dict) or error.body.get(\"error\") != \"smoke\":\n");
    script.push_str("            raise SystemExit(f\"the 404 answer did not map to ApiError: {error.status} {error.body!r}\")\n");
    script.push_str("    else:\n        raise SystemExit(\"a 404 answer did not raise ApiError\")\n");
    script.push_str("    print(\"SMOKE OK\")\n\n\nif __name__ == \"__main__\":\n    main()\n");
    ClientSmoke { script, calls }
}

/// A TypeScript smoke script and the requests its calls must produce.
pub(super) fn typescript_smoke(plan: &HostPlan) -> ClientSmoke {
    let mut script = String::new();
    script.push_str("// @ts-nocheck\n");
    script.push_str("import { Client, ApiError } from \"./client.ts\";\n\n");
    script.push_str("const c = new Client({ baseUrl: process.argv[2], token: \"smoke-token\", cookie: \"smoke=1\" });\n");
    let mut calls = Vec::new();
    for op in &plan.operations {
        let mut args = Vec::new();
        for param in &op.path_params {
            args.push(path_value("typescript", &param.ty).0.to_string());
        }
        let mut options = Vec::new();
        if let Some(body) = &op.body {
            options.push(format!("body: {}", probe("typescript", &body.mime).0));
        }
        if !op.query_keys.is_empty() {
            let fields: Vec<String> = op.query_keys.iter().map(|key| format!("{}: \"x\"", super::naming::str_lit(key))).collect();
            options.push(format!("query: {{ {} }}", fields.join(", ")));
        }
        for header in &op.headers {
            options.push(format!("{}: \"x\"", header.ident));
        }
        if !options.is_empty() {
            args.push(format!("{{ {} }}", options.join(", ")));
        }
        script.push_str(&format!("await c.{}({});\n", op.name, args.join(", ")));
        calls.push(expected_call(op, "typescript"));
    }
    script.push_str("let raised = false;\n");
    script.push_str("try {\n  await c.request(\"GET\", \"/__smoke/missing\");\n} catch (error) {\n");
    script.push_str("  if (!(error instanceof ApiError) || error.status !== 404 || !error.body || error.body.error !== \"smoke\") {\n");
    script.push_str("    throw new Error(\"the 404 answer did not map to ApiError: \" + String(error));\n");
    script.push_str("  }\n  raised = true;\n}\n");
    script.push_str("if (!raised) throw new Error(\"a 404 answer did not raise ApiError\");\n");
    script.push_str("console.log(\"SMOKE OK\");\n");
    ClientSmoke { script, calls }
}
