//! Shared schema walk that maps observed JSON shapes to language type names.

use super::naming::type_name;
use serde_json::Value;
use std::collections::BTreeSet;

/// One named field of an object or query model.
pub(super) struct Field {
    pub(super) name: String,
    pub(super) ty: String,
    pub(super) required: bool,
}

/// Language-specific type names over one shared schema walk, so both clients map the same
/// observation to the same shape and the walk lives only once.
pub(super) trait TypeWriter {
    fn taken(&mut self) -> &mut BTreeSet<String>;
    fn any_type(&self) -> &'static str;
    fn empty_object(&self) -> &'static str;
    fn primitive(&self, ty: &str) -> Option<&'static str>;
    fn array_type(&self, inner: String) -> String;
    fn union_type(&self, parts: Vec<String>) -> String;
    /// Language type for a binary part (`format: binary`).
    fn binary_type(&self) -> &'static str;
    fn object_type(&mut self, schema: &Value, hint: &str) -> String;
    /// Record an object model (schema, body, response or query parameters) in the language.
    fn record_object(&mut self, name: &str, fields: &[Field]);

    fn unique_type(&mut self, hint: &str) -> String {
        let base = type_name(hint);
        let mut name = base.clone();
        let mut n = 1u32;
        while !self.taken().insert(name.clone()) {
            n += 1;
            name = format!("{base}_{n}");
        }
        name
    }

    fn ty(&mut self, schema: &Value, hint: &str) -> String {
        if let Some(parts) = schema.get("allOf").and_then(Value::as_array).filter(|parts| !parts.is_empty()) {
            let object_like = parts.iter().all(|part| part.get("properties").is_some() || part.get("type").and_then(Value::as_str) == Some("object"));
            if object_like {
                let mut properties = serde_json::Map::new();
                let mut required: BTreeSet<String> = BTreeSet::new();
                for part in parts {
                    if let Some(props) = part.get("properties").and_then(Value::as_object) {
                        for (key, child) in props {
                            properties.insert(key.clone(), child.clone());
                        }
                    }
                    if let Some(list) = part.get("required").and_then(Value::as_array) {
                        for name in list.iter().filter_map(Value::as_str) {
                            required.insert(name.to_string());
                        }
                    }
                }
                let merged = serde_json::json!({
                    "type": "object",
                    "properties": Value::Object(properties),
                    "required": required.into_iter().collect::<Vec<_>>(),
                });
                return self.object_type(&merged, hint);
            }
            let mut parts_out = Vec::new();
            for (i, part) in parts.iter().enumerate() {
                let t = self.ty(part, &format!("{hint}Part{}", i + 1));
                if !parts_out.contains(&t) {
                    parts_out.push(t);
                }
            }
            if !parts_out.is_empty() {
                return self.union_type(parts_out);
            }
        }
        if let Some(alts) = schema.get("anyOf").or_else(|| schema.get("oneOf")).and_then(Value::as_array) {
            let mut parts = Vec::new();
            for (i, alt) in alts.iter().enumerate() {
                let t = self.ty(alt, &format!("{hint}Option{}", i + 1));
                if !parts.contains(&t) {
                    parts.push(t);
                }
            }
            if !parts.is_empty() {
                return self.union_type(parts);
            }
        }
        let mut tokens: BTreeSet<String> = BTreeSet::new();
        match schema.get("type") {
            Some(Value::String(s)) => {
                tokens.insert(s.clone());
            }
            Some(Value::Array(a)) => {
                for t in a.iter().filter_map(Value::as_str) {
                    tokens.insert(t.to_string());
                }
            }
            _ => {}
        }
        if tokens.is_empty() {
            if schema.get("properties").is_some() {
                tokens.insert("object".into());
            } else {
                return self.any_type().into();
            }
        }
        if tokens.len() == 1 {
            let t = tokens.iter().next().map(String::as_str).unwrap_or("");
            return self.single(schema, hint, t);
        }
        let mut parts = Vec::new();
        for t in &tokens {
            let expr = self.single(schema, hint, t);
            if !parts.contains(&expr) {
                parts.push(expr);
            }
        }
        self.union_type(parts)
    }

    fn single(&mut self, schema: &Value, hint: &str, ty: &str) -> String {
        match ty {
            "array" => {
                let item = match schema.get("items") {
                    Some(item) => self.ty(item, &format!("{hint}Item")),
                    None => self.any_type().to_string(),
                };
                self.array_type(item)
            }
            "object" => self.object_type(schema, hint),
            "string" if is_binary(schema) => self.binary_type().to_string(),
            other => match self.primitive(other) {
                Some(name) => name.to_string(),
                None => self.any_type().to_string(),
            },
        }
    }
}

/// A string schema that carries a file part: `format: binary` or an octet-stream media type.
fn is_binary(schema: &Value) -> bool {
    schema.get("format").and_then(Value::as_str) == Some("binary")
        || schema.get("contentEncoding").and_then(Value::as_str) == Some("binary")
        || schema.get("contentMediaType").and_then(Value::as_str).is_some_and(|m| m.starts_with("application/octet-stream"))
}
