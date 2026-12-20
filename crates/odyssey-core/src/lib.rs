//! Directory enumeration, filename matching and snapshot indexing, independent of GTK and GIO.

mod matcher;
pub mod native;
mod rows;

pub use matcher::FoldedMatcher;
pub use rows::VisibleRows;
