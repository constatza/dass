#![warn(clippy::arbitrary_source_item_ordering)]
//! The pure planning core of `dass`.
//!
//! Synthetic or real file metadata goes in, and an immutable, fully checked
//! collection plan comes out. Nothing here touches a filesystem, network,
//! clock, thread or file format, so every rule is testable without creating
//! a file, and the same input always yields the same plan.

// Declared first, since later modules use its macro for their name types.
#[macro_use]
pub mod name;

pub mod accumulate;
pub mod alignment;
pub mod batch;
pub mod compression;
pub mod count;
pub mod datatype;
pub mod destination;
pub mod diagnostic;
mod footprint;
pub mod join;
pub mod manifest;
pub mod match_tags;
pub mod operation;
pub mod ordering;
pub mod output_target;
pub mod payload;
pub mod plan;
pub mod planned_output;
pub mod schema;
pub mod shape;
pub mod source_path;
pub mod source_root;
pub mod stability;
pub mod storage_layout;
pub mod stream;
pub mod tag;
pub mod tag_output;
pub mod tags;

#[cfg(test)]
mod test_support;
