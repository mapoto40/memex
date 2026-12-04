//! Local text embeddings for Memex.
//!
//! Everything semantic search needs that is not storage or permissions:
//! the [`Embedder`] trait and its static-embedding implementation
//! ([`StaticModel`]), the model directory format ([`Manifest`]) and its
//! installation ([`install`]), the Markdown chunker ([`chunk`]), brute-force
//! vector search ([`vector`]) and rank fusion ([`fusion`]).
//!
//! Inference is plain Rust on the CPU: a tokenizer lookup and the mean of a
//! few table rows. Nothing here opens a network connection.

pub mod chunk;
pub mod fusion;
pub mod install;
pub mod manifest;
mod model;
#[cfg(feature = "test-util")]
pub mod testing;
mod tokenizer;
pub mod vector;

pub use chunk::{chunk_markdown, outline, Chunk, ChunkOptions, Heading, NoteContext};
pub use manifest::{default_model, Manifest, ManifestFile, DEFAULT_MODEL_ID};
pub use model::StaticModel;

/// What can go wrong when installing or running a model.
#[derive(Debug, thiserror::Error)]
pub enum Error {
    /// Reading or writing model files failed.
    #[error("{context}: {source}")]
    Io {
        /// What was being done.
        context: String,
        /// The underlying error.
        #[source]
        source: std::io::Error,
    },
    /// The manifest is missing, unreadable or describes something unsupported.
    #[error("invalid model manifest: {0}")]
    Manifest(String),
    /// A file does not have the size or SHA-256 the manifest promises.
    #[error("model file {file} does not match its manifest ({reason})")]
    Integrity {
        /// Name of the offending file.
        file: String,
        /// What differs.
        reason: String,
    },
    /// The model files are intact but cannot be used.
    #[error("unusable model: {0}")]
    Model(String),
}

impl Error {
    pub(crate) fn io(context: impl Into<String>, source: std::io::Error) -> Error {
        Error::Io { context: context.into(), source }
    }
}

/// Result type of this crate.
pub type Result<T> = std::result::Result<T, Error>;

/// Turns text into unit vectors whose dot product measures closeness of meaning.
pub trait Embedder: Send + Sync {
    /// Identifier stored with every vector. Vectors of different ids are
    /// never compared: changing it means everything is embedded again.
    fn id(&self) -> &str;

    /// Number of components of each vector.
    fn dimensions(&self) -> usize;

    /// Tokens read from each text; the rest is ignored.
    fn max_tokens(&self) -> usize;

    /// Cosine similarity a passage must exceed to count as related to a
    /// query. Unrelated texts do not score exactly zero, and how far from it
    /// they land depends on the model.
    fn min_score(&self) -> f32 {
        0.0
    }

    /// Embeds a batch. The output has one L2-normalized vector per input, in
    /// order. A text the model knows no token of gives an all-zero vector,
    /// which matches nothing.
    fn embed(&self, texts: &[&str]) -> Result<Vec<Vec<f32>>>;

    /// Embeds a search query, to be compared with vectors from
    /// [`Embedder::embed`]. The same computation by default; models trained
    /// with a different prompt for queries and for passages override it.
    fn embed_query(&self, query: &str) -> Result<Vec<f32>> {
        Ok(self.embed(&[query])?.pop().unwrap_or_else(|| vec![0.0; self.dimensions()]))
    }
}
