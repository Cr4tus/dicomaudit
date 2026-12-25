//! Audit medical-imaging datasets stored as DICOM files for leakage between splits.

pub mod dataset;
pub mod error;
pub mod extract;
pub mod index;
pub mod pixel;
pub mod rules;
pub mod scan;
mod sha256;

#[cfg(test)]
#[path = "../tests/common/mod.rs"]
pub(crate) mod fixtures;
