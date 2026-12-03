//! Helpers for tests, here and in the crates built on this one: a
//! deterministic embedder that needs no model files, and a tiny but real
//! model directory.

use crate::manifest::{sha256_file, Manifest, ManifestFile, FORMAT, KIND_MODEL2VEC, MANIFEST_FILE};
use crate::{vector, Embedder, Result};
use std::path::Path;
use std::sync::atomic::{AtomicUsize, Ordering};

/// Embeds a text as a bag of its words, each word hashed onto a few signed
/// coordinates. Texts sharing words are close, texts sharing none are nearly
/// orthogonal, and the same text always gives the same vector, which is all
/// the tests of storage, permissions and ranking need.
#[derive(Debug)]
pub struct HashEmbedder {
    id: String,
    dimensions: usize,
    texts: AtomicUsize,
    queries: AtomicUsize,
}

impl HashEmbedder {
    /// A new embedder reporting `id` and producing `dimensions` components.
    pub fn new(id: &str, dimensions: usize) -> HashEmbedder {
        HashEmbedder {
            id: id.to_string(),
            dimensions: dimensions.max(1),
            texts: AtomicUsize::new(0),
            queries: AtomicUsize::new(0),
        }
    }

    /// Number of passages embedded so far, over all calls. Queries are
    /// counted apart, so this is the amount of indexing work done.
    pub fn texts_embedded(&self) -> usize {
        self.texts.load(Ordering::SeqCst)
    }

    /// Number of queries embedded so far.
    pub fn queries_embedded(&self) -> usize {
        self.queries.load(Ordering::SeqCst)
    }

    fn embed_one(&self, text: &str) -> Vec<f32> {
        let mut out = vec![0.0f32; self.dimensions];
        let lower = text.to_lowercase();
        for word in lower.split(|c: char| !c.is_alphanumeric()).filter(|w| !w.is_empty()) {
            // FNV-1a, then one coordinate per 16 bits of the hash.
            let mut hash: u64 = 0xcbf2_9ce4_8422_2325;
            for byte in word.bytes() {
                hash = (hash ^ u64::from(byte)).wrapping_mul(0x0000_0100_0000_01b3);
            }
            for shift in [0u32, 16, 32, 48] {
                let bits = (hash >> shift) & 0xffff;
                let sign = if bits & 1 == 0 { 1.0 } else { -1.0 };
                out[(bits >> 1) as usize % self.dimensions] += sign;
            }
        }
        if !vector::normalize(&mut out) {
            out.fill(0.0);
        }
        out
    }
}

impl Embedder for HashEmbedder {
    fn id(&self) -> &str {
        &self.id
    }

    fn dimensions(&self) -> usize {
        self.dimensions
    }

    fn max_tokens(&self) -> usize {
        512
    }

    fn min_score(&self) -> f32 {
        // Unrelated texts land near zero but not on it: words sometimes
        // hash onto the same coordinate.
        0.2
    }

    fn embed(&self, texts: &[&str]) -> Result<Vec<Vec<f32>>> {
        self.texts.fetch_add(texts.len(), Ordering::SeqCst);
        Ok(texts.iter().map(|text| self.embed_one(text)).collect())
    }

    fn embed_query(&self, query: &str) -> Result<Vec<f32>> {
        self.queries.fetch_add(1, Ordering::SeqCst);
        Ok(self.embed_one(query))
    }
}

/// Words the tiny model knows. Their token ids start at 2, after the
/// padding and unknown tokens.
pub const TINY_VOCAB: &[&str] =
    &["zebra", "zebras", "budget", "secret", "invoice", "client", "meeting", "garden", "tomato"];
/// Dimensions of the tiny model.
pub const TINY_DIM: usize = 8;
/// The `added_tokens` section written by [`unigram_tokenizer_json`].
pub const ADDED_TOKENS_JSON: &str = concat!(
    r#"[{"content":"[PAD]","id":0,"lstrip":false,"normalized":false,"rstrip":false,"single_word":false,"special":true},"#,
    r#"{"content":"[UNK]","id":1,"lstrip":false,"normalized":false,"rstrip":false,"single_word":false,"special":true}]"#
);

/// Token id of a word of [`TINY_VOCAB`] in the tiny model.
pub fn tiny_token_id(word: &str) -> Option<usize> {
    TINY_VOCAB.iter().position(|w| *w == word).map(|i| i + 2)
}

/// A `tokenizer.json` with the pipeline of multilingual Model2Vec models:
/// `[PAD]` and `[UNK]` as added tokens (ids 0 and 1), lowercasing,
/// punctuation set apart, whitespace collapsed and trimmed, Metaspace, and a
/// Unigram model over `vocab` (`(token, score)` in id order, unknown token
/// at id 1). The `tokenizers` library loads it as well.
pub fn unigram_tokenizer_json(vocab: &[(&str, f64)], split: bool) -> String {
    let vocab: Vec<serde_json::Value> =
        vocab.iter().map(|(token, score)| serde_json::json!([token, score])).collect();
    let tokenizer = serde_json::json!({
        "version": "1.0",
        "truncation": null,
        "padding": null,
        "added_tokens": serde_json::from_str::<serde_json::Value>(ADDED_TOKENS_JSON).unwrap_or_default(),
        "normalizer": { "type": "Sequence", "normalizers": [
            { "type": "Lowercase" },
            { "type": "Replace", "pattern": { "Regex": " {2,}" }, "content": " " },
            { "type": "Replace", "pattern": { "String": "," }, "content": " , " },
            { "type": "Replace", "pattern": { "String": "." }, "content": " . " },
            { "type": "Replace", "pattern": { "String": "!" }, "content": " ! " },
            { "type": "Replace", "pattern": { "Regex": "\\s+" }, "content": " " },
            { "type": "Strip", "strip_left": true, "strip_right": true }
        ]},
        "pre_tokenizer": { "type": "Metaspace", "replacement": "▁", "prepend_scheme": "always", "split": split },
        "post_processor": null,
        "decoder": null,
        "model": { "type": "Unigram", "unk_id": 1, "vocab": vocab, "byte_fallback": false }
    });
    tokenizer.to_string()
}

/// Row `token` of the tiny model's table.
pub fn tiny_row(token: usize) -> Vec<f32> {
    (0..TINY_DIM).map(|column| (((token * 31 + column * 17) % 13) as f32 - 6.0) / 6.0).collect()
}

/// Writes a complete, valid model directory with a nine-word vocabulary
/// into `dir`: Unigram tokenizer, 8-dimensional table, manifest. It goes
/// through exactly the code paths of a real model.
///
/// # Panics
///
/// Panics when the files cannot be written; this is test support code.
pub fn write_tiny_model(dir: &Path, id: &str) -> Manifest {
    std::fs::create_dir_all(dir).unwrap();
    let mut vocab = vec![("[PAD]".to_string(), 0.0), ("[UNK]".to_string(), 0.0)];
    vocab.extend(TINY_VOCAB.iter().map(|word| (format!("▁{word}"), -5.0)));
    let vocab: Vec<(&str, f64)> = vocab.iter().map(|(token, score)| (token.as_str(), *score)).collect();
    std::fs::write(dir.join("tokenizer.json"), unigram_tokenizer_json(&vocab, false)).unwrap();
    let rows = vocab.len();

    let header = format!(
        r#"{{"embeddings":{{"dtype":"F32","shape":[{},{TINY_DIM}],"data_offsets":[0,{}]}}}}"#,
        rows,
        rows * TINY_DIM * 4
    );
    let mut weights = (header.len() as u64).to_le_bytes().to_vec();
    weights.extend_from_slice(header.as_bytes());
    for token in 0..rows {
        weights.extend(vector::to_bytes(&tiny_row(token)));
    }
    std::fs::write(dir.join("model.safetensors"), weights).unwrap();
    std::fs::write(dir.join("LICENSE"), "Test fixture, public domain.\n").unwrap();

    let files = ["model.safetensors", "tokenizer.json", "LICENSE"]
        .into_iter()
        .map(|name| ManifestFile {
            name: name.to_string(),
            sha256: sha256_file(&dir.join(name)).unwrap(),
            size: std::fs::metadata(dir.join(name)).unwrap().len(),
            upstream: false,
        })
        .collect();
    let manifest = Manifest {
        format: FORMAT,
        id: id.to_string(),
        name: format!("Tiny test model ({id})"),
        kind: KIND_MODEL2VEC.to_string(),
        dimensions: TINY_DIM,
        max_tokens: 8,
        min_score: 0.0,
        license: "CC0-1.0".to_string(),
        attribution: "Generated by the Memex test suite.".to_string(),
        source: String::new(),
        revision: String::new(),
        files,
    };
    manifest.write(dir).unwrap();
    manifest
}

/// Packs a model directory the way the release workflow does: a `.tar.gz`
/// with the files under `memex-model-<id>/`, and a `<archive>.sha256` next
/// to it in `sha256sum` format. Returns the archive path.
///
/// # Panics
///
/// Panics when the files cannot be read or written; this is test support code.
pub fn pack_archive(model_dir: &Path, out_dir: &Path) -> std::path::PathBuf {
    let manifest = Manifest::read(model_dir).unwrap();
    let name = crate::manifest::archive_name(&manifest.id);
    let archive = out_dir.join(&name);
    let gz =
        flate2::write::GzEncoder::new(std::fs::File::create(&archive).unwrap(), flate2::Compression::fast());
    let mut tar = tar::Builder::new(gz);
    let files = manifest.files.iter().map(|f| f.name.as_str()).chain([MANIFEST_FILE]);
    for file in files {
        let inner = format!("memex-model-{}/{file}", manifest.id);
        tar.append_path_with_name(model_dir.join(file), inner).unwrap();
    }
    tar.into_inner().unwrap().finish().unwrap();
    let sum = sha256_file(&archive).unwrap();
    std::fs::write(out_dir.join(format!("{name}.sha256")), format!("{sum}  {name}\n")).unwrap();
    archive
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn hash_embedder_is_deterministic_and_word_based() {
        let embedder = HashEmbedder::new("hash-v1", 64);
        let v = embedder
            .embed(&["Zebras like the garden", "the garden, zebras: LIKE", "invoices are due", ""])
            .unwrap();
        assert_eq!(embedder.texts_embedded(), 4);
        assert!((vector::dot(&v[0], &v[1]) - 1.0).abs() < 1e-5, "word order and case do not matter");
        assert!(vector::dot(&v[0], &v[2]).abs() < 0.5);
        assert!(v[3].iter().all(|x| *x == 0.0));
        assert_eq!(v[0].len(), 64);
        assert_eq!(embedder.embed_query("Zebras like the garden").unwrap(), v[0]);
        assert_eq!((embedder.texts_embedded(), embedder.queries_embedded()), (4, 1));
        assert_eq!(embedder.id(), "hash-v1");
    }
}
