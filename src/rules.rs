//! Leakage rules. Pure functions over [`Record`]s: no disk access.

use std::collections::{BTreeMap, BTreeSet};

use serde::Serialize;

use crate::acquisition;
use crate::extract::{Meta, PixelOutcome, Record, Status};
use crate::index::{near_pairs, near_variant_pairs};
use crate::pixel::{Orientation, PixelSig, confirm, confirm_oriented};
use crate::sha256::sha256_hex;

/// Default maximum dHash Hamming distance (out of 64 bits) for near-duplicates.
pub const DEFAULT_HASH_THRESHOLD: u32 = 2;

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
    AcquisitionConfounder,
    BurnedInAnnotation,
    MixedModality,
    InconsistentSeriesGeometry,
    DuplicateInstanceNumber,
}

impl Rule {
    pub const ALL: [Rule; 15] = [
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
        Rule::AcquisitionConfounder,
        Rule::BurnedInAnnotation,
        Rule::MixedModality,
        Rule::InconsistentSeriesGeometry,
        Rule::DuplicateInstanceNumber,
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
            Rule::AcquisitionConfounder => "acquisition-confounder",
            Rule::BurnedInAnnotation => "burned-in-annotation",
            Rule::MixedModality => "mixed-modality",
            Rule::InconsistentSeriesGeometry => "inconsistent-series-geometry",
            Rule::DuplicateInstanceNumber => "duplicate-instance-number",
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
pub(crate) fn patient_key(meta: &Meta) -> Option<String> {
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

pub(crate) fn display_patient_key(key: &str, show_ids: bool) -> String {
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

/// Largest allowed difference per component of PixelSpacing (mm) and of the
/// direction cosines in ImageOrientationPatient.
const GEOMETRY_TOLERANCE: f64 = 1e-3;

fn parse_numbers(s: &str) -> Option<Vec<f64>> {
    s.split('\\')
        .map(|v| v.trim().parse::<f64>().ok().filter(|x| x.is_finite()))
        .collect()
}

fn close(a: &str, b: &str) -> bool {
    match (parse_numbers(a), parse_numbers(b)) {
        (Some(x), Some(y)) => {
            x.len() == y.len()
                && x.iter()
                    .zip(&y)
                    .all(|(p, q)| (p - q).abs() <= GEOMETRY_TOLERANCE)
        }
        _ => a == b,
    }
}

/// Files of each series (by SeriesInstanceUID, across splits), in record order.
fn by_series(records: &[Record]) -> BTreeMap<&str, Vec<(&Record, &Meta)>> {
    let mut groups: BTreeMap<&str, Vec<(&Record, &Meta)>> = BTreeMap::new();
    for r in records {
        if let Some(m) = parsed(r)
            && let Some(uid) = m.series_uid.as_deref()
        {
            groups.entry(uid).or_default().push((r, m));
        }
    }
    groups
}

fn finding_for(rule: Rule, severity: Severity, message: String, rs: &[&Record]) -> Finding {
    Finding {
        rule,
        severity,
        message,
        files: sorted_unique(rs.iter().map(|r| &r.rel)),
        splits: sorted_unique(rs.iter().map(|r| &r.split)),
        key: None,
    }
}

/// Files that differ from the most common value of one attribute. Files
/// without the attribute are ignored; ties go to the smaller value. Nothing
/// is reported unless one value holds a strict majority.
fn outliers<'a, T: Ord + Clone>(
    files: &[(&'a Record, &Meta)],
    get: impl Fn(&Meta) -> Option<T>,
    same: impl Fn(&T, &T) -> bool,
) -> Vec<&'a Record> {
    let vals: Vec<(&Record, T)> = files
        .iter()
        .filter_map(|(r, m)| Some((*r, get(m)?)))
        .collect();
    let mut counts: BTreeMap<&T, usize> = BTreeMap::new();
    for (_, v) in &vals {
        *counts.entry(v).or_default() += 1;
    }
    let Some(modal) = counts
        .iter()
        .max_by_key(|(v, n)| (**n, std::cmp::Reverse(*v)))
        .map(|(v, _)| (*v).clone())
    else {
        return Vec::new();
    };
    // Without a strict majority (for example a 3-plane localizer series with
    // three orientations in equal parts) no value is the "normal" one.
    let agreeing = vals.iter().filter(|(_, v)| same(v, &modal)).count();
    if agreeing * 2 <= vals.len() {
        return Vec::new();
    }
    vals.into_iter()
        .filter(|(_, v)| !same(v, &modal))
        .map(|(r, _)| r)
        .collect()
}

fn hygiene_findings(records: &[Record]) -> Vec<Finding> {
    let mut out = Vec::new();

    let burned: Vec<&Record> = records
        .iter()
        .filter(|r| {
            parsed(r)
                .and_then(|m| m.burned_in.as_deref())
                .is_some_and(|v| v.eq_ignore_ascii_case("YES"))
        })
        .collect();
    if !burned.is_empty() {
        out.push(finding_for(
            Rule::BurnedInAnnotation,
            Severity::Warning,
            format!(
                "{} file(s) declare BurnedInAnnotation=YES; pixels may contain patient data",
                burned.len()
            ),
            &burned,
        ));
    }

    for (uid, files) in by_series(records) {
        let rs: Vec<&Record> = files.iter().map(|(r, _)| *r).collect();

        let modalities: BTreeSet<&str> = files
            .iter()
            .filter_map(|(_, m)| m.modality.as_deref())
            .collect();
        if modalities.len() > 1 {
            let mut f = finding_for(
                Rule::MixedModality,
                Severity::Warning,
                format!(
                    "series contains {} modalities: {}",
                    modalities.len(),
                    modalities.into_iter().collect::<Vec<_>>().join(", ")
                ),
                &rs,
            );
            f.key = Some(uid.to_string());
            out.push(f);
        }

        let size = outliers(&files, |m| Some((m.rows?, m.columns?)), |a, b| a == b);
        let spacing = outliers(&files, |m| m.pixel_spacing.clone(), |a, b| close(a, b));
        let orient = outliers(&files, |m| m.orientation.clone(), |a, b| close(a, b));
        let mut differing = Vec::new();
        let mut odd: Vec<&Record> = Vec::new();
        for (name, set) in [
            ("Rows/Columns", size),
            ("PixelSpacing", spacing),
            ("ImageOrientationPatient", orient),
        ] {
            if !set.is_empty() {
                differing.push(name);
                odd.extend(set);
            }
        }
        if !differing.is_empty() {
            odd.sort_by(|a, b| a.rel.cmp(&b.rel));
            odd.dedup_by(|a, b| a.rel == b.rel);
            let mut f = finding_for(
                Rule::InconsistentSeriesGeometry,
                Severity::Warning,
                format!(
                    "{} of {} files differ from the series majority in: {}",
                    odd.len(),
                    files.len(),
                    differing.join(", ")
                ),
                &odd,
            );
            f.key = Some(uid.to_string());
            out.push(f);
        }

        // Several files may share an InstanceNumber only if they are the same
        // instance (reported by sop-instance-duplicate), so count distinct SOPs.
        let mut by_number: BTreeMap<i64, Vec<(&Record, &Meta)>> = BTreeMap::new();
        for (r, m) in &files {
            if let Some(n) = m.instance_number {
                by_number.entry(n).or_default().push((*r, *m));
            }
        }
        for (n, group) in by_number {
            let distinct: BTreeSet<&str> = group
                .iter()
                .map(|(r, m)| m.sop_instance_uid.as_deref().unwrap_or(&r.rel))
                .collect();
            if distinct.len() >= 2 {
                let gr: Vec<&Record> = group.iter().map(|(r, _)| *r).collect();
                let mut f = finding_for(
                    Rule::DuplicateInstanceNumber,
                    Severity::Info,
                    format!(
                        "InstanceNumber {n} is used by {} files in one series",
                        gr.len()
                    ),
                    &gr,
                );
                f.key = Some(uid.to_string());
                out.push(f);
            }
        }
    }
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
    out.extend(acquisition::analyze(records, cfg.show_ids).1);
    out.extend(hygiene_findings(records));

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
        let c = RuleConfig {
            hash_threshold: 4,
            ..cfg()
        };
        let f = audit(&recs, &c);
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

    fn series_rec(rel: &str, series: &str, edit: impl FnOnce(&mut Meta)) -> Record {
        let mut m = Meta {
            series_uid: Some(series.into()),
            sop_instance_uid: Some(format!("sop-{rel}")),
            ..meta()
        };
        edit(&mut m);
        rec(rel, "train", m)
    }

    fn rule_findings(recs: &[Record], rule: Rule) -> Vec<Finding> {
        audit(recs, &cfg())
            .into_iter()
            .filter(|f| f.rule == rule)
            .collect()
    }

    #[test]
    fn burned_in_annotation() {
        let yes =
            |rel: &str, v: Option<&str>| series_rec(rel, "s", |m| m.burned_in = v.map(Into::into));
        let recs = [yes("a", Some("YES")), yes("b", Some("NO")), yes("c", None)];
        let f = rule_findings(&recs, Rule::BurnedInAnnotation);
        assert_eq!(f.len(), 1);
        assert_eq!(f[0].files, ["a"]);
        assert_eq!(f[0].severity, Severity::Warning);
        assert!(rule_findings(&recs[1..], Rule::BurnedInAnnotation).is_empty());
    }

    #[test]
    fn mixed_modality() {
        let mk = |rel: &str, series: &str, md: Option<&str>| {
            series_rec(rel, series, |m| m.modality = md.map(Into::into))
        };
        let mixed = [mk("a", "s", Some("CT")), mk("b", "s", Some("MR"))];
        let f = rule_findings(&mixed, Rule::MixedModality);
        assert_eq!(f.len(), 1);
        assert_eq!(f[0].key.as_deref(), Some("s"));
        // Same modality, other series, and a missing modality are all quiet.
        let quiet = [
            mk("a", "s", Some("CT")),
            mk("b", "s", Some("CT")),
            mk("c", "s", None),
            mk("d", "t", Some("MR")),
        ];
        assert!(rule_findings(&quiet, Rule::MixedModality).is_empty());
    }

    #[test]
    fn inconsistent_series_geometry() {
        let mk = |rel: &str, rows: Option<u32>, sp: Option<&str>, or: Option<&str>| {
            series_rec(rel, "s", |m| {
                m.rows = rows;
                m.columns = rows;
                m.pixel_spacing = sp.map(Into::into);
                m.orientation = or.map(Into::into);
            })
        };
        let o = "1\\0\\0\\0\\1\\0";
        let base = |rel| mk(rel, Some(64), Some("0.5\\0.5"), Some(o));
        let clean = [base("a"), base("b"), base("c")];
        assert!(rule_findings(&clean, Rule::InconsistentSeriesGeometry).is_empty());
        // Differences within tolerance are ignored.
        let jitter = [
            base("a"),
            mk(
                "b",
                Some(64),
                Some("0.5004\\0.5"),
                Some("1.0000001\\0\\0\\0\\1\\0"),
            ),
        ];
        assert!(rule_findings(&jitter, Rule::InconsistentSeriesGeometry).is_empty());
        // Outliers are reported against the majority.
        let bad = [
            base("a"),
            base("b"),
            mk("c", Some(32), Some("0.5\\0.5"), Some(o)),
            mk("d", Some(64), Some("0.8\\0.8"), Some(o)),
            mk("e", Some(64), Some("0.5\\0.5"), Some("0\\1\\0\\1\\0\\0")),
        ];
        let f = rule_findings(&bad, Rule::InconsistentSeriesGeometry);
        assert_eq!(f.len(), 1);
        assert_eq!(f[0].files, ["c", "d", "e"]);
        assert!(
            f[0].message
                .contains("Rows/Columns, PixelSpacing, ImageOrientationPatient")
        );
        // Missing tags (multi-frame files) are skipped, not flagged.
        let missing = [base("a"), mk("b", None, None, None)];
        assert!(rule_findings(&missing, Rule::InconsistentSeriesGeometry).is_empty());
    }

    #[test]
    fn localizer_with_three_planes_is_not_flagged() {
        let planes = ["1\\0\\0\\0\\1\\0", "0\\1\\0\\0\\0\\1", "1\\0\\0\\0\\0\\1"];
        let recs: Vec<Record> = (0..6)
            .map(|i| {
                series_rec(&format!("f{i}"), "loc", |m| {
                    m.orientation = Some(planes[i % 3].into());
                })
            })
            .collect();
        assert!(rule_findings(&recs, Rule::InconsistentSeriesGeometry).is_empty());
    }

    #[test]
    fn duplicate_instance_number() {
        let mk = |rel: &str, series: &str, n: Option<i64>, sop: &str| {
            series_rec(rel, series, |m| {
                m.instance_number = n;
                m.sop_instance_uid = Some(sop.into());
            })
        };
        let dup = [mk("a", "s", Some(1), "1"), mk("b", "s", Some(1), "2")];
        let f = rule_findings(&dup, Rule::DuplicateInstanceNumber);
        assert_eq!(f.len(), 1);
        assert_eq!(f[0].severity, Severity::Info);
        // Same number in different series, same SOP twice, or no number: quiet.
        let quiet = [
            mk("a", "s", Some(1), "1"),
            mk("b", "t", Some(1), "2"),
            mk("c", "s", Some(1), "1"),
            mk("d", "s", None, "3"),
            mk("e", "s", None, "4"),
        ];
        assert!(rule_findings(&quiet, Rule::DuplicateInstanceNumber).is_empty());
    }
}
