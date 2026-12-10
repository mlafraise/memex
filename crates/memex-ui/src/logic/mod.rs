//! Pure logic of the web UI: no DOM, no network. Compiles on every target
//! and is unit-tested natively (`cargo test`).

pub mod archive;
pub mod desktop;
pub mod diff;
pub mod feedback;
pub mod frontmatter;
pub mod fuzzy;
pub mod graph;
pub mod import;
pub mod markdown;
pub mod paths;
pub mod search;
pub mod timefmt;
pub mod tree;
pub mod types;
pub mod wikilink;
