//! Where the key lives: the operating system's secret store (the Keychain on
//! macOS, the Credential Manager on Windows). Never a file, never the
//! settings.
use std::fmt;

use super::key::ApiKey;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SecretStoreKind {
    InMemory,
    OsKeychain,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum SecretError {
    NotAKey,
    /// The detail is the store's plain name ("the Keychain"); never a key and
    /// never an error code, which goes to the debug log instead.
    Unavailable(String),
}

impl fmt::Display for SecretError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::NotAKey => f.write_str("That doesn't look like a key"),
            Self::Unavailable(detail) => write!(f, "Couldn't reach {detail}"),
        }
    }
}

pub trait SecretStore: Send + Sync + fmt::Debug {
    fn save(&self, key: &ApiKey) -> Result<(), SecretError>;
    fn load(&self) -> Result<Option<ApiKey>, SecretError>;
    /// Removing a missing item is not an error.
    fn remove(&self) -> Result<(), SecretError>;
    fn kind(&self) -> SecretStoreKind;
}

#[cfg(any(test, feature = "demo-fixtures"))]
pub struct MemorySecretStore {
    key: std::sync::Mutex<Option<ApiKey>>,
}

#[cfg(any(test, feature = "demo-fixtures"))]
impl MemorySecretStore {
    pub fn new() -> Self {
        Self {
            key: std::sync::Mutex::new(None),
        }
    }

    pub fn with_key(key: ApiKey) -> Self {
        Self {
            key: std::sync::Mutex::new(Some(key)),
        }
    }

    fn slot(&self) -> std::sync::MutexGuard<'_, Option<ApiKey>> {
        self.key.lock().unwrap_or_else(|e| e.into_inner())
    }
}

#[cfg(any(test, feature = "demo-fixtures"))]
impl Default for MemorySecretStore {
    fn default() -> Self {
        Self::new()
    }
}

#[cfg(any(test, feature = "demo-fixtures"))]
impl fmt::Debug for MemorySecretStore {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let state = if self.slot().is_some() {
            "<redacted>"
        } else {
            "none"
        };
        write!(f, "MemorySecretStore {{ key: {state} }}")
    }
}

#[cfg(any(test, feature = "demo-fixtures"))]
impl SecretStore for MemorySecretStore {
    fn save(&self, key: &ApiKey) -> Result<(), SecretError> {
        if !super::service::looks_like_key(key.expose_secret()) {
            return Err(SecretError::NotAKey);
        }
        *self.slot() = Some(key.clone());
        Ok(())
    }

    fn load(&self) -> Result<Option<ApiKey>, SecretError> {
        Ok(self.slot().clone())
    }

    fn remove(&self) -> Result<(), SecretError> {
        *self.slot() = None;
        Ok(())
    }

    fn kind(&self) -> SecretStoreKind {
        SecretStoreKind::InMemory
    }
}

#[cfg(target_os = "macos")]
const SERVICE: &str = "io.zbase.zbase";
#[cfg(target_os = "macos")]
const ACCOUNT: &str = "catch-up-summary-key";
#[cfg(target_os = "macos")]
const ERR_SEC_ITEM_NOT_FOUND: i32 = -25300;

#[cfg(target_os = "macos")]
#[derive(Debug)]
pub struct KeychainStore;

#[cfg(target_os = "macos")]
fn keychain_error(error: security_framework::base::Error) -> SecretError {
    tracing::debug!(code = error.code(), "catch_up.keychain.error");
    SecretError::Unavailable("the Keychain".into())
}

#[cfg(target_os = "macos")]
impl SecretStore for KeychainStore {
    fn save(&self, key: &ApiKey) -> Result<(), SecretError> {
        use security_framework::passwords::set_generic_password;
        set_generic_password(SERVICE, ACCOUNT, key.expose_secret().as_bytes())
            .map_err(keychain_error)
    }

    fn load(&self) -> Result<Option<ApiKey>, SecretError> {
        use security_framework::passwords::get_generic_password;
        match get_generic_password(SERVICE, ACCOUNT) {
            Ok(bytes) => Ok(String::from_utf8(bytes).ok().map(ApiKey::new)),
            Err(error) if error.code() == ERR_SEC_ITEM_NOT_FOUND => Ok(None),
            Err(error) => Err(keychain_error(error)),
        }
    }

    fn remove(&self) -> Result<(), SecretError> {
        use security_framework::passwords::delete_generic_password;
        match delete_generic_password(SERVICE, ACCOUNT) {
            Ok(()) => Ok(()),
            Err(error) if error.code() == ERR_SEC_ITEM_NOT_FOUND => Ok(()),
            Err(error) => Err(keychain_error(error)),
        }
    }

    fn kind(&self) -> SecretStoreKind {
        SecretStoreKind::OsKeychain
    }
}

// First compiled by the project's Windows CI job; it cannot be built on macOS.
#[cfg(windows)]
#[derive(Debug)]
pub struct CredentialManagerStore;

#[cfg(windows)]
mod windows_store {
    use windows::Win32::Foundation::ERROR_NOT_FOUND;
    use windows::Win32::Security::Credentials::{
        CRED_FLAGS, CRED_PERSIST_LOCAL_MACHINE, CRED_TYPE_GENERIC, CREDENTIALW, CredDeleteW,
        CredFree, CredReadW, CredWriteW,
    };
    use windows::core::{HRESULT, PCWSTR, PWSTR};

    use super::*;

    const TARGET: &str = "io.zbase.zbase/catch-up-summary-key";

    fn target_wide() -> Vec<u16> {
        TARGET.encode_utf16().chain(std::iter::once(0)).collect()
    }

    fn not_found(error: &windows::core::Error) -> bool {
        error.code() == HRESULT::from_win32(ERROR_NOT_FOUND.0)
    }

    fn failure(error: windows::core::Error) -> SecretError {
        tracing::debug!(code = error.code().0, "catch_up.credential_manager.error");
        SecretError::Unavailable("the Credential Manager".into())
    }

    impl SecretStore for CredentialManagerStore {
        fn save(&self, key: &ApiKey) -> Result<(), SecretError> {
            let mut target = target_wide();
            let mut blob = key.expose_secret().as_bytes().to_vec();
            let credential = CREDENTIALW {
                Flags: CRED_FLAGS(0),
                Type: CRED_TYPE_GENERIC,
                TargetName: PWSTR(target.as_mut_ptr()),
                CredentialBlobSize: blob.len() as u32,
                CredentialBlob: blob.as_mut_ptr(),
                Persist: CRED_PERSIST_LOCAL_MACHINE,
                ..Default::default()
            };
            unsafe { CredWriteW(&credential, 0) }.map_err(failure)
        }

        fn load(&self) -> Result<Option<ApiKey>, SecretError> {
            let target = target_wide();
            let mut found: *mut CREDENTIALW = std::ptr::null_mut();
            match unsafe { CredReadW(PCWSTR(target.as_ptr()), CRED_TYPE_GENERIC, None, &mut found) }
            {
                Ok(()) => {
                    let key = unsafe {
                        let credential = &*found;
                        // An empty item may carry no blob at all.
                        let key = if credential.CredentialBlob.is_null()
                            || credential.CredentialBlobSize == 0
                        {
                            None
                        } else {
                            let bytes = std::slice::from_raw_parts(
                                credential.CredentialBlob,
                                credential.CredentialBlobSize as usize,
                            );
                            String::from_utf8(bytes.to_vec()).ok().map(ApiKey::new)
                        };
                        CredFree(found as *const _);
                        key
                    };
                    Ok(key)
                }
                Err(error) if not_found(&error) => Ok(None),
                Err(error) => Err(failure(error)),
            }
        }

        fn remove(&self) -> Result<(), SecretError> {
            let target = target_wide();
            match unsafe { CredDeleteW(PCWSTR(target.as_ptr()), CRED_TYPE_GENERIC, None) } {
                Ok(()) => Ok(()),
                Err(error) if not_found(&error) => Ok(()),
                Err(error) => Err(failure(error)),
            }
        }

        fn kind(&self) -> SecretStoreKind {
            SecretStoreKind::OsKeychain
        }
    }
}

#[cfg(test)]
pub fn default_secret_store() -> Box<dyn SecretStore> {
    Box::new(MemorySecretStore::new())
}

#[cfg(not(test))]
pub fn default_secret_store() -> Box<dyn SecretStore> {
    #[cfg(feature = "demo-fixtures")]
    if super::service::demo_backend_in_use() {
        // The live switch starts empty: the one real request uses a key pasted
        // into this in-memory store at that moment, never a fictional one.
        if super::service::demo_live() {
            return Box::new(MemorySecretStore::new());
        }
        return Box::new(MemorySecretStore::with_key(ApiKey::new(
            "sk-demo-fictional-key-for-screenshots-demo",
        )));
    }
    os_store()
}

#[cfg(all(not(test), target_os = "macos"))]
fn os_store() -> Box<dyn SecretStore> {
    Box::new(KeychainStore)
}

// Zbase ships for macOS and Windows only; another target has no `os_store`
// and fails to compile here on purpose rather than run without a secret store.
#[cfg(all(not(test), windows))]
fn os_store() -> Box<dyn SecretStore> {
    Box::new(CredentialManagerStore)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn fictional() -> ApiKey {
        ApiKey::new("sk-fictional-test-key-0000000000001234")
    }

    #[test]
    fn memory_store_round_trip() {
        let store = MemorySecretStore::new();
        assert!(store.load().unwrap().is_none());
        store.save(&fictional()).unwrap();
        assert_eq!(
            store.load().unwrap().unwrap().expose_secret(),
            fictional().expose_secret()
        );
        store.remove().unwrap();
        assert!(store.load().unwrap().is_none());
    }

    #[test]
    fn remove_on_empty_is_ok() {
        assert_eq!(MemorySecretStore::new().remove(), Ok(()));
    }

    #[test]
    fn memory_store_refuses_a_non_key() {
        let store = MemorySecretStore::new();
        assert_eq!(store.save(&ApiKey::new("hello")), Err(SecretError::NotAKey));
    }

    #[test]
    fn debug_never_contains_the_key() {
        let store = MemorySecretStore::with_key(fictional());
        assert!(!format!("{store:?}").contains("fictional"));
        assert_eq!(
            format!("{store:?}"),
            "MemorySecretStore { key: <redacted> }"
        );
        let loaded = store.load();
        assert!(!format!("{loaded:?}").contains("fictional"));
        assert_eq!(
            format!("{:?}", MemorySecretStore::new()),
            "MemorySecretStore { key: none }"
        );
    }

    #[test]
    fn errors_read_in_plain_words() {
        assert_eq!(
            SecretError::NotAKey.to_string(),
            "That doesn't look like a key"
        );
        assert_eq!(
            SecretError::Unavailable("the Keychain".into()).to_string(),
            "Couldn't reach the Keychain"
        );
    }

    #[test]
    fn default_store_is_in_memory_under_test() {
        assert_eq!(default_secret_store().kind(), SecretStoreKind::InMemory);
    }

    #[cfg(target_os = "macos")]
    #[test]
    #[ignore = "touches the real Keychain; run by hand"]
    fn keychain_round_trip_by_hand() {
        let store = KeychainStore;
        store.save(&fictional()).unwrap();
        assert_eq!(
            store.load().unwrap().unwrap().expose_secret(),
            fictional().expose_secret()
        );
        store.remove().unwrap();
        assert!(store.load().unwrap().is_none());
    }
}
