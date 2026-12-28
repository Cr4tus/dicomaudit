//! Dataset discovery and split assignment.

use std::collections::BTreeMap;
use std::path::{Component, Path, PathBuf};

use walkdir::WalkDir;

use crate::error::{Error, Result};

/// One file to audit and the split it belongs to.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
pub struct DatasetFile {
    /// Path relative to the dataset root, with `/` separators.
    pub rel: String,
    pub abs: PathBuf,
    pub split: String,
}

fn rel_string(rel: &Path) -> String {
    rel.components()
        .filter_map(|c| match c {
            Component::Normal(s) => Some(s.to_string_lossy().into_owned()),
            _ => None,
        })
        .collect::<Vec<_>>()
        .join("/")
}

fn is_dcm(path: &Path) -> bool {
    path.extension()
        .and_then(|e| e.to_str())
        .is_some_and(|e| e.eq_ignore_ascii_case("dcm"))
}

/// Discovers `ROOT/<split>/**/*.dcm`. If `only` is non-empty, only those split
/// directories are scanned and each must exist. Files directly in ROOT are
/// ignored. Symlinks are not followed.
pub fn discover_folders(root: &Path, only: &[String]) -> Result<Vec<DatasetFile>> {
    if !root.is_dir() {
        return Err(Error::NotADirectory(root.to_path_buf()));
    }
    let split_names: Vec<String> = if only.is_empty() {
        let mut names = Vec::new();
        let rd = std::fs::read_dir(root).map_err(|source| Error::Walk {
            path: root.to_path_buf(),
            source,
        })?;
        for entry in rd {
            let entry = entry.map_err(|source| Error::Walk {
                path: root.to_path_buf(),
                source,
            })?;
            if entry.file_type().map(|t| t.is_dir()).unwrap_or(false) {
                names.push(entry.file_name().to_string_lossy().into_owned());
            }
        }
        names
    } else {
        for s in only {
            if !root.join(s).is_dir() {
                return Err(Error::MissingSplit {
                    split: s.clone(),
                    root: root.to_path_buf(),
                });
            }
        }
        only.to_vec()
    };

    let mut files = Vec::new();
    for split in split_names {
        let dir = root.join(&split);
        for entry in WalkDir::new(&dir).follow_links(false) {
            let entry = entry.map_err(|e| Error::Walk {
                path: e.path().unwrap_or(&dir).to_path_buf(),
                source: e.into(),
            })?;
            if entry.file_type().is_file() && is_dcm(entry.path()) {
                let rel = entry.path().strip_prefix(root).unwrap_or(entry.path());
                files.push(DatasetFile {
                    rel: rel_string(rel),
                    abs: entry.path().to_path_buf(),
                    split: split.clone(),
                });
            }
        }
    }
    files.sort();
    files.dedup();
    Ok(files)
}

/// Discovers every `*.dcm` file under `root`, at any depth, with an empty
/// split name. Used by `split`, which assigns the splits itself. Symlinks are
/// not followed.
pub fn discover_all(root: &Path) -> Result<Vec<DatasetFile>> {
    if !root.is_dir() {
        return Err(Error::NotADirectory(root.to_path_buf()));
    }
    let mut files = Vec::new();
    for entry in WalkDir::new(root).follow_links(false) {
        let entry = entry.map_err(|e| Error::Walk {
            path: e.path().unwrap_or(root).to_path_buf(),
            source: e.into(),
        })?;
        if entry.file_type().is_file() && is_dcm(entry.path()) {
            let rel = entry.path().strip_prefix(root).unwrap_or(entry.path());
            files.push(DatasetFile {
                rel: rel_string(rel),
                abs: entry.path().to_path_buf(),
                split: String::new(),
            });
        }
    }
    files.sort();
    Ok(files)
}

/// Parses a split map (`{"relative/path.dcm": "train"}`) and resolves each
/// entry under `root`. Entries are used as listed, whatever their extension.
pub fn discover_split_map(root: &Path, map_path: &Path) -> Result<Vec<DatasetFile>> {
    if !root.is_dir() {
        return Err(Error::NotADirectory(root.to_path_buf()));
    }
    let text = std::fs::read_to_string(map_path).map_err(|source| Error::SplitMapIo {
        path: map_path.to_path_buf(),
        source,
    })?;
    let map: BTreeMap<String, String> =
        serde_json::from_str(&text).map_err(|e| Error::SplitMapFormat {
            path: map_path.to_path_buf(),
            message: e.to_string(),
        })?;
    let mut files = Vec::new();
    for (rel, split) in map {
        let p = Path::new(&rel);
        let safe = p.is_relative()
            && p.components()
                .all(|c| matches!(c, Component::Normal(_) | Component::CurDir));
        if !safe {
            return Err(Error::SplitMapEscape(rel));
        }
        let abs = root.join(p);
        if !abs.is_file() {
            return Err(Error::SplitMapMissingFile(rel));
        }
        files.push(DatasetFile {
            rel: rel_string(p),
            abs,
            split,
        });
    }
    files.sort();
    Ok(files)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    fn touch(root: &Path, rel: &str) {
        let p = root.join(rel);
        fs::create_dir_all(p.parent().unwrap()).unwrap();
        fs::write(p, b"x").unwrap();
    }

    #[test]
    fn folder_layout_assigns_first_directory_as_split() {
        let d = tempfile::tempdir().unwrap();
        touch(d.path(), "train/cls_a/1.dcm");
        touch(d.path(), "train/2.DCM");
        touch(d.path(), "val/3.dcm");
        touch(d.path(), "val/notes.txt");
        touch(d.path(), "top.dcm");
        let files = discover_folders(d.path(), &[]).unwrap();
        let got: Vec<_> = files
            .iter()
            .map(|f| (f.rel.as_str(), f.split.as_str()))
            .collect();
        assert_eq!(
            got,
            vec![
                ("train/2.DCM", "train"),
                ("train/cls_a/1.dcm", "train"),
                ("val/3.dcm", "val")
            ]
        );
    }

    #[test]
    fn splits_filter_limits_and_requires_existence() {
        let d = tempfile::tempdir().unwrap();
        touch(d.path(), "train/1.dcm");
        touch(d.path(), "val/2.dcm");
        let only = vec!["train".to_string()];
        assert_eq!(discover_folders(d.path(), &only).unwrap().len(), 1);
        let missing = vec!["test".to_string()];
        assert!(matches!(
            discover_folders(d.path(), &missing),
            Err(Error::MissingSplit { .. })
        ));
    }

    #[test]
    fn empty_root_gives_no_files() {
        let d = tempfile::tempdir().unwrap();
        assert!(discover_folders(d.path(), &[]).unwrap().is_empty());
    }

    #[test]
    fn root_must_be_a_directory() {
        let d = tempfile::tempdir().unwrap();
        let missing = d.path().join("nope");
        assert!(matches!(
            discover_folders(&missing, &[]),
            Err(Error::NotADirectory(_))
        ));
    }

    #[test]
    fn split_map_resolves_entries() {
        let d = tempfile::tempdir().unwrap();
        touch(d.path(), "a/1.dcm");
        touch(d.path(), "b.dcm");
        let map = d.path().join("map.json");
        fs::write(&map, r#"{"a/1.dcm":"train","b.dcm":"test"}"#).unwrap();
        let files = discover_split_map(d.path(), &map).unwrap();
        assert_eq!(files.len(), 2);
        assert_eq!(files[0].rel, "a/1.dcm");
        assert_eq!(files[0].split, "train");
        assert_eq!(files[1].split, "test");
    }

    #[test]
    fn split_map_rejects_bad_input() {
        let d = tempfile::tempdir().unwrap();
        touch(d.path(), "a.dcm");
        let map = d.path().join("m.json");
        for (body, check) in [
            ("not json", "format"),
            (r#"{"../x.dcm":"train"}"#, "escape"),
            (r#"{"/etc/passwd":"train"}"#, "escape"),
            (r#"{"missing.dcm":"train"}"#, "missing"),
        ] {
            fs::write(&map, body).unwrap();
            let err = discover_split_map(d.path(), &map).unwrap_err();
            match (check, err) {
                ("format", Error::SplitMapFormat { .. }) => {}
                ("escape", Error::SplitMapEscape(_)) => {}
                ("missing", Error::SplitMapMissingFile(_)) => {}
                (c, e) => panic!("{c}: unexpected {e}"),
            }
        }
        assert!(matches!(
            discover_split_map(d.path(), &d.path().join("none.json")),
            Err(Error::SplitMapIo { .. })
        ));
    }
}
