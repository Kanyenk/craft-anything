# Manual check: API credentials in the real system keychain

This check runs the real OS keychain path used by the desktop app for `API_TOKEN` and
`API_COOKIE` on a real Windows computer and a real macOS computer: **save**, **read**, **restart**
(a new process) and **forget**. Automated tests inject a fake backend so they never touch a
person's keychain; this check covers the real `keyring` store (Windows Credential Manager and the
macOS login keychain). It is not part of CI.

The UI journey around this card — REA study preparation, pseudo-C export, the API client export
card, and save, restart/read and forget of both credentials (with a refused forget and its retry)
— is automated by `windows_manual_validation_journey_rea_prep_pseudocode_api_card_and_keychain`
in `crates/ui-egui/tests/smoke.rs`. Run it with:

```sh
cargo test -p craft-anything-ui-egui --test smoke windows_manual_validation_journey
```

If the default GNU toolchain cannot find `dlltool.exe` on Windows, use the MSVC toolchain as in
the Windows details below:

```sh
cargo +stable-x86_64-pc-windows-msvc test -p craft-anything-ui-egui --test smoke windows_manual_validation_journey
```

That test shares an in-memory credential store between two app instances and never touches the
real system keychain. **The real Windows Credential Manager remains verified manually with this
check and `keychain_manual_check`** (and so does the macOS login keychain).

**Linux:** this manual check has not been run on Linux. The Linux build uses the Secret Service
over D-Bus (for example GNOME Keyring or KWallet with a session bus), but no verified Linux
result or credential-inspection steps are recorded here. Treat the real Linux keychain path as
unverified until someone runs the check on a Linux desktop and records a PASS.

The example calls `ApiCredentialStore::system()`, the same store behind the desktop app's
"Stored credentials in your system keychain" card. The card's buttons and error states are
covered by `cargo test -p craft-anything-ui-egui --test smoke api_client` and the journey test
above, both with an injected backend; the optional desktop step below is a live read-only check
of the card.

**Warning:** the check saves and then deletes the `API_TOKEN` and `API_COOKIE` entries of Craft
Anything for the current user. It uses obvious test values (`manual-test-token-123` and
`session=manual-test-cookie-456; theme=dark`), never prints a stored value, and leaves both
entries removed when it passes. If a step fails after `save`, run `forget` before recording the
failure so no test entries stay in the keychain. Do not run `forget` on a computer where you want
to keep real credentials.

## Build once

Run every command from the repository root. Build once, then run the binary directly: a fresh
build on macOS can look like a different program to the keychain and trigger an access prompt.

```sh
cargo build -p craft-anything-platform --example keychain_manual_check
```

In the steps below, `<check>` is `./target/debug/examples/keychain_manual_check` on macOS and
`.\target\debug\examples\keychain_manual_check.exe` on Windows (PowerShell or Command Prompt).

## 1. Save both credentials

```sh
# macOS
./target/debug/examples/keychain_manual_check save
```

```powershell
# Windows
.\target\debug\examples\keychain_manual_check.exe save
```

Expected lines:

```text
API_TOKEN: saved in the system keychain and matches the test value
API_COOKIE: saved in the system keychain and matches the test value
PASS: saved API_TOKEN and API_COOKIE in the real system keychain.
```

If the keychain already holds different API credentials, `save` refuses and asks for `forget`
first; run `<check> forget` only if you accept deleting them, then `save` again. If the keychain
is locked or unavailable, the command exits non-zero with the store's error message; unlock it
and run the step again. If macOS shows an access prompt, answer it; if the command reported `The
system keychain did not answer in time.`, run it again (the store bounds each keychain call to 3
seconds).

## 2. Names and OS credential store

Run `<check> names` to print the service and account names this build uses. For the current
build they are service `ai.storyteller.craft-anything`, with accounts `api-client:token` and
`api-client:cookie`.

**Windows.** Open Credential Manager → Windows Credentials. Under Generic Credentials, two
entries combine each account and the service:

- `api-client:token.ai.storyteller.craft-anything`
- `api-client:cookie.ai.storyteller.craft-anything`

Their user names are `api-client:token` and `api-client:cookie`. The Edit dialog shows the stored
test value. From a terminal, `cmdkey /list` also lists both target names (it shows no password).

**macOS.** Open Keychain Access → login keychain → Passwords (or All Items). There are two
entries named `ai.storyteller.craft-anything`; Keychain Access does not show their accounts in the
list. Confirm the accounts without printing the stored value (exit status 0 means found):

```sh
security find-generic-password -s ai.storyteller.craft-anything -a api-client:token
security find-generic-password -s ai.storyteller.craft-anything -a api-client:cookie
```

Do not add `-w` or `-g` to these commands; they print the stored value.

## 3. Restart and read

Close the terminal window that ran step 1 (and the app, if it is open). Open a new terminal, so
the next command is a new process with no memory of the save, and run `<check> read`.

Expected:

```text
API_TOKEN: saved in the system keychain and matches the test value
API_COOKIE: saved in the system keychain and matches the test value
PASS: read both credentials back from the real system keychain.
```

This passes only if both values persisted in the OS keychain across the restart.

Optional desktop check: restart the app with an API client export open. Its card titled `Stored
credentials in your system keychain` reads the same entries and shows `API_TOKEN: saved in your
system keychain` and `API_COOKIE: saved in your system keychain`.

## 4. Forget both credentials

Run `<check> forget`. Expected:

```text
PASS: forgot API_TOKEN and API_COOKIE; both entries are gone.
```

The example calls `forget_all` and then reads both slots back to confirm they are empty.

## 5. Confirm both entries are gone

- **Windows:** `cmdkey /list` and Credential Manager no longer show either target.
- **macOS:** both `security find-generic-password` commands fail with `could not be found`
  (exit status 44), and Keychain Access no longer shows the entries.
- In a new terminal, run `<check> status` (macOS:
  `./target/debug/examples/keychain_manual_check status`; Windows:
  `.\target\debug\examples\keychain_manual_check.exe status`). It prints `API_TOKEN: not saved`
  and `API_COOKIE: not saved`.
- In the desktop app, the same card shows `API_TOKEN: not saved` and `API_COOKIE: not saved`
  after `Forget stored credentials` or a restart.

Record the result (platform, OS version, commit, PASS/FAIL and any error text, with no real
credential) in the pull request or release validation notes. If a step fails, keep the exact
message; do not record a check as passed that did not run.

## Recorded results

Run on 2026-12-31 from the working tree at base commit `4b5b364` (uncommitted API client
changes). This PASS is for the manual real-keychain check (`keychain_manual_check`, Windows
Credential Manager). The UI journey is automated by the smoke test above with an in-memory
backend, and that test does not replace this manual check.

| Platform | OS | Result |
| --- | --- | --- |
| Windows | Windows 11 Famille, version 10.0.26200.0 | PASS |
| macOS | — | Not run (no macOS host on this PC); unverified |
| Linux | — | Not run (no Linux desktop host on this PC); unverified |

**Windows details.** Built the example with the MSVC toolchain
(`cargo +stable-x86_64-pc-windows-msvc build -p craft-anything-platform --example keychain_manual_check`)
because the default GNU toolchain could not find `dlltool.exe` on this PC. `names` printed service
`ai.storyteller.craft-anything` and accounts `api-client:token` and `api-client:cookie`. `save`
exited 0 with both expected lines and the final PASS line; `cmdkey /list` then listed
`LegacyGeneric:target=api-client:token.ai.storyteller.craft-anything` (user `api-client:token`)
and `LegacyGeneric:target=api-client:cookie.ai.storyteller.craft-anything` (user
`api-client:cookie`). A new process ran `read` and exited 0 with both expected lines and PASS.
`forget` exited 0 with its PASS line. A new process ran `status` and printed `API_TOKEN: not
saved` and `API_COOKIE: not saved`, and `cmdkey /list` showed no `api-client` entries.
