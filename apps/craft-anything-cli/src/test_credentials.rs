//! A traced in-memory credential backend for the built-binary CLI tests.
//!
//! Debug builds accept [`TRACE_ENV`] as a file path and replace the system keychain with a memory
//! store that appends one line per operation to that file, never a credential value. Release
//! builds ignore the variable and always keep the system keychain.

/// The environment variable that selects the traced in-memory store in debug builds.
pub const TRACE_ENV: &str = "CRAFT_ANYTHING_TEST_CREDENTIAL_TRACE";

#[cfg(debug_assertions)]
mod traced {
    use super::TRACE_ENV;
    use craft_anything_platform::api_credentials::{ApiCredentialStore, CredentialBackend, CredentialSlot, StoredApiCredentials};
    use std::io::Write as _;
    use std::path::PathBuf;
    use std::sync::Arc;

    struct TracedMemory {
        store: ApiCredentialStore,
        trace: PathBuf,
    }

    impl TracedMemory {
        fn record(&self, op: &str) -> Result<(), String> {
            let mut file = std::fs::OpenOptions::new()
                .create(true)
                .append(true)
                .open(&self.trace)
                .map_err(|error| format!("the credential trace could not be opened: {error}"))?;
            writeln!(file, "{op}").map_err(|error| format!("the credential trace could not be written: {error}"))
        }
    }

    impl CredentialBackend for TracedMemory {
        fn load(&self) -> Result<StoredApiCredentials, String> {
            self.record("load")?;
            self.store.load()
        }

        fn save(&self, slot: CredentialSlot, value: &str) -> Result<(), String> {
            self.record(match slot {
                CredentialSlot::Token => "save token",
                CredentialSlot::Cookie => "save cookie",
            })?;
            self.store.save(slot, value)
        }

        fn forget_all(&self) -> Result<(), String> {
            self.record("forget all")?;
            self.store.forget_all()
        }
    }

    pub fn from_env() -> Option<ApiCredentialStore> {
        let trace = std::env::var_os(TRACE_ENV).filter(|path| !path.is_empty())?;
        let store = ApiCredentialStore::memory();
        Some(ApiCredentialStore::with_backend(Arc::new(TracedMemory { store, trace: PathBuf::from(trace) })))
    }
}

/// The traced store when [`TRACE_ENV`] is set in a debug build; `None` everywhere else.
pub fn from_env() -> Option<craft_anything_platform::api_credentials::ApiCredentialStore> {
    #[cfg(debug_assertions)]
    {
        traced::from_env()
    }
    #[cfg(not(debug_assertions))]
    {
        None
    }
}
