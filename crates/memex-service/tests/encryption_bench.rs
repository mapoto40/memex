//! What does encryption at rest cost? The same generated brain, clear and
//! encrypted, through the real `Service`: every number below is a product
//! code path, as a request of the API, of an AI client or of a device
//! reaches it.
//!
//! ```text
//! cargo test -p memex-service --release --test encryption_bench -- --ignored --nocapture
//! ```
//!
//! Environment:
//! - `MEMEX_BENCH_NOTES`: number of files in the brain (default 5000);
//! - `MEMEX_BENCH_DIR`: where the brains are built (default: the system's
//!   temporary directory; a real disk for the cold measurements);
//! - `MEMEX_BENCH_MODEL`: directory of an installed embedding model. Without
//!   it the deterministic test embedder is used and the report says so.
//!
//! Cold measurements drop the operating system's file cache first
//! (`/proc/sys/vm/drop_caches`, Linux, root) and open a new `Service`;
//! where the cache cannot be dropped the report says so.

use memex_core::{KeyHandle, Principal, Role, User, Via};
use memex_crypt::AccountSecret;
use memex_embed::{Embedder, StaticModel};
use memex_service::{RetrieveOptions, SearchMode, Service, WriteMode};
use memex_store::AccountKeys;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Instant;

/// The limit on what encryption may add to one request, at p95.
const BUDGET_MS: f64 = 400.0;

// ---------------------------------------------------------------------------
// Deterministic corpus
// ---------------------------------------------------------------------------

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
// Measuring
// ---------------------------------------------------------------------------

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

fn drop_file_cache() -> bool {
    let _ = std::process::Command::new("sync").status();
    std::fs::write("/proc/sys/vm/drop_caches", "3").is_ok()
}

fn dir_size(path: &Path) -> u64 {
    let Ok(meta) = std::fs::symlink_metadata(path) else { return 0 };
    if meta.is_file() {
        return meta.len();
    }
    std::fs::read_dir(path).map(|d| d.flatten().map(|e| dir_size(&e.path())).sum()).unwrap_or(0)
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
// One instance holding one brain, clear or encrypted
// ---------------------------------------------------------------------------

struct Arm {
    root: PathBuf,
    svc: Service,
    owner: Principal,
    brain: String,
    encrypted: bool,
}

impl Arm {
    fn create(root: &Path, encrypted: bool, embedder: &Arc<dyn Embedder>) -> Arm {
        let _ = std::fs::remove_dir_all(root);
        let svc = Service::open(root).unwrap();
        svc.store.set_setting("brain_encryption", "optional").unwrap();
        svc.store.set_setting("allow_member_brains", "true").unwrap();
        svc.store.set_setting("semantic_enabled", "true").unwrap();
        let user = User {
            id: memex_core::new_id(),
            email: "owner@example.test".into(),
            name: "Owner".into(),
            role: Role::Member,
            locale: "en".into(),
            disabled: false,
            created_at: memex_core::now(),
        };
        svc.store.create_user(&user, "x").unwrap();
        // What signing in with the password leaves in a session.
        let secret = AccountSecret::generate();
        svc.store
            .set_account_keys(
                &user.id,
                &AccountKeys {
                    public_key: secret.public().0.to_vec(),
                    key_salt: vec![0; 16],
                    wrapped_key: vec![0; 16],
                    recovery_wrapped_key: Some(vec![0; 16]),
                    recovery_confirmed: true,
                },
            )
            .unwrap();
        let owner = Principal {
            user_id: user.id,
            user_name: user.name,
            role: Role::Member,
            via: Via::Web,
            client: None,
            restrictions: None,
            authorization: None,
            can_write: true,
            keys: Some(KeyHandle::account(secret)),
        };
        let brain = svc.create_brain_with(&owner, "Bench", encrypted).unwrap().id;
        let embedder = embedder.clone();
        svc.semantic_configure(|c| c.embedder = Some(embedder));
        Arm { root: root.to_path_buf(), svc, owner, brain, encrypted }
    }

    /// A new process: nothing in memory, the brain closed.
    fn reopen(&mut self, embedder: &Arc<dyn Embedder>) {
        let svc = Service::open(&self.root).unwrap();
        let embedder = embedder.clone();
        svc.semantic_configure(|c| c.embedder = Some(embedder));
        self.svc = svc;
    }

    fn write(&self, path: &str, bytes: &[u8]) {
        sink(self.svc.write(&self.owner, &self.brain, path, bytes.to_vec(), WriteMode::Overwrite).unwrap());
    }

    fn read(&self, path: &str) -> usize {
        self.svc.read(&self.owner, &self.brain, path).unwrap().bytes.len()
    }

    fn search(&self, query: &str, mode: SearchMode) -> usize {
        self.svc.search_with(&self.owner, &self.brain, query, 20, Some(mode)).unwrap().hits.len()
    }

    fn sizes(&self) -> [u64; 4] {
        ["brains", "history", "index", "memex.db"].map(|part| dir_size(&self.root.join(part)))
    }
}

struct Report {
    lines: Vec<String>,
    over: Vec<String>,
    worst: f64,
}

impl Report {
    fn row(&mut self, what: &str, per_request: bool, plain: Stat, enc: Stat) {
        let delta = enc.p95 - plain.p95;
        let mut verdict = "";
        if per_request {
            self.worst = self.worst.max(delta);
            if delta > BUDGET_MS {
                verdict = "  OVER BUDGET";
                self.over.push(what.to_string());
            }
        } else {
            verdict = "  (not a request)";
        }
        self.lines.push(format!(
            "{what:<44} n={:<5} clear {:>9.2} / {:>9.2}   encrypted {:>9.2} / {:>9.2}   p50 {:>+9.2}  p95 {:>+9.2}{verdict}",
            plain.n,
            plain.p50,
            plain.p95,
            enc.p50,
            enc.p95,
            enc.p50 - plain.p50,
            delta
        ));
    }
}

/// Runs `op` on both arms and adds a row.
fn both(report: &mut Report, arms: &[Arm; 2], what: &str, n: usize, op: impl Fn(&Arm, usize)) {
    let stats: Vec<Stat> = arms.iter().map(|arm| sample(n, |i| op(arm, i))).collect();
    report.row(what, true, stats[0], stats[1]);
}

#[test]
#[ignore = "benchmark: run in release with --ignored --nocapture"]
fn encryption_overhead() {
    let count: usize = std::env::var("MEMEX_BENCH_NOTES").ok().and_then(|n| n.parse().ok()).unwrap_or(5000);
    let base = std::env::var_os("MEMEX_BENCH_DIR").map(PathBuf::from).unwrap_or_else(std::env::temp_dir);
    let base = base.join(format!("memex-encryption-bench-{}", std::process::id()));
    let (embedder, embedder_kind) = embedder();
    let cpu = std::fs::read_to_string("/proc/cpuinfo")
        .ok()
        .and_then(|s| s.lines().find(|l| l.starts_with("model name")).map(|l| l.to_string()))
        .unwrap_or_default();
    let cores = std::thread::available_parallelism().map_or(0, |n| n.get());
    let profile = if cfg!(debug_assertions) { "debug (numbers are meaningless)" } else { "release" };
    println!("machine: {cpu}; {cores} cores; build: {profile}");
    println!("brain: {count} files in {}; embeddings: {embedder_kind}", base.display());

    let corpus = corpus(count);
    let mut report = Report { lines: Vec::new(), over: Vec::new(), worst: 0.0 };
    let mut arms = [
        Arm::create(&base.join("clear"), false, &embedder),
        Arm::create(&base.join("encrypted"), true, &embedder),
    ];

    // Building the brain is 5,000 writes of new files: the first numbers.
    let mut built = Vec::new();
    for arm in &arms {
        let mut small = Vec::new();
        let mut medium = Vec::new();
        let mut large = Vec::new();
        let (_, total) = ms(|| {
            for (i, (path, bytes)) in corpus.files.iter().enumerate() {
                let (_, t) = ms(|| arm.write(path, bytes));
                if corpus.large.contains(&i) {
                    large.push(t);
                } else if corpus.medium.contains(&i) {
                    medium.push(t);
                } else {
                    small.push(t);
                }
            }
        });
        println!("{}: built in {:.1} s", if arm.encrypted { "encrypted" } else { "clear" }, total / 1e3);
        built.push((stat(small), stat(medium), stat(large)));
    }
    report.row("write new note, 1-10 kB", true, built[0].0, built[1].0);
    report.row("write new note, 100-300 kB", true, built[0].1, built[1].1);
    report.row("write new attachment, 1-5 MB", true, built[0].2, built[1].2);

    let indexed: Vec<Stat> =
        arms.iter().map(|arm| sample(1, |_| sink(arm.svc.semantic_sync().unwrap()))).collect();
    report.row("semantic indexing of the whole brain", false, indexed[0], indexed[1]);

    let small = |i: usize| &corpus.files[corpus.small[(i * 7919) % corpus.small.len()]];
    let medium = |i: usize| &corpus.files[corpus.medium[i % corpus.medium.len()]];
    let large = |i: usize| &corpus.files[corpus.large[i % corpus.large.len()]];

    // Cold open first, while nothing was read back: a new process, the
    // file cache dropped, then the first request of each kind.
    let could_drop = drop_file_cache();
    let mut cold: [Vec<[f64; 6]>; 2] = [Vec::new(), Vec::new()];
    for round in 0..3 {
        for (a, arm) in arms.iter_mut().enumerate() {
            arm.reopen(&embedder);
            drop_file_cache();
            let arm = &*arm;
            let samples = [
                ms(|| sink(arm.svc.list_brains(&arm.owner).unwrap())).1,
                ms(|| sink(arm.svc.tree(&arm.owner, &arm.brain).unwrap())).1,
                ms(|| sink(arm.read(&small(round).0))).1,
                ms(|| sink(arm.search(&corpus.queries[round], SearchMode::Keyword))).1,
                ms(|| sink(arm.search(&corpus.queries[round + 5], SearchMode::Hybrid))).1,
                ms(|| sink(arm.svc.graph(&arm.owner, &arm.brain).unwrap())).1,
            ];
            cold[a].push(samples);
        }
    }
    let names = ["list brains (opens the brain)", "tree", "read", "keyword search", "hybrid search", "graph"];
    for (k, name) in names.iter().enumerate() {
        let pick = |a: usize| stat(cold[a].iter().map(|round| round[k]).collect());
        report.row(&format!("cold: first {name}"), true, pick(0), pick(1));
    }

    // Warm, the brain open.
    both(&mut report, &arms, "read note, 1-10 kB", 500, |arm, i| sink(arm.read(&small(i).0)));
    both(&mut report, &arms, "read note, 100-300 kB", 100, |arm, i| sink(arm.read(&medium(i).0)));
    both(&mut report, &arms, "read attachment, 1-5 MB", 20, |arm, i| sink(arm.read(&large(i).0)));
    both(&mut report, &arms, "overwrite note, 1-10 kB", 200, |arm, i| {
        let (path, bytes) = small(i);
        let mut edited = bytes.clone();
        edited.extend_from_slice(format!("\nedit {i}\n").as_bytes());
        arm.write(path, &edited);
    });
    both(&mut report, &arms, "overwrite note, 100-300 kB", 30, |arm, i| {
        let (path, bytes) = medium(i);
        let mut edited = bytes.clone();
        edited.extend_from_slice(format!("\nedit {i}\n").as_bytes());
        arm.write(path, &edited);
    });
    both(&mut report, &arms, "keyword search, specific", 300, |arm, i| {
        sink(arm.search(&corpus.queries[i % corpus.queries.len()], SearchMode::Keyword))
    });
    both(&mut report, &arms, "keyword search, broad", 60, |arm, i| {
        sink(arm.search(&corpus.broad[i % corpus.broad.len()], SearchMode::Keyword))
    });
    for arm in &arms {
        arm.svc.semantic_sync().unwrap();
    }
    both(&mut report, &arms, "hybrid search", 200, |arm, i| {
        sink(arm.search(&corpus.queries[i % corpus.queries.len()], SearchMode::Hybrid))
    });
    both(&mut report, &arms, "semantic search", 100, |arm, i| {
        sink(arm.search(&corpus.queries[i % corpus.queries.len()], SearchMode::Semantic))
    });
    // The first search after a note was embedded loads the vectors again.
    let after_write: Vec<Stat> = arms
        .iter()
        .map(|arm| {
            stat(
                (0..10)
                    .map(|i| {
                        let (path, bytes) = small(1000 + i);
                        let mut edited = bytes.clone();
                        edited.extend_from_slice(format!("\nagain {i}\n").as_bytes());
                        arm.write(path, &edited);
                        arm.svc.semantic_sync().unwrap();
                        ms(|| sink(arm.search(&corpus.queries[i], SearchMode::Hybrid))).1
                    })
                    .collect(),
            )
        })
        .collect();
    report.row("hybrid search right after a note changed", true, after_write[0], after_write[1]);
    both(&mut report, &arms, "retrieve (AI client)", 100, |arm, i| {
        let options = RetrieveOptions { neighbors: 3, ..Default::default() };
        sink(
            arm.svc
                .retrieve(&arm.owner, &arm.brain, &corpus.queries[i % corpus.queries.len()], &options)
                .unwrap(),
        )
    });
    both(&mut report, &arms, "tree", 30, |arm, _| sink(arm.svc.tree(&arm.owner, &arm.brain).unwrap()));
    both(&mut report, &arms, "list brains", 30, |arm, _| sink(arm.svc.list_brains(&arm.owner).unwrap()));
    both(&mut report, &arms, "graph", 20, |arm, _| sink(arm.svc.graph(&arm.owner, &arm.brain).unwrap()));
    let graph_after: Vec<Stat> = arms
        .iter()
        .map(|arm| {
            stat(
                (0..10)
                    .map(|i| {
                        let (path, bytes) = small(2000 + i);
                        let mut edited = bytes.clone();
                        edited.extend_from_slice(format!("\n[[{}]]\n", i).as_bytes());
                        arm.write(path, &edited);
                        ms(|| sink(arm.svc.graph(&arm.owner, &arm.brain).unwrap())).1
                    })
                    .collect(),
            )
        })
        .collect();
    report.row("graph right after a note changed", true, graph_after[0], graph_after[1]);
    both(&mut report, &arms, "links of a note", 100, |arm, i| {
        sink(arm.svc.links(&arm.owner, &arm.brain, &small(i).0).unwrap())
    });
    both(&mut report, &arms, "history of a note", 100, |arm, i| {
        sink(arm.svc.history(&arm.owner, &arm.brain, &small(i).0, 50).unwrap())
    });
    both(&mut report, &arms, "sync: change list, from the start (1000)", 20, |arm, _| {
        sink(arm.svc.changes_since(&arm.owner, &arm.brain, 0, 1000).unwrap())
    });
    both(&mut report, &arms, "sync: change list, last 50", 50, |arm, _| {
        let seq = arm.svc.store.get_brain(&arm.brain).unwrap().unwrap().seq;
        sink(arm.svc.changes_since(&arm.owner, &arm.brain, seq - 50, 1000).unwrap())
    });
    both(&mut report, &arms, "sync: a past version by hash", 50, |arm, i| {
        let (path, bytes) = small(i);
        sink(arm.svc.read_by_hash(&arm.owner, &arm.brain, path, &memex_core::content_hash(bytes)).unwrap())
    });
    both(&mut report, &arms, "recent changes", 50, |arm, _| {
        sink(arm.svc.recent_changes(&arm.owner, &arm.brain, 50).unwrap())
    });
    // After the idle delay the next request opens the brain again.
    let reopened: Vec<Stat> = arms
        .iter()
        .map(|arm| {
            stat(
                (0..5)
                    .map(|i| {
                        arm.svc.close_brain(&arm.brain);
                        ms(|| sink(arm.read(&small(i).0))).1
                    })
                    .collect(),
            )
        })
        .collect();
    report.row("read after the brain was closed for idleness", true, reopened[0], reopened[1]);
    let exported: Vec<Stat> = arms
        .iter()
        .map(|arm| sample(1, |_| sink(arm.svc.export(&arm.owner, &arm.brain, std::io::sink()).unwrap())))
        .collect();
    report.row("export of the whole brain", false, exported[0], exported[1]);
    let reindexed: Vec<Stat> = arms
        .iter()
        .map(|arm| {
            let brain = arm.svc.store.get_brain(&arm.brain).unwrap().unwrap();
            sample(1, |_| sink(arm.svc.reindex(&brain).unwrap()))
        })
        .collect();
    report.row("rebuild of the search index", false, reindexed[0], reindexed[1]);

    println!(
        "\nmilliseconds, p50 / p95; cold = new process{}",
        if could_drop { ", file cache dropped" } else { ", FILE CACHE NOT DROPPED (no permission)" }
    );
    for line in &report.lines {
        println!("{line}");
    }
    let (clear, enc) = (arms[0].sizes(), arms[1].sizes());
    println!("\non disk, MiB (files, history, index, database):");
    println!("  clear     {:?}", clear.map(|b| b >> 20));
    println!("  encrypted {:?}", enc.map(|b| b >> 20));
    println!("\nworst p95 added to a request: {:.1} ms (budget {BUDGET_MS} ms)", report.worst);
    drop(arms);
    let _ = std::fs::remove_dir_all(&base);
    assert!(report.over.is_empty(), "over budget: {:?}", report.over);
}
