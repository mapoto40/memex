//! A tantivy [`Directory`] that encrypts every file it stores.
//!
//! Tantivy writes each index file once, front to back, then only reads it,
//! at arbitrary offsets. Each file is therefore one [`crate::stream`] of
//! 4 KiB blocks: a read decrypts the blocks it touches and nothing else.
//! The file name is the associated data, so a file cannot stand in for
//! another one. File names and sizes stay visible (tantivy names segments
//! with random identifiers); everything inside, the schema and the list of
//! segments included, is encrypted.
//!
//! What changes compared with tantivy's memory-mapped directory: bytes
//! handed to tantivy are decrypted copies on the heap, not pages of the
//! file cache. Whatever tantivy keeps for the lifetime of a reader (term
//! dictionaries, field norms) is decrypted once when the reader opens and
//! then held in memory.

use crate::stream::{Encryptor, Header, StreamKey, HEADER_LEN, INDEX_BLOCK_LOG2};
use std::io::{self, Write};
use std::ops::Range;
use std::path::Path;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Arc;
use tantivy::directory::error::{DeleteError, LockError, OpenReadError, OpenWriteError};
use tantivy::directory::{
    AntiCallToken, Directory, DirectoryLock, FileHandle, Lock, OwnedBytes, TerminatingWrite, WatchCallback,
    WatchHandle, WritePtr,
};
use tantivy::HasLen;

/// How much an [`EncryptedDirectory`] decrypted so far.
#[derive(Debug, Default)]
pub struct ReadStats {
    reads: AtomicU64,
    bytes: AtomicU64,
}

impl ReadStats {
    /// `(read calls, plaintext bytes decrypted)` since the directory was created.
    pub fn snapshot(&self) -> (u64, u64) {
        (self.reads.load(Ordering::Relaxed), self.bytes.load(Ordering::Relaxed))
    }
}

/// Wraps another directory and encrypts what goes through.
#[derive(Clone)]
pub struct EncryptedDirectory {
    inner: Box<dyn Directory>,
    key: StreamKey,
    stats: Arc<ReadStats>,
}

impl EncryptedDirectory {
    pub fn new(inner: impl Into<Box<dyn Directory>>, key: StreamKey) -> EncryptedDirectory {
        EncryptedDirectory { inner: inner.into(), key, stats: Arc::default() }
    }

    pub fn stats(&self) -> Arc<ReadStats> {
        self.stats.clone()
    }
}

impl std::fmt::Debug for EncryptedDirectory {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "EncryptedDirectory({:?})", self.inner)
    }
}

fn aad(path: &Path) -> &[u8] {
    path.as_os_str().as_encoded_bytes()
}

fn invalid(err: crate::Error) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, err)
}

struct EncryptedFile {
    inner: Arc<dyn FileHandle>,
    key: StreamKey,
    header: Header,
    aad: Vec<u8>,
    plain_len: usize,
    stats: Arc<ReadStats>,
}

impl std::fmt::Debug for EncryptedFile {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "EncryptedFile({:?})", self.inner)
    }
}

impl HasLen for EncryptedFile {
    fn len(&self) -> usize {
        self.plain_len
    }
}

impl FileHandle for EncryptedFile {
    fn read_bytes(&self, range: Range<usize>) -> io::Result<OwnedBytes> {
        if range.start > range.end || range.end > self.plain_len {
            return Err(io::Error::new(io::ErrorKind::InvalidInput, "range outside of the file"));
        }
        if range.is_empty() {
            return Ok(OwnedBytes::empty());
        }
        let block = self.header.block_len();
        let (first, last) = (range.start / block, (range.end - 1) / block);
        let final_block = self.header.blocks(self.plain_len) - 1;
        let span = self.header.stored_range(first, self.plain_len).start
            ..self.header.stored_range(last, self.plain_len).end;
        let stored = self.inner.read_bytes(span.clone())?;
        let mut plain = Vec::with_capacity((last - first + 1) * block);
        for index in first..=last {
            let at = self.header.stored_range(index, self.plain_len);
            let piece = &stored[at.start - span.start..at.end - span.start];
            self.key
                .open_block(&self.header, &self.aad, index, index == final_block, piece, &mut plain)
                .map_err(invalid)?;
        }
        self.stats.reads.fetch_add(1, Ordering::Relaxed);
        self.stats.bytes.fetch_add(plain.len() as u64, Ordering::Relaxed);
        let offset = first * block;
        Ok(OwnedBytes::new(plain).slice(range.start - offset..range.end - offset))
    }
}

struct EncryptedWriter {
    inner: WritePtr,
    /// Taken when the stream is finished.
    encryptor: Option<Encryptor>,
    sealed: Vec<u8>,
}

impl Write for EncryptedWriter {
    fn write(&mut self, data: &[u8]) -> io::Result<usize> {
        let encryptor = self.encryptor.as_mut().ok_or_else(|| io::Error::other("file already closed"))?;
        self.sealed.clear();
        encryptor.update(data, &mut self.sealed);
        self.inner.write_all(&self.sealed)?;
        Ok(data.len())
    }

    /// Only complete blocks reach the underlying file before the end.
    fn flush(&mut self) -> io::Result<()> {
        self.inner.flush()
    }
}

impl TerminatingWrite for EncryptedWriter {
    fn terminate_ref(&mut self, token: AntiCallToken) -> io::Result<()> {
        if let Some(encryptor) = self.encryptor.take() {
            self.sealed.clear();
            encryptor.finish(&mut self.sealed);
            self.inner.write_all(&self.sealed)?;
        }
        self.inner.terminate_ref(token)
    }
}

impl Directory for EncryptedDirectory {
    fn get_file_handle(&self, path: &Path) -> Result<Arc<dyn FileHandle>, OpenReadError> {
        let inner = self.inner.get_file_handle(path)?;
        let fail = |err: io::Error| OpenReadError::wrap_io_error(err, path.to_path_buf());
        let stored_len = inner.len();
        let head = inner.read_bytes(0..HEADER_LEN.min(stored_len)).map_err(fail)?;
        let header = Header::parse(&head).map_err(|e| fail(invalid(e)))?;
        let plain_len = header.plain_len(stored_len).map_err(|e| fail(invalid(e)))?;
        Ok(Arc::new(EncryptedFile {
            inner,
            key: self.key.clone(),
            header,
            aad: aad(path).to_vec(),
            plain_len,
            stats: self.stats.clone(),
        }))
    }

    fn delete(&self, path: &Path) -> Result<(), DeleteError> {
        self.inner.delete(path)
    }

    fn exists(&self, path: &Path) -> Result<bool, OpenReadError> {
        self.inner.exists(path)
    }

    fn open_write(&self, path: &Path) -> Result<WritePtr, OpenWriteError> {
        let mut inner = self.inner.open_write(path)?;
        let (encryptor, header) = Encryptor::new(self.key.clone(), INDEX_BLOCK_LOG2, aad(path));
        inner.write_all(&header).map_err(|err| OpenWriteError::wrap_io_error(err, path.to_path_buf()))?;
        let writer = EncryptedWriter { inner, encryptor: Some(encryptor), sealed: Vec::new() };
        Ok(io::BufWriter::new(Box::new(writer)))
    }

    fn atomic_read(&self, path: &Path) -> Result<Vec<u8>, OpenReadError> {
        let stored = self.inner.atomic_read(path)?;
        self.key
            .decrypt(aad(path), &stored)
            .map_err(|err| OpenReadError::wrap_io_error(invalid(err), path.to_path_buf()))
    }

    fn atomic_write(&self, path: &Path, data: &[u8]) -> io::Result<()> {
        self.inner.atomic_write(path, &self.key.encrypt(INDEX_BLOCK_LOG2, aad(path), data))
    }

    fn sync_directory(&self) -> io::Result<()> {
        self.inner.sync_directory()
    }

    /// Lock files hold nothing: the wrapped directory handles them.
    fn acquire_lock(&self, lock: &Lock) -> Result<DirectoryLock, LockError> {
        self.inner.acquire_lock(lock)
    }

    fn watch(&self, callback: WatchCallback) -> tantivy::Result<WatchHandle> {
        self.inner.watch(callback)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::BrainKey;
    use tantivy::directory::{MmapDirectory, RamDirectory};

    fn key() -> StreamKey {
        BrainKey::generate().derive().index_key()
    }

    fn write(dir: &EncryptedDirectory, name: &str, data: &[u8], step: usize) {
        let mut writer = dir.open_write(Path::new(name)).unwrap();
        for piece in data.chunks(step.max(1)) {
            writer.write_all(piece).unwrap();
        }
        writer.terminate().unwrap();
    }

    fn data(len: usize) -> Vec<u8> {
        (0..len).map(|i| (i * 7 % 253) as u8).collect()
    }

    #[test]
    fn random_access_reads_match_the_plaintext() {
        let dir = EncryptedDirectory::new(RamDirectory::create(), key());
        for len in [0usize, 1, 4095, 4096, 4097, 8192, 50_000] {
            let plain = data(len);
            let name = format!("f{len}");
            write(&dir, &name, &plain, 1000);
            let file = dir.open_read(Path::new(&name)).unwrap();
            assert_eq!(file.len(), len);
            assert_eq!(file.read_bytes().unwrap().as_slice(), plain);
            for (from, to) in
                [(0, 1), (4090, 4100), (4096, 8192), (len / 2, len), (len.saturating_sub(1), len)]
            {
                if from < to && to <= len {
                    let got = file.read_bytes_slice(from..to).unwrap();
                    assert_eq!(got.as_slice(), &plain[from..to], "{from}..{to} of {len}");
                }
            }
        }
    }

    #[test]
    fn nothing_readable_reaches_the_wrapped_directory() {
        let ram = RamDirectory::create();
        let dir = EncryptedDirectory::new(ram.clone(), key());
        let secret = b"the quick brown fox jumps over the lazy dog".repeat(300);
        write(&dir, "seg.store", &secret, 777);
        dir.atomic_write(Path::new("meta.json"), b"{\"secret-schema\":true}").unwrap();

        let stored = ram.open_read(Path::new("seg.store")).unwrap().read_bytes().unwrap();
        assert!(stored.len() > secret.len());
        assert!(!stored.as_slice().windows(9).any(|w| w == b"brown fox"));
        let meta = ram.atomic_read(Path::new("meta.json")).unwrap();
        assert!(!meta.windows(6).any(|w| w == b"secret"));
        assert_eq!(dir.atomic_read(Path::new("meta.json")).unwrap(), b"{\"secret-schema\":true}");
    }

    #[test]
    fn wrong_key_tampering_and_swapped_files_fail() {
        let ram = RamDirectory::create();
        let dir = EncryptedDirectory::new(ram.clone(), key());
        write(&dir, "a", &data(10_000), 512);
        write(&dir, "b", &data(10_000), 512);
        dir.atomic_write(Path::new("meta.json"), b"{}").unwrap();

        let other = EncryptedDirectory::new(ram.clone(), key());
        assert!(other.open_read(Path::new("a")).unwrap().read_bytes().is_err());
        assert!(other.atomic_read(Path::new("meta.json")).is_err());

        // The content of `b` put in place of `a`.
        let b = ram.open_read(Path::new("b")).unwrap().read_bytes().unwrap();
        ram.delete(Path::new("a")).unwrap();
        let mut writer = ram.open_write(Path::new("a")).unwrap();
        writer.write_all(b.as_slice()).unwrap();
        writer.terminate().unwrap();
        assert!(dir.open_read(Path::new("a")).unwrap().read_bytes().is_err());

        // One flipped bit only breaks the block it is in.
        let mut bytes = b.as_slice().to_vec();
        bytes[HEADER_LEN + 5000] ^= 1;
        ram.delete(Path::new("b")).unwrap();
        let mut writer = ram.open_write(Path::new("b")).unwrap();
        writer.write_all(&bytes).unwrap();
        writer.terminate().unwrap();
        let file = dir.open_read(Path::new("b")).unwrap();
        assert!(file.read_bytes_slice(4096..8192).is_err());
        assert_eq!(file.read_bytes_slice(0..4096).unwrap().as_slice(), &data(10_000)[..4096]);

        // A file that is not a stream at all.
        ram.atomic_write(Path::new("plain"), b"hello").unwrap();
        assert!(dir.open_read(Path::new("plain")).is_err());
    }

    /// The real thing: an index written, committed, merged, reopened and
    /// searched through the wrapper, on disk.
    #[test]
    fn a_tantivy_index_lives_in_it() {
        use tantivy::collector::{Count, TopDocs};
        use tantivy::query::QueryParser;
        use tantivy::schema::{Schema, Value, STORED, TEXT};
        use tantivy::{doc, Index, IndexWriter, TantivyDocument};

        let tmp = tempfile::tempdir().unwrap();
        let index_key = key();
        let open =
            |key: &StreamKey| EncryptedDirectory::new(MmapDirectory::open(tmp.path()).unwrap(), key.clone());
        let mut schema = Schema::builder();
        let title = schema.add_text_field("title", TEXT | STORED);
        let body = schema.add_text_field("body", TEXT | STORED);
        let schema = schema.build();

        {
            let index = Index::open_or_create(open(&index_key), schema.clone()).unwrap();
            let mut writer: IndexWriter = index.writer_with_num_threads(1, 20_000_000).unwrap();
            for round in 0..4 {
                for i in 0..300 {
                    writer
                        .add_document(doc!(
                            title => format!("note {round}-{i}"),
                            body => format!("zanzibar number{i} {}", "filler words here ".repeat(40)),
                        ))
                        .unwrap();
                }
                writer.commit().unwrap();
            }
            let segments = index.searchable_segment_ids().unwrap();
            assert!(segments.len() > 1);
            writer.merge(&segments).wait().unwrap();
            writer.wait_merging_threads().unwrap();
        }

        // Reopened from disk with the same key.
        let directory = open(&index_key);
        let stats = directory.stats();
        let index = Index::open(directory).unwrap();
        let searcher = index.reader().unwrap().searcher();
        let parser = QueryParser::for_index(&index, vec![title, body]);
        assert_eq!(searcher.search(&parser.parse_query("zanzibar").unwrap(), &Count).unwrap(), 1200);
        let top = searcher
            .search(&parser.parse_query("number42").unwrap(), &TopDocs::with_limit(10).order_by_score())
            .unwrap();
        assert_eq!(top.len(), 4);
        let found: TantivyDocument = searcher.doc(top[0].1).unwrap();
        assert!(found.get_first(title).unwrap().as_str().unwrap().ends_with("-42"));
        assert!(stats.snapshot().1 > 0);

        // On disk: no word of the documents, in any file.
        for entry in std::fs::read_dir(tmp.path()).unwrap() {
            let bytes = std::fs::read(entry.unwrap().path()).unwrap();
            assert!(!bytes.windows(8).any(|w| w == b"zanzibar" || w == b"filler w"));
        }

        // Another key cannot even open it.
        assert!(Index::open(open(&key())).is_err());
    }
}
