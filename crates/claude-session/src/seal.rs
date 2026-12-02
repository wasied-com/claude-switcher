//! Encryption at rest of the vault copies.
//!
//! A [`Sealer`] turns a plaintext into an opaque blob and back. Three
//! implementations:
//! - [`AesGcmSealer`] (AES-256-GCM) over any [`KeyStore`]: on macOS the key is
//!   random and lives in the keychain (service `ClaudeSwitcher`);
//! - `DpapiSealer` (Windows only): `CryptProtectData`, user scope;
//! - [`AesGcmSealer`] over [`MemoryKeyStore`]: for tests.

use std::sync::Mutex;

use aes_gcm::{Aes256Gcm, KeyInit, Nonce, aead::Aead, aead::Payload};

use crate::error::{Result, SessionError};

/// Keychain service name of the vault key (macOS).
pub const KEYCHAIN_SERVICE: &str = "ClaudeSwitcher";
/// Keychain account name of the vault key (macOS).
pub const KEYCHAIN_ACCOUNT: &str = "vault-key";

/// Encrypts and decrypts vault blobs. `aad` is bound to the blob (the account
/// uuid): a blob copied under another name does not open.
pub trait Sealer: Send + Sync {
    fn seal(&self, plain: &[u8], aad: &[u8]) -> Result<Vec<u8>>;
    fn open(&self, sealed: &[u8], aad: &[u8]) -> Result<Vec<u8>>;
}

/// Where the AES key is kept.
pub trait KeyStore: Send + Sync {
    /// The key, or `None` when none exists yet.
    fn load(&self) -> Result<Option<Vec<u8>>>;
    /// Stores a freshly generated key.
    fn store(&self, key: &[u8]) -> Result<()>;
}

/// A key store in memory (tests, or a caller that manages the key itself).
#[derive(Default)]
pub struct MemoryKeyStore {
    key: Mutex<Option<Vec<u8>>>,
}

impl MemoryKeyStore {
    pub fn new() -> MemoryKeyStore {
        MemoryKeyStore::default()
    }
}

impl KeyStore for MemoryKeyStore {
    fn load(&self) -> Result<Option<Vec<u8>>> {
        Ok(self.key.lock().expect("key lock").clone())
    }
    fn store(&self, key: &[u8]) -> Result<()> {
        *self.key.lock().expect("key lock") = Some(key.to_vec());
        Ok(())
    }
}

const BLOB_VERSION: u8 = 1;
const NONCE_LEN: usize = 12;
const KEY_LEN: usize = 32;

/// AES-256-GCM with a random key kept in a [`KeyStore`]. Blob layout:
/// `version(1) | nonce(12) | ciphertext+tag`.
pub struct AesGcmSealer<K: KeyStore> {
    store: K,
    // The key is generated lazily, on the first seal.
    cached: Mutex<Option<Vec<u8>>>,
}

impl<K: KeyStore> AesGcmSealer<K> {
    pub fn new(store: K) -> AesGcmSealer<K> {
        AesGcmSealer {
            store,
            cached: Mutex::new(None),
        }
    }

    fn key(&self, create: bool) -> Result<Vec<u8>> {
        let mut cached = self.cached.lock().expect("key cache lock");
        if let Some(k) = cached.as_ref() {
            return Ok(k.clone());
        }
        let key = match self.store.load()? {
            Some(k) if k.len() == KEY_LEN => k,
            Some(_) => return Err(SessionError::Seal("stored key has a wrong length".into())),
            None if create => {
                let mut k = vec![0u8; KEY_LEN];
                getrandom::fill(&mut k).map_err(|e| SessionError::Seal(e.to_string()))?;
                self.store.store(&k)?;
                k
            }
            None => return Err(SessionError::Seal("encryption key not found".into())),
        };
        *cached = Some(key.clone());
        Ok(key)
    }

    fn cipher(&self, create: bool) -> Result<Aes256Gcm> {
        Aes256Gcm::new_from_slice(&self.key(create)?)
            .map_err(|_| SessionError::Seal("invalid key length".into()))
    }
}

impl<K: KeyStore> Sealer for AesGcmSealer<K> {
    fn seal(&self, plain: &[u8], aad: &[u8]) -> Result<Vec<u8>> {
        let cipher = self.cipher(true)?;
        let mut nonce = [0u8; NONCE_LEN];
        getrandom::fill(&mut nonce).map_err(|e| SessionError::Seal(e.to_string()))?;
        let ct = cipher
            .encrypt(&Nonce::from(nonce), Payload { msg: plain, aad })
            .map_err(|_| SessionError::Seal("AES-GCM encryption failed".into()))?;
        let mut out = Vec::with_capacity(1 + NONCE_LEN + ct.len());
        out.push(BLOB_VERSION);
        out.extend_from_slice(&nonce);
        out.extend_from_slice(&ct);
        Ok(out)
    }

    fn open(&self, sealed: &[u8], aad: &[u8]) -> Result<Vec<u8>> {
        if sealed.len() < 1 + NONCE_LEN + 16 || sealed[0] != BLOB_VERSION {
            return Err(SessionError::CorruptSnapshot("unknown blob format".into()));
        }
        let cipher = self.cipher(false)?;
        let mut nonce = [0u8; NONCE_LEN];
        nonce.copy_from_slice(&sealed[1..1 + NONCE_LEN]);
        cipher
            .decrypt(
                &Nonce::from(nonce),
                Payload {
                    msg: &sealed[1 + NONCE_LEN..],
                    aad,
                },
            )
            .map_err(|_| {
                SessionError::CorruptSnapshot(
                    "decryption failed (wrong key or damaged file)".into(),
                )
            })
    }
}

/// The macOS keychain as a key store (service `ClaudeSwitcher` by default).
#[cfg(target_os = "macos")]
pub struct KeychainKeyStore {
    service: String,
    account: String,
}

#[cfg(target_os = "macos")]
impl Default for KeychainKeyStore {
    fn default() -> Self {
        KeychainKeyStore::with_names(KEYCHAIN_SERVICE, KEYCHAIN_ACCOUNT)
    }
}

#[cfg(target_os = "macos")]
impl KeychainKeyStore {
    /// A store under other keychain names (tests).
    pub fn with_names(service: &str, account: &str) -> KeychainKeyStore {
        KeychainKeyStore {
            service: service.to_string(),
            account: account.to_string(),
        }
    }

    /// Deletes the stored key (tests, uninstall). `Ok` when there is none.
    pub fn delete(&self) -> Result<()> {
        match security_framework::passwords::delete_generic_password(&self.service, &self.account) {
            Ok(()) => Ok(()),
            Err(e) if e.code() == -25300 => Ok(()),
            Err(e) => Err(SessionError::Seal(format!("keychain delete: {e}"))),
        }
    }
}

#[cfg(target_os = "macos")]
impl KeyStore for KeychainKeyStore {
    fn load(&self) -> Result<Option<Vec<u8>>> {
        use security_framework::passwords::{PasswordOptions, generic_password};
        const ERR_SEC_ITEM_NOT_FOUND: i32 = -25300;
        match generic_password(PasswordOptions::new_generic_password(
            &self.service,
            &self.account,
        )) {
            Ok(k) => Ok(Some(k)),
            Err(e) if e.code() == ERR_SEC_ITEM_NOT_FOUND => Ok(None),
            Err(e) => Err(SessionError::Seal(format!("keychain read: {e}"))),
        }
    }

    fn store(&self, key: &[u8]) -> Result<()> {
        security_framework::passwords::set_generic_password(&self.service, &self.account, key)
            .map_err(|e| SessionError::Seal(format!("keychain write: {e}")))
    }
}

/// Windows DPAPI (`CryptProtectData`, current-user scope). `aad` is the
/// optional entropy, so a blob does not open under another name.
#[cfg(windows)]
pub struct DpapiSealer;

#[cfg(windows)]
impl Sealer for DpapiSealer {
    fn seal(&self, plain: &[u8], aad: &[u8]) -> Result<Vec<u8>> {
        dpapi::protect(plain, aad)
    }
    fn open(&self, sealed: &[u8], aad: &[u8]) -> Result<Vec<u8>> {
        dpapi::unprotect(sealed, aad)
    }
}

#[cfg(windows)]
mod dpapi {
    use std::ffi::c_void;

    use windows_sys::Win32::Foundation::LocalFree;
    use windows_sys::Win32::Security::Cryptography::{
        CRYPT_INTEGER_BLOB, CRYPTPROTECT_UI_FORBIDDEN, CryptProtectData, CryptUnprotectData,
    };

    use crate::error::{Result, SessionError};

    fn blob(data: &[u8]) -> CRYPT_INTEGER_BLOB {
        CRYPT_INTEGER_BLOB {
            cbData: data.len() as u32,
            pbData: data.as_ptr() as *mut u8,
        }
    }

    fn take(out: CRYPT_INTEGER_BLOB) -> Vec<u8> {
        // SAFETY: on success DPAPI returns a LocalAlloc'd buffer of `cbData` bytes.
        let v = unsafe { std::slice::from_raw_parts(out.pbData, out.cbData as usize) }.to_vec();
        // SAFETY: the buffer was allocated by DPAPI with LocalAlloc.
        unsafe { LocalFree(out.pbData as *mut c_void) };
        v
    }

    pub fn protect(plain: &[u8], entropy: &[u8]) -> Result<Vec<u8>> {
        let input = blob(plain);
        let ent = blob(entropy);
        let mut out = CRYPT_INTEGER_BLOB {
            cbData: 0,
            pbData: std::ptr::null_mut(),
        };
        // SAFETY: all pointers are valid for the call; `out` is filled by DPAPI.
        let ok = unsafe {
            CryptProtectData(
                &input,
                std::ptr::null(),
                &ent,
                std::ptr::null(),
                std::ptr::null(),
                CRYPTPROTECT_UI_FORBIDDEN,
                &mut out,
            )
        };
        if ok == 0 {
            return Err(SessionError::Seal(format!(
                "CryptProtectData failed ({})",
                std::io::Error::last_os_error()
            )));
        }
        Ok(take(out))
    }

    pub fn unprotect(sealed: &[u8], entropy: &[u8]) -> Result<Vec<u8>> {
        let input = blob(sealed);
        let ent = blob(entropy);
        let mut out = CRYPT_INTEGER_BLOB {
            cbData: 0,
            pbData: std::ptr::null_mut(),
        };
        // SAFETY: as in `protect`.
        let ok = unsafe {
            CryptUnprotectData(
                &input,
                std::ptr::null_mut(),
                &ent,
                std::ptr::null(),
                std::ptr::null(),
                CRYPTPROTECT_UI_FORBIDDEN,
                &mut out,
            )
        };
        if ok == 0 {
            return Err(SessionError::CorruptSnapshot(format!(
                "CryptUnprotectData failed ({})",
                std::io::Error::last_os_error()
            )));
        }
        Ok(take(out))
    }
}

/// The platform sealer: DPAPI on Windows, keychain-backed AES-256-GCM on macOS.
pub fn platform_sealer() -> Result<Box<dyn Sealer>> {
    #[cfg(windows)]
    {
        Ok(Box::new(DpapiSealer))
    }
    #[cfg(target_os = "macos")]
    {
        Ok(Box::new(AesGcmSealer::new(KeychainKeyStore::default())))
    }
    #[cfg(not(any(windows, target_os = "macos")))]
    {
        Err(SessionError::UnsupportedPlatform)
    }
}

#[cfg(all(test, target_os = "macos"))]
mod keychain_tests {
    use super::*;

    /// Touches the real login keychain under a throwaway service name; run by hand
    /// (`cargo test -- --ignored keychain`), it may show a keychain prompt on a locked session.
    #[test]
    #[ignore = "uses the login keychain"]
    fn keychain_roundtrip_under_a_throwaway_service() {
        let store = KeychainKeyStore::with_names("ClaudeSwitcherTest", "vault-key-test");
        store.delete().unwrap();
        assert!(
            store.load().unwrap().is_none(),
            "absent key must read as None"
        );
        let sealer = AesGcmSealer::new(KeychainKeyStore::with_names(
            "ClaudeSwitcherTest",
            "vault-key-test",
        ));
        let blob = sealer.seal(b"secret", b"aad").unwrap();
        // a second sealer (fresh cache) reads the same key back from the keychain
        let again = AesGcmSealer::new(KeychainKeyStore::with_names(
            "ClaudeSwitcherTest",
            "vault-key-test",
        ));
        assert_eq!(again.open(&blob, b"aad").unwrap(), b"secret");
        store.delete().unwrap();
        assert!(store.load().unwrap().is_none());
    }
}
