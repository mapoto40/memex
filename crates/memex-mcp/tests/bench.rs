//! Latency of the retrieval tools on a generated brain. Not a test: it
//! asserts nothing about speed, it prints what it measured.
//!
//! ```sh
//! cargo test -p memex-mcp --release --test bench -- --ignored --nocapture
//! ```
//!
//! - `MEMEX_BENCH_NOTES` (default 10000): notes in the brain.
//! - `MEMEX_BENCH_CALLS` (default 400): measured calls per line of the report.
//! - `MEMEX_BENCH_MODEL_DIR`: an unpacked model directory (see
//!   docs/semantic-search.md). Hybrid search is then measured with the real
//!   model; without it only with the hash embedder of the tests, which
//!   exercises the vector scan and the fusion but not real inference.
//!
//! Each call is a `tools/call` JSON-RPC request over HTTP on the loopback
//! interface, timed from the client until the whole response body is read:
//! authentication, the tool, JSON encoding and one local round trip, but no
//! network and no OAuth token lookup (the bearer token maps to a principal
//! in memory). Queries and notes come from a fixed seed.

use memex_core::{Level, Principal, Restriction, Role, User, Via};
use memex_embed::Embedder;
use memex_mcp::{router, McpConfig};
use memex_service::Service;
use serde_json::{json, Value};
use std::collections::HashMap;
use std::sync::Arc;
use std::time::{Duration, Instant};

const ADMIN: &str = "tok-admin";
const ONE_FOLDER: &str = "tok-one-folder";
const AREAS: usize = 20;
const TOPICS: usize = 10;
const LONG_NOTES: usize = 20;
const LONG_SECTIONS: usize = 150;

/// Common English words, so that queries and notes look like prose to a
/// real embedding model. The rest of the vocabulary is generated.
const COMMON: &str = "time year people way day thing work life world school state family student group \
country problem hand part place case week company system program question government number night point \
home water room mother area money story fact month lot right study book eye job word business issue side \
kind head house service friend father power hour game line end member law car city community name \
president team minute idea body information back parent face others level office door health person art \
war history party result change morning reason research girl guy moment air teacher force education \
budget meeting client project plan report review design launch contract invoice roadmap deadline release \
customer feedback pricing strategy quarter revenue hiring interview onboarding travel expense policy \
security backup server deploy database migration incident outage metric dashboard campaign newsletter \
brand website landing conversion survey workshop training holiday schedule agenda decision risk";

/// xorshift64*: small, fast, and the same everywhere.
struct Rng(u64);

impl Rng {
    fn next(&mut self) -> u64 {
        self.0 ^= self.0 >> 12;
        self.0 ^= self.0 << 25;
        self.0 ^= self.0 >> 27;
        self.0.wrapping_mul(0x2545_F491_4F6C_DD1D)
    }

    fn below(&mut self, n: usize) -> usize {
        (self.next() % n.max(1) as u64) as usize
    }

    fn unit(&mut self) -> f64 {
        (self.next() >> 11) as f64 / (1u64 << 53) as f64
    }
}

struct Vocabulary(Vec<String>);

impl Vocabulary {
    fn new(rng: &mut Rng) -> Vocabulary {
        let mut words: Vec<String> = COMMON.split_whitespace().map(str::to_string).collect();
        let syllables =
            ["ka", "lo", "mi", "ren", "tu", "sa", "vel", "dor", "pin", "gra", "zu", "he", "bro", "nif"];
        while words.len() < 6000 {
            let word: String = (0..2 + rng.below(3)).map(|_| syllables[rng.below(syllables.len())]).collect();
            words.push(word);
        }
        Vocabulary(words)
    }

    /// A word, the first ones of the list far more often than the last.
    fn word(&self, rng: &mut Rng) -> &str {
        let skewed = rng.unit().powi(3);
        &self.0[((skewed * self.0.len() as f64) as usize).min(self.0.len() - 1)]
    }

    fn sentence(&self, rng: &mut Rng) -> String {
        let mut words: Vec<&str> = (0..8 + rng.below(12)).map(|_| self.word(rng)).collect();
        let first = words.remove(0);
        let mut out = String::new();
        out.extend(first.chars().take(1).flat_map(char::to_uppercase));
        out.push_str(&first[first.chars().next().map_or(0, char::len_utf8)..]);
        for word in words {
            out.push(' ');
            out.push_str(word);
        }
        out.push('.');
        out
    }

    fn paragraph(&self, rng: &mut Rng) -> String {
        (0..3 + rng.below(4)).map(|_| self.sentence(rng)).collect::<Vec<_>>().join(" ")
    }
}

fn note_path(i: usize) -> String {
    format!("Area{:02}/Topic{:02}/note{i:05}.md", i % AREAS, (i / AREAS) % TOPICS)
}

fn note(vocabulary: &Vocabulary, rng: &mut Rng, i: usize, notes: usize, sections: usize) -> String {
    let mut text = format!(
        "# Note {i} {} {}\n\n{}\n\n",
        vocabulary.word(rng),
        vocabulary.word(rng),
        vocabulary.paragraph(rng)
    );
    for s in 0..sections {
        text.push_str(&format!("## Section {s}\n\n"));
        for _ in 0..1 + rng.below(3) {
            text.push_str(&vocabulary.paragraph(rng));
            text.push_str("\n\n");
        }
    }
    text.push_str("## Related\n\n");
    for _ in 0..3 {
        text.push_str(&format!("- [[note{:05}]]\n", rng.below(notes)));
    }
    text
}

struct Bench {
    _dir: tempfile::TempDir,
    service: Arc<Service>,
    admin: Principal,
    brain: String,
    url: String,
    http: reqwest::Client,
    calls: usize,
}

impl Bench {
    /// One `tools/call`; returns the structured result and the time it took.
    async fn call(&self, token: &str, tool: &str, arguments: &Value) -> (Value, Duration) {
        let body = json!({
            "jsonrpc": "2.0", "id": 1, "method": "tools/call",
            "params": { "name": tool, "arguments": arguments },
        })
        .to_string();
        let started = Instant::now();
        let text = self
            .http
            .post(&self.url)
            .bearer_auth(token)
            .header("content-type", "application/json")
            .header("accept", "application/json, text/event-stream")
            .body(body)
            .send()
            .await
            .unwrap()
            .text()
            .await
            .unwrap();
        let elapsed = started.elapsed();
        let reply: Value = serde_json::from_str(&text).unwrap();
        let result = &reply["result"];
        assert!(result["isError"] != true, "{tool} {arguments}: {reply}");
        (result["structuredContent"].clone(), elapsed)
    }

    /// Runs `tool` once per argument set after a warm-up and reports the
    /// distribution, along with whatever `observe` adds up over the answers.
    async fn measure(
        &self,
        label: &str,
        token: &str,
        tool: &str,
        arguments: &[Value],
        observe: impl Fn(&Value) -> (f64, f64),
    ) {
        for args in arguments.iter().take(20) {
            self.call(token, tool, args).await;
        }
        let mut times = Vec::with_capacity(self.calls);
        let (mut a, mut b) = (0.0, 0.0);
        for args in arguments.iter().cycle().take(self.calls) {
            let (value, elapsed) = self.call(token, tool, args).await;
            let (x, y) = observe(&value);
            a += x;
            b += y;
            times.push(elapsed);
        }
        row(label, &mut times, a / self.calls as f64, b / self.calls as f64);
    }
}

fn row(label: &str, times: &mut [Duration], a: f64, b: f64) {
    times.sort_unstable();
    let at = |q: f64| times[((times.len() as f64 * q).ceil() as usize).clamp(1, times.len()) - 1];
    let ms = |d: Duration| d.as_secs_f64() * 1000.0;
    println!(
        "| {label} | {:.2} | {:.2} | {:.2} | {a:.1} | {b:.0} |",
        ms(at(0.50)),
        ms(at(0.95)),
        ms(times[times.len() - 1])
    );
}

fn header(title: &str, a: &str, b: &str) {
    println!("\n| {title} | p50 ms | p95 ms | max ms | {a} | {b} |");
    println!("|---|---:|---:|---:|---:|---:|");
}

fn env_number(name: &str, default: usize) -> usize {
    std::env::var(name).ok().and_then(|v| v.parse().ok()).unwrap_or(default)
}

fn machine() -> String {
    let cpu = std::fs::read_to_string("/proc/cpuinfo")
        .ok()
        .and_then(|info| {
            info.lines()
                .find(|l| l.starts_with("model name"))
                .and_then(|l| l.split(':').nth(1))
                .map(|m| m.trim().to_string())
        })
        .unwrap_or_else(|| "unknown CPU".into());
    let memory = std::fs::read_to_string("/proc/meminfo")
        .ok()
        .and_then(|info| {
            let kb: u64 =
                info.lines().find(|l| l.starts_with("MemTotal"))?.split_whitespace().nth(1)?.parse().ok()?;
            Some(format!("{:.0} GB RAM", kb as f64 / 1_048_576.0))
        })
        .unwrap_or_else(|| "unknown RAM".into());
    let cores = std::thread::available_parallelism().map_or(0, usize::from);
    let profile = if cfg!(debug_assertions) { "debug build (not representative)" } else { "release build" };
    format!(
        "{cpu}, {cores} logical cores, {memory}, {} {}, {profile}",
        std::env::consts::OS,
        std::env::consts::ARCH
    )
}

async fn setup(notes: usize, calls: usize) -> (Bench, Vocabulary, Rng) {
    let dir = tempfile::tempdir().unwrap();
    let service = Arc::new(Service::open(dir.path()).unwrap());
    let user = User {
        id: memex_core::new_id(),
        email: "bench@example.test".into(),
        name: "Bench".into(),
        role: Role::Admin,
        locale: "en".into(),
        disabled: false,
        created_at: memex_core::now(),
    };
    service.store.create_user(&user, "x").unwrap();
    let admin = Principal {
        user_id: user.id.clone(),
        user_name: user.name.clone(),
        role: Role::Admin,
        via: Via::Web,
        client: None,
        restrictions: None,
        authorization: None,
        can_write: true,
        keys: None,
    };
    let brain = service.create_brain(&admin, "Bench").unwrap();

    let mut rng = Rng(0x9E37_79B9_7F4A_7C15);
    let vocabulary = Vocabulary::new(&mut rng);
    let root = service.brains_dir().join(&brain.slug);
    let started = Instant::now();
    let mut bytes = 0usize;
    let mut write = |path: String, text: String| {
        let file = root.join(path);
        std::fs::create_dir_all(file.parent().unwrap()).unwrap();
        bytes += text.len();
        std::fs::write(file, text).unwrap();
    };
    for i in 0..notes {
        let sections = 2 + rng.below(5);
        write(note_path(i), note(&vocabulary, &mut rng, i, notes, sections));
    }
    for k in 0..LONG_NOTES {
        write(format!("Long/long{k:02}.md"), note(&vocabulary, &mut rng, notes + k, notes, LONG_SECTIONS));
    }
    let report = service.reconcile(&brain.id).unwrap();
    let links = service.store.all_links(&brain.id).unwrap().len();
    println!(
        "Brain: {} notes, {:.1} MB of Markdown, {links} links; written and indexed in {:.0} s.",
        report.added,
        bytes as f64 / 1e6,
        started.elapsed().as_secs_f64()
    );

    let delegate = |path: &str| Principal {
        via: Via::Mcp,
        client: Some("Bench".into()),
        restrictions: Some(vec![Restriction {
            brain_id: brain.id.clone(),
            path: path.into(),
            level: Level::Read,
        }]),
        ..admin.clone()
    };
    let mut tokens = HashMap::new();
    tokens.insert(ADMIN.to_string(), delegate(""));
    tokens.insert(ONE_FOLDER.to_string(), delegate("Area00"));
    let config = McpConfig {
        service: service.clone(),
        authenticate: Arc::new(move |token| tokens.get(token).cloned()),
        public_url: Arc::new(|| "https://bench.example.test".to_string()),
    };
    let app = axum::Router::new().nest("/mcp", router(config));
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    tokio::spawn(async move {
        axum::serve(listener, app).await.unwrap();
    });
    let http = reqwest::Client::builder().no_proxy().timeout(Duration::from_secs(120)).build().unwrap();
    let bench =
        Bench { _dir: dir, service, admin, brain: brain.id, url: format!("http://{addr}/mcp"), http, calls };
    (bench, vocabulary, rng)
}

/// Switches semantic search on with `embedder` and embeds the whole brain.
fn enable_semantic(bench: &Bench, embedder: Arc<dyn Embedder>, what: &str) {
    let started = Instant::now();
    bench.service.semantic_configure(|c| c.embedder = Some(embedder));
    bench.service.store.set_setting(memex_service::semantic::SETTING_ENABLED, "true").unwrap();
    bench.service.semantic_purge().unwrap();
    bench.service.semantic_sync().unwrap();
    assert!(bench.service.semantic_available());
    let status = bench.service.semantic_status().unwrap();
    println!(
        "\nSemantic search on ({what}): {} chunks of {} notes embedded in {:.0} s.",
        status.index.chunks,
        status.index.notes_indexed,
        started.elapsed().as_secs_f64()
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
#[ignore = "benchmark: run with --release -- --ignored --nocapture"]
async fn retrieval_latency() {
    let notes = env_number("MEMEX_BENCH_NOTES", 10_000);
    let calls = env_number("MEMEX_BENCH_CALLS", 400);
    println!("Machine: {}.", machine());
    let (bench, vocabulary, mut rng) = setup(notes, calls).await;
    let b = bench.brain.as_str();

    // Four kinds of queries in equal parts: one common word, two words, and
    // three or five words taken from one sentence of a note.
    let from_note = |rng: &mut Rng, words: usize| {
        let path = note_path(rng.below(notes));
        let bytes = bench.service.read(&bench.admin, b, &path).unwrap().bytes;
        let text = String::from_utf8(bytes).unwrap();
        let sentences: Vec<&str> = text
            .lines()
            .filter(|l| !l.starts_with('#') && !l.starts_with('-'))
            .flat_map(|l| l.split('.'))
            .collect();
        let long: Vec<&&str> = sentences.iter().filter(|s| s.split_whitespace().count() >= words).collect();
        let sentence = long[rng.below(long.len())];
        let all: Vec<&str> = sentence.split_whitespace().collect();
        let start = rng.below(all.len() - words + 1);
        all[start..start + words].join(" ").to_lowercase()
    };
    let queries: Vec<String> = (0..calls)
        .map(|i| match i % 4 {
            0 => vocabulary.0[rng.below(150)].clone(),
            1 => format!("{} {}", vocabulary.0[rng.below(150)], vocabulary.word(&mut rng)),
            2 => from_note(&mut rng, 3),
            _ => from_note(&mut rng, 5),
        })
        .collect();
    let search_args = |extra: Value| -> Vec<Value> {
        queries
            .iter()
            .map(|q| {
                let mut args = json!({ "brain": b, "query": q });
                args.as_object_mut().unwrap().extend(extra.as_object().unwrap().clone());
                args
            })
            .collect()
    };
    let results =
        |v: &Value| (v["results"].as_array().map_or(0, Vec::len) as f64, v["tokens"].as_f64().unwrap_or(0.0));

    header("`search`, full-text mode", "results", "tokens");
    bench
        .measure("defaults (10 results, 2000 tokens)", ADMIN, "search", &search_args(json!({})), results)
        .await;
    bench
        .measure("`max_tokens` 500", ADMIN, "search", &search_args(json!({ "max_tokens": 500 })), results)
        .await;
    bench
        .measure(
            "`limit` 50, `max_tokens` 20000",
            ADMIN,
            "search",
            &search_args(json!({ "limit": 50, "max_tokens": 20000 })),
            results,
        )
        .await;
    bench.measure("`neighbors` 5", ADMIN, "search", &search_args(json!({ "neighbors": 5 })), results).await;
    bench
        .measure("client limited to 1 folder of 20", ONE_FOLDER, "search", &search_args(json!({})), results)
        .await;

    let typical: Vec<Value> =
        (0..calls).map(|_| json!({ "brain": b, "path": note_path(rng.below(notes)) })).collect();
    let long: Vec<Value> = (0..calls)
        .map(|_| json!({ "brain": b, "path": format!("Long/long{:02}.md", rng.below(LONG_NOTES)) }))
        .collect();
    let with = |base: &[Value], extra: Value| -> Vec<Value> {
        base.iter()
            .map(|args| {
                let mut args = args.clone();
                args.as_object_mut().unwrap().extend(extra.as_object().unwrap().clone());
                args
            })
            .collect()
    };
    let read = |v: &Value| {
        let size = v["size"].as_f64().unwrap_or(0.0) / 1000.0;
        let returned = v["content"].as_str().map_or_else(|| v["outline"].to_string().len(), str::len);
        (size, returned as f64)
    };
    header("`read_note`", "note kB", "bytes returned");
    bench.measure("typical note, whole", ADMIN, "read_note", &typical, read).await;
    bench
        .measure(
            "typical note, `outline`",
            ADMIN,
            "read_note",
            &with(&typical, json!({ "outline": true })),
            read,
        )
        .await;
    bench
        .measure(
            "typical note, `section`",
            ADMIN,
            "read_note",
            &with(&typical, json!({ "section": "Section 1" })),
            read,
        )
        .await;
    bench.measure("long note, whole", ADMIN, "read_note", &long, read).await;
    bench
        .measure("long note, `outline`", ADMIN, "read_note", &with(&long, json!({ "outline": true })), read)
        .await;
    bench
        .measure(
            "long note, `section`",
            ADMIN,
            "read_note",
            &with(&long, json!({ "section": "Section 75" })),
            read,
        )
        .await;

    let hybrid = |label: &'static str| {
        let (bench, search_args, results) = (&bench, &search_args, &results);
        async move {
            header(label, "results", "tokens");
            bench
                .measure(
                    "defaults (10 results, 2000 tokens)",
                    ADMIN,
                    "search",
                    &search_args(json!({})),
                    results,
                )
                .await;
            bench
                .measure("`neighbors` 5", ADMIN, "search", &search_args(json!({ "neighbors": 5 })), results)
                .await;
            bench
                .measure(
                    "client limited to 1 folder of 20",
                    ONE_FOLDER,
                    "search",
                    &search_args(json!({})),
                    results,
                )
                .await;
        }
    };
    let hash: Arc<dyn Embedder> = Arc::new(memex_embed::testing::HashEmbedder::new("hash-v1", 256));
    enable_semantic(&bench, hash, "hash embedder of the tests, 256 dimensions");
    hybrid("`search`, hybrid mode, hash embedder").await;
    match std::env::var_os("MEMEX_BENCH_MODEL_DIR") {
        Some(dir) => {
            let model = memex_embed::StaticModel::load(std::path::Path::new(&dir)).unwrap();
            let what = format!("model {}, {} dimensions", model.id(), model.dimensions());
            enable_semantic(&bench, Arc::new(model), &what);
            hybrid("`search`, hybrid mode, real model").await;
        }
        None => {
            println!("\nMEMEX_BENCH_MODEL_DIR is not set: hybrid mode was not measured with the real model.")
        }
    }
}
