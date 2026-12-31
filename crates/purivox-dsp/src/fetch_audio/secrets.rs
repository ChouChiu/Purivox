//! Secure, persistent storage for the Apple Music `media-user-token`.
//!
//! The token is a bearer credential for the user's Apple Music account, so it is
//! kept in the operating system's credential store (Keychain on macOS, Credential
//! Manager on Windows, Secret Service on Linux) and never written to the app's
//! ordinary settings storage. When no OS credential store is available (headless
//! Linux, locked keyring), the token falls back to a private file in the app data
//! directory with owner-only permissions on Unix.

use std::path::{Path, PathBuf};

use crate::error::{PurivoxError, Result};

/// Service name used for the OS credential-store entry.
pub const KEYRING_SERVICE: &str = "top.wwchun.purivox";
/// Account name used for the OS credential-store entry.
pub const KEYRING_ACCOUNT: &str = "media-user-token";
/// File name used by the restricted-permission fallback.
pub const FALLBACK_FILE_NAME: &str = "media-user-token";
const MAX_TOKEN_BYTES: usize = 8192;

/// Validate and normalize a `media-user-token` value.
pub fn normalize_media_user_token(raw: &str) -> Result<String> {
    let token = raw.trim();
    if token.is_empty() {
        return Err(PurivoxError::InvalidArgument(
            "media-user-token is empty".into(),
        ));
    }
    if token.len() > MAX_TOKEN_BYTES {
        return Err(PurivoxError::InvalidArgument(
            "media-user-token is too long".into(),
        ));
    }
    if token.bytes().any(|b| !(0x21..=0x7e).contains(&b)) {
        return Err(PurivoxError::InvalidArgument(
            "media-user-token contains spaces or control characters".into(),
        ));
    }
    Ok(token.to_owned())
}

/// Where a `MediaUserTokenStore` keeps its secret.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Backend {
    /// Try the OS credential store, then the restricted fallback file.
    OsKeyringThenFile,
    /// Use only the restricted fallback file (tests and constrained hosts).
    FileOnly,
}

/// Persistent store for the Apple Music `media-user-token`.
#[derive(Debug, Clone)]
pub struct MediaUserTokenStore {
    fallback_dir: PathBuf,
    backend: Backend,
}

impl MediaUserTokenStore {
    /// Creates a store backed by the OS credential store with a restricted
    /// permission file fallback under `fallback_dir`.
    pub fn new(fallback_dir: PathBuf) -> Self {
        Self {
            fallback_dir,
            backend: Backend::OsKeyringThenFile,
        }
    }

    /// Creates a store that only uses the restricted fallback file. Intended
    /// for tests and hosts without an OS credential store.
    pub fn file_only(fallback_dir: PathBuf) -> Self {
        Self {
            fallback_dir,
            backend: Backend::FileOnly,
        }
    }

    /// Returns the stored token, or `None` when none has been configured.
    pub fn get(&self) -> Result<Option<String>> {
        #[cfg(not(target_arch = "wasm32"))]
        {
            if self.backend == Backend::OsKeyringThenFile {
                match os_keyring_entry().and_then(|entry| entry.get_password()) {
                    Ok(secret) if !secret.trim().is_empty() => {
                        return Ok(Some(secret.trim().to_owned()));
                    }
                    Ok(_) => {}
                    Err(err) => {
                        tracing::debug!("OS keyring is unavailable for reading: {err}");
                    }
                }
            }
            self.read_fallback()
        }
        #[cfg(target_arch = "wasm32")]
        {
            Err(PurivoxError::DownloadUnavailable(
                "secure credential storage is unavailable in the browser".into(),
            ))
        }
    }

    /// Stores (or replaces) the token. An empty or malformed token is rejected.
    pub fn set(&self, raw: &str) -> Result<()> {
        let token = normalize_media_user_token(raw)?;
        #[cfg(not(target_arch = "wasm32"))]
        {
            if self.backend == Backend::OsKeyringThenFile {
                match os_keyring_entry().and_then(|entry| entry.set_password(&token)) {
                    Ok(()) => {
                        if let Err(err) = remove_file_if_present(&self.fallback_path()) {
                            tracing::debug!("could not clean up token fallback file: {err}");
                        }
                        return Ok(());
                    }
                    Err(err) => {
                        tracing::warn!(
                            "OS keyring is unavailable; storing media-user-token in a restricted file: {err}"
                        );
                    }
                }
            }
            self.write_fallback(&token)
        }
        #[cfg(target_arch = "wasm32")]
        {
            let _ = token;
            Err(PurivoxError::DownloadUnavailable(
                "secure credential storage is unavailable in the browser".into(),
            ))
        }
    }

    /// Removes the stored token from every backend.
    pub fn clear(&self) -> Result<()> {
        #[cfg(not(target_arch = "wasm32"))]
        {
            if self.backend == Backend::OsKeyringThenFile
                && let Ok(entry) = os_keyring_entry()
            {
                match entry.delete_credential() {
                    Ok(()) => {}
                    Err(err) => {
                        tracing::debug!("OS keyring delete skipped or unavailable: {err}");
                    }
                }
            }
            remove_file_if_present(&self.fallback_path())?;
        }
        Ok(())
    }

    /// Whether a usable token is stored.
    pub fn is_configured(&self) -> Result<bool> {
        Ok(self.get()?.is_some())
    }

    fn fallback_path(&self) -> PathBuf {
        self.fallback_dir.join(FALLBACK_FILE_NAME)
    }

    fn read_fallback(&self) -> Result<Option<String>> {
        let path = self.fallback_path();
        match std::fs::read_to_string(&path) {
            Ok(text) => {
                let token = text.trim();
                if token.is_empty() {
                    Ok(None)
                } else {
                    Ok(Some(token.to_owned()))
                }
            }
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => Ok(None),
            Err(err) => Err(err.into()),
        }
    }

    fn write_fallback(&self, token: &str) -> Result<()> {
        std::fs::create_dir_all(&self.fallback_dir)?;
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let _ = std::fs::set_permissions(
                &self.fallback_dir,
                std::fs::Permissions::from_mode(0o700),
            );
        }
        let mut temp = tempfile::Builder::new()
            .prefix(".media-user-token-")
            .tempfile_in(&self.fallback_dir)?;
        std::io::Write::write_all(&mut temp, token.as_bytes())?;
        std::io::Write::flush(&mut temp)?;
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            std::fs::set_permissions(temp.path(), std::fs::Permissions::from_mode(0o600))?;
        }
        temp.persist(self.fallback_path())
            .map_err(|err| PurivoxError::Io(err.error))?;
        Ok(())
    }
}

#[cfg(not(target_arch = "wasm32"))]
fn os_keyring_entry() -> std::result::Result<keyring::Entry, keyring::Error> {
    keyring::Entry::new(KEYRING_SERVICE, KEYRING_ACCOUNT)
}

fn remove_file_if_present(path: &Path) -> Result<()> {
    match std::fs::remove_file(path) {
        Ok(()) => Ok(()),
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => Ok(()),
        Err(err) => Err(err.into()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn normalizes_and_validates_tokens() {
        assert_eq!(
            normalize_media_user_token("  abcDEF123+/=  ").unwrap(),
            "abcDEF123+/="
        );
        assert!(normalize_media_user_token("").is_err());
        assert!(normalize_media_user_token("   ").is_err());
        assert!(normalize_media_user_token("abc def").is_err());
        assert!(normalize_media_user_token("abc\ndef").is_err());
        assert!(normalize_media_user_token(&"a".repeat(MAX_TOKEN_BYTES + 1)).is_err());
    }

    #[test]
    fn fallback_file_persists_and_clears() {
        let dir = tempfile::tempdir().unwrap();
        let store = MediaUserTokenStore::file_only(dir.path().join("secrets"));
        assert_eq!(store.get().unwrap(), None);
        assert!(!store.is_configured().unwrap());

        store.set("  token-value  ").unwrap();
        assert_eq!(store.get().unwrap().as_deref(), Some("token-value"));
        assert!(store.is_configured().unwrap());
        assert!(
            dir.path()
                .join("secrets")
                .join(FALLBACK_FILE_NAME)
                .is_file()
        );

        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mode = std::fs::metadata(store.fallback_path())
                .unwrap()
                .permissions()
                .mode();
            assert_eq!(
                mode & 0o077,
                0,
                "token file must not be group/world accessible"
            );
        }

        store.clear().unwrap();
        assert_eq!(store.get().unwrap(), None);
    }

    #[test]
    fn fallback_rejects_invalid_token_without_overwriting() {
        let dir = tempfile::tempdir().unwrap();
        let store = MediaUserTokenStore::file_only(dir.path().to_path_buf());
        store.set("valid-token").unwrap();
        assert!(store.set("bad token").is_err());
        assert_eq!(store.get().unwrap().as_deref(), Some("valid-token"));
    }
}
