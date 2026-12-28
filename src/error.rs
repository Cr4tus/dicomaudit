use std::path::PathBuf;

/// Errors that stop the audit (as opposed to per-file problems, which become findings).
#[derive(Debug, thiserror::Error)]
pub enum Error {
    #[error("cannot read directory {path}: {source}")]
    Walk {
        path: PathBuf,
        source: std::io::Error,
    },
    #[error("dataset root {0} is not a directory")]
    NotADirectory(PathBuf),
    #[error("split directory '{split}' not found under {root}")]
    MissingSplit { split: String, root: PathBuf },
    #[error("cannot read split map {path}: {source}")]
    SplitMapIo {
        path: PathBuf,
        source: std::io::Error,
    },
    #[error("invalid split map {path}: {message}")]
    SplitMapFormat { path: PathBuf, message: String },
    #[error("split map entry '{0}' escapes the dataset root")]
    SplitMapEscape(String),
    #[error("split map entry '{0}' does not exist")]
    SplitMapMissingFile(String),
    #[error("invalid split options: {0}")]
    SplitOptions(String),
    #[error("cannot write output: {0}")]
    Output(#[from] std::io::Error),
    #[error("cannot serialise report: {0}")]
    Serialize(#[from] serde_json::Error),
}

pub type Result<T> = std::result::Result<T, Error>;
