//! Key hierarchy and encryption at rest for Memex brains.
//!
//! ```text
//! password ──Argon2id──► master ──HKDF──► auth verifier (replaces the stored hash)
//!                                   └───► key-wrapping key
//! key-wrapping key ──wraps──► X25519 account secret
//! recovery key ──HKDF──► wraps ──► X25519 account secret (a second copy)
//! session token ──HKDF──► handle key ──wraps──► X25519 account secret
//! OAuth token ──HKDF──► handle key ──wraps──► the brain keys of its consent
//! account public key ◄──seals── brain key (one sealed copy per member)
//! brain key ──HKDF──► content, index, blob and name keys
//! ```
//!
//! Primitives come from the RustCrypto crates and `x25519-dalek`; this
//! crate only composes them.

mod account;
mod brain;
mod cipher;
#[cfg(feature = "tantivy")]
pub mod directory;
mod handle;
#[cfg(test)]
mod kat;
mod password;
mod secretbox;
pub mod stream;

pub use account::{AccountPublic, AccountSecret, SEAL_OVERHEAD};
pub use brain::{BrainKey, BrainKeys};
pub use cipher::{BrainCipher, MAX_NAME_BYTES};
pub use handle::{KeyHandle, RecoveryKey};
pub use password::{
    argon2_hash, derive_password_keys, KdfGate, KdfParams, KdfPermit, PasswordKeys, WrappingKey,
};
pub use secretbox::{SecretBox, BOX_OVERHEAD};

/// Result type of this crate.
pub type Result<T> = std::result::Result<T, Error>;

/// Why a cryptographic operation failed. Deliberately coarse: a caller
/// must not be able to tell a wrong key from tampered data.
#[derive(Debug, Clone, thiserror::Error, PartialEq, Eq)]
pub enum Error {
    /// Wrong key, or data that was modified, truncated or moved.
    #[error("decryption failed")]
    Decrypt,
    /// The data is not in the expected format.
    #[error("malformed data: {0}")]
    Format(&'static str),
    /// A file or folder name too long to be stored encrypted.
    #[error("name too long for an encrypted brain")]
    NameTooLong,
    /// The key derivation parameters were refused.
    #[error("key derivation failed")]
    Kdf,
}

/// `N` bytes from the operating system's generator.
pub(crate) fn random<const N: usize>() -> [u8; N] {
    let mut out = [0u8; N];
    rand::fill(&mut out);
    out
}

/// HKDF-SHA256 of `ikm`, expanded into `out` for the purpose `info`.
pub(crate) fn hkdf(salt: Option<&[u8]>, ikm: &[u8], info: &[u8], out: &mut [u8]) {
    hkdf::Hkdf::<sha2::Sha256>::new(salt, ikm)
        .expand(info, out)
        .expect("output shorter than 255 hash lengths");
}
