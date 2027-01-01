//! Local secure storage for API client credentials (`API_TOKEN`, `API_COOKIE`): the OS keychain
//! only. Nothing is written to settings, project files or the journal, and there is no fallback
//! file: when the keychain is unavailable the caller gets an error and no secret is stored.

use crate::sync::Mutex;
use std::sync::{Arc, PoisonError};
use std::time::Duration;

/// Service name shared by the app's keychain entries.
pub const KEYCHAIN_SERVICE: &str = "ai.storyteller.craft-anything";
/// The keychain can block (a locked desktop keyring); never wait longer than this.
const KEYCHAIN_TIMEOUT: Duration = Duration::from_secs(3);

/// One of the two stored API client credentials.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CredentialSlot {
    Token,
    Cookie,
}

impl CredentialSlot {
    /// Name of the environment variable the credential replaces.
    pub fn env_name(self) -> &'static str {
        match self {
            CredentialSlot::Token => "API_TOKEN",
            CredentialSlot::Cookie => "API_COOKIE",
        }
    }

    /// Keychain account name, kept apart from AI backend keys in the same service.
    pub fn account(self) -> &'static str {
        match self {
            CredentialSlot::Token => "api-client:token",
            CredentialSlot::Cookie => "api-client:cookie",
        }
    }
}

/// Credentials read from the keychain. Their values never go into logs, results or the journal.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct StoredApiCredentials {
    pub token: Option<String>,
    pub cookie: Option<String>,
}

impl StoredApiCredentials {
    /// Whether neither credential is stored.
    pub fn is_empty(&self) -> bool {
        self.token.is_none() && self.cookie.is_none()
    }
}

/// Where an [`ApiCredentialStore`] keeps its credentials. The app uses the OS keychain; tests
/// and demos can inject a fake backend so they never touch the computer's real keychain.
pub trait CredentialBackend: Send + Sync {
    /// Read both credentials; a missing entry is `None`, an unavailable keychain is an error.
    fn load(&self) -> Result<StoredApiCredentials, String>;
    /// Save one credential that already passed validation and trimming.
    fn save(&self, slot: CredentialSlot, value: &str) -> Result<(), String>;
    /// Remove both credentials; a missing entry counts as removed.
    fn forget_all(&self) -> Result<(), String>;
}

/// A cloneable handle to the credential store.
#[derive(Clone)]
pub struct ApiCredentialStore {
    inner: Arc<dyn CredentialBackend>,
}

struct SystemBackend;

impl CredentialBackend for SystemBackend {
    fn load(&self) -> Result<StoredApiCredentials, String> {
        keychain::load()
    }

    fn save(&self, slot: CredentialSlot, value: &str) -> Result<(), String> {
        keychain::save(slot, value)
    }

    fn forget_all(&self) -> Result<(), String> {
        keychain::forget_all()
    }
}

#[derive(Default)]
struct MemoryBackend {
    slots: Arc<Mutex<[Option<String>; 2]>>,
}

impl CredentialBackend for MemoryBackend {
    fn load(&self) -> Result<StoredApiCredentials, String> {
        let slots = self.slots.lock().unwrap_or_else(PoisonError::into_inner);
        Ok(StoredApiCredentials { token: slots[0].clone(), cookie: slots[1].clone() })
    }

    fn save(&self, slot: CredentialSlot, value: &str) -> Result<(), String> {
        let mut slots = self.slots.lock().unwrap_or_else(PoisonError::into_inner);
        slots[slot as usize] = Some(value.to_string());
        Ok(())
    }

    fn forget_all(&self) -> Result<(), String> {
        let mut slots = self.slots.lock().unwrap_or_else(PoisonError::into_inner);
        *slots = [None, None];
        Ok(())
    }
}

impl std::fmt::Debug for ApiCredentialStore {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("ApiCredentialStore")
    }
}

impl ApiCredentialStore {
    /// The desktop store: the OS keychain only.
    pub fn system() -> Self {
        ApiCredentialStore { inner: Arc::new(SystemBackend) }
    }

    /// An in-memory store for tests and demo sessions.
    pub fn memory() -> Self {
        ApiCredentialStore { inner: Arc::new(MemoryBackend::default()) }
    }

    /// A store over a caller-supplied backend, for tests and demos.
    pub fn with_backend(backend: Arc<dyn CredentialBackend>) -> Self {
        ApiCredentialStore { inner: backend }
    }

    /// Read both credentials. A missing entry is `None`; an unavailable or locked keychain is an
    /// error (never mistaken for "not stored").
    pub fn load(&self) -> Result<StoredApiCredentials, String> {
        self.inner.load()
    }

    /// Save one credential in the keychain. The value is trimmed; an empty value or one with a
    /// line break or NUL byte is refused before anything reaches the keychain.
    pub fn save(&self, slot: CredentialSlot, value: &str) -> Result<(), String> {
        let value = checked_credential(value)?;
        self.inner.save(slot, value)
    }

    /// Remove both credentials. A missing entry counts as removed; an individual keychain failure
    /// is reported after trying the other slot too.
    pub fn forget_all(&self) -> Result<(), String> {
        self.inner.forget_all()
    }
}

/// A credential value that can be stored: non-empty after trimming, with no header-breaking bytes.
fn checked_credential(value: &str) -> Result<&str, String> {
    let value = value.trim();
    if value.is_empty() {
        return Err("The credential is empty.".into());
    }
    if value.bytes().any(|byte| byte == b'\r' || byte == b'\n' || byte == 0) {
        return Err("The credential holds a line break or a control character.".into());
    }
    Ok(value)
}

#[cfg(any(target_os = "linux", target_os = "macos", windows))]
mod keychain {
    use super::{CredentialSlot, KEYCHAIN_SERVICE, KEYCHAIN_TIMEOUT, StoredApiCredentials};
    use std::sync::Arc;
    use std::sync::mpsc;
    use std::time::Duration;

    /// A keyring failure, kept close to `keyring::Error` so tests exercise the same mapping.
    #[derive(Debug, Clone, PartialEq, Eq)]
    enum KeychainError {
        /// The entry does not exist.
        NoEntry,
        /// Opening the keychain entry itself failed.
        Open(String),
        /// The keychain operation failed (locked, denied, platform failure, ...).
        Failed(String),
    }

    impl KeychainError {
        fn detail(&self) -> &str {
            match self {
                KeychainError::NoEntry => "no entry",
                KeychainError::Open(detail) | KeychainError::Failed(detail) => detail,
            }
        }
    }

    /// The native keyring operations of one keychain layer. Production uses the OS keyring; tests
    /// inject a fake so they do not depend on a real keychain.
    trait KeychainBackend: Send + Sync {
        fn read(&self, slot: CredentialSlot) -> Result<String, KeychainError>;
        fn save(&self, slot: CredentialSlot, value: &str) -> Result<(), KeychainError>;
        fn delete(&self, slot: CredentialSlot) -> Result<(), KeychainError>;
    }

    fn map_keyring_error(error: keyring::Error) -> KeychainError {
        match error {
            keyring::Error::NoEntry => KeychainError::NoEntry,
            other => KeychainError::Failed(other.to_string()),
        }
    }

    fn entry(slot: CredentialSlot) -> Result<keyring::Entry, KeychainError> {
        keyring::Entry::new(KEYCHAIN_SERVICE, slot.account()).map_err(|error| KeychainError::Open(error.to_string()))
    }

    struct SystemKeyring;

    impl KeychainBackend for SystemKeyring {
        fn read(&self, slot: CredentialSlot) -> Result<String, KeychainError> {
            entry(slot)?.get_password().map_err(map_keyring_error)
        }

        fn save(&self, slot: CredentialSlot, value: &str) -> Result<(), KeychainError> {
            entry(slot)?.set_password(value).map_err(map_keyring_error)
        }

        fn delete(&self, slot: CredentialSlot) -> Result<(), KeychainError> {
            entry(slot)?.delete_credential().map_err(map_keyring_error)
        }
    }

    /// Run one keychain operation on a helper thread with a deadline, so a locked keyring never
    /// blocks a worker forever.
    fn bounded<T: Send + 'static>(timeout: Duration, f: impl FnOnce() -> Result<T, String> + Send + 'static) -> Result<T, String> {
        let (tx, rx) = mpsc::channel();
        std::thread::Builder::new()
            .name("api-credentials".into())
            .spawn(move || {
                let _ = tx.send(f());
            })
            .map_err(|error| format!("Could not start the keychain worker: {error}"))?;
        match rx.recv_timeout(timeout) {
            Ok(result) => result,
            Err(_) => Err("The system keychain did not answer in time.".into()),
        }
    }

    fn error_text(error: KeychainError, action: &str) -> String {
        match error {
            KeychainError::Open(detail) => format!("The system keychain could not be opened ({detail})."),
            other => format!("The system keychain could not {action} ({}).", other.detail()),
        }
    }

    fn read_slot(backend: &dyn KeychainBackend, slot: CredentialSlot) -> Result<Option<String>, String> {
        match backend.read(slot) {
            Ok(value) => Ok(Some(value)),
            Err(KeychainError::NoEntry) => Ok(None),
            Err(error) => Err(error_text(error, "be read")),
        }
    }

    /// The keychain layer over its injectable backend and deadline.
    struct Keychain {
        backend: Arc<dyn KeychainBackend>,
        timeout: Duration,
    }

    impl Keychain {
        fn system() -> Self {
            Keychain { backend: Arc::new(SystemKeyring), timeout: KEYCHAIN_TIMEOUT }
        }

        #[cfg(test)]
        fn with_keychain_backend(backend: Arc<dyn KeychainBackend>, timeout: Duration) -> Self {
            Keychain { backend, timeout }
        }

        fn load(&self) -> Result<StoredApiCredentials, String> {
            let backend = Arc::clone(&self.backend);
            bounded(self.timeout, move || {
                let token = read_slot(backend.as_ref(), CredentialSlot::Token)?;
                let cookie = read_slot(backend.as_ref(), CredentialSlot::Cookie)?;
                Ok(StoredApiCredentials { token, cookie })
            })
        }

        fn save(&self, slot: CredentialSlot, value: &str) -> Result<(), String> {
            let backend = Arc::clone(&self.backend);
            let value = value.to_string();
            bounded(self.timeout, move || backend.save(slot, &value).map_err(|error| error_text(error, "save the credential")))
        }

        fn forget_all(&self) -> Result<(), String> {
            let backend = Arc::clone(&self.backend);
            bounded(self.timeout, move || {
                let mut first_error = None;
                for slot in [CredentialSlot::Token, CredentialSlot::Cookie] {
                    match backend.delete(slot) {
                        Ok(()) | Err(KeychainError::NoEntry) => {}
                        Err(error) if first_error.is_none() => first_error = Some(error_text(error, "forget the credential")),
                        Err(_) => {}
                    }
                }
                first_error.map_or(Ok(()), Err)
            })
        }
    }

    pub fn load() -> Result<StoredApiCredentials, String> {
        Keychain::system().load()
    }

    pub fn save(slot: CredentialSlot, value: &str) -> Result<(), String> {
        Keychain::system().save(slot, value)
    }

    pub fn forget_all() -> Result<(), String> {
        Keychain::system().forget_all()
    }

    #[cfg(test)]
    mod tests {
        use super::*;
        use crate::sync::Mutex;
        use std::sync::PoisonError;
        use std::sync::mpsc::{self, Receiver, Sender};
        use std::time::Instant;

        #[derive(Debug, Clone, Copy, PartialEq, Eq)]
        enum Op {
            Read,
            Save,
            Delete,
        }

        #[derive(Default)]
        struct FakeState {
            entries: [Option<String>; 2],
            calls: Vec<(Op, CredentialSlot)>,
            failures: Vec<(Op, CredentialSlot, KeychainError)>,
        }

        #[derive(Default)]
        struct FakeKeychain {
            state: Mutex<FakeState>,
        }

        impl FakeKeychain {
            fn new() -> Self {
                FakeKeychain::default()
            }

            fn with_entries(token: Option<&str>, cookie: Option<&str>) -> Self {
                let backend = Self::new();
                {
                    let mut state = backend.state.lock().unwrap_or_else(PoisonError::into_inner);
                    state.entries[0] = token.map(str::to_string);
                    state.entries[1] = cookie.map(str::to_string);
                }
                backend
            }

            fn fail(&self, op: Op, slot: CredentialSlot, error: KeychainError) {
                self.state.lock().unwrap_or_else(PoisonError::into_inner).failures.push((op, slot, error));
            }

            fn clear_failures(&self) {
                self.state.lock().unwrap_or_else(PoisonError::into_inner).failures.clear();
            }

            fn calls(&self) -> Vec<(Op, CredentialSlot)> {
                self.state.lock().unwrap_or_else(PoisonError::into_inner).calls.clone()
            }
        }

        impl KeychainBackend for FakeKeychain {
            fn read(&self, slot: CredentialSlot) -> Result<String, KeychainError> {
                let mut state = self.state.lock().unwrap_or_else(PoisonError::into_inner);
                state.calls.push((Op::Read, slot));
                if let Some(error) = state.failures.iter().find(|(op, s, _)| *op == Op::Read && *s == slot) {
                    return Err(error.2.clone());
                }
                state.entries[slot as usize].clone().ok_or(KeychainError::NoEntry)
            }

            fn save(&self, slot: CredentialSlot, value: &str) -> Result<(), KeychainError> {
                let mut state = self.state.lock().unwrap_or_else(PoisonError::into_inner);
                state.calls.push((Op::Save, slot));
                if let Some(error) = state.failures.iter().find(|(op, s, _)| *op == Op::Save && *s == slot) {
                    return Err(error.2.clone());
                }
                state.entries[slot as usize] = Some(value.to_string());
                Ok(())
            }

            fn delete(&self, slot: CredentialSlot) -> Result<(), KeychainError> {
                let mut state = self.state.lock().unwrap_or_else(PoisonError::into_inner);
                state.calls.push((Op::Delete, slot));
                if let Some(error) = state.failures.iter().find(|(op, s, _)| *op == Op::Delete && *s == slot) {
                    return Err(error.2.clone());
                }
                match state.entries[slot as usize].take() {
                    Some(_) => Ok(()),
                    None => Err(KeychainError::NoEntry),
                }
            }
        }

        fn keychain(backend: &Arc<FakeKeychain>) -> Keychain {
            Keychain::with_keychain_backend(Arc::clone(backend) as Arc<dyn KeychainBackend>, Duration::from_secs(2))
        }

        #[test]
        fn native_keychain_reads_missing_entries_and_saves_both_slots() {
            let backend = Arc::new(FakeKeychain::new());
            let keychain = keychain(&backend);
            assert!(keychain.load().unwrap().is_empty(), "missing entries are not errors");
            keychain.save(CredentialSlot::Token, "tok-123").unwrap();
            keychain.save(CredentialSlot::Cookie, "session=abc; theme=dark").unwrap();
            let stored = keychain.load().unwrap();
            assert_eq!(stored.token.as_deref(), Some("tok-123"));
            assert_eq!(stored.cookie.as_deref(), Some("session=abc; theme=dark"));
            assert_eq!(
                backend.calls(),
                vec![
                    (Op::Read, CredentialSlot::Token),
                    (Op::Read, CredentialSlot::Cookie),
                    (Op::Save, CredentialSlot::Token),
                    (Op::Save, CredentialSlot::Cookie),
                    (Op::Read, CredentialSlot::Token),
                    (Op::Read, CredentialSlot::Cookie),
                ]
            );
        }

        #[test]
        fn native_keychain_forgets_both_slots_and_accepts_missing_entries() {
            let backend = Arc::new(FakeKeychain::with_entries(Some("tok"), Some("cookie")));
            let keychain = keychain(&backend);
            keychain.forget_all().unwrap();
            assert!(keychain.load().unwrap().is_empty(), "both entries are removed");
            keychain.forget_all().unwrap();
            let calls = backend.calls();
            assert_eq!(&calls[..2], &[(Op::Delete, CredentialSlot::Token), (Op::Delete, CredentialSlot::Cookie)]);
            assert_eq!(&calls[calls.len() - 2..], &[(Op::Delete, CredentialSlot::Token), (Op::Delete, CredentialSlot::Cookie)]);
            assert!(keychain.load().unwrap().is_empty(), "forgetting missing entries is not an error");
        }

        #[test]
        fn native_keychain_reports_read_save_and_delete_errors() {
            let backend = Arc::new(FakeKeychain::with_entries(Some("tok"), Some("cookie")));
            let keychain = keychain(&backend);

            backend.fail(Op::Read, CredentialSlot::Token, KeychainError::Failed("locked".into()));
            let error = keychain.load().unwrap_err();
            assert!(error.contains("could not be read (locked)"), "{error}");
            assert_eq!(backend.calls(), vec![(Op::Read, CredentialSlot::Token)], "a failed read stops the load");
            backend.clear_failures();

            backend.fail(Op::Read, CredentialSlot::Cookie, KeychainError::Open("denied".into()));
            let error = keychain.load().unwrap_err();
            assert!(error.contains("could not be opened (denied)"), "{error}");
            backend.clear_failures();

            backend.fail(Op::Save, CredentialSlot::Token, KeychainError::Failed("disk full".into()));
            let error = keychain.save(CredentialSlot::Token, "new-token").unwrap_err();
            assert!(error.contains("could not save the credential (disk full)"), "{error}");
            assert_eq!(keychain.load().unwrap().token.as_deref(), Some("tok"), "a failed save leaves the old value");
            backend.clear_failures();

            backend.fail(Op::Delete, CredentialSlot::Token, KeychainError::Failed("still locked".into()));
            let error = keychain.forget_all().unwrap_err();
            assert!(error.contains("could not forget the credential (still locked)"), "{error}");
            let calls = backend.calls();
            assert!(
                calls.contains(&(Op::Delete, CredentialSlot::Token)) && calls.contains(&(Op::Delete, CredentialSlot::Cookie)),
                "forget still tries the other slot after one fails"
            );
            let stored = keychain.load().unwrap();
            assert_eq!(stored.token.as_deref(), Some("tok"), "the slot that failed is still there");
            assert_eq!(stored.cookie, None, "the other slot was removed");
        }

        struct Gate {
            entered: Mutex<Sender<()>>,
            rx: Mutex<Receiver<()>>,
        }

        struct BlockingKeychain {
            gate: Arc<Gate>,
        }

        impl BlockingKeychain {
            fn block(&self) {
                let entered = self.gate.entered.lock().unwrap_or_else(PoisonError::into_inner);
                let _ = entered.send(());
                drop(entered);
                let rx = self.gate.rx.lock().unwrap_or_else(PoisonError::into_inner);
                let _ = rx.recv();
            }
        }

        impl KeychainBackend for BlockingKeychain {
            fn read(&self, _slot: CredentialSlot) -> Result<String, KeychainError> {
                self.block();
                Err(KeychainError::NoEntry)
            }

            fn save(&self, _slot: CredentialSlot, _value: &str) -> Result<(), KeychainError> {
                self.block();
                Err(KeychainError::Failed("not used".into()))
            }

            fn delete(&self, _slot: CredentialSlot) -> Result<(), KeychainError> {
                self.block();
                Err(KeychainError::Failed("not used".into()))
            }
        }

        #[test]
        fn native_keychain_times_out_when_the_backend_blocks() {
            for op in ["load", "save", "forget"] {
                let (entered, entered_rx): (Sender<()>, Receiver<()>) = mpsc::channel();
                let (release, blocked): (Sender<()>, Receiver<()>) = mpsc::channel();
                let backend: Arc<dyn KeychainBackend> =
                    Arc::new(BlockingKeychain { gate: Arc::new(Gate { entered: Mutex::new(entered), rx: Mutex::new(blocked) }) });
                let keychain = Keychain::with_keychain_backend(backend, Duration::from_millis(60));
                let (result_tx, result_rx) = mpsc::channel();
                std::thread::spawn(move || {
                    let result = match op {
                        "load" => keychain.load().map(|_| ()),
                        "save" => keychain.save(CredentialSlot::Token, "tok"),
                        _ => keychain.forget_all(),
                    };
                    let _ = result_tx.send(result);
                });
                assert!(entered_rx.recv_timeout(Duration::from_secs(2)).is_ok(), "{op} reached the blocked backend");
                let started = Instant::now();
                let error = result_rx.recv_timeout(Duration::from_secs(2)).expect("the bounded operation returns").unwrap_err();
                assert!(error.contains("did not answer in time"), "{op}: {error}");
                assert!(started.elapsed() < Duration::from_secs(2), "{op}: the deadline bounds the wait");
                let _ = release.send(());
            }
        }
    }
}

#[cfg(not(any(target_os = "linux", target_os = "macos", windows)))]
mod keychain {
    use super::{CredentialSlot, StoredApiCredentials};

    const UNAVAILABLE: &str = "The system keychain is not available on this computer.";

    pub fn load() -> Result<StoredApiCredentials, String> {
        Err(UNAVAILABLE.into())
    }

    pub fn save(_: CredentialSlot, _: &str) -> Result<(), String> {
        Err(UNAVAILABLE.into())
    }

    pub fn forget_all() -> Result<(), String> {
        Err(UNAVAILABLE.into())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_memory_store_keeps_saves_loads_and_forgets_without_a_keychain() {
        let store = ApiCredentialStore::memory();
        assert!(store.load().unwrap().is_empty());
        store.save(CredentialSlot::Token, "  tok-123  ").unwrap();
        assert_eq!(store.load().unwrap(), StoredApiCredentials { token: Some("tok-123".into()), cookie: None });
        store.save(CredentialSlot::Cookie, "session=abc; theme=dark").unwrap();
        let both = store.load().unwrap();
        assert_eq!(both.token.as_deref(), Some("tok-123"));
        assert_eq!(both.cookie.as_deref(), Some("session=abc; theme=dark"));
        store.save(CredentialSlot::Token, "tok-next").unwrap();
        assert_eq!(store.load().unwrap().token.as_deref(), Some("tok-next"));
        store.forget_all().unwrap();
        assert!(store.load().unwrap().is_empty());
        store.forget_all().unwrap();
    }

    #[test]
    fn empty_and_header_breaking_values_are_refused_before_storage() {
        let store = ApiCredentialStore::memory();
        for bad in ["", "   ", "tok\r\nX: y", "cookie\nnext", "tok\0"] {
            assert!(store.save(CredentialSlot::Token, bad).is_err(), "{bad:?}");
        }
        assert!(store.load().unwrap().is_empty());
    }

    #[test]
    fn environment_names_match_the_client_variables() {
        assert_eq!(CredentialSlot::Token.env_name(), "API_TOKEN");
        assert_eq!(CredentialSlot::Cookie.env_name(), "API_COOKIE");
    }
}
