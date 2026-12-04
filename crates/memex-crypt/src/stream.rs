//! Encryption of a byte stream in independent blocks.
//!
//! A stream is a header followed by blocks of a fixed plaintext size, each
//! sealed with XChaCha20-Poly1305. Any block can be opened without the
//! others, which gives random access (the search index) and bounded memory
//! (large files).
//!
//! ```text
//! "MXE1" | log2(block size) | 16 random bytes | block 0 | tag | block 1 | tag | …
//! nonce of a block = the 16 random bytes | block number (7 bytes LE) | 1 if last else 0
//! ```
//!
//! The nonce makes blocks impossible to reorder, and the "last" flag makes
//! a stream cut at a block boundary fail to open. An empty stream still
//! holds one (empty) block. Streams are written once: changing a file means
//! writing a new stream with a new random prefix.

use crate::{random, Error, Result};
use chacha20poly1305::aead::{AeadInPlace, KeyInit};
use chacha20poly1305::{Tag, XChaCha20Poly1305, XNonce};
use std::ops::Range;

const MAGIC: &[u8; 4] = b"MXE1";
/// Length of the Poly1305 tag that follows every block.
pub const TAG_LEN: usize = 16;
/// Length of the stream header.
pub const HEADER_LEN: usize = MAGIC.len() + 1 + 16;
/// Block size for file contents: 64 KiB.
pub const CONTENT_BLOCK_LOG2: u8 = 16;
/// Block size for search index files, read in small pieces: 4 KiB.
pub const INDEX_BLOCK_LOG2: u8 = 12;

/// A key for streams.
#[derive(Clone)]
pub struct StreamKey(XChaCha20Poly1305);

/// The header of a stream: enough to locate and open any block.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Header {
    prefix: [u8; 16],
    block_log2: u8,
}

impl Header {
    fn new(block_log2: u8) -> Header {
        assert!((10..=24).contains(&block_log2), "block size out of range");
        Header { prefix: random(), block_log2 }
    }

    pub fn parse(bytes: &[u8]) -> Result<Header> {
        if bytes.len() < HEADER_LEN || &bytes[..4] != MAGIC {
            return Err(Error::Format("not an encrypted stream"));
        }
        let block_log2 = bytes[4];
        if !(10..=24).contains(&block_log2) {
            return Err(Error::Format("block size out of range"));
        }
        let prefix = bytes[5..HEADER_LEN].try_into().expect("16 bytes");
        Ok(Header { prefix, block_log2 })
    }

    fn to_bytes(self) -> [u8; HEADER_LEN] {
        let mut out = [0u8; HEADER_LEN];
        out[..4].copy_from_slice(MAGIC);
        out[4] = self.block_log2;
        out[5..].copy_from_slice(&self.prefix);
        out
    }

    /// Plaintext bytes per block.
    pub fn block_len(&self) -> usize {
        1 << self.block_log2
    }

    /// Plaintext length of a stream stored in `stored_len` bytes.
    pub fn plain_len(&self, stored_len: usize) -> Result<usize> {
        let truncated = Error::Format("truncated stream");
        let body = stored_len.checked_sub(HEADER_LEN).ok_or(truncated.clone())?;
        let stored_block = self.block_len() + TAG_LEN;
        let blocks = body.div_ceil(stored_block);
        if blocks == 0 || body - (blocks - 1) * stored_block < TAG_LEN {
            return Err(truncated);
        }
        Ok(body - blocks * TAG_LEN)
    }

    /// Number of blocks of a stream of `plain_len` bytes.
    pub fn blocks(&self, plain_len: usize) -> usize {
        plain_len.div_ceil(self.block_len()).max(1)
    }

    /// Where block `index` (tag included) lies in the stored stream.
    pub fn stored_range(&self, index: usize, plain_len: usize) -> Range<usize> {
        let block = self.block_len();
        let start = HEADER_LEN + index * (block + TAG_LEN);
        let len = (plain_len - (index * block).min(plain_len)).min(block);
        start..start + len + TAG_LEN
    }

    fn nonce(&self, index: u64, last: bool) -> XNonce {
        let mut nonce = [0u8; 24];
        nonce[..16].copy_from_slice(&self.prefix);
        nonce[16..23].copy_from_slice(&index.to_le_bytes()[..7]);
        nonce[23] = u8::from(last);
        nonce.into()
    }
}

impl StreamKey {
    pub fn new(key: &[u8; 32]) -> StreamKey {
        StreamKey(XChaCha20Poly1305::new(key.into()))
    }

    /// Appends block `index` of `plain`, sealed, to `out`.
    fn seal_block(
        &self,
        header: &Header,
        aad: &[u8],
        index: u64,
        last: bool,
        plain: &[u8],
        out: &mut Vec<u8>,
    ) {
        let start = out.len();
        out.extend_from_slice(plain);
        let tag = self
            .0
            .encrypt_in_place_detached(&header.nonce(index, last), aad, &mut out[start..])
            .expect("a block cannot exceed the cipher's limit");
        out.extend_from_slice(&tag);
    }

    /// Opens one stored block (as located by [`Header::stored_range`]) and
    /// appends its plaintext to `out`. `last` must say whether it is the
    /// final block of the stream.
    pub fn open_block(
        &self,
        header: &Header,
        aad: &[u8],
        index: usize,
        last: bool,
        stored: &[u8],
        out: &mut Vec<u8>,
    ) -> Result<()> {
        let len = stored.len().checked_sub(TAG_LEN).ok_or(Error::Format("truncated stream"))?;
        let (block, tag) = stored.split_at(len);
        let start = out.len();
        out.extend_from_slice(block);
        let opened = self.0.decrypt_in_place_detached(
            &header.nonce(index as u64, last),
            aad,
            &mut out[start..],
            Tag::from_slice(tag),
        );
        if opened.is_err() {
            out.truncate(start);
            return Err(Error::Decrypt);
        }
        Ok(())
    }

    /// Encrypts a whole buffer. `aad` identifies what the stream is; the
    /// same value must be given to open it.
    pub fn encrypt(&self, block_log2: u8, aad: &[u8], plain: &[u8]) -> Vec<u8> {
        let (mut encryptor, header) = Encryptor::new(self.clone(), block_log2, aad);
        let blocks = plain.len().div_ceil(encryptor.header.block_len()).max(1);
        let mut out = Vec::with_capacity(HEADER_LEN + plain.len() + blocks * TAG_LEN);
        out.extend_from_slice(&header);
        encryptor.update(plain, &mut out);
        encryptor.finish(&mut out);
        out
    }

    /// Decrypts a whole stream.
    pub fn decrypt(&self, aad: &[u8], stored: &[u8]) -> Result<Vec<u8>> {
        let header = Header::parse(stored)?;
        let plain_len = header.plain_len(stored.len())?;
        let blocks = header.blocks(plain_len);
        let mut out = Vec::with_capacity(plain_len);
        for index in 0..blocks {
            let range = header.stored_range(index, plain_len);
            self.open_block(&header, aad, index, index + 1 == blocks, &stored[range], &mut out)?;
        }
        Ok(out)
    }
}

/// Encrypts a stream piece by piece, holding at most one block.
pub struct Encryptor {
    key: StreamKey,
    header: Header,
    aad: Vec<u8>,
    /// Plaintext not sealed yet. A full block is held back until more data
    /// arrives, because the last block is sealed differently.
    pending: Vec<u8>,
    index: u64,
}

impl Encryptor {
    /// Returns the encryptor and the header to write first.
    pub fn new(key: StreamKey, block_log2: u8, aad: &[u8]) -> (Encryptor, [u8; HEADER_LEN]) {
        let header = Header::new(block_log2);
        let pending = Vec::with_capacity(header.block_len());
        (Encryptor { key, header, aad: aad.to_vec(), pending, index: 0 }, header.to_bytes())
    }

    /// Takes more plaintext; appends to `out` the blocks that are complete.
    pub fn update(&mut self, mut data: &[u8], out: &mut Vec<u8>) {
        let block = self.header.block_len();
        while !data.is_empty() {
            if self.pending.len() == block {
                self.key.seal_block(&self.header, &self.aad, self.index, false, &self.pending, out);
                self.index += 1;
                self.pending.clear();
            }
            let take = (block - self.pending.len()).min(data.len());
            self.pending.extend_from_slice(&data[..take]);
            data = &data[take..];
        }
    }

    /// Appends the last block to `out`.
    pub fn finish(self, out: &mut Vec<u8>) {
        self.key.seal_block(&self.header, &self.aad, self.index, true, &self.pending, out);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const LOG2: u8 = 10;
    const BLOCK: usize = 1 << LOG2;

    fn key() -> StreamKey {
        StreamKey::new(&[9; 32])
    }

    fn data(len: usize) -> Vec<u8> {
        (0..len).map(|i| (i * 31 % 251) as u8).collect()
    }

    const SIZES: [usize; 9] = [0, 1, BLOCK - 1, BLOCK, BLOCK + 1, 2 * BLOCK, 3 * BLOCK - 7, 5 * BLOCK, 9000];

    #[test]
    fn round_trips_at_every_boundary() {
        for len in SIZES {
            let plain = data(len);
            let stored = key().encrypt(LOG2, b"file", &plain);
            let header = Header::parse(&stored).unwrap();
            assert_eq!(header.plain_len(stored.len()).unwrap(), len);
            assert_eq!(stored.len(), HEADER_LEN + len + header.blocks(len) * TAG_LEN);
            assert_eq!(key().decrypt(b"file", &stored).unwrap(), plain, "len {len}");
        }
    }

    #[test]
    fn piecewise_encryption_matches_any_split() {
        let plain = data(5 * BLOCK + 13);
        for step in [1, 7, BLOCK - 1, BLOCK, BLOCK + 1, 3 * BLOCK] {
            let (mut encryptor, header) = Encryptor::new(key(), LOG2, b"file");
            let mut stored = header.to_vec();
            for piece in plain.chunks(step) {
                encryptor.update(piece, &mut stored);
            }
            encryptor.finish(&mut stored);
            assert_eq!(key().decrypt(b"file", &stored).unwrap(), plain, "step {step}");
        }
    }

    #[test]
    fn blocks_open_independently() {
        let plain = data(3 * BLOCK + 100);
        let stored = key().encrypt(LOG2, b"file", &plain);
        let header = Header::parse(&stored).unwrap();
        let mut out = Vec::new();
        let range = header.stored_range(2, plain.len());
        key().open_block(&header, b"file", 2, false, &stored[range], &mut out).unwrap();
        assert_eq!(out, plain[2 * BLOCK..3 * BLOCK]);
        // A block does not open at another position, nor as the last one.
        let range = header.stored_range(2, plain.len());
        assert_eq!(
            key().open_block(&header, b"file", 1, false, &stored[range.clone()], &mut out),
            Err(Error::Decrypt)
        );
        assert_eq!(
            key().open_block(&header, b"file", 2, true, &stored[range], &mut out),
            Err(Error::Decrypt)
        );
        assert_eq!(out.len(), BLOCK, "a failed block leaves nothing behind");
    }

    #[test]
    fn wrong_key_or_context_fails() {
        let stored = key().encrypt(LOG2, b"file", &data(3000));
        assert_eq!(StreamKey::new(&[8; 32]).decrypt(b"file", &stored), Err(Error::Decrypt));
        assert_eq!(key().decrypt(b"other", &stored), Err(Error::Decrypt));
    }

    #[test]
    fn every_modified_byte_is_detected() {
        let stored = key().encrypt(LOG2, b"file", &data(2 * BLOCK + 5));
        for i in 0..stored.len() {
            let mut bad = stored.clone();
            bad[i] ^= 0x01;
            assert!(key().decrypt(b"file", &bad).is_err(), "byte {i}");
        }
    }

    #[test]
    fn truncation_extension_and_reordering_are_detected() {
        let plain = data(3 * BLOCK);
        let stored = key().encrypt(LOG2, b"file", &plain);
        let stored_block = BLOCK + TAG_LEN;
        // Cut at a block boundary, in a block, and down to nothing.
        for cut in
            [HEADER_LEN + 2 * stored_block, HEADER_LEN + stored_block + 5, HEADER_LEN + 3, HEADER_LEN, 3]
        {
            assert!(key().decrypt(b"file", &stored[..cut]).is_err(), "cut {cut}");
        }
        // Blocks appended after the end.
        let mut longer = stored.clone();
        longer.extend_from_slice(&stored[HEADER_LEN..HEADER_LEN + stored_block]);
        assert_eq!(key().decrypt(b"file", &longer), Err(Error::Decrypt));
        // Two blocks swapped.
        let mut swapped = stored.clone();
        let (a, b) = (HEADER_LEN, HEADER_LEN + stored_block);
        swapped[a..a + stored_block].copy_from_slice(&stored[b..b + stored_block]);
        swapped[b..b + stored_block].copy_from_slice(&stored[a..a + stored_block]);
        assert_eq!(key().decrypt(b"file", &swapped), Err(Error::Decrypt));
        // A block from another stream under the same key.
        let other = key().encrypt(LOG2, b"file", &plain);
        let mut spliced = stored.clone();
        spliced[a..a + stored_block].copy_from_slice(&other[a..a + stored_block]);
        assert_eq!(key().decrypt(b"file", &spliced), Err(Error::Decrypt));
    }

    #[test]
    fn same_plaintext_never_encrypts_the_same_way() {
        assert_ne!(key().encrypt(LOG2, b"f", b"same"), key().encrypt(LOG2, b"f", b"same"));
    }
}
