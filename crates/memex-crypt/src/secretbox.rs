//! Authenticated encryption of one small value under a symmetric key.

use crate::{random, Error, Result};
use chacha20poly1305::aead::{Aead, KeyInit, Payload};
use chacha20poly1305::{XChaCha20Poly1305, XNonce};

const NONCE_LEN: usize = 24;
/// Bytes a [`SecretBox`] adds to what it encrypts (nonce and tag).
pub const BOX_OVERHEAD: usize = NONCE_LEN + 16;

/// XChaCha20-Poly1305 with a random nonce stored in front of the ciphertext.
///
/// The associated data says what the value is (and where it belongs), so
/// that a value cannot be moved to another place and still open.
#[derive(Clone)]
pub struct SecretBox(XChaCha20Poly1305);

impl SecretBox {
    pub fn new(key: &[u8; 32]) -> SecretBox {
        SecretBox(XChaCha20Poly1305::new(key.into()))
    }

    pub fn seal(&self, aad: &[u8], plaintext: &[u8]) -> Vec<u8> {
        let nonce = random::<NONCE_LEN>();
        let mut out = Vec::with_capacity(plaintext.len() + BOX_OVERHEAD);
        out.extend_from_slice(&nonce);
        let sealed = self
            .0
            .encrypt(XNonce::from_slice(&nonce), Payload { msg: plaintext, aad })
            .expect("a message this small cannot exceed the cipher's limit");
        out.extend_from_slice(&sealed);
        out
    }

    pub fn open(&self, aad: &[u8], sealed: &[u8]) -> Result<Vec<u8>> {
        if sealed.len() < BOX_OVERHEAD {
            return Err(Error::Format("sealed value too short"));
        }
        let (nonce, msg) = sealed.split_at(NONCE_LEN);
        self.0.decrypt(XNonce::from_slice(nonce), Payload { msg, aad }).map_err(|_| Error::Decrypt)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn round_trip_and_failures() {
        let cipher = SecretBox::new(&[7; 32]);
        let sealed = cipher.seal(b"vector", b"hello");
        assert_eq!(sealed.len(), 5 + BOX_OVERHEAD);
        assert_eq!(cipher.open(b"vector", &sealed).unwrap(), b"hello");
        // Random nonce: the same value never encrypts the same way twice.
        assert_ne!(sealed, cipher.seal(b"vector", b"hello"));

        assert_eq!(cipher.open(b"other", &sealed), Err(Error::Decrypt));
        assert_eq!(SecretBox::new(&[8; 32]).open(b"vector", &sealed), Err(Error::Decrypt));
        for i in 0..sealed.len() {
            let mut bad = sealed.clone();
            bad[i] ^= 1;
            assert_eq!(cipher.open(b"vector", &bad), Err(Error::Decrypt), "byte {i}");
        }
        assert!(matches!(cipher.open(b"vector", &sealed[..10]), Err(Error::Format(_))));
    }
}
