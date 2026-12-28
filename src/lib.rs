//! Audit medical-imaging datasets stored as DICOM files for leakage between
//! train, validation and test splits.

pub mod acquisition;
pub mod cli;
pub mod dataset;
pub mod error;
pub mod extract;
pub mod index;
pub mod pixel;
pub mod report;
pub mod rules;
pub mod sarif;
pub mod scan;
mod sha256;
pub mod split;
pub mod stats;

#[cfg(test)]
#[path = "../tests/common/mod.rs"]
pub(crate) mod fixtures;
