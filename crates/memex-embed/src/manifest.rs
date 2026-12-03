//! The `manifest.json` of a model directory.
//!
//! A model is a directory `<data_dir>/models/<id>/` holding the weights, the
//! tokenizer and this manifest, which lists every file with its size and
//! SHA-256. Nothing is loaded from a directory whose files do not match.

use crate::{Error, Result};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::io::Read;
use std::path::Path;
use std::sync::OnceLock;

/// File name of the manifest inside a model directory.
pub const MANIFEST_FILE: &str = "manifest.json";
/// Manifest format understood by this version.
pub const FORMAT: u32 = 1;
/// The only inference scheme implemented: a token table, mean-pooled.
pub const KIND_MODEL2VEC: &str = "model2vec";
/// Identifier of the model published with Memex releases.
pub const DEFAULT_MODEL_ID: &str = "potion-multilingual-128M";

const DEFAULT_MODEL_JSON: &str = include_str!("../models/potion-multilingual-128M.json");

/// One file of a model.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ManifestFile {
    /// File name, directly in the model directory.
    pub name: String,
    /// Lowercase hexadecimal SHA-256 of the content.
    pub sha256: String,
    /// Size in bytes.
    pub size: u64,
    /// The file is taken unchanged from `source` at `revision` (as opposed
    /// to being written by the Memex project). Only packaging reads this.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub upstream: bool,
}

/// Description of an embedding model on disk.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Manifest {
    /// Version of this file format.
    pub format: u32,
    /// Identifier: the directory name, and the model id stored with vectors.
    pub id: String,
    /// Name shown to administrators.
    pub name: String,
    /// Inference scheme; see [`KIND_MODEL2VEC`].
    pub kind: String,
    /// Number of components of the vectors.
    pub dimensions: usize,
    /// Tokens read from each text.
    pub max_tokens: usize,
    /// Cosine similarity under which a passage is considered unrelated to
    /// the query. Depends on the model: scores of unrelated texts center on
    /// different values from one model to the next.
    #[serde(default)]
    pub min_score: f32,
    /// SPDX identifier of the model's license.
    pub license: String,
    /// Who made the model, as its license asks to be told.
    pub attribution: String,
    /// Where the files come from.
    #[serde(default)]
    pub source: String,
    /// Revision of `source` the files were taken at.
    #[serde(default)]
    pub revision: String,
    /// Every file of the model except the manifest itself.
    pub files: Vec<ManifestFile>,
}

/// The manifest of the model published with Memex releases. Its hashes are
/// compiled in: a download is accepted only if it matches them.
pub fn default_model() -> &'static Manifest {
    static MANIFEST: OnceLock<Manifest> = OnceLock::new();
    MANIFEST.get_or_init(|| {
        // The file is part of the source tree and checked by a unit test, so
        // a parse failure cannot reach a released binary; the fallback keeps
        // this path free of panics all the same.
        Manifest::parse(DEFAULT_MODEL_JSON).unwrap_or_else(|_| Manifest {
            format: FORMAT,
            id: DEFAULT_MODEL_ID.to_string(),
            name: DEFAULT_MODEL_ID.to_string(),
            kind: KIND_MODEL2VEC.to_string(),
            dimensions: 0,
            max_tokens: 0,
            min_score: 0.0,
            license: String::new(),
            attribution: String::new(),
            source: String::new(),
            revision: String::new(),
            files: Vec::new(),
        })
    })
}

/// Name of the release asset holding the model `id`.
pub fn archive_name(id: &str) -> String {
    format!("memex-model-{id}.tar.gz")
}

/// True when `name` is safe to use as a single path component.
fn plain_name(name: &str) -> bool {
    !name.is_empty()
        && name.len() <= 64
        && !name.starts_with('.')
        && name.chars().all(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '_' | '-'))
}

impl Manifest {
    /// Parses and validates a manifest.
    pub fn parse(json: &str) -> Result<Manifest> {
        let manifest: Manifest = serde_json::from_str(json).map_err(|e| Error::Manifest(e.to_string()))?;
        manifest.validate()?;
        Ok(manifest)
    }

    /// Reads `<dir>/manifest.json`. Does not look at the other files.
    pub fn read(dir: &Path) -> Result<Manifest> {
        let path = dir.join(MANIFEST_FILE);
        let json = std::fs::read_to_string(&path)
            .map_err(|e| Error::io(format!("cannot read {}", path.display()), e))?;
        Manifest::parse(&json)
    }

    fn validate(&self) -> Result<()> {
        let fail = |message: String| Err(Error::Manifest(message));
        if self.format != FORMAT {
            return fail(format!("format {} is not supported (expected {FORMAT})", self.format));
        }
        if !plain_name(&self.id) {
            return fail(format!("invalid model id {:?}", self.id));
        }
        if self.kind != KIND_MODEL2VEC {
            return fail(format!("model kind {:?} is not supported", self.kind));
        }
        if self.dimensions == 0 || self.dimensions > 4096 || self.max_tokens == 0 {
            return fail("dimensions and max_tokens must be positive".to_string());
        }
        if !(0.0..1.0).contains(&self.min_score) {
            return fail("min_score must be between 0 and 1".to_string());
        }
        if self.license.trim().is_empty() {
            return fail("the license is not stated".to_string());
        }
        let mut seen = std::collections::HashSet::new();
        for file in &self.files {
            if !plain_name(&file.name) || file.name == MANIFEST_FILE {
                return fail(format!("invalid file name {:?}", file.name));
            }
            if !seen.insert(file.name.as_str()) {
                return fail(format!("file {:?} is listed twice", file.name));
            }
            if file.sha256.len() != 64 || !file.sha256.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'))
            {
                return fail(format!("invalid SHA-256 for {:?}", file.name));
            }
        }
        for required in [crate::model::WEIGHTS_FILE, crate::model::TOKENIZER_FILE] {
            if !seen.contains(required) {
                return fail(format!("{required} is not listed"));
            }
        }
        Ok(())
    }

    /// Total size of the model's files in bytes.
    pub fn size_bytes(&self) -> u64 {
        self.files.iter().map(|f| f.size).sum()
    }

    /// Checks that every listed file is present in `dir` with the promised
    /// size and SHA-256. This reads every byte of the model.
    pub fn verify_files(&self, dir: &Path) -> Result<()> {
        for file in &self.files {
            let path = dir.join(&file.name);
            let meta = std::fs::symlink_metadata(&path)
                .map_err(|e| Error::io(format!("cannot read {}", path.display()), e))?;
            let integrity = |reason: String| Error::Integrity { file: file.name.clone(), reason };
            if !meta.is_file() {
                return Err(integrity("not a regular file".to_string()));
            }
            if meta.len() != file.size {
                return Err(integrity(format!("size {} instead of {}", meta.len(), file.size)));
            }
            let actual = sha256_file(&path)?;
            if actual != file.sha256 {
                return Err(integrity(format!("SHA-256 {actual} instead of {}", file.sha256)));
            }
        }
        Ok(())
    }

    /// Checks that this manifest describes exactly the files `pinned` does.
    /// Used for downloads: the expected hashes are those compiled into the
    /// binary, not whatever the downloaded manifest claims.
    pub fn matches_pinned(&self, pinned: &Manifest) -> Result<()> {
        let key = |m: &Manifest| {
            let mut files: Vec<(String, String, u64)> =
                m.files.iter().map(|f| (f.name.clone(), f.sha256.clone(), f.size)).collect();
            files.sort();
            (m.id.clone(), m.kind.clone(), m.dimensions, files)
        };
        if key(self) == key(pinned) {
            Ok(())
        } else {
            Err(Error::Manifest(format!(
                "the files are not those of {} as published with this version of Memex",
                pinned.id
            )))
        }
    }

    /// Writes the manifest into `dir`.
    pub fn write(&self, dir: &Path) -> Result<()> {
        let path = dir.join(MANIFEST_FILE);
        let json = serde_json::to_string_pretty(self).map_err(|e| Error::Manifest(e.to_string()))?;
        std::fs::write(&path, json + "\n")
            .map_err(|e| Error::io(format!("cannot write {}", path.display()), e))
    }
}

/// Lowercase hexadecimal SHA-256 of a file, read in a streaming fashion.
pub fn sha256_file(path: &Path) -> Result<String> {
    let context = || format!("cannot read {}", path.display());
    let mut file = std::fs::File::open(path).map_err(|e| Error::io(context(), e))?;
    let mut hasher = Sha256::new();
    let mut buffer = vec![0u8; 1 << 20];
    loop {
        let read = file.read(&mut buffer).map_err(|e| Error::io(context(), e))?;
        if read == 0 {
            break;
        }
        hasher.update(&buffer[..read]);
    }
    Ok(hex::encode(hasher.finalize()))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_pinned_manifest_is_valid_and_ships_its_license() {
        let manifest = Manifest::parse(DEFAULT_MODEL_JSON).unwrap();
        assert_eq!(&manifest, default_model());
        assert_eq!(manifest.id, DEFAULT_MODEL_ID);
        assert_eq!((manifest.dimensions, manifest.license.as_str()), (256, "MIT"));
        assert_eq!(manifest.revision.len(), 40);
        assert!(manifest.source.starts_with("https://huggingface.co/"));
        assert_eq!(archive_name(&manifest.id), "memex-model-potion-multilingual-128M.tar.gz");
        // The license text packaged with the model is the one in the repository.
        let license = Path::new(env!("CARGO_MANIFEST_DIR")).join("models/potion-multilingual-128M.LICENSE");
        let listed = manifest.files.iter().find(|f| f.name == "LICENSE").unwrap();
        assert!(!listed.upstream);
        assert_eq!(sha256_file(&license).unwrap(), listed.sha256);
        assert_eq!(std::fs::metadata(&license).unwrap().len(), listed.size);
        assert!(manifest.files.iter().filter(|f| f.upstream).count() >= 2);
    }

    #[test]
    fn invalid_manifests_are_rejected() {
        let good: serde_json::Value = serde_json::from_str(DEFAULT_MODEL_JSON).unwrap();
        let broken = |edit: &dyn Fn(&mut serde_json::Value)| {
            let mut value = good.clone();
            edit(&mut value);
            Manifest::parse(&value.to_string()).unwrap_err().to_string()
        };
        assert!(broken(&|v| v["format"] = 2.into()).contains("format 2"));
        assert!(broken(&|v| v["id"] = "../etc".into()).contains("model id"));
        assert!(broken(&|v| v["id"] = ".hidden".into()).contains("model id"));
        assert!(broken(&|v| v["kind"] = "onnx".into()).contains("not supported"));
        assert!(broken(&|v| v["dimensions"] = 0.into()).contains("positive"));
        assert!(broken(&|v| v["min_score"] = 1.5.into()).contains("min_score"));
        assert!(broken(&|v| v["license"] = " ".into()).contains("license"));
        assert!(broken(&|v| v["files"][0]["name"] = "a/b".into()).contains("file name"));
        assert!(broken(&|v| v["files"][0]["name"] = "manifest.json".into()).contains("file name"));
        assert!(broken(&|v| v["files"][0]["sha256"] = "ABC".into()).contains("SHA-256"));
        assert!(broken(&|v| v["files"][1]["name"] = "model.safetensors".into()).contains("twice"));
        assert!(broken(&|v| v["files"][1]["name"] = "vocab.json".into()).contains("tokenizer.json"));
        assert!(Manifest::parse("not json").is_err());
    }

    #[test]
    fn pinning_compares_files_not_claims() {
        let pinned = default_model();
        let mut other = pinned.clone();
        other.name = "Renamed for display".into();
        other.matches_pinned(pinned).unwrap();
        other.files[0].sha256 = "0".repeat(64);
        assert!(other.matches_pinned(pinned).is_err());
        let mut fewer = pinned.clone();
        fewer.files.pop();
        assert!(fewer.matches_pinned(pinned).is_err());
    }
}
