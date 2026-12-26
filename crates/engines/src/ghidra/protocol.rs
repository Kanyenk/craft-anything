//! The NDJSON wire protocol between us and our Ghidra post-script.
//!
//! Every message is one JSON object on one line (`\n`-terminated). A request carries exactly four
//! keys; the token is checked in constant time by the bridge. A response echoes the request id and
//! either an `ok` result or an `error` with a stable code.

use serde::{Deserialize, Serialize};
use serde_json::Value;

/// A request we send to the bridge.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Request {
    pub id: u64,
    pub token: String,
    pub method: String,
    pub params: Value,
}

/// A response from the bridge.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Response {
    pub id: u64,
    pub ok: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub result: Option<Value>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<WireError>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct WireError {
    pub code: String,
    pub message: String,
}

/// Constant-time byte comparison, so a token check leaks nothing through timing.
pub fn ct_eq(a: &[u8], b: &[u8]) -> bool {
    if a.len() != b.len() {
        return false;
    }
    let mut diff: u8 = 0;
    for (x, y) in a.iter().zip(b.iter()) {
        diff |= x ^ y;
    }
    diff == 0
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ct_eq_matches_only_identical() {
        assert!(ct_eq(b"abc", b"abc"));
        assert!(!ct_eq(b"abc", b"abd"));
        assert!(!ct_eq(b"abc", b"ab"));
        assert!(ct_eq(b"", b""));
    }

    #[test]
    fn requests_round_trip() {
        let r = Request { id: 7, token: "tok".into(), method: "ping".into(), params: serde_json::json!({}) };
        let line = serde_json::to_string(&r).unwrap();
        let back: Request = serde_json::from_str(&line).unwrap();
        assert_eq!(back.id, 7);
        assert_eq!(back.method, "ping");
    }
}
