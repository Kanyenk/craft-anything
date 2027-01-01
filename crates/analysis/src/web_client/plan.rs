//! The operation plan shared by the Python and TypeScript renderers.
//!
//! One walk assigns method names, type names and parameter bindings for every operation. Each
//! language renderer then writes its own syntax from the plan, so both languages keep the same
//! order of type definitions and the same names for the same observation.

use super::naming::{pascal, str_lit};
use super::parse::HostApi;
use super::readme::{OpRow, op_row};
use super::types::{Field, TypeWriter};
use std::collections::BTreeSet;

pub(super) struct HostPlan {
    pub(super) operations: Vec<OperationPlan>,
    pub(super) rows: Vec<OpRow>,
    /// Types of non-2xx answer bodies, without duplicates, in the order they were met.
    pub(super) errors: Vec<String>,
}

pub(super) struct OperationPlan {
    /// Upper-case HTTP method used in the request call.
    pub(super) method: String,
    pub(super) path: String,
    /// Language method name, already unique in the client.
    pub(super) name: String,
    pub(super) path_params: Vec<PathParamPlan>,
    pub(super) query: Option<String>,
    /// Query parameter names, for the offline smoke test.
    pub(super) query_keys: Vec<String>,
    pub(super) headers: Vec<HeaderPlan>,
    pub(super) body: Option<BodyPlan>,
    /// What the union of 2xx responses returns, before any language annotation mapping.
    pub(super) response: ResponsePlan,
}

/// The response shape of an operation, kept free of renderer syntax.
pub(super) enum ResponsePlan {
    /// At least one 2xx response had a schema; this is the language type of their union.
    Typed(String),
    /// Every observed 2xx response had no schema (for example a 204 answer).
    Empty,
    /// No 2xx response was observed.
    Unknown,
}

pub(super) struct PathParamPlan {
    /// Parameter name as it appears in the path template.
    pub(super) name: String,
    /// Language identifier that holds the argument.
    pub(super) ident: String,
    pub(super) ty: String,
}

pub(super) struct HeaderPlan {
    /// Header name as written in the API description.
    pub(super) name: String,
    /// Language option name that holds the value.
    pub(super) ident: String,
    pub(super) ty: String,
    pub(super) required: bool,
}

pub(super) struct BodyPlan {
    pub(super) ty: String,
    pub(super) required: bool,
    pub(super) mime: String,
}

/// What a language generator provides so the shared plan can assign names and record models.
pub(super) trait PlanWriter: TypeWriter {
    /// Turn a path parameter name into a safe, distinct language identifier.
    fn path_ident(&self, name: &str) -> String;
    /// Turn a header parameter name into a safe language option name.
    fn header_ident(&self, name: &str) -> String;
    /// Names an operation parameter may never take because the client uses them itself.
    fn reserved_param_idents(&self) -> &'static [&'static str];
    /// Assign a unique method name for an operation.
    fn name_method(&mut self, op_id: &str) -> String;
    /// Type used when a 2xx response has no schema.
    fn empty_response_type(&self) -> &'static str;
    /// Type used when no 2xx response was observed.
    fn fallback_response_type(&self) -> &'static str;
}

fn is_error_status(status: &str) -> bool {
    matches!(status.as_bytes().first(), Some(b'4' | b'5')) || status == "default"
}

pub(super) fn plan_host<W: PlanWriter>(api: &HostApi, writer: &mut W) -> HostPlan {
    let mut operations = Vec::new();
    let mut rows = Vec::new();
    let mut errors: Vec<String> = Vec::new();
    for op in &api.operations {
        let op_pascal = pascal(&op.op_id);
        let query = if op.query_params.is_empty() {
            None
        } else {
            let qname = writer.unique_type(&format!("{op_pascal}Query"));
            let mut fields = Vec::new();
            for qp in &op.query_params {
                let ty = writer.ty(&qp.schema, &format!("{qname}{}", pascal(&qp.name)));
                fields.push(Field { name: qp.name.clone(), ty, required: qp.required });
            }
            writer.record_object(&qname, &fields);
            Some(qname)
        };
        let query_keys: Vec<String> = op.query_params.iter().map(|qp| qp.name.clone()).collect();
        let body = op.body.as_ref().map(|b| {
            let ty = writer.ty(&b.schema, &format!("{op_pascal}Request"));
            BodyPlan { ty, required: b.required, mime: b.mime.clone() }
        });
        let mut parts: Vec<String> = Vec::new();
        let mut any_schema = false;
        let mut any_empty = false;
        for response in op.responses.iter().filter(|r| r.status.starts_with('2')) {
            let ty = match &response.schema {
                Some(schema) => {
                    any_schema = true;
                    let status: String = response.status.chars().filter(|c| c.is_ascii_alphanumeric()).collect();
                    writer.ty(schema, &format!("{op_pascal}Response{status}"))
                }
                None => {
                    any_empty = true;
                    writer.empty_response_type().to_string()
                }
            };
            if !parts.contains(&ty) {
                parts.push(ty);
            }
        }
        let response = if !any_schema && !any_empty {
            ResponsePlan::Unknown
        } else if !any_schema {
            ResponsePlan::Empty
        } else {
            ResponsePlan::Typed(writer.union_type(parts))
        };
        for response in op.responses.iter().filter(|r| is_error_status(&r.status)) {
            if let Some(schema) = &response.schema {
                let status: String = response.status.chars().map(|c| if c.is_ascii_alphanumeric() { c } else { '_' }).collect();
                let ty = if status.chars().next().is_some_and(|c| c.is_ascii_digit()) {
                    writer.ty(schema, &format!("{op_pascal}Response{status}"))
                } else {
                    writer.ty(schema, &format!("{op_pascal}Response{}", pascal(&status)))
                };
                if !errors.contains(&ty) {
                    errors.push(ty);
                }
            }
        }
        let name = writer.name_method(&op.op_id);
        let mut path_params = Vec::new();
        let mut used_idents: BTreeSet<String> = writer.reserved_param_idents().iter().map(|s| (*s).to_string()).collect();
        for pp in &op.path_params {
            let base = writer.path_ident(&pp.name);
            let mut ident = base.clone();
            let mut n = 1u32;
            while !used_idents.insert(ident.clone()) {
                n += 1;
                ident = format!("{base}_{n}");
            }
            let ty = writer.ty(&pp.schema, &format!("{op_pascal}Param{}", pascal(&pp.name)));
            path_params.push(PathParamPlan { name: pp.name.clone(), ident, ty });
        }
        let mut headers = Vec::new();
        for hp in &op.header_params {
            let base = writer.header_ident(&hp.name);
            let mut ident = base.clone();
            let mut n = 1u32;
            while !used_idents.insert(ident.clone()) {
                n += 1;
                ident = format!("{base}_{n}");
            }
            let ty = writer.ty(&hp.schema, &format!("{op_pascal}Header{}", pascal(&hp.name)));
            headers.push(HeaderPlan { name: hp.name.clone(), ident, ty, required: hp.required });
        }
        rows.push(op_row(name.clone(), op));
        operations.push(OperationPlan {
            method: op.method.to_ascii_uppercase(),
            path: op.path.clone(),
            name,
            path_params,
            query,
            query_keys,
            headers,
            body,
            response,
        });
    }
    HostPlan { operations, rows, errors }
}

/// An expression that joins the path's literal parts with encoded parameter values.
pub(super) fn path_expr(path: &str, params: &[PathParamPlan], quote: impl Fn(&str) -> String) -> String {
    let mut parts: Vec<String> = Vec::new();
    let mut literal = String::new();
    let mut rest = path;
    while let Some(open) = rest.find('{') {
        literal.push_str(&rest[..open]);
        let after = &rest[open + 1..];
        if let Some(close) = after.find('}') {
            let name = &after[..close];
            if let Some(param) = params.iter().find(|p| p.name == name) {
                if !literal.is_empty() {
                    parts.push(str_lit(&literal));
                    literal.clear();
                }
                parts.push(quote(&param.ident));
                rest = &after[close + 1..];
                continue;
            }
        }
        literal.push('{');
        rest = after;
    }
    literal.push_str(rest);
    if !literal.is_empty() || parts.is_empty() {
        parts.push(str_lit(&literal));
    }
    parts.join(" + ")
}
