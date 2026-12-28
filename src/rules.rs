//! Leakage rules. Pure functions over [`Record`]s: no disk access.

use std::collections::{BTreeMap, BTreeSet};

use serde::Serialize;

use crate::extract::{Meta, PixelOutcome, Record, Status};
use crate::index::{near_pairs, near_variant_pairs};
use crate::pixel::{Orientation, PixelSig, confirm, confirm_oriented};
use crate::sha256::sha256_hex;

/// Default maximum dHash Hamming distance (out of 64 bits) for near-duplicates.
pub const DEFAULT_HASH_THRESHOLD: u32 = 4;

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum Severity {
    Info,
    Warning,
    Error,
}

impl Severity {
    pub fn as_str(self) -> &'static str {
        match self {
            Severity::Info => "info",
            Severity::Warning => "warning",
            Severity::Error => "error",
        }
    }
}

/// Rule identifiers, declared in report order.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize)]
#[serde(rename_all = "kebab-case")]
pub enum Rule {
    InsufficientSplits,
    UnreadableFile,
    MissingPatientId,
    PatientOverlap,
    StudyOverlap,
    SeriesOverlap,
    FrameOfReferenceOverlap,
    SopInstanceDuplicate,
    UndecodablePixels,
    PixelNearDuplicate,
}

impl Rule {
    pub const ALL: [Rule; 10] = [
        Rule::InsufficientSplits,
        Rule::UnreadableFile,
        Rule::MissingPatientId,
        Rule::PatientOverlap,
        Rule::StudyOverlap,
        Rule::SeriesOverlap,
        Rule::FrameOfReferenceOverlap,
        Rule::SopInstanceDuplicate,
        Rule::UndecodablePixels,
        Rule::PixelNearDuplicate,
    ];

    pub fn as_str(self) -> &'static str {
        match self {
            Rule::InsufficientSplits => "insufficient-splits",
            Rule::UnreadableFile => "unreadable-file",
            Rule::MissingPatientId => "missing-patient-id",
            Rule::PatientOverlap => "patient-overlap",
            Rule::StudyOverlap => "study-overlap",
            Rule::SeriesOverlap => "series-overlap",
            Rule::FrameOfReferenceOverlap => "frame-of-reference-overlap",
            Rule::SopInstanceDuplicate => "sop-instance-duplicate",
            Rule::UndecodablePixels => "undecodable-pixels",
            Rule::PixelNearDuplicate => "pixel-near-duplicate",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Finding {
    pub rule: Rule,
    pub severity: Severity,
    pub message: String,
    /// Paths relative to the dataset root, sorted.
    pub files: Vec<String>,
    /// Splits involved, sorted.
    pub splits: Vec<String>,
    /// The linking value, when there is one. Patient identifiers are shown as a
    /// hash prefix unless `show_ids` is set.
    pub key: Option<String>,
}

#[derive(Debug, Clone, Copy)]
pub struct RuleConfig {
    pub hash_threshold: u32,
    pub show_ids: bool,
    /// Also match copies that are rotated by multiples of 90 degrees or mirrored.
    pub orientation_tolerant: bool,
}

impl Default for RuleConfig {
    fn default() -> Self {
        RuleConfig {
            hash_threshold: DEFAULT_HASH_THRESHOLD,
            show_ids: false,
            orientation_tolerant: false,
        }
    }
}

fn norm(s: &str) -> String {
    s.trim().to_lowercase()
}

/// Normalised patient key: case-folded ID, plus the issuer when present.
fn patient_key(meta: &Meta) -> Option<String> {
    let id = norm(meta.patient_id.as_deref()?);
    if id.is_empty() {
        return None;
    }
    Some(
        match meta.issuer.as_deref().map(norm).filter(|s| !s.is_empty()) {
            Some(issuer) => format!("{id}\u{1f}{issuer}"),
            None => id,
        },
    )
}

fn display_patient_key(key: &str, show_ids: bool) -> String {
    if show_ids {
        key.replace('\u{1f}', " @ ")
    } else {
        sha256_hex(key.as_bytes())[..8].to_string()
    }
}

fn sorted_unique<'a>(it: impl Iterator<Item = &'a String>) -> Vec<String> {
    it.collect::<BTreeSet<_>>().into_iter().cloned().collect()
}

fn parsed(r: &Record) -> Option<&Meta> {
    match &r.status {
        Status::Parsed { meta, .. } => Some(meta),
        Status::Unreadable(_) => None,
    }
}

/// Groups records by `key_fn`, keeping groups that span two or more splits.
fn cross_split_groups(
    records: &[Record],
    key_fn: impl Fn(&Meta) -> Option<String>,
) -> Vec<(String, Vec<&Record>)> {
    let mut groups: BTreeMap<String, Vec<&Record>> = BTreeMap::new();
    for r in records {
        if let Some(key) = parsed(r).and_then(&key_fn) {
            groups.entry(key).or_default().push(r);
        }
    }
    groups
        .into_iter()
        .filter(|(_, rs)| rs.iter().map(|r| &r.split).collect::<BTreeSet<_>>().len() >= 2)
        .collect()
}

fn overlap_findings(
    records: &[Record],
    rule: Rule,
    what: &str,
    key_fn: impl Fn(&Meta) -> Option<String>,
    display: impl Fn(&str) -> String,
) -> Vec<Finding> {
    cross_split_groups(records, key_fn)
        .into_iter()
        .map(|(key, rs)| {
            let splits = sorted_unique(rs.iter().map(|r| &r.split));
            Finding {
                rule,
                severity: Severity::Error,
                message: format!(
                    "{what} appears in {} splits: {}",
                    splits.len(),
                    splits.join(", ")
                ),
                files: sorted_unique(rs.iter().map(|r| &r.rel)),
                splits,
                key: Some(display(&key)),
            }
        })
        .collect()
}

fn union_find_root(parent: &mut [usize], mut x: usize) -> usize {
    while parent[x] != x {
        parent[x] = parent[parent[x]];
        x = parent[x];
    }
    x
}

fn pixel_findings(records: &[Record], threshold: u32, orientation: bool) -> Vec<Finding> {
    let hashed: Vec<(&Record, &PixelSig)> = records
        .iter()
        .filter_map(|r| match &r.status {
            Status::Parsed {
                pixel: PixelOutcome::Hashed(sig),
                ..
            } => Some((r, sig)),
            _ => None,
        })
        .collect();
    let hashes: Vec<u64> = hashed.iter().map(|(_, s)| s.hash).collect();
    let mut out = Vec::new();
    // Within-split matches are grouped into clusters. Cross-split matches are
    // reported as direct pairs: chaining them would let similar-looking slices
    // of different patients join unrelated images into one large false cluster.
    let mut parent: Vec<usize> = (0..hashed.len()).collect();
    let mut linked = vec![false; hashed.len()];
    let mut moved = vec![false; hashed.len()];
    // Confirmed pairs `(i, j)` with `i < j`; the value is the transform that
    // relates them, `None` for an unchanged match. A direct match wins over a
    // transformed one, and among transforms the lowest-ordered one wins, so
    // the label does not depend on which file queried which.
    let mut matched: BTreeMap<(usize, usize), Option<Orientation>> = BTreeMap::new();
    for (i, j) in near_pairs(&hashes, threshold) {
        if confirm(hashed[i].1, hashed[j].1) {
            matched.insert((i, j), None);
        }
    }
    if orientation {
        let variants: Vec<&[u64]> = hashed.iter().map(|(_, s)| s.variants.as_slice()).collect();
        for (i, j, k) in near_variant_pairs(&hashes, &variants, threshold) {
            let t = Orientation::OTHERS[k];
            if !confirm_oriented(hashed[i].1, hashed[j].1, t) {
                continue;
            }
            let slot = matched.entry((i.min(j), i.max(j))).or_insert(Some(t));
            if let Some(old) = slot {
                *old = (*old).min(t);
            }
        }
    }
    let mut cross: Vec<(&Record, &Record, Option<Orientation>)> = Vec::new();
    for ((i, j), t) in matched {
        let (a, b) = (hashed[i].0, hashed[j].0);
        if a.split == b.split {
            let (ri, rj) = (
                union_find_root(&mut parent, i),
                union_find_root(&mut parent, j),
            );
            parent[ri.max(rj)] = ri.min(rj);
            linked[i] = true;
            linked[j] = true;
            moved[i] |= t.is_some();
            moved[j] |= t.is_some();
        } else {
            cross.push((a, b, t));
        }
    }
    for (a, b, t) in cross {
        let mut files = vec![a.rel.clone(), b.rel.clone()];
        files.sort();
        let splits = sorted_unique([&a.split, &b.split].into_iter());
        let how = t
            .map(|t| format!(" (one image {})", t.label()))
            .unwrap_or_default();
        out.push(Finding {
            rule: Rule::PixelNearDuplicate,
            severity: Severity::Error,
            message: format!(
                "near-identical pixels across splits: {}{how}",
                splits.join(", ")
            ),
            files,
            splits,
            key: None,
        });
    }
    out.sort_by(|x, y| x.files.cmp(&y.files));
    let mut clusters: BTreeMap<usize, (Vec<&Record>, bool)> = BTreeMap::new();
    for i in 0..hashed.len() {
        if linked[i] {
            let root = union_find_root(&mut parent, i);
            let entry = clusters.entry(root).or_default();
            entry.0.push(hashed[i].0);
            entry.1 |= moved[i];
        }
    }
    out.extend(clusters.into_values().map(|(rs, rotated)| {
        let splits = sorted_unique(rs.iter().map(|r| &r.split));
        let how = if rotated {
            " (some rotated or mirrored)"
        } else {
            ""
        };
        Finding {
            rule: Rule::PixelNearDuplicate,
            severity: Severity::Info,
            message: format!(
                "{} images with near-identical pixels within split {}{how}",
                rs.len(),
                splits[0]
            ),
            files: sorted_unique(rs.iter().map(|r| &r.rel)),
            splits,
            key: None,
        }
    }));
    out
}

/// Runs every rule and returns findings in deterministic order.
pub fn audit(records: &[Record], cfg: &RuleConfig) -> Vec<Finding> {
    let mut out = Vec::new();

    let split_set: BTreeSet<&String> = records.iter().map(|r| &r.split).collect();
    if split_set.len() < 2 {
        let message = if records.is_empty() {
            "no DICOM files found; a leakage audit needs at least 2 splits".to_string()
        } else {
            "only 1 split found; a leakage audit needs at least 2 splits".to_string()
        };
        out.push(Finding {
            rule: Rule::InsufficientSplits,
            severity: Severity::Warning,
            message,
            files: Vec::new(),
            splits: split_set.into_iter().cloned().collect(),
            key: None,
        });
    }

    for r in records {
        match &r.status {
            Status::Unreadable(why) => out.push(Finding {
                rule: Rule::UnreadableFile,
                severity: Severity::Warning,
                message: format!("not valid DICOM or truncated: {why}"),
                files: vec![r.rel.clone()],
                splits: vec![r.split.clone()],
                key: None,
            }),
            Status::Parsed {
                pixel: PixelOutcome::Undecodable(why),
                ..
            } => out.push(Finding {
                rule: Rule::UndecodablePixels,
                severity: Severity::Warning,
                message: format!("pixel data could not be hashed: {why}"),
                files: vec![r.rel.clone()],
                splits: vec![r.split.clone()],
                key: None,
            }),
            Status::Parsed { .. } => {}
        }
    }

    let missing: Vec<&Record> = records
        .iter()
        .filter(|r| parsed(r).is_some_and(|m| patient_key(m).is_none()))
        .collect();
    if !missing.is_empty() {
        out.push(Finding {
            rule: Rule::MissingPatientId,
            severity: Severity::Warning,
            message: format!(
                "{} file(s) have no PatientID and cannot be checked for patient overlap",
                missing.len()
            ),
            files: sorted_unique(missing.iter().map(|r| &r.rel)),
            splits: sorted_unique(missing.iter().map(|r| &r.split)),
            key: None,
        });
    }

    out.extend(overlap_findings(
        records,
        Rule::PatientOverlap,
        "patient",
        patient_key,
        |k| display_patient_key(k, cfg.show_ids),
    ));
    let raw = |k: &str| k.to_string();
    out.extend(overlap_findings(
        records,
        Rule::StudyOverlap,
        "study",
        |m| m.study_uid.clone(),
        raw,
    ));
    out.extend(overlap_findings(
        records,
        Rule::SeriesOverlap,
        "series",
        |m| m.series_uid.clone(),
        raw,
    ));
    out.extend(overlap_findings(
        records,
        Rule::FrameOfReferenceOverlap,
        "frame of reference",
        |m| m.frame_of_reference_uid.clone(),
        raw,
    ));

    // SOP Instance UID duplicates: any group of 2+ files, error if across splits.
    let mut by_sop: BTreeMap<&str, Vec<&Record>> = BTreeMap::new();
    for r in records {
        if let Some(uid) = parsed(r).and_then(|m| m.sop_instance_uid.as_deref()) {
            by_sop.entry(uid).or_default().push(r);
        }
    }
    for (uid, rs) in by_sop.into_iter().filter(|(_, rs)| rs.len() >= 2) {
        let splits = sorted_unique(rs.iter().map(|r| &r.split));
        let cross = splits.len() >= 2;
        out.push(Finding {
            rule: Rule::SopInstanceDuplicate,
            severity: if cross {
                Severity::Error
            } else {
                Severity::Warning
            },
            message: if cross {
                format!(
                    "{} files share one SOP Instance UID across splits: {}",
                    rs.len(),
                    splits.join(", ")
                )
            } else {
                format!(
                    "{} files share one SOP Instance UID within split {}",
                    rs.len(),
                    splits[0]
                )
            },
            files: sorted_unique(rs.iter().map(|r| &r.rel)),
            splits,
            key: Some(uid.to_string()),
        });
    }

    out.extend(pixel_findings(
        records,
        cfg.hash_threshold,
        cfg.orientation_tolerant,
    ));

    out.sort_by(|a, b| {
        (a.rule, &a.files, &a.key, &a.message).cmp(&(b.rule, &b.files, &b.key, &b.message))
    });
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::fixtures::blobs;
    use crate::pixel::{Orientation, signature, signature_with};

    fn meta() -> Meta {
        Meta {
            frames: 1,
            ..Meta::default()
        }
    }

    fn rec(rel: &str, split: &str, meta: Meta) -> Record {
        Record {
            rel: rel.into(),
            split: split.into(),
            status: Status::Parsed {
                meta,
                pixel: PixelOutcome::NotRequested,
            },
        }
    }

    fn with_pid(rel: &str, split: &str, pid: &str) -> Record {
        rec(
            rel,
            split,
            Meta {
                patient_id: Some(pid.into()),
                ..meta()
            },
        )
    }

    fn hashed(rel: &str, split: &str, seed: u32, size: usize) -> Record {
        let sig = signature(&blobs(size, size, seed), size, size).unwrap();
        Record {
            rel: rel.into(),
            split: split.into(),
            status: Status::Parsed {
                meta: Meta {
                    patient_id: Some(rel.into()),
                    ..meta()
                },
                pixel: PixelOutcome::Hashed(sig),
            },
        }
    }

    fn of(findings: &[Finding], rule: Rule) -> Vec<&Finding> {
        findings.iter().filter(|f| f.rule == rule).collect()
    }

    fn cfg() -> RuleConfig {
        RuleConfig::default()
    }

    #[test]
    fn empty_dataset_warns() {
        let f = audit(&[], &cfg());
        assert_eq!(f.len(), 1);
        assert_eq!(f[0].rule, Rule::InsufficientSplits);
        assert_eq!(f[0].severity, Severity::Warning);
        assert!(f[0].message.contains("no DICOM files"));
    }

    #[test]
    fn single_split_warns() {
        let f = audit(&[with_pid("train/a.dcm", "train", "P1")], &cfg());
        let w = of(&f, Rule::InsufficientSplits);
        assert_eq!(w.len(), 1);
        assert!(w[0].message.contains("at least 2 splits"));
    }

    #[test]
    fn patient_overlap_normalises_case_and_whitespace() {
        let recs = [
            with_pid("train/a.dcm", "train", "  Pat-001 "),
            with_pid("val/b.dcm", "val", "pat-001"),
        ];
        let f = audit(&recs, &cfg());
        let p = of(&f, Rule::PatientOverlap);
        assert_eq!(p.len(), 1);
        assert_eq!(p[0].severity, Severity::Error);
        assert_eq!(p[0].files, vec!["train/a.dcm", "val/b.dcm"]);
        assert_eq!(p[0].splits, vec!["train", "val"]);
    }

    #[test]
    fn patient_id_is_hashed_unless_show_ids() {
        let recs = [
            with_pid("train/a.dcm", "train", "Secret1"),
            with_pid("val/b.dcm", "val", "secret1"),
        ];
        let hidden = audit(&recs, &cfg());
        let key = hidden[0].key.clone().unwrap();
        assert_eq!(key.len(), 8);
        assert!(!key.contains("ecret"));
        let shown = audit(
            &recs,
            &RuleConfig {
                show_ids: true,
                ..cfg()
            },
        );
        assert_eq!(shown[0].key.as_deref(), Some("secret1"));
        // Message and files never carry the raw ID in the default mode.
        let json = serde_json::to_string(&hidden).unwrap();
        assert!(!json.to_lowercase().contains("secret1"));
    }

    #[test]
    fn issuer_is_part_of_the_key() {
        let mk = |rel: &str, split: &str, issuer: Option<&str>| {
            rec(
                rel,
                split,
                Meta {
                    patient_id: Some("P1".into()),
                    issuer: issuer.map(String::from),
                    ..meta()
                },
            )
        };
        let different = [
            mk("a.dcm", "train", Some("A")),
            mk("b.dcm", "val", Some("B")),
        ];
        assert!(of(&audit(&different, &cfg()), Rule::PatientOverlap).is_empty());
        let same = [
            mk("a.dcm", "train", Some("hosp")),
            mk("b.dcm", "val", Some(" HOSP ")),
        ];
        assert_eq!(of(&audit(&same, &cfg()), Rule::PatientOverlap).len(), 1);
    }

    #[test]
    fn same_patient_within_one_split_is_fine() {
        let recs = [
            with_pid("train/a.dcm", "train", "P1"),
            with_pid("train/b.dcm", "train", "P1"),
            with_pid("val/c.dcm", "val", "P2"),
        ];
        assert!(of(&audit(&recs, &cfg()), Rule::PatientOverlap).is_empty());
    }

    #[test]
    fn three_splits_produce_one_finding_listing_all() {
        let recs = [
            with_pid("train/a.dcm", "train", "P1"),
            with_pid("val/b.dcm", "val", "P1"),
            with_pid("test/c.dcm", "test", "P1"),
        ];
        let f = audit(&recs, &cfg());
        let p = of(&f, Rule::PatientOverlap);
        assert_eq!(p.len(), 1);
        assert_eq!(p[0].splits, vec!["test", "train", "val"]);
        assert_eq!(p[0].files.len(), 3);
    }

    #[test]
    fn missing_patient_id_is_reported_and_never_links() {
        let recs = [
            rec("train/a.dcm", "train", meta()),
            rec(
                "val/b.dcm",
                "val",
                Meta {
                    patient_id: Some("   ".into()),
                    ..meta()
                },
            ),
        ];
        let f = audit(&recs, &cfg());
        let m = of(&f, Rule::MissingPatientId);
        assert_eq!(m.len(), 1);
        assert_eq!(m[0].severity, Severity::Warning);
        assert_eq!(m[0].files.len(), 2);
        assert!(of(&f, Rule::PatientOverlap).is_empty());
    }

    fn with_uids(
        rel: &str,
        split: &str,
        study: Option<&str>,
        series: Option<&str>,
        frame: Option<&str>,
    ) -> Record {
        rec(
            rel,
            split,
            Meta {
                patient_id: Some(rel.into()),
                study_uid: study.map(String::from),
                series_uid: series.map(String::from),
                frame_of_reference_uid: frame.map(String::from),
                ..meta()
            },
        )
    }

    #[test]
    fn uid_overlaps_across_splits() {
        let recs = [
            with_uids(
                "train/a.dcm",
                "train",
                Some("1.1"),
                Some("2.1"),
                Some("3.1"),
            ),
            with_uids("val/b.dcm", "val", Some("1.1"), Some("2.1"), Some("3.1")),
        ];
        let f = audit(&recs, &cfg());
        for rule in [
            Rule::StudyOverlap,
            Rule::SeriesOverlap,
            Rule::FrameOfReferenceOverlap,
        ] {
            let found = of(&f, rule);
            assert_eq!(found.len(), 1, "{rule:?}");
            assert_eq!(found[0].severity, Severity::Error);
        }
        assert_eq!(of(&f, Rule::StudyOverlap)[0].key.as_deref(), Some("1.1"));
    }

    #[test]
    fn absent_uids_never_link_and_within_split_is_fine() {
        let recs = [
            with_uids("train/a.dcm", "train", None, None, None),
            with_uids("val/b.dcm", "val", None, None, None),
            with_uids("train/c.dcm", "train", Some("9"), Some("9"), Some("9")),
            with_uids("train/d.dcm", "train", Some("9"), Some("9"), Some("9")),
        ];
        let f = audit(&recs, &cfg());
        for rule in [
            Rule::StudyOverlap,
            Rule::SeriesOverlap,
            Rule::FrameOfReferenceOverlap,
        ] {
            assert!(of(&f, rule).is_empty(), "{rule:?}");
        }
    }

    fn with_sop(rel: &str, split: &str, sop: &str) -> Record {
        rec(
            rel,
            split,
            Meta {
                patient_id: Some(rel.into()),
                sop_instance_uid: Some(sop.into()),
                ..meta()
            },
        )
    }

    #[test]
    fn sop_duplicate_severity_depends_on_splits() {
        let recs = [
            with_sop("train/a.dcm", "train", "1.5"),
            with_sop("val/b.dcm", "val", "1.5"),
            with_sop("train/c.dcm", "train", "1.6"),
            with_sop("train/d.dcm", "train", "1.6"),
            with_sop("train/e.dcm", "train", "1.7"),
        ];
        let f = audit(&recs, &cfg());
        let d = of(&f, Rule::SopInstanceDuplicate);
        assert_eq!(d.len(), 2);
        let cross = d.iter().find(|x| x.key.as_deref() == Some("1.5")).unwrap();
        let within = d.iter().find(|x| x.key.as_deref() == Some("1.6")).unwrap();
        assert_eq!(cross.severity, Severity::Error);
        assert_eq!(within.severity, Severity::Warning);
    }

    #[test]
    fn unreadable_and_undecodable_files_are_reported() {
        let recs = [
            Record {
                rel: "train/bad.dcm".into(),
                split: "train".into(),
                status: Status::Unreadable("eof".into()),
            },
            Record {
                rel: "val/nopix.dcm".into(),
                split: "val".into(),
                status: Status::Parsed {
                    meta: meta(),
                    pixel: PixelOutcome::Undecodable("bad syntax".into()),
                },
            },
        ];
        let f = audit(&recs, &cfg());
        let u = of(&f, Rule::UnreadableFile);
        assert_eq!(u.len(), 1);
        assert!(u[0].message.contains("eof"));
        let p = of(&f, Rule::UndecodablePixels);
        assert_eq!(p.len(), 1);
        assert!(p[0].message.contains("bad syntax"));
        // The unreadable file has no metadata, so it is not also "missing PatientID".
        assert_eq!(of(&f, Rule::MissingPatientId).len(), 1);
        assert_eq!(
            of(&f, Rule::MissingPatientId)[0].files,
            vec!["val/nopix.dcm"]
        );
    }

    #[test]
    fn pixel_duplicates_cross_vs_within_split() {
        let recs = [
            hashed("train/a.dcm", "train", 1, 64),
            hashed("val/b.dcm", "val", 1, 48),
            hashed("train/c.dcm", "train", 2, 64),
            hashed("train/d.dcm", "train", 2, 64),
            hashed("test/e.dcm", "test", 3, 64),
        ];
        let f = audit(&recs, &cfg());
        let p = of(&f, Rule::PixelNearDuplicate);
        assert_eq!(p.len(), 2);
        let cross = p
            .iter()
            .find(|x| x.files.contains(&"val/b.dcm".to_string()))
            .unwrap();
        assert_eq!(cross.severity, Severity::Error);
        assert_eq!(cross.files, vec!["train/a.dcm", "val/b.dcm"]);
        let within = p
            .iter()
            .find(|x| x.files.contains(&"train/c.dcm".to_string()))
            .unwrap();
        assert_eq!(within.severity, Severity::Info);
    }

    /// A record whose image is `blobs(size, size, seed)` after `t`, hashed with variants.
    fn transformed(rel: &str, split: &str, seed: u32, t: Orientation, variants: bool) -> Record {
        let (px, w, h) = t.apply(&blobs(64, 64, seed), 64, 64);
        let sig = signature_with(&px, w, h, variants).unwrap();
        Record {
            rel: rel.into(),
            split: split.into(),
            status: Status::Parsed {
                meta: Meta {
                    patient_id: Some(rel.into()),
                    ..meta()
                },
                pixel: PixelOutcome::Hashed(sig),
            },
        }
    }

    fn oriented_cfg() -> RuleConfig {
        RuleConfig {
            orientation_tolerant: true,
            ..cfg()
        }
    }

    #[test]
    fn transformed_copies_need_the_flag() {
        for t in Orientation::OTHERS {
            let recs = [
                transformed("train/a.dcm", "train", 4, Orientation::Identity, true),
                transformed("val/b.dcm", "val", 4, t, true),
                transformed("test/c.dcm", "test", 9, Orientation::Identity, true),
            ];
            assert!(
                of(&audit(&recs, &cfg()), Rule::PixelNearDuplicate).is_empty(),
                "{t:?} without flag"
            );
            let f = audit(&recs, &oriented_cfg());
            let p = of(&f, Rule::PixelNearDuplicate);
            assert_eq!(p.len(), 1, "{t:?}");
            assert_eq!(p[0].files, vec!["train/a.dcm", "val/b.dcm"]);
            assert_eq!(p[0].severity, Severity::Error);
            assert!(p[0].message.contains(t.label()), "{t:?}: {}", p[0].message);
            // Same result when the copy comes first and in a repeat run.
            let swapped = [recs[1].clone(), recs[0].clone(), recs[2].clone()];
            assert_eq!(
                of(&audit(&swapped, &oriented_cfg()), Rule::PixelNearDuplicate)[0].message,
                p[0].message
            );
            assert_eq!(f, audit(&recs, &oriented_cfg()));
        }
    }

    #[test]
    fn flag_without_variants_changes_nothing() {
        let recs = [
            transformed("train/a.dcm", "train", 4, Orientation::Identity, false),
            transformed("val/b.dcm", "val", 4, Orientation::Rot90, false),
        ];
        assert!(of(&audit(&recs, &oriented_cfg()), Rule::PixelNearDuplicate).is_empty());
    }

    #[test]
    fn direct_match_is_not_labelled_as_transformed() {
        let recs = [
            transformed("train/a.dcm", "train", 4, Orientation::Identity, true),
            transformed("val/b.dcm", "val", 4, Orientation::Identity, true),
        ];
        let f = audit(&recs, &oriented_cfg());
        let p = of(&f, Rule::PixelNearDuplicate);
        assert_eq!(p.len(), 1);
        assert!(!p[0].message.contains('('), "{}", p[0].message);
    }

    #[test]
    fn transformed_copy_within_a_split_is_an_info_cluster() {
        let recs = [
            transformed("train/a.dcm", "train", 4, Orientation::Identity, true),
            transformed("train/b.dcm", "train", 4, Orientation::FlipH, true),
            transformed("val/c.dcm", "val", 9, Orientation::Identity, true),
        ];
        let f = audit(&recs, &oriented_cfg());
        let p = of(&f, Rule::PixelNearDuplicate);
        assert_eq!(p.len(), 1);
        assert_eq!(p[0].severity, Severity::Info);
        assert!(p[0].message.contains("rotated or mirrored"));
    }

    #[test]
    fn unrelated_images_stay_unflagged_with_the_flag() {
        let recs: Vec<Record> = (0..12)
            .map(|i| {
                transformed(
                    &format!("s{}/{i}.dcm", i % 3),
                    &format!("s{}", i % 3),
                    100 + i,
                    Orientation::Identity,
                    true,
                )
            })
            .collect();
        assert!(of(&audit(&recs, &oriented_cfg()), Rule::PixelNearDuplicate).is_empty());
    }

    #[test]
    fn unrelated_images_are_not_flagged() {
        let recs: Vec<Record> = (0..12)
            .map(|i| {
                hashed(
                    &format!("s{}/{i}.dcm", i % 3),
                    &format!("s{}", i % 3),
                    100 + i,
                    64,
                )
            })
            .collect();
        assert!(of(&audit(&recs, &cfg()), Rule::PixelNearDuplicate).is_empty());
    }

    #[test]
    fn cross_split_matches_are_pairs_not_chains() {
        let mk = |rel: &str, split: &str, hash: u64| Record {
            rel: rel.into(),
            split: split.into(),
            status: Status::Parsed {
                meta: Meta {
                    patient_id: Some(rel.into()),
                    ..meta()
                },
                pixel: PixelOutcome::Hashed(PixelSig {
                    variants: Vec::new(),
                    hash,
                    thumb: vec![100; 256],
                }),
            },
        };
        // a~b and b~c are within the threshold, a~c is not (distance 6 > 4).
        let recs = [
            mk("a.dcm", "train", 0),
            mk("b.dcm", "val", 0b0011),
            mk("c.dcm", "test", 0b111111),
        ];
        let f = audit(&recs, &cfg());
        let p = of(&f, Rule::PixelNearDuplicate);
        assert_eq!(p.len(), 2);
        assert!(p.iter().all(|x| x.files.len() == 2));
        assert!(p.iter().all(|x| x.severity == Severity::Error));
    }

    #[test]
    fn hash_threshold_boundary() {
        let mk = |rel: &str, split: &str, hash: u64| Record {
            rel: rel.into(),
            split: split.into(),
            status: Status::Parsed {
                meta: Meta {
                    patient_id: Some(rel.into()),
                    ..meta()
                },
                pixel: PixelOutcome::Hashed(PixelSig {
                    variants: Vec::new(),
                    hash,
                    thumb: vec![100; 256],
                }),
            },
        };
        let at = [mk("a.dcm", "train", 0), mk("b.dcm", "val", 0xFF)]; // distance 8
        let over = [mk("a.dcm", "train", 0), mk("b.dcm", "val", 0x1FF)]; // distance 9
        let c = RuleConfig {
            hash_threshold: 8,
            ..cfg()
        };
        assert_eq!(of(&audit(&at, &c), Rule::PixelNearDuplicate).len(), 1);
        assert!(of(&audit(&over, &c), Rule::PixelNearDuplicate).is_empty());
    }

    #[test]
    fn hash_match_needs_pixel_confirmation() {
        let mk = |rel: &str, split: &str, fill: u8| Record {
            rel: rel.into(),
            split: split.into(),
            status: Status::Parsed {
                meta: Meta {
                    patient_id: Some(rel.into()),
                    ..meta()
                },
                pixel: PixelOutcome::Hashed(PixelSig {
                    variants: Vec::new(),
                    hash: 42,
                    thumb: vec![fill; 256],
                }),
            },
        };
        let recs = [mk("a.dcm", "train", 0), mk("b.dcm", "val", 255)];
        assert!(of(&audit(&recs, &cfg()), Rule::PixelNearDuplicate).is_empty());
    }

    #[test]
    fn output_is_sorted_and_independent_of_input_order() {
        let mut recs = vec![
            with_pid("val/b.dcm", "val", "P1"),
            with_pid("train/a.dcm", "train", "P1"),
            with_sop("test/z.dcm", "test", "9"),
            with_sop("val/y.dcm", "val", "9"),
        ];
        let a = audit(&recs, &cfg());
        recs.reverse();
        assert_eq!(a, audit(&recs, &cfg()));
        let rules: Vec<Rule> = a.iter().map(|f| f.rule).collect();
        let mut sorted = rules.clone();
        sorted.sort();
        assert_eq!(rules, sorted);
    }
}
