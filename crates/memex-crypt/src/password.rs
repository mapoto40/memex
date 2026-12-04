//! From the login password to the two things derived from it.

use crate::{hkdf, Error, Result, SecretBox};
use argon2::{Algorithm, Argon2, Params, Version};
use zeroize::Zeroizing;

/// Argon2id cost parameters.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct KdfParams {
    pub memory_kib: u32,
    pub iterations: u32,
    pub parallelism: u32,
}

impl KdfParams {
    /// OWASP Password Storage Cheat Sheet: Argon2id, 19 MiB, 2 iterations,
    /// 1 lane. Also what `Argon2::default()` uses, that is, what Memex
    /// already spends on every login.
    pub const OWASP: KdfParams = KdfParams { memory_kib: 19 * 1024, iterations: 2, parallelism: 1 };
}

/// What a password gives access to.
pub struct PasswordKeys {
    /// Proves knowledge of the password. The server stores a hash of it in
    /// place of today's password hash; it says nothing about the other key.
    pub verifier: [u8; 32],
    /// Wraps the account's private key.
    pub wrapping: WrappingKey,
}

/// Wraps the account secret key at rest.
pub struct WrappingKey(pub(crate) SecretBox);

/// Runs Argon2id once over `password` and splits the result with HKDF.
pub fn derive_password_keys(password: &[u8], salt: &[u8; 16], params: KdfParams) -> Result<PasswordKeys> {
    let params = Params::new(params.memory_kib, params.iterations, params.parallelism, Some(32))
        .map_err(|_| Error::Kdf)?;
    let mut master = Zeroizing::new([0u8; 32]);
    Argon2::new(Algorithm::Argon2id, Version::V0x13, params)
        .hash_password_into(password, salt, master.as_mut())
        .map_err(|_| Error::Kdf)?;
    let mut verifier = [0u8; 32];
    hkdf(None, master.as_ref(), b"memex/v1/auth-verifier", &mut verifier);
    let mut wrapping = Zeroizing::new([0u8; 32]);
    hkdf(None, master.as_ref(), b"memex/v1/key-wrapping", wrapping.as_mut());
    Ok(PasswordKeys { verifier, wrapping: WrappingKey(SecretBox::new(&wrapping)) })
}

#[cfg(test)]
mod tests {
    use super::*;

    const FAST: KdfParams = KdfParams { memory_kib: 64, iterations: 1, parallelism: 1 };

    #[test]
    fn deterministic_and_separated() {
        let a = derive_password_keys(b"correct horse", &[1; 16], FAST).unwrap();
        let b = derive_password_keys(b"correct horse", &[1; 16], FAST).unwrap();
        assert_eq!(a.verifier, b.verifier);
        let sealed = a.wrapping.0.seal(b"", b"secret");
        assert_eq!(b.wrapping.0.open(b"", &sealed).unwrap(), b"secret");

        let other_password = derive_password_keys(b"correct horsf", &[1; 16], FAST).unwrap();
        let other_salt = derive_password_keys(b"correct horse", &[2; 16], FAST).unwrap();
        for other in [other_password, other_salt] {
            assert_ne!(a.verifier, other.verifier);
            assert_eq!(other.wrapping.0.open(b"", &sealed), Err(Error::Decrypt));
        }
        // The verifier is not the wrapping key.
        assert_eq!(SecretBox::new(&a.verifier).open(b"", &sealed), Err(Error::Decrypt));
    }

    #[test]
    fn refuses_impossible_parameters() {
        let params = KdfParams { memory_kib: 1, iterations: 1, parallelism: 1 };
        assert!(matches!(derive_password_keys(b"x", &[0; 16], params), Err(Error::Kdf)));
    }
}
