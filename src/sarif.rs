//! SARIF 2.1.0 reporter.

use serde_json::{Value, json};

use crate::rules::{Finding, Rule, Severity};

const SCHEMA_URI: &str = "https://json.schemastore.org/sarif-2.1.0.json";

fn level(s: Severity) -> &'static str {
    match s {
        Severity::Error => "error",
        Severity::Warning => "warning",
        Severity::Info => "note",
    }
}

/// Severity of the rule's most serious finding, and a one-line description.
fn rule_meta(rule: Rule) -> (Severity, &'static str) {
    match rule {
        Rule::PatientOverlap => (Severity::Error, "Same patient in more than one split"),
        Rule::MissingPatientId => (Severity::Warning, "File has no patient identifier"),
        Rule::StudyOverlap => (Severity::Error, "Same study in more than one split"),
        Rule::SeriesOverlap => (Severity::Error, "Same series in more than one split"),
        Rule::FrameOfReferenceOverlap => (
            Severity::Error,
            "Same frame of reference in more than one split",
        ),
        Rule::SopInstanceDuplicate => (Severity::Error, "Same SOP instance in more than one file"),
        Rule::PixelNearDuplicate => (Severity::Error, "Near-duplicate images"),
        Rule::UndecodablePixels => (Severity::Warning, "Pixel data could not be decoded"),
        Rule::UnreadableFile => (Severity::Warning, "File is not valid DICOM"),
        Rule::InsufficientSplits => (
            Severity::Warning,
            "Fewer than two splits, so no leakage check is possible",
        ),
        Rule::AcquisitionConfounder => (
            Severity::Info,
            "Scanner, site or station appears in only one split",
        ),
        Rule::BurnedInAnnotation => (
            Severity::Warning,
            "Image is marked as having burned-in annotation",
        ),
        Rule::MixedModality => (Severity::Warning, "Series contains more than one modality"),
        Rule::InconsistentSeriesGeometry => (
            Severity::Warning,
            "Series has inconsistent size, spacing or orientation",
        ),
        Rule::DuplicateInstanceNumber => (
            Severity::Info,
            "Same instance number used twice in one series",
        ),
    }
}

fn result(f: &Finding) -> Value {
    let locations: Vec<Value> = f
        .files
        .iter()
        .map(|p| {
            json!({ "physicalLocation": { "artifactLocation": {
                "uri": p.replace('\\', "/")
            } } })
        })
        .collect();
    let mut properties = json!({ "splits": f.splits });
    if let Some(key) = &f.key {
        properties["key"] = json!(key);
    }
    json!({
        "ruleId": f.rule.as_str(),
        "level": level(f.severity),
        "message": { "text": f.message },
        "locations": locations,
        "properties": properties,
    })
}

/// Renders a SARIF 2.1.0 log with one run. Findings keep their input order,
/// which is already deterministic. File paths are relative to the dataset root.
pub fn render_sarif(findings: &[Finding]) -> Result<String, serde_json::Error> {
    let rules: Vec<Value> = Rule::ALL
        .iter()
        .map(|&r| {
            let (sev, text) = rule_meta(r);
            json!({
                "id": r.as_str(),
                "shortDescription": { "text": text },
                "defaultConfiguration": { "level": level(sev) },
            })
        })
        .collect();
    let log = json!({
        "$schema": SCHEMA_URI,
        "version": "2.1.0",
        "runs": [{
            "tool": { "driver": {
                "name": "dicomaudit",
                "version": env!("CARGO_PKG_VERSION"),
                "rules": rules,
            } },
            "results": findings.iter().map(result).collect::<Vec<_>>(),
        }],
    });
    let mut s = serde_json::to_string_pretty(&log)?;
    s.push('\n');
    Ok(s)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn finding(rule: Rule, sev: Severity, files: &[&str], key: Option<&str>) -> Finding {
        Finding {
            rule,
            severity: sev,
            message: "msg".into(),
            files: files.iter().map(|s| s.to_string()).collect(),
            splits: vec!["train".into(), "val".into()],
            key: key.map(String::from),
        }
    }

    fn parse(findings: &[Finding]) -> Value {
        serde_json::from_str(&render_sarif(findings).unwrap()).unwrap()
    }

    #[test]
    fn required_fields() {
        let v = parse(&[]);
        assert_eq!(v["version"], "2.1.0");
        assert!(v["$schema"].as_str().unwrap().contains("sarif-2.1.0"));
        let runs = v["runs"].as_array().unwrap();
        assert_eq!(runs.len(), 1);
        let driver = &runs[0]["tool"]["driver"];
        assert_eq!(driver["name"], "dicomaudit");
        assert_eq!(driver["version"], env!("CARGO_PKG_VERSION"));
        assert_eq!(runs[0]["results"].as_array().unwrap().len(), 0);
        let rules = driver["rules"].as_array().unwrap();
        assert_eq!(rules.len(), Rule::ALL.len());
        for (r, rule) in Rule::ALL.iter().zip(rules) {
            assert_eq!(rule["id"], r.as_str());
            assert!(
                !rule["shortDescription"]["text"]
                    .as_str()
                    .unwrap()
                    .is_empty()
            );
            assert!(rule["defaultConfiguration"]["level"].is_string());
        }
    }

    #[test]
    fn level_mapping() {
        assert_eq!(level(Severity::Error), "error");
        assert_eq!(level(Severity::Warning), "warning");
        assert_eq!(level(Severity::Info), "note");
    }

    #[test]
    fn results_keep_order_and_carry_locations_and_key() {
        let f = [
            finding(
                Rule::PatientOverlap,
                Severity::Error,
                &["train/a.dcm", "val\\b.dcm"],
                Some("abcd1234"),
            ),
            finding(
                Rule::PixelNearDuplicate,
                Severity::Info,
                &["train/c.dcm"],
                None,
            ),
            finding(Rule::InsufficientSplits, Severity::Warning, &[], None),
        ];
        let v = parse(&f);
        let results = v["runs"][0]["results"].as_array().unwrap();
        let ids: Vec<&str> = results
            .iter()
            .map(|r| r["ruleId"].as_str().unwrap())
            .collect();
        assert_eq!(
            ids,
            [
                "patient-overlap",
                "pixel-near-duplicate",
                "insufficient-splits"
            ]
        );
        assert_eq!(results[0]["level"], "error");
        assert_eq!(results[1]["level"], "note");
        assert_eq!(results[2]["level"], "warning");
        assert_eq!(results[0]["message"]["text"], "msg");
        let uris: Vec<&str> = results[0]["locations"]
            .as_array()
            .unwrap()
            .iter()
            .map(|l| {
                l["physicalLocation"]["artifactLocation"]["uri"]
                    .as_str()
                    .unwrap()
            })
            .collect();
        assert_eq!(uris, ["train/a.dcm", "val/b.dcm"]);
        assert_eq!(results[0]["properties"]["key"], "abcd1234");
        assert!(results[1]["properties"].get("key").is_none());
        assert_eq!(results[2]["locations"].as_array().unwrap().len(), 0);
    }

    #[test]
    fn output_is_deterministic() {
        let f = [finding(
            Rule::StudyOverlap,
            Severity::Error,
            &["a"],
            Some("k"),
        )];
        assert_eq!(render_sarif(&f).unwrap(), render_sarif(&f).unwrap());
    }
}
