//! Where the app token is kept between launches.
//!
//! The token gives access to the user's account on the server: it goes to
//! the operating system's keychain when there is one, otherwise to a file
//! only the user can read. It is never logged.

use anyhow::{Context, Result};
use std::path::{Path, PathBuf};

/// Which store to use for the app token.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SecretStoreKind {
    /// The OS keychain (needs the `keychain` cargo feature), falling back
    /// to the file store when no keychain is available.
    Keychain,
    /// A file with owner-only permissions in the application data folder.
    File,
}

/// Keeps one secret: the app token of the connected account.
pub trait SecretStore: Send + Sync {
    /// The stored token, if any.
    fn get(&self) -> Result<Option<String>>;
    fn set(&self, token: &str) -> Result<()>;
    /// Forgets the token. Not having one is not an error.
    fn clear(&self) -> Result<()>;
}

/// The token in a file readable by its owner only.
pub struct FileStore {
    path: PathBuf,
}

impl FileStore {
    pub fn new(app_data_dir: &Path) -> FileStore {
        FileStore::named(app_data_dir, "credentials")
    }

    /// Another secret of the app, in a file of its own.
    pub(crate) fn named(app_data_dir: &Path, file: &str) -> FileStore {
        FileStore { path: app_data_dir.join(file) }
    }
}

impl SecretStore for FileStore {
    fn get(&self) -> Result<Option<String>> {
        match std::fs::read_to_string(&self.path) {
            Ok(text) => Ok(Some(text.trim().to_string()).filter(|t| !t.is_empty())),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(None),
            Err(e) => Err(e).context("cannot read the credentials file"),
        }
    }

    fn set(&self, token: &str) -> Result<()> {
        let dir = self.path.parent().context("the credentials file has no parent folder")?;
        std::fs::create_dir_all(dir)?;
        // Temporary files are created with owner-only permissions on Unix,
        // and the rename keeps them: the token never sits in a file that
        // others can read. On Windows the profile folder's ACL applies.
        let mut tmp = tempfile::NamedTempFile::new_in(dir)?;
        std::io::Write::write_all(&mut tmp, token.as_bytes())?;
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            std::fs::set_permissions(tmp.path(), std::fs::Permissions::from_mode(0o600))?;
        }
        tmp.persist(&self.path).map_err(|e| e.error).context("cannot write the credentials file")?;
        Ok(())
    }

    fn clear(&self) -> Result<()> {
        match std::fs::remove_file(&self.path) {
            Ok(()) => Ok(()),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(()),
            Err(e) => Err(e).context("cannot remove the credentials file"),
        }
    }
}

/// The token in the OS keychain, with the file store as a fallback for
/// systems without one (a Linux session with no secret service, say).
#[cfg(feature = "keychain")]
pub struct KeychainStore {
    account: String,
    fallback: FileStore,
}

#[cfg(feature = "keychain")]
impl KeychainStore {
    const SERVICE: &'static str = "Memex";

    /// `app_data_dir` tells installations apart (a development build next
    /// to the released app) and hosts the fallback file.
    pub fn new(app_data_dir: &Path) -> KeychainStore {
        KeychainStore {
            account: format!("app-token:{}", app_data_dir.display()),
            fallback: FileStore::new(app_data_dir),
        }
    }

    fn entry(&self) -> keyring::Result<keyring::Entry> {
        keyring::Entry::new(Self::SERVICE, &self.account)
    }
}

#[cfg(feature = "keychain")]
impl SecretStore for KeychainStore {
    fn get(&self) -> Result<Option<String>> {
        match self.entry().and_then(|e| e.get_password()) {
            Ok(token) => Ok(Some(token)),
            Err(keyring::Error::NoEntry) => self.fallback.get(),
            Err(e) => {
                tracing::warn!("the system keychain is unavailable ({e}); using the credentials file");
                self.fallback.get()
            }
        }
    }

    fn set(&self, token: &str) -> Result<()> {
        match self.entry().and_then(|e| e.set_password(token)) {
            // Do not leave an older copy where it is easier to read.
            Ok(()) => self.fallback.clear(),
            Err(e) => {
                tracing::warn!("the system keychain is unavailable ({e}); using the credentials file");
                self.fallback.set(token)
            }
        }
    }

    fn clear(&self) -> Result<()> {
        match self.entry().and_then(|e| e.delete_credential()) {
            Ok(()) | Err(keyring::Error::NoEntry) => {}
            Err(e) => tracing::warn!("cannot remove the token from the system keychain: {e}"),
        }
        self.fallback.clear()
    }
}

/// Opens the store chosen in the configuration.
pub fn open(kind: SecretStoreKind, app_data_dir: &Path) -> Box<dyn SecretStore> {
    match kind {
        #[cfg(feature = "keychain")]
        SecretStoreKind::Keychain => Box::new(KeychainStore::new(app_data_dir)),
        #[cfg(not(feature = "keychain"))]
        SecretStoreKind::Keychain => {
            tracing::warn!("built without keychain support; the app token goes to the credentials file");
            Box::new(FileStore::new(app_data_dir))
        }
        SecretStoreKind::File => Box::new(FileStore::new(app_data_dir)),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_file_store_round_trips_and_is_private() {
        let dir = tempfile::tempdir().unwrap();
        let store = FileStore::new(dir.path());
        assert_eq!(store.get().unwrap(), None);
        store.set("mxs_secret").unwrap();
        assert_eq!(store.get().unwrap().as_deref(), Some("mxs_secret"));
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mode = std::fs::metadata(dir.path().join("credentials")).unwrap().permissions().mode();
            assert_eq!(mode & 0o777, 0o600);
        }
        store.set("mxs_other").unwrap();
        assert_eq!(store.get().unwrap().as_deref(), Some("mxs_other"));
        store.clear().unwrap();
        store.clear().unwrap();
        assert_eq!(store.get().unwrap(), None);
    }
}
