//! What would encryption at rest cost? Plaintext against encrypted, on a
//! generated brain, operation by operation.
//!
//! ```text
//! cargo test -p memex-crypt --release --test bench -- --ignored --nocapture
//! ```
//!
//! Environment:
//! - `MEMEX_BENCH_NOTES`: number of files in the brain (default 5000);
//! - `MEMEX_BENCH_DIR`: where the brains are built (default: the system's
//!   temporary directory; must be a real disk for the cold measurements);
//! - `MEMEX_BENCH_MODEL`: directory of an installed embedding model. Without
//!   it the deterministic test embedder is used and the report says so.
//!
//! Cold measurements drop the operating system's file cache before each
//! sample (`/proc/sys/vm/drop_caches`, Linux, root); they are skipped, and
//! reported as such, where that is not possible.
//!
//! Both arms run the same code, written here from the product's building
//! blocks: the real `Vault` (files and git history), `Store` (SQLite),
//! `SearchIndex` (tantivy schema, analyzer and queries), chunker, embedder
//! and vector scan. Only the orchestration around them stands in for
//! `memex-service`, which knows nothing about encryption; a last section
//! runs the real `Service` on the same plaintext brain to show how close
//! the stand-in is. The encrypted arm stores encrypted paths and hashes in
//! the database and the vault, encrypted contents in the vault and the git
//! history, and its index in an `EncryptedDirectory`.

use memex_core::{content_hash, Brain, ChangeOp, Grant, Level, NotePath, Principal, Role, User, Via};
use memex_crypt::directory::{EncryptedDirectory, ReadStats};
use memex_crypt::{derive_password_keys, AccountSecret, BrainKey, BrainKeys, KdfParams};
use memex_embed::{chunk_markdown, vector, ChunkOptions, Embedder, NoteContext, StaticModel};
use memex_search::links::{extract_links, extract_tags, title_of};
use memex_search::SearchIndex;
use memex_service::{Service, WriteMode};
use memex_store::{EmbeddingRow, NewChange, NewEmbedding, Store};
use memex_vault::{Author, FileOp, Vault};
use std::collections::{BTreeMap, HashMap};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Instant;
use tantivy::directory::MmapDirectory;

/// The owner's limit on what encryption may add to a response.
const BUDGET_MS: f64 = 400.0;
const BRAIN_SLUG: &str = "bench";

// ---------------------------------------------------------------------------
// Deterministic corpus
// ---------------------------------------------------------------------------

struct Rng(u64);

impl Rng {
    fn next(&mut self) -> u64 {
        self.0 = self.0.wrapping_add(0x9e37_79b9_7f4a_7c15);
        let mut z = self.0;
        z = (z ^ (z >> 30)).wrapping_mul(0xbf58_476d_1ce4_e5b9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94d0_49bb_1331_11eb);
        z ^ (z >> 31)
    }

    fn below(&mut self, n: usize) -> usize {
        (self.next() % n as u64) as usize
    }

    fn range(&mut self, from: usize, to: usize) -> usize {
        from + self.below(to - from)
    }

    /// An index in `0..n` following Zipf's law: a few values come up all
    /// the time, most of them rarely, like words in a text.
    fn zipf(&mut self, n: usize) -> usize {
        let u = (self.next() >> 11) as f64 / (1u64 << 53) as f64;
        (((n as f64).powf(u)) as usize).clamp(1, n) - 1
    }
}

struct Corpus {
    files: Vec<(String, Vec<u8>)>,
    /// Indexes into `files`, by kind.
    small: Vec<usize>,
    medium: Vec<usize>,
    large: Vec<usize>,
    /// Two consecutive words taken from notes: specific queries.
    queries: Vec<String>,
    /// Frequent single words: queries with many results.
    broad: Vec<String>,
    folder: String,
}

fn vocabulary(rng: &mut Rng) -> Vec<String> {
    const SYLLABLES: &[&str] = &[
        "ba", "ce", "di", "fo", "gu", "ha", "je", "ki", "lo", "mu", "na", "pe", "qui", "ro", "su", "ta",
        "ve", "wi", "xo", "yu", "za", "bre", "cli", "dro", "fla", "gri", "plo", "stu", "tra", "vel", "mon",
        "ter", "lin", "sar", "que", "ment", "tion", "al", "er", "is", "ou", "an", "él", "ço",
    ];
    let mut seen = std::collections::HashSet::new();
    let mut words = Vec::new();
    while words.len() < 20_000 {
        let word: String = (0..rng.range(1, 5)).map(|_| SYLLABLES[rng.below(SYLLABLES.len())]).collect();
        if seen.insert(word.clone()) {
            words.push(word);
        }
    }
    words
}

fn markdown(rng: &mut Rng, words: &[String], titles: &[String], title: &str, target: usize) -> String {
    let mut text = String::with_capacity(target + 512);
    if rng.below(3) == 0 {
        text.push_str(&format!("---\ntags: [{}, {}]\n---\n", words[rng.below(200)], words[rng.below(200)]));
    }
    text.push_str(&format!("# {title}\n\n"));
    while text.len() < target {
        if rng.below(4) == 0 {
            text.push_str(&format!(
                "## {} {}\n\n",
                words[rng.zipf(words.len())],
                words[rng.zipf(words.len())]
            ));
        }
        for i in 0..rng.range(40, 120) {
            match rng.below(60) {
                0 => text.push_str(&format!("[[{}]] ", titles[rng.below(titles.len())])),
                1 => text.push_str(&format!("#{} ", words[rng.below(200)])),
                _ => {
                    text.push_str(&words[rng.zipf(words.len())]);
                    text.push_str(if i % 13 == 12 { ". " } else { " " });
                }
            }
        }
        text.push_str("\n\n");
    }
    text
}

/// Mostly notes of 1 to 10 kB, 2 % of 100 to 300 kB, and 0.4 % binary
/// attachments of 1 to 5 MB, in 200 folders two levels deep.
fn corpus(count: usize) -> Corpus {
    let mut rng = Rng(0x006d_656d_6578);
    let words = vocabulary(&mut rng);
    let attachments = (count / 250).max(2);
    let big = (count / 50).max(2);
    let titles: Vec<String> = (0..count)
        .map(|i| format!("{} {} {i}", words[rng.below(words.len())], words[rng.below(words.len())]))
        .collect();
    let mut out = Corpus {
        files: Vec::with_capacity(count),
        small: Vec::new(),
        medium: Vec::new(),
        large: Vec::new(),
        queries: Vec::new(),
        broad: (10..40).map(|rank| words[rank].clone()).collect(),
        folder: "area-03/topic-4".to_string(),
    };
    for (i, title) in titles.iter().enumerate() {
        if i < attachments {
            let mut bytes = vec![0u8; rng.range(1 << 20, 5 << 20)];
            for chunk in bytes.chunks_mut(8) {
                chunk.copy_from_slice(&rng.next().to_le_bytes()[..chunk.len()]);
            }
            out.large.push(i);
            out.files.push((format!("attachments/scan-{i}.bin"), bytes));
            continue;
        }
        let target = if i < attachments + big {
            out.medium.push(i);
            rng.range(100_000, 300_000)
        } else {
            out.small.push(i);
            rng.range(1_000, 10_000)
        };
        let text = markdown(&mut rng, &words, &titles, title, target);
        if out.queries.len() < 400 && i % 7 == 0 {
            let plain: Vec<&str> = text
                .split_whitespace()
                .filter(|w| w.chars().all(char::is_alphabetic) && w.len() > 3)
                .collect();
            let at = rng.below(plain.len() - 1);
            out.queries.push(format!("{} {}", plain[at], plain[at + 1]));
        }
        let folder = format!("area-{:02}/topic-{}", i % 20, (i / 20) % 10);
        out.files.push((format!("{folder}/{title}.md"), text.into_bytes()));
    }
    out
}

// ---------------------------------------------------------------------------
// One brain, plaintext or encrypted
// ---------------------------------------------------------------------------

/// The embedding vectors of a brain, as `Semantic::vectors` lays them out.
struct Vectors {
    paths: Vec<String>,
    rows: Vec<u32>,
    data: Vec<f32>,
}

struct Arm {
    root: PathBuf,
    keys: Option<Arc<BrainKeys>>,
    store: Store,
    vault: Vault,
    index: SearchIndex,
    index_reads: Option<Arc<ReadStats>>,
    brain: Brain,
}

fn author() -> Author {
    Author { name: "Bench".into(), email: "bench@users.memex.invalid".into() }
}

fn is_text(path: &str) -> bool {
    path.ends_with(".md")
}

impl Arm {
    fn create(root: &Path, keys: Option<Arc<BrainKeys>>) -> Arm {
        std::fs::create_dir_all(root).unwrap();
        let store = Store::open(&root.join("memex.db")).unwrap();
        let user = User {
            id: memex_core::new_id(),
            email: "bench@example.test".into(),
            name: "Bench".into(),
            role: Role::Admin,
            locale: "en".into(),
            disabled: false,
            created_at: memex_core::now(),
        };
        store.create_user(&user, "x").unwrap();
        let brain = Brain {
            id: memex_core::new_id(),
            slug: BRAIN_SLUG.into(),
            name: "Bench".into(),
            created_by: user.id,
            created_at: memex_core::now(),
            seq: 0,
        };
        store.create_brain(&brain).unwrap();
        drop(store);
        Arm::open(root, keys)
    }

    /// What the first request after a server start pays for.
    fn open(root: &Path, keys: Option<Arc<BrainKeys>>) -> Arm {
        let store = Store::open(&root.join("memex.db")).unwrap();
        let brain = store.get_brain(BRAIN_SLUG).unwrap().unwrap();
        let vault = Vault::open(&root.join("brains").join(BRAIN_SLUG), &root.join("history.git")).unwrap();
        let index_dir = root.join("index");
        std::fs::create_dir_all(&index_dir).unwrap();
        let (index, index_reads) = match &keys {
            None => (SearchIndex::open(&index_dir).unwrap(), None),
            Some(keys) => {
                let directory =
                    EncryptedDirectory::new(MmapDirectory::open(&index_dir).unwrap(), keys.index_key());
                let stats = directory.stats();
                (SearchIndex::open_in(directory).unwrap(), Some(stats))
            }
        };
        Arm { root: root.to_path_buf(), keys, store, vault, index, index_reads, brain }
    }

    // What is stored in place of a path, a hash, a content.

    fn stored_path(&self, path: &str) -> String {
        self.keys.as_ref().map_or_else(|| path.to_string(), |k| k.encrypt_path(path))
    }

    fn plain_path(&self, stored: String) -> String {
        match &self.keys {
            Some(keys) => keys.decrypt_path(&stored).unwrap(),
            None => stored,
        }
    }

    fn stored_hash(&self, hash: &str) -> String {
        self.keys.as_ref().map_or_else(|| hash.to_string(), |k| k.encrypt_hash(hash).unwrap())
    }

    fn plain_hash(&self, stored: String) -> String {
        match &self.keys {
            Some(keys) => keys.decrypt_hash(&stored).unwrap(),
            None => stored,
        }
    }

    fn stored_content(&self, bytes: &[u8]) -> Vec<u8> {
        self.keys.as_ref().map_or_else(|| bytes.to_vec(), |k| k.encrypt_content(bytes))
    }

    fn plain_content(&self, stored: Vec<u8>) -> Vec<u8> {
        match &self.keys {
            Some(keys) => keys.decrypt_content(&stored).unwrap(),
            None => stored,
        }
    }

    /// `Service::commit_with`: disk and history, change log, then (unless a
    /// reindex follows) links and search index, one index commit per file.
    fn commit(&self, files: &[(&str, &[u8])], index: bool) {
        let ops: Vec<FileOp> = files
            .iter()
            .map(|(path, bytes)| FileOp::Put {
                path: NotePath::parse(&self.stored_path(path)).unwrap(),
                bytes: self.stored_content(bytes),
            })
            .collect();
        let applied = self.vault.apply(&ops, &author(), "Update\n\nVia: web").unwrap();
        let changes: Vec<NewChange> = files
            .iter()
            .zip(ops.iter().zip(&applied.blobs))
            .map(|((_, bytes), (op, blob))| NewChange {
                path: op.path().as_str().to_string(),
                op: ChangeOp::Put,
                hash: Some(self.stored_hash(&content_hash(bytes))),
                size: bytes.len() as i64,
                blob_oid: blob.clone(),
                author_id: Some(self.brain.created_by.clone()),
                author_name: "Bench".into(),
                via: "web".into(),
                client: None,
                commit_oid: Some(applied.commit.clone()),
                at: None,
                moved_from: None,
                moved_to: None,
            })
            .collect();
        self.store.record_changes(&self.brain.id, &changes).unwrap();
        if !index {
            return;
        }
        for ((path, bytes), op) in files.iter().zip(&ops) {
            if let (true, Ok(text)) = (is_text(path), std::str::from_utf8(bytes)) {
                self.set_links(op.path().as_str(), text);
                self.index.upsert(path, text).unwrap();
            }
        }
    }

    fn set_links(&self, stored_path: &str, text: &str) {
        let targets: Vec<String> = extract_links(text).iter().map(|t| self.stored_path(t)).collect();
        self.store.set_links(&self.brain.id, stored_path, &targets).unwrap();
    }

    /// `Service::write` for a file that exists and changes.
    fn write(&self, path: &str, bytes: &[u8]) {
        let stored = self.stored_path(path);
        let current = self.store.get_file(&self.brain.id, &stored).unwrap();
        let new_hash = self.stored_hash(&content_hash(bytes));
        assert!(current.is_some_and(|c| c.hash != new_hash));
        self.commit(&[(path, bytes)], true);
        self.store.get_file(&self.brain.id, &stored).unwrap().unwrap();
    }

    /// `Service::read`.
    fn read(&self, path: &str) -> Vec<u8> {
        let stored = NotePath::parse(&self.stored_path(path)).unwrap();
        let meta = self.store.get_file(&self.brain.id, stored.as_str()).unwrap().unwrap();
        let bytes = self.plain_content(self.vault.read(&stored).unwrap());
        self.plain_hash(meta.hash);
        bytes
    }

    /// `Service::search`.
    fn search(&self, query: &str, limit: usize) -> usize {
        self.index.search(query, limit, &|_| true).unwrap().len()
    }

    /// `Service::tree`: folders from disk, files from the database, sorted
    /// by (plaintext) path.
    fn tree(&self) -> usize {
        let mut out: BTreeMap<String, (bool, i64, String)> = BTreeMap::new();
        for dir in self.vault.scan().unwrap().into_iter().filter(|e| e.is_dir) {
            out.insert(self.plain_path(dir.path), (true, 0, String::new()));
        }
        for file in self.store.list_files(&self.brain.id).unwrap() {
            out.insert(self.plain_path(file.path), (false, file.size, self.plain_hash(file.hash)));
        }
        out.len()
    }

    /// The files of one folder.
    fn list_dir(&self, folder: &str) -> usize {
        let files = self.store.list_files_under(&self.brain.id, &self.stored_path(folder)).unwrap();
        files
            .into_iter()
            .map(|f| (self.plain_path(f.path), self.plain_hash(f.hash)))
            .collect::<Vec<_>>()
            .len()
    }

    /// Every link of the brain, as the link graph and backlinks load them.
    /// With `memo`, a variant: each distinct stored path is decrypted once.
    fn links(&self, memo: bool) -> usize {
        let mut seen: HashMap<String, String> = HashMap::new();
        let mut plain = |stored: String| match memo {
            true => seen.entry(stored).or_insert_with_key(|s| self.plain_path(s.clone())).clone(),
            false => self.plain_path(stored),
        };
        let links = self.store.all_links(&self.brain.id).unwrap();
        links.into_iter().map(|(from, to)| (plain(from), plain(to))).collect::<Vec<_>>().len()
    }

    /// `memex_sync::server::changes`: the change list a client pulls.
    fn changes(&self, since: i64, limit: i64) -> Vec<(String, String)> {
        let raw = self.store.changes_since(&self.brain.id, since, limit).unwrap();
        raw.into_iter()
            .map(|c| (self.plain_path(c.path), c.hash.map(|h| self.plain_hash(h)).unwrap_or_default()))
            .collect()
    }

    /// `Service::read_by_hash` for the current version: one file of a pull.
    fn blob(&self, path: &str, hash: &str) -> Vec<u8> {
        let stored = NotePath::parse(&self.stored_path(path)).unwrap();
        let meta = self.store.get_file(&self.brain.id, stored.as_str()).unwrap().unwrap();
        assert_eq!(meta.hash, self.stored_hash(hash));
        self.plain_content(self.vault.read(&stored).unwrap())
    }

    /// `Service::reindex`.
    fn reindex(&self) -> usize {
        self.index.clear().unwrap();
        let mut docs = Vec::new();
        for file in self.store.list_files(&self.brain.id).unwrap() {
            let stored = NotePath::parse(&file.path).unwrap();
            let path = self.plain_path(file.path);
            if !is_text(&path) {
                continue;
            }
            let Ok(text) = String::from_utf8(self.plain_content(self.vault.read(&stored).unwrap())) else {
                continue;
            };
            self.set_links(stored.as_str(), &text);
            docs.push((path, text));
        }
        self.index.upsert_many(&docs).unwrap();
        docs.len()
    }

    /// The semantic indexing pass for a batch of notes: chunk, embed, store.
    fn embed(&self, embedder: &dyn Embedder, notes: &[(&str, &[u8])]) -> usize {
        let mut ranges = Vec::new();
        let mut texts = Vec::new();
        for (path, bytes) in notes {
            let text = std::str::from_utf8(bytes).unwrap();
            let title = title_of(path, text);
            let tags = extract_tags(text);
            let chunks =
                chunk_markdown(text, &NoteContext { title: &title, tags: &tags }, &ChunkOptions::default());
            ranges.push(chunks.iter().map(|c| c.range.clone()).collect::<Vec<_>>());
            texts.extend(chunks.into_iter().map(|c| c.text));
        }
        let refs: Vec<&str> = texts.iter().map(String::as_str).collect();
        let mut vectors = embedder.embed(&refs).unwrap().into_iter();
        for ((path, bytes), ranges) in notes.iter().zip(ranges) {
            let rows: Vec<NewEmbedding> = ranges
                .into_iter()
                .zip(vectors.by_ref())
                .map(|(range, v)| {
                    let vector = vector::to_bytes(&v);
                    let vector =
                        self.keys.as_ref().map_or(vector.clone(), |k| k.seal_blob(b"vector", &vector));
                    NewEmbedding { start: range.start, end: range.end, vector }
                })
                .collect();
            let hash = self.stored_hash(&content_hash(bytes));
            self.store
                .replace_embeddings(&self.brain.id, &self.stored_path(path), &hash, embedder.id(), &rows)
                .unwrap();
        }
        texts.len()
    }

    /// `Semantic::vectors` on a cache miss: every vector of the brain, read
    /// page by page from the database.
    /// `threads` above 1 is a variant, not what the product does today: the
    /// vectors of a page are decrypted on that many threads.
    fn load_vectors(&self, embedder: &dyn Embedder, threads: usize) -> Vectors {
        let dim = embedder.dimensions();
        let mut loaded = Vectors { paths: Vec::new(), rows: Vec::new(), data: Vec::new() };
        let mut last_stored = String::new();
        let mut cursor: Option<(String, u32)> = None;
        loop {
            let after = cursor.as_ref().map(|(path, chunk)| (path.as_str(), *chunk));
            let page = self.store.embeddings_page(&self.brain.id, embedder.id(), after, 2000).unwrap();
            let Some(last) = page.last() else { break };
            cursor = Some((last.path.clone(), last.chunk));
            let full = page.len() == 2000;
            let open = |rows: &[EmbeddingRow]| -> Vec<Vec<u8>> {
                let keys = self.keys.as_ref().unwrap();
                rows.iter().map(|r| keys.open_blob(b"vector", &r.vector).unwrap()).collect()
            };
            let opened = match &self.keys {
                None => Vec::new(),
                Some(_) if threads == 1 => open(&page),
                Some(_) => std::thread::scope(|scope| {
                    let open = &open;
                    let parts: Vec<_> = page
                        .chunks(page.len().div_ceil(threads))
                        .map(|rows| scope.spawn(move || open(rows)))
                        .collect();
                    parts.into_iter().flat_map(|part| part.join().unwrap()).collect()
                }),
            };
            for (i, row) in page.into_iter().enumerate() {
                let vector = opened.get(i).unwrap_or(&row.vector);
                assert!(vector::extend_from_bytes(&mut loaded.data, vector, dim));
                if row.path != last_stored {
                    loaded.paths.push(self.plain_path(row.path.clone()));
                    last_stored = row.path;
                }
                loaded.rows.push((loaded.paths.len() - 1) as u32);
            }
            if !full {
                break;
            }
        }
        loaded
    }

    fn sizes(&self) -> [u64; 4] {
        ["brains", "history.git", "index", "memex.db"].map(|part| dir_size(&self.root.join(part)))
    }
}

/// `Service::semantic_ranked` once the vectors are in memory.
fn semantic_query(embedder: &dyn Embedder, vectors: &Vectors, query: &str) -> usize {
    let q = embedder.embed_query(query).unwrap();
    let scores = vector::scores(&vectors.data, embedder.dimensions(), &q, &|_| true);
    let mut best: Vec<Option<(f32, usize)>> = vec![None; vectors.paths.len()];
    for (row, score) in scores.iter().enumerate() {
        let slot = &mut best[vectors.rows[row] as usize];
        if score.is_finite() && slot.is_none_or(|(held, _)| *score > held) {
            *slot = Some((*score, row));
        }
    }
    let mut ranked: Vec<(f32, usize)> = best.into_iter().flatten().collect();
    ranked.sort_by(|a, b| b.0.total_cmp(&a.0));
    ranked.truncate(10);
    ranked.len()
}

fn dir_size(path: &Path) -> u64 {
    let Ok(meta) = std::fs::symlink_metadata(path) else { return 0 };
    if meta.is_file() {
        return meta.len();
    }
    std::fs::read_dir(path).map_or(0, |entries| entries.flatten().map(|e| dir_size(&e.path())).sum())
}

// ---------------------------------------------------------------------------
// Measuring and reporting
// ---------------------------------------------------------------------------

/// Uses up a result, so that computing it cannot be optimized away.
fn sink<T>(value: T) {
    std::hint::black_box(value);
}

fn ms<T>(f: impl FnOnce() -> T) -> (T, f64) {
    let start = Instant::now();
    let out = f();
    (out, start.elapsed().as_secs_f64() * 1e3)
}

#[derive(Clone, Copy)]
struct Stat {
    n: usize,
    p50: f64,
    p95: f64,
}

fn stat(mut samples: Vec<f64>) -> Stat {
    samples.sort_by(f64::total_cmp);
    let rank = |p: f64| samples[((samples.len() as f64 * p).ceil() as usize).clamp(1, samples.len()) - 1];
    Stat { n: samples.len(), p50: rank(0.50), p95: rank(0.95) }
}

fn sample(n: usize, mut op: impl FnMut(usize)) -> Stat {
    stat((0..n).map(|i| ms(|| op(i)).1).collect())
}

/// Both arms in turn, the file cache dropped before each sample (not timed).
fn cold_pair(n: usize, mut op: impl FnMut(usize, usize)) -> [Stat; 2] {
    let mut samples = [Vec::new(), Vec::new()];
    for i in 0..n {
        for (arm, samples) in samples.iter_mut().enumerate() {
            drop_file_cache();
            samples.push(ms(|| op(arm, i)).1);
        }
    }
    samples.map(stat)
}

/// Like [`sample`], with something to do before each sample, not timed.
fn sample_with(n: usize, mut before: impl FnMut(), mut op: impl FnMut()) -> Stat {
    stat(
        (0..n)
            .map(|_| {
                before();
                ms(&mut op).1
            })
            .collect(),
    )
}

/// Drops the operating system's file cache. False when that is not possible.
fn drop_file_cache() -> bool {
    let _ = std::process::Command::new("sync").status();
    std::fs::write("/proc/sys/vm/drop_caches", "3").is_ok()
}

#[derive(Default)]
struct Report {
    lines: Vec<String>,
    worst: f64,
    failed: Vec<String>,
}

fn show_ms(ms: f64) -> String {
    if ms < 0.1 {
        format!("{ms:.4}")
    } else if ms < 10.0 {
        format!("{ms:.2}")
    } else {
        format!("{ms:.1}")
    }
}

impl Report {
    /// A line held to the budget.
    fn gated(&mut self, id: &str, what: &str, plain: Option<Stat>, enc: Stat) {
        let delta = enc.p95 - plain.map_or(0.0, |p| p.p95);
        self.worst = self.worst.max(delta);
        let verdict = if delta <= BUDGET_MS { "GO" } else { "NO-GO" };
        if delta > BUDGET_MS {
            self.failed.push(format!("{id} {what}"));
        }
        self.line(id, what, plain, enc, verdict);
    }

    /// A line reported for information.
    fn info(&mut self, id: &str, what: &str, plain: Option<Stat>, enc: Stat) {
        self.line(id, what, plain, enc, "(not gated)");
    }

    fn line(&mut self, id: &str, what: &str, plain: Option<Stat>, enc: Stat, verdict: &str) {
        let (p50, p95) =
            plain.map_or(("-".to_string(), "-".to_string()), |p| (show_ms(p.p50), show_ms(p.p95)));
        let delta = enc.p95 - plain.map_or(0.0, |p| p.p95);
        let line = format!(
            "| {id} | {what} | {} | {p50} | {p95} | {} | {} | {:+.2} | {verdict} |",
            enc.n,
            show_ms(enc.p50),
            show_ms(enc.p95),
            delta
        );
        println!("{line}");
        self.lines.push(line);
    }

    fn print(&self) {
        println!("\n| id | operation | samples | plain p50 ms | plain p95 ms | enc p50 ms | enc p95 ms | Δp95 ms | verdict |");
        println!("|---|---|---|---|---|---|---|---|---|");
        for line in &self.lines {
            println!("{line}");
        }
    }
}

fn environment() {
    let cpu = std::fs::read_to_string("/proc/cpuinfo")
        .ok()
        .and_then(|s| s.lines().find(|l| l.starts_with("model name")).map(|l| l.to_string()))
        .unwrap_or_default();
    let cores = std::thread::available_parallelism().map_or(0, |n| n.get());
    let profile = if cfg!(debug_assertions) { "debug (numbers are meaningless)" } else { "release" };
    println!("machine: {cpu}; {cores} cores; build: {profile}");
}

fn embedder() -> (Arc<dyn Embedder>, &'static str) {
    match std::env::var_os("MEMEX_BENCH_MODEL") {
        Some(dir) => (Arc::new(StaticModel::load(Path::new(&dir)).unwrap()), "real model"),
        None => (
            Arc::new(memex_embed::testing::HashEmbedder::new("bench-hash", 256)),
            "STAND-IN: deterministic hash embedder, 256 dimensions",
        ),
    }
}

// ---------------------------------------------------------------------------
// The benchmark
// ---------------------------------------------------------------------------

#[test]
#[ignore = "benchmark: run in release with --ignored --nocapture"]
fn encryption_overhead() {
    let count: usize = std::env::var("MEMEX_BENCH_NOTES").ok().and_then(|v| v.parse().ok()).unwrap_or(5000);
    let base = std::env::var_os("MEMEX_BENCH_DIR").map_or_else(std::env::temp_dir, PathBuf::from);
    let tmp = tempfile::Builder::new().prefix("memex-crypt-bench").tempdir_in(base).unwrap();
    let can_drop = drop_file_cache();
    let (embedder, embedder_kind) = embedder();
    let embedder = embedder.as_ref();
    let mut report = Report::default();

    environment();
    let (corpus, t) = ms(|| corpus(count));
    let total: usize = corpus.files.iter().map(|(_, b)| b.len()).sum();
    println!(
        "corpus: {} files, {:.1} MB ({} notes of 1-10 kB, {} of 100-300 kB, {} attachments of 1-5 MB), generated in {t:.0} ms",
        corpus.files.len(),
        total as f64 / 1e6,
        corpus.small.len(),
        corpus.medium.len(),
        corpus.large.len()
    );
    println!(
        "embedder: {embedder_kind} ({}); cold measurements: {}",
        embedder.id(),
        if can_drop { "yes" } else { "NOT AVAILABLE" }
    );
    println!("\n| id | operation | samples | plain p50 ms | plain p95 ms | enc p50 ms | enc p95 ms | Δp95 ms | verdict |");
    let file = |i: usize| (corpus.files[i].0.as_str(), corpus.files[i].1.as_slice());
    let query = |i: usize| corpus.queries[i % corpus.queries.len()].as_str();
    let notes: Vec<usize> = corpus.medium.iter().chain(&corpus.small).copied().collect();

    // ----- M1: login ---------------------------------------------------
    let password = "correct horse battery staple";
    let today = memex_auth::crypto::hash_password(password).unwrap();
    let salt = [7u8; 16];
    let account = AccountSecret::generate();
    let at_signup = derive_password_keys(password.as_bytes(), &salt, KdfParams::OWASP).unwrap();
    let (verifier, wrapped_account) = (at_signup.verifier, account.wrap(&at_signup.wrapping));
    let token = memex_auth::crypto::new_token();
    // Alternated, so that both see the same machine.
    let mut handle = Vec::new();
    let (mut plain, mut enc) = (Vec::new(), Vec::new());
    for _ in 0..30 {
        plain.push(ms(|| assert!(memex_auth::crypto::verify_password(password, &today))).1);
        enc.push(
            ms(|| {
                let keys = derive_password_keys(password.as_bytes(), &salt, KdfParams::OWASP).unwrap();
                assert_eq!(keys.verifier, verifier);
                let secret = AccountSecret::unwrap(&keys.wrapping, &wrapped_account).unwrap();
                handle = secret.wrap_for_token(token.as_bytes());
            })
            .1,
        );
    }
    let (plain, enc) = (stat(plain), stat(enc));
    report.info(
        "M1",
        "login: Argon2id 19 MiB t=2 p=1, + HKDF, unwrap account key, wrap it for the session token",
        Some(plain),
        enc,
    );

    // ----- M2: per-request key unwrap ------------------------------------
    let brain_key = BrainKey::generate();
    let brain_id = memex_core::new_id();
    let sealed_key = brain_key.seal_for(&account.public(), &brain_id).unwrap();
    let unwrap = || {
        let secret = AccountSecret::unwrap_with_token(token.as_bytes(), &handle).unwrap();
        BrainKey::open_sealed(&secret, &brain_id, &sealed_key).unwrap().derive()
    };
    let enc = sample(2000, |_| sink(unwrap()));
    report.gated("M2", "per-request: token -> account key -> brain key -> working keys", None, enc);
    let keys = Arc::new(unwrap());

    // ----- Build the plaintext brain -------------------------------------
    let plain = Arm::create(&tmp.path().join("plain"), None);
    let (_, t_ingest) = ms(|| {
        for batch in (0..corpus.files.len()).collect::<Vec<_>>().chunks(200) {
            plain.commit(&batch.iter().map(|i| file(*i)).collect::<Vec<_>>(), false);
        }
    });
    let (_, t_index) = ms(|| plain.reindex());
    let (chunks, t_embed) = ms(|| {
        notes
            .chunks(32)
            .map(|b| plain.embed(embedder, &b.iter().map(|i| file(*i)).collect::<Vec<_>>()))
            .sum::<usize>()
    });
    println!(
        "plaintext brain built: files {t_ingest:.0} ms, index {t_index:.0} ms, {chunks} vectors {t_embed:.0} ms"
    );

    // ----- M11: one-time migration ---------------------------------------
    // From the plaintext brain: read each file, encrypt, write it under its
    // encrypted name with a fresh history (past versions are NOT migrated),
    // rebuild the index through the encrypted directory, seal the vectors.
    let enc = Arm::create(&tmp.path().join("enc"), Some(keys.clone()));
    let listing = plain.store.list_files(&plain.brain.id).unwrap();
    let (_, t_files) = ms(|| {
        for batch in listing.chunks(200) {
            let read: Vec<(String, Vec<u8>)> =
                batch.iter().map(|f| (f.path.clone(), plain.read(&f.path))).collect();
            enc.commit(&read.iter().map(|(p, b)| (p.as_str(), b.as_slice())).collect::<Vec<_>>(), false);
        }
    });
    let (_, t_reindex) = ms(|| enc.reindex());
    let (_, t_vectors) = ms(|| {
        let hashes: BTreeMap<String, String> = plain
            .store
            .embedding_states(&plain.brain.id)
            .unwrap()
            .into_iter()
            .map(|s| (s.path, s.hash))
            .collect();
        let mut by_note: BTreeMap<String, Vec<NewEmbedding>> = BTreeMap::new();
        let mut cursor: Option<(String, u32)> = None;
        loop {
            let after = cursor.as_ref().map(|(p, c)| (p.as_str(), *c));
            let page = plain.store.embeddings_page(&plain.brain.id, embedder.id(), after, 2000).unwrap();
            let Some(last) = page.last() else { break };
            cursor = Some((last.path.clone(), last.chunk));
            for row in page {
                let vector = keys.seal_blob(b"vector", &row.vector);
                by_note.entry(row.path).or_default().push(NewEmbedding {
                    start: row.start,
                    end: row.end,
                    vector,
                });
            }
        }
        for (path, rows) in by_note {
            let hash = enc.stored_hash(&hashes[&path]);
            enc.store
                .replace_embeddings(&enc.brain.id, &enc.stored_path(&path), &hash, embedder.id(), &rows)
                .unwrap();
        }
    });
    let migration = t_files + t_reindex + t_vectors;
    let line = format!(
        "| M11 | one-time migration (files and history {t_files:.0} ms, search index {t_reindex:.0} ms, vectors {t_vectors:.0} ms) | 1 | - | - | {migration:.0} | {migration:.0} | - | (not gated) |"
    );
    println!("{line}");
    report.lines.push(line);
    let (p, e) = (plain.sizes(), enc.sizes());
    let mb = |b: u64| b as f64 / 1e6;
    let sizes = format!(
        "on disk, MB (plain / encrypted): files {:.1} / {:.1}; git history {:.1} / {:.1}; search index {:.1} / {:.1}; database {:.1} / {:.1}",
        mb(p[0]), mb(e[0]), mb(p[1]), mb(e[1]), mb(p[2]), mb(e[2]), mb(p[3]), mb(e[3])
    );
    println!("{sizes}");
    assert_eq!(plain.tree(), enc.tree());
    assert_eq!(plain.read(file(corpus.small[0]).0), enc.read(file(corpus.small[0]).0));
    let arms = [plain, enc];

    // ----- M3: read one note ---------------------------------------------
    let mut rng = Rng(3);
    for (label, set, warm_n) in [
        ("small 1-10 kB", &corpus.small, 300),
        ("100-300 kB", &corpus.medium, 100),
        ("attachment 1-5 MB", &corpus.large, 60),
    ] {
        let picks: Vec<&str> = (0..warm_n).map(|_| file(set[rng.below(set.len())]).0).collect();
        let [p, e] = [0, 1].map(|a| {
            arms[a].read(picks[0]);
            sample(warm_n, |i| sink(arms[a].read(picks[i])))
        });
        report.gated("M3", &format!("read one file, {label}, warm"), Some(p), e);
        if can_drop {
            let [p, e] = cold_pair(15, |a, i| sink(arms[a].read(picks[i])));
            report.gated("M3", &format!("read one file, {label}, cold file cache"), Some(p), e);
        }
    }

    // ----- M4: write one note (history, change log, links, index) --------
    let seq_before = arms.each_ref().map(|a| a.store.get_brain(&a.brain.id).unwrap().unwrap().seq);
    let edits: Vec<(&str, Vec<u8>)> = (0..200)
        .map(|i| {
            let (path, bytes) =
                file(corpus.small[(i * (corpus.small.len() / 200).max(1)) % corpus.small.len()]);
            (path, [bytes, format!("\nedit {i} zanzibar\n").as_bytes()].concat())
        })
        .collect();
    let [p, e] = [0, 1].map(|a| sample(edits.len(), |i| arms[a].write(edits[i].0, &edits[i].1)));
    report.gated("M4", "write one note 1-10 kB (git commit, change log, links, index commit)", Some(p), e);
    let big = file(corpus.medium[0]);
    let [p, e] = [0, 1]
        .map(|a| sample(20, |i| arms[a].write(big.0, &[big.1, format!("\nedit {i}\n").as_bytes()].concat())));
    report.gated("M4", "write one note 100-300 kB", Some(p), e);
    let [p, e] = [0, 1].map(|a| sample(100, |i| sink(arms[a].embed(embedder, &[(edits[i].0, &edits[i].1)]))));
    report.gated("M4", "semantic indexing of one written note (chunk, embed, store vectors)", Some(p), e);

    // ----- M5: full-text search ------------------------------------------
    let hits: usize = corpus.queries.iter().map(|q| arms[0].search(q, 10)).sum();
    assert_eq!(hits, corpus.queries.iter().map(|q| arms[1].search(q, 10)).sum::<usize>());
    let [p, e] = [0, 1].map(|a| sample(corpus.queries.len(), |i| sink(arms[a].search(query(i), 10))));
    report.gated(
        "M5",
        &format!(
            "search, two words, 10 results ({:.1} hits on average)",
            hits as f64 / corpus.queries.len() as f64
        ),
        Some(p),
        e,
    );
    assert!(corpus.broad.iter().all(|q| arms[1].search(q, 50) == 50));
    let [p, e] =
        [0, 1].map(|a| sample(300, |i| sink(arms[a].search(&corpus.broad[i % corpus.broad.len()], 50))));
    report.gated("M5", "search, frequent word, 50 results with excerpts", Some(p), e);
    let reads = arms[1].index_reads.clone().unwrap();
    let before = reads.snapshot();
    (0..300).for_each(|i| sink(arms[1].search(&corpus.broad[i % corpus.broad.len()], 50)));
    let after = reads.snapshot();
    let per_search = format!(
        "encrypted index, per 50-result search: {} reads, {:.0} kB decrypted",
        (after.0 - before.0) / 300,
        (after.1 - before.1) as f64 / 300e3
    );
    println!("{per_search}");

    // ----- M6: semantic search --------------------------------------------
    let loaded = arms.each_ref().map(|a| a.load_vectors(embedder, 1));
    // Same vectors, in the order of the stored (encrypted) paths.
    assert!(loaded[0].data.len() == loaded[1].data.len() && loaded[0].rows.len() == loaded[1].rows.len());
    let sorted = |v: &Vectors| v.paths.iter().cloned().collect::<std::collections::BTreeSet<_>>();
    assert!(sorted(&loaded[0]) == sorted(&loaded[1]));
    let rows = loaded[0].rows.len();
    let [p, e] = [0, 1].map(|a| sample(200, |i| sink(semantic_query(embedder, &loaded[a], query(i)))));
    report.gated(
        "M6",
        &format!("semantic query, {rows} vectors already in memory (as today's cache)"),
        Some(p),
        e,
    );
    let [p, e] = [0, 1].map(|a| {
        sample(15, |i| {
            let vectors = arms[a].load_vectors(embedder, 1);
            semantic_query(embedder, &vectors, query(i));
        })
    });
    report.gated(
        "M6",
        "semantic query, vectors loaded from the database first (cache miss, or no plaintext cache kept)",
        Some(p),
        e,
    );
    if can_drop {
        let [p, e] = cold_pair(15, |a, _| {
            semantic_query(embedder, &arms[a].load_vectors(embedder, 1), &corpus.queries[0]);
        });
        report.gated("M6", "same, cold file cache", Some(p), e);
        let cores = std::thread::available_parallelism().map_or(1, |n| n.get());
        let [p, e] = cold_pair(15, |a, _| {
            semantic_query(embedder, &arms[a].load_vectors(embedder, cores), &corpus.queries[0]);
        });
        report.info("M6", &format!("variant: same, vectors decrypted on {cores} threads"), Some(p), e);
    }
    drop(loaded);

    // ----- M7: listing ------------------------------------------------------
    let [p, e] = [0, 1].map(|a| sample(50, |_| sink(arms[a].tree())));
    report.gated("M7", &format!("whole tree ({} entries)", arms[0].tree()), Some(p), e);
    assert_eq!(arms[0].list_dir(&corpus.folder), arms[1].list_dir(&corpus.folder));
    let [p, e] = [0, 1].map(|a| sample(300, |_| sink(arms[a].list_dir(&corpus.folder))));
    report.gated("M7", &format!("one folder ({} files)", arms[0].list_dir(&corpus.folder)), Some(p), e);

    assert_eq!(arms[0].links(false), arms[1].links(true));
    let [p, e] = [0, 1].map(|a| sample(30, |_| sink(arms[a].links(false))));
    report.gated("M7", &format!("link graph: all {} links of the brain", arms[0].links(false)), Some(p), e);
    let [p, e] = [0, 1].map(|a| sample(30, |_| sink(arms[a].links(true))));
    report.info("M7", "variant: same, each distinct path decrypted once", Some(p), e);

    // ----- M8: sync ---------------------------------------------------------
    let pulled = arms[0].changes(seq_before[0], 100);
    assert_eq!(pulled, arms[1].changes(seq_before[1], 100));
    assert_eq!(pulled.len(), 100);
    let [p, e] = [0, 1].map(|a| sample(100, |_| sink(arms[a].changes(seq_before[a], 100))));
    report.gated("M8", "sync: change list of 100 changes", Some(p), e);
    let [p, e] =
        [0, 1].map(|a| sample(30, |_| pulled.iter().for_each(|(path, hash)| sink(arms[a].blob(path, hash)))));
    report.gated("M8", "sync: serving the 100 changed files (total for the 100)", Some(p), e);
    let [p, e] = [0, 1].map(|a| sample(20, |_| sink(arms[a].changes(0, 5000))));
    report.gated("M8", "sync: change list of 5000 changes (largest page)", Some(p), e);

    // ----- M9: opening a brain after a server start ------------------------
    let roots = arms.each_ref().map(|a| a.root.clone());
    drop(arms);
    let reopen = |a: usize| {
        if a == 0 {
            Arm::open(&roots[0], None)
        } else {
            Arm::open(&roots[1], Some(Arc::new(unwrap())))
        }
    };
    let first_request = |arm: &Arm| assert!(arm.search(&corpus.queries[0], 10) > 0);
    for cold in [false, true] {
        if cold && !can_drop {
            continue;
        }
        let [p, e] = if cold {
            cold_pair(15, |a, _| first_request(&reopen(a)))
        } else {
            [0, 1].map(|a| sample(15, |_| first_request(&reopen(a))))
        };
        let label = if cold { "cold file cache" } else { "warm file cache" };
        report.gated(
            "M9",
            &format!("open the brain (database, history, keys, index) + first search, {label}"),
            Some(p),
            e,
        );
    }
    let arms = [reopen(0), reopen(1)];
    {
        let reads = arms[1].index_reads.clone().unwrap();
        let opened = reads.snapshot();
        first_request(&arms[1]);
        let after = reads.snapshot();
        println!(
            "encrypted index: {:.1} MB on disk; opening it decrypted {:.2} MB in {} reads; the first search {:.2} MB more in {} reads",
            mb(arms[1].sizes()[2]),
            mb(opened.1),
            opened.0,
            mb(after.1 - opened.1),
            after.0 - opened.0
        );
    }

    // ----- M12: sharing ------------------------------------------------------
    let member = AccountSecret::generate().public();
    let grant = |a: usize, i: usize| {
        let user = User {
            id: memex_core::new_id(),
            email: format!("m{i}@example.test"),
            name: "Member".into(),
            role: Role::Member,
            locale: "en".into(),
            disabled: false,
            created_at: 0,
        };
        arms[a].store.create_user(&user, "x").unwrap();
        let (_, t) = ms(|| {
            let grant = Grant {
                brain_id: arms[a].brain.id.clone(),
                path: String::new(),
                user_id: user.id.clone(),
                level: Level::Editor,
            };
            arms[a].store.set_grant(&grant).unwrap();
            if a == 1 {
                brain_key.seal_for(&member, &arms[a].brain.id).unwrap();
            }
        });
        t
    };
    let [p, e] = [0, 1].map(|a| stat((0..300).map(|i| grant(a, i)).collect()));
    report.gated("M12", "share the brain with a member (grant row; + sealing the brain key)", Some(p), e);
    let enc_only = sample(2000, |_| {
        let secret = AccountSecret::generate();
        sink((secret.public(), secret.wrap(&at_signup.wrapping)));
    });
    report.info(
        "M12",
        "new account: generate the key pair and wrap the secret key (Argon2id not included, see M1)",
        None,
        enc_only,
    );

    // ----- M10: full reindex -------------------------------------------------
    let [p, e] = [0, 1].map(|a| sample(3, |_| sink(arms[a].reindex())));
    report.info("M10", "full reindex of the search index and links", Some(p), e);
    let [p, e] = [0, 1].map(|a| {
        sample(2, |_| {
            notes
                .chunks(32)
                .for_each(|b| sink(arms[a].embed(embedder, &b.iter().map(|i| file(*i)).collect::<Vec<_>>())))
        })
    });
    report.info("M10", "full semantic reindex (chunk, embed, store every vector)", Some(p), e);
    drop(arms);

    // ----- The real service on the same plaintext brain ---------------------
    println!("\nreference: the real `memex-service` (plaintext), same corpus, to compare with the plain columns above");
    let root = tmp.path().join("service");
    let svc = Service::open(&root).unwrap();
    let user = User {
        id: memex_core::new_id(),
        email: "bench@example.test".into(),
        name: "Bench".into(),
        role: Role::Admin,
        locale: "en".into(),
        disabled: false,
        created_at: memex_core::now(),
    };
    svc.store.create_user(&user, "x").unwrap();
    let me = Principal {
        user_id: user.id,
        user_name: user.name,
        role: Role::Admin,
        via: Via::Web,
        client: None,
        restrictions: None,
        authorization: None,
        can_write: true,
    };
    let brain = svc.create_brain(&me, "Bench").unwrap();
    let folder = svc.brains_dir().join(&brain.slug);
    for (path, bytes) in &corpus.files {
        let full = folder.join(path);
        std::fs::create_dir_all(full.parent().unwrap()).unwrap();
        std::fs::write(full, bytes).unwrap();
    }
    let (_, t) = ms(|| svc.reconcile(&brain.id).unwrap());
    println!("service: brain ingested by `reconcile` in {t:.0} ms");
    let show = |what: &str, s: Stat| {
        println!("| service | {what} | {} | {} | {} |", s.n, show_ms(s.p50), show_ms(s.p95))
    };
    let mut rng = Rng(3);
    let picks: Vec<&str> = (0..300).map(|_| file(corpus.small[rng.below(corpus.small.len())]).0).collect();
    show("read one file, small, warm", sample(300, |i| sink(svc.read(&me, &brain.id, picks[i]).unwrap())));
    show(
        "write one note 1-10 kB",
        sample(edits.len(), |i| {
            sink(svc.write(&me, &brain.id, edits[i].0, edits[i].1.clone(), WriteMode::Overwrite).unwrap())
        }),
    );
    show(
        "search, two words, 10 results",
        sample(corpus.queries.len(), |i| sink(svc.search(&me, &brain.id, query(i), 10).unwrap())),
    );
    show(
        "search, frequent word, 50 results",
        sample(300, |i| sink(svc.search(&me, &brain.id, &corpus.broad[i % corpus.broad.len()], 50).unwrap())),
    );
    show("whole tree", sample(50, |_| sink(svc.tree(&me, &brain.id).unwrap())));
    show(
        "sync: change list of 5000 changes",
        sample(20, |_| sink(svc.changes_since(&me, &brain.id, 0, 5000).unwrap())),
    );
    show("full reindex", sample(3, |_| sink(svc.reindex(&brain).unwrap())));
    drop(svc);
    for cold in [false, true] {
        if cold && !can_drop {
            continue;
        }
        let opened = sample_with(
            15,
            || sink(cold.then(drop_file_cache)),
            || {
                let svc = Service::open(&root).unwrap();
                assert!(!svc.search(&me, &brain.id, &corpus.queries[0], 10).unwrap().is_empty());
            },
        );
        show(
            if cold {
                "open + first search, cold file cache"
            } else {
                "open + first search, warm file cache"
            },
            opened,
        );
    }

    report.print();
    println!("\n{sizes}");
    println!("budget: p95(encrypted) - p95(plaintext) <= {BUDGET_MS} ms on every gated line; worst gated delta: {:+.2} ms", report.worst);
    match report.failed.as_slice() {
        [] => println!("OVERALL: GO"),
        failed => println!("OVERALL: NO-GO ({})", failed.join("; ")),
    }
}
