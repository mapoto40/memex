//! Pure logic of the web UI: no DOM, no network. Compiles on every target
//! and is unit-tested natively (`cargo test`).

pub mod frontmatter;
pub mod fuzzy;
pub mod graph;
pub mod markdown;
pub mod paths;
pub mod timefmt;
pub mod tree;
pub mod types;
pub mod wikilink;
