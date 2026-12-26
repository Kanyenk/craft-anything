//! Shared types for the external Deep-mode engines (Zword and Ghidra).
//!
//! A [`DeepDecompiler`] is a source of decompilation consulted by the native tools when Deep mode
//! is on and an engine is available. Clean-room analysis never touches this. Zword is preferred
//! when installed; Ghidra is the fallback. Both record which engine answered in evidence.

use crate::ghidra::get::MissingDecompiler;
use craft_anything_evidence::{ErrorCode, ToolError};
use serde::Serialize;

/// A function as the deep engine sees it.
#[derive(Debug, Clone, Serialize)]
pub struct DeepFunction {
    pub entry: u64,
    pub name: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub signature: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub pseudocode: Option<String>,
    /// The saved analysis had no function here; the engine made one for this run only.
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub created: bool,
    /// Why the engine said its answer is incomplete (cut off by an output limit, for example),
    /// in plain words. Empty when the engine gave its full answer.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub partial_reasons: Vec<String>,
}

/// A deep (external-engine) source of decompilation, consulted by the native tools when Deep mode
/// is on and an engine is available. Clean-room analysis never touches this.
pub trait DeepDecompiler: Send + Sync {
    /// Engine id recorded in evidence (`zword` or `ghidra`).
    fn engine(&self) -> &'static str;
    fn engine_version(&self) -> Option<String>;
    /// The processor/language the engine was pinned to, when one was forced (a Ghidra language id).
    /// `None` for the usual auto-detected case.
    fn language_id(&self) -> Option<String> {
        None
    }
    /// Where the engine loaded the program (its image base), when it said. Ghidra puts a
    /// position-independent ELF at 0x100000, not at the 0 its program headers give, so its
    /// addresses differ from ours by that much; see [`Rebase`].
    fn image_base(&self) -> Option<u64> {
        None
    }
    /// Decompile the function at `entry` (an address in the engine's own space). `Ok(None)` means
    /// the engine has no better answer. `cancel` is checked while waiting for the engine or its
    /// reply. `waiting` gets a line now and then while it waits (#1714).
    fn decompile(&self, entry: u64, cancel: &dyn Fn() -> bool, waiting: &dyn Fn(&str)) -> Result<Option<DeepFunction>, DeepError>;
    /// List the functions the engine found.
    fn list_functions(&self) -> Result<Vec<DeepFunction>, DeepError>;
}

/// Moves addresses between our built-in engine's view of a program and the Deep engine's, which
/// may have loaded it somewhere else: Ghidra puts a position-independent ELF (lowest segment at 0)
/// at 0x100000. Both sides keep the same offsets from their image base, so moving an address is
/// one subtraction and one addition. An address below the base it's moved from stays as it is.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Rebase {
    ours: u64,
    theirs: u64,
}

impl Rebase {
    /// `ours`: our image base; `theirs`: the engine's, `None` when it didn't say (then no move).
    pub fn new(ours: u64, theirs: Option<u64>) -> Rebase {
        Rebase { ours, theirs: theirs.unwrap_or(ours) }
    }

    /// Our image base.
    pub fn ours(&self) -> u64 {
        self.ours
    }

    /// The engine's image base (ours when it didn't say).
    pub fn theirs(&self) -> u64 {
        self.theirs
    }

    /// Whether both sides use the same addresses.
    pub fn is_identity(&self) -> bool {
        self.ours == self.theirs
    }

    /// Our address as the engine knows it.
    pub fn to_engine(&self, a: u64) -> u64 {
        a.checked_sub(self.ours).and_then(|o| o.checked_add(self.theirs)).unwrap_or(a)
    }

    /// The engine's address as we know it.
    pub fn from_engine(&self, a: u64) -> u64 {
        a.checked_sub(self.theirs).and_then(|o| o.checked_add(self.ours)).unwrap_or(a)
    }
}

/// Why a Deep-engine request failed. The variants Ghidra uses keep their original wording, so
/// their messages and remediation stay the same; Zword reports its own full sentences through
/// [`DeepError::Other`] and the bridge outcomes through [`DeepError::Bridge`].
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum DeepError {
    #[error("could not start Ghidra: {0}")]
    Launch(String),
    /// Ghidra's own preflight refused it before any process started: a Java too old for that
    /// release, a folder set as its Java with none in it, or a release no longer supported. The
    /// person fixes that in Settings, so it must not be remembered for the target.
    #[error("{0}")]
    Preflight(String),
    /// The install has no decompiler program for this computer, so its analysis couldn't lead to
    /// pseudo-code. The person builds it (the message says how), so it must not be remembered for
    /// the target either.
    #[error("{0}")]
    NoDecompiler(MissingDecompiler),
    #[error("Ghidra timed out: {0}")]
    Timeout(String),
    #[error("the Ghidra bridge connection failed: {0}")]
    Connection(String),
    #[error("the Ghidra bridge sent something we couldn't read: {0}")]
    Protocol(String),
    #[error("the bridge rejected the request ({code}): {message}")]
    Bridge { code: String, message: String },
    #[error("cancelled")]
    Cancelled,
    /// Another Deep engine's failure, as a whole sentence (Zword).
    #[error("{0}")]
    Other(String),
}

impl DeepError {
    /// Turn an engine failure into the engine's error contract.
    pub fn into_tool_error(self) -> ToolError {
        match self {
            DeepError::Launch(m) => ToolError::new(ErrorCode::EngineMissing, format!("Ghidra could not start: {m}"))
                .with_remediation("Check the Ghidra install and JDK in Settings → Engines."),
            // The preflight's own message says which Java it needs and where to set one.
            DeepError::Preflight(m) => ToolError::new(ErrorCode::EngineMissing, m),
            DeepError::NoDecompiler(m) => ToolError::new(ErrorCode::EngineMissing, m.to_string()),
            DeepError::Timeout(m) => ToolError::new(ErrorCode::TimedOut, m)
                .with_remediation("Give Ghidra more time with engines.ghidra.startup_timeout_secs, or analyse a smaller target."),
            DeepError::Connection(m) => ToolError::new(ErrorCode::EngineMissing, format!("Lost the Ghidra bridge: {m}")),
            DeepError::Protocol(m) => ToolError::new(ErrorCode::GarbledOutput, format!("Ghidra bridge protocol error: {m}")),
            DeepError::Bridge { code, message } => match code.as_str() {
                "not_found" => ToolError::new(ErrorCode::BadInput, message),
                "unknown_method" => ToolError::new(ErrorCode::FeatureMissing, message),
                "analysis_unfinished" => ToolError::new(ErrorCode::TimedOut, message),
                "decompile_stopped" => ToolError::cancelled(),
                _ => ToolError::new(ErrorCode::ProgramFailed, format!("Ghidra: {message}")),
            },
            DeepError::Cancelled => ToolError::cancelled(),
            DeepError::Other(m) => ToolError::new(ErrorCode::ProgramFailed, m),
        }
    }

    /// The clean sentence for this failure, without the Ghidra bridge wrapper: what a person
    /// reads in a fallback's message. For Ghidra errors this is the same text `Display` gives.
    pub fn message(&self) -> String {
        match self {
            DeepError::Bridge { message, .. } => message.clone(),
            DeepError::Other(m) => m.clone(),
            other => other.to_string(),
        }
    }
}

impl From<DeepError> for ToolError {
    fn from(e: DeepError) -> Self {
        e.into_tool_error()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rebase_moves_addresses_by_the_base_difference() {
        let r = Rebase::new(0, Some(0x100000));
        assert_eq!(r.to_engine(0x401000), 0x501000);
        assert_eq!(r.from_engine(0x501000), 0x401000);
        let high = Rebase::new(0x400000, Some(0x100000));
        assert_eq!(high.to_engine(0x10), 0x10, "an address below our base stays as it is");
        assert_eq!(high.from_engine(0x10), 0x10);
        assert!(Rebase::new(0x400000, None).is_identity());
    }

    #[test]
    fn zword_errors_keep_their_own_sentence() {
        let e = DeepError::Other("Zword timed out: no answer".into());
        assert_eq!(e.message(), "Zword timed out: no answer");
        assert_eq!(e.to_string(), "Zword timed out: no answer");
        let b = DeepError::Bridge { code: "decompile_failed".into(), message: "Zword could not decompile it".into() };
        assert_eq!(b.message(), "Zword could not decompile it");
    }
}
