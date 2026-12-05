//! The key pair of an account, and sealing to a public key.

use crate::{hkdf, random, Error, Result, SecretBox, WrappingKey};
use chacha20poly1305::aead::{Aead, KeyInit, Payload};
use chacha20poly1305::{XChaCha20Poly1305, XNonce};
use x25519_dalek::{PublicKey, StaticSecret};
use zeroize::Zeroizing;

/// Bytes [`AccountPublic::seal`] adds: the ephemeral public key and the tag.
pub const SEAL_OVERHEAD: usize = 32 + 16;

const WRAP_AAD: &[u8] = b"memex/v1/account-secret";

/// X25519 public key of an account. Not secret: anyone who may share a
/// brain with the account reads it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct AccountPublic(pub [u8; 32]);

/// X25519 secret key of an account. Zeroed when dropped.
pub struct AccountSecret(StaticSecret);

impl AccountSecret {
    pub fn generate() -> AccountSecret {
        AccountSecret(StaticSecret::from(random::<32>()))
    }

    pub fn public(&self) -> AccountPublic {
        AccountPublic(PublicKey::from(&self.0).to_bytes())
    }

    /// The secret key encrypted under the key derived from the password.
    pub fn wrap(&self, key: &WrappingKey) -> Vec<u8> {
        key.0.seal(WRAP_AAD, self.0.as_bytes())
    }

    pub fn unwrap(key: &WrappingKey, wrapped: &[u8]) -> Result<AccountSecret> {
        Self::from_opened(key.0.open(WRAP_AAD, wrapped)?)
    }

    /// The secret key encrypted under a session or OAuth token, so that a
    /// request carrying the token can use the key without the password.
    /// The server keeps the handle (or puts it inside the token); it only
    /// stores a hash of the token, so the handle alone opens nothing.
    pub fn wrap_for_token(&self, token: &[u8]) -> Vec<u8> {
        token_box(token).seal(HANDLE_AAD, self.0.as_bytes())
    }

    pub fn unwrap_with_token(token: &[u8], handle: &[u8]) -> Result<AccountSecret> {
        Self::from_opened(token_box(token).open(HANDLE_AAD, handle)?)
    }

    /// The secret key encrypted under the account's recovery key.
    pub fn wrap_for_recovery(&self, key: &crate::RecoveryKey) -> Vec<u8> {
        key.secret_box().seal(RECOVERY_AAD, self.0.as_bytes())
    }

    pub fn unwrap_with_recovery(key: &crate::RecoveryKey, wrapped: &[u8]) -> Result<AccountSecret> {
        Self::from_opened(key.secret_box().open(RECOVERY_AAD, wrapped)?)
    }

    pub(crate) fn to_bytes(&self) -> Zeroizing<[u8; 32]> {
        Zeroizing::new(self.0.to_bytes())
    }

    pub(crate) fn from_bytes(bytes: &[u8]) -> Result<AccountSecret> {
        let key: [u8; 32] = bytes.try_into().map_err(|_| Error::Format("secret key length"))?;
        Ok(AccountSecret(StaticSecret::from(key)))
    }

    fn from_opened(bytes: Vec<u8>) -> Result<AccountSecret> {
        let bytes = Zeroizing::new(bytes);
        let key: [u8; 32] = bytes.as_slice().try_into().map_err(|_| Error::Format("secret key length"))?;
        Ok(AccountSecret(StaticSecret::from(key)))
    }

    /// Opens what [`AccountPublic::seal`] produced for this account.
    pub fn open(&self, aad: &[u8], sealed: &[u8]) -> Result<Vec<u8>> {
        if sealed.len() < SEAL_OVERHEAD {
            return Err(Error::Format("sealed value too short"));
        }
        let (ephemeral, msg) = sealed.split_at(32);
        let ephemeral = PublicKey::from(<[u8; 32]>::try_from(ephemeral).expect("split at 32"));
        let shared = self.0.diffie_hellman(&ephemeral);
        if !shared.was_contributory() {
            return Err(Error::Decrypt);
        }
        seal_cipher(shared.as_bytes(), ephemeral.as_bytes(), &self.public().0)
            .decrypt(&XNonce::default(), Payload { msg, aad })
            .map_err(|_| Error::Decrypt)
    }
}

pub(crate) const HANDLE_AAD: &[u8] = b"memex/v1/token-handle";
const RECOVERY_AAD: &[u8] = b"memex/v1/recovery-key";

/// Tokens are 256 random bits: HKDF is enough, no password hashing needed.
pub(crate) fn token_box(token: &[u8]) -> SecretBox {
    let mut key = Zeroizing::new([0u8; 32]);
    hkdf(None, token, HANDLE_AAD, key.as_mut());
    SecretBox::new(&key)
}

/// The one-time key of a sealed value: HKDF over the shared secret, bound
/// to both public keys (the construction of libsodium's sealed boxes and of
/// HPKE's base mode, with the primitives this crate already uses).
fn seal_cipher(shared: &[u8; 32], ephemeral: &[u8; 32], recipient: &[u8; 32]) -> XChaCha20Poly1305 {
    let mut salt = [0u8; 64];
    salt[..32].copy_from_slice(ephemeral);
    salt[32..].copy_from_slice(recipient);
    let mut key = Zeroizing::new([0u8; 32]);
    hkdf(Some(&salt), shared, b"memex/v1/seal", key.as_mut());
    XChaCha20Poly1305::new((&*key).into())
}

impl AccountPublic {
    /// Encrypts `plaintext` so that only the holder of the secret key can
    /// read it. The sender needs no key of its own.
    pub fn seal(&self, aad: &[u8], plaintext: &[u8]) -> Result<Vec<u8>> {
        let ephemeral = StaticSecret::from(random::<32>());
        let ephemeral_public = PublicKey::from(&ephemeral);
        let shared = ephemeral.diffie_hellman(&PublicKey::from(self.0));
        if !shared.was_contributory() {
            return Err(Error::Format("invalid public key"));
        }
        // The key is used once, so a fixed nonce is safe.
        let sealed = seal_cipher(shared.as_bytes(), ephemeral_public.as_bytes(), &self.0)
            .encrypt(&XNonce::default(), Payload { msg: plaintext, aad })
            .map_err(|_| Error::Format("value too large"))?;
        let mut out = Vec::with_capacity(32 + sealed.len());
        out.extend_from_slice(ephemeral_public.as_bytes());
        out.extend_from_slice(&sealed);
        Ok(out)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{derive_password_keys, KdfParams};

    const FAST: KdfParams = KdfParams { memory_kib: 64, iterations: 1, parallelism: 1 };

    #[test]
    fn secret_key_survives_wrapping_under_password_and_token() {
        let secret = AccountSecret::generate();
        let keys = derive_password_keys(b"a long password", &[3; 16], FAST).unwrap();
        let wrapped = secret.wrap(&keys.wrapping);
        assert_eq!(AccountSecret::unwrap(&keys.wrapping, &wrapped).unwrap().public(), secret.public());

        let wrong = derive_password_keys(b"another password", &[3; 16], FAST).unwrap();
        assert!(matches!(AccountSecret::unwrap(&wrong.wrapping, &wrapped), Err(Error::Decrypt)));

        let token = random::<32>();
        let handle = secret.wrap_for_token(&token);
        assert_eq!(AccountSecret::unwrap_with_token(&token, &handle).unwrap().public(), secret.public());
        assert!(matches!(AccountSecret::unwrap_with_token(&random::<32>(), &handle), Err(Error::Decrypt)));
        // A handle is not interchangeable with the password-wrapped key.
        assert!(matches!(AccountSecret::unwrap_with_token(&token, &wrapped), Err(Error::Decrypt)));
        let mut tampered = handle.clone();
        *tampered.last_mut().unwrap() ^= 1;
        assert!(matches!(AccountSecret::unwrap_with_token(&token, &tampered), Err(Error::Decrypt)));
    }

    #[test]
    fn sealing_reaches_the_recipient_only() {
        let alice = AccountSecret::generate();
        let bob = AccountSecret::generate();
        let sealed = alice.public().seal(b"brain-1", b"thirty-two bytes of brain key...").unwrap();
        assert_eq!(sealed.len(), 32 + SEAL_OVERHEAD);
        assert_eq!(alice.open(b"brain-1", &sealed).unwrap(), b"thirty-two bytes of brain key...");
        assert_ne!(sealed, alice.public().seal(b"brain-1", b"thirty-two bytes of brain key...").unwrap());

        assert_eq!(bob.open(b"brain-1", &sealed), Err(Error::Decrypt));
        assert_eq!(alice.open(b"brain-2", &sealed), Err(Error::Decrypt));
        for i in 0..sealed.len() {
            let mut bad = sealed.clone();
            bad[i] ^= 0x40;
            assert_eq!(alice.open(b"brain-1", &bad), Err(Error::Decrypt), "byte {i}");
        }
        assert!(matches!(alice.open(b"brain-1", &sealed[..20]), Err(Error::Format(_))));
    }

    #[test]
    fn low_order_points_are_refused() {
        assert!(AccountPublic([0; 32]).seal(b"", b"x").is_err());
        let mut sealed = AccountSecret::generate().public().seal(b"", b"x").unwrap();
        sealed[..32].fill(0);
        assert_eq!(AccountSecret::generate().open(b"", &sealed), Err(Error::Decrypt));
    }
}
