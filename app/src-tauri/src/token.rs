//! The device token, kept in the system store: the macOS keychain or the Windows Credential Manager.
//! Never written to a file. A demo session (no backend) keeps its token in memory only.

const SERVICE: &str = "ClaudeSwitcher";
const ACCOUNT: &str = "device-token";

fn entry() -> Option<keyring::Entry> {
    keyring::Entry::new(SERVICE, ACCOUNT).ok()
}

pub fn load() -> Option<String> {
    entry()?.get_password().ok().filter(|t| !t.is_empty())
}

pub fn save(token: &str) -> Result<(), String> {
    entry()
        .ok_or_else(|| "no credential store".to_owned())?
        .set_password(token)
        .map_err(|e| e.to_string())
}

/// Forgets a revoked token: the next opening asks for the password again.
pub fn forget() {
    if let Some(e) = entry() {
        let _ = e.delete_credential();
    }
}
