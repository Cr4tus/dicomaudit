//! Per-split dataset summary for the `stats` command. No pass/fail logic.

use std::collections::{BTreeMap, BTreeSet};
use std::fmt::Write;

use serde::Serialize;

use crate::error::Result;
use crate::extract::{Record, Status};
use crate::report::SCHEMA_VERSION;
use crate::rules::patient_key;

/// Modality label for files without a `Modality` value.
pub const UNKNOWN_MODALITY: &str = "unknown";

/// Counts for one split, or for the whole dataset.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize)]
pub struct Counts {
    /// All files, including unreadable ones.
    pub files: usize,
    pub unreadable: usize,
    /// Distinct patients (`PatientID` plus issuer, case-folded). Files
    /// without a `PatientID` are not counted here.
    pub patients: usize,
    /// Readable files without a `PatientID`.
    pub files_without_patient_id: usize,
    /// Distinct `StudyInstanceUID` values; files without one are not counted.
    pub studies: usize,
    /// Distinct `SeriesInstanceUID` values; files without one are not counted.
    pub series: usize,
    /// Readable files, one DICOM instance each.
    pub instances: usize,
    /// Sum of `NumberOfFrames` (1 when absent) over readable files.
    pub frames: u64,
    pub modalities: BTreeMap<String, usize>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Stats {
    pub splits: BTreeMap<String, Counts>,
    /// Distinct counts over the whole dataset: a patient present in two
    /// splits counts once here.
    pub totals: Counts,
}

#[derive(Default)]
struct Acc {
    counts: Counts,
    patients: BTreeSet<String>,
    studies: BTreeSet<String>,
    series: BTreeSet<String>,
}

impl Acc {
    fn add(&mut self, status: &Status) {
        self.counts.files += 1;
        let Status::Parsed { meta, .. } = status else {
            self.counts.unreadable += 1;
            return;
        };
        self.counts.instances += 1;
        self.counts.frames += u64::from(meta.frames);
        match patient_key(meta) {
            Some(k) => {
                self.patients.insert(k);
            }
            None => self.counts.files_without_patient_id += 1,
        }
        if let Some(u) = &meta.study_uid {
            self.studies.insert(u.clone());
        }
        if let Some(u) = &meta.series_uid {
            self.series.insert(u.clone());
        }
        let modality = meta
            .modality
            .as_deref()
            .map(|m| m.trim().to_uppercase())
            .filter(|m| !m.is_empty())
            .unwrap_or_else(|| UNKNOWN_MODALITY.to_string());
        *self.counts.modalities.entry(modality).or_insert(0) += 1;
    }

    fn finish(mut self) -> Counts {
        self.counts.patients = self.patients.len();
        self.counts.studies = self.studies.len();
        self.counts.series = self.series.len();
        self.counts
    }
}

/// Aggregates records per split. The result does not depend on record order.
pub fn compute(records: &[Record]) -> Stats {
    let mut per_split: BTreeMap<String, Acc> = BTreeMap::new();
    let mut total = Acc::default();
    for r in records {
        per_split.entry(r.split.clone()).or_default().add(&r.status);
        total.add(&r.status);
    }
    Stats {
        splits: per_split
            .into_iter()
            .map(|(k, a)| (k, a.finish()))
            .collect(),
        totals: total.finish(),
    }
}

/// What was asked for; echoed in the JSON output.
#[derive(Debug, Serialize)]
pub struct StatsSettings {
    pub splits: Option<Vec<String>>,
    pub split_map: bool,
}

#[derive(Serialize)]
struct JsonReport<'a> {
    schema_version: u32,
    tool: Tool,
    settings: &'a StatsSettings,
    splits: &'a BTreeMap<String, Counts>,
    totals: &'a Counts,
}

#[derive(Serialize)]
struct Tool {
    name: &'static str,
    version: &'static str,
}

pub fn render_json(settings: &StatsSettings, stats: &Stats) -> Result<String> {
    let report = JsonReport {
        schema_version: SCHEMA_VERSION,
        tool: Tool {
            name: "dicomaudit",
            version: env!("CARGO_PKG_VERSION"),
        },
        settings,
        splits: &stats.splits,
        totals: &stats.totals,
    };
    let mut s = serde_json::to_string_pretty(&report)?;
    s.push('\n');
    Ok(s)
}

fn modalities(c: &Counts) -> String {
    if c.modalities.is_empty() {
        return "-".to_string();
    }
    c.modalities
        .iter()
        .map(|(m, n)| format!("{m} {n}"))
        .collect::<Vec<_>>()
        .join(", ")
}

fn rows(stats: &Stats) -> Vec<(&str, &Counts)> {
    let mut rows: Vec<(&str, &Counts)> =
        stats.splits.iter().map(|(k, c)| (k.as_str(), c)).collect();
    rows.push(("Total", &stats.totals));
    rows
}

const HEADERS: [&str; 10] = [
    "Split",
    "Files",
    "Unreadable",
    "Patients",
    "No PatientID",
    "Studies",
    "Series",
    "Instances",
    "Frames",
    "Modalities",
];

fn cells(name: &str, c: &Counts) -> Vec<String> {
    vec![
        name.to_string(),
        c.files.to_string(),
        c.unreadable.to_string(),
        c.patients.to_string(),
        c.files_without_patient_id.to_string(),
        c.studies.to_string(),
        c.series.to_string(),
        c.instances.to_string(),
        c.frames.to_string(),
        modalities(c),
    ]
}

/// Markdown table, one row per split plus a total row.
pub fn render_markdown(stats: &Stats) -> String {
    let escape = |s: &str| s.replace('|', "\\|");
    let mut out = format!("| {} |\n", HEADERS.join(" | "));
    out.push_str("|---|---:|---:|---:|---:|---:|---:|---:|---:|---|\n");
    for (name, c) in rows(stats) {
        let mut row = cells(name, c);
        row[0] = escape(&row[0]);
        let _ = writeln!(out, "| {} |", row.join(" | "));
    }
    out
}

/// Aligned plain-text table.
pub fn render_text(stats: &Stats) -> String {
    let table: Vec<Vec<String>> = rows(stats).into_iter().map(|(n, c)| cells(n, c)).collect();
    let widths: Vec<usize> = (0..HEADERS.len())
        .map(|i| {
            table
                .iter()
                .map(|r| r[i].chars().count())
                .chain([HEADERS[i].chars().count()])
                .max()
                .unwrap_or(0)
        })
        .collect();
    let line = |cols: Vec<String>| {
        let mut s = String::new();
        for (i, c) in cols.iter().enumerate() {
            let pad = widths[i].saturating_sub(c.chars().count());
            // Names and modalities left, numbers right; no trailing padding.
            if i == 0 || i == cols.len() - 1 {
                s.push_str(c);
                if i + 1 < cols.len() {
                    s.push_str(&" ".repeat(pad));
                }
            } else {
                s.push_str(&" ".repeat(pad));
                s.push_str(c);
            }
            if i + 1 < cols.len() {
                s.push_str("  ");
            }
        }
        s.push('\n');
        s
    };
    let mut out = line(HEADERS.iter().map(|h| h.to_string()).collect());
    for r in table {
        out.push_str(&line(r));
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::extract::{Meta, PixelOutcome};

    fn rec(
        split: &str,
        pid: Option<&str>,
        study: Option<&str>,
        series: Option<&str>,
        modality: Option<&str>,
        frames: u32,
    ) -> Record {
        Record {
            rel: "x.dcm".into(),
            split: split.into(),
            status: Status::Parsed {
                meta: Meta {
                    patient_id: pid.map(String::from),
                    study_uid: study.map(String::from),
                    series_uid: series.map(String::from),
                    modality: modality.map(String::from),
                    frames,
                    ..Meta::default()
                },
                pixel: PixelOutcome::NotRequested,
            },
        }
    }

    fn bad(split: &str) -> Record {
        Record {
            rel: "bad.dcm".into(),
            split: split.into(),
            status: Status::Unreadable("x".into()),
        }
    }

    #[test]
    fn patient_counted_once_across_series_and_studies() {
        let recs = vec![
            rec("train", Some("A"), Some("s1"), Some("r1"), Some("CT"), 1),
            rec("train", Some("a "), Some("s1"), Some("r2"), Some("CT"), 1),
            rec("train", Some("A"), Some("s2"), Some("r3"), Some("MR"), 4),
            rec("val", Some("B"), Some("s9"), Some("r9"), Some("ct"), 1),
        ];
        let s = compute(&recs);
        let t = &s.splits["train"];
        assert_eq!((t.files, t.patients, t.studies, t.series), (3, 1, 2, 3));
        assert_eq!((t.instances, t.frames), (3, 6));
        assert_eq!(t.modalities["CT"], 2);
        assert_eq!(t.modalities["MR"], 1);
        assert_eq!(s.splits["val"].modalities["CT"], 1);
        assert_eq!(s.totals.patients, 2);
        assert_eq!(s.totals.files, 4);
    }

    #[test]
    fn patient_in_two_splits_counts_once_in_totals_only() {
        let recs = vec![
            rec("train", Some("A"), None, None, None, 1),
            rec("val", Some("A"), None, None, None, 1),
        ];
        let s = compute(&recs);
        assert_eq!(s.splits["train"].patients, 1);
        assert_eq!(s.splits["val"].patients, 1);
        assert_eq!(s.totals.patients, 1);
    }

    #[test]
    fn missing_patient_id_is_counted_separately() {
        let recs = vec![
            rec("train", None, None, None, None, 1),
            rec("train", Some("  "), None, None, None, 1),
            rec("train", Some("A"), None, None, None, 1),
        ];
        let c = &compute(&recs).splits["train"];
        assert_eq!(c.patients, 1);
        assert_eq!(c.files_without_patient_id, 2);
        assert_eq!(c.studies, 0);
        assert_eq!(c.modalities["unknown"], 3);
    }

    #[test]
    fn unreadable_files_are_counted_not_aggregated() {
        let recs = vec![bad("train"), rec("train", Some("A"), None, None, None, 2)];
        let c = &compute(&recs).splits["train"];
        assert_eq!((c.files, c.unreadable, c.instances, c.frames), (2, 1, 1, 2));
        assert_eq!(c.files_without_patient_id, 0);
    }

    #[test]
    fn result_does_not_depend_on_order() {
        let mut recs = vec![
            rec("b", Some("A"), Some("s"), Some("r"), Some("CT"), 1),
            rec("a", Some("B"), Some("t"), Some("q"), Some("MR"), 3),
            bad("a"),
        ];
        let first = compute(&recs);
        recs.reverse();
        assert_eq!(first, compute(&recs));
        assert_eq!(
            first.splits.keys().map(String::as_str).collect::<Vec<_>>(),
            ["a", "b"]
        );
    }

    #[test]
    fn renders_never_contain_patient_ids() {
        let recs = vec![rec("train", Some("SECRET-ID"), None, None, Some("CT"), 1)];
        let s = compute(&recs);
        let settings = StatsSettings {
            splits: None,
            split_map: false,
        };
        for out in [
            render_text(&s),
            render_markdown(&s),
            render_json(&settings, &s).unwrap(),
        ] {
            assert!(!out.to_lowercase().contains("secret"));
        }
    }

    #[test]
    fn markdown_has_header_rows_and_total() {
        let recs = vec![
            rec("tr|ain", Some("A"), None, None, Some("CT"), 1),
            rec("val", Some("B"), None, None, None, 1),
        ];
        let md = render_markdown(&compute(&recs));
        let lines: Vec<&str> = md.lines().collect();
        assert_eq!(lines.len(), 5);
        assert!(lines[0].starts_with("| Split | Files |"));
        assert!(lines[2].starts_with("| tr\\|ain | 1 |"));
        assert!(lines[2].ends_with("| CT 1 |"));
        assert!(lines[4].starts_with("| Total | 2 |"));
        assert!(lines[4].ends_with("| CT 1, unknown 1 |"));
    }

    #[test]
    fn empty_dataset_has_only_a_zero_total() {
        let s = compute(&[]);
        assert!(s.splits.is_empty());
        assert_eq!(s.totals, Counts::default());
        assert_eq!(render_markdown(&s).lines().count(), 3);
    }
}
