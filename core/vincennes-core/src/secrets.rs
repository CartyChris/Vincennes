//! Where the API key lives.
//!
//! The key is held in a type that cannot be printed or serialised, so a stray `{:?}` or
//! `serde` derive cannot leak it. On macOS it is stored in the login Keychain and nowhere else.

use crate::error::{CoreError, Result};
use std::fmt;
use std::sync::Mutex;
use zeroize::Zeroizing;

#[derive(Clone)]
pub struct ApiKey(Zeroizing<String>);

impl ApiKey {
    /// Accepts a pasted key. Rejects anything that could not be one, so a stray paste
    /// (a prompt, a URL, a password with spaces) is not kept or sent.
    pub fn parse(raw: &str) -> Result<Self> {
        let key = raw.trim();
        let ok = (16..=512).contains(&key.len()) && key.bytes().all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.'));
        if !ok {
            return Err(CoreError::invalid("That doesn't look like a Venice API key.")
                .hint("Create one under Settings, API on Venice's site and paste the whole key."));
        }
        Ok(Self(Zeroizing::new(key.to_owned())))
    }

    /// The only way to read the key. Call it at the point where the request header is built.
    pub fn expose(&self) -> &str {
        &self.0
    }
}

impl fmt::Debug for ApiKey {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("ApiKey(hidden)")
    }
}

pub trait SecretStore: Send + Sync {
    fn load(&self) -> Result<Option<ApiKey>>;
    fn save(&self, key: &ApiKey) -> Result<()>;
    fn clear(&self) -> Result<()>;
}

/// For tests, Practice mode and platforms without a keychain. Gone when the app quits.
#[derive(Default)]
pub struct MemoryStore(Mutex<Option<ApiKey>>);

impl SecretStore for MemoryStore {
    fn load(&self) -> Result<Option<ApiKey>> {
        Ok(self.0.lock().unwrap_or_else(|e| e.into_inner()).clone())
    }
    fn save(&self, key: &ApiKey) -> Result<()> {
        *self.0.lock().unwrap_or_else(|e| e.into_inner()) = Some(key.clone());
        Ok(())
    }
    fn clear(&self) -> Result<()> {
        *self.0.lock().unwrap_or_else(|e| e.into_inner()) = None;
        Ok(())
    }
}

#[cfg(target_os = "macos")]
pub mod keychain {
    use super::*;
    use security_framework::passwords::{delete_generic_password, get_generic_password, set_generic_password};

    const NOT_FOUND: i32 = -25300; // errSecItemNotFound

    pub struct KeychainStore {
        pub service: String,
        pub account: String,
    }

    impl KeychainStore {
        fn failed(action: &str, status: i32) -> CoreError {
            CoreError::internal(format!("macOS Keychain couldn't {action} the key (code {status})."))
                .hint("Unlock your login keychain in Keychain Access, then try again.")
        }
    }

    impl SecretStore for KeychainStore {
        fn load(&self) -> Result<Option<ApiKey>> {
            match get_generic_password(&self.service, &self.account) {
                Ok(bytes) => {
                    let bytes = Zeroizing::new(bytes);
                    let text = std::str::from_utf8(&bytes).map_err(|_| CoreError::internal("The saved key is damaged. Paste it again."))?;
                    ApiKey::parse(text).map(Some)
                }
                Err(e) if e.code() == NOT_FOUND => Ok(None),
                Err(e) => Err(Self::failed("read", e.code())),
            }
        }
        fn save(&self, key: &ApiKey) -> Result<()> {
            set_generic_password(&self.service, &self.account, key.expose().as_bytes()).map_err(|e| Self::failed("save", e.code()))
        }
        fn clear(&self) -> Result<()> {
            match delete_generic_password(&self.service, &self.account) {
                Ok(()) => Ok(()),
                Err(e) if e.code() == NOT_FOUND => Ok(()),
                Err(e) => Err(Self::failed("remove", e.code())),
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn debug_never_shows_the_key() {
        let key = ApiKey::parse("SENTINEL-abcdefghijklmnop").unwrap();
        assert!(!format!("{key:?}").contains("SENTINEL"));
    }

    #[test]
    fn rejects_things_that_are_not_keys() {
        for bad in ["", "short", "has a space in it, clearly", "https://example.com/abcdefghijk", "a\nb-cdefghijklmnopqrst"] {
            assert!(ApiKey::parse(bad).is_err(), "{bad:?}");
        }
        assert!(ApiKey::parse("  VENICE_INFERENCE_KEY_abc123-XYZ  ").is_ok());
    }

    #[test]
    fn memory_store_round_trip() {
        let store = MemoryStore::default();
        assert!(store.load().unwrap().is_none());
        store.save(&ApiKey::parse("abcdefghijklmnop1234").unwrap()).unwrap();
        assert_eq!(store.load().unwrap().unwrap().expose(), "abcdefghijklmnop1234");
        store.clear().unwrap();
        assert!(store.load().unwrap().is_none());
    }
}
