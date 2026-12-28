//! Parallel reading of all dataset files.

use rayon::prelude::*;

use crate::dataset::DatasetFile;
use crate::extract::{Record, read_record};

/// Reads every file in parallel. The output order follows the input order, so
/// results do not depend on the number of threads.
pub fn scan(files: &[DatasetFile], pixels: bool, orientation: bool) -> Vec<Record> {
    files
        .par_iter()
        .map(|f| read_record(f, pixels, orientation))
        .collect()
}
