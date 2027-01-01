//! Manual check of the real system keychain for the API client credentials (`API_TOKEN`,
//! `API_COOKIE`). It saves, reads, and forgets obvious test values through the same store the
//! desktop app uses. See `docs/keychain-manual-check.md`. Never run it in CI, and do not run it
//! where real credentials are saved in the app's keychain entries.

use craft_anything_platform::api_credentials::{ApiCredentialStore, CredentialSlot, KEYCHAIN_SERVICE, StoredApiCredentials};

const TOKEN: &str = "manual-test-token-123";
const COOKIE: &str = "session=manual-test-cookie-456; theme=dark";
const USAGE: &str = "usage: keychain_manual_check <save|read|forget|status|names>";

fn verify_saved(stored: &StoredApiCredentials) -> Result<(), String> {
    match stored.token.as_deref() {
        Some(value) if value == TOKEN => println!("API_TOKEN: saved in the system keychain and matches the test value"),
        Some(_) => return Err("API_TOKEN is saved but does not match the test value".into()),
        None => return Err("API_TOKEN is not saved in the system keychain".into()),
    }
    match stored.cookie.as_deref() {
        Some(value) if value == COOKIE => println!("API_COOKIE: saved in the system keychain and matches the test value"),
        Some(_) => return Err("API_COOKIE is saved but does not match the test value".into()),
        None => return Err("API_COOKIE is not saved in the system keychain".into()),
    }
    Ok(())
}

fn run(step: &str) -> Result<(), String> {
    let store = ApiCredentialStore::system();
    match step {
        "names" => {
            println!("service: {KEYCHAIN_SERVICE}");
            println!("API_TOKEN account: {}", CredentialSlot::Token.account());
            println!("API_COOKIE account: {}", CredentialSlot::Cookie.account());
            Ok(())
        }
        "save" => {
            let existing = store.load()?;
            let token_differs = existing.token.as_deref().is_some_and(|value| value != TOKEN);
            let cookie_differs = existing.cookie.as_deref().is_some_and(|value| value != COOKIE);
            if token_differs || cookie_differs {
                return Err("the system keychain already holds different API credentials; run `forget` first if you accept removing them".into());
            }
            store.save(CredentialSlot::Token, TOKEN)?;
            store.save(CredentialSlot::Cookie, COOKIE)?;
            verify_saved(&store.load()?)?;
            println!("PASS: saved API_TOKEN and API_COOKIE in the real system keychain.");
            Ok(())
        }
        "read" => {
            verify_saved(&store.load()?)?;
            println!("PASS: read both credentials back from the real system keychain.");
            Ok(())
        }
        "forget" => {
            store.forget_all()?;
            if store.load()?.is_empty() {
                println!("PASS: forgot API_TOKEN and API_COOKIE; both entries are gone.");
                Ok(())
            } else {
                Err("the system keychain still holds an API credential after forget".into())
            }
        }
        "status" => {
            let stored = store.load()?;
            println!("API_TOKEN: {}", if stored.token.is_some() { "saved" } else { "not saved" });
            println!("API_COOKIE: {}", if stored.cookie.is_some() { "saved" } else { "not saved" });
            Ok(())
        }
        _ => Err(USAGE.into()),
    }
}

fn main() {
    let step = std::env::args().nth(1).unwrap_or_default();
    if let Err(error) = run(&step) {
        eprintln!("{error}");
        std::process::exit(1);
    }
}
