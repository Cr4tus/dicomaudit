//! Acquisition confounders: scanner, site and station per split. A model can
//! learn the scanner instead of the disease when one scanner only appears in
//! one split. Pure functions over [`Record`]s.

use std::collections::{BTreeMap, BTreeSet};
use std::fmt::Write as _;

use serde::Serialize;

use crate::extract::{Meta, Record, Status, is_derived_modality};
use crate::rules::patient_key;
use crate::rules::{Finding, Rule, Severity};
use crate::sha256::sha256_hex;

/// An attribute is only evaluated when at least this share (in percent) of
/// the readable files carry it; otherwise missing tags would drown the report.
pub const MIN_COVERAGE_PERCENT: usize = 80;

/// A value is reported only when at least this many different patients carry
/// it. A scanner that scanned one patient is in one split by definition.
pub const MIN_PATIENTS: usize = 2;

/// Counts of files per split for one value, e.g. one scanner model.
#[derive(Debug, Clone, Serialize, PartialEq, Eq)]
pub struct ValueRow {
    /// Raw for manufacturer and model; a hash prefix for institution and
    /// station names unless `--show-ids` is set.
    pub value: String,
    /// Every split of the dataset appears, with 0 where the value is absent.
    pub files_by_split: BTreeMap<String, usize>,
}

#[derive(Debug, Clone, Serialize, PartialEq, Eq)]
pub struct AttributeTable {
    /// `scanner`, `site` or `station`.
    pub attribute: &'static str,
    /// Readable files.
    pub files_total: usize,
    pub files_with_value: usize,
    /// False when too few files carry the tag or the dataset has fewer than
    /// two splits. No finding is raised then.
    pub evaluated: bool,
    pub values: Vec<ValueRow>,
    /// Readable files without the tag, per split.
    pub missing_by_split: BTreeMap<String, usize>,
}

struct Attribute {
    name: &'static str,
    /// Hashed unless `--show-ids`: can identify a site or a person.
    private: bool,
    /// The raw value; grouping is case-insensitive.
    value: fn(&Meta) -> Option<String>,
}

const ATTRIBUTES: [Attribute; 3] = [
    Attribute {
        name: "scanner",
        private: false,
        value: |m| {
            let maker = m.manufacturer.as_deref()?;
            Some(match m.model.as_deref() {
                Some(model) => format!("{maker} / {model}"),
                None => maker.to_string(),
            })
        },
    },
    Attribute {
        name: "site",
        private: true,
        value: |m| m.institution.clone(),
    },
    Attribute {
        name: "station",
        private: true,
        value: |m| m.station.clone(),
    },
];

struct Group<'a> {
    raw: String,
    patients: BTreeSet<String>,
    files_by_split: BTreeMap<&'a str, Vec<&'a str>>,
}

fn analyze_attribute(
    records: &[Record],
    attr: &Attribute,
    splits: &[String],
    show_ids: bool,
) -> (AttributeTable, Vec<Finding>) {
    let mut groups: BTreeMap<String, Group> = BTreeMap::new();
    let mut missing_by_split: BTreeMap<String, usize> =
        splits.iter().map(|s| (s.clone(), 0)).collect();
    let (mut total, mut with_value) = (0, 0);
    for r in records {
        let Status::Parsed { meta, .. } = &r.status else {
            continue;
        };
        if is_derived_modality(meta.modality.as_deref()) {
            continue;
        }
        total += 1;
        match (attr.value)(meta) {
            Some(raw) => {
                with_value += 1;
                let group = groups
                    .entry(raw.trim().to_lowercase())
                    .or_insert_with(|| Group {
                        raw,
                        patients: BTreeSet::new(),
                        files_by_split: BTreeMap::new(),
                    });
                // A file without a patient ID counts as its own patient.
                group
                    .patients
                    .insert(patient_key(meta).unwrap_or_else(|| r.rel.clone()));
                group
                    .files_by_split
                    .entry(&r.split)
                    .or_default()
                    .push(&r.rel);
            }
            None => *missing_by_split.entry(r.split.clone()).or_insert(0) += 1,
        }
    }
    let display = |key: &str, g: &Group| {
        if attr.private && !show_ids {
            sha256_hex(key.as_bytes())[..8].to_string()
        } else {
            g.raw.clone()
        }
    };
    let evaluated =
        splits.len() >= 2 && with_value > 0 && with_value * 100 >= total * MIN_COVERAGE_PERCENT;

    let mut findings = Vec::new();
    // A confounder needs a choice: with one value overall there is nothing to learn.
    if evaluated && groups.len() >= 2 {
        for (key, g) in &groups {
            if g.files_by_split.len() != 1 || g.patients.len() < MIN_PATIENTS {
                continue;
            }
            let (split, files) = g.files_by_split.iter().next().expect("one split");
            let shown = display(key, g);
            let mut files: Vec<String> = files.iter().map(|f| f.to_string()).collect();
            files.sort();
            findings.push(Finding {
                rule: Rule::AcquisitionConfounder,
                severity: Severity::Info,
                message: format!(
                    "{} {shown} appears only in split {split} ({} files); a model may learn it instead of the finding",
                    attr.name,
                    files.len()
                ),
                files,
                splits: vec![split.to_string()],
                key: Some(shown),
            });
        }
    }

    let values = groups
        .iter()
        .map(|(key, g)| ValueRow {
            value: display(key, g),
            files_by_split: splits
                .iter()
                .map(|s| {
                    let n = g.files_by_split.get(s.as_str()).map_or(0, Vec::len);
                    (s.clone(), n)
                })
                .collect(),
        })
        .collect();
    let table = AttributeTable {
        attribute: attr.name,
        files_total: total,
        files_with_value: with_value,
        evaluated,
        values,
        missing_by_split,
    };
    (table, findings)
}

/// Per-split tables and the `acquisition-confounder` findings. The tables are
/// empty when no file could be read.
pub fn analyze(records: &[Record], show_ids: bool) -> (Vec<AttributeTable>, Vec<Finding>) {
    if !records
        .iter()
        .any(|r| matches!(r.status, Status::Parsed { .. }))
    {
        return (Vec::new(), Vec::new());
    }
    let splits: Vec<String> = records
        .iter()
        .map(|r| &r.split)
        .collect::<BTreeSet<_>>()
        .into_iter()
        .cloned()
        .collect();
    let mut tables = Vec::new();
    let mut findings = Vec::new();
    for attr in &ATTRIBUTES {
        let (t, f) = analyze_attribute(records, attr, &splits, show_ids);
        tables.push(t);
        findings.extend(f);
    }
    (tables, findings)
}

/// Text section for the tables. Attributes no file carries are left out.
pub fn render_text(tables: &[AttributeTable]) -> String {
    let mut out = String::new();
    for t in tables.iter().filter(|t| t.files_with_value > 0) {
        let note = if t.evaluated {
            String::new()
        } else {
            format!(", not evaluated: needs {MIN_COVERAGE_PERCENT}% coverage and 2 splits")
        };
        let _ = writeln!(
            out,
            "\nacquisition: {} ({} of {} files have the tag{note})",
            t.attribute, t.files_with_value, t.files_total
        );
        let splits: Vec<&String> = t.missing_by_split.keys().collect();
        let mut rows: Vec<Vec<String>> = vec![
            std::iter::once("value".to_string())
                .chain(splits.iter().map(|s| s.to_string()))
                .collect(),
        ];
        for v in &t.values {
            rows.push(
                std::iter::once(v.value.clone())
                    .chain(splits.iter().map(|s| v.files_by_split[*s].to_string()))
                    .collect(),
            );
        }
        if t.missing_by_split.values().any(|n| *n > 0) {
            rows.push(
                std::iter::once("(missing)".to_string())
                    .chain(splits.iter().map(|s| t.missing_by_split[*s].to_string()))
                    .collect(),
            );
        }
        let widths: Vec<usize> = (0..rows[0].len())
            .map(|c| rows.iter().map(|r| r[c].chars().count()).max().unwrap_or(0))
            .collect();
        for row in rows {
            let cells: Vec<String> = row
                .iter()
                .enumerate()
                .map(|(c, cell)| {
                    if c == 0 {
                        format!("{cell:<w$}", w = widths[c])
                    } else {
                        format!("{cell:>w$}", w = widths[c])
                    }
                })
                .collect();
            let _ = writeln!(out, "  {}", cells.join("  ").trim_end());
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::extract::PixelOutcome;

    fn rec(split: &str, n: usize, scanner: Option<(&str, &str)>, site: Option<&str>) -> Record {
        Record {
            rel: format!("{split}/{n}.dcm"),
            split: split.into(),
            status: Status::Parsed {
                meta: Meta {
                    manufacturer: scanner.map(|s| s.0.into()),
                    model: scanner.map(|s| s.1.into()),
                    institution: site.map(Into::into),
                    frames: 1,
                    ..Meta::default()
                },
                pixel: PixelOutcome::NotRequested,
            },
        }
    }

    fn table<'a>(t: &'a [AttributeTable], name: &str) -> &'a AttributeTable {
        t.iter().find(|t| t.attribute == name).unwrap()
    }

    #[test]
    fn scanner_in_one_split_only_is_flagged() {
        let recs = [
            rec("train", 1, Some(("GE", "Rev")), None),
            rec("train", 2, Some(("GE", "Rev")), None),
            rec("train", 3, Some(("Siemens", "Flash")), None),
            rec("test", 4, Some(("Siemens", "Flash")), None),
            rec("test", 5, Some(("Philips", "Ingenuity")), None),
            rec("test", 6, Some(("Philips", "Ingenuity")), None),
        ];
        let (tables, findings) = analyze(&recs, false);
        let keys: Vec<_> = findings.iter().map(|f| f.key.clone().unwrap()).collect();
        assert_eq!(keys, vec!["GE / Rev", "Philips / Ingenuity"]);
        assert!(findings.iter().all(|f| f.severity == Severity::Info));
        assert_eq!(findings[0].splits, vec!["train"]);
        assert_eq!(findings[0].files, vec!["train/1.dcm", "train/2.dcm"]);
        let scanner = table(&tables, "scanner");
        assert!(scanner.evaluated);
        assert_eq!(scanner.values[0].files_by_split["train"], 2);
        assert_eq!(scanner.values[0].files_by_split["test"], 0);
    }

    #[test]
    fn scanner_with_one_patient_is_not_reported() {
        let with_pid = |split: &str, n: usize, maker: &str, pid: &str| {
            let mut r = rec(split, n, Some((maker, "X")), None);
            if let Status::Parsed { meta, .. } = &mut r.status {
                meta.patient_id = Some(pid.into());
            }
            r
        };
        // Both scanners sit in one split; "GE" has two patients, "Philips" one.
        let recs = [
            with_pid("train", 1, "GE", "p1"),
            with_pid("train", 2, "GE", "p2"),
            with_pid("val", 3, "Siemens", "p3"),
            with_pid("val", 4, "Siemens", "p4"),
            with_pid("val", 5, "Philips", "p5"),
            with_pid("val", 6, "Philips", "p5"),
        ];
        let keys: Vec<_> = analyze(&recs, false)
            .1
            .iter()
            .map(|f| f.key.clone().unwrap())
            .collect();
        assert_eq!(keys, vec!["GE / X", "Siemens / X"]);
    }

    #[test]
    fn derived_objects_do_not_count_as_scanners() {
        let mut seg = rec("val", 9, Some(("QIICR", "dcmqi")), None);
        if let Status::Parsed { meta, .. } = &mut seg.status {
            meta.modality = Some("SEG".into());
        }
        let recs = [
            rec("train", 1, Some(("GE", "Rev")), None),
            rec("val", 2, Some(("GE", "Rev")), None),
            seg,
        ];
        let (tables, findings) = analyze(&recs, false);
        assert!(findings.is_empty());
        assert_eq!(table(&tables, "scanner").files_total, 2);
    }

    #[test]
    fn balanced_scanners_give_no_finding() {
        let recs = [
            rec("train", 1, Some(("GE", "Rev")), None),
            rec("train", 2, Some(("Siemens", "Flash")), None),
            rec("val", 3, Some(("GE", "rev")), None),
            rec("val", 4, Some(("Siemens", "Flash")), None),
        ];
        assert!(analyze(&recs, false).1.is_empty());
    }

    #[test]
    fn single_value_overall_is_not_a_confounder() {
        let recs = [
            rec("train", 1, Some(("GE", "Rev")), None),
            rec("train", 2, Some(("GE", "Rev")), None),
            rec("val", 3, None, None),
        ];
        let (tables, findings) = analyze(&recs, false);
        assert!(findings.is_empty());
        assert_eq!(table(&tables, "scanner").missing_by_split["val"], 1);
    }

    #[test]
    fn mostly_missing_tags_are_not_evaluated() {
        // 1 of 5 files has a scanner: below the 80 percent threshold.
        let mut recs = vec![rec("train", 1, Some(("GE", "Rev")), None)];
        recs.push(rec("val", 2, Some(("Siemens", "Flash")), None));
        for n in 3..6 {
            recs.push(rec("val", n, None, None));
        }
        let (tables, findings) = analyze(&recs, false);
        assert!(findings.is_empty());
        let t = table(&tables, "scanner");
        assert!(!t.evaluated);
        assert_eq!((t.files_with_value, t.files_total), (2, 5));
        assert!(!table(&tables, "site").evaluated);
        assert!(render_text(&tables).contains("not evaluated"));
    }

    #[test]
    fn exactly_eighty_percent_is_evaluated() {
        let mut recs = vec![
            rec("train", 1, Some(("GE", "Rev")), None),
            rec("train", 2, Some(("GE", "Rev")), None),
            rec("val", 3, Some(("Siemens", "Flash")), None),
            rec("val", 4, Some(("Siemens", "Flash")), None),
        ];
        recs.push(rec("val", 5, None, None));
        let (tables, findings) = analyze(&recs, false);
        assert!(table(&tables, "scanner").evaluated);
        assert_eq!(findings.len(), 2);
    }

    #[test]
    fn site_is_hashed_unless_show_ids() {
        let recs = [
            rec("train", 1, None, Some("General Hospital")),
            rec("train", 3, None, Some("General Hospital")),
            rec("val", 2, None, Some("Mercy Clinic")),
            rec("val", 4, None, Some("Mercy Clinic")),
        ];
        let (tables, findings) = analyze(&recs, false);
        for f in &findings {
            let key = f.key.as_deref().unwrap();
            assert_eq!(key.len(), 8);
            assert!(key.chars().all(|c| c.is_ascii_hexdigit()));
            assert!(!f.message.contains("Hospital") && !f.message.contains("Clinic"));
        }
        let hashed = serde_json::to_string(&tables).unwrap() + &render_text(&tables);
        assert!(!hashed.contains("Hospital") && !hashed.contains("Clinic"));
        let (_, raw) = analyze(&recs, true);
        let keys: Vec<_> = raw.iter().map(|f| f.key.clone().unwrap()).collect();
        assert_eq!(keys, vec!["General Hospital", "Mercy Clinic"]);
    }

    #[test]
    fn single_split_or_unreadable_only_is_quiet() {
        let one = [rec("train", 1, Some(("GE", "Rev")), None)];
        let (tables, findings) = analyze(&one, false);
        assert!(findings.is_empty());
        assert!(!table(&tables, "scanner").evaluated);
        let bad = [Record {
            rel: "a.dcm".into(),
            split: "train".into(),
            status: Status::Unreadable("x".into()),
        }];
        assert_eq!(analyze(&bad, false), (Vec::new(), Vec::new()));
    }

    #[test]
    fn text_table_layout() {
        let recs = [
            rec("train", 1, Some(("GE", "Rev")), None),
            rec("val", 2, Some(("Siemens", "Flash")), None),
            rec("val", 3, None, None),
            rec("val", 4, Some(("Siemens", "Flash")), None),
            rec("val", 5, Some(("Siemens", "Flash")), None),
            rec("val", 6, Some(("Siemens", "Flash")), None),
            rec("val", 7, Some(("Siemens", "Flash")), None),
            rec("val", 8, Some(("Siemens", "Flash")), None),
            rec("val", 9, Some(("Siemens", "Flash")), None),
            rec("val", 10, Some(("Siemens", "Flash")), None),
        ];
        let text = render_text(&analyze(&recs, false).0);
        let expected = "
acquisition: scanner (9 of 10 files have the tag)
  value            train  val
  GE / Rev             1    0
  Siemens / Flash      0    8
  (missing)            0    1
";
        assert_eq!(text, expected);
    }
}
