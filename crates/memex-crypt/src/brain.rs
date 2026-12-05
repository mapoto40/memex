//! The key of a brain and what is derived from it.

use crate::stream::{StreamKey, CONTENT_BLOCK_LOG2};
use crate::{hkdf, random, AccountPublic, AccountSecret, Error, Result, SecretBox};
use aes_siv::siv::Aes256Siv;
use aes_siv::KeyInit;
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use base64::Engine;
use std::sync::Mutex;
use zeroize::Zeroizing;

/// The 256-bit key of one brain. Stored only sealed, once per member.
#[derive(Clone)]
pub struct BrainKey(Zeroizing<[u8; 32]>);

impl BrainKey {
    pub fn generate() -> BrainKey {
        BrainKey(Zeroizing::new(random()))
    }

    /// The key sealed for one member; `brain_id` ties it to its brain.
    pub fn seal_for(&self, member: &AccountPublic, brain_id: &str) -> Result<Vec<u8>> {
        member.seal(&seal_aad(brain_id), self.0.as_ref())
    }

    pub fn open_sealed(member: &AccountSecret, brain_id: &str, sealed: &[u8]) -> Result<BrainKey> {
        let opened = Zeroizing::new(member.open(&seal_aad(brain_id), sealed)?);
        let key: [u8; 32] = opened.as_slice().try_into().map_err(|_| Error::Format("brain key length"))?;
        Ok(BrainKey(Zeroizing::new(key)))
    }

    pub(crate) fn as_bytes(&self) -> &[u8; 32] {
        &self.0
    }

    pub(crate) fn from_bytes(bytes: &[u8]) -> Result<BrainKey> {
        let key: [u8; 32] = bytes.try_into().map_err(|_| Error::Format("brain key length"))?;
        Ok(BrainKey(Zeroizing::new(key)))
    }

    /// A value that identifies the key without revealing it: two handles
    /// hold the same key exactly when their fingerprints are equal.
    pub fn fingerprint(&self) -> [u8; 16] {
        let mut out = [0u8; 16];
        hkdf(None, self.0.as_ref(), b"memex/v1/brain/fingerprint", &mut out);
        out
    }

    /// The working keys, one per kind of data.
    pub fn derive(&self) -> BrainKeys {
        let sub = |info: &[u8]| {
            let mut key = Zeroizing::new([0u8; 32]);
            hkdf(None, self.0.as_ref(), info, key.as_mut());
            key
        };
        let mut names = Zeroizing::new([0u8; 64]);
        hkdf(None, self.0.as_ref(), b"memex/v1/brain/names", names.as_mut());
        BrainKeys {
            content: StreamKey::new(&sub(b"memex/v1/brain/content")),
            index: StreamKey::new(&sub(b"memex/v1/brain/index")),
            blobs: SecretBox::new(&sub(b"memex/v1/brain/blobs")),
            names: Mutex::new(Aes256Siv::new((&*names).into())),
        }
    }
}

fn seal_aad(brain_id: &str) -> Vec<u8> {
    [b"memex/v1/brain-key/", brain_id.as_bytes()].concat()
}

/// Keys derived from a [`BrainKey`], ready to use.
pub struct BrainKeys {
    content: StreamKey,
    index: StreamKey,
    blobs: SecretBox,
    /// AES-SIV with its key schedule done once; an operation leaves it as
    /// it found it.
    names: Mutex<Aes256Siv>,
}

const NAME: &[u8] = b"name";
const HASH: &[u8] = b"hash";

impl BrainKeys {
    /// Key of the search index files (see `directory::EncryptedDirectory`).
    pub fn index_key(&self) -> StreamKey {
        self.index.clone()
    }

    /// Encrypts the content of a file.
    pub fn encrypt_content(&self, plain: &[u8]) -> Vec<u8> {
        self.content.encrypt(CONTENT_BLOCK_LOG2, b"content", plain)
    }

    pub fn decrypt_content(&self, stored: &[u8]) -> Result<Vec<u8>> {
        self.content.decrypt(b"content", stored)
    }

    /// Encrypts the content of a file for one place: `context` (the brain
    /// and the stored path) must be given again to open it, so a file put
    /// in place of another does not open.
    pub fn seal_file(&self, context: &[u8], plain: &[u8]) -> Vec<u8> {
        self.content.encrypt(CONTENT_BLOCK_LOG2, context, plain)
    }

    pub fn open_file(&self, context: &[u8], stored: &[u8]) -> Result<Vec<u8>> {
        self.content.decrypt(context, stored)
    }

    /// Encrypts one small value derived from content (an embedding vector,
    /// a database field). `context` says which, so values cannot be swapped.
    pub fn seal_blob(&self, context: &[u8], plain: &[u8]) -> Vec<u8> {
        self.blobs.seal(context, plain)
    }

    pub fn open_blob(&self, context: &[u8], sealed: &[u8]) -> Result<Vec<u8>> {
        self.blobs.open(context, sealed)
    }

    fn siv(&self) -> std::sync::MutexGuard<'_, Aes256Siv> {
        self.names.lock().unwrap_or_else(|p| p.into_inner())
    }

    fn siv_encrypt(&self, kind: &[u8], plain: &[u8]) -> String {
        let sealed = self.siv().encrypt([kind], plain).expect("a name cannot exceed the cipher's limit");
        URL_SAFE_NO_PAD.encode(sealed)
    }

    fn siv_decrypt(&self, kind: &[u8], stored: &str) -> Result<Vec<u8>> {
        let sealed = URL_SAFE_NO_PAD.decode(stored).map_err(|_| Error::Format("not an encrypted name"))?;
        self.siv().decrypt([kind], &sealed).map_err(|_| Error::Decrypt)
    }

    /// Encrypts one path segment (see [`BrainKeys::encrypt_path`]).
    pub fn encrypt_segment(&self, segment: &str) -> String {
        self.siv_encrypt(NAME, segment.as_bytes())
    }

    pub fn decrypt_segment(&self, stored: &str) -> Result<String> {
        String::from_utf8(self.siv_decrypt(NAME, stored)?).map_err(|_| Error::Format("name is not UTF-8"))
    }

    /// Encrypts a brain-relative path, one segment at a time.
    ///
    /// Deterministic (AES-SIV), so that a path can still be looked up and
    /// the folder structure is kept: the server can list a folder and move
    /// it without the key. What it gives away: the shape of the tree, the
    /// approximate length of names, and that two entries have the same name.
    /// A segment of `n` bytes becomes `ceil((n + 16) * 4 / 3)` characters.
    pub fn encrypt_path(&self, path: &str) -> String {
        path.split('/')
            .map(|segment| self.siv_encrypt(NAME, segment.as_bytes()))
            .collect::<Vec<_>>()
            .join("/")
    }

    pub fn decrypt_path(&self, stored: &str) -> Result<String> {
        let mut out = String::with_capacity(stored.len());
        for segment in stored.split('/') {
            if !out.is_empty() {
                out.push('/');
            }
            let plain = self.siv_decrypt(NAME, segment)?;
            out.push_str(std::str::from_utf8(&plain).map_err(|_| Error::Format("name is not UTF-8"))?);
        }
        Ok(out)
    }

    /// Encrypts a content hash (hexadecimal). Deterministic: two versions
    /// can still be compared for equality without the key, and equal files
    /// are visibly equal, but the hash no longer confirms a guessed content.
    pub fn encrypt_hash(&self, hash: &str) -> Result<String> {
        let raw = hex::decode(hash).map_err(|_| Error::Format("hash is not hexadecimal"))?;
        Ok(self.siv_encrypt(HASH, &raw))
    }

    pub fn decrypt_hash(&self, stored: &str) -> Result<String> {
        Ok(hex::encode(self.siv_decrypt(HASH, stored)?))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn brain_key_reaches_each_member() {
        let (alice, bob, eve) =
            (AccountSecret::generate(), AccountSecret::generate(), AccountSecret::generate());
        let key = BrainKey::generate();
        let for_alice = key.seal_for(&alice.public(), "b1").unwrap();
        let for_bob = key.seal_for(&bob.public(), "b1").unwrap();
        let stored = key.derive().encrypt_content(b"# Note");

        for (member, sealed) in [(&alice, &for_alice), (&bob, &for_bob)] {
            let opened = BrainKey::open_sealed(member, "b1", sealed).unwrap();
            assert_eq!(opened.derive().decrypt_content(&stored).unwrap(), b"# Note");
        }
        assert!(matches!(BrainKey::open_sealed(&eve, "b1", &for_alice), Err(Error::Decrypt)));
        assert!(matches!(BrainKey::open_sealed(&alice, "b2", &for_alice), Err(Error::Decrypt)));
    }

    #[test]
    fn keys_of_different_brains_and_purposes_differ() {
        let keys = BrainKey::generate().derive();
        let other = BrainKey::generate().derive();
        let stored = keys.encrypt_content(b"text");
        assert_eq!(other.decrypt_content(&stored), Err(Error::Decrypt));
        // The index key does not open contents.
        assert_eq!(keys.index_key().decrypt(b"content", &stored), Err(Error::Decrypt));

        let sealed = keys.seal_blob(b"vector:a.md:0", &[1, 2, 3]);
        assert_eq!(keys.open_blob(b"vector:a.md:0", &sealed).unwrap(), [1, 2, 3]);
        assert_eq!(keys.open_blob(b"vector:a.md:1", &sealed), Err(Error::Decrypt));
        assert_eq!(other.open_blob(b"vector:a.md:0", &sealed), Err(Error::Decrypt));
    }

    #[test]
    fn paths_are_deterministic_per_segment() {
        let keys = BrainKey::generate().derive();
        let stored = keys.encrypt_path("Projets/Été 2026/Compte rendu.md");
        assert_eq!(stored, keys.encrypt_path("Projets/Été 2026/Compte rendu.md"));
        assert_eq!(keys.decrypt_path(&stored).unwrap(), "Projets/Été 2026/Compte rendu.md");
        assert_eq!(stored.split('/').count(), 3);
        // A folder is a prefix of what it contains.
        assert!(stored.starts_with(&format!("{}/", keys.encrypt_path("Projets"))));
        assert!(stored.is_ascii() && !stored.contains(['.', ' ', '=']));
        assert_eq!(keys.encrypt_path("a").len(), 23);

        let other = BrainKey::generate().derive();
        assert_ne!(stored, other.encrypt_path("Projets/Été 2026/Compte rendu.md"));
        assert_eq!(other.decrypt_path(&stored), Err(Error::Decrypt));
        let mut tampered = stored.clone().into_bytes();
        tampered[3] = if tampered[3] == b'A' { b'B' } else { b'A' };
        assert_eq!(keys.decrypt_path(std::str::from_utf8(&tampered).unwrap()), Err(Error::Decrypt));
        assert!(matches!(keys.decrypt_path("not base64!"), Err(Error::Format(_))));
    }

    #[test]
    fn hashes_are_deterministic_and_distinct_from_names() {
        let keys = BrainKey::generate().derive();
        let hash = "af1349b9f5f9a1a6a0404dea36dcc9499bcb25c9adc112b7cc9a93cae41f3262";
        let stored = keys.encrypt_hash(hash).unwrap();
        assert_eq!(stored, keys.encrypt_hash(hash).unwrap());
        assert_eq!(keys.decrypt_hash(&stored).unwrap(), hash);
        assert_eq!(keys.decrypt_path(&stored), Err(Error::Decrypt));
        assert!(matches!(keys.encrypt_hash("xyz"), Err(Error::Format(_))));
        assert_eq!(BrainKey::generate().derive().decrypt_hash(&stored), Err(Error::Decrypt));
    }
}
