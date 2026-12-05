//! The keys of one open brain, ready to translate what is stored.

use crate::stream::StreamKey;
use crate::{BrainKey, BrainKeys, Error, Result};
use std::collections::HashMap;
use std::sync::RwLock;

/// Longest name of a file or folder in an encrypted brain, in bytes: its
/// stored form must fit the 255 bytes file systems allow.
pub const MAX_NAME_BYTES: usize = 175;
/// Longest stored path, well under what operating systems accept.
const MAX_STORED_PATH: usize = 3072;
/// Names remembered per direction before the memory is dropped.
const MAX_REMEMBERED: usize = 200_000;

/// Encrypts and decrypts the paths, hashes, files and values of one brain.
///
/// Path segments are remembered in both directions once translated, so a
/// listing of thousands of files decrypts each distinct name once for as
/// long as the brain stays open.
pub struct BrainCipher {
    brain_id: String,
    fingerprint: [u8; 16],
    keys: BrainKeys,
    to_stored: RwLock<HashMap<Box<str>, Box<str>>>,
    to_plain: RwLock<HashMap<Box<str>, Box<str>>>,
}

impl BrainCipher {
    pub fn new(brain_id: &str, key: &BrainKey) -> BrainCipher {
        BrainCipher {
            brain_id: brain_id.to_string(),
            fingerprint: key.fingerprint(),
            keys: key.derive(),
            to_stored: RwLock::default(),
            to_plain: RwLock::default(),
        }
    }

    pub fn brain_id(&self) -> &str {
        &self.brain_id
    }

    /// Fingerprint of the key this cipher was made from.
    pub fn fingerprint(&self) -> [u8; 16] {
        self.fingerprint
    }

    /// Key of the search index files.
    pub fn index_key(&self) -> StreamKey {
        self.keys.index_key()
    }

    fn remember(map: &RwLock<HashMap<Box<str>, Box<str>>>, from: &str, to: &str) {
        let mut map = map.write().unwrap_or_else(|p| p.into_inner());
        if map.len() >= MAX_REMEMBERED {
            map.clear();
        }
        map.insert(from.into(), to.into());
    }

    fn stored_segment(&self, plain: &str) -> Result<String> {
        if let Some(stored) = self.to_stored.read().unwrap_or_else(|p| p.into_inner()).get(plain) {
            return Ok(stored.to_string());
        }
        if plain.len() > MAX_NAME_BYTES {
            return Err(Error::NameTooLong);
        }
        let stored = self.keys.encrypt_segment(plain);
        Self::remember(&self.to_stored, plain, &stored);
        Ok(stored)
    }

    fn plain_segment(&self, stored: &str) -> Result<String> {
        if let Some(plain) = self.to_plain.read().unwrap_or_else(|p| p.into_inner()).get(stored) {
            return Ok(plain.to_string());
        }
        let plain = self.keys.decrypt_segment(stored)?;
        Self::remember(&self.to_plain, stored, &plain);
        Ok(plain)
    }

    /// The stored form of a brain-relative path. The root stays empty, and
    /// a folder stays a prefix of what it contains.
    pub fn store_path(&self, plain: &str) -> Result<String> {
        if plain.is_empty() {
            return Ok(String::new());
        }
        let mut out = String::with_capacity(plain.len() * 2);
        for segment in plain.split('/') {
            if !out.is_empty() {
                out.push('/');
            }
            out.push_str(&self.stored_segment(segment)?);
        }
        if out.len() > MAX_STORED_PATH {
            return Err(Error::NameTooLong);
        }
        Ok(out)
    }

    pub fn plain_path(&self, stored: &str) -> Result<String> {
        if stored.is_empty() {
            return Ok(String::new());
        }
        let mut out = String::with_capacity(stored.len());
        for segment in stored.split('/') {
            if !out.is_empty() {
                out.push('/');
            }
            out.push_str(&self.plain_segment(segment)?);
        }
        Ok(out)
    }

    /// The stored form of a content hash (hexadecimal).
    pub fn store_hash(&self, hash: &str) -> Result<String> {
        self.keys.encrypt_hash(hash)
    }

    pub fn plain_hash(&self, stored: &str) -> Result<String> {
        self.keys.decrypt_hash(stored)
    }

    fn context(&self, kind: &str, place: &str) -> Vec<u8> {
        let mut out = Vec::with_capacity(kind.len() + self.brain_id.len() + place.len() + 2);
        out.extend_from_slice(kind.as_bytes());
        out.push(0);
        out.extend_from_slice(self.brain_id.as_bytes());
        out.push(0);
        out.extend_from_slice(place.as_bytes());
        out
    }

    /// Encrypts the content of the file at `stored_path`. The brain and the
    /// path are bound to the result: it opens nowhere else.
    pub fn seal_file(&self, stored_path: &str, plain: &[u8]) -> Vec<u8> {
        self.keys.seal_file(&self.context("file", stored_path), plain)
    }

    pub fn open_file(&self, stored_path: &str, stored: &[u8]) -> Result<Vec<u8>> {
        self.keys.open_file(&self.context("file", stored_path), stored)
    }

    /// Encrypts a small value of the given `kind`, bound to `place`.
    pub fn seal_value(&self, kind: &str, place: &str, plain: &[u8]) -> Vec<u8> {
        self.keys.seal_blob(&self.context(kind, place), plain)
    }

    pub fn open_value(&self, kind: &str, place: &str, sealed: &[u8]) -> Result<Vec<u8>> {
        self.keys.open_blob(&self.context(kind, place), sealed)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn paths_keep_their_shape_and_their_limits() {
        let key = BrainKey::generate();
        let cipher = BrainCipher::new("b1", &key);
        assert_eq!(cipher.store_path("").unwrap(), "");
        assert_eq!(cipher.plain_path("").unwrap(), "");
        let stored = cipher.store_path("Clients/Été/brief.md").unwrap();
        assert_eq!(stored.split('/').count(), 3);
        assert!(stored.starts_with(&format!("{}/", cipher.store_path("Clients").unwrap())));
        // Remembered or not, the answer is the same, also for another
        // cipher of the same key.
        assert_eq!(stored, cipher.store_path("Clients/Été/brief.md").unwrap());
        let again = BrainCipher::new("b1", &key);
        assert_eq!(again.plain_path(&stored).unwrap(), "Clients/Été/brief.md");
        assert_eq!(again.fingerprint(), cipher.fingerprint());

        let longest = "n".repeat(MAX_NAME_BYTES);
        assert_eq!(cipher.store_path(&longest).unwrap().len(), 255);
        assert_eq!(cipher.store_path(&format!("{longest}x")), Err(Error::NameTooLong));
        let deep = vec!["d"; 200].join("/");
        assert_eq!(cipher.store_path(&deep), Err(Error::NameTooLong));

        let other = BrainCipher::new("b1", &BrainKey::generate());
        assert_eq!(other.plain_path(&stored), Err(Error::Decrypt));
        assert!(other.plain_path("not a stored name").is_err());
    }

    #[test]
    fn files_and_values_open_only_where_they_were_sealed() {
        let key = BrainKey::generate();
        let cipher = BrainCipher::new("b1", &key);
        let sealed = cipher.seal_file("a/b", b"content");
        assert_eq!(cipher.open_file("a/b", &sealed).unwrap(), b"content");
        assert_eq!(cipher.open_file("a/c", &sealed), Err(Error::Decrypt));
        // Same key under another brain id: the place differs.
        assert_eq!(BrainCipher::new("b2", &key).open_file("a/b", &sealed), Err(Error::Decrypt));

        let value = cipher.seal_value("links", "a/b", b"[]");
        assert_eq!(cipher.open_value("links", "a/b", &value).unwrap(), b"[]");
        assert_eq!(cipher.open_value("vector", "a/b", &value), Err(Error::Decrypt));
        assert_eq!(cipher.open_value("links", "a/c", &value), Err(Error::Decrypt));
        assert!(cipher.open_file("a/b", &value).is_err());
    }
}
