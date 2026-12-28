//! Text and JSON reporters.

use std::collections::BTreeMap;
use std::fmt::Write as _;
use std::time::Duration;

use serde::Serialize;

use crate::acquisition::{self, AttributeTable};
use crate::extract::Record;
use crate::rules::{Finding, Rule, Severity};

pub const SCHEMA_VERSION: u32 = 1;

/// Settings echoed into the JSON report.
#[derive(Debug, Clone, Serialize, PartialEq, Eq)]
pub struct Settings {
    /// Split directories requested with `--splits`; `null` means all.
    pub splits: Option<Vec<String>>,
    pub split_map: bool,
    pub hash_threshold: u32,
    pub pixels: bool,
    pub orientation_tolerant: bool,
    pub show_ids: bool,
    pub fail_on: String,
}

#[derive(Debug, Clone, Serialize, PartialEq, Eq)]
pub struct SeverityCounts {
    pub error: usize,
    pub warning: usize,
    pub info: usize,
}

#[derive(Debug, Clone, Serialize, PartialEq, Eq)]
pub struct Summary {
    pub files_scanned: usize,
    pub files_by_split: BTreeMap<String, usize>,
    pub findings_total: usize,
    pub findings_by_severity: SeverityCounts,
    pub findings_by_rule: BTreeMap<String, usize>,
    /// Scanner, site and station counts per split; empty when no file parsed.
    pub acquisition: Vec<AttributeTable>,
}

impl Summary {
    pub fn new(records: &[Record], findings: &[Finding], show_ids: bool) -> Self {
        let mut files_by_split = BTreeMap::new();
        for r in records {
            *files_by_split.entry(r.split.clone()).or_insert(0) += 1;
        }
        let mut findings_by_rule = BTreeMap::new();
        for f in findings {
            *findings_by_rule
                .entry(f.rule.as_str().to_string())
                .or_insert(0) += 1;
        }
        let count = |s: Severity| findings.iter().filter(|f| f.severity == s).count();
        Summary {
            files_scanned: records.len(),
            files_by_split,
            findings_total: findings.len(),
            findings_by_severity: SeverityCounts {
                error: count(Severity::Error),
                warning: count(Severity::Warning),
                info: count(Severity::Info),
            },
            findings_by_rule,
            acquisition: acquisition::analyze(records, show_ids).0,
        }
    }
}

#[derive(Debug, Serialize)]
struct Tool {
    name: &'static str,
    version: &'static str,
}

#[derive(Debug, Serialize)]
struct JsonReport<'a> {
    schema_version: u32,
    tool: Tool,
    settings: &'a Settings,
    summary: &'a Summary,
    findings: &'a [Finding],
}

/// Renders the JSON report. Contains no timing or path information, so equal
/// inputs give byte-identical output.
pub fn render_json(
    settings: &Settings,
    summary: &Summary,
    findings: &[Finding],
) -> Result<String, serde_json::Error> {
    let report = JsonReport {
        schema_version: SCHEMA_VERSION,
        tool: Tool {
            name: "dicomaudit",
            version: env!("CARGO_PKG_VERSION"),
        },
        settings,
        summary,
        findings,
    };
    let mut s = serde_json::to_string_pretty(&report)?;
    s.push('\n');
    Ok(s)
}

fn plural(n: usize, one: &str, many: &str) -> String {
    format!("{n} {}", if n == 1 { one } else { many })
}

/// Renders the human-readable report, grouped by rule.
pub fn render_text(summary: &Summary, findings: &[Finding], elapsed: Duration) -> String {
    let mut out = String::new();
    let splits: Vec<String> = summary
        .files_by_split
        .iter()
        .map(|(s, n)| format!("{s}: {n}"))
        .collect();
    let _ = writeln!(
        out,
        "Scanned {} in {} ({})",
        plural(summary.files_scanned, "file", "files"),
        plural(summary.files_by_split.len(), "split", "splits"),
        if splits.is_empty() {
            "none".to_string()
        } else {
            splits.join(", ")
        }
    );
    for rule in Rule::ALL {
        let group: Vec<&Finding> = findings.iter().filter(|f| f.rule == rule).collect();
        if group.is_empty() {
            continue;
        }
        let _ = writeln!(out, "\n{} ({})", rule.as_str(), group.len());
        for f in group {
            let _ = writeln!(out, "  [{}] {}", f.severity.as_str(), f.message);
            if let Some(key) = &f.key {
                let _ = writeln!(out, "    key: {key}");
            }
            for file in &f.files {
                let _ = writeln!(out, "    {file}");
            }
        }
    }
    out.push_str(&acquisition::render_text(&summary.acquisition));
    let c = &summary.findings_by_severity;
    let _ = writeln!(
        out,
        "\nSummary: {}, {}, {} in {:.2}s",
        plural(c.error, "error", "errors"),
        plural(c.warning, "warning", "warnings"),
        plural(c.info, "info", "info"),
        elapsed.as_secs_f64()
    );
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn finding(rule: Rule, sev: Severity, files: &[&str]) -> Finding {
        Finding {
            rule,
            severity: sev,
            message: "msg".into(),
            files: files.iter().map(|s| s.to_string()).collect(),
            splits: vec!["train".into(), "val".into()],
            key: Some("abcd1234".into()),
        }
    }

    fn summary(findings: &[Finding]) -> Summary {
        Summary {
            files_scanned: 2,
            files_by_split: BTreeMap::from([("train".into(), 1), ("val".into(), 1)]),
            findings_total: findings.len(),
            findings_by_severity: SeverityCounts {
                error: findings
                    .iter()
                    .filter(|f| f.severity == Severity::Error)
                    .count(),
                warning: 0,
                info: 0,
            },
            findings_by_rule: findings
                .iter()
                .map(|f| (f.rule.as_str().to_string(), 1))
                .collect(),
            acquisition: Vec::new(),
        }
    }

    #[test]
    fn text_golden() {
        let f = [finding(
            Rule::PatientOverlap,
            Severity::Error,
            &["train/a.dcm", "val/b.dcm"],
        )];
        let text = render_text(&summary(&f), &f, Duration::from_millis(1234));
        let expected = "\
Scanned 2 files in 2 splits (train: 1, val: 1)

patient-overlap (1)
  [error] msg
    key: abcd1234
    train/a.dcm
    val/b.dcm

Summary: 1 error, 0 warnings, 0 info in 1.23s
";
        assert_eq!(text, expected);
    }

    #[test]
    fn text_with_no_findings_and_no_files() {
        let s = Summary::new(&[], &[], false);
        let text = render_text(&s, &[], Duration::ZERO);
        assert_eq!(
            text,
            "Scanned 0 files in 0 splits (none)\n\nSummary: 0 errors, 0 warnings, 0 info in 0.00s\n"
        );
    }

    #[test]
    fn json_golden() {
        let f = [finding(
            Rule::StudyOverlap,
            Severity::Error,
            &["train/a.dcm", "val/b.dcm"],
        )];
        let settings = Settings {
            splits: None,
            split_map: false,
            hash_threshold: 8,
            pixels: true,
            orientation_tolerant: false,
            show_ids: false,
            fail_on: "error".into(),
        };
        let json = render_json(&settings, &summary(&f), &f).unwrap();
        let expected = r#"{
  "schema_version": 1,
  "tool": {
    "name": "dicomaudit",
    "version": "0.1.0"
  },
  "settings": {
    "splits": null,
    "split_map": false,
    "hash_threshold": 8,
    "pixels": true,
    "orientation_tolerant": false,
    "show_ids": false,
    "fail_on": "error"
  },
  "summary": {
    "files_scanned": 2,
    "files_by_split": {
      "train": 1,
      "val": 1
    },
    "findings_total": 1,
    "findings_by_severity": {
      "error": 1,
      "warning": 0,
      "info": 0
    },
    "findings_by_rule": {
      "study-overlap": 1
    },
    "acquisition": []
  },
  "findings": [
    {
      "rule": "study-overlap",
      "severity": "error",
      "message": "msg",
      "files": [
        "train/a.dcm",
        "val/b.dcm"
      ],
      "splits": [
        "train",
        "val"
      ],
      "key": "abcd1234"
    }
  ]
}
"#;
        assert_eq!(json, expected);
    }

    #[test]
    fn summary_counts() {
        let f = [
            finding(Rule::PatientOverlap, Severity::Error, &["a"]),
            finding(Rule::UnreadableFile, Severity::Warning, &["b"]),
            finding(Rule::PixelNearDuplicate, Severity::Info, &["c"]),
        ];
        let recs = [];
        let s = Summary::new(&recs, &f, false);
        assert_eq!(s.findings_total, 3);
        assert_eq!(s.findings_by_severity.warning, 1);
        assert_eq!(s.findings_by_rule["pixel-near-duplicate"], 1);
    }
}
