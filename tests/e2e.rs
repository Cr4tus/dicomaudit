//! End-to-end tests: run the built binary on generated datasets.

mod common;

use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use assert_cmd::Command;
use common::{Image, Spec, write_dicom};
use serde_json::Value;
use tempfile::TempDir;

struct Ds {
    dir: TempDir,
}

impl Ds {
    fn new() -> Self {
        Ds {
            dir: tempfile::tempdir().expect("tempdir"),
        }
    }
    fn root(&self) -> &Path {
        self.dir.path()
    }
    fn add(&self, rel: &str, spec: &Spec) -> &Self {
        write_dicom(&self.root().join(rel), spec);
        self
    }
}

fn bin() -> Command {
    assert_cmd::cargo::cargo_bin_cmd!("dicomaudit")
}

struct Run {
    code: i32,
    stdout: String,
    stderr: String,
}

fn run_with(root: &Path, args: &[&str], env: &[(&str, &str)]) -> Run {
    let mut cmd = bin();
    cmd.arg("check").arg(root).args(args);
    for (k, v) in env {
        cmd.env(k, v);
    }
    let out = cmd.output().expect("run binary");
    Run {
        code: out.status.code().expect("exit code"),
        stdout: String::from_utf8(out.stdout).expect("utf8 stdout"),
        stderr: String::from_utf8(out.stderr).expect("utf8 stderr"),
    }
}

fn run(root: &Path, args: &[&str]) -> Run {
    run_with(root, args, &[])
}

/// Runs with `--format json` and returns exit code and parsed report.
fn run_json(root: &Path, args: &[&str]) -> (i32, Value) {
    let mut a = vec!["--format", "json"];
    a.extend_from_slice(args);
    let r = run(root, &a);
    let v: Value = serde_json::from_str(&r.stdout)
        .unwrap_or_else(|e| panic!("bad json: {e}\n{}\nstderr: {}", r.stdout, r.stderr));
    (r.code, v)
}

/// (rule, severity, files) for every finding.
fn findings(v: &Value) -> Vec<(String, String, Vec<String>)> {
    v["findings"]
        .as_array()
        .expect("findings array")
        .iter()
        .map(|f| {
            (
                f["rule"].as_str().expect("rule").to_string(),
                f["severity"].as_str().expect("severity").to_string(),
                f["files"]
                    .as_array()
                    .expect("files")
                    .iter()
                    .map(|x| x.as_str().expect("file").to_string())
                    .collect(),
            )
        })
        .collect()
}

fn f(rule: &str, sev: &str, files: &[&str]) -> (String, String, Vec<String>) {
    (
        rule.to_string(),
        sev.to_string(),
        files.iter().map(|s| s.to_string()).collect(),
    )
}

/// A spec with unique SOP/patient/study/series so nothing links by header.
fn lone(n: u32, seed: u32) -> Spec {
    Spec::new(n, Some(Image::new(seed)))
        .patient(&format!("PAT-{n}"))
        .study(&format!("2.25.9{n}"))
        .series(&format!("2.25.8{n}"))
}

// (a)
#[test]
fn exact_pixel_copy_across_train_and_val() {
    let ds = Ds::new();
    ds.add("train/a.dcm", &lone(1, 1))
        .add("val/b.dcm", &lone(2, 1))
        .add("train/c.dcm", &lone(3, 50))
        .add("val/d.dcm", &lone(4, 60));
    let (code, v) = run_json(ds.root(), &[]);
    assert_eq!(code, 1);
    assert_eq!(
        findings(&v),
        vec![f(
            "pixel-near-duplicate",
            "error",
            &["train/a.dcm", "val/b.dcm"]
        )]
    );
}

// Rotated and mirrored copies need `--orientation-tolerant`.
#[test]
fn rotated_and_mirrored_copies_are_found_only_with_the_flag() {
    let transforms: [(&str, Image, &str); 5] = [
        ("mirror", Image::new(1).mirrored(), "mirrored horizontally"),
        ("rot90", Image::new(1).rotated(1), "rotated by 90 degrees"),
        ("rot180", Image::new(1).rotated(2), "rotated by 180 degrees"),
        ("rot270", Image::new(1).rotated(3), "rotated by 90 degrees"),
        (
            "flipv",
            Image::new(1).mirrored().rotated(2),
            "mirrored vertically",
        ),
    ];
    for (name, image, label) in transforms {
        let ds = Ds::new();
        let copy = format!("val/{name}.dcm");
        ds.add("train/a.dcm", &lone(1, 1))
            .add(&copy, &lone(2, 1).clone_with_image(image))
            .add("test/c.dcm", &lone(3, 50));
        let (code, v) = run_json(ds.root(), &[]);
        assert_eq!((code, findings(&v).len()), (0, 0), "{name} without flag");
        assert_eq!(v["settings"]["orientation_tolerant"], false);

        let (code, v) = run_json(ds.root(), &["--orientation-tolerant"]);
        assert_eq!(code, 1, "{name}");
        assert_eq!(
            findings(&v),
            vec![f(
                "pixel-near-duplicate",
                "error",
                &["train/a.dcm", copy.as_str()]
            )],
            "{name}"
        );
        let msg = v["findings"][0]["message"].as_str().unwrap();
        assert!(msg.contains(label), "{name}: {msg}");
        assert_eq!(v["settings"]["orientation_tolerant"], true);
        // Deterministic.
        let again = run_json(ds.root(), &["--orientation-tolerant"]);
        assert_eq!(again.1["findings"], v["findings"]);
    }
}

#[test]
fn orientation_tolerant_keeps_unrelated_images_unflagged() {
    let ds = Ds::new();
    for n in 0..12u32 {
        let split = ["train", "val", "test"][(n % 3) as usize];
        ds.add(&format!("{split}/{n}.dcm"), &lone(n, 100 + n));
    }
    let (code, v) = run_json(ds.root(), &["--orientation-tolerant"]);
    assert_eq!(code, 0);
    assert!(findings(&v).is_empty(), "{:?}", findings(&v));
}

// (b)
#[test]
fn resized_and_blurred_copy_across_train_and_val() {
    let ds = Ds::new();
    ds.add(
        "train/a.dcm",
        &lone(1, 7).clone_with_image(Image::new(7).size(128, 128)),
    )
    .add(
        "val/b.dcm",
        &lone(2, 7).clone_with_image(Image::new(7).size(96, 96).blurred(2)),
    )
    .add("test/c.dcm", &lone(3, 99));
    let (code, v) = run_json(ds.root(), &[]);
    assert_eq!(code, 1);
    assert_eq!(
        findings(&v),
        vec![f(
            "pixel-near-duplicate",
            "error",
            &["train/a.dcm", "val/b.dcm"]
        )]
    );
}

// (c)
#[test]
fn same_patient_different_pixels_is_found_by_header_only() {
    let ds = Ds::new();
    // Two patients; each has one image in train and a different one in val.
    let mk = |n: u32, seed: u32, pid: &str| {
        Spec::new(n, Some(Image::new(seed)))
            .patient(pid)
            .study(&format!("2.25.9{n}"))
            .series(&format!("2.25.8{n}"))
    };
    ds.add("train/p1.dcm", &mk(1, 11, "ALICE"))
        .add("val/p1.dcm", &mk(2, 12, " alice"))
        .add("train/p2.dcm", &mk(3, 13, "BOB"))
        .add("test/p2.dcm", &mk(4, 14, "bob"))
        .add("train/p3.dcm", &mk(5, 15, "CAROL"))
        .add("val/p4.dcm", &mk(6, 16, "DAVE"));
    let (code, v) = run_json(ds.root(), &[]);
    assert_eq!(code, 1);
    assert_eq!(
        findings(&v),
        vec![
            f("patient-overlap", "error", &["test/p2.dcm", "train/p2.dcm"]),
            f("patient-overlap", "error", &["train/p1.dcm", "val/p1.dcm"]),
        ]
    );
    // Pixel linkage alone must not see these.
    let (code, v) = run_json(ds.root(), &["--no-pixels"]);
    assert_eq!(code, 1);
    assert_eq!(findings(&v).len(), 2);
}

// (d)
#[test]
fn same_study_uid_across_splits() {
    let ds = Ds::new();
    ds.add("train/a.dcm", &lone(1, 21).study("1.2.840.99"))
        .add("val/b.dcm", &lone(2, 22).study("1.2.840.99"));
    let (code, v) = run_json(ds.root(), &[]);
    assert_eq!(code, 1);
    assert_eq!(
        findings(&v),
        vec![f("study-overlap", "error", &["train/a.dcm", "val/b.dcm"])]
    );
}

#[test]
fn series_and_frame_of_reference_overlap() {
    let ds = Ds::new();
    ds.add(
        "train/a.dcm",
        &lone(1, 21).series("5.5").frame_of_ref("6.6"),
    )
    .add("val/b.dcm", &lone(2, 22).series("5.5").frame_of_ref("6.6"));
    let (_, v) = run_json(ds.root(), &[]);
    assert_eq!(
        findings(&v),
        vec![
            f("series-overlap", "error", &["train/a.dcm", "val/b.dcm"]),
            f(
                "frame-of-reference-overlap",
                "error",
                &["train/a.dcm", "val/b.dcm"]
            ),
        ]
    );
}

#[test]
fn duplicate_sop_uid_across_and_within_splits() {
    let ds = Ds::new();
    ds.add("train/a.dcm", &lone(1, 31).sop("7.7"))
        .add("val/b.dcm", &lone(2, 32).sop("7.7"))
        .add("train/c.dcm", &lone(3, 33).sop("8.8"))
        .add("train/d.dcm", &lone(4, 34).sop("8.8"));
    let (code, v) = run_json(ds.root(), &[]);
    assert_eq!(code, 1);
    assert_eq!(
        findings(&v),
        vec![
            f(
                "sop-instance-duplicate",
                "error",
                &["train/a.dcm", "val/b.dcm"]
            ),
            f(
                "sop-instance-duplicate",
                "warning",
                &["train/c.dcm", "train/d.dcm"]
            ),
        ]
    );
}

// (e)
#[test]
fn clean_dataset_exits_zero_with_no_findings() {
    let ds = Ds::new();
    for (i, split) in ["train", "val", "test"].into_iter().enumerate() {
        for k in 0..3u32 {
            let n = i as u32 * 10 + k;
            ds.add(&format!("{split}/c{}/{n}.dcm", k % 2), &lone(n, 100 + n));
        }
    }
    let (code, v) = run_json(ds.root(), &[]);
    assert_eq!(code, 0);
    assert!(findings(&v).is_empty(), "{:?}", findings(&v));
    assert_eq!(v["summary"]["files_scanned"], 9);
    let text = run(ds.root(), &[]);
    assert_eq!(text.code, 0);
    assert!(
        text.stdout
            .contains("Summary: 0 errors, 0 warnings, 0 info")
    );
}

// (f)
#[test]
fn garbage_and_truncated_files_warn_without_crashing() {
    let ds = Ds::new();
    ds.add("train/ok.dcm", &lone(1, 41))
        .add("val/ok.dcm", &lone(2, 42));
    fs::write(ds.root().join("train/garbage.dcm"), b"definitely not dicom").unwrap();
    let valid = fs::read(ds.root().join("val/ok.dcm")).unwrap();
    fs::write(ds.root().join("val/trunc.dcm"), &valid[..valid.len() / 2]).unwrap();
    fs::write(ds.root().join("val/notes.txt"), b"ignored").unwrap();
    let r = run(ds.root(), &["--format", "json"]);
    assert_eq!(r.code, 0, "{}", r.stderr);
    assert!(!r.stderr.contains("panicked"));
    let v: Value = serde_json::from_str(&r.stdout).unwrap();
    assert_eq!(
        findings(&v),
        vec![
            f("unreadable-file", "warning", &["train/garbage.dcm"]),
            f("unreadable-file", "warning", &["val/trunc.dcm"]),
        ]
    );
    assert_eq!(v["summary"]["files_scanned"], 4);
    let r = run(ds.root(), &["--fail-on", "warning"]);
    assert_eq!(r.code, 1);
}

// (g)
#[test]
fn json_is_valid_documented_schema_and_deterministic() {
    let ds = Ds::new();
    ds.add("train/a.dcm", &lone(1, 1).patient("X"))
        .add("val/b.dcm", &lone(2, 1).patient("x"))
        .add("test/c.dcm", &lone(3, 5))
        .add("train/d.dcm", &Spec::new(4, None));
    let args = ["--format", "json"];
    let one = run(ds.root(), &args);
    let two = run(ds.root(), &args);
    let single = run_with(ds.root(), &args, &[("RAYON_NUM_THREADS", "1")]);
    let many = run_with(ds.root(), &args, &[("RAYON_NUM_THREADS", "8")]);
    assert_eq!(one.stdout, two.stdout);
    assert_eq!(one.stdout, single.stdout);
    assert_eq!(one.stdout, many.stdout);
    let v: Value = serde_json::from_str(&one.stdout).unwrap();
    validate_schema(&v);
    assert!(!one.stdout.contains("elapsed"));
    // Text output (minus the timing in the last line) is also stable across thread counts.
    let strip = |s: &str| {
        s.lines()
            .filter(|l| !l.starts_with("Summary:"))
            .collect::<Vec<_>>()
            .join("\n")
    };
    let t1 = run_with(ds.root(), &[], &[("RAYON_NUM_THREADS", "1")]);
    let t8 = run_with(ds.root(), &[], &[("RAYON_NUM_THREADS", "8")]);
    assert_eq!(strip(&t1.stdout), strip(&t8.stdout));
}

/// Checks the structure documented in docs/output-schema.md.
fn validate_schema(v: &Value) {
    let obj = v.as_object().expect("object");
    let keys: Vec<&str> = obj.keys().map(String::as_str).collect();
    for k in ["schema_version", "tool", "settings", "summary", "findings"] {
        assert!(keys.contains(&k), "missing {k}");
    }
    assert_eq!(obj.len(), 5);
    assert_eq!(v["schema_version"], 1);
    assert_eq!(v["tool"]["name"], "dicomaudit");
    assert!(v["tool"]["version"].is_string());
    let s = &v["settings"];
    assert!(s["splits"].is_null() || s["splits"].is_array());
    assert!(s["split_map"].is_boolean());
    assert!(s["hash_threshold"].is_u64());
    assert!(s["pixels"].is_boolean());
    assert!(s["show_ids"].is_boolean());
    assert!(["error", "warning", "never"].contains(&s["fail_on"].as_str().unwrap()));
    let sum = &v["summary"];
    assert!(sum["files_scanned"].is_u64());
    assert!(
        sum["files_by_split"]
            .as_object()
            .unwrap()
            .values()
            .all(Value::is_u64)
    );
    assert!(sum["findings_total"].is_u64());
    for k in ["error", "warning", "info"] {
        assert!(sum["findings_by_severity"][k].is_u64(), "{k}");
    }
    assert!(
        sum["findings_by_rule"]
            .as_object()
            .unwrap()
            .values()
            .all(Value::is_u64)
    );
    let rules = [
        "insufficient-splits",
        "unreadable-file",
        "missing-patient-id",
        "patient-overlap",
        "study-overlap",
        "series-overlap",
        "frame-of-reference-overlap",
        "sop-instance-duplicate",
        "undecodable-pixels",
        "pixel-near-duplicate",
        "burned-in-annotation",
        "mixed-modality",
        "inconsistent-series-geometry",
        "duplicate-instance-number",
    ];
    let list = v["findings"].as_array().unwrap();
    assert_eq!(list.len() as u64, sum["findings_total"].as_u64().unwrap());
    for item in list {
        let o = item.as_object().unwrap();
        assert_eq!(o.len(), 6, "{item}");
        assert!(rules.contains(&item["rule"].as_str().unwrap()));
        assert!(["error", "warning", "info"].contains(&item["severity"].as_str().unwrap()));
        assert!(item["message"].is_string());
        assert!(
            item["files"]
                .as_array()
                .unwrap()
                .iter()
                .all(Value::is_string)
        );
        assert!(
            item["splits"]
                .as_array()
                .unwrap()
                .iter()
                .all(Value::is_string)
        );
        assert!(item["key"].is_null() || item["key"].is_string());
    }
}

// (h)
#[test]
fn fail_on_matrix() {
    let mk = |kind: &str| {
        let ds = Ds::new();
        ds.add("train/a.dcm", &lone(1, 61))
            .add("val/b.dcm", &lone(2, 62));
        match kind {
            "clean" => {}
            "warning" => fs::write(ds.root().join("val/bad.dcm"), b"junk").unwrap(),
            "error" => {
                ds.add("test/c.dcm", &lone(3, 63).study("2.25.91"));
            }
            _ => unreachable!(),
        }
        ds
    };
    let expected = [
        ("clean", [0, 0, 0]),
        ("warning", [0, 1, 0]),
        ("error", [1, 1, 0]),
    ];
    for (kind, codes) in expected {
        let ds = mk(kind);
        for (policy, code) in ["error", "warning", "never"].into_iter().zip(codes) {
            let r = run(ds.root(), &["--fail-on", policy]);
            assert_eq!(r.code, code, "{kind} / --fail-on {policy}\n{}", r.stdout);
        }
    }
}

#[test]
fn default_fail_on_is_error() {
    let ds = Ds::new();
    ds.add("train/a.dcm", &lone(1, 61))
        .add("val/b.dcm", &lone(2, 62));
    fs::write(ds.root().join("val/bad.dcm"), b"junk").unwrap();
    assert_eq!(run(ds.root(), &[]).code, 0);
}

// (i)
#[test]
fn split_map_mode() {
    let ds = Ds::new();
    // Flat layout: split comes only from the map.
    ds.add("a.dcm", &lone(1, 71).patient("SAME"))
        .add("sub/b.dcm", &lone(2, 72).patient("same"))
        .add("c.dcm", &lone(3, 73))
        .add("ignored.dcm", &lone(4, 74).patient("SAME"));
    let map = ds.root().join("map.json");
    fs::write(
        &map,
        r#"{"a.dcm":"train","sub/b.dcm":"val","c.dcm":"train"}"#,
    )
    .unwrap();
    let (code, v) = run_json(ds.root(), &["--split-map", map.to_str().unwrap()]);
    assert_eq!(code, 1);
    assert_eq!(
        findings(&v),
        vec![f("patient-overlap", "error", &["a.dcm", "sub/b.dcm"])]
    );
    assert_eq!(v["settings"]["split_map"], true);
    assert_eq!(v["summary"]["files_scanned"], 3);
    // Mutually exclusive with --splits.
    let r = run(
        ds.root(),
        &["--split-map", map.to_str().unwrap(), "--splits", "train"],
    );
    assert_eq!(r.code, 2);
    // Bad maps are I/O errors.
    fs::write(&map, r#"{"missing.dcm":"train"}"#).unwrap();
    assert_eq!(
        run(ds.root(), &["--split-map", map.to_str().unwrap()]).code,
        2
    );
    assert_eq!(
        run(ds.root(), &["--split-map", "/nonexistent/map.json"]).code,
        2
    );
}

#[test]
fn splits_option_restricts_the_audit() {
    let ds = Ds::new();
    ds.add("train/a.dcm", &lone(1, 81).patient("P"))
        .add("val/b.dcm", &lone(2, 82).patient("P"))
        .add("test/c.dcm", &lone(3, 83));
    let (code, v) = run_json(ds.root(), &["--splits", "train,test"]);
    assert_eq!(code, 0);
    assert!(findings(&v).is_empty());
    assert_eq!(
        v["settings"]["splits"],
        serde_json::json!(["train", "test"])
    );
    assert_eq!(run(ds.root(), &["--splits", "train,nope"]).code, 2);
}

// (j)
#[cfg(unix)]
#[test]
fn dataset_is_never_modified() {
    use std::os::unix::fs::PermissionsExt;

    let ds = Ds::new();
    ds.add("train/a.dcm", &lone(1, 1).patient("P"))
        .add("val/b.dcm", &lone(2, 1).patient("P"));
    fs::write(ds.root().join("val/bad.dcm"), b"junk").unwrap();

    fn snapshot(root: &Path) -> BTreeMap<PathBuf, (Vec<u8>, std::time::SystemTime)> {
        let mut out = BTreeMap::new();
        for e in walkdir::WalkDir::new(root) {
            let e = e.unwrap();
            let meta = e.metadata().unwrap();
            let content = if meta.is_file() {
                fs::read(e.path()).unwrap()
            } else {
                Vec::new()
            };
            out.insert(e.path().to_path_buf(), (content, meta.modified().unwrap()));
        }
        out
    }
    let set_modes = |file: u32, dir: u32| {
        for e in walkdir::WalkDir::new(ds.root()).contents_first(true) {
            let e = e.unwrap();
            let mode = if e.file_type().is_dir() { dir } else { file };
            fs::set_permissions(e.path(), fs::Permissions::from_mode(mode)).unwrap();
        }
    };
    let before = snapshot(ds.root());
    set_modes(0o444, 0o555);
    let r = run(ds.root(), &["--fail-on", "never"]);
    let r_json = run(ds.root(), &["--fail-on", "never", "--format", "json"]);
    set_modes(0o644, 0o755); // restore so the temp dir can be removed
    assert_eq!(r.code, 0, "{}", r.stderr);
    assert_eq!(r_json.code, 0);
    assert!(r.stdout.contains("patient-overlap"));
    assert_eq!(before, snapshot(ds.root()));
}

// (k)
#[test]
fn five_thousand_tiny_files_finish_quickly() {
    let ds = Ds::new();
    let splits = ["train", "val", "test"];
    for i in 0..5000u32 {
        let spec = Spec::new(i, Some(Image::new(1000 + i).size(16, 16).bits(8)))
            .patient(&format!("PAT-{i}"))
            .study(&format!("2.25.9{i}"));
        write_dicom(
            &ds.root()
                .join(format!("{}/{i}.dcm", splits[(i % 3) as usize])),
            &spec,
        );
    }
    let start = Instant::now();
    let (code, v) = run_json(ds.root(), &["--fail-on", "never"]);
    let elapsed = start.elapsed();
    assert_eq!(code, 0);
    assert_eq!(v["summary"]["files_scanned"], 5000);
    let patient_findings = findings(&v)
        .iter()
        .filter(|x| x.0 == "patient-overlap")
        .count();
    assert_eq!(patient_findings, 0);
    eprintln!(
        "5000 files: {:.2?}, {} findings ({} pixel-near-duplicate)",
        elapsed,
        findings(&v).len(),
        findings(&v)
            .iter()
            .filter(|x| x.0 == "pixel-near-duplicate")
            .count()
    );
    // Measured on the development machine; generous bound, not a benchmark.
    assert!(elapsed < Duration::from_secs(60), "took {elapsed:?}");
}

#[test]
fn pixels_can_be_skipped() {
    let ds = Ds::new();
    ds.add("train/a.dcm", &lone(1, 1))
        .add("val/b.dcm", &lone(2, 1));
    let (code, v) = run_json(ds.root(), &["--no-pixels"]);
    assert_eq!(code, 0);
    assert!(findings(&v).is_empty());
    assert_eq!(v["settings"]["pixels"], false);
}

// Negative controls.

#[test]
fn different_patients_with_similar_but_distinct_pixels_are_not_flagged() {
    let ds = Ds::new();
    // Neighbouring seeds give different blob layouts of similar overall look.
    for i in 0..10u32 {
        let split = ["train", "val", "test"][(i % 3) as usize];
        ds.add(&format!("{split}/{i}.dcm"), &lone(i, 300 + i));
    }
    let (code, v) = run_json(ds.root(), &[]);
    assert_eq!(code, 0, "{:?}", findings(&v));
    assert!(findings(&v).is_empty());
}

#[test]
fn same_patient_within_a_single_split_is_not_flagged() {
    let ds = Ds::new();
    ds.add("train/a.dcm", &lone(1, 91).patient("P").study("9.9"))
        .add("train/b.dcm", &lone(2, 92).patient("P").study("9.9"))
        .add("val/c.dcm", &lone(3, 93));
    let (code, v) = run_json(ds.root(), &[]);
    assert_eq!(code, 0);
    assert!(findings(&v).is_empty());
}

#[test]
fn absent_uids_and_ids_never_link_files() {
    let ds = Ds::new();
    // No patient, study, series or frame of reference at all.
    ds.add("train/a.dcm", &Spec::new(1, Some(Image::new(95))))
        .add("val/b.dcm", &Spec::new(2, Some(Image::new(96))));
    let (code, v) = run_json(ds.root(), &["--fail-on", "warning"]);
    let got = findings(&v);
    assert_eq!(code, 1);
    assert_eq!(got.len(), 1);
    assert_eq!(got[0].0, "missing-patient-id");
    assert_eq!(got[0].2, vec!["train/a.dcm", "val/b.dcm"]);
}

#[test]
fn different_issuers_keep_equal_patient_ids_apart() {
    let ds = Ds::new();
    ds.add(
        "train/a.dcm",
        &lone(1, 97).patient("007").issuer("HOSPITAL-A"),
    )
    .add(
        "val/b.dcm",
        &lone(2, 98).patient("007").issuer("HOSPITAL-B"),
    );
    let (code, v) = run_json(ds.root(), &[]);
    assert_eq!(code, 0);
    assert!(findings(&v).is_empty());
}

#[test]
fn single_split_and_empty_dataset_warn() {
    let ds = Ds::new();
    ds.add("train/a.dcm", &lone(1, 1));
    let (code, v) = run_json(ds.root(), &["--fail-on", "warning"]);
    assert_eq!(code, 1);
    assert_eq!(findings(&v), vec![f("insufficient-splits", "warning", &[])]);
    let empty = Ds::new();
    let (code, v) = run_json(empty.root(), &[]);
    assert_eq!(code, 0);
    assert_eq!(findings(&v)[0].0, "insufficient-splits");
}

#[test]
fn patient_ids_are_hidden_unless_show_ids() {
    let ds = Ds::new();
    ds.add("train/a.dcm", &lone(1, 1).patient("Jane^Doe-12345"))
        .add("val/b.dcm", &lone(2, 2).patient("jane^doe-12345"));
    for fmt in ["text", "json"] {
        let r = run(ds.root(), &["--format", fmt]);
        assert!(
            !r.stdout.to_lowercase().contains("jane"),
            "{fmt}: {}",
            r.stdout
        );
        assert!(r.stdout.contains("patient-overlap"));
    }
    let shown = run(ds.root(), &["--show-ids"]);
    assert!(shown.stdout.contains("jane^doe-12345"));
}

#[test]
fn usage_and_io_errors_exit_two() {
    assert_eq!(run(Path::new("/nonexistent/dataset"), &[]).code, 2);
    let ds = Ds::new();
    assert_eq!(run(ds.root(), &["--hash-threshold", "99"]).code, 2);
    assert_eq!(run(ds.root(), &["--format", "xml"]).code, 2);
    let missing_arg = bin().arg("check").output().unwrap();
    assert_eq!(missing_arg.status.code(), Some(2));
    let r = run(Path::new("/nonexistent/dataset"), &[]);
    assert!(r.stderr.starts_with("error:"), "{}", r.stderr);
}

#[test]
fn hash_threshold_option_is_honoured() {
    use dicomaudit::dataset::DatasetFile;
    use dicomaudit::extract::{PixelOutcome, Status, read_record};
    use dicomaudit::pixel::hamming;

    let ds = Ds::new();
    ds.add("train/a.dcm", &lone(1, 1)).add(
        "val/b.dcm",
        &lone(2, 1).clone_with_image(Image::new(1).size(40, 40).blurred(3)),
    );
    let hash_of = |rel: &str| {
        let rec = read_record(
            &DatasetFile {
                rel: rel.into(),
                abs: ds.root().join(rel),
                split: "x".into(),
            },
            true,
            false,
        );
        match rec.status {
            Status::Parsed {
                pixel: PixelOutcome::Hashed(sig),
                ..
            } => sig.hash,
            other => panic!("{other:?}"),
        }
    };
    let d = hamming(hash_of("train/a.dcm"), hash_of("val/b.dcm"));
    assert!(d > 0, "need a pair with a non-zero distance for this test");
    let at = run_json(ds.root(), &["--hash-threshold", &d.to_string()]);
    assert_eq!(at.0, 1, "distance == threshold must be flagged");
    let below = run_json(ds.root(), &["--hash-threshold", &(d - 1).to_string()]);
    assert_eq!(below.0, 0, "distance == threshold + 1 must not be flagged");
    assert_eq!(below.1["settings"]["hash_threshold"], d - 1);
}

// Fuzz-lite: damaged copies of a valid file must never crash the tool.
#[test]
fn truncated_and_byte_flipped_files_never_panic() {
    let ds = Ds::new();
    ds.add(
        "train/valid.dcm",
        &lone(1, 5).study("1.1").frame_of_ref("2.2"),
    )
    .add("val/other.dcm", &lone(2, 6));
    let valid = fs::read(ds.root().join("train/valid.dcm")).unwrap();

    let fuzz = Ds::new();
    fs::create_dir_all(fuzz.root().join("train")).unwrap();
    fs::create_dir_all(fuzz.root().join("val")).unwrap();
    for (n, cut) in (0..valid.len())
        .step_by((valid.len() / 150).max(1))
        .enumerate()
    {
        fs::write(
            fuzz.root().join(format!("train/trunc{n}.dcm")),
            &valid[..cut],
        )
        .unwrap();
    }
    let mut state = 0x9E3779B97F4A7C15u64;
    let mut next = || {
        state ^= state << 13;
        state ^= state >> 7;
        state ^= state << 17;
        state
    };
    for i in 0..300 {
        let mut bytes = valid.clone();
        for _ in 0..(1 + i % 8) {
            let pos = (next() % bytes.len() as u64) as usize;
            bytes[pos] ^= (next() % 255 + 1) as u8;
        }
        fs::write(fuzz.root().join(format!("val/flip{i}.dcm")), &bytes).unwrap();
    }
    let r = run(fuzz.root(), &["--fail-on", "never"]);
    assert_eq!(r.code, 0, "stderr: {}", r.stderr);
    assert!(!r.stderr.contains("panicked"), "{}", r.stderr);
    assert!(!r.stdout.is_empty());
}

trait WithImage {
    fn clone_with_image(&self, image: Image) -> Spec;
}
impl WithImage for Spec {
    fn clone_with_image(&self, image: Image) -> Spec {
        let mut s = self.clone();
        s.image = Some(image);
        s
    }
}

#[test]
fn sarif_output_is_valid_deterministic_and_hides_ids() {
    let ds = Ds::new();
    ds.add("train/a.dcm", &lone(1, 1).patient("SECRET-77"))
        .add("val/b.dcm", &lone(2, 50).patient("SECRET-77"))
        .add("test/c.dcm", &lone(3, 90));
    let one = run(ds.root(), &["--format", "sarif"]);
    let two = run_with(
        ds.root(),
        &["--format", "sarif"],
        &[("RAYON_NUM_THREADS", "1")],
    );
    assert_eq!(one.code, 1);
    assert_eq!(one.stdout, two.stdout);
    assert!(!one.stdout.contains("SECRET-77"));
    let v: Value = serde_json::from_str(&one.stdout).unwrap();
    assert_eq!(v["version"], "2.1.0");
    let run0 = &v["runs"][0];
    assert_eq!(run0["tool"]["driver"]["name"], "dicomaudit");
    let results = run0["results"].as_array().unwrap();
    assert_eq!(results.len(), 1);
    assert_eq!(results[0]["ruleId"], "patient-overlap");
    assert_eq!(results[0]["level"], "error");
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
    assert_eq!(results[0]["properties"]["key"].as_str().unwrap().len(), 8);

    let shown = run(ds.root(), &["--format", "sarif", "--show-ids"]);
    let v: Value = serde_json::from_str(&shown.stdout).unwrap();
    assert_eq!(v["runs"][0]["results"][0]["properties"]["key"], "secret-77");
}

fn scanner_ds() -> Ds {
    let ds = Ds::new();
    ds.add(
        "train/a.dcm",
        &lone(1, 1)
            .scanner("GE", "Revolution")
            .institution("General Hospital"),
    )
    .add(
        "train/b.dcm",
        &lone(2, 2)
            .scanner("GE", "Revolution")
            .institution("General Hospital"),
    )
    .add(
        "val/c.dcm",
        &lone(3, 3)
            .scanner("Siemens", "Flash")
            .institution("Mercy Clinic"),
    )
    .add(
        "val/d.dcm",
        &lone(4, 4)
            .scanner("Siemens", "Flash")
            .institution("Mercy Clinic"),
    );
    ds
}

// stats command

fn stats_run(root: &Path, args: &[&str]) -> Run {
    let out = bin()
        .arg("stats")
        .arg(root)
        .args(args)
        .output()
        .expect("run binary");
    Run {
        code: out.status.code().expect("exit code"),
        stdout: String::from_utf8(out.stdout).expect("utf8 stdout"),
        stderr: String::from_utf8(out.stderr).expect("utf8 stderr"),
    }
}

// ---- split ----

fn run_split(root: &Path, args: &[&str]) -> Run {
    let out = bin()
        .arg("split")
        .arg(root)
        .args(args)
        .output()
        .expect("run binary");
    Run {
        code: out.status.code().expect("exit code"),
        stdout: String::from_utf8(out.stdout).expect("utf8 stdout"),
        stderr: String::from_utf8(out.stderr).expect("utf8 stderr"),
    }
}

fn stats_dataset() -> Ds {
    let ds = Ds::new();
    ds.add(
        "train/a1.dcm",
        &Spec::new(1, None)
            .patient("SECRET-A")
            .study("2.25.1")
            .series("2.25.11")
            .modality("CT"),
    )
    .add(
        "train/a2.dcm",
        &Spec::new(2, None)
            .patient("SECRET-A")
            .study("2.25.1")
            .series("2.25.12")
            .modality("CT"),
    )
    .add(
        "train/b1.dcm",
        &Spec::new(3, Some(Image::new(3).frames(3)))
            .patient("SECRET-B")
            .study("2.25.2")
            .series("2.25.21")
            .modality("MR"),
    )
    .add("val/c1.dcm", &Spec::new(4, None).modality("CT"));
    fs::write(ds.root().join("val/broken.dcm"), b"nope").unwrap();
    ds
}

/// 12 patients with 3 files each in a flat folder, plus links between some patients.
fn split_dataset() -> Ds {
    let ds = Ds::new();
    let mut n = 0;
    for p in 0..12 {
        for f in 0..3 {
            n += 1;
            let mut spec = Spec::new(n, Some(Image::new(n)))
                .patient(&format!("PAT{p}"))
                .study(&format!("1.{p}"))
                .series(&format!("1.{p}.{f}"));
            if p == 10 || p == 11 {
                spec = spec.frame_of_ref("9.9"); // links patients 10 and 11
            }
            ds.add(&format!("all/p{p}_{f}.dcm"), &spec);
        }
    }
    ds
}

#[test]
fn acquisition_confounder_is_info_and_never_fails() {
    let ds = scanner_ds();
    let (code, v) = run_json(ds.root(), &["--fail-on", "warning"]);
    assert_eq!(code, 0);
    let f = findings(&v);
    let confounders: Vec<_> = f
        .iter()
        .filter(|(rule, _, _)| rule == "acquisition-confounder")
        .collect();
    // Two scanners and two sites, each in one split only.
    assert_eq!(confounders.len(), 4, "{f:?}");
    assert!(confounders.iter().all(|(_, sev, _)| sev == "info"));
    let scanner = &v["summary"]["acquisition"][0];
    assert_eq!(scanner["attribute"], "scanner");
    assert_eq!(scanner["evaluated"], true);
    assert_eq!(scanner["values"][0]["value"], "GE / Revolution");
    assert_eq!(scanner["values"][0]["files_by_split"]["train"], 2);
    assert_eq!(scanner["values"][0]["files_by_split"]["val"], 0);
}

#[test]
fn acquisition_text_report_has_a_per_split_table() {
    let ds = scanner_ds();
    let r = run(ds.root(), &[]);
    assert_eq!(r.code, 0);
    assert!(
        r.stdout.contains("acquisition-confounder (4)"),
        "{}",
        r.stdout
    );
    assert!(r.stdout.contains("acquisition: scanner (4 of 4 files"));
    assert!(r.stdout.contains("GE / Revolution"));
    assert!(r.stdout.contains("train  val"));
}

#[test]
fn sites_are_hashed_unless_show_ids() {
    let ds = scanner_ds();
    ds.add(
        "val/d.dcm",
        &lone(4, 4).scanner("Siemens", "Flash").station("CT-ROOM-7"),
    );
    for fmt in ["text", "json"] {
        let r = run(ds.root(), &["--format", fmt]);
        let out = r.stdout.to_lowercase();
        for secret in ["general hospital", "mercy", "ct-room"] {
            assert!(!out.contains(secret), "{fmt}: {secret} leaked\n{out}");
        }
        assert!(out.contains("ge / revolution"));
    }
    let shown = run(ds.root(), &["--show-ids"]);
    assert!(shown.stdout.contains("General Hospital"));
}

#[test]
fn files_without_acquisition_tags_do_not_warn() {
    let ds = Ds::new();
    ds.add("train/a.dcm", &lone(1, 1))
        .add("val/b.dcm", &lone(2, 2))
        .add("val/c.dcm", &lone(3, 3).scanner("GE", "Revolution"));
    let (_, v) = run_json(ds.root(), &[]);
    assert!(
        findings(&v)
            .iter()
            .all(|(rule, _, _)| rule != "acquisition-confounder")
    );
    assert_eq!(v["summary"]["acquisition"][0]["evaluated"], false);
    assert_eq!(v["summary"]["acquisition"][0]["files_with_value"], 1);
}

#[test]
fn metadata_hygiene_rules() {
    let ds = Ds::new();
    let in_series = |n: u32, series: &str| lone(n, 100 + n).series(series);
    // Burned-in annotation.
    ds.add("train/burn.dcm", &lone(1, 31).burned_in("YES"))
        .add("train/nob.dcm", &lone(2, 32).burned_in("NO"))
        // Mixed modality within one series.
        .add("train/m1.dcm", &in_series(3, "7.1").modality("CT"))
        .add("train/m2.dcm", &in_series(4, "7.1").modality("MR"))
        // Geometry: one file with a different size and spacing.
        .add(
            "train/g1.dcm",
            &in_series(5, "7.2")
                .rows_cols(64, 64)
                .pixel_spacing("0.5\\0.5"),
        )
        .add(
            "train/g2.dcm",
            &in_series(6, "7.2")
                .rows_cols(64, 64)
                .pixel_spacing("0.5\\0.5"),
        )
        .add(
            "train/g3.dcm",
            &in_series(7, "7.2")
                .rows_cols(32, 64)
                .pixel_spacing("0.7\\0.7"),
        )
        // Duplicate InstanceNumber.
        .add("train/i1.dcm", &in_series(8, "7.3").instance_number(1))
        .add("train/i2.dcm", &in_series(9, "7.3").instance_number(1))
        .add("train/i3.dcm", &in_series(10, "7.3").instance_number(2));
    let (code, v) = run_json(ds.root(), &["--no-pixels", "--fail-on", "never"]);
    assert_eq!(code, 0);
    let got: Vec<_> = findings(&v)
        .into_iter()
        .filter(|(r, _, _)| r != "insufficient-splits" && r != "missing-patient-id")
        .collect();
    assert_eq!(
        got,
        vec![
            f("burned-in-annotation", "warning", &["train/burn.dcm"]),
            f(
                "mixed-modality",
                "warning",
                &["train/m1.dcm", "train/m2.dcm"]
            ),
            f("inconsistent-series-geometry", "warning", &["train/g3.dcm"]),
            f(
                "duplicate-instance-number",
                "info",
                &["train/i1.dcm", "train/i2.dcm"]
            ),
        ]
    );
}

#[test]
fn stats_json_counts_per_split_and_totals() {
    let ds = stats_dataset();
    let r = stats_run(ds.root(), &["--format", "json"]);
    assert_eq!(r.code, 0, "{}", r.stderr);
    let v: Value = serde_json::from_str(&r.stdout).unwrap();
    assert_eq!(v["schema_version"], 1);
    let t = &v["splits"]["train"];
    assert_eq!(t["files"], 3);
    assert_eq!(t["patients"], 2);
    assert_eq!(t["studies"], 2);
    assert_eq!(t["series"], 3);
    assert_eq!(t["instances"], 3);
    assert_eq!(t["frames"], 5);
    assert_eq!(t["modalities"]["CT"], 2);
    assert_eq!(t["modalities"]["MR"], 1);
    let val = &v["splits"]["val"];
    assert_eq!(val["files"], 2);
    assert_eq!(val["unreadable"], 1);
    assert_eq!(val["patients"], 0);
    assert_eq!(val["files_without_patient_id"], 1);
    assert_eq!(v["totals"]["files"], 5);
    assert_eq!(v["totals"]["patients"], 2);
    assert_eq!(v["totals"]["modalities"]["CT"], 3);
}

#[test]
fn stats_never_prints_patient_ids_and_is_deterministic() {
    let ds = stats_dataset();
    for fmt in ["text", "json", "markdown"] {
        let a = stats_run(ds.root(), &["--format", fmt]);
        let b = stats_run(ds.root(), &["--format", fmt]);
        assert_eq!(a.code, 0);
        assert_eq!(a.stdout, b.stdout, "{fmt}");
        assert!(!a.stdout.to_lowercase().contains("secret"), "{fmt}");
    }
}

#[test]
fn stats_markdown_is_a_table() {
    let ds = stats_dataset();
    let r = stats_run(ds.root(), &["--format", "markdown"]);
    let lines: Vec<&str> = r.stdout.lines().collect();
    assert_eq!(lines.len(), 5, "{}", r.stdout);
    assert!(lines[0].starts_with("| Split |"));
    assert!(lines[2].starts_with("| train | 3 | 0 | 2 |"));
    assert!(lines[4].starts_with("| Total | 5 | 1 | 2 |"));
}

#[test]
fn stats_text_is_default() {
    let ds = stats_dataset();
    let r = stats_run(ds.root(), &[]);
    assert_eq!(r.code, 0);
    assert!(r.stdout.starts_with("Split"));
    assert!(r.stdout.contains("Total"));
}

#[test]
fn stats_respects_splits_and_split_map() {
    let ds = stats_dataset();
    let r = stats_run(ds.root(), &["--splits", "train", "--format", "json"]);
    let v: Value = serde_json::from_str(&r.stdout).unwrap();
    assert!(v["splits"].get("val").is_none());
    assert_eq!(v["totals"]["files"], 3);
    assert_eq!(v["settings"]["splits"][0], "train");

    let map = ds.root().join("map.json");
    fs::write(&map, r#"{"train/a1.dcm":"x","val/c1.dcm":"y"}"#).unwrap();
    let r = stats_run(
        ds.root(),
        &["--split-map", map.to_str().unwrap(), "--format", "json"],
    );
    let v: Value = serde_json::from_str(&r.stdout).unwrap();
    assert_eq!(v["splits"]["x"]["files"], 1);
    assert_eq!(v["splits"]["y"]["files"], 1);
    assert_eq!(v["settings"]["split_map"], true);
}

#[test]
fn stats_usage_and_io_errors_exit_2() {
    let ds = stats_dataset();
    assert_eq!(stats_run(&ds.root().join("missing"), &[]).code, 2);
    assert_eq!(stats_run(ds.root(), &["--splits", "nope"]).code, 2);
    assert_eq!(stats_run(ds.root(), &["--format", "xml"]).code, 2);
    assert_eq!(stats_run(ds.root(), &["--no-pixels"]).code, 2);
}

#[test]
fn split_output_passes_check_without_header_findings() {
    let ds = split_dataset();
    let r = run_split(ds.root(), &["--seed", "3"]);
    assert_eq!(r.code, 0, "{}", r.stderr);
    let map_path = ds.root().join("map.json");
    fs::write(&map_path, &r.stdout).unwrap();
    let map: BTreeMap<String, String> = serde_json::from_str(&r.stdout).unwrap();
    assert_eq!(map.len(), 36);
    assert_eq!(map["all/p10_0.dcm"], map["all/p11_0.dcm"]);
    let (code, v) = run_json(
        ds.root(),
        &["--split-map", map_path.to_str().unwrap(), "--no-pixels"],
    );
    assert_eq!(code, 0, "{v}");
    assert_eq!(v["findings"].as_array().unwrap().len(), 0, "{v}");
}

#[test]
fn split_is_deterministic_and_writes_output_file() {
    let ds = split_dataset();
    let a = run_split(ds.root(), &["--seed", "5"]);
    let b = run_split(ds.root(), &["--seed", "5"]);
    assert_eq!(a.stdout, b.stdout);
    let out = ds.root().join("out.json");
    let c = run_split(
        ds.root(),
        &["--seed", "5", "--output", out.to_str().unwrap()],
    );
    assert_eq!(c.code, 0);
    assert_eq!(c.stdout, "");
    assert_eq!(fs::read_to_string(&out).unwrap(), a.stdout);
}

#[test]
fn split_custom_names_and_ratios() {
    let ds = split_dataset();
    let r = run_split(ds.root(), &["--names", "a,b", "--ratios", "1,1"]);
    assert_eq!(r.code, 0, "{}", r.stderr);
    let map: BTreeMap<String, String> = serde_json::from_str(&r.stdout).unwrap();
    let a = map.values().filter(|s| *s == "a").count();
    let b = map.values().filter(|s| *s == "b").count();
    assert_eq!(a + b, 36);
    assert!(a >= 12 && b >= 12, "{a} {b}");
}

#[test]
fn split_warns_about_missing_ids_unreadable_files_and_big_groups() {
    let ds = Ds::new();
    ds.add("x/noid1.dcm", &Spec::new(1, None));
    ds.add("x/noid2.dcm", &Spec::new(2, None));
    for i in 0..30 {
        ds.add(
            &format!("big/{i}.dcm"),
            &Spec::new(100 + i, None).patient("SECRET-BIG"),
        );
    }
    ds.add("y/other.dcm", &Spec::new(3, None).patient("OTHER"));
    fs::write(ds.root().join("y/bad.dcm"), b"not dicom").unwrap();
    let r = run_split(ds.root(), &["--ratios", "0.2,0.4,0.4"]);
    assert_eq!(r.code, 0, "{}", r.stderr);
    assert!(r.stderr.contains("skipped 1 unreadable"), "{}", r.stderr);
    assert!(
        r.stderr.contains("2 file(s) have no PatientID"),
        "{}",
        r.stderr
    );
    assert!(r.stderr.contains("30 files"), "{}", r.stderr);
    assert!(!r.stderr.contains("SECRET-BIG"));
    let map: BTreeMap<String, String> = serde_json::from_str(&r.stdout).unwrap();
    assert_eq!(map.len(), 33);
    assert!(!map.contains_key("y/bad.dcm"));
}

#[test]
fn split_usage_and_io_errors_exit_two() {
    let ds = split_dataset();
    let missing = ds.root().join("nope");
    assert_eq!(run_split(&missing, &[]).code, 2);
    assert_eq!(run_split(ds.root(), &["--ratios", "1,1"]).code, 2);
    assert_eq!(run_split(ds.root(), &["--group-by", "bogus"]).code, 2);
    let out = ds.root().join("no/such/dir/out.json");
    assert_eq!(
        run_split(ds.root(), &["--output", out.to_str().unwrap()]).code,
        2
    );
}
