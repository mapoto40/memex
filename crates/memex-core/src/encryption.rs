//! Vocabulary of encryption at rest: the instance setting and the errors
//! every interface reports the same way.

use crate::{Error, ErrorKind};

/// Instance setting: whether people may encrypt their brains.
pub const BRAIN_ENCRYPTION: &str = "brain_encryption";

/// Values of [`BRAIN_ENCRYPTION`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize)]
#[serde(rename_all = "lowercase")]
pub enum EncryptionMode {
    /// Not offered. Brains that are already encrypted stay usable.
    Off,
    /// A box to tick when a brain is created.
    Optional,
    /// The same box, ticked.
    Default,
}

impl EncryptionMode {
    /// Reads the setting; anything unknown is `off`.
    pub fn parse(value: Option<&str>) -> EncryptionMode {
        match value.map(str::trim) {
            Some("optional") => EncryptionMode::Optional,
            Some("default") => EncryptionMode::Default,
            _ => EncryptionMode::Off,
        }
    }

    pub fn as_str(&self) -> &'static str {
        match self {
            EncryptionMode::Off => "off",
            EncryptionMode::Optional => "optional",
            EncryptionMode::Default => "default",
        }
    }

    pub fn offered(&self) -> bool {
        *self != EncryptionMode::Off
    }
}

impl Error {
    /// The brain is encrypted and this session holds no key for it: it was
    /// opened before the account had keys, or without the password.
    pub fn brain_locked() -> Error {
        Error::new(
            ErrorKind::Forbidden,
            "error-brain-locked",
            "this brain is encrypted: sign out and sign in again with your password to open it",
        )
    }

    /// The brain is encrypted and this AI connection was authorized before
    /// it could carry the key.
    pub fn brain_reconnect() -> Error {
        Error::new(
            ErrorKind::Forbidden,
            "error-brain-reconnect",
            "this brain is encrypted and this connection holds no key for it: \
             disconnect this AI client in Memex (Settings, Connected AIs) and connect it again",
        )
    }

    /// The brain was shared with this account, whose copy of the key is
    /// made the next time a member who holds it uses the brain.
    pub fn brain_key_pending() -> Error {
        Error::new(
            ErrorKind::Forbidden,
            "error-brain-key-pending",
            "this encrypted brain was shared with you; it opens once one of its members has used Memex again",
        )
    }

    /// The account lost its copy of the key (password reset without the
    /// recovery key).
    pub fn brain_key_lost() -> Error {
        Error::new(
            ErrorKind::Forbidden,
            "error-brain-key-lost",
            "this account no longer holds the key of this encrypted brain; a member who does can share it again",
        )
    }

    /// Stored data did not open with the key at hand. Nothing is changed.
    pub fn undecryptable(what: &str) -> Error {
        Error::new(
            ErrorKind::Internal,
            "error-decrypt",
            format!("cannot decrypt {what}: wrong key or damaged data"),
        )
    }

    /// A crypt error, as an API error.
    pub fn from_crypt(e: memex_crypt::Error, what: &str) -> Error {
        match e {
            memex_crypt::Error::NameTooLong => Error::invalid(
                "error-name-too-long",
                "in an encrypted brain a file or folder name is limited to 175 bytes",
            ),
            _ => Error::undecryptable(what),
        }
    }
}
