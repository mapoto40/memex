//! Static embedding model (Model2Vec): one vector per vocabulary token; a
//! text is the normalized mean of the vectors of its tokens.

use crate::manifest::Manifest;
use crate::tokenizer::UnigramTokenizer;
use crate::{vector, Embedder, Error, Result};
use memmap2::Mmap;
use rayon::prelude::*;
use std::path::Path;

/// Name of the weights file in a model directory.
pub(crate) const WEIGHTS_FILE: &str = "model.safetensors";
/// Name of the tokenizer file in a model directory.
pub(crate) const TOKENIZER_FILE: &str = "tokenizer.json";
/// Name of the token table inside the safetensors file.
const TABLE_TENSOR: &str = "embeddings";
/// Upper bound on the bytes handed to the tokenizer for one token of budget.
/// Tokens are rarely longer; the cap only keeps a pathological input (a
/// megabyte without a space) from being tokenized in full before truncation.
const BYTES_PER_TOKEN_CAP: usize = 24;
/// Batches smaller than this are embedded on the calling thread.
const PARALLEL_BATCH: usize = 16;

/// A Model2Vec model loaded from a verified model directory.
pub struct StaticModel {
    manifest: Manifest,
    tokenizer: UnigramTokenizer,
    /// The safetensors file. Only the rows of tokens that actually occur are
    /// ever paged in, so resident memory stays far below the file size.
    weights: Mmap,
    /// Byte offset of the token table in `weights`.
    table_offset: usize,
    rows: usize,
}

impl std::fmt::Debug for StaticModel {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("StaticModel").field("id", &self.manifest.id).field("rows", &self.rows).finish()
    }
}

/// Location of an `F32` matrix inside a safetensors file.
struct Table {
    offset: usize,
    rows: usize,
    columns: usize,
}

/// Finds the token table in a safetensors file: an 8-byte little-endian
/// header length, a JSON header, then the raw tensors.
fn locate_table(bytes: &[u8]) -> Result<Table> {
    let bad = |message: &str| Error::Model(format!("{WEIGHTS_FILE}: {message}"));
    let header_len = bytes
        .get(..8)
        .and_then(|b| <[u8; 8]>::try_from(b).ok())
        .map(u64::from_le_bytes)
        .and_then(|n| usize::try_from(n).ok())
        .ok_or_else(|| bad("truncated header"))?;
    let data_start =
        header_len.checked_add(8).filter(|end| *end <= bytes.len()).ok_or_else(|| bad("truncated header"))?;
    let header: serde_json::Value =
        serde_json::from_slice(&bytes[8..data_start]).map_err(|_| bad("unreadable header"))?;
    let tensor = header.get(TABLE_TENSOR).ok_or_else(|| bad("no `embeddings` tensor"))?;
    if tensor.get("dtype").and_then(|d| d.as_str()) != Some("F32") {
        return Err(bad("the embeddings are not 32-bit floats"));
    }
    let numbers = |key: &str| -> Option<Vec<usize>> {
        tensor
            .get(key)?
            .as_array()?
            .iter()
            .map(|n| n.as_u64().and_then(|n| usize::try_from(n).ok()))
            .collect()
    };
    let (shape, offsets) = match (numbers("shape"), numbers("data_offsets")) {
        (Some(shape), Some(offsets)) if shape.len() == 2 && offsets.len() == 2 => (shape, offsets),
        _ => return Err(bad("unexpected tensor layout")),
    };
    let (rows, columns) = (shape[0], shape[1]);
    let byte_len = rows.checked_mul(columns).and_then(|n| n.checked_mul(4));
    let begin = data_start.checked_add(offsets[0]);
    let end = data_start.checked_add(offsets[1]);
    match (byte_len, begin, end) {
        (Some(len), Some(begin), Some(end)) if end <= bytes.len() && begin <= end && end - begin == len => {
            Ok(Table { offset: begin, rows, columns })
        }
        _ => Err(bad("the tensor does not fit in the file")),
    }
}

impl StaticModel {
    /// Loads the model in `dir` after checking every file against the
    /// manifest. Reads the whole model once (to hash it).
    pub fn load(dir: &Path) -> Result<StaticModel> {
        let manifest = Manifest::read(dir)?;
        manifest.verify_files(dir)?;

        let tokenizer_path = dir.join(TOKENIZER_FILE);
        let tokenizer_json = std::fs::read(&tokenizer_path)
            .map_err(|e| Error::io(format!("cannot read {}", tokenizer_path.display()), e))?;
        let tokenizer = UnigramTokenizer::from_json(&tokenizer_json)?;
        drop(tokenizer_json);

        let weights_path = dir.join(WEIGHTS_FILE);
        let file = std::fs::File::open(&weights_path)
            .map_err(|e| Error::io(format!("cannot open {}", weights_path.display()), e))?;
        // SAFETY: the mapping is read-only and private to this process. The
        // file is never rewritten in place: installation writes a new
        // directory and renames it, and removal only unlinks, which leaves
        // an existing mapping intact.
        let weights = unsafe { Mmap::map(&file) }
            .map_err(|e| Error::io(format!("cannot map {}", weights_path.display()), e))?;
        let table = locate_table(&weights)?;
        if table.columns != manifest.dimensions {
            return Err(Error::Model(format!(
                "the manifest announces {} dimensions but the embeddings have {}",
                manifest.dimensions, table.columns
            )));
        }
        Ok(StaticModel { manifest, tokenizer, weights, table_offset: table.offset, rows: table.rows })
    }

    /// The manifest the model was loaded from.
    pub fn manifest(&self) -> &Manifest {
        &self.manifest
    }

    /// Token ids of `text`, truncated to the model's limit.
    pub fn token_ids(&self, text: &str) -> Vec<u32> {
        let max_tokens = self.manifest.max_tokens;
        let mut cap = text.len().min(max_tokens.saturating_mul(BYTES_PER_TOKEN_CAP));
        while !text.is_char_boundary(cap) {
            cap -= 1;
        }
        let mut ids = self.tokenizer.encode(&text[..cap]);
        ids.truncate(max_tokens);
        ids
    }

    fn embed_one(&self, text: &str) -> Vec<f32> {
        let dim = self.manifest.dimensions;
        let mut sum = vec![0.0f32; dim];
        let mut count = 0usize;
        for id in self.token_ids(text) {
            let row = id as usize;
            // The unknown token carries no meaning; a row outside the table
            // means tokenizer and weights disagree, and is skipped likewise.
            if id == self.tokenizer.unk_id() || row >= self.rows {
                continue;
            }
            let start = self.table_offset + row * dim * 4;
            let (values, _) = self.weights[start..start + dim * 4].as_chunks::<4>();
            for (acc, bytes) in sum.iter_mut().zip(values) {
                *acc += f32::from_le_bytes(*bytes);
            }
            count += 1;
        }
        if count > 0 && !vector::normalize(&mut sum) {
            sum.fill(0.0);
        }
        sum
    }
}

impl Embedder for StaticModel {
    fn id(&self) -> &str {
        &self.manifest.id
    }

    fn dimensions(&self) -> usize {
        self.manifest.dimensions
    }

    fn max_tokens(&self) -> usize {
        self.manifest.max_tokens
    }

    fn min_score(&self) -> f32 {
        self.manifest.min_score
    }

    fn embed(&self, texts: &[&str]) -> Result<Vec<Vec<f32>>> {
        Ok(if texts.len() < PARALLEL_BATCH {
            texts.iter().map(|text| self.embed_one(text)).collect()
        } else {
            texts.par_iter().map(|text| self.embed_one(text)).collect()
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testing;

    #[test]
    fn a_tiny_model_embeds_the_mean_of_its_token_rows() {
        let dir = tempfile::tempdir().unwrap();
        let manifest = testing::write_tiny_model(dir.path(), "tiny-test");
        let model = StaticModel::load(dir.path()).unwrap();
        assert_eq!((model.id(), model.dimensions(), model.max_tokens()), ("tiny-test", testing::TINY_DIM, 8));
        assert_eq!(model.manifest(), &manifest);

        let vectors = model.embed(&["zebra", "zebra budget", "Zebra  ZEBRA", "unknownword", ""]).unwrap();
        assert_eq!(vectors.len(), 5);
        let unit = |v: &[f32]| (vector::dot(v, v) - 1.0).abs() < 1e-5;
        assert!(unit(&vectors[0]) && unit(&vectors[1]) && unit(&vectors[2]));
        // Case and repetition do not change a mean of identical rows.
        assert!(vector::dot(&vectors[0], &vectors[2]) > 0.9999);
        // A text shares more with itself than with a text it is half of.
        let partial = vector::dot(&vectors[0], &vectors[1]);
        assert!(partial > 0.2 && partial < 0.99, "{partial}");
        // Unknown or missing tokens give the zero vector, never NaN.
        assert!(vectors[3].iter().all(|x| *x == 0.0) && vectors[4].iter().all(|x| *x == 0.0));

        // The mean is exactly the table rows.
        let row = |word: &str| testing::tiny_row(testing::tiny_token_id(word).unwrap());
        let mut expected: Vec<f32> = row("zebra").iter().zip(row("budget")).map(|(a, b)| a + b).collect();
        vector::normalize(&mut expected);
        assert!(vector::dot(&expected, &vectors[1]) > 0.9999);

        // Large batches take the parallel path and give the same vectors.
        let many: Vec<&str> = std::iter::repeat_n("zebra budget", PARALLEL_BATCH * 3).collect();
        assert!(model.embed(&many).unwrap().iter().all(|v| v == &vectors[1]));
    }

    #[test]
    fn input_is_truncated_to_the_token_limit() {
        let dir = tempfile::tempdir().unwrap();
        testing::write_tiny_model(dir.path(), "tiny-test");
        let model = StaticModel::load(dir.path()).unwrap();
        let limit = model.max_tokens();
        let long = "zebra ".repeat(limit) + &"budget ".repeat(500);
        assert_eq!(model.token_ids(&long).len(), limit);
        assert_eq!(model.token_ids("zebra budget").len(), 2);
        // Everything past the limit is ignored: only `zebra` was read.
        let vectors = model.embed(&[long.as_str(), "zebra"]).unwrap();
        assert!(vector::dot(&vectors[0], &vectors[1]) > 0.9999);
        // The byte cap in front of the tokenizer never splits a character.
        let accents = "é".repeat(limit * BYTES_PER_TOKEN_CAP);
        assert!(model.token_ids(&accents).len() <= limit);
        let odd = format!("a{accents}");
        assert!(model.embed(&[odd.as_str()]).is_ok());
    }

    #[test]
    fn tampered_or_inconsistent_models_do_not_load() {
        let dir = tempfile::tempdir().unwrap();
        let manifest = testing::write_tiny_model(dir.path(), "tiny-test");
        // One flipped byte in the weights.
        let weights = dir.path().join(WEIGHTS_FILE);
        let mut bytes = std::fs::read(&weights).unwrap();
        let last = bytes.len() - 1;
        bytes[last] ^= 1;
        std::fs::write(&weights, &bytes).unwrap();
        let err = StaticModel::load(dir.path()).unwrap_err();
        assert!(matches!(&err, Error::Integrity { file, .. } if file == WEIGHTS_FILE), "{err}");
        // Truncated tokenizer.
        testing::write_tiny_model(dir.path(), "tiny-test");
        std::fs::write(dir.path().join(TOKENIZER_FILE), "{}").unwrap();
        let err = StaticModel::load(dir.path()).unwrap_err();
        assert!(matches!(&err, Error::Integrity { file, .. } if file == TOKENIZER_FILE), "{err}");
        // A tokenizer of a kind this version cannot run, correctly listed.
        let mut other = testing::write_tiny_model(dir.path(), "tiny-test");
        let wordpiece = r#"{"model":{"type":"WordPiece","vocab":{"[UNK]":0},"unk_token":"[UNK]"}}"#;
        std::fs::write(dir.path().join(TOKENIZER_FILE), wordpiece).unwrap();
        for file in other.files.iter_mut().filter(|f| f.name == TOKENIZER_FILE) {
            file.sha256 = crate::manifest::sha256_file(&dir.path().join(TOKENIZER_FILE)).unwrap();
            file.size = wordpiece.len() as u64;
        }
        other.write(dir.path()).unwrap();
        let err = StaticModel::load(dir.path()).unwrap_err();
        assert!(matches!(&err, Error::Model(message) if message.contains("Unigram")), "{err}");
        // A manifest that lies about the dimensions (hashes still match).
        testing::write_tiny_model(dir.path(), "tiny-test");
        let mut lying = manifest.clone();
        lying.dimensions += 1;
        lying.write(dir.path()).unwrap();
        assert!(matches!(StaticModel::load(dir.path()).unwrap_err(), Error::Model(_)));
        // No manifest at all.
        std::fs::remove_file(dir.path().join(crate::manifest::MANIFEST_FILE)).unwrap();
        assert!(matches!(StaticModel::load(dir.path()).unwrap_err(), Error::Io { .. }));
    }

    #[test]
    fn malformed_safetensors_are_rejected_without_panicking() {
        assert!(locate_table(b"").is_err());
        assert!(locate_table(&[255; 8]).is_err());
        let file = |header: &str, data: usize| {
            let mut out = (header.len() as u64).to_le_bytes().to_vec();
            out.extend_from_slice(header.as_bytes());
            out.extend(std::iter::repeat_n(0u8, data));
            out
        };
        let ok = r#"{"embeddings":{"dtype":"F32","shape":[2,3],"data_offsets":[0,24]}}"#;
        let table = locate_table(&file(ok, 24)).unwrap();
        assert_eq!((table.rows, table.columns, table.offset), (2, 3, 8 + ok.len()));
        assert!(locate_table(&file(ok, 23)).is_err());
        for header in [
            r#"{"other":{"dtype":"F32","shape":[2,3],"data_offsets":[0,24]}}"#,
            r#"{"embeddings":{"dtype":"F16","shape":[2,3],"data_offsets":[0,12]}}"#,
            r#"{"embeddings":{"dtype":"F32","shape":[2,3,1],"data_offsets":[0,24]}}"#,
            r#"{"embeddings":{"dtype":"F32","shape":[2,4],"data_offsets":[0,24]}}"#,
            r#"{"embeddings":{"dtype":"F32","shape":[18446744073709551615,4],"data_offsets":[0,24]}}"#,
            "[]",
        ] {
            assert!(locate_table(&file(header, 24)).is_err(), "{header}");
        }
    }
}
