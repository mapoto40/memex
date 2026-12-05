//! What an authenticated request carries to open encrypted brains, and
//! the recovery key of an account.

use crate::account::{token_box, HANDLE_AAD};
use crate::{hkdf, random, AccountSecret, BrainKey, Error, Result, SecretBox};
use std::collections::BTreeMap;
use std::sync::Arc;
use zeroize::Zeroizing;

/// Key material attached to a session or a token.
///
/// A person's session holds the account key, which opens every brain key
/// sealed for them. An AI connection holds only the keys of the brains its
/// consent covered when it was authorized.
#[derive(Clone)]
pub enum KeyHandle {
    Account(Arc<AccountSecret>),
    Brains(Arc<BTreeMap<String, BrainKey>>),
}

const TAG_ACCOUNT: u8 = 1;
const TAG_BRAINS: u8 = 2;

impl std::fmt::Debug for KeyHandle {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(match self {
            KeyHandle::Account(_) => "KeyHandle::Account(..)",
            KeyHandle::Brains(_) => "KeyHandle::Brains(..)",
        })
    }
}

impl KeyHandle {
    pub fn account(secret: AccountSecret) -> KeyHandle {
        KeyHandle::Account(Arc::new(secret))
    }

    pub fn brains(keys: BTreeMap<String, BrainKey>) -> KeyHandle {
        KeyHandle::Brains(Arc::new(keys))
    }

    /// The account key, when this handle belongs to a person's session.
    pub fn account_secret(&self) -> Option<&AccountSecret> {
        match self {
            KeyHandle::Account(secret) => Some(secret),
            KeyHandle::Brains(_) => None,
        }
    }

    /// The key of `brain_id`. `sealed` is the copy stored for the account,
    /// needed by a session handle and ignored by a token handle.
    pub fn brain_key(&self, brain_id: &str, sealed: Option<&[u8]>) -> Result<BrainKey> {
        match self {
            KeyHandle::Account(secret) => {
                BrainKey::open_sealed(secret, brain_id, sealed.ok_or(Error::Decrypt)?)
            }
            KeyHandle::Brains(keys) => keys.get(brain_id).cloned().ok_or(Error::Decrypt),
        }
    }

    /// The handle encrypted under a session or OAuth token. The server
    /// stores this next to the hash of the token: without the token itself
    /// it opens nothing.
    pub fn wrap_for_token(&self, token: &[u8]) -> Vec<u8> {
        let mut plain = Zeroizing::new(Vec::new());
        match self {
            KeyHandle::Account(secret) => {
                plain.push(TAG_ACCOUNT);
                plain.extend_from_slice(secret.to_bytes().as_ref());
            }
            KeyHandle::Brains(keys) => {
                plain.push(TAG_BRAINS);
                for (id, key) in keys.iter() {
                    let id = id.as_bytes();
                    plain.push(u8::try_from(id.len()).expect("brain ids are short"));
                    plain.extend_from_slice(id);
                    plain.extend_from_slice(key.as_bytes());
                }
            }
        }
        token_box(token).seal(HANDLE_AAD, &plain)
    }

    pub fn unwrap_with_token(token: &[u8], wrapped: &[u8]) -> Result<KeyHandle> {
        let plain = Zeroizing::new(token_box(token).open(HANDLE_AAD, wrapped)?);
        let malformed = Error::Format("key handle");
        match plain.split_first() {
            Some((&TAG_ACCOUNT, rest)) => Ok(KeyHandle::account(AccountSecret::from_bytes(rest)?)),
            Some((&TAG_BRAINS, mut rest)) => {
                let mut keys = BTreeMap::new();
                while let Some((&len, tail)) = rest.split_first() {
                    let len = usize::from(len);
                    if tail.len() < len + 32 {
                        return Err(malformed);
                    }
                    let id = std::str::from_utf8(&tail[..len]).map_err(|_| malformed.clone())?;
                    keys.insert(id.to_string(), BrainKey::from_bytes(&tail[len..len + 32])?);
                    rest = &tail[len + 32..];
                }
                Ok(KeyHandle::brains(keys))
            }
            _ => Err(malformed),
        }
    }
}

/// Letters and digits that are hard to confuse when copied by hand.
const ALPHABET: &[u8; 32] = b"ABCDEFGHJKLMNPQRSTUVWXYZ23456789";

/// The recovery key of an account: 256 random bits, shown once, which open
/// the account key when the password is lost.
pub struct RecoveryKey(Zeroizing<[u8; 32]>);

impl RecoveryKey {
    pub fn generate() -> RecoveryKey {
        RecoveryKey(Zeroizing::new(random()))
    }

    /// Thirteen groups of four characters, as shown to the person.
    pub fn display(&self) -> String {
        let mut out = String::with_capacity(64);
        let (mut acc, mut bits, mut written) = (0u32, 0u32, 0usize);
        let mut push = |index: u32, out: &mut String| {
            if written > 0 && written % 4 == 0 {
                out.push('-');
            }
            out.push(ALPHABET[index as usize] as char);
            written += 1;
        };
        for byte in self.0.iter() {
            acc = (acc << 8) | u32::from(*byte);
            bits += 8;
            while bits >= 5 {
                bits -= 5;
                push((acc >> bits) & 31, &mut out);
            }
        }
        if bits > 0 {
            push((acc << (5 - bits)) & 31, &mut out);
        }
        out
    }

    /// Reads a key as typed: case, spaces and dashes do not matter.
    pub fn parse(text: &str) -> Result<RecoveryKey> {
        let malformed = Error::Format("recovery key");
        let mut out = Zeroizing::new([0u8; 32]);
        let (mut acc, mut bits, mut at) = (0u32, 0u32, 0usize);
        let mut symbols = 0usize;
        for c in text.chars().filter(|c| !c.is_whitespace() && *c != '-') {
            let c = c.to_ascii_uppercase();
            let index = ALPHABET.iter().position(|a| *a as char == c).ok_or(malformed.clone())?;
            symbols += 1;
            acc = (acc << 5) | index as u32;
            bits += 5;
            if bits >= 8 {
                bits -= 8;
                if at == out.len() {
                    return Err(malformed);
                }
                out[at] = (acc >> bits) as u8;
                at += 1;
            }
        }
        // 52 symbols carry 260 bits: the last four must be zero.
        if symbols != 52 || at != out.len() || acc & ((1 << bits) - 1) != 0 {
            return Err(malformed);
        }
        Ok(RecoveryKey(out))
    }

    pub(crate) fn secret_box(&self) -> SecretBox {
        let mut key = Zeroizing::new([0u8; 32]);
        hkdf(None, self.0.as_ref(), b"memex/v1/recovery-key", key.as_mut());
        SecretBox::new(&key)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn handles_travel_under_a_token() {
        let secret = AccountSecret::generate();
        let public = secret.public();
        let token = b"a session token";
        let wrapped = KeyHandle::account(secret).wrap_for_token(token);
        let opened = KeyHandle::unwrap_with_token(token, &wrapped).unwrap();
        assert_eq!(opened.account_secret().unwrap().public(), public);
        assert!(matches!(KeyHandle::unwrap_with_token(b"another token", &wrapped), Err(Error::Decrypt)));

        let (one, two) = (BrainKey::generate(), BrainKey::generate());
        let stored = one.derive().encrypt_content(b"note");
        let keys = BTreeMap::from([("b1".to_string(), one), ("b2".to_string(), two)]);
        let wrapped = KeyHandle::brains(keys).wrap_for_token(token);
        let opened = KeyHandle::unwrap_with_token(token, &wrapped).unwrap();
        assert!(opened.account_secret().is_none());
        assert_eq!(opened.brain_key("b1", None).unwrap().derive().decrypt_content(&stored).unwrap(), b"note");
        assert!(opened.brain_key("b2", None).unwrap().derive().decrypt_content(&stored).is_err());
        assert!(matches!(opened.brain_key("b3", None), Err(Error::Decrypt)));
        // An empty set of brains is a valid handle that opens nothing.
        let none = KeyHandle::brains(BTreeMap::new()).wrap_for_token(token);
        assert!(KeyHandle::unwrap_with_token(token, &none).unwrap().brain_key("b1", None).is_err());
        assert_eq!(format!("{opened:?}"), "KeyHandle::Brains(..)");
    }

    #[test]
    fn a_session_handle_opens_what_was_sealed_for_the_account() {
        let secret = AccountSecret::generate();
        let key = BrainKey::generate();
        let sealed = key.seal_for(&secret.public(), "b1").unwrap();
        let handle = KeyHandle::account(secret);
        assert_eq!(handle.brain_key("b1", Some(&sealed)).unwrap().fingerprint(), key.fingerprint());
        assert!(handle.brain_key("b1", None).is_err());
        assert!(handle.brain_key("b2", Some(&sealed)).is_err());
    }

    #[test]
    fn recovery_key_round_trips_as_typed() {
        let key = RecoveryKey::generate();
        let shown = key.display();
        assert_eq!(shown.len(), 52 + 12);
        assert_eq!(shown.split('-').count(), 13);
        let secret = AccountSecret::generate();
        let wrapped = secret.wrap_for_recovery(&key);
        let typed = shown.to_lowercase().replace('-', " ");
        let parsed = RecoveryKey::parse(&format!("  {typed}\n")).unwrap();
        assert_eq!(AccountSecret::unwrap_with_recovery(&parsed, &wrapped).unwrap().public(), secret.public());
        assert!(AccountSecret::unwrap_with_recovery(&RecoveryKey::generate(), &wrapped).is_err());
        for bad in ["", "ABCD", &shown[..shown.len() - 1], &format!("{shown}A"), &shown.replace('-', "0")] {
            assert!(RecoveryKey::parse(bad).is_err(), "{bad}");
        }
    }
}
