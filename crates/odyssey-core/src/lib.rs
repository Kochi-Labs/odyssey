//! Native directory enumeration and snapshot indexing, independent of GTK and GIO.

pub mod native;
mod rows;

pub use rows::VisibleRows;
